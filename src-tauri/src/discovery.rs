//! Find printers/scanners on the LAN via mDNS (Bonjour/Avahi compatible).
//!
//! Many devices advertise only some services (e.g. the HP M276n announces
//! `_ipp` but not `_uscan` even though it speaks eSCL), so we browse all of
//! them and merge by host name. Results stream through `on_update`.
//! `merge` also folds in what `netscan` and `installed` find.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceEvent};
use serde::Serialize;

use crate::error::Result;

const IPP: &str = "_ipp._tcp.local.";
const IPPS: &str = "_ipps._tcp.local.";
const USCAN: &str = "_uscan._tcp.local.";
const USCANS: &str = "_uscans._tcp.local.";
const PDL: &str = "_pdl-datastream._tcp.local.";
const PRINTER: &str = "_printer._tcp.local.";
const SERVICES: &[&str] = &[IPP, IPPS, USCAN, USCANS, PDL, PRINTER];
const REQUERY_EVERY: Duration = Duration::from_millis(2500);

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Discovered {
    /// Host name usable as the device address, e.g. `npi1b3aaf.local.`
    pub host: String,
    pub name: String,
    pub addresses: Vec<String>,
    /// Advertised as a scanner (`_uscan`). Devices can still scan without it.
    pub scanner: bool,
    pub printer: bool,
    /// eSCL root from the `rs` TXT record.
    pub escl_root: Option<String>,
    /// IPP resource from the `rp` TXT record.
    pub ipp_resource: Option<String>,
    /// How it was found: "bonjour", "network" (port scan), "installed".
    pub sources: Vec<String>,
    /// Answers only on raw port 9100, no IPP: most likely a thermal receipt
    /// printer (ESC/POS), which DragonPrinter prints to differently.
    pub raw_only: bool,
}

pub const SOURCE: &str = "bonjour";

/// Identity for merging. Queues reached through the local CUPS server share
/// the host `localhost`, so their resource tells them apart.
pub fn key(d: &Discovered) -> String {
    let host = d.host.trim_end_matches('.').to_ascii_lowercase();
    if host == crate::installed::LOCAL_HOST {
        format!("{host}|{}", d.ipp_resource.as_deref().unwrap_or(""))
    } else {
        host
    }
}

fn is_local(d: &Discovered) -> bool {
    d.host.trim_end_matches('.').eq_ignore_ascii_case(crate::installed::LOCAL_HOST)
}

