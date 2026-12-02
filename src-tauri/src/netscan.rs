//! Fallback discovery: look for printer ports on the network.
//!
//! Bonjour only finds devices that advertise themselves, on this network
//! segment; many office printers have it turned off. Here we try a TCP connect
//! to the IPP (631) and raw JetDirect (9100) ports of:
//! - every address on this computer's own subnets (narrowed to a /24),
//! - devices this computer recently talked to (its ARP table), which catches
//!   printers on odd addresses such as self-assigned 169.254.x.x,
//! - extra ranges the user lists, for printers on other subnets.
//!
//! Only private (RFC 1918) and link-local networks are scanned, never the internet.

use std::collections::BTreeSet;
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::Mutex;
use std::time::Duration;

pub const IPP_PORT: u16 = 631;
pub const RAW_PORT: u16 = 9100;
const CONNECT_TIMEOUT: Duration = Duration::from_millis(400);
const WORKERS: usize = 128;
/// Largest user range (a /22), and most addresses a search tries in all.
pub const MAX_RANGE: usize = 1024;
pub const MAX_TARGETS: usize = 4096;

/// Factory addresses common POS receipt printers ship with (Epson TM, Star,
/// Bixolon, Xprinter, Rongta, HPRT, Citizen…). Tried on every search.
pub const FACTORY_DEFAULTS: [&str; 14] = [
    "192.168.192.168",
    "192.168.123.100",
    "192.168.1.87",
    "192.168.1.100",
    "192.168.1.200",
    "192.168.1.114",
    "192.168.0.87",
    "192.168.0.100",
    "192.168.0.200",
    "192.168.10.200",
    "192.168.100.100",
    "192.168.1.9",
    "192.168.123.101",
    "10.0.0.100",
];

/// An address with at least one printer port open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub ip: Ipv4Addr,
    pub ipp: bool,
    pub raw: bool,
}

/// Every host on the private IPv4 networks this computer is attached to.
pub fn local_targets() -> Vec<Ipv4Addr> {
    let mut set = BTreeSet::new();
    if let Ok(ifaces) = if_addrs::get_if_addrs() {
        for iface in ifaces {
            if iface.is_loopback() {
                continue;
            }
            if let if_addrs::IfAddr::V4(v4) = iface.addr {
                set.extend(subnet_hosts(v4.ip, v4.netmask));
            }
        }
    }
    set.into_iter().collect()
}

/// Second pass on networks larger than a /24 (common in offices: 10.x/16,
/// 172.16.x/20…): the rest of the /22 around this computer, i.e. the three
/// neighbouring /24 blocks. Scanned after the first pass so early results
/// stay quick.
pub fn wider_targets() -> Vec<Ipv4Addr> {
    let mut set = BTreeSet::new();
    let mut own = BTreeSet::new();
    if let Ok(ifaces) = if_addrs::get_if_addrs() {
        for iface in ifaces {
            if iface.is_loopback() {
                continue;
            }
            if let if_addrs::IfAddr::V4(v4) = iface.addr {
                own.insert(v4.ip);
                set.extend(wider_hosts(v4.ip, v4.netmask));
            }
        }
    }
    set.into_iter().filter(|ip| !own.contains(ip)).take(MAX_TARGETS).collect()
}

/// The /22 around `ip` minus its own /24, only when the network itself is
/// larger than a /24 (else those addresses aren't on this network).
pub fn wider_hosts(ip: Ipv4Addr, netmask: Ipv4Addr) -> Vec<Ipv4Addr> {
    let prefix = u32::from(netmask).count_ones();
    if !ip.is_private() || prefix >= 24 {
        return vec![];
    }
    let wide = prefix.max(22);
    let mask = u32::MAX << (32 - wide);
    let net = u32::from(ip) & mask;
    let broadcast = net | !mask;
    let own24 = u32::from(ip) & 0xFFFF_FF00;
    (net + 1..broadcast)
        .filter(|h| h & 0xFFFF_FF00 != own24)
        .map(Ipv4Addr::from)
        .filter(|h| scannable(*h))
        .collect()
}

