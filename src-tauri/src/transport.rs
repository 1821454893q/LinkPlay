use crate::{
    hardware::has_nal,
    protocol::Connection,
    udp::{Event, Queue, Sender},
};
use serde::{Deserialize, Serialize};
use std::{
    io,
    net::{SocketAddr, UdpSocket},
    sync::{
        mpsc::{self, Receiver, TryRecvError},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Serialize, Deserialize)]
pub struct Offer {
    key: [u8; 32],
    probe: [u8; 16],
}
pub struct Listener {
    pub offer: Offer,
    socket: UdpSocket,
    peer: SocketAddr,
}
pub struct VideoSender {
    socket: UdpSocket,
    packets: Sender,
    pacer: crate::congestion::Pacer,
    control: Arc<Connection>,
}
impl Listener {
    pub fn bind(local: SocketAddr, peer: SocketAddr) -> Option<Self> {
        let socket = UdpSocket::bind(local).ok()?;
        socket
            .set_read_timeout(Some(Duration::from_millis(60)))
            .ok()?;
        socket
            .set_write_timeout(Some(Duration::from_millis(50)))
            .ok()?;
        Some(Self {
            socket,
            peer,
            offer: Offer {
                key: rand::random(),
                probe: rand::random(),
            },
        })
    }

    // The probe and key are delivered over the authenticated control channel.
    // Verify bidirectional reachability before transmitting any video.
    pub fn negotiate(self, control: &Arc<Connection>) -> Result<Option<VideoSender>, String> {
        let mut buf = [0; 32];
        let challenge: [u8; 16] = rand::random();
        let started = Instant::now();
        let mut reachable = false;
        while started.elapsed() < Duration::from_millis(900) && !control.is_closed() {
            if let Ok((n, addr)) = self.socket.recv_from(&mut buf) {
                if addr.ip() != self.peer.ip() || buf[..n] != self.offer.probe {
                    continue;
                }
                if self.socket.connect(addr).is_err() {
                    break;
                }
                for _ in 0..3 {
                    let _ = self.socket.send(&challenge);
                }
                reachable = true;
                break;
            }
        }
        let reply = control.receive()?;
        let ok = reachable && reply == challenge;
        control.send(&[4, ok as u8])?;
        Ok(ok.then(|| VideoSender {
            socket: self.socket,
            packets: Sender::new(&self.offer.key),
            pacer: crate::congestion::Pacer::new(),
            control: control.clone(),
        }))
    }
}
impl VideoSender {
    pub fn send(&mut self, id: u32, unit: &[u8], kbps: u32) -> io::Result<u64> {
        let start = Instant::now();
        self.packets.send(id, unit, |p| {
            if start.elapsed() > Duration::from_millis(1400) {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let wait = self.pacer.schedule(Instant::now(), p.len() + 28, kbps);
            if wait >= Duration::from_millis(1) {
                thread::sleep(wait);
            }
            if self.control.is_closed() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            self.socket.send(p).map(|_| ())
        })
    }
}

fn probe(target: SocketAddr, offer: &Offer) -> Option<(UdpSocket, [u8; 16])> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect(target).ok()?;
    let _ = socket2::SockRef::from(&socket).set_recv_buffer_size(2 * 1024 * 1024);
    socket
        .set_read_timeout(Some(Duration::from_millis(140)))
        .ok()?;
    let mut bytes = [0u8; 32];
    for _ in 0..5 {
        socket.send(&offer.probe).ok()?;
        if let Ok(16) = socket.recv(&mut bytes) {
            socket
                .set_read_timeout(Some(Duration::from_millis(5)))
                .ok()?;
            return Some((socket, bytes[..16].try_into().unwrap()));
        }
    }
    None
}

pub fn negotiate(
    target: SocketAddr,
    offer: Offer,
    control: &Connection,
) -> Result<Option<(UdpSocket, Queue)>, String> {
    let result = probe(target, &offer);
    control.send(result.as_ref().map_or(&[][..], |(_, id)| id.as_slice()))?;
    let ack = control.receive()?;
    match ack.as_slice() {
        [4, 0] => Ok(None),
        [4, 1] => result
            .map(|(s, _)| Some((s, Queue::new(&offer.key))))
            .ok_or_else(|| "UDP 探测异常".into()),
        _ => Err("视频通道协商失败".into()),
    }
}

pub enum Item {
    Control(Vec<u8>),
    Video(Vec<u8>),
    Tick,
}
type Packet = Result<Vec<u8>, String>;

pub struct ReceiverLoop {
    control: Arc<Connection>,
    udp: Option<(UdpSocket, Queue)>,
    inbox: Option<Receiver<Packet>>,
    reader: Option<thread::JoinHandle<()>>,
    waiting: Option<Instant>,
    last_request: Option<Instant>,
    pub bytes: u64,
}

