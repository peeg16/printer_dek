//! Printer names → IP addresses, learned from discovery.
//!
//! Printers found over Bonjour are known by a `.local` name, which Windows
//! often can't resolve (its mDNS support is partial, and a dismissed firewall
//! prompt blocks the answers). Every search and the app's saved list of found
//! devices fill this table, and connections to a `.local` name use the
//! learned IPv4 address instead. Other names and plain addresses are used as
//! given.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::{Mutex, OnceLock};

fn table() -> &'static Mutex<HashMap<String, Ipv4Addr>> {
    static T: OnceLock<Mutex<HashMap<String, Ipv4Addr>>> = OnceLock::new();
    T.get_or_init(Default::default)
}

fn key(host: &str) -> String {
    host.trim().trim_end_matches('.').to_ascii_lowercase()
}

fn is_mdns(host: &str) -> bool {
    key(host).ends_with(".local")
}

/// Remember a device's address (its first private IPv4 one).
pub fn remember(host: &str, addresses: &[String]) {
    if !is_mdns(host) {
        return;
    }
    let ip = addresses
        .iter()
        .filter_map(|a| a.parse::<Ipv4Addr>().ok())
        .find(|ip| ip.is_private() || ip.is_link_local());
    if let Some(ip) = ip {
        table().lock().unwrap_or_else(|e| e.into_inner()).insert(key(host), ip);
    }
}

/// The address to connect to: the learned IPv4 for a `.local` name, else `host` unchanged.
pub fn best(host: &str) -> String {
    if !is_mdns(host) {
        return host.to_string();
    }
    match table().lock().unwrap_or_else(|e| e.into_inner()).get(&key(host)) {
        Some(ip) => ip.to_string(),
        None => host.to_string(),
    }
}
