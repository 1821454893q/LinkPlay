//! Video datagrams. Independent authentication lets us recover around a lost packet.
use chacha20poly1305::{aead::AeadInPlace, ChaCha20Poly1305, KeyInit};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

const PAYLOAD: usize = 1152;
const GROUP: usize = 8;
const PARITY: u16 = 1 << 15;
const LIMIT: usize = 2 * 1024 * 1024;
const WINDOW: u32 = 5;
const WAIT: Duration = Duration::from_millis(45);
const HEADER: usize = 14;

fn nonce(header: &[u8]) -> [u8; 12] {
    let mut n = [0; 12];
    n[..6].copy_from_slice(&header[..6]);
    n
}

// One session key, one direction. Never reuse a (frame, shard) pair.
pub struct Sender {
    cipher: ChaCha20Poly1305,
    next: u32,
    epoch: Instant,
}
impl Sender {
    pub fn new(key: &[u8; 32]) -> Self {
        Self {
            cipher: ChaCha20Poly1305::new(key.into()),
            next: 0,
            epoch: Instant::now(),
        }
    }
    pub fn send(
        &mut self,
        id: u32,
        frame: &[u8],
        mut emit: impl FnMut(&[u8]) -> std::io::Result<()>,
    ) -> std::io::Result<u64> {
        if id != self.next || id == u32::MAX || frame.is_empty() || frame.len() > LIMIT {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        self.next += 1;
        let mut bytes = 0;
        let mut packet = Vec::with_capacity(1200);
        let mut shard = |index: u16, data: &[u8]| {
            packet.clear();
            packet.extend_from_slice(&id.to_be_bytes());
            packet.extend_from_slice(&index.to_be_bytes());
            packet.extend_from_slice(&(frame.len() as u32).to_be_bytes());
            packet.extend_from_slice(&(self.epoch.elapsed().as_millis() as u32).to_be_bytes());
            packet.extend_from_slice(data);
            let (head, body) = packet.split_at_mut(HEADER);
            let tag = self
                .cipher
                .encrypt_in_place_detached((&nonce(head)).into(), head, body)
                .map_err(|_| std::io::Error::other("UDP encryption"))?;
            packet.extend_from_slice(&tag);
            bytes += packet.len() as u64;
            emit(&packet)
        };
        for (g, block) in frame.chunks(GROUP * PAYLOAD).enumerate() {
            let mut xor = [0u8; PAYLOAD];
            for (i, data) in block.chunks(PAYLOAD).enumerate() {
                for (a, b) in xor.iter_mut().zip(data) {
                    *a ^= b;
                }
                shard((g * GROUP + i) as u16, data)?;
            }
            shard(PARITY | g as u16, &xor[..block.len().min(PAYLOAD)])?;
        }
        Ok(bytes)
    }
}

struct Frame {
    first: Instant,
    progress: Instant,
    len: usize,
    data: Vec<Option<Vec<u8>>>,
    parity: Vec<Option<Vec<u8>>>,
    missing: usize,
}
impl Frame {
    fn new(first: Instant, len: usize) -> Self {
        let count = len.div_ceil(PAYLOAD);
        Self {
            first,
            progress: first,
            len,
            data: vec![None; count],
            parity: vec![None; count.div_ceil(GROUP)],
            missing: count,
        }
    }
    fn add(&mut self, index: u16, body: &[u8]) -> bool {
        let i = (index & !PARITY) as usize;
        let g = if index & PARITY != 0 {
            if self.parity[i].is_some() {
                return false;
            }
            self.parity[i] = Some(body.to_vec());
            i
        } else {
            if self.data[i].is_some() {
                return false;
            }
            self.data[i] = Some(body.to_vec());
            self.missing -= 1;
            i / GROUP
        };
        if self.parity[g].is_none() {
            return false;
        }
        let range = g * GROUP..((g + 1) * GROUP).min(self.data.len());
        let mut absent = range.clone().filter(|&i| self.data[i].is_none());
        let Some(lost) = absent.next() else {
            return false;
        };
        if absent.next().is_some() {
            return false;
        }
        let mut recovered = self.parity[g].take().unwrap();
        for piece in self.data[range].iter().flatten() {
            for (a, b) in recovered.iter_mut().zip(piece) {
                *a ^= b;
            }
        }
        recovered.truncate((self.len - lost * PAYLOAD).min(PAYLOAD));
        self.data[lost] = Some(recovered);
        self.missing -= 1;
        true
    }
}

pub enum Event {
    Frame(Vec<u8>),
    Gap,
}
pub struct Queue {
    cipher: ChaCha20Poly1305,
    frames: BTreeMap<u32, Frame>,
    next: u32,
    // A reliable watermark detects loss of an entire frame, including the last
    // update before a static desktop.
    watermark: u32,
    gap_since: Option<Instant>,
    skipped: bool,
    pub repaired: u32,
    pub dropped: u32,
    pub packets: u32,
    epoch: Instant,
    min_transit: i64,
    delay: u32,
    last_media: Option<Instant>,
}
impl Queue {
    pub fn new(key: &[u8; 32]) -> Self {
        Self {
            cipher: ChaCha20Poly1305::new(key.into()),
            frames: BTreeMap::new(),
            next: 0,
            watermark: 0,
            gap_since: None,
            skipped: false,
            repaired: 0,
            dropped: 0,
            packets: 0,
            epoch: Instant::now(),
            min_transit: i64::MAX,
            delay: 0,
            last_media: None,
        }
    }
    pub fn sample(&self) -> crate::congestion::Sample {
        let recent = self
            .last_media
            .is_some_and(|t| t.elapsed() < Duration::from_millis(400));
        crate::congestion::Sample {
            packets: self.packets,
            repaired: self.repaired,
            dropped: self.dropped,
            delay: if recent { self.delay } else { 0 },
        }
    }
    pub fn watermark(&mut self, next: u32, now: Instant) {
        self.watermark = self.watermark.max(next);
        if self.watermark > self.next {
            self.gap_since.get_or_insert(now);
        }
    }
    pub fn push(&mut self, packet: &mut [u8], now: Instant) -> bool {
        if !(HEADER + 17..=HEADER + 16 + PAYLOAD).contains(&packet.len()) {
            return false;
        }
        let (head, rest) = packet.split_at_mut(HEADER);
        let (body, tag) = rest.split_at_mut(rest.len() - 16);
        if self
            .cipher
            .decrypt_in_place_detached((&nonce(head)).into(), head, body, (&*tag).into())
            .is_err()
        {
            return false;
        }
        let id = u32::from_be_bytes(head[..4].try_into().unwrap());
        let index = u16::from_be_bytes(head[4..6].try_into().unwrap());
        let len = u32::from_be_bytes(head[6..10].try_into().unwrap()) as usize;
        if id < self.next || id == u32::MAX || len == 0 || len > LIMIT {
            return false;
        }
        let pos =
            (index & !PARITY) as usize * PAYLOAD * if index & PARITY != 0 { GROUP } else { 1 };
        if pos >= len || body.len() != (len - pos).min(PAYLOAD) {
            return false;
        }
        let stamp = u32::from_be_bytes(head[10..14].try_into().unwrap());
        let elapsed = now.saturating_duration_since(self.epoch).as_millis() as u32;
        let transit = elapsed.wrapping_sub(stamp) as i32 as i64;
        self.min_transit = self.min_transit.min(transit);
        self.last_media = Some(now);
        let excess = (transit - self.min_transit).min(5000) as u32;
        self.delay = (self.delay * 3 + excess) / 4;
        if id - self.next >= WINDOW {
            let start = id - WINDOW + 1;
            self.dropped = self.dropped.saturating_add(start - self.next);
            self.skipped = true;
            self.next = start;
            self.frames.retain(|k, _| *k >= start);
            self.gap_since = Some(now);
        }
        self.watermark(id + 1, now);
        let f = self
            .frames
            .entry(id)
            .or_insert_with(|| Frame::new(now, len));
        if f.len != len {
            return false;
        }
        f.progress = now;
        self.packets = self.packets.saturating_add(1);
        self.repaired += u32::from(f.add(index, body));
        true
    }

