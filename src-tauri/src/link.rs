//! Where a print job's bytes go: a network port, a USB cable, a serial or
//! Bluetooth port, or a printer installed on this computer.

use std::io::Write;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Link {
    /// Raw TCP, usually port 9100 (JetDirect / ESC/POS).
    Network { host: String, port: u16 },
    /// A USB printer by vendor/product id (and serial number when several).
    Usb { vendor: u16, product: u16, serial: Option<String> },
    /// RS-232, USB-serial, or a paired Bluetooth printer's serial port.
    Serial { path: String, baud: u32 },
    /// A printer installed on this computer: the bytes pass through untouched.
    Queue { name: String },
}

/// Something the UI can offer to print to.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Port {
    pub link: Link,
    pub label: String,
    /// "usb", "serial", "bluetooth" or "queue".
    pub kind: &'static str,
}

pub fn send(link: &Link, data: &[u8]) -> Result<()> {
    match link {
        Link::Network { host, port } => send_tcp(host, *port, data),
        Link::Usb { vendor, product, serial } => usb::send(*vendor, *product, serial.as_deref(), data),
        Link::Serial { path, baud } => send_serial(path, *baud, data),
        Link::Queue { name } => queue::send_raw(name, data),
    }
}

fn send_tcp(host: &str, port: u16, data: &[u8]) -> Result<()> {
    let target = crate::hosts::best(host);
    let addr: SocketAddr = (target.as_str(), port)
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| Error::invalid_with("host_unknown", &[("host", host.to_string())]))?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(5))?;
    s.set_write_timeout(Some(Duration::from_secs(60)))?;
    s.write_all(data)?;
    s.flush()?;
    // Some printers drop the tail of the job if the socket closes at once.
    std::thread::sleep(Duration::from_millis(300));
    Ok(())
}

fn send_serial(path: &str, baud: u32, data: &[u8]) -> Result<()> {
    let mut port = serialport::new(path, if baud == 0 { 9600 } else { baud })
        .timeout(Duration::from_secs(30))
        // Hardware flow control keeps slow printers from losing data.
        .flow_control(serialport::FlowControl::Hardware)
        .open()
        .map_err(|e| Error::Protocol(format!("{path}: {e}")))?;
    // Bluetooth and slow serial printers have small buffers: send in pieces.
    for chunk in data.chunks(4096) {
        port.write_all(chunk)?;
    }
    port.flush()?;
    std::thread::sleep(Duration::from_millis(300));
    Ok(())
}

/// USB printers, serial/Bluetooth ports and installed printers.
pub fn list() -> Vec<Port> {
    let mut ports = usb::list();
    ports.extend(serial_ports());
    ports.extend(queue::list());
    ports
}

fn serial_ports() -> Vec<Port> {
    let Ok(found) = serialport::available_ports() else { return vec![] };
    found
        .into_iter()
        // macOS lists each port twice (tty.* and cu.*); cu.* is the one to write to.
        .filter(|p| !p.port_name.starts_with("/dev/tty.") && !p.port_name.contains("debug-console"))
        // macOS's own Bluetooth service port is not a printer.
        .filter(|p| !p.port_name.contains("Bluetooth-Incoming-Port"))
        .map(|p| {
            let name = p.port_name.rsplit('/').next().unwrap_or(&p.port_name).trim_start_matches("cu.").to_string();
            let (kind, label) = match &p.port_type {
                serialport::SerialPortType::BluetoothPort => ("bluetooth", format!("{name} (Bluetooth)")),
                serialport::SerialPortType::UsbPort(u) => (
                    "serial",
                    format!("{} (USB serial)", u.product.clone().unwrap_or(name.clone())),
                ),
                _ if name.to_lowercase().contains("bluetooth") || name.to_lowercase().contains("printer") => {
                    ("bluetooth", format!("{name} (Bluetooth)"))
                }
                _ => ("serial", format!("{name} (serial port)")),
            };
            Port { link: Link::Serial { path: p.port_name.clone(), baud: 9600 }, label, kind }
        })
        .collect()
}

// ------------------------------------------------------------------ USB

#[cfg(not(windows))]
mod usb {
    use super::{Link, Port};
    use crate::error::{Error, Result};
    use rusb::{Direction, TransferType, UsbContext};
    use std::time::Duration;

