//! Sender-side rate control. Control RTT and relative media transit time
//! use local monotonic clocks; no wall-clock synchronization is necessary.
use std::time::{Duration, Instant};

#[derive(Default, Clone, Copy)]
pub struct Sample {
    pub packets: u32,
    pub repaired: u32,
    pub dropped: u32,
    pub delay: u32,
}
pub struct Controller {
    ceiling: u32,
    pub kbps: u32,
    pub rtt: u32,
    min_rtt: u32,
    previous: Sample,
    bad: u8,
    good: u8,
    last_cut: Option<Instant>,
    epoch: Instant,
    last_echo: Option<u32>,
}

fn read(bytes: &[u8], pos: usize) -> u32 {
    u32::from_be_bytes(bytes[pos..pos + 4].try_into().unwrap())
}
impl Controller {
    pub fn new(mbps: u32) -> Self {
        let ceiling = mbps.clamp(1, 20) * 1000;
        Self {
            ceiling,
            kbps: ceiling,
            rtt: 0,
            min_rtt: u32::MAX,
            previous: Sample::default(),
            bad: 0,
            good: 0,
            last_cut: None,
            epoch: Instant::now(),
            last_echo: None,
        }
    }
    pub fn ping(&self) -> Vec<u8> {
        let mut out = vec![7];
        for value in [self.epoch.elapsed().as_millis() as u32, self.kbps, self.rtt] {
            out.extend_from_slice(&value.to_be_bytes());
        }
        out
    }
    pub fn reply(ping: &[u8], stats: Sample) -> (Vec<u8>, u32, u32) {
        let mut out = vec![8];
        for v in [
            read(ping, 1),
            stats.packets,
            stats.repaired,
            stats.dropped,
            stats.delay,
        ] {
            out.extend_from_slice(&v.to_be_bytes());
        }
        (out, read(ping, 5), read(ping, 9))
    }
    pub fn feedback(&mut self, msg: &[u8]) {
        if msg.len() != 21 || msg[0] != 8 {
            return;
        }
        let stamp = read(msg, 1);
        let delay = (self.epoch.elapsed().as_millis() as u32).wrapping_sub(stamp);
        if delay > 5000
            || self
                .last_echo
                .is_some_and(|s| !(150..=i32::MAX as u32).contains(&stamp.wrapping_sub(s)))
        {
            return;
        }
        self.last_echo = Some(stamp);
        self.adjust(
            Instant::now(),
            delay,
            Sample {
                packets: read(msg, 5),
                repaired: read(msg, 9),
                dropped: read(msg, 13),
                delay: read(msg, 17),
            },
        );
    }

    fn adjust(&mut self, now: Instant, rtt: u32, sample: Sample) {
        self.min_rtt = self.min_rtt.min(rtt);
        self.rtt = if self.rtt == 0 {
            rtt
        } else {
            (3 * self.rtt + rtt + 2) / 4
        };
        let old = std::mem::replace(&mut self.previous, sample);
        let packets = sample.packets.saturating_sub(old.packets);
        let repairs = sample.repaired.saturating_sub(old.repaired);
        let gap = sample.dropped > old.dropped;
        let queue_ms = rtt.saturating_sub(self.min_rtt).max(sample.delay);
        let losses = repairs >= 2 && repairs.saturating_mul(100) >= packets.saturating_mul(3);
        if gap || losses || queue_ms > 35 {
            self.bad = self.bad.saturating_add(1);
            self.good = 0;
            if (gap || losses || self.bad >= 2)
                && self
                    .last_cut
                    .is_none_or(|t| now.duration_since(t) >= Duration::from_millis(500))
            {
                self.kbps = (self.kbps * 7 / 10).max(500);
                self.last_cut = Some(now);
                self.bad = 0;
            }
        } else {
            self.bad = 0;
            if queue_ms < 15 && repairs == 0 {
                self.good += 1;
                if self.good >= 4 {
                    self.kbps = (self.kbps + (self.kbps / 12).max(100)).min(self.ceiling);
                    self.good = 0;
                }
            } else {
                self.good = 0;
            }
        }
    }
}

// Allow a small burst, then pace the remaining shards, including parity.
// Accumulated debt carries across frames. No unbounded send queue.
pub struct Pacer {
    due: Instant,
}
impl Pacer {
    pub fn new() -> Self {
        Self {
            due: Instant::now(),
        }
    }
    pub fn schedule(&mut self, now: Instant, wire_bytes: usize, kbps: u32) -> Duration {
        let interval = Duration::from_micros((wire_bytes as u64 * 8000) / kbps.max(1) as u64);
        let wait = self
            .due
            .saturating_duration_since(now)
            .saturating_sub(Duration::from_millis(5));
        self.due = self.due.max(now) + interval;
        wait
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn constrained_path_then_recovery() {
        let t = Instant::now();
        let mut c = Controller::new(5);
        let mut sample = Sample::default();
        for n in 0..9 {
            sample.packets += 100;
            if n == 1 {
                sample.repaired += 5
            }
            if n == 3 {
                sample.dropped += 1
            }
            c.adjust(
                t + Duration::from_millis(n * 250),
                if n < 4 { 30 } else { 95 },
                sample,
            );
        }
        println!("5000 -> {} kbps under loss and increased RTT", c.kbps);
        assert!((500..2000).contains(&c.kbps));
        for n in 9..180 {
            c.adjust(t + Duration::from_millis(n * 250), 30, sample);
            assert!(c.kbps <= 5000);
        }
        assert_eq!(c.kbps, 5000);
    }
    #[test]
    fn media_delay_reduces_rate_without_tcp_loss() {
        let mut c = Controller::new(2);
        let t = Instant::now();
        for i in 0..20 {
            c.adjust(
                t + Duration::from_millis(i * 250),
                40,
                Sample {
                    delay: 60,
                    ..Default::default()
                },
            )
        }
        assert_eq!(c.kbps, 500);
    }
    #[test]
    fn paces_bursts_across_frames() {
        let mut p = Pacer::new();
        let now = Instant::now();
        assert_eq!(p.schedule(now, 1000, 1000), Duration::ZERO);
        assert_eq!(p.schedule(now, 1000, 1000), Duration::from_millis(3));
        assert_eq!(p.schedule(now, 1000, 1000), Duration::from_millis(11));
        assert_eq!(
            p.schedule(now + Duration::from_secs(1), 1000, 1000),
            Duration::ZERO
        );
    }
}