/// Host addresses of `ip`'s subnet, excluding `ip` itself. Networks larger
/// than a /24 are narrowed to the /24 around `ip` so a scan stays a few
/// seconds long. Public addresses return nothing: we never scan the internet.
pub fn subnet_hosts(ip: Ipv4Addr, netmask: Ipv4Addr) -> Vec<Ipv4Addr> {
    if !ip.is_private() {
        return vec![];
    }
    let prefix = u32::from(netmask).count_ones().max(24);
    if prefix >= 31 {
        return vec![];
    }
    let mask = u32::MAX << (32 - prefix);
    let net = u32::from(ip) & mask;
    let broadcast = net | !mask;
    (net + 1..broadcast).map(Ipv4Addr::from).filter(|h| *h != ip).collect()
}

/// Scannable: private networks and link-local, never this machine or the internet.
fn scannable(ip: Ipv4Addr) -> bool {
    (ip.is_private() || ip.is_link_local()) && !ip.is_broadcast() && ip.octets()[3] != 0 && ip.octets()[3] != 255
}

/// A user range: `192.168.1.0/24` (prefix 22–32), `10.0.0.10-10.0.0.50`,
/// `10.0.0.10-50`, or one address. At most `MAX_RANGE` addresses.
pub fn parse_range(text: &str) -> Result<Vec<Ipv4Addr>, String> {
    let t = text.trim();
    let addr = |s: &str| s.trim().parse::<Ipv4Addr>().map_err(|_| format!("not an IPv4 address: {s}"));
    let (first, last) = if let Some((ip, prefix)) = t.split_once('/') {
        let ip = addr(ip)?;
        let prefix: u32 = prefix.trim().parse().map_err(|_| format!("bad prefix in {t}"))?;
        if !(22..=32).contains(&prefix) {
            return Err(format!("{t}: use /22 or smaller (at most {MAX_RANGE} addresses)"));
        }
        let mask = if prefix == 0 { 0 } else { u32::MAX << (32 - prefix) };
        let net = u32::from(ip) & mask;
        let broadcast = net | !mask;
        if prefix >= 31 { (net, broadcast) } else { (net + 1, broadcast - 1) }
    } else if let Some((a, b)) = t.split_once('-') {
        let a = addr(a)?;
        let b = if b.contains('.') {
            addr(b)?
        } else {
            let last: u8 = b.trim().parse().map_err(|_| format!("bad range end in {t}"))?;
            let o = a.octets();
            Ipv4Addr::new(o[0], o[1], o[2], last)
        };
        (u32::from(a), u32::from(b))
    } else {
        let ip = u32::from(addr(t)?);
        (ip, ip)
    };
    if last < first {
        return Err(format!("{t}: range ends before it starts"));
    }
    if (last - first) as usize >= MAX_RANGE {
        return Err(format!("{t}: more than {MAX_RANGE} addresses"));
    }
    let ips: Vec<Ipv4Addr> = (first..=last).map(Ipv4Addr::from).collect();
    if !ips.iter().all(|ip| ip.is_private() || ip.is_link_local()) {
        return Err(format!("{t}: only private networks (10.x, 172.16–31.x, 192.168.x, 169.254.x)"));
    }
    Ok(ips.into_iter().filter(|ip| scannable(*ip)).collect())
}

/// IPv4 neighbours with a known hardware address, from `arp -an` (macOS,
/// Linux), `arp -a` (Windows) or /proc/net/arp (Linux).
pub fn parse_arp(text: &str) -> Vec<Ipv4Addr> {
    let mut out = BTreeSet::new();
    for line in text.lines() {
        let l = line.to_ascii_lowercase();
        if l.contains("incomplete") || l.contains("ff:ff:ff:ff:ff:ff") || l.contains("ff-ff-ff-ff-ff-ff") {
            continue;
        }
        // A hardware address on the line: xx:xx:… or xx-xx-… (Windows).
        let has_mac = l.split_whitespace().any(|w| {
            let parts: Vec<&str> = w.split([':', '-']).collect();
            parts.len() == 6 && parts.iter().all(|p| !p.is_empty() && p.len() <= 2 && p.chars().all(|c| c.is_ascii_hexdigit()))
                && parts.iter().any(|p| p.chars().any(|c| c != '0'))
        });
        if !has_mac {
            continue;
        }
        if let Some(ip) = l
            .split(|c: char| c.is_whitespace() || c == '(' || c == ')')
            .find_map(|w| w.parse::<Ipv4Addr>().ok())
            .filter(|ip| scannable(*ip))
        {
            out.insert(ip);
        }
    }
    out.into_iter().collect()
}