    /// USB interface class for printers.
    const CLASS_PRINTER: u8 = 7;
    /// Makers of POS / label printers that often use a vendor-specific class.
    const POS_VENDORS: &[u16] = &[
        0x04b8, // Epson
        0x0519, // Star Micronics
        0x1504, // Bixolon
        0x0416, // Winbond (Xprinter, many no-name 58/80 mm)
        0x0483, // STMicro (no-name POS)
        0x28e9, // GigaDevice (Xprinter)
        0x0fe6, // ICS (no-name POS)
        0x154f, // SNBC
        0x0dd4, // Custom
        0x1fc9, // NXP (POS)
        0x6868, // Gprinter
        0x0a5f, // Zebra
        0x1203, // TSC
        0x0922, // Dymo
        0x04f9, // Brother
    ];

    struct Out {
        iface: u8,
        endpoint: u8,
    }

    /// A printer-class interface (or, on a POS maker's device, any interface)
    /// with a bulk OUT endpoint.
    fn bulk_out<T: UsbContext>(dev: &rusb::Device<T>, any_class: bool) -> Option<Out> {
        let cfg = dev.active_config_descriptor().or_else(|_| dev.config_descriptor(0)).ok()?;
        for iface in cfg.interfaces() {
            for alt in iface.descriptors() {
                if alt.class_code() != CLASS_PRINTER && !any_class {
                    continue;
                }
                for ep in alt.endpoint_descriptors() {
                    if ep.direction() == Direction::Out && ep.transfer_type() == TransferType::Bulk {
                        return Some(Out { iface: alt.interface_number(), endpoint: ep.address() });
                    }
                }
            }
        }
        None
    }

    fn is_printer<T: UsbContext>(dev: &rusb::Device<T>, vendor: u16) -> Option<Out> {
        bulk_out(dev, false).or_else(|| if POS_VENDORS.contains(&vendor) { bulk_out(dev, true) } else { None })
    }

    pub fn list() -> Vec<Port> {
        let Ok(devices) = rusb::devices() else { return vec![] };
        let mut out = vec![];
        for dev in devices.iter() {
            let Ok(d) = dev.device_descriptor() else { continue };
            if is_printer(&dev, d.vendor_id()).is_none() {
                continue;
            }
            let (mut name, mut serial) = (None, None);
            if let Ok(h) = dev.open() {
                let maker = h.read_manufacturer_string_ascii(&d).ok();
                let product = h.read_product_string_ascii(&d).ok();
                serial = h.read_serial_number_string_ascii(&d).ok().filter(|s| !s.trim().is_empty());
                name = match (maker, product) {
                    (Some(m), Some(p)) if !p.contains(&m) => Some(format!("{m} {p}")),
                    (_, Some(p)) => Some(p),
                    (Some(m), None) => Some(m),
                    _ => None,
                };
            }
            let label = format!(
                "{} (USB)",
                name.unwrap_or_else(|| format!("USB printer {:04x}:{:04x}", d.vendor_id(), d.product_id()))
                    .trim()
            );
            out.push(Port { link: Link::Usb { vendor: d.vendor_id(), product: d.product_id(), serial }, label, kind: "usb" });
        }
        out
    }

    pub fn send(vendor: u16, product: u16, serial: Option<&str>, data: &[u8]) -> Result<()> {
        let devices = rusb::devices().map_err(usb_err)?;
        let mut matches = devices.iter().filter(|d| {
            d.device_descriptor().is_ok_and(|x| x.vendor_id() == vendor && x.product_id() == product)
        });
        let dev = loop {
            let Some(dev) = matches.next() else {
                return Err(Error::invalid_with("usb_not_found", &[("id", format!("{vendor:04x}:{product:04x}"))]));
            };
            let Some(want) = serial else { break dev };
            let d = dev.device_descriptor().map_err(usb_err)?;
            if dev.open().ok().and_then(|h| h.read_serial_number_string_ascii(&d).ok()).as_deref() == Some(want) {
                break dev;
            }
        };
        let out = is_printer(&dev, vendor).ok_or_else(|| Error::Protocol("no printer interface on this USB device".into()))?;
        let h = dev.open().map_err(usb_err)?;
        // Linux: the usblp kernel driver may hold the interface.
        let _ = h.set_auto_detach_kernel_driver(true);
        h.claim_interface(out.iface).map_err(usb_err)?;
        let result = (|| {
            for chunk in data.chunks(16 * 1024) {
                let mut sent = 0;
                while sent < chunk.len() {
                    sent += h.write_bulk(out.endpoint, &chunk[sent..], Duration::from_secs(30)).map_err(usb_err)?;
                }
            }
            Ok(())
        })();
        let _ = h.release_interface(out.iface);
        result
    }

