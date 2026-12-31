mod moonlight;
use crate::{
    capture::Capturer,
    congestion::Controller,
    input::{Injector, InputMessage},
    protocol::{Connection, PORT},
    target::Target,
    transport::{self, Item, ReceiverLoop},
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

use crate::video::{Decoder, CHUNK as FRAME_CHUNK, CODEC};
const FRAME_INTERVAL: Duration = Duration::from_micros(1_000_000 / 60);

#[derive(Clone, Serialize, Default)]
pub struct Status {
    pub pairing: bool,
    pub phase: String,
    pub message: String,
    pub pin: String,
    pub control: bool,
    pub width: u32,
    pub height: u32,
    pub kbps: u32,
    pub rtt: u32,
    pub hardware: bool,
    pub udp: bool,
    pub repaired: u32,
    pub dropped: u32,
    pub fps: u32,
    pub bytes: u64,
}

struct Shared {
    stop: Arc<AtomicBool>,
    status: Mutex<Status>,
    connection: Mutex<Option<Arc<Connection>>>,
    moon_pin: Mutex<Option<String>>,
    worker: Mutex<Option<thread::JoinHandle<()>>>,
    frame: Mutex<Option<Vec<u8>>>,
}

impl Shared {
    fn new(status: Status) -> Arc<Self> {
        Arc::new(Self {
            stop: Arc::new(AtomicBool::new(false)),
            status: Mutex::new(status),
            connection: Mutex::new(None),
            worker: Mutex::new(None),
            moon_pin: Mutex::new(None),
            frame: Mutex::new(None),
        })
    }

    fn update(&self, change: impl FnOnce(&mut Status)) {
        if let Ok(mut status) = self.status.lock() {
            change(&mut status);
        }
    }

    fn spawn(self: &Arc<Self>, run: impl FnOnce(Arc<Shared>) + Send + 'static) {
        let shared = self.clone();
        *self.worker.lock().unwrap() = Some(thread::spawn(move || run(shared)));
    }

    fn close(&self) {
        self.stop.store(true, Ordering::Release);
        if let Some(connection) = self.connection.lock().unwrap().take() {
            connection.close();
        }
        if let Some(worker) = self.worker.lock().unwrap().take() {
            let _ = worker.join();
        }
    }
}

#[derive(Default)]
pub struct Session(Mutex<Option<Arc<Shared>>>);

#[tauri::command]
pub fn addresses() -> Vec<String> {
    adapter_addresses(false)
}

fn adapter_addresses(tailscale_only: bool) -> Vec<String> {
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
    parse_adapters(&String::from_utf8_lossy(&output.stdout),tailscale_only)
}

fn parse_adapters(output:&str,tailscale_only:bool)->Vec<String>{
    let mut tailscale=false;
    output
        .lines()
        .filter(|line|{
            if !line.starts_with(char::is_whitespace)&&line.trim_end().ends_with(':'){
                tailscale=line.to_ascii_lowercase().contains("tailscale");
            }
            (!tailscale_only||tailscale)&&line.contains("IPv4")
        })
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

fn send_frame(connection: &Connection, unit: &[u8], id: u32) -> Result<(), String> {
    let chunks = unit.chunks(FRAME_CHUNK).collect::<Vec<_>>();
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

struct AccessCode {
    pin: String,
    failures: u8,
}

impl AccessCode {
    fn generate(previous: &str) -> String {
        loop {
            let next = format!("{:06}", rand::thread_rng().gen_range(0..1_000_000));
            if next != previous {
                return next;
            }
        }
    }
}

fn host_connection(
    socket: TcpStream,
    shared: &Arc<Shared>,
    code: &mut AccessCode,
    allow_control: bool,
) {
    let peer = socket
        .peer_addr()
        .map(|a| a.ip().to_string())
        .unwrap_or_default();
    let endpoints = socket.local_addr().ok().zip(socket.peer_addr().ok());
    let result = Connection::accept(socket, &shared.stop);
    let connection = match result {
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
    let requested = auth.unwrap_or_default();
    let supplied = requested.get("pin").and_then(|v| v.as_str()).unwrap_or("");
    if supplied != code.pin {
        code.failures += 1;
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
    code.failures = 0;
    let mbps = requested["mbps"].as_u64().unwrap_or(5).clamp(1, 20) as u32;
    let setup = if requested["codec"] == CODEC {
        Capturer::new(mbps)
    } else {
        Err("请更新两端 LinkPlay 到 H.264 版本".into())
    };
    let mut capture = match setup {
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
    let listener = endpoints
        .filter(|_| requested["udp"] == true)
        .and_then(|(local, peer)| transport::Listener::bind(local, peer));
    if send_json(
        &connection,
        &serde_json::json!({
            "type":"accepted","codec":CODEC,"udp":listener.as_ref().map(|l|&l.offer), "control":allow_control, "width":width, "height":height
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
    let mut udp = match listener {
        Some(listener) => match listener.negotiate(&connection) {
            Ok(v) => v,
            Err(e) => {
                connection.close();
                shared.connection.lock().unwrap().take();
                shared.update(|s| s.message = e);
                return;
            }
        },
        None => None,
    };
    shared.update(|s| {
        s.udp = udp.is_some();
        s.phase = "connected".into();
        s.pin.clear();
        s.message = format!("已连接 {peer}");
        s.control = allow_control;
        s.width = width as u32;
        s.height = height as u32;
    });

    let feedback = requested["feedback"] == true;
    let rate = Arc::new(Mutex::new(Controller::new(mbps)));
    let reader_rate = rate.clone();
    let reader_connection = connection.clone();
    let reader_stop = shared.stop.clone();
    let refresh = Arc::new(AtomicBool::new(false));
    let fallback = Arc::new(AtomicBool::new(false));
    let (idr, tcp) = (refresh.clone(), fallback.clone());
    let input = thread::spawn(move || {
        let mut injector = Injector::default();
        while !reader_stop.load(Ordering::Acquire) && !reader_connection.is_closed() {
            match reader_connection.receive() {
                Ok(packet) if packet.first() == Some(&2) => {
                    if allow_control && !reader_stop.load(Ordering::Acquire) {
                        if let Ok(message) = serde_json::from_slice::<InputMessage>(&packet[1..]) {
                            let _ = injector.apply(message);
                        }
                    }
                }
                Ok(cmd) if feedback && cmd.first() == Some(&8) => {
                    reader_rate.lock().unwrap().feedback(&cmd)
                }
                Ok(cmd) if cmd == [5] => idr.store(true, Ordering::Release),
                Ok(cmd) if cmd == [6] => tcp.store(true, Ordering::Release),
                Ok(_) => {}
                Err(_) => break,
            }
        }
        reader_connection.close();
        injector.release_all();
    });

    let mut last_idr = None;
    let mut heartbeat = Instant::now();
    let mut pending = false;
    let mut frame_id = 0u32;
    let mut frames = 0u32;
    let mut bytes = 0u64;
    let mut last_report = Instant::now();
    while !shared.stop.load(Ordering::Acquire) && !connection.is_closed() {
        let started = Instant::now();
        if udp.is_some() && fallback.load(Ordering::Acquire) {
            if connection.send(&[6]).is_err() {
                break;
            }
            udp = None;
            refresh.store(true, Ordering::Release);
            last_idr = None;
            shared.update(|s| s.udp = false);
        }
        if last_idr.is_none_or(|t: Instant| t.elapsed() >= Duration::from_millis(200))
            && refresh.swap(false, Ordering::AcqRel)
        {
            capture.force_idr();
            pending = true;
            last_idr = Some(Instant::now());
        }
        let kbps = rate.lock().unwrap().kbps;
        if let Err(error) = capture.bitrate(kbps) {
            shared.update(|s| s.message = error);
            break;
        }
        match capture.grab() {
            Ok(changed) if changed || pending => {
                let unit = match capture.encode() {
                    Ok(unit) => unit,
                    Err(error) => {
                        shared.update(|s| s.message = error);
                        break;
                    }
                };
                pending = unit.is_empty();
                if !pending {
                    if shared.stop.load(Ordering::Acquire) {
                        break;
                    }
                    if let Some(sender) = &mut udp {
                        match sender.send(frame_id, &unit, kbps) {
                            Ok(n) => bytes += n,
                            Err(_) => {
                                fallback.store(true, Ordering::Release);
                                continue;
                            }
                        }
                    } else {
                        if send_frame(&connection, &unit, frame_id).is_err() {
                            break;
                        }
                        bytes += (unit.len() + unit.len().div_ceil(FRAME_CHUNK) * 27) as u64;
                    }
                    frame_id = frame_id.wrapping_add(1);
                    frames += 1;
                }
            }
            Ok(_) => {} // No desktop change. Don't encode a duplicate frame.
            Err(error) => {
                shared.update(|s| s.message = error);
                break;
            }
        }
        if heartbeat.elapsed() >= Duration::from_millis(250) {
            let mut mark = vec![3];
            if udp.is_some() {
                mark.extend_from_slice(&frame_id.to_be_bytes());
            }
            if connection.send(&mark).is_err() {
                break;
            }
            if feedback {
                let ping = rate.lock().unwrap().ping();
                if connection.send(&ping).is_err() {
                    break;
                }
            }
            heartbeat = Instant::now();
        }
        if last_report.elapsed() >= Duration::from_secs(1) {
            let fps = (frames as f64 / last_report.elapsed().as_secs_f64()).round() as u32;
            shared.update(|s| {
                s.kbps = kbps;
                s.rtt = rate.lock().unwrap().rtt;
                s.hardware = capture.hardware();
                s.fps = fps;
                s.bytes = (bytes as f64 / last_report.elapsed().as_secs_f64()) as u64;
            });
            frames = 0;
            bytes = 0;
            last_report = Instant::now();
        }
        if let Some(delay) = FRAME_INTERVAL.checked_sub(started.elapsed()) {
            thread::sleep(delay);
        }
    }
    connection.close();
    let _ = input.join();
    if let Ok(mut slot) = shared.connection.lock() {
        slot.take();
    }
    if !shared.stop.load(Ordering::Acquire) {
        code.pin = AccessCode::generate(&code.pin);
        shared.update(|s| {
            s.pin = code.pin.clone();
            s.phase = "listening".into();
            s.message = "控制端已断开，等待新的连接".into();
            s.kbps = 0;
            s.rtt = 0;
            s.hardware = false;
            s.udp = false;
            s.fps = 0;
            s.bytes = 0;
        });
    }
}

fn host_loop(listener: TcpListener, shared: Arc<Shared>, pin: String, control: bool) {
    let mut code = AccessCode { pin, failures: 0 };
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
                host_connection(socket, &shared, &mut code, control);
                if code.failures >= 5 {
                    shared.update(|s| {
                        s.phase = "idle".into();
                        s.pin.clear();
                        s.message = "连续五次访问码错误，共享已停止，请重新开启".into();
                    });
                    break;
                }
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
    shared.spawn(move |worker| host_loop(listener, worker, pin, control));
    shared
}

impl Session {
    fn start(
        &self,
        create: impl FnOnce() -> Result<Arc<Shared>, String>,
    ) -> Result<Status, String> {
        let mut slot = self.0.lock().map_err(|_| "会话状态不可用")?;
        if let Some(active) = slot.as_ref() {
            if active.status.lock().map_err(|_| "状态不可用")?.phase != "idle" {
                return Err("请先停止当前连接".into());
            }
            active.close();
        }
        let shared = create()?;
        let status = shared.status.lock().map_err(|_| "状态不可用")?.clone();
        *slot = Some(shared);
        Ok(status)
    }

    fn stop(&self) {
        let mut slot = self.0.lock().unwrap();
        if let Some(shared) = slot.take() {
            shared.close();
        }
    }

    fn snapshot(&self) -> Status {
        self.0
            .lock()
            .unwrap()
            .as_ref()
            .map(|s| s.status.lock().unwrap().clone())
            .unwrap_or_else(|| Status {
                phase: "idle".into(),
                ..Status::default()
            })
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
    }
}

#[tauri::command]
pub fn moonlight_pin(state: tauri::State<Session>, pin: String) -> Result<(), String> {
    if pin.len() != 4 || !pin.bytes().all(|b| b.is_ascii_digit()) {
        return Err("请输入手机显示的四位 PIN".into());
    }
    let slot = state.0.lock().unwrap();
    let shared = slot
        .as_ref()
        .filter(|s| s.status.lock().unwrap().pairing)
        .ok_or("当前没有配对请求")?;
    *shared.moon_pin.lock().unwrap() = Some(pin);
    Ok(())
}
#[tauri::command]
pub fn start_host(
    state: tauri::State<Session>,
    control: bool,
    moonlight: Option<bool>,
) -> Result<Status, String> {
    if moonlight.unwrap_or(false) {
        return state.start(|| moonlight::begin(control));
    }
    state.start(|| {
        let listener = TcpListener::bind(("0.0.0.0", PORT))
            .map_err(|e| format!("无法监听端口 {PORT}：{e}"))?;
        let pin = AccessCode::generate("");
        Ok(begin_host(listener, control, pin))
    })
}

#[tauri::command]
pub fn connect(
    state: tauri::State<Session>,
    ip: String,
    pin: String,
    mbps: u32,
) -> Result<Status, String> {
    if pin.len() != 6 || !pin.bytes().all(|b| b.is_ascii_digit()) {
        return Err("请输入主机显示的六位访问码".into());
    }
    start_client(&state, Target::parse(&ip)?, pin, mbps)
}

fn start_client(state: &Session, target: Target, pin: String, mbps: u32) -> Result<Status, String> {
    state.start(|| {
        let shared = Shared::new(Status {
            phase: "connecting".into(),
            message: format!("正在连接 {target}"),
            ..Status::default()
        });
        shared.spawn(move |worker| match target.resolve(&worker.stop) {
            Ok(addr) if !worker.stop.load(Ordering::Acquire) => {
                client_loop(addr, pin, worker, mbps)
            }
            Ok(_) => (),
            Err(error) => worker.update(|s| {
                s.phase = "idle".into();
                s.message = error;
            }),
        });
        Ok(shared)
    })
}

fn client_loop(target: SocketAddr, pin: String, shared: Arc<Shared>, mbps: u32) {
    let connection = match Connection::connect(target, Duration::from_secs(5), &shared.stop) {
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
    if let Err(error) = send_json(
        &connection,
        &serde_json::json!({"type":"auth","pin":pin,"feedback":true,"udp":true,"codec":CODEC,"mbps":mbps}),
    ) {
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
    let udp = match ack
        .as_ref()
        .and_then(|v| serde_json::from_value::<transport::Offer>(v["udp"].clone()).ok())
    {
        Some(offer) => match transport::negotiate(target, offer, &connection) {
            Ok(u) => u,
            Err(e) => {
                shared.update(|s| {
                    s.phase = "idle".into();
                    s.message = e;
                });
                connection.close();
                return;
            }
        },
        None => None,
    };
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
        s.udp = udp.is_some();
        s.control = control;
        s.width = width;
        s.height = height;
        s.message = "已连接，正在接收桌面".into();
    });

    let mut decoder = match Decoder::new() {
        Ok(d) if ack.as_ref().is_some_and(|v| v["codec"] == CODEC) => d,
        _ => {
            shared.update(|s| {
                s.phase = "idle".into();
                s.message = "无法建立 H.264 会话，请更新两端 LinkPlay".into()
            });
            connection.close();
            return;
        }
    };
    let mut frames = 0u32;
    let mut bytes = 0u64;
    let mut report = Instant::now();
    let mut receiver = ReceiverLoop::new(connection.clone(), udp);
    loop {
        let result = match receiver.next() {
            Ok(Item::Control(p)) if p.len() == 13 && p[0] == 7 => {
                let stats = receiver.stats().map(|q| q.sample()).unwrap_or_default();
                let (reply, kbps, rtt) = Controller::reply(&p, stats);
                shared.update(|s| {
                    s.kbps = kbps;
                    s.rtt = rtt;
                });
                connection.send(&reply).map(|_| None)
            }
            Ok(Item::Control(p)) if p == [3] => Ok(None),
            Ok(Item::Control(p)) if p == [6] => {
                shared.update(|s| s.udp = false);
                Ok(None)
            }
            Ok(Item::Control(p)) => {
                bytes += p.len() as u64 + 18;
                decoder.push(&p)
            }
            Ok(Item::Video(unit)) => match decoder.decode(&unit) {
                Ok(Some(pixels)) => Ok(Some(pixels)),
                _ => {
                    receiver.recover();
                    Ok(None)
                }
            },
            Ok(Item::Tick) => Ok(None),
            Err(e) => Err(e),
        };
        match result {
            Ok(Some(pixels)) => {
                *shared.frame.lock().unwrap() = Some(pixels);
                frames += 1;
            }
            Ok(None) => {}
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
            // Keep the reverse channel alive even during read-only viewing.
            if connection.send(&[3]).is_err() {
                shared.update(|s| {
                    s.phase = "idle".into();
                    s.message = "连接已中断".into();
                });
                break;
            }
            bytes += std::mem::take(&mut receiver.bytes);
            #[cfg(test)]
            println!(
                "received {} frames, {} bytes in {:?}",
                frames,
                bytes,
                report.elapsed()
            );
            let fps = (frames as f64 / report.elapsed().as_secs_f64()).round() as u32;
            shared.update(|s| {
                s.fps = fps;
                if let Some(q) = receiver.stats() {
                    s.repaired = q.repaired;
                    s.dropped = q.dropped;
                }
                s.bytes = (bytes as f64 / report.elapsed().as_secs_f64()) as u64;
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
    state.stop();
}

#[tauri::command]
pub fn status(state: tauri::State<Session>) -> Status {
    state.snapshot()
}

#[tauri::command]
pub fn frame(state: tauri::State<Session>, shared: bool) -> Response {
    let mut bytes = state
        .0
        .lock()
        .ok()
        .and_then(|slot| {
            slot.as_ref()
                .and_then(|s| s.frame.lock().ok().and_then(|mut v| v.take()))
        })
        .unwrap_or_default();
    if shared && bytes.len() > 8 && crate::display::publish(&bytes[8..]) {
        bytes.truncate(8);
    }
    Response::new(bytes)
}

#[tauri::command]
pub fn input(state: tauri::State<Session>, message: InputMessage) -> Result<(), String> {
    send_input(&state, message)
}

fn send_input(state: &Session, message: InputMessage) -> Result<(), String> {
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
        assert!(Target::parse("localhost").is_err());
        assert!(Target::parse("224.0.0.1").is_err());
        assert!(Target::parse("192.168.1.8").is_ok());
    }

    #[test]
    fn retry_and_rebind_after_stop() {
        let session = Session::default();
        assert_eq!(session.snapshot().phase, "idle");
        session
            .start(|| {
                Ok(Shared::new(Status {
                    phase: "idle".into(),
                    message: "failed".into(),
                    ..Status::default()
                }))
            })
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        session
            .start(|| Ok(begin_host(listener, false, "123456".into())))
            .unwrap();
        assert!(session.start(|| panic!("duplicate worker")).is_err());
        let _silent = TcpStream::connect(addr).unwrap();
        thread::sleep(Duration::from_millis(100));
        let start = Instant::now();
        session.stop();
        assert!(start.elapsed() < Duration::from_secs(2));
        assert_eq!(session.snapshot().phase, "idle");
        TcpListener::bind(addr).unwrap();
    }

    #[test]
    fn five_wrong_codes_stop_sharing() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let host = begin_host(listener, false, "123456".into());
        for _ in 0..5 {
            client_loop(addr, "000000".into(), Shared::new(Status::default()), 5);
        }
        for _ in 0..100 {
            if host.status.lock().unwrap().phase == "idle" {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(host.status.lock().unwrap().phase, "idle");
        assert!(host.status.lock().unwrap().pin.is_empty());
        host.close();
    }

    #[test]
    fn refuses_wrong_access_code() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let host = begin_host(listener, true, "123456".into());
        let client = Shared::new(Status::default());
        client_loop(addr, "654321".into(), client.clone(), 5);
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
    fn switch_roles_after_read_only_stream() {
        fn wait_for(session: &Session, phase: &str) {
            let started = Instant::now();
            loop {
                let status = session.snapshot();
                if status.phase == phase {
                    return;
                }
                assert!(
                    started.elapsed() < Duration::from_secs(8),
                    "waiting for {phase}: {}",
                    status.message
                );
                thread::sleep(Duration::from_millis(30));
            }
        }
        let a = Session::default();
        let b = Session::default();
        for (host, client, control) in [(&a, &b, false), (&b, &a, true)] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            host.start(|| Ok(begin_host(listener, control, "123456".into())))
                .unwrap();
            start_client(client, Target::Address(addr), "000000".into(), 5).unwrap();
            wait_for(client, "idle");
            assert!(client.snapshot().message.contains("访问码不正确"));
            start_client(client, Target::Address(addr), "123456".into(), 5).unwrap();
            wait_for(client, "connected");
            assert_eq!(client.snapshot().control, control);
            assert_eq!(
                send_input(client, InputMessage::Wheel { delta: 0 }).is_ok(),
                control
            );
            if !control {
                thread::sleep(Duration::from_secs(6));
                assert_eq!(client.snapshot().phase, "connected");
                assert!((500..=5000).contains(&client.snapshot().kbps));
                assert!(client
                    .0
                    .lock()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .frame
                    .lock()
                    .unwrap()
                    .is_some());
                println!("read-only FPS {}", client.snapshot().fps);
                client.stop();
                wait_for(host, "listening");
                assert_ne!(host.snapshot().pin, "123456");
                start_client(client, Target::Address(addr), "123456".into(), 5).unwrap();
                wait_for(client, "idle");
                assert!(client.snapshot().message.contains("访问码不正确"));
                host.stop();
            } else {
                wait_for(host, "connected");
                host.stop();
                wait_for(client, "idle");
                client.stop();
            }
            assert_eq!(a.snapshot().phase, "idle");
            assert_eq!(b.snapshot().phase, "idle");
        }
    }

    #[test]
    #[ignore]
    fn streams_desktop_over_authenticated_loopback() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let host = begin_host(listener, true, "123456".into());
        let client = Shared::new(Status::default());
        let worker_client = client.clone();
        let worker = thread::spawn(move || client_loop(addr, "123456".into(), worker_client, 5));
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
        assert!(status.udp, "expected authenticated UDP media");
        assert!(frame_seen, "no frame received");
        let frame = client.frame.lock().unwrap().clone().unwrap();
        let w = u32::from_le_bytes(frame[0..4].try_into().unwrap());
        let h = u32::from_le_bytes(frame[4..8].try_into().unwrap());
        assert_eq!(w, status.width.min(1280) & !1);
        assert_eq!(h, status.height * w / status.width & !1);
        assert_eq!(frame.len(), (8 + 4 * w * h) as usize);
        assert!(frame[8..].chunks_exact(4).all(|p| p[3] == 255));
        let connection = client.connection.lock().unwrap().clone().unwrap();
        // Force a live path switch; the first TCP frame must be decodable.
        client.frame.lock().unwrap().take();
        connection.send(&[6]).unwrap();
        for _ in 0..100 {
            if !client.status.lock().unwrap().udp && client.frame.lock().unwrap().is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(30));
        }
        assert!(!client.status.lock().unwrap().udp);
        assert!(client.frame.lock().unwrap().is_some());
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
