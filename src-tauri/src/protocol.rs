use snow::{Builder, TransportState};
#[cfg(test)]
use std::net::TcpListener;
use std::{
    io::{Read, Write},
    net::{Shutdown, SocketAddr, TcpStream},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

pub const PORT: u16 = 47991;
const NOISE: &str = "Noise_XX_25519_ChaChaPoly_BLAKE2s";
const MAX_WIRE: usize = 65535;
const TAG: usize = 16;

fn read_exact(
    stream: &mut TcpStream,
    mut bytes: &mut [u8],
    stop: &AtomicBool,
    deadline: Instant,
) -> Result<(), String> {
    while !bytes.is_empty() {
        if stop.load(Ordering::Acquire) {
            return Err("连接已停止".into());
        }
        if Instant::now() >= deadline {
            return Err("接收超时".into());
        }
        match stream.read(bytes) {
            Ok(0) => return Err("对端已关闭连接".into()),
            Ok(n) => bytes = &mut bytes[n..],
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::Interrupted
                ) =>
            {
                continue
            }
            Err(e) => return Err(format!("接收消息失败：{e}")),
        }
    }
    Ok(())
}

fn read_frame(stream: &mut TcpStream, stop: &AtomicBool) -> Result<Vec<u8>, String> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut len = [0u8; 2];
    read_exact(stream, &mut len, stop, deadline)?;
    let len = u16::from_be_bytes(len) as usize;
    if !(TAG..=MAX_WIRE).contains(&len) {
        return Err("消息长度无效".into());
    }
    let mut bytes = vec![0; len];
    read_exact(stream, &mut bytes, stop, deadline)?;
    Ok(bytes)
}

fn write_frame(stream: &mut TcpStream, bytes: &[u8]) -> Result<(), String> {
    if bytes.len() > MAX_WIRE {
        return Err("消息超过协议上限".into());
    }
    stream
        .write_all(&(bytes.len() as u16).to_be_bytes())
        .and_then(|_| stream.write_all(bytes))
        .and_then(|_| stream.flush())
        .map_err(|e| format!("发送消息失败：{e}"))
}

fn handshake(
    stream: &mut TcpStream,
    initiator: bool,
    stop: &AtomicBool,
) -> Result<TransportState, String> {
    let builder = Builder::new(NOISE.parse().map_err(|_| "Noise 参数无效")?);
    let keypair = builder
        .generate_keypair()
        .map_err(|e| format!("生成握手密钥失败：{e}"))?;
    let mut handshake = if initiator {
        builder
            .local_private_key(&keypair.private)
            .build_initiator()
    } else {
        builder
            .local_private_key(&keypair.private)
            .build_responder()
    }
    .map_err(|e| format!("创建握手状态失败：{e}"))?;
    let mut output = vec![0u8; MAX_WIRE];
    if initiator {
        let n = handshake
            .write_message(&[], &mut output)
            .map_err(|e| e.to_string())?;
        write_frame(stream, &output[..n])?;
        let second = read_frame(stream, stop)?;
        handshake
            .read_message(&second, &mut output)
            .map_err(|_| "握手校验失败")?;
        let n = handshake
            .write_message(&[], &mut output)
            .map_err(|e| e.to_string())?;
        write_frame(stream, &output[..n])?;
    } else {
        let first = read_frame(stream, stop)?;
        handshake
            .read_message(&first, &mut output)
            .map_err(|_| "握手校验失败")?;
        let n = handshake
            .write_message(&[], &mut output)
            .map_err(|e| e.to_string())?;
        write_frame(stream, &output[..n])?;
        let third = read_frame(stream, stop)?;
        handshake
            .read_message(&third, &mut output)
            .map_err(|_| "握手确认校验失败")?;
    }
    handshake
        .into_transport_mode()
        .map_err(|e| format!("握手未完成：{e}"))
}

pub struct Connection {
    tx: Mutex<TcpStream>,
    rx: Mutex<TcpStream>,
    noise: Mutex<TransportState>,
    closed: AtomicBool,
}

impl Connection {
    pub fn connect(
        target: SocketAddr,
        timeout: Duration,
        stop: &AtomicBool,
    ) -> Result<Arc<Self>, String> {
        let stream = TcpStream::connect_timeout(&target, timeout)
            .map_err(|e| format!("无法连接 {target}：{e}"))?;
        Self::establish(stream, true, stop)
    }

    pub fn accept(stream: TcpStream, stop: &AtomicBool) -> Result<Arc<Self>, String> {
        Self::establish(stream, false, stop)
    }

    fn establish(
        mut stream: TcpStream,
        initiator: bool,
        stop: &AtomicBool,
    ) -> Result<Arc<Self>, String> {
        stream.set_nodelay(true).map_err(|e| e.to_string())?;
        stream
            .set_read_timeout(Some(Duration::from_millis(200)))
            .map_err(|e| e.to_string())?;
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .map_err(|e| e.to_string())?;
        let noise = handshake(&mut stream, initiator, stop)?;

        let tx = stream.try_clone().map_err(|e| e.to_string())?;
        Ok(Arc::new(Self {
            tx: Mutex::new(tx),
            rx: Mutex::new(stream),
            noise: Mutex::new(noise),
            closed: AtomicBool::new(false),
        }))
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        if let Ok(stream) = self.tx.lock() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    pub fn send(&self, payload: &[u8]) -> Result<(), String> {
        if self.closed.load(Ordering::Acquire) {
            return Err("连接已关闭".into());
        }
        if payload.len() > MAX_WIRE - TAG {
            return Err("单个加密消息过大".into());
        }
        let mut stream = self.tx.lock().map_err(|_| "发送状态不可用")?;
        let mut noise = self.noise.lock().map_err(|_| "加密状态不可用")?;
        let mut cipher = vec![0u8; payload.len() + TAG];
        let n = noise
            .write_message(payload, &mut cipher)
            .map_err(|e| format!("加密失败：{e}"))?;
        drop(noise);
        write_frame(&mut stream, &cipher[..n]).inspect_err(|_| {
            self.closed.store(true, Ordering::Release);
            let _ = stream.shutdown(Shutdown::Both);
        })
    }

    pub fn receive(&self) -> Result<Vec<u8>, String> {
        if self.closed.load(Ordering::Acquire) {
            return Err("连接已关闭".into());
        }
        let cipher = {
            let mut stream = self.rx.lock().map_err(|_| "接收状态不可用")?;
            read_frame(&mut stream, &self.closed)?
        };
        let mut plain = vec![0u8; cipher.len()];
        let mut noise = self.noise.lock().map_err(|_| "加密状态不可用")?;
        let n = noise
            .read_message(&cipher, &mut plain)
            .map_err(|_| "加密消息校验失败")?;
        plain.truncate(n);
        Ok(plain)
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn encrypted_bidirectional_channel() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            let connection = Connection::accept(socket, &AtomicBool::new(false)).unwrap();
            assert_eq!(connection.receive().unwrap(), b"ping");
            connection.send(b"pong").unwrap();
        });
        let client =
            Connection::connect(addr, Duration::from_secs(2), &AtomicBool::new(false)).unwrap();
        client.send(b"ping").unwrap();
        assert_eq!(client.receive().unwrap(), b"pong");
        server.join().unwrap();
    }
}