    pub fn poll(&mut self, now: Instant) -> Option<Event> {
        if std::mem::take(&mut self.skipped) {
            return Some(Event::Gap);
        }
        if self.next >= self.watermark {
            return None;
        }
        if self.frames.get(&self.next).is_some_and(|f| f.missing == 0) {
            let f = self.frames.remove(&self.next).unwrap();
            self.next += 1;
            self.gap_since = self.frames.first_key_value().map(|(_, f)| f.first);
            let mut unit = Vec::with_capacity(f.len);
            for part in f.data.into_iter().flatten() {
                unit.extend(part);
            }
            return Some(Event::Frame(unit));
        }
        let since = *self.gap_since.get_or_insert(now);
        // A paced IDR can last longer than the reorder budget. While this
        // is the newest frame, measure inactivity instead of total send time.
        let since = if self.next + 1 == self.watermark {
            self.frames.get(&self.next).map_or(since, |f| {
                f.progress.min(f.first + Duration::from_millis(1500))
            })
        } else {
            since
        };
        if now.saturating_duration_since(since) < WAIT {
            return None;
        }
        let next = self
            .frames
            .range((self.next + 1)..)
            .next()
            .map_or(self.watermark, |(&id, _)| id);
        self.dropped = self.dropped.saturating_add(next - self.next);
        self.frames.remove(&self.next);
        self.next = next;
        self.gap_since = self.frames.first_key_value().map(|(_, f)| f.first);
        Some(Event::Gap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn packets(frame: &[u8]) -> Vec<Vec<u8>> {
        let mut packets = vec![];
        Sender::new(&[7; 32])
            .send(0, frame, |p| {
                assert!(p.len() <= 1200);
                packets.push(p.to_vec());
                Ok(())
            })
            .unwrap();
        packets
    }
    #[test]
    fn loss_reorder_duplicate_and_corruption() {
        let now = Instant::now();
        for len in [32, 1152, 2300, 9216, 19123, 65000] {
            let frame = (0..len).map(|i| (i * 19) as u8).collect::<Vec<_>>();
            let packets = packets(&frame);
            for lost in 0..packets.len() {
                let mut q = Queue::new(&[7; 32]);
                let mut bad = packets[lost].clone();
                bad[10] ^= 1;
                assert!(!q.push(&mut bad, now));
                for (i, p) in packets.iter().enumerate().rev() {
                    if i != lost {
                        q.push(&mut p.clone(), now);
                        q.push(&mut p.clone(), now);
                    }
                }
                let Some(Event::Frame(data)) = q.poll(now) else {
                    panic!("lost {lost}")
                };
                assert_eq!(data, frame);
                assert!(!q.push(&mut packets[lost].clone(), now));
            }
        }
    }
    #[test]
    fn paced_keyframe_is_not_mistaken_for_a_gap() {
        let now = Instant::now();
        let frame = vec![56; 60_000];
        let mut q = Queue::new(&[7; 32]);
        let mut result = None;
        for (i, mut p) in packets(&frame).into_iter().enumerate() {
            let time = now + Duration::from_millis(10 * i as u64);
            q.push(&mut p, time);
            match q.poll(time) {
                Some(Event::Gap) => panic!("false loss while the frame is still arriving"),
                Some(Event::Frame(data)) => result = Some(data),
                None => {}
            }
        }
        assert_eq!(result, Some(frame));
        assert_eq!(q.dropped, 0);
    }

    #[test]
    fn expires_burst_and_missing_tail() {
        let now = Instant::now();
        let mut q = Queue::new(&[7; 32]);
        for mut packet in packets(&vec![23; 4100]).into_iter().skip(2) {
            q.push(&mut packet, now);
        }
        assert!(q.poll(now + Duration::from_millis(25)).is_none());
        assert!(matches!(q.poll(now + WAIT), Some(Event::Gap)));
        q.watermark(2, now + WAIT);
        assert!(matches!(q.poll(now + WAIT * 2), Some(Event::Gap)));
        assert_eq!(q.dropped, 2);
    }
}
