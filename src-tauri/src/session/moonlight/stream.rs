use super::*;
use aes_gcm::{aead::AeadInPlace, Aes128Gcm, KeyInit};
use rusty_enet::{Event, HostSettings};
use std::net::UdpSocket;

pub(super) struct Launch {
    pub peer: IpAddr,
    pub created: Instant,
    video: UdpSocket,
    _audio: UdpSocket,
    control: UdpSocket,
    key: [u8; 16],
    size: usize,
    fps: u32,
    mbps: u32,
}
pub(super) struct Active {
    pub cancel: Arc<AtomicBool>,
    pub worker: thread::JoinHandle<Result<(), String>>,
}

impl Launch {
    pub fn new(ip: IpAddr, peer: IpAddr, key: [u8; 16]) -> io::Result<Self> {
        let video = UdpSocket::bind((ip, 47998))?;
        video.set_nonblocking(true)?;
        Ok(Self {
            peer,
            created: Instant::now(),
            video,
            _audio: UdpSocket::bind((ip, 48000))?,
            control: UdpSocket::bind((ip, 47999))?,
            key,
            size: 0,
            fps: 60,
            mbps: 5,
        })
    }
    pub fn rtsp(&mut self, r: Request, w: &mut impl Write) -> io::Result<bool> {
        let mut headers = String::new();
        let mut body = "";
        let mut play = false;
        match r.verb.as_str() {
            "OPTIONS" => {}
            "DESCRIBE" => {
                body="v=0\r\na=x-ss-general.featureFlags:0\r\na=x-ss-general.encryptionSupported:1\r\na=x-ss-general.encryptionRequested:1\r\n";
            }
            "SETUP" => {
                let port = if r.path.contains("audio") {
                    48000
                } else if r.path.contains("video") {
                    47998
                } else {
                    47999
                };
                headers =
                    format!("Session: 1;timeout=90\r\nTransport: unicast;server_port={port}\r\n");
            }
            "ANNOUNCE" => {
                let attr = |name: &str| {
                    r.body
                        .lines()
                        .find_map(|line| line.strip_prefix(name)?.trim().parse::<u32>().ok())
                };
                let size = attr("a=x-nv-video[0].packetSize:").unwrap_or(0);
                if !(256..=1500).contains(&size)
                    || attr("a=x-ss-general.encryptionEnabled:").unwrap_or(0) & 1 == 0
                {
                    write!(w, "RTSP/1.0 400 Bad Request\r\nCSeq: {}\r\n\r\n", r.seq)?;
                    return Ok(false);
                }
                self.size = size as usize;
                self.fps = attr("a=x-nv-video[0].maxFPS:").unwrap_or(60).clamp(10, 60);
                self.mbps = (attr("a=x-ml-video.configuredBitrateKbps:").unwrap_or(5000) / 1000)
                    .clamp(1, 20);
            }
            "PLAY" if self.size != 0 => play = true,
            _ => {
                write!(w, "RTSP/1.0 400 Bad Request\r\nCSeq: {}\r\n\r\n", r.seq)?;
                return Ok(false);
            }
        }
        write!(
            w,
            "RTSP/1.0 200 OK\r\nCSeq: {}\r\n{headers}Content-Length: {}\r\n\r\n{body}",
            r.seq,
            body.len()
        )?;
        Ok(play)
    }

    pub fn play(self, shared: Arc<Shared>, control: bool) -> Active {
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let worker = thread::spawn(move || self.run(shared, control, &stop));
        Active { cancel, worker }
    }