/// Devices this computer recently talked to.
pub fn arp_neighbors() -> Vec<Ipv4Addr> {
    if let Ok(t) = std::fs::read_to_string("/proc/net/arp") {
        return parse_arp(&t);
    }
    let args: &[&str] = if cfg!(windows) { &["-a"] } else { &["-an"] };
    let mut cmd = std::process::Command::new("arp");
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // no console window
    }
    cmd.output().map(|o| parse_arp(&String::from_utf8_lossy(&o.stdout))).unwrap_or_default()
}

/// Everything a search tries: own subnets, ARP neighbours and the user's
/// ranges, without duplicates, at most `MAX_TARGETS`. Invalid ranges are
/// returned as messages instead.
pub fn targets(extra: &[String]) -> (Vec<Ipv4Addr>, Vec<String>) {
    let own: BTreeSet<Ipv4Addr> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i.addr {
            if_addrs::IfAddr::V4(v4) => Some(v4.ip),
            _ => None,
        })
        .collect();
    let mut errors = vec![];
    let mut seen = BTreeSet::new();
    let mut list = vec![];
    let mut add = |ips: Vec<Ipv4Addr>| {
        for ip in ips {
            if !own.contains(&ip) && seen.insert(ip) && list.len() < MAX_TARGETS {
                list.push(ip);
            }
        }
    };
    // Devices Windows found over WSD, neighbours and the user's ranges first:
    // they are few and most likely printers.
    add(crate::installed::wsd_addresses());
    add(arp_neighbors());
    // Receipt printers often keep their factory address in another range;
    // found whenever the network routes to it (else the self-test guide helps).
    add(FACTORY_DEFAULTS.iter().filter_map(|a| a.parse().ok()).collect());
    for r in extra.iter().filter(|r| !r.trim().is_empty()) {
        match parse_range(r) {
            Ok(ips) => add(ips),
            Err(e) => errors.push(e),
        }
    }
    add(local_targets());
    (list, errors)
}

