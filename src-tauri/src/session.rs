use crate::{
    capture::Capturer,
    input::{Injector, InputMessage},
    protocol::{Connection, PORT},
};
use rand::Rng;
use serde::Serialize;
use std::{
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use tauri::ipc::Response;

const FRAME_CHUNK: usize = 60_000;
const FRAME_RATE_MS: u64 = 100;

#[derive(Clone, Serialize, Default)]
pub struct Status {
    pub phase: String,
    pub message: String,
    pub pin: String,
    pub control: bool,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bytes: u64,
}

struct Shared {
    stop: Arc<AtomicBool>,
    status: Mutex<Status>,
    connection: Mutex<Option<Arc<Connection>>>,
    frame: Mutex<Option<Vec<u8>>>,
}

impl Shared {
    fn new(status: Status) -> Arc<Self> {
        Arc::new(Self {
            stop: Arc::new(AtomicBool::new(false)),
            status: Mutex::new(status),
            connection: Mutex::new(None),
            frame: Mutex::new(None),
        })
    }

    fn update(&self, change: impl FnOnce(&mut Status)) {
        if let Ok(mut status) = self.status.lock() {
            change(&mut status);
            if let Ok(guard) = self.connection.lock() {
                if guard.as_ref().is_some_and(|c| c.is_closed()) && status.phase == "connected" {
                    status.phase = "disconnected".into();
                }
            }
        }
    }

    fn close(&self) {
        self.stop.store(true, Ordering::Release);
        if let Some(connection) = self.connection.lock().ok().and_then(|mut slot| slot.take()) {
            connection.close();
        }
    }
}

#[derive(Default)]
pub struct Session(Mutex<Option<Arc<Shared>>>);

fn socket(ip: &str) -> Result<SocketAddr, String> {
    let ip: Ipv4Addr = ip.trim().parse().map_err(|_| "请输入有效的 IPv4 地址")?;
    if ip.is_unspecified() || ip.is_broadcast() || ip.is_multicast() {
        return Err("请输入单台电脑的 IPv4 地址".into());
    }
    Ok(SocketAddr::from((ip, PORT)))
}

#[tauri::command]
pub fn addresses() -> Vec<String> {
    let Some(system) = std::env::var_os("SystemRoot") else {
        return vec![];
    };
    let Ok(output) =
        std::process::Command::new(std::path::PathBuf::from(system).join("System32/ipconfig.exe"))
            .creation_flags(0x08000000)
            .output()
    else {
        return vec![];
    };
    use std::os::windows::process::CommandExt;
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| line.contains("IPv4"))
        .filter_map(|line| line.split_once(':')?.1.trim().parse::<Ipv4Addr>().ok())
        .filter(|ip| !ip.is_loopback() && !ip.is_link_local())
        .map(|ip| ip.to_string())
        .collect()
}

fn send_json(connection: &Connection, value: &serde_json::Value) -> Result<(), String> {
    let json = serde_json::to_vec(value).map_err(|e| e.to_string())?;
    let mut packet = Vec::with_capacity(json.len() + 1);
    packet.push(0);
    packet.extend_from_slice(&json);
    connection.send(&packet)
}

fn parse_json(packet: &[u8]) -> Option<serde_json::Value> {
    (packet.first() == Some(&0))
        .then(|| serde_json::from_slice(&packet[1..]).ok())
        .flatten()
}

fn send_frame(connection: &Connection, jpeg: &[u8], id: u32) -> Result<(), String> {
    let chunks = jpeg.chunks(FRAME_CHUNK).collect::<Vec<_>>();
    let total = u16::try_from(chunks.len()).map_err(|_| "桌面帧过大")?;
    for (index, chunk) in chunks.into_iter().enumerate() {
        let mut packet = Vec::with_capacity(chunk.len() + 9);
        packet.push(1);
        packet.extend_from_slice(&id.to_be_bytes());
        packet.extend_from_slice(&(index as u16).to_be_bytes());
        packet.extend_from_slice(&total.to_be_bytes());
        packet.extend_from_slice(chunk);
        connection.send(&packet)?;
    }
    Ok(())
}