    fn run(self, shared: Arc<Shared>, control: bool, cancel: &AtomicBool) -> Result<(), String> {
        let mut enet = rusty_enet::Host::new(
            self.control,
            HostSettings {
                peer_limit: 1,
                ..Default::default()
            },
        )
        .map_err(|_| "ENet 初始化失败")?;
        let mut capture = Capturer::new(self.mbps)?;
        let mut injector = Injector::default();
        let mut cipher = Control::new(&self.key);
        let mut destination = None;
        let mut last_control = Instant::now();
        let mut confirmed = false;
        let mut force = true;
        let mut seeded = false;
        let mut seq = 0u32;
        let mut frame = 0u32;
        let start = Instant::now();
        let mut next = start;
        let mut stats = start;
        let (mut frames, mut bytes) = (0, 0);
        while !shared.stop.load(Ordering::Acquire) && !cancel.load(Ordering::Acquire) {
            for _ in 0..64 {
                match enet.service().map_err(|e| e.to_string())? {
                    Some(Event::Connect { peer, .. }) => {
                        if peer.address().map(|a| a.ip()) != Some(self.peer) {
                            peer.disconnect_now(0);
                        }
                    }
                    Some(Event::Disconnect { .. }) => return Ok(()),
                    Some(Event::Receive { peer, packet, .. }) => {
                        if peer.address().map(|a| a.ip()) != Some(self.peer) {
                            continue;
                        }
                        if let Some((kind, payload)) = cipher.open(packet.data()) {
                            confirmed = true;
                            last_control = Instant::now();
                            match kind {
                                0x0302 => force = true,
                                0x0206 if control => {
                                    if let Some(msg) = input(&payload) {
                                        injector.apply(msg)?;
                                    }
                                }
                                _ => (),
                            }
                        }
                    }
                    None => break,
                }
            }
            if last_control.elapsed() > Duration::from_secs(10)
                || (destination.is_none() && start.elapsed() > Duration::from_secs(12))
            {
                return Err("未收到 Moonlight 控制或视频握手，请检查 UDP 端口".into());
            }
            let mut ping = [0; 64];
            if let Ok((4, addr)) = self.video.recv_from(&mut ping) {
                if addr.ip() == self.peer && &ping[..4] == b"PING" && destination.is_none() {
                    destination = Some(addr);
                }
            }
            let Some(addr) = destination.filter(|_| confirmed && Instant::now() >= next) else {
                thread::sleep(Duration::from_millis(1));
                continue;
            };
            next = Instant::now() + Duration::from_micros(1_000_000 / self.fps as u64);
            seeded |= capture.grab()?;
            if !seeded {
                continue;
            }
            if force {
                capture.force_idr();
            }
            let data = capture.encode()?;
            if data.is_empty() {
                continue;
            }
            frame = frame.wrapping_add(1);
            let timestamp = (start.elapsed().as_micros() * 9 / 100) as u32;
            send_frame(&data, self.size, frame, timestamp, &mut seq, |packet| {
                if shared.stop.load(Ordering::Acquire) || cancel.load(Ordering::Acquire) {
                    return Err("已停止".to_owned());
                }
                bytes += self
                    .video
                    .send_to(packet, addr)
                    .map_err(|e| e.to_string())? as u64;
                Ok(())
            })?;
            force = false;
            frames += 1;
            if frame == 1 || stats.elapsed() >= Duration::from_secs(1) {
                let (w, h) = capture.encoded_size();
                shared.update(|s| {
                    s.phase = "connected".into();
                    s.udp = true;
                    s.message = format!("Moonlight · {}", self.peer);
                    s.width = w;
                    s.height = h;
                    s.hardware = capture.hardware();
                    s.bytes = bytes;
                    s.fps = frames;
                });
                frames = 0;
                bytes = 0;
                stats = Instant::now();
            }
        }
        Ok(())
    }
}

