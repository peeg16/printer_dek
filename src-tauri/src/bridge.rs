//! Link bridge: reach a printer that only has a self-assigned IPv4 address.
//!
//! A printer that got no address from the router gives itself one in
//! 169.254.0.0/16. macOS reaches those on the local network; Windows (and some
//! Linux setups) don't once they have a normal address, so every program there
//! fails. The printer still has an IPv6 link-local address (fe80::…), which
//! every system reaches, but that needs an interface ("scope") that URLs and
//! HTTP clients can't carry.
//!
//! So: find which interface reaches the printer over IPv6, then listen on a
//! private loopback address (127.77.x.y, this computer only) on the printer's
//! ports and relay each connection to the printer. The rest of the app just
//! connects to 127.77.x.y as if it were the printer. No admin rights, no
//! settings on the computer or the printer.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, SocketAddrV6, TcpListener, TcpStream};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::Duration;

/// Web page / LEDM / eSCL, HTTPS, IPP, raw printing.
pub const PORTS: [u16; 4] = [80, 443, 631, 9100];
const PROBE_TIMEOUT: Duration = Duration::from_millis(900);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Can this computer open a TCP connection to `ip` on one of the printer ports?
pub fn reachable(ip: IpAddr) -> bool {
    [631u16, 80, 9100]
        .iter()
        .any(|&p| TcpStream::connect_timeout(&SocketAddr::new(ip, p), PROBE_TIMEOUT).is_ok())
}

/// The interface index through which `v6` (a link-local address) answers.
pub fn find_scope(v6: Ipv6Addr) -> Option<u32> {
    let mut scopes: Vec<u32> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| !i.is_loopback())
        .filter(|i| matches!(i.addr, if_addrs::IfAddr::V6(ref a) if a.ip.segments()[0] & 0xffc0 == 0xfe80))
        .filter_map(|i| i.index)
        .collect();
    scopes.sort_unstable();
    scopes.dedup();
    scopes.into_iter().find(|&scope| {
        [631u16, 80, 9100].iter().any(|&p| {
            TcpStream::connect_timeout(&SocketAddr::V6(SocketAddrV6::new(v6, p, 0, scope)), PROBE_TIMEOUT).is_ok()
        })
    })
}

static NEXT: AtomicU32 = AtomicU32::new(1);

/// Start relaying a private loopback address to `[v6%scope]` on each of
/// `ports` (local port → printer port). Returns the loopback address, or
/// None when no port could be opened.
pub fn start(v6: Ipv6Addr, scope: u32, ports: &[(u16, u16)]) -> Option<Ipv4Addr> {
    for _ in 0..16 {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let local = Ipv4Addr::new(127, 77, (n >> 8) as u8, (n & 0xff) as u8);
        if let Some(ip) = start_on(local, v6, scope, ports) {
            return Some(ip);
        }
    }
    None
}

/// Same, on a given loopback address (127.0.0.1 in development checks).
pub fn start_on(local: Ipv4Addr, v6: Ipv6Addr, scope: u32, ports: &[(u16, u16)]) -> Option<Ipv4Addr> {
    let mut opened = 0;
    for &(local_port, remote_port) in ports {
        let Ok(listener) = TcpListener::bind((local, local_port)) else { continue };
        opened += 1;
        let remote = SocketAddr::V6(SocketAddrV6::new(v6, remote_port, 0, scope));
        thread::spawn(move || {
            for client in listener.incoming().flatten() {
                thread::spawn(move || relay(client, remote));
            }
        });
    }
    if opened == 0 {
        return None;
    }
    eprintln!("[bridge] {local} → [{v6}%{scope}] ({opened} port(s))");
    Some(local)
}

fn relay(client: TcpStream, remote: SocketAddr) {
    let Ok(server) = TcpStream::connect_timeout(&remote, CONNECT_TIMEOUT) else {
        let _ = client.shutdown(Shutdown::Both);
        return;
    };
    let _ = client.set_nodelay(true);
    let _ = server.set_nodelay(true);
    let (Ok(c2), Ok(s2)) = (client.try_clone(), server.try_clone()) else { return };
    let up = thread::spawn(move || pipe(client, s2));
    pipe(server, c2);
    let _ = up.join();
}

/// Copy one direction until it ends, then close the other side's write half.
fn pipe(mut from: TcpStream, mut to: TcpStream) {
    let mut buf = [0u8; 16 * 1024];
    loop {
        match from.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if to.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
        }
    }
    let _ = to.shutdown(Shutdown::Write);
}
