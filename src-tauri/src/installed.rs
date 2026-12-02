//! Printers already installed on this computer.
//!
//! - macOS / Linux: CUPS queues from `lpstat -v`. Queues pointing at a network
//!   address are reached directly; USB and other local queues are reached
//!   through CUPS itself on `localhost:631/printers/<queue>`, which speaks IPP.
//! - Windows: `Get-Printer` + `Get-PrinterPort`. Only queues with a network
//!   address are listed: Windows has no local IPP server for USB printers.

use std::process::Command;

use crate::discovery::Discovered;

pub const SOURCE: &str = "installed";
/// Host used for queues reached through the local CUPS server.
pub const LOCAL_HOST: &str = "localhost";

/// Blocking: runs a system command.
pub fn list() -> Vec<Discovered> {
    let found = list_native();
    eprintln!("[installed] {} printer(s)", found.len());
    found
}

#[cfg(unix)]
fn list_native() -> Vec<Discovered> {
    let Ok(out) = Command::new("lpstat").arg("-v").env("LC_ALL", "C").output() else {
        return vec![];
    };
    parse_lpstat(&String::from_utf8_lossy(&out.stdout))
        .into_iter()
        .map(|(queue, uri)| from_cups_queue(&queue, &uri))
        .collect()
}

#[cfg(windows)]
fn list_native() -> Vec<Discovered> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let script = "Get-Printer | ForEach-Object { \
        $port = Get-PrinterPort -Name $_.PortName -ErrorAction SilentlyContinue; \
        \"$($_.Name)`t$($port.PrinterHostAddress)\" }";
    let Ok(out) = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return vec![];
    };
    parse_windows(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(not(any(unix, windows)))]
fn list_native() -> Vec<Discovered> {
    vec![]
}

/// `device for QUEUE: URI` lines → (queue, uri).
pub fn parse_lpstat(out: &str) -> Vec<(String, String)> {
    out.lines()
        .filter_map(|l| l.trim().strip_prefix("device for "))
        .filter_map(|rest| rest.split_once(": "))
        .map(|(q, u)| (q.trim().to_string(), u.trim().to_string()))
        .filter(|(q, u)| !q.is_empty() && !u.is_empty())
        .collect()
}

/// `Name<TAB>HostAddress` lines; queues without a network address are skipped.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn parse_windows(out: &str) -> Vec<Discovered> {
    out.lines()
        .filter_map(|l| l.trim_end_matches('\r').split_once('\t'))
        .filter(|(_, host)| !host.trim().is_empty())
        .map(|(name, host)| entry(host.trim().to_string(), name.trim().to_string(), None))
        .collect()
}

/// Network host of a device URI, for the schemes that name one directly.
/// `dnssd://` URIs carry a Bonjour service name, not a host, so they go
/// through CUPS like USB queues do.
pub fn uri_host(uri: &str) -> Option<String> {
    let (scheme, _) = uri.split_once("://")?;
    if !matches!(scheme, "ipp" | "ipps" | "http" | "https" | "socket" | "lpd") {
        return None;
    }
    let url = reqwest::Url::parse(uri).ok()?;
    url.host_str().filter(|h| !h.is_empty()).map(str::to_string)
}

/// Bonjour instance name inside a `dnssd://` URI, e.g.
/// `dnssd://HP%20LaserJet%20%5BDAE2C8%5D._ipp._tcp.local./?uuid=…` →
/// `HP LaserJet [DAE2C8]`. It is the name Bonjour discovery shows, which lets
/// the two finds of one printer be merged.
pub fn dnssd_instance(uri: &str) -> Option<String> {
    let service = uri.strip_prefix("dnssd://")?.split('/').next()?;
    let decoded = percent_decode(service);
    let end = decoded.find("._")?;
    Some(decoded[..end].to_string()).filter(|n| !n.is_empty())
}