// RTP fixed header + 4-byte extension + 16-byte NV video header.
// Sequence numbers wrap at 16 bits on RTP and 24 bits inside NV.
fn send_frame(
    data: &[u8],
    size: usize,
    frame: u32,
    time: u32,
    seq: &mut u32,
    mut send: impl FnMut(&[u8]) -> Result<(), String>,
) -> Result<(), String> {
    let chunk = size - 16;
    let count = (data.len() + 8).div_ceil(chunk);
    let blocks = count.div_ceil(255);
    if blocks > 4 {
        return Err("视频帧过大，请降低码率".into());
    }
    let idr = data
        .windows(4)
        .any(|w| w[..3] == [0, 0, 1] && w[3] & 31 == 5);
    let mut unit = vec![1, 0, 0, if idr { 2 } else { 1 }, 0, 0, 0, 0];
    unit[4..6].copy_from_slice(&((((data.len() + 7) % chunk) + 1) as u16).to_le_bytes());
    unit.extend(data);
    let mut packet = vec![0; size + 16];
    packet[0] = 0x90;
    packet[4..8].copy_from_slice(&time.to_be_bytes());
    packet[20..24].copy_from_slice(&frame.to_le_bytes());
    packet[26] = 0x10;
    for (i, payload) in unit.chunks(chunk).enumerate() {
        let block = i / 255;
        let index = i % 255;
        let n = (count - block * 255).min(255);
        packet[2..4].copy_from_slice(&(*seq as u16).to_be_bytes());
        packet[16..20].copy_from_slice(&(*seq << 8).to_le_bytes());
        packet[24] = 1 | if index == 0 { 4 } else { 0 } | if index + 1 == n { 2 } else { 0 };
        packet[27] = ((block << 4) | ((blocks - 1) << 6)) as u8;
        packet[28..32].copy_from_slice(&(((index << 12) | (n << 22)) as u32).to_le_bytes());
        packet[32..32 + payload.len()].copy_from_slice(payload);
        packet[32 + payload.len()..].fill(0);
        send(&packet)?;
        *seq = seq.wrapping_add(1);
    }
    Ok(())
}

struct Control {
    cipher: Aes128Gcm,
    highest: u32,
    seen: u64,
}
impl Control {
    fn new(key: &[u8; 16]) -> Self {
        Self {
            cipher: Aes128Gcm::new(key.into()),
            highest: 0,
            seen: 0,
        }
    }
    fn open(&mut self, msg: &[u8]) -> Option<(u16, Vec<u8>)> {
        if msg.len() < 28
            || msg[..2] != [1, 0]
            || u16::from_le_bytes(msg[2..4].try_into().ok()?) as usize + 4 != msg.len()
        {
            return None;
        }
        let seq = u32::from_le_bytes(msg[4..8].try_into().ok()?);
        let back = self.highest.saturating_sub(seq);
        if back >= 64 || (seq <= self.highest && self.seen & (1 << back) != 0) {
            return None;
        }
        let mut iv = [0; 12];
        iv[..4].copy_from_slice(&msg[4..8]);
        iv[10..].copy_from_slice(b"CC");
        let mut data = msg[24..].to_vec();
        self.cipher
            .decrypt_in_place_detached((&iv).into(), &[], &mut data, (&msg[8..24]).into())
            .ok()?;
        if seq > self.highest {
            self.seen = self.seen.checked_shl(seq - self.highest).unwrap_or(0);
            self.highest = seq;
        }
        self.seen |= 1 << back;
        if u16::from_le_bytes(data[2..4].try_into().ok()?) as usize != data.len() - 4 {
            return None;
        }
        Some((u16::from_le_bytes([data[0], data[1]]), data.split_off(4)))
    }
}
fn input(d: &[u8]) -> Option<InputMessage> {
    if d.len() < 8 || u32::from_be_bytes(d[..4].try_into().ok()?) as usize != d.len() - 4 {
        return None;
    }
    let kind = u32::from_le_bytes(d[4..8].try_into().ok()?);
    let be = |i: usize| i16::from_be_bytes([d[i], d[i + 1]]);
    match kind {
        3 | 4 if d.len() >= 11 => Some(InputMessage::Key {
            vk: d[9] as u16,
            down: kind == 3,
        }),
        5 if d.len() >= 18 && be(14) > 0 && be(16) > 0 => Some(InputMessage::Move {
            x: be(8) as f64 / be(14) as f64,
            y: be(10) as f64 / be(16) as f64,
        }),
        7 if d.len() >= 12 => Some(InputMessage::Relative {
            dx: be(8),
            dy: be(10),
        }),
        8 | 9 if d.len() >= 9 && (1..=3).contains(&d[8]) => Some(InputMessage::Button {
            button: d[8] - 1,
            down: kind == 8,
        }),
        10 if d.len() >= 10 => Some(InputMessage::Wheel {
            delta: be(8) as i32,
        }),
        _ => None,
    }
}