impl ReceiverLoop {
    pub fn new(control: Arc<Connection>, udp: Option<(UdpSocket, Queue)>) -> Self {
        let mut state = Self {
            control,
            udp,
            inbox: None,
            reader: None,
            waiting: None,
            last_request: None,
            bytes: 0,
        };
        if state.udp.is_some() {
            // Read TCP concurrently so an idle control channel never stalls video.
            let (tx, rx) = mpsc::sync_channel(8);
            let c = state.control.clone();
            state.reader = Some(thread::spawn(move || loop {
                let p = c.receive();
                let done = p.is_err();
                if tx.send(p).is_err() || done {
                    break;
                }
            }));
            state.inbox = Some(rx);
        }
        state
    }
    pub fn stats(&self) -> Option<&Queue> {
        self.udp.as_ref().map(|(_, q)| q)
    }
    pub fn recover(&mut self) {
        self.waiting.get_or_insert_with(Instant::now);
    }
    pub fn next(&mut self) -> Result<Item, String> {
        let Some(rx) = self.inbox.as_ref() else {
            return self.control.receive().map(Item::Control);
        };
        let Some((socket, queue)) = &mut self.udp else {
            return rx.recv().map_err(|_| "控制通道断开")?.map(Item::Control);
        };
        let now = Instant::now();
        match rx.try_recv() {
            Ok(packet) => {
                let packet = packet?;
                match packet.as_slice() {
                    [3, a, b, c, d] => queue.watermark(u32::from_be_bytes([*a, *b, *c, *d]), now),
                    [6] => {
                        self.udp = None;
                        return Ok(Item::Control(packet));
                    }
                    _ => return Ok(Item::Control(packet)),
                }
            }
            Err(TryRecvError::Disconnected) => return Err("控制通道断开".into()),
            Err(TryRecvError::Empty) => {}
        }
        if let Some(start) = self.waiting {
            if self
                .last_request
                .is_none_or(|last| now.duration_since(last) >= Duration::from_millis(250))
            {
                self.control
                    .send(if now.duration_since(start) >= Duration::from_secs(1) {
                        &[6]
                    } else {
                        &[5]
                    })?;
                self.last_request = Some(now);
            }
        }
        match queue.poll(now) {
            Some(Event::Gap) => {
                self.recover();
                return Ok(Item::Tick);
            }
            Some(Event::Frame(unit)) => {
                if self.waiting.is_some() {
                    if !has_nal(&unit, 5) {
                        return Ok(Item::Tick);
                    }
                    self.waiting = None;
                }
                return Ok(Item::Video(unit));
            }
            None => {}
        }
        let mut packet = [0u8; 1200];
        match socket.recv(&mut packet) {
            Ok(n) => {
                if n > 16 {
                    self.bytes += n as u64;
                }
                queue.push(&mut packet[..n], Instant::now());
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) => {}
            Err(_) => {
                self.control.send(&[6])?;
                self.udp = None;
            }
        }
        Ok(Item::Tick)
    }
}
impl Drop for ReceiverLoop {
    fn drop(&mut self) {
        self.control.close();
        drop(self.inbox.take());
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{net::TcpListener, sync::atomic::AtomicBool};

    #[test]
    fn encrypted_loss_recovery_and_tcp_failover() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (tcp, peer) = listener.accept().unwrap();
            let c = Connection::accept(tcp, &AtomicBool::new(false)).unwrap();
            let listener = Listener::bind(addr, peer).unwrap();
            c.send(&serde_json::to_vec(&listener.offer).unwrap())
                .unwrap();
            let mut stream = listener.negotiate(&c).unwrap().unwrap();
            // Simulate delay, a single loss, then two losses in one group.
            thread::sleep(Duration::from_millis(30));
            for id in 0..2 {
                let mut i = 0;
                stream
                    .packets
                    .send(id, &vec![id as u8; 4000], |p| {
                        i += 1;
                        if i > id + 1 {
                            stream.socket.send(p)?;
                        }
                        Ok(())
                    })
                    .unwrap();
            }
            assert_eq!(c.receive().unwrap(), [5]);
            stream.send(2, &[0, 0, 1, 0x41], 5000).unwrap(); // dependent frame is unusable
            stream.send(3, &[0, 0, 1, 0x65], 5000).unwrap();
            // Complete outage including the last update. No more video follows.
            c.send(&[3, 0, 0, 0, 5]).unwrap();
            loop {
                let request = c.receive().unwrap();
                if request == [6] {
                    break;
                }
                assert_eq!(request, [5]);
            }
            c.send(&[6]).unwrap();
            c.send(&[1, 9]).unwrap();
        });
        let c = Connection::connect(addr, Duration::from_secs(2), &AtomicBool::new(false)).unwrap();
        let offer = serde_json::from_slice(&c.receive().unwrap()).unwrap();
        let path = negotiate(addr, offer, &c).unwrap();
        let mut receiver = ReceiverLoop::new(c, path);
        let mut video = vec![];
        let start = Instant::now();
        loop {
            assert!(start.elapsed() < Duration::from_secs(4));
            match receiver.next().unwrap() {
                Item::Video(v) => video.push(v),
                Item::Control(p) if p == [6] => break,
                _ => {}
            }
        }
        assert_eq!(video, vec![vec![0; 4000], vec![0, 0, 1, 0x65]]);
        assert!(matches!(receiver.next(),Ok(Item::Control(p)) if p==[1,9]));
        server.join().unwrap();
    }
}