pub(crate) fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok());
        match (bytes[i], hex.and_then(|h| u8::from_str_radix(h, 16).ok())) {
            (b'%', Some(b)) => {
                out.push(b);
                i += 3;
            }
            (b, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Windows: addresses of network devices Windows added through WSD (Web
/// Services for Devices). Their printer ports have no IP (`WSD-…`), so the
/// queue list above misses them; Windows keeps each device's address in the
/// device registry. The network scan tries these first, so the printer is
/// checked and named like any other find. Empty elsewhere.
pub fn wsd_addresses() -> Vec<std::net::Ipv4Addr> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let script = "Get-ChildItem 'HKLM:\\SYSTEM\\CurrentControlSet\\Enum\\SWD\\DAFWSDProvider' -ErrorAction SilentlyContinue | \
            ForEach-Object { (Get-ItemProperty $_.PSPath -ErrorAction SilentlyContinue).LocationInformation }";
        let Ok(out) = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        else {
            return vec![];
        };
        let found = parse_wsd(&String::from_utf8_lossy(&out.stdout));
        eprintln!("[installed] {} WSD device address(es)", found.len());
        found
    }
    #[cfg(not(windows))]
    {
        vec![]
    }
}

/// Private IPv4 hosts in WSD location lines such as
/// `http://<printer-address>:3911/` (IPv6 is skipped). Used on Windows only.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn parse_wsd(out: &str) -> Vec<std::net::Ipv4Addr> {
    let mut ips: Vec<std::net::Ipv4Addr> = out
        .lines()
        .filter_map(|l| reqwest::Url::parse(l.trim()).ok())
        .filter_map(|u| u.host_str()?.parse::<std::net::Ipv4Addr>().ok())
        .filter(|ip| ip.is_private() || ip.is_link_local())
        .collect();
    ips.sort();
    ips.dedup();
    ips
}

pub fn from_cups_queue(queue: &str, uri: &str) -> Discovered {
    let name = dnssd_instance(uri).unwrap_or_else(|| queue.replace('_', " ").trim().to_string());
    match uri_host(uri) {
        Some(host) => entry(host, name, None),
        None => entry(LOCAL_HOST.to_string(), name, Some(format!("printers/{queue}"))),
    }
}

fn entry(host: String, name: String, ipp_resource: Option<String>) -> Discovered {
    let addresses = if host.parse::<std::net::IpAddr>().is_ok() { vec![host.clone()] } else { vec![] };
    Discovered {
        host,
        name,
        addresses,
        scanner: false,
        printer: true,
        escl_root: None,
        ipp_resource,
        sources: vec![SOURCE.to_string()],
        raw_only: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LPSTAT:&str = "device for HP_LaserJet_Pro_MFP_M126nw_DAE2C8_: dnssd://HP%20LaserJet%20Pro%20MFP%20M126nw%5BDAE2C8%5D._ipp._tcp.local./?uuid=bd219721\n\
device for Office: ipp://192.168.0.50/ipp/print\n\
device for Label: usb://Zebra/ZD420?serial=123\n\
device for Raw: socket://10.0.0.9:9100\n";

    #[test]
    fn parses_lpstat_lines() {
        let q = parse_lpstat(LPSTAT);
        assert_eq!(q.len(), 4);
        assert_eq!(q[1], ("Office".into(), "ipp://192.168.0.50/ipp/print".into()));
    }

    #[test]
    fn network_queues_use_their_host() {
        let d = from_cups_queue("Office", "ipp://192.168.0.50/ipp/print");
        assert_eq!(d.host, "192.168.0.50");
        assert_eq!(d.addresses, vec!["192.168.0.50".to_string()]);
        assert_eq!(d.ipp_resource, None);
        assert_eq!(from_cups_queue("Raw", "socket://10.0.0.9:9100").host, "10.0.0.9");
    }

    #[test]
    fn usb_and_bonjour_queues_go_through_cups() {
        let usb = from_cups_queue("Label", "usb://Zebra/ZD420?serial=123");
        assert_eq!(usb.host, LOCAL_HOST);
        assert_eq!(usb.ipp_resource.as_deref(), Some("printers/Label"));
        let hp = from_cups_queue(
            "HP_LaserJet_Pro_MFP_M126nw_DAE2C8_",
            "dnssd://HP%20LaserJet%20Pro%20MFP%20M126nw%5BDAE2C8%5D._ipp._tcp.local./?uuid=x",
        );
        assert_eq!(hp.host, LOCAL_HOST);
        assert_eq!(hp.name, "HP LaserJet Pro MFP M126nw[DAE2C8]");
        assert_eq!(from_cups_queue("Label", "usb://Zebra/ZD420").name, "Label");
    }

    #[test]
    fn windows_lists_only_network_queues() {
        let d = parse_windows("Microsoft Print to PDF\t\r\nOffice HP\t192.168.0.50\r\n");
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].name, "Office HP");
        assert_eq!(d[0].host, "192.168.0.50");
    }
}
