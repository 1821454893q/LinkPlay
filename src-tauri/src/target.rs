use crate::protocol::PORT;
use std::{
    fmt,
    net::{Ipv4Addr, SocketAddr, ToSocketAddrs},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

pub enum Target {
    Address(SocketAddr),
    MagicDns(String),
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Address(addr) => addr.fmt(f),
            Self::MagicDns(name) => f.write_str(name),
        }
    }
}

fn valid_label(s: &str) -> bool {
    (1..=63).contains(&s.len())
        && !s.starts_with('-')
        && !s.ends_with('-')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

impl Target {
    pub fn parse(input: &str) -> Result<Self, String> {
        let input = input.trim();
        if let Ok(ip) = input.parse::<Ipv4Addr>() {
            if ip.is_unspecified() || ip.is_broadcast() || ip.is_multicast() {
                return Err("请输入单台电脑的 IPv4 地址".into());
            }
            return Ok(Self::Address((ip, PORT).into()));
        }
        let name = input
            .strip_suffix('.')
            .unwrap_or(input)
            .to_ascii_lowercase();
        let valid = match name.split_once('.') {
            None => {
                valid_label(&name)
                    && name != "localhost"
                    && !name.bytes().all(|b| b.is_ascii_digit())
            }
            Some((host, domain)) => {
                valid_label(host) && domain.strip_suffix(".ts.net").is_some_and(valid_label)
            }
        };
        if !valid {
            return Err("请输入 IPv4、Tailscale 设备名或完整的 .ts.net 域名".into());
        }
        Ok(Self::MagicDns(name))
    }

    pub fn resolve(self, stop: &AtomicBool) -> Result<SocketAddr, String> {
        let name = match self {
            Self::Address(addr) => return Ok(addr),
            Self::MagicDns(name) => name,
        };
        // Windows DNS can outlive a cancelled session. Only the session worker may connect.
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let query = if name.contains('.') {
                format!("{name}.")
            } else {
                name
            };
            let result = (query.as_str(), PORT)
                .to_socket_addrs()
                .ok()
                .and_then(tail_address);
            let _ = tx.send(result);
        });
        for _ in 0..100 {
            if stop.load(Ordering::Acquire) {
                return Err("连接已取消".into());
            }
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Some(addr)) => return Ok(addr),
                Ok(None) | Err(mpsc::RecvTimeoutError::Disconnected) => return Err(
                    "未解析到 Tailscale IPv4，请检查设备名和 MagicDNS，或直接输入对方的 Tailscale IP".into()),
                Err(mpsc::RecvTimeoutError::Timeout) => (),
            }
        }
        Err("设备名解析超时，请检查 Tailscale 和 MagicDNS".into())
    }
}

// Short names may also match a LAN DNS suffix. Only accept Tailscale's IPv4 range.
fn tail_address(mut addresses: impl Iterator<Item = SocketAddr>) -> Option<SocketAddr> {
    addresses.find(
        |addr| matches!(addr, SocketAddr::V4(v4) if matches!(v4.ip().octets(), [100,64..=127,_,_])),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_machine_names_and_rooted_fqdns() {
        for input in [
            "game-pc",
            "  GAME-PC.Tail123.ts.net. ",
            "game-pc.tail123.ts.net",
        ] {
            assert!(matches!(Target::parse(input), Ok(Target::MagicDns(_))));
        }
        for input in [
            "",
            "-bad",
            "bad-",
            "a b",
            "pc:47991",
            "https://pc",
            "pc.lan",
            "pc..ts.net",
            "pc.ts.net",
            "pc.tail.ts.net.example",
            "192.168.1.999",
            &"a".repeat(64),
        ] {
            assert!(Target::parse(input).is_err(), "{input}");
        }
    }

    #[test]
    fn ignores_lan_and_ipv6_dns_answers() {
        let addresses = [
            "[::1]:1",
            "192.168.1.1:1",
            "100.63.255.255:1",
            "100.128.0.0:1",
            "100.64.0.1:1",
            "100.127.255.254:1",
        ]
        .map(|s| s.parse().unwrap());
        assert!(tail_address(addresses[..4].iter().copied()).is_none());
        assert_eq!(tail_address(addresses.into_iter()), Some(addresses[4]));
        assert_eq!(
            tail_address(addresses[5..].iter().copied()),
            Some(addresses[5])
        );
    }
}