    fn usb_err(e: rusb::Error) -> Error {
        match e {
            rusb::Error::Access => Error::invalid("usb_access"),
            rusb::Error::Busy => Error::invalid("usb_busy"),
            e => Error::Protocol(format!("USB: {e}")),
        }
    }
}

#[cfg(windows)]
mod usb {
    use super::Port;
    use crate::error::{Error, Result};

    /// Windows gives every USB printer to the print spooler (as a queue,
    /// with a generic driver when none is installed): those are listed and
    /// printed to as queues instead.
    pub fn list() -> Vec<Port> {
        vec![]
    }

    pub fn send(_: u16, _: u16, _: Option<&str>, _: &[u8]) -> Result<()> {
        Err(Error::invalid("usb_use_queue"))
    }
}

// ------------------------------------------------------------------ installed printers

#[cfg(windows)]
mod queue {
    pub use crate::winprint::{list_queues as list, send_raw};
}

#[cfg(not(windows))]
mod queue {
    use super::{Link, Port};
    use crate::error::{Error, Result};
    use std::io::Write;
    use std::process::{Command, Stdio};

    /// CUPS queues (`lpstat -e`).
    pub fn list() -> Vec<Port> {
        let Ok(out) = Command::new("lpstat").arg("-e").output() else { return vec![] };
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(|name| Port { link: Link::Queue { name: name.to_string() }, label: name.replace('_', " "), kind: "queue" })
            .collect()
    }

    /// Bytes straight to the printer, past the driver (`lp -o raw`).
    pub fn send_raw(name: &str, data: &[u8]) -> Result<()> {
        let mut child = Command::new("lp")
            .args(["-d", name, "-o", "raw", "-t", "DragonPrinter", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        child.stdin.take().expect("piped").write_all(data)?;
        let out = child.wait_with_output()?;
        if out.status.success() {
            Ok(())
        } else {
            Err(Error::Protocol(format!("lp: {}", String::from_utf8_lossy(&out.stderr).trim())))
        }
    }

    /// A PDF through the queue's own driver (`lp`), for printers only their driver speaks to.
    pub fn send_pdf(name: &str, pdf: &[u8], copies: u32) -> Result<()> {
        let mut child = Command::new("lp")
            .args(["-d", name, "-n", &copies.clamp(1, 99).to_string(), "-t", "DragonPrinter", "-o", "fit-to-page", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        child.stdin.take().expect("piped").write_all(pdf)?;
        let out = child.wait_with_output()?;
        if out.status.success() {
            Ok(())
        } else {
            Err(Error::Protocol(format!("lp: {}", String::from_utf8_lossy(&out.stderr).trim())))
        }
    }
}

/// Print 1-bit pages through an installed printer's own driver (any printer
/// the computer can print to, including "Windows-only" ones). Pages are
/// already pure black and white, so the driver prints them solid.
pub fn print_through_driver(name: &str, pages: &crate::bitpages::BitPages, dpi: u32, copies: u32) -> Result<()> {
    #[cfg(windows)]
    {
        crate::winprint::print_bitmaps(name, pages, dpi, copies)
    }
    #[cfg(not(windows))]
    {
        let pdf = crate::bitpdf::encode(pages, dpi)?;
        queue::send_pdf(name, &pdf, copies)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_json_matches_the_ui() {
        let l: Link = serde_json::from_str(r#"{"type":"usb","vendor":1208,"product":3605,"serial":null}"#).unwrap();
        assert_eq!(l, Link::Usb { vendor: 0x04b8, product: 0x0e15, serial: None });
        let l: Link = serde_json::from_str(r#"{"type":"serial","path":"/dev/cu.Printer","baud":9600}"#).unwrap();
        assert!(matches!(l, Link::Serial { .. }));
        assert_eq!(
            serde_json::to_string(&Link::Network { host: "10.0.0.9".into(), port: 9100 }).unwrap(),
            r#"{"type":"network","host":"10.0.0.9","port":9100}"#
        );
    }

    #[test]
    fn tcp_send_delivers_every_byte() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let reader = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut got = vec![];
            std::io::Read::read_to_end(&mut s, &mut got).unwrap();
            got
        });
        let data: Vec<u8> = (0..100_000).map(|i| i as u8).collect();
        send(&Link::Network { host: "127.0.0.1".into(), port }, &data).unwrap();
        assert_eq!(reader.join().unwrap(), data);
    }

    #[test]
    fn listing_does_not_fail() {
        // Whatever is plugged in here; must not panic.
        let _ = list();
    }
}
