use std::{
    io::{Read, Write},
    net::{Ipv4Addr, TcpStream},
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use windows_sys::Win32::System::JobObjects::*;

#[derive(Default)]
pub struct Session(Mutex<Option<Engine>>);

struct Engine {
    child: Child,
    _job: OwnedHandle,
    mode: String,
    pending: Arc<AtomicBool>,
    connected: Arc<AtomicBool>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// Keep the engine tied to the desktop process even on an abnormal exit.
fn job() -> std::io::Result<OwnedHandle> {
    unsafe {
        let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if raw.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let handle = OwnedHandle::from_raw_handle(raw);
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            raw,
            JobObjectExtendedLimitInformation,
            (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of_val(&info) as u32,
        ) == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(handle)
    }
}

fn root() -> PathBuf {
    let dir = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .join("engines");
    if cfg!(debug_assertions)
        && !dir.exists()
        && std::env::current_exe()
            .unwrap()
            .starts_with(env!("CARGO_MANIFEST_DIR"))
    {
        return PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("build/engines");
    }
    dir
}

fn target(ip: &str) -> Result<Ipv4Addr, String> {
    let addr = ip
        .trim()
        .parse::<Ipv4Addr>()
        .map_err(|_| "请输入有效的 IPv4 地址")?;
    if addr.is_unspecified() || addr.is_broadcast() || addr.is_multicast() {
        return Err("请输入单台电脑的地址".into());
    }
    Ok(addr)
}

// A new host session has no prior trust. Discard only the embedded
// client's host cache before an explicit re-pair, retaining its identity.
fn reset_hosts(dir: &std::path::Path) -> std::io::Result<()> {
    let ini = dir.join("Moonlight Game Streaming Project/Moonlight.ini");
    if !ini.exists() {
        return Ok(());
    }
    let text = std::fs::read_to_string(&ini)?;
    let mut hosts = false;
    let kept: String = text
        .split_inclusive('\n')
        .filter(|line| {
            if line.starts_with('[') {
                hosts = line.trim() == "[hosts]";
            }
            !hosts
        })
        .collect();
    if kept != text {
        let tmp = ini.with_extension("tmp");
        std::fs::write(&tmp, kept)?;
        std::fs::rename(tmp, ini)?;
    }
    Ok(())
}
fn launch(mode: &str, ip: &str, control: bool, local_test: bool) -> Result<Engine, String> {
    let host = mode == "host";
    let dir = root().join(if host { "Sunshine" } else { "Moonlight" });
    let exe = dir.join(if host {
        "sunshine.exe"
    } else {
        "Moonlight.exe"
    });
    if !exe.is_file() {
        return Err("缺少串流组件，请使用完整便携目录或运行 prepare.ps1".into());
    }
    let mut cmd = Command::new(exe);
    cmd.current_dir(&dir).creation_flags(0x08000000);
    if host {
        let path = dir.join("desktop.json");
        std::fs::write(
            path,
            r#"{"env":{},"apps":[{"name":"Desktop","image-path":"desktop.png"}]}"#,
        )
        .map_err(|e| e.to_string())?;
        cmd.args([
            "-01",
            "file_apps=../desktop.json",
            "origin_web_ui_allowed=pc",
            "upnp=disabled",
            "system_tray=disabled",
            "controller=disabled",
            "sunshine_name=LinkPlay",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
        if !control {
            cmd.args([
                "keyboard=disabled",
                "mouse=disabled",
                "native_pen_touch=disabled",
            ]);
        }
        if local_test {
            cmd.args(["bind_address=127.0.0.1"]);
        }
    } else {
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
        let addr = target(ip)?;
        if mode == "pair" {
            reset_hosts(&dir).map_err(|e| e.to_string())?;
        }
        match mode {
            "pair" => cmd.args(["pair", &addr.to_string()]),
            "stream" => cmd.args(["stream", &addr.to_string(), "Desktop"]),
            _ => return Err("不支持的操作".into()),
        };
    }
    let handle = job().map_err(|e| e.to_string())?;
    let mut engine = Engine {
        child: cmd.spawn().map_err(|e| e.to_string())?,
        _job: handle,
        mode: mode.into(),
        pending: Default::default(),
        connected: Default::default(),
    };
    if unsafe {
        AssignProcessToJobObject(engine._job.as_raw_handle(), engine.child.as_raw_handle())
    } == 0
    {
        return Err(std::io::Error::last_os_error().to_string());
    }
    if let Some(out) = engine.child.stdout.take() {
        let flag = engine.pending.clone();
        let connected = engine.connected.clone();
        std::thread::spawn(move || {
            let mut buf = std::io::BufReader::new(out);
            let mut tail = Vec::new();
            let mut bytes = [0; 1024];
            while let Ok(n) = buf.read(&mut bytes) {
                if n == 0 {
                    break;
                }
                tail.extend_from_slice(&bytes[..n]);
                for line in String::from_utf8_lossy(&tail).lines() {
                    if line.contains("CLIENT CONNECTED") {
                        connected.store(true, Ordering::Release)
                    }
                    if line.contains("CLIENT DISCONNECTED") {
                        connected.store(false, Ordering::Release)
                    }
                }
                let prompt = b"Please insert pin:";
                if tail.windows(prompt.len()).any(|s| s == prompt) {
                    flag.store(true, Ordering::Release);
                    tail.clear();
                }
                tail.drain(..tail.len().saturating_sub(24));
            }
        });
    }
    Ok(engine)
}

#[tauri::command]
pub fn start(
    state: tauri::State<Session>,
    mode: String,
    ip: String,
    control: bool,
) -> Result<(), String> {
    let mut current = state.0.lock().unwrap();
    if current.is_some() {
        return Err("请先停止当前任务".into());
    }
    *current = Some(launch(&mode, &ip, control, false)?);
    Ok(())
}

#[tauri::command]
pub fn stop(state: tauri::State<Session>) {
    state.0.lock().unwrap().take();
}

#[tauri::command]
pub fn submit_pin(state: tauri::State<Session>, pin: String) -> Result<(), String> {
    if pin.len() != 4 || !pin.bytes().all(|b| b.is_ascii_digit()) {
        return Err("请输入四位数字".into());
    }
    let mut current = state.0.lock().unwrap();
    let engine = current.as_mut().ok_or("共享已停止")?;
    if !engine.pending.swap(false, Ordering::AcqRel) {
        return Err("没有待确认的请求".into());
    }
    writeln!(engine.child.stdin.as_mut().ok_or("主机未启动")?, "{pin}").map_err(|e| e.to_string())
}

#[tauri::command]
pub fn status(state: tauri::State<Session>) -> Result<String, String> {
    let mut current = state.0.lock().unwrap();
    let Some(engine) = current.as_mut() else {
        return Ok("idle".into());
    };
    if let Some(code) = engine.child.try_wait().map_err(|e| e.to_string())? {
        current.take();
        return if code.success() {
            Ok("ended".into())
        } else {
            Err(format!(
                "串流组件退出（{code}），请检查端口、显卡驱动和配对状态"
            ))
        };
    }
    if engine.pending.load(Ordering::Acquire) {
        return Ok("pin".into());
    }
    if engine.connected.load(Ordering::Acquire) {
        return Ok("connected".into());
    }
    if engine.mode == "host"
        && TcpStream::connect_timeout(&([127, 0, 0, 1], 47989).into(), Duration::from_millis(40))
            .is_err()
    {
        return Ok("starting".into());
    }
    Ok(engine.mode.clone())
}

#[tauri::command]
pub fn addresses() -> Vec<String> {
    let Some(system) = std::env::var_os("SystemRoot") else {
        return vec![];
    };
    let Ok(output) = Command::new(PathBuf::from(system).join("System32/ipconfig.exe"))
        .creation_flags(0x08000000)
        .output()
    else {
        return vec![];
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| line.contains("IPv4"))
        .filter_map(|line| line.split_once(':')?.1.trim().parse::<Ipv4Addr>().ok())
        .filter(|ip| !ip.is_loopback() && !ip.is_link_local())
        .map(|ip| ip.to_string())
        .collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validate_target() {
        assert!(target(" 192.168.1.10 ").is_ok());
        for bad in ["--help", "0.0.0.0", "224.0.0.1", "::1", "192.168.1.1:80"] {
            assert!(target(bad).is_err())
        }
    }
    #[test]
    #[ignore]
    fn host_loopback() {
        let mut host = launch("host", "", false, true).unwrap();
        for _ in 0..220 {
            assert!(host.child.try_wait().unwrap().is_none());
            if let Ok(mut stream) = TcpStream::connect_timeout(
                &([127, 0, 0, 1], 47989).into(),
                Duration::from_millis(100),
            ) {
                stream
                    .set_read_timeout(Some(Duration::from_secs(4)))
                    .unwrap();
                stream
                    .write_all(
                        b"GET /serverinfo HTTP/1.0\r\nHost: localhost\r\nConnection: close\r\n\r\n",
                    )
                    .unwrap();
                let mut response = String::new();
                let _ = stream.read_to_string(&mut response);
                assert!(
                    response.contains("<hostname>LinkPlay</hostname>"),
                    "{}",
                    response.len()
                );
                let dir = root().join("Moonlight");
                reset_hosts(&dir).unwrap();
                let mut pair = Command::new(dir.join("Moonlight.exe"))
                    .current_dir(dir)
                    .stderr(Stdio::null())
                    .stdout(Stdio::null())
                    .args(["pair", "127.0.0.1", "--pin", "3726"])
                    .spawn()
                    .unwrap();
                let mut submitted = false;
                for _ in 0..160 {
                    if host.pending.swap(false, Ordering::AcqRel) {
                        writeln!(host.child.stdin.as_mut().unwrap(), "3726").unwrap();
                        submitted = true;
                        std::thread::sleep(Duration::from_secs(5));
                        break;
                    }
                    if pair.try_wait().unwrap().is_some() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(150));
                }
                let _ = pair.kill();
                pair.wait().unwrap();
                assert!(submitted);
                let mut client = launch("stream", "127.0.0.1", false, true).unwrap();

                let mut connected = false;
                for _ in 0..120 {
                    if host.connected.load(Ordering::Acquire) {
                        connected = true;
                        std::thread::sleep(Duration::from_secs(4));
                        break;
                    }
                    if client.child.try_wait().unwrap().is_some() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
                drop(client);
                assert!(connected);
                drop(host);
                assert!(TcpStream::connect("127.0.0.1:47989").is_err());
                return;
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        panic!("host timeout")
    }
}