/// Names compared loosely: Bonjour and CUPS escape spaces and brackets differently.
fn loose_name(name: &str) -> String {
    name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Whether two finds are the same device: same host, a shared address, or a
/// local CUPS queue and a network find of the printer behind it.
fn same_device(a: &Discovered, b: &Discovered) -> bool {
    if key(a) == key(b) {
        return true;
    }
    match (is_local(a), is_local(b)) {
        (false, false) => {
            a.addresses.contains(&b.host) || b.addresses.contains(&a.host) || a.addresses.iter().any(|x| b.addresses.contains(x))
        }
        (true, true) => false,
        _ => !a.name.is_empty() && loose_name(&a.name) == loose_name(&b.name),
    }
}

/// Add `d` to `found`, folding it into an entry for the same device when
/// there is one. A direct network route wins over the local CUPS one.
pub fn merge(found: &mut BTreeMap<String, Discovered>, d: Discovered) {
    let existing = found.iter().find(|(_, e)| same_device(e, &d)).map(|(k, _)| k.clone());
    let Some(existing) = existing else {
        found.insert(key(&d), d);
        return;
    };
    let mut e = found.remove(&existing).expect("key just found");
    if is_local(&e) && !is_local(&d) {
        e.host = d.host.clone();
        e.ipp_resource = None;
    }
    let e = found.entry(key(&e)).or_insert(e);
    e.printer |= d.printer;
    // IPP found any other way means it isn't a raw-only device.
    e.raw_only = e.raw_only && d.raw_only;
    e.scanner |= d.scanner;
    // A CUPS queue path only makes sense with the `localhost` host.
    let same_route = is_local(e) == is_local(&d);
    e.escl_root = e.escl_root.take().or(d.escl_root);
    if same_route {
        e.ipp_resource = e.ipp_resource.take().or(d.ipp_resource);
    }
    // A bare IP from the port scan is the least descriptive name.
    if e.name.parse::<std::net::IpAddr>().is_ok() {
        e.name = d.name;
    }
    for a in d.addresses {
        if !e.addresses.contains(&a) {
            e.addresses.push(a);
        }
    }
    e.addresses.sort_by_key(|a| a.contains(':'));
    for s in d.sources {
        if !e.sources.contains(&s) {
            e.sources.push(s);
        }
    }
}

/// Blocking browse; run on a worker thread.
pub fn discover(timeout: Duration, mut on_update: impl FnMut(&[Discovered])) -> Result<Vec<Discovered>> {
    let mdns = ServiceDaemon::new()?;
    let mut receivers = Vec::new();
    for s in SERVICES {
        receivers.push((*s, mdns.browse(s)?));
    }

    let mut found: BTreeMap<String, Discovered> = BTreeMap::new();
    let start = Instant::now();
    let deadline = start + timeout;
    // Some devices (e.g. HP M276n) ignore the first queries now and then:
    // restart the browses a few times to send fresh queries.
    let mut requery_at = start + REQUERY_EVERY;
    while Instant::now() < deadline {
        if Instant::now() >= requery_at && found.len() < 64 {
            requery_at += REQUERY_EVERY;
            for (service, rx) in receivers.iter_mut() {
                let _ = mdns.stop_browse(service);
                if let Ok(new_rx) = mdns.browse(service) {
                    *rx = new_rx;
                }
            }
        }
        let mut changed = false;
        for (service, rx) in &receivers {
            while let Ok(event) = rx.try_recv() {
                let ServiceEvent::ServiceResolved(info) = event else { continue };
                let host = info.get_hostname().to_string();
                let key = host.to_ascii_lowercase();
                let instance = info
                    .get_fullname()
                    .strip_suffix(&format!(".{service}"))
                    .unwrap_or(&host)
                    .replace("\\032", " ");
                let model = info.get_property_val_str("ty").map(str::to_string);
                let entry = found.entry(key).or_insert_with(|| Discovered {
                    host: host.clone(),
                    name: model.clone().unwrap_or_else(|| instance.clone()),
                    addresses: vec![],
                    scanner: false,
                    printer: false,
                    escl_root: None,
                    ipp_resource: None,
                    sources: vec![SOURCE.to_string()],
                    raw_only: false,
                });
                match *service {
                    USCAN | USCANS => {
                        entry.scanner = true;
                        if entry.escl_root.is_none() {
                            entry.escl_root = info.get_property_val_str("rs").map(str::to_string);
                        }
                    }
                    IPP | IPPS => {
                        entry.printer = true;
                        if entry.ipp_resource.is_none() {
                            entry.ipp_resource = info.get_property_val_str("rp").map(str::to_string);
                        }
                        // Instance names from IPP are the most descriptive.
                        entry.name = instance;
                    }
                    _ => entry.printer = true,
                }
                for a in info.get_addresses() {
                    let a = a.to_string();
                    if !entry.addresses.contains(&a) {
                        entry.addresses.push(a);
                        // Prefer IPv4 first for display.
                        entry.addresses.sort_by_key(|a| a.contains(':'));
                    }
                }
                changed = true;
            }
        }
        if changed {
            let list: Vec<_> = found.values().cloned().collect();
            on_update(&list);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = mdns.shutdown();
    Ok(found.into_values().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(host: &str, name: &str, addresses: &[&str], source: &str) -> Discovered {
        Discovered {
            host: host.into(),
            name: name.into(),
            addresses: addresses.iter().map(|a| a.to_string()).collect(),
            scanner: false,
            printer: true,
            escl_root: None,
            ipp_resource: None,
            sources: vec![source.into()],
            raw_only: false,
        }
    }

    #[test]
    fn same_printer_from_two_sources_is_one_entry() {
        let mut found = BTreeMap::new();
        merge(&mut found, d("npi1.local.", "HP M276n", &["192.168.0.50"], "bonjour"));
        merge(&mut found, d("192.168.0.50", "192.168.0.50", &["192.168.0.50"], "network"));
        assert_eq!(found.len(), 1);
        let e = found.values().next().unwrap();
        assert_eq!(e.name, "HP M276n");
        assert_eq!(e.sources, vec!["bonjour", "network"]);
    }

    #[test]
    fn scan_name_is_replaced_by_a_better_one() {
        let mut found = BTreeMap::new();
        merge(&mut found, d("192.168.0.50", "192.168.0.50", &["192.168.0.50"], "network"));
        merge(&mut found, d("192.168.0.50", "Office", &["192.168.0.50"], "installed"));
        assert_eq!(found.values().next().unwrap().name, "Office");
    }

    #[test]
    fn local_cups_queues_stay_separate() {
        let mut found = BTreeMap::new();
        let mut a = d("localhost", "A", &[], "installed");
        a.ipp_resource = Some("printers/A".into());
        let mut b = d("localhost", "B", &[], "installed");
        b.ipp_resource = Some("printers/B".into());
        merge(&mut found, a);
        merge(&mut found, b);
        assert_eq!(found.len(), 2);
    }

    #[test]
    fn cups_queue_and_bonjour_find_of_one_printer_merge_either_order() {
        let mut queue = d("localhost", "HP LaserJet Pro MFP M126nw[DAE2C8]", &[], "installed");
        queue.ipp_resource = Some("printers/HP".into());
        let bonjour = d("DEVDAE2C8.local.", "HP LaserJet Pro MFP M126nw [DAE2C8]", &["169.254.38.252"], "bonjour");
        for order in [[queue.clone(), bonjour.clone()], [bonjour, queue]] {
            let mut found = BTreeMap::new();
            for x in order {
                merge(&mut found, x);
            }
            assert_eq!(found.len(), 1);
            let e = found.values().next().unwrap();
            assert_eq!(e.host, "DEVDAE2C8.local.", "direct route wins");
            assert_eq!(e.ipp_resource, None);
            assert_eq!(e.sources.len(), 2);
        }
    }
}