fn host_connection(socket: TcpStream, shared: &Arc<Shared>, pin: &str, allow_control: bool) {
    let peer = socket
        .peer_addr()
        .map(|a| a.ip().to_string())
        .unwrap_or_default();
    let connection = match Connection::accept(socket) {
        Ok(connection) => connection,
        Err(error) => {
            if !shared.stop.load(Ordering::Acquire) {
                shared.update(|status| {
                    status.message = error;
                });
            }
            return;
        }
    };
    if shared.stop.load(Ordering::Acquire) {
        connection.close();
        return;
    }
    if let Ok(mut slot) = shared.connection.lock() {
        *slot = Some(connection.clone());
    }

    let auth = match connection.receive() {
        Ok(packet) => parse_json(&packet),
        Err(error) => {
            if !shared.stop.load(Ordering::Acquire) {
                shared.update(|s| s.message = format!("握手失败：{error}"));
            }
            if let Ok(mut slot) = shared.connection.lock() {
                slot.take();
            }
            connection.close();
            return;
        }
    };
    let supplied = auth
        .as_ref()
        .and_then(|v| v.get("pin"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if supplied != pin {
        let _ = send_json(
            &connection,
            &serde_json::json!({"type":"rejected","reason":"访问码不正确"}),
        );
        shared.update(|s| s.message = format!("已拒绝来自 {peer} 的连接：访问码不正确"));
        if let Ok(mut slot) = shared.connection.lock() {
            slot.take();
        }
        connection.close();
        return;
    }
    let mut capture = match Capturer::new() {
        Ok(capture) => capture,
        Err(error) => {
            let _ = send_json(
                &connection,
                &serde_json::json!({"type":"rejected","reason":error}),
            );
            shared.update(|s| s.message = error);
            if let Ok(mut slot) = shared.connection.lock() {
                slot.take();
            }
            connection.close();
            return;
        }
    };
    let (_, _, width, height) = capture.dimensions();
    if send_json(
        &connection,
        &serde_json::json!({
            "type":"accepted", "control":allow_control, "width":width, "height":height
        }),
    )
    .is_err()
    {
        if let Ok(mut slot) = shared.connection.lock() {
            slot.take();
        }
        connection.close();
        return;
    }
    shared.update(|s| {
        s.phase = "connected".into();
        s.message = format!("已连接 {peer}");
        s.control = allow_control;
        s.width = width as u32;
        s.height = height as u32;
    });

    let reader_connection = connection.clone();
    let reader_stop = shared.stop.clone();
    let input = thread::spawn(move || {
        let mut injector = Injector::default();
        while !reader_stop.load(Ordering::Acquire) && !reader_connection.is_closed() {
            match reader_connection.receive() {
                Ok(packet) if packet.first() == Some(&2) => {
                    if allow_control {
                        if let Ok(message) = serde_json::from_slice::<InputMessage>(&packet[1..]) {
                            let _ = injector.apply(message);
                        }
                    }
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        injector.release_all();
    });

    let mut frame_id = 0u32;
    let mut frames = 0u32;
    let mut bytes = 0u64;
    let mut last_report = Instant::now();
    while !shared.stop.load(Ordering::Acquire) && !connection.is_closed() {
        let started = Instant::now();
        let jpeg = match capture.capture(58, 1280) {
            Ok(jpeg) => jpeg,
            Err(error) => {
                shared.update(|s| s.message = error);
                break;
            }
        };
        if let Err(error) = send_frame(&connection, &jpeg, frame_id) {
            if !shared.stop.load(Ordering::Acquire) {
                shared.update(|s| s.message = error);
            }
            break;
        }
        frame_id = frame_id.wrapping_add(1);
        frames += 1;
        bytes += jpeg.len() as u64;
        if last_report.elapsed() >= Duration::from_secs(1) {
            let fps = (frames as f64 / last_report.elapsed().as_secs_f64()).round() as u32;
            shared.update(|s| {
                s.fps = fps;
                s.bytes = bytes;
            });
            frames = 0;
            bytes = 0;
            last_report = Instant::now();
        }
        if let Some(delay) = Duration::from_millis(FRAME_RATE_MS).checked_sub(started.elapsed()) {
            thread::sleep(delay.min(Duration::from_millis(20)));
            if started.elapsed() < Duration::from_millis(FRAME_RATE_MS) {
                thread::sleep(
                    Duration::from_millis(FRAME_RATE_MS).saturating_sub(started.elapsed()),
                );
            }
        }
    }
    connection.close();
    let _ = input.join();
    if let Ok(mut slot) = shared.connection.lock() {
        slot.take();
    }
    if !shared.stop.load(Ordering::Acquire) {
        shared.update(|s| {
            s.phase = "listening".into();
            s.message = "控制端已断开，等待新的连接".into();
            s.fps = 0;
            s.bytes = 0;
        });
    }
}

fn host_loop(listener: TcpListener, shared: Arc<Shared>, pin: String, control: bool) {
    if listener.set_nonblocking(true).is_err() {
        shared.update(|s| {
            s.phase = "idle".into();
            s.message = "无法初始化监听端口".into();
        });
        return;
    }
    while !shared.stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((socket, _)) => {
                let _ = socket.set_nonblocking(false);
                host_connection(socket, &shared, &pin, control);
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(30))
            }
            Err(error) => {
                if !shared.stop.load(Ordering::Acquire) {
                    shared.update(|s| {
                        s.phase = "idle".into();
                        s.message = format!("监听失败：{error}");
                    });
                }
                break;
            }
        }
    }
}

fn begin_host(listener: TcpListener, control: bool, pin: String) -> Arc<Shared> {
    let shared = Shared::new(Status {
        phase: "listening".into(),
        message: "等待控制端连接".into(),
        pin: pin.clone(),
        control,
        ..Status::default()
    });
    let worker = shared.clone();
    thread::spawn(move || host_loop(listener, worker, pin, control));
    shared
}

fn install(session: &tauri::State<Session>, shared: Arc<Shared>) -> Result<Status, String> {
    let mut slot = session.0.lock().map_err(|_| "会话状态不可用")?;
    if slot.is_some() {
        return Err("请先停止当前连接".into());
    }
    let status = shared.status.lock().map_err(|_| "状态不可用")?.clone();
    *slot = Some(shared);
    Ok(status)
}

#[tauri::command]
pub fn start_host(state: tauri::State<Session>, control: bool) -> Result<Status, String> {
    let listener =
        TcpListener::bind(("0.0.0.0", PORT)).map_err(|e| format!("无法监听端口 {PORT}：{e}"))?;
    let pin = format!("{:06}", rand::thread_rng().gen_range(0..1_000_000));
    let shared = begin_host(listener, control, pin);
    install(&state, shared)
}

#[tauri::command]
pub fn connect(state: tauri::State<Session>, ip: String, pin: String) -> Result<Status, String> {
    if pin.len() != 6 || !pin.bytes().all(|b| b.is_ascii_digit()) {
        return Err("请输入主机显示的六位访问码".into());
    }
    let target = socket(&ip)?;
    let shared = Shared::new(Status {
        phase: "connecting".into(),
        message: format!("正在连接 {target}"),
        pin: pin.clone(),
        ..Status::default()
    });
    let worker = shared.clone();
    let access_code = pin;
    thread::spawn(move || client_loop(target, access_code, worker));
    install(&state, shared)
}

fn client_loop(target: SocketAddr, pin: String, shared: Arc<Shared>) {
    let connection = match Connection::connect(target, Duration::from_secs(5)) {
        Ok(connection) => connection,
        Err(error) => {
            shared.update(|s| {
                s.phase = "idle".into();
                s.message = error;
            });
            return;
        }
    };
    if let Ok(mut slot) = shared.connection.lock() {
        *slot = Some(connection.clone());
    }
    if shared.stop.load(Ordering::Acquire) {
        connection.close();
        return;
    }
    if let Err(error) = send_json(&connection, &serde_json::json!({"type":"auth","pin":pin})) {
        shared.update(|s| {
            s.phase = "idle".into();
            s.message = error;
        });
        connection.close();
        return;
    }
    let ack = match connection.receive() {
        Ok(packet) => parse_json(&packet),
        Err(error) => {
            shared.update(|s| {
                s.phase = "idle".into();
                s.message = error;
            });
            connection.close();
            return;
        }
    };
    if ack
        .as_ref()
        .and_then(|v| v.get("type"))
        .and_then(|v| v.as_str())
        != Some("accepted")
    {
        let reason = ack
            .as_ref()
            .and_then(|v| v.get("reason"))
            .and_then(|v| v.as_str())
            .unwrap_or("主机拒绝连接");
        shared.update(|s| {
            s.phase = "idle".into();
            s.message = reason.into();
        });
        connection.close();
        return;
    }
    let control = ack
        .as_ref()
        .and_then(|v| v.get("control"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let width = ack
        .as_ref()
        .and_then(|v| v.get("width"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as u32;
    let height = ack
        .as_ref()
        .and_then(|v| v.get("height"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as u32;
    shared.update(|s| {
        s.phase = "connected".into();
        s.control = control;
        s.width = width;
        s.height = height;
        s.message = "已连接，正在接收桌面".into();
    });

    let mut current_id = None;
    let mut current = Vec::new();
    let mut expected = 0u16;
    let mut received = 0u16;
    let mut frames = 0u32;
    let mut bytes = 0u64;
    let mut report = Instant::now();
    loop {
        match connection.receive() {
            Ok(packet) if packet.len() >= 9 && packet[0] == 1 => {
                let id = u32::from_be_bytes(packet[1..5].try_into().unwrap());
                let index = u16::from_be_bytes(packet[5..7].try_into().unwrap());
                let total = u16::from_be_bytes(packet[7..9].try_into().unwrap());
                if total == 0 {
                    continue;
                }
                if current_id != Some(id) {
                    current_id = Some(id);
                    current.clear();
                    expected = total;
                    received = 0;
                }
                if index != received || total != expected {
                    current.clear();
                    current_id = None;
                    continue;
                }
                current.extend_from_slice(&packet[9..]);
                received += 1;
                if received == total {
                    bytes += current.len() as u64;
                    if let Ok(mut frame) = shared.frame.lock() {
                        *frame = Some(std::mem::take(&mut current));
                    }
                    frames += 1;
                    current_id = None;
                }
            }
            Ok(_) => {}
            Err(error) => {
                if !shared.stop.load(Ordering::Acquire) {
                    shared.update(|s| {
                        s.phase = "idle".into();
                        s.message = format!("连接已断开：{error}");
                        s.fps = 0;
                    });
                }
                break;
            }
        }
        if report.elapsed() >= Duration::from_secs(1) {
            let fps = (frames as f64 / report.elapsed().as_secs_f64()).round() as u32;
            shared.update(|s| {
                s.fps = fps;
                s.bytes = bytes;
            });
            frames = 0;
            bytes = 0;
            report = Instant::now();
        }
    }
    connection.close();
    if let Ok(mut slot) = shared.connection.lock() {
        slot.take();
    }
}

#[tauri::command]
pub fn stop(state: tauri::State<Session>) {
    if let Ok(mut slot) = state.0.lock() {
        if let Some(shared) = slot.take() {
            shared.close();
            shared.update(|s| {
                s.phase = "idle".into();
                s.message = "连接已停止".into();
                s.pin.clear();
                s.fps = 0;
            });
        }
    }
}

#[tauri::command]
pub fn status(state: tauri::State<Session>) -> Status {
    state
        .0
        .lock()
        .ok()
        .and_then(|slot| {
            slot.as_ref()
                .and_then(|s| s.status.lock().ok().map(|v| v.clone()))
        })
        .unwrap_or_default()
}

#[tauri::command]
pub fn frame(state: tauri::State<Session>) -> Response {
    let bytes = state
        .0
        .lock()
        .ok()
        .and_then(|slot| {
            slot.as_ref()
                .and_then(|s| s.frame.lock().ok().and_then(|v| v.clone()))
        })
        .unwrap_or_default();
    Response::new(bytes)
}

#[tauri::command]
pub fn input(state: tauri::State<Session>, message: InputMessage) -> Result<(), String> {
    let shared = state
        .0
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
        .ok_or("当前没有连接")?;
    if shared.stop.load(Ordering::Acquire) {
        return Err("连接已停止".into());
    }
    if !shared.status.lock().map_err(|_| "状态不可用")?.control {
        return Err("主机未授权键鼠控制".into());
    }
    let connection = shared
        .connection
        .lock()
        .map_err(|_| "连接不可用")?
        .clone()
        .ok_or("尚未连接")?;
    let json = serde_json::to_vec(&message).map_err(|e| e.to_string())?;
    let mut packet = Vec::with_capacity(json.len() + 1);
    packet.push(2);
    packet.extend_from_slice(&json);
    connection.send(&packet)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_ip() {
        assert!(socket("localhost").is_err());
        assert!(socket("224.0.0.1").is_err());
        assert!(socket("192.168.1.8").is_ok());
    }

    #[test]
    #[ignore]
    fn refuses_wrong_access_code() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let host = begin_host(listener, true, "123456".into());
        let client = Shared::new(Status::default());
        client_loop(addr, "654321".into(), client.clone());
        assert!(client
            .status
            .lock()
            .unwrap()
            .message
            .contains("访问码不正确"));
        host.close();
    }

    #[test]
    #[ignore]
    fn streams_desktop_over_authenticated_loopback() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let host = begin_host(listener, true, "123456".into());
        let client = Shared::new(Status::default());
        let worker_client = client.clone();
        let worker = thread::spawn(move || client_loop(addr, "123456".into(), worker_client));
        let mut frame_seen = false;
        for _ in 0..150 {
            if client.frame.lock().unwrap().is_some() {
                frame_seen = true;
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        let status = client.status.lock().unwrap().clone();
        assert_eq!(status.phase, "connected", "{}", status.message);
        assert!(status.control);
        assert!(frame_seen, "no frame received");
        let frame = client.frame.lock().unwrap().clone().unwrap();
        assert!(frame.starts_with(&[0xff, 0xd8]));
        let connection = client.connection.lock().unwrap().clone().unwrap();
        let input = serde_json::to_vec(&InputMessage::Wheel { delta: 0 }).unwrap();
        let mut packet = vec![2];
        packet.extend_from_slice(&input);
        connection.send(&packet).unwrap();
        thread::sleep(Duration::from_millis(250));
        client.close();
        worker.join().unwrap();
        host.close();
    }
}
