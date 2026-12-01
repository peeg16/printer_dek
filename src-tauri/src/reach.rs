//! Is each listed printer answering right now, and how quickly? A timed TCP
//! connect to its print ports. The response time stands in for "how close":
//! a printer on the same Wi-Fi answers in a few milliseconds, one behind
//! another router or a slow link takes longer. (A network can't tell the
//! physical distance in metres.)

use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use serde::Serialize;

/// IPP, raw (JetDirect / ESC/POS) and the web page, in that order.
const PORTS: [u16; 3] = [631, 9100, 80];
const TIMEOUT: Duration = Duration::from_millis(900);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reach {
    /// The address asked about, as given.
    pub host: String,
    pub online: bool,
    /// Best connect time in milliseconds, when online.
    pub ms: Option<f64>,
}

fn resolve(host: &str, port: u16) -> Option<SocketAddr> {
    let host = host.trim_end_matches('.');
    // Prefer IPv4: it's what printers answer on reliably.
    let addrs: Vec<SocketAddr> = (host, port).to_socket_addrs().ok()?.collect();
    addrs.iter().find(|a| a.is_ipv4()).or(addrs.first()).copied()
}

fn connect_ms(addr: &SocketAddr) -> Option<f64> {
    let start = Instant::now();
    TcpStream::connect_timeout(addr, TIMEOUT).ok()?;
    Some(start.elapsed().as_secs_f64() * 1000.0)
}

/// Check one printer. The first connect can include address lookup on the
/// network (ARP), so the faster of two tries is reported.
pub fn check(host: &str) -> Reach {
    let target = crate::hosts::best(host);
    for port in PORTS {
        let Some(addr) = resolve(&target, port) else { break };
        if let Some(first) = connect_ms(&addr) {
            let ms = connect_ms(&addr).map_or(first, |second| first.min(second));
            return Reach { host: host.to_string(), online: true, ms: Some((ms * 10.0).round() / 10.0) };
        }
    }
    Reach { host: host.to_string(), online: false, ms: None }
}

/// Check many printers at once (each in its own thread; lists are short).
pub fn check_all(hosts: &[String]) -> Vec<Reach> {
    std::thread::scope(|s| {
        let handles: Vec<_> = hosts.iter().take(64).map(|h| s.spawn(move || check(h))).collect();
        handles.into_iter().filter_map(|h| h.join().ok()).collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn unreachable_is_offline() {
        // TEST-NET-1: reserved, never routed.
        let r = check("192.0.2.1");
        assert!(!r.online);
        assert!(r.ms.is_none());
    }

    #[test]
    fn unresolvable_is_offline() {
        assert!(!check("no-such-printer.invalid").online);
    }

    #[test]
    fn listening_port_is_online_and_timed() {
        // Only meaningful if 631 is free to bind here; skip otherwise.
        let Ok(_l) = TcpListener::bind("127.0.0.1:631") else { return };
        let r = check("127.0.0.1");
        assert!(r.online);
        assert!(r.ms.unwrap() < 900.0);
    }
}
