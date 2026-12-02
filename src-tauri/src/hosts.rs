//! Printer names → the address to connect to, learned from discovery.
//!
//! Printers found over Bonjour are known by a `.local` name, which Windows
//! often can't resolve (its mDNS support is partial, and a dismissed firewall
//! prompt blocks the answers). Every search and the app's saved list of found
//! devices fill this table, and connections to a `.local` name go to:
//!
//! 1. its normal IPv4 address, when it has one;
//! 2. its self-assigned IPv4 address (169.254.x.x, a printer that got no
//!    address from the router) when this computer reaches it (macOS does);
//! 3. otherwise (Windows) a private relay to its IPv6 link-local address,
//!    see `bridge`.
//!
//! The choice is made once per printer and kept. Other names and plain
//! addresses are used as given.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Mutex, OnceLock};

#[derive(Default, Clone)]
struct Entry {
    v4: Option<Ipv4Addr>,
    /// IPv6 link-local (fe80::…), without scope.
    v6ll: Option<Ipv6Addr>,
    /// Decided route: an IPv4 address, or a bridge's loopback address.
    chosen: Option<Ipv4Addr>,
}

fn table() -> &'static Mutex<HashMap<String, Entry>> {
    static T: OnceLock<Mutex<HashMap<String, Entry>>> = OnceLock::new();
    T.get_or_init(Default::default)
}

fn key(host: &str) -> String {
    host.trim().trim_end_matches('.').to_ascii_lowercase()
}

fn is_mdns(host: &str) -> bool {
    key(host).ends_with(".local")
}

/// `fe80::1%en0` / `fe80::1%12` / `[fe80::1]` → the address without scope.
fn parse_v6(a: &str) -> Option<Ipv6Addr> {
    a.trim_matches(|c| c == '[' || c == ']').split('%').next()?.parse().ok()
}

/// Remember a device's addresses (from a search or the saved list).
pub fn remember(host: &str, addresses: &[String]) {
    if !is_mdns(host) {
        return;
    }
    let v4s: Vec<Ipv4Addr> = addresses.iter().filter_map(|a| a.parse().ok()).collect();
    // A router-given address beats a self-assigned one.
    let v4 = v4s
        .iter()
        .find(|ip| ip.is_private())
        .or_else(|| v4s.iter().find(|ip| ip.is_link_local()))
        .copied();
    let v6ll = addresses
        .iter()
        .filter_map(|a| parse_v6(a))
        .find(|ip| ip.segments()[0] & 0xffc0 == 0xfe80);
    if v4.is_none() && v6ll.is_none() {
        return;
    }
    let mut t = table().lock().unwrap_or_else(|e| e.into_inner());
    let e = t.entry(key(host)).or_default();
    // New addresses (the printer got another one): decide again.
    if (v4.is_some() && v4 != e.v4) || (v6ll.is_some() && v6ll != e.v6ll) {
        e.chosen = None;
    }
    e.v4 = v4.or(e.v4);
    e.v6ll = v6ll.or(e.v6ll);
}

/// The address to connect to for `host` (see the module notes); `host`
/// unchanged when nothing is known about it.
pub fn best(host: &str) -> String {
    if !is_mdns(host) {
        return host.to_string();
    }
    let k = key(host);
    let Some(e) = table().lock().unwrap_or_else(|e| e.into_inner()).get(&k).cloned() else {
        return host.to_string();
    };
    if let Some(ip) = e.chosen {
        return ip.to_string();
    }
    // One decision at a time, so one printer never gets two bridges.
    static DECIDING: Mutex<()> = Mutex::new(());
    let _one = DECIDING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ip) = table().lock().unwrap_or_else(|e| e.into_inner()).get(&k).and_then(|e| e.chosen) {
        return ip.to_string();
    }
    let chosen = decide(&e);
    if let Some(ip) = chosen {
        if let Some(entry) = table().lock().unwrap_or_else(|e| e.into_inner()).get_mut(&k) {
            entry.chosen = Some(ip);
        }
        return ip.to_string();
    }
    e.v4.map_or_else(|| host.to_string(), |ip| ip.to_string())
}

fn decide(e: &Entry) -> Option<Ipv4Addr> {
    match e.v4 {
        // Router-given address: use it as is.
        Some(ip) if !ip.is_link_local() => return Some(ip),
        // Self-assigned: fine where this computer reaches it.
        Some(ip) if crate::bridge::reachable(IpAddr::V4(ip)) => return Some(ip),
        _ => {}
    }
    let v6 = e.v6ll?;
    let scope = crate::bridge::find_scope(v6)?;
    let ports: Vec<(u16, u16)> = crate::bridge::PORTS.iter().map(|&p| (p, p)).collect();
    crate::bridge::start(v6, scope, &ports)
}