/// Blocking; run on a worker thread. A /24 takes about 4 seconds.
pub fn scan(targets: Vec<Ipv4Addr>) -> Vec<Hit> {
    let queue = Mutex::new(targets.into_iter());
    let hits = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..WORKERS {
            s.spawn(|| loop {
                let next = queue.lock().unwrap_or_else(|e| e.into_inner()).next();
                let Some(ip) = next else { break };
                let open = |port: u16| TcpStream::connect_timeout(&SocketAddr::from((ip, port)), CONNECT_TIMEOUT).is_ok();
                let hit = Hit { ip, ipp: open(IPP_PORT), raw: open(RAW_PORT) };
                if hit.ipp || hit.raw {
                    hits.lock().unwrap_or_else(|e| e.into_inner()).push(hit);
                }
            });
        }
    });
    let mut hits = hits.into_inner().unwrap_or_else(|e| e.into_inner());
    hits.sort_by_key(|h| h.ip);
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slash_24_lists_253_neighbours() {
        let hosts = subnet_hosts(Ipv4Addr::new(192, 168, 0, 180), Ipv4Addr::new(255, 255, 255, 0));
        assert_eq!(hosts.len(), 253);
        assert_eq!(hosts.first(), Some(&Ipv4Addr::new(192, 168, 0, 1)));
        assert_eq!(hosts.last(), Some(&Ipv4Addr::new(192, 168, 0, 254)));
        assert!(!hosts.contains(&Ipv4Addr::new(192, 168, 0, 180)));
    }

    #[test]
    fn large_networks_are_narrowed_to_a_slash_24() {
        let hosts = subnet_hosts(Ipv4Addr::new(10, 1, 2, 3), Ipv4Addr::new(255, 0, 0, 0));
        assert_eq!(hosts.len(), 253);
        assert!(hosts.iter().all(|h| h.octets()[..3] == [10, 1, 2]));
    }

    #[test]
    fn ranges_in_every_form() {
        let ip = |s: &str| s.parse::<Ipv4Addr>().unwrap();
        assert_eq!(parse_range("192.168.1.0/24").unwrap().len(), 254);
        assert_eq!(parse_range("192.168.1.0/24").unwrap().first(), Some(&ip("192.168.1.1")));
        // 1022 hosts, less the six .0/.255 addresses inside a /22.
        assert_eq!(parse_range("10.0.4.0/22").unwrap().len(), 1016);
        assert_eq!(parse_range("10.0.0.10-10.0.0.12").unwrap(), vec![ip("10.0.0.10"), ip("10.0.0.11"), ip("10.0.0.12")]);
        assert_eq!(parse_range("10.0.0.10-12").unwrap().len(), 3);
        assert_eq!(parse_range(" 172.16.5.9 ").unwrap(), vec![ip("172.16.5.9")]);
        assert_eq!(parse_range("169.254.38.252").unwrap(), vec![ip("169.254.38.252")]);
    }

    #[test]
    fn bad_and_public_ranges_are_refused() {
        assert!(parse_range("10.0.0.0/16").unwrap_err().contains("/22"));
        assert!(parse_range("8.8.8.0/24").unwrap_err().contains("private"));
        assert!(parse_range("10.0.0.50-10.0.0.10").is_err());
        assert!(parse_range("printer.local").is_err());
        assert!(parse_range("10.0.0.0-10.0.8.0").unwrap_err().contains("1024"));
    }

    #[test]
    fn arp_tables_from_each_system() {
        let mac = "? (192.168.0.1) at dc:62:79:65:35:7f on en0 ifscope [ethernet]\n\
? (192.168.0.2) at (incomplete) on en0 ifscope [ethernet]\n\
? (169.254.38.252) at 3c:52:82:da:e2:c8 on en0 [ethernet]\n\
? (192.168.0.255) at ff:ff:ff:ff:ff:ff on en0 ifscope [ethernet]\n\
? (224.0.0.251) at 1:0:5e:0:0:fb on en0 ifscope permanent [ethernet]\n";
        let ips: Vec<String> = parse_arp(mac).iter().map(|i| i.to_string()).collect();
        assert_eq!(ips, vec!["169.254.38.252", "192.168.0.1"]);
        let windows = "Interface: 192.168.0.180 --- 0x5\r\n  Internet Address      Physical Address      Type\r\n  192.168.0.1           dc-62-79-65-35-7f     dynamic\r\n  192.168.0.255         ff-ff-ff-ff-ff-ff     static\r\n";
        assert_eq!(parse_arp(windows), vec!["192.168.0.1".parse::<Ipv4Addr>().unwrap()]);
        let linux = "IP address       HW type     Flags       HW address            Mask     Device\n10.0.0.7         0x1         0x2         00:11:22:33:44:55     *        eth0\n10.0.0.8         0x1         0x0         00:00:00:00:00:00     *        eth0\n";
        assert_eq!(parse_arp(linux), vec!["10.0.0.7".parse::<Ipv4Addr>().unwrap()]);
    }

    #[test]
    fn public_and_point_to_point_networks_are_skipped() {
        assert!(subnet_hosts(Ipv4Addr::new(8, 8, 8, 8), Ipv4Addr::new(255, 255, 255, 0)).is_empty());
        assert!(subnet_hosts(Ipv4Addr::new(192, 168, 0, 2), Ipv4Addr::new(255, 255, 255, 254)).is_empty());
    }
}
