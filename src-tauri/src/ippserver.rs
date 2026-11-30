//! Virtual network printers: "DragonPrinter Documents" and "DragonPrinter Receipts".
//!
//! A small IPP Everywhere / AirPrint printer that other devices add like any
//! printer, so programs that can only *print* (a web POS in a browser on
//! Windows, macOS or Android) still reach DragonPrinter. A job that arrives here
//! goes through the same path as the print service: the UI prints it on the
//! real printer chosen for that queue, with its saved settings (clear
//! raster, darkness, receipt trimming on the thermal printer, …).
//!
//! Devices find the printers over Bonjour (`_ipp._tcp`, with the AirPrint
//! `_universal` subtype), or by URL: `ipp://<this-computer>:8631/ipp/print`
//! and `…/ipp/receipt`. Only private networks may print here.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceInfo};
use serde::Serialize;
use tauri::{AppHandle, Manager};

const MAX_DOC: usize = 300 * 1024 * 1024;
const KEEP_JOBS: usize = 50;

// ------------------------------------------------------------------ queues

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Queue {
    Documents,
    Receipts,
    Labels,
}

impl Queue {
    pub const ALL: [Queue; 3] = [Queue::Documents, Queue::Receipts, Queue::Labels];
    /// The printers announced and listed: only the POS receipt printer. The
    /// others still accept jobs (devices that added them earlier keep working);
    /// the app prints everything on the POS printer.
    pub const SHOWN: [Queue; 1] = [Queue::Receipts];

    pub fn path(self) -> &'static str {
        match self {
            Queue::Documents => "/ipp/print",
            Queue::Receipts => "/ipp/receipt",
            Queue::Labels => "/ipp/label",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Queue::Documents => "documents",
            Queue::Receipts => "receipts",
            Queue::Labels => "labels",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Queue::Documents => "DragonPrinter Documents",
            Queue::Receipts => "DragonPrinter Receipts",
            Queue::Labels => "DragonPrinter Labels",
        }
    }

    /// IPP printer-kind.
    pub fn kind(self) -> &'static str {
        match self {
            Queue::Documents => "document",
            Queue::Receipts => "receipt",
            Queue::Labels => "label",
        }
    }

    pub fn from_path(path: &str) -> Option<Queue> {
        let p = path.trim_end_matches('/');
        Queue::ALL.into_iter().find(|q| p == q.path() || p.starts_with(&format!("{}/", q.path())))
    }

    /// (IPP media name, width, height in hundredths of a millimetre, margin).
    fn media(self) -> &'static [(&'static str, i32, i32, i32)] {
        match self {
            Queue::Documents => &[
                ("iso_a4_210x297mm", 21000, 29700, 423),
                ("na_letter_8.5x11in", 21590, 27940, 423),
                ("na_legal_8.5x14in", 21590, 35560, 423),
                ("iso_a5_148x210mm", 14800, 21000, 423),
            ],
            // Receipts are long: the page is trimmed to what is printed.
            Queue::Receipts => &[
                ("om_receipt-80mm_80x297mm", 8000, 29700, 0),
                ("om_receipt-58mm_58x297mm", 5800, 29700, 0),
                ("iso_a4_210x297mm", 21000, 29700, 0),
            ],
            // Shipping and product labels.
            Queue::Labels => &[
                ("na_index-4x6_4x6in", 10160, 15240, 0),
                ("om_label-100x150mm_100x150mm", 10000, 15000, 0),
                ("om_label-100x100mm_100x100mm", 10000, 10000, 0),
                ("om_label-50x25mm_50x25mm", 5000, 2500, 0),
                ("om_label-40x30mm_40x30mm", 4000, 3000, 0),
            ],
        }
    }
}

// ------------------------------------------------------------------ IPP wire

pub mod tag {
    pub const OPERATION: u8 = 0x01;
    pub const JOB: u8 = 0x02;
    pub const END: u8 = 0x03;
    pub const PRINTER: u8 = 0x04;
    pub const INTEGER: u8 = 0x21;
    pub const BOOLEAN: u8 = 0x22;
    pub const ENUM: u8 = 0x23;
    pub const RESOLUTION: u8 = 0x32;
    pub const RANGE: u8 = 0x33;
    pub const UNKNOWN: u8 = 0x12;
    pub const OCTET_STRING: u8 = 0x30;
    pub const DATE_TIME: u8 = 0x31;
    pub const BEG_COLLECTION: u8 = 0x34;
    pub const END_COLLECTION: u8 = 0x37;
    pub const TEXT: u8 = 0x41;
    pub const NAME: u8 = 0x42;
    pub const KEYWORD: u8 = 0x44;
    pub const URI: u8 = 0x45;
    pub const URI_SCHEME: u8 = 0x46;
    pub const CHARSET: u8 = 0x47;
    pub const LANGUAGE: u8 = 0x48;
    pub const MIME: u8 = 0x49;
    pub const MEMBER_NAME: u8 = 0x4a;
}

pub mod op {
    pub const PRINT_JOB: u16 = 0x0002;
    pub const VALIDATE_JOB: u16 = 0x0004;
    pub const CREATE_JOB: u16 = 0x0005;
    pub const SEND_DOCUMENT: u16 = 0x0006;
    pub const CANCEL_JOB: u16 = 0x0008;
    pub const GET_JOB_ATTRIBUTES: u16 = 0x0009;
    pub const GET_JOBS: u16 = 0x000a;
    pub const GET_PRINTER_ATTRIBUTES: u16 = 0x000b;
    pub const CANCEL_MY_JOBS: u16 = 0x0039;
    pub const CLOSE_JOB: u16 = 0x003b;
    pub const IDENTIFY_PRINTER: u16 = 0x003c;
}

const OK: u16 = 0x0000;
const BAD_REQUEST: u16 = 0x0400;
const NOT_FOUND: u16 = 0x0406;
const NOT_POSSIBLE: u16 = 0x0404;
const FORMAT_NOT_SUPPORTED: u16 = 0x040a;
const OP_NOT_SUPPORTED: u16 = 0x0501;
const VERSION_NOT_SUPPORTED: u16 = 0x0503;

const FORMATS: &[&str] = &["application/pdf", "image/urf", "image/pwg-raster", "image/jpeg", "image/png", "application/octet-stream"];

#[derive(Debug, Default)]
pub struct IppRequest {
    pub version: [u8; 2],
    pub op: u16,
    pub request_id: u32,
    /// (group, name, value tag, values) in wire order.
    pub attrs: Vec<(u8, String, u8, Vec<Vec<u8>>)>,
    pub data: Vec<u8>,
}

impl IppRequest {
    pub fn parse(b: &[u8]) -> Option<IppRequest> {
        if b.len() < 9 {
            return None;
        }
        let mut r = IppRequest {
            version: [b[0], b[1]],
            op: u16::from_be_bytes([b[2], b[3]]),
            request_id: u32::from_be_bytes([b[4], b[5], b[6], b[7]]),
            ..Default::default()
        };
        let mut pos = 8;
        let mut group = 0u8;
        loop {
            let t = *b.get(pos)?;
            pos += 1;
            if t == tag::END {
                break;
            }
            if t < 0x10 {
                group = t;
                continue;
            }
            let nl = u16::from_be_bytes([*b.get(pos)?, *b.get(pos + 1)?]) as usize;
            let name = std::str::from_utf8(b.get(pos + 2..pos + 2 + nl)?).ok()?.to_string();
            pos += 2 + nl;
            let vl = u16::from_be_bytes([*b.get(pos)?, *b.get(pos + 1)?]) as usize;
            let value = b.get(pos + 2..pos + 2 + vl)?.to_vec();
            pos += 2 + vl;
            if name.is_empty() {
                // Additional value of the previous attribute (or collection member).
                if let Some(last) = r.attrs.last_mut() {
                    last.3.push(value);
                }
            } else {
                r.attrs.push((group, name, t, vec![value]));
            }
        }
        r.data = b[pos..].to_vec();
        Some(r)
    }

    fn get(&self, name: &str) -> Option<&(u8, String, u8, Vec<Vec<u8>>)> {
        self.attrs.iter().find(|a| a.1 == name)
    }

    pub fn text(&self, name: &str) -> Option<String> {
        self.get(name).and_then(|a| a.3.first()).map(|v| String::from_utf8_lossy(v).into_owned())
    }

    pub fn int(&self, name: &str) -> Option<i32> {
        self.get(name)
            .and_then(|a| a.3.first())
            .filter(|v| v.len() == 4)
            .map(|v| i32::from_be_bytes([v[0], v[1], v[2], v[3]]))
    }

    pub fn bool(&self, name: &str) -> Option<bool> {
        self.get(name).and_then(|a| a.3.first()).and_then(|v| v.first()).map(|&b| b != 0)
    }
}

/// IPP response writer.
pub struct Resp(pub Vec<u8>);

impl Resp {
    pub fn new(version: [u8; 2], status: u16, request_id: u32) -> Resp {
        let mut b = vec![version[0].clamp(1, 2), if version[0] >= 2 { 0 } else { 1 }];
        b.extend_from_slice(&status.to_be_bytes());
        b.extend_from_slice(&request_id.to_be_bytes());
        let mut r = Resp(b);
        r.group(tag::OPERATION);
        r.attr(tag::CHARSET, "attributes-charset", b"utf-8");
        r.attr(tag::LANGUAGE, "attributes-natural-language", b"en");
        r
    }
    pub fn group(&mut self, t: u8) {
        self.0.push(t);
    }
    pub fn attr(&mut self, t: u8, name: &str, value: &[u8]) {
        self.0.push(t);
        self.0.extend_from_slice(&(name.len() as u16).to_be_bytes());
        self.0.extend_from_slice(name.as_bytes());
        self.0.extend_from_slice(&(value.len() as u16).to_be_bytes());
        self.0.extend_from_slice(value);
    }
    fn strs(&mut self, t: u8, name: &str, values: &[&str]) {
        for (i, v) in values.iter().enumerate() {
            self.attr(t, if i == 0 { name } else { "" }, v.as_bytes());
        }
    }
    fn ints(&mut self, t: u8, name: &str, values: &[i32]) {
        for (i, v) in values.iter().enumerate() {
            self.attr(t, if i == 0 { name } else { "" }, &v.to_be_bytes());
        }
    }
    fn resolutions(&mut self, name: &str, dpis: &[i32]) {
        for (i, d) in dpis.iter().enumerate() {
            let mut v = d.to_be_bytes().to_vec();
            v.extend_from_slice(&d.to_be_bytes());
            v.push(3); // dots per inch
            self.attr(tag::RESOLUTION, if i == 0 { name } else { "" }, &v);
        }
    }
    fn range(&mut self, name: &str, lo: i32, hi: i32) {
        let mut v = lo.to_be_bytes().to_vec();
        v.extend_from_slice(&hi.to_be_bytes());
        self.attr(tag::RANGE, name, &v);
    }
    fn member(&mut self, name: &str) {
        self.attr(tag::MEMBER_NAME, "", name.as_bytes());
    }
    /// One media-col value: media-size and the four margins.
    fn media_col(&mut self, name: &str, w: i32, h: i32, margin: i32) {
        self.attr(tag::BEG_COLLECTION, name, b"");
        self.member("media-size");
        self.attr(tag::BEG_COLLECTION, "", b"");
        self.member("x-dimension");
        self.attr(tag::INTEGER, "", &w.to_be_bytes());
        self.member("y-dimension");
        self.attr(tag::INTEGER, "", &h.to_be_bytes());
        self.attr(tag::END_COLLECTION, "", b"");
        for side in ["bottom", "left", "right", "top"] {
            self.member(&format!("media-{side}-margin"));
            self.attr(tag::INTEGER, "", &margin.to_be_bytes());
        }
        self.attr(tag::END_COLLECTION, "", b"");
    }
    pub fn finish(mut self) -> Vec<u8> {
        self.0.push(tag::END);
        self.0
    }
}

// ------------------------------------------------------------------ jobs

#[derive(Clone, Debug)]
struct JobRec {
    id: i32,
    queue: Queue,
    name: String,
    user: String,
    /// 3 pending, 5 processing, 7 canceled, 8 aborted, 9 completed.
    state: i32,
    message: Option<String>,
    created: i32,
    completed: Option<i32>,
    copies: Option<u32>,
    /// page-ranges as "1-3,5", when the job asked for some pages only.
    pages: Option<String>,
}

impl JobRec {
    fn reasons(&self) -> &'static str {
        match self.state {
            3 => "job-incoming",
            5 => "job-printing",
            7 => "job-canceled-by-user",
            8 => "aborted-by-system",
            _ => "job-completed-successfully",
        }
    }
}

/// Prints a document on the real printer and waits: the print service in the
/// app, a stand-in in tests.
pub type Submit = Arc<dyn Fn(crate::service::Job, String) -> Result<crate::service::Outcome, String> + Send + Sync>;

struct Ctx {
    submit: Submit,
    port: u16,
    started: Instant,
    jobs: Arc<Mutex<BTreeMap<i32, JobRec>>>,
    next_job: AtomicI32,
    uuid_seed: u64,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Ctx {
    fn uptime(&self) -> i32 {
        self.started.elapsed().as_secs() as i32 + 1
    }

    fn uuid(&self, q: Queue) -> String {
        let n = self.uuid_seed
            ^ match q {
                Queue::Documents => 0,
                Queue::Receipts => 0x5eed_0000_0000_0001,
                Queue::Labels => 0x1abe_0000_0000_0002,
            };
        let h = format!("{n:016x}{:016x}", n.rotate_left(17) ^ 0x9e37_79b9_7f4a_7c15);
        format!("{}-{}-4{}-a{}-{}", &h[0..8], &h[8..12], &h[13..16], &h[17..20], &h[20..32])
    }
}

// ------------------------------------------------------------------ server

#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct VirtualStatus {
    pub running: bool,
    pub port: Option<u16>,
    /// Addresses other devices can add the printers by.
    pub urls: Vec<String>,
    /// Announced on the network (Bonjour), so devices find them by themselves.
    pub advertised: bool,
}

struct Running {
    port: u16,
    stop: Arc<AtomicBool>,
    mdns: Option<ServiceDaemon>,
}

#[derive(Default)]
pub struct Virtual {
    running: Mutex<Option<Running>>,
}

/// IPv4 addresses of this computer on private networks.
pub fn lan_ips() -> Vec<IpAddr> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| !i.is_loopback())
        .map(|i| i.ip())
        .filter(|ip| matches!(ip, IpAddr::V4(v4) if v4.is_private() || v4.is_link_local()))
        .collect()
}

/// Who may print: this computer and private networks only.
pub fn allowed_peer(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || (v6.segments()[0] & 0xfe00) == 0xfc00 // unique local
                || (v6.segments()[0] & 0xffc0) == 0xfe80 // link local
                || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_private() || v4.is_loopback() || v4.is_link_local())
        }
    }
}

impl Virtual {
    pub fn status(&self) -> VirtualStatus {
        let r = lock(&self.running);
        match r.as_ref() {
            None => VirtualStatus { running: false, port: None, urls: vec![], advertised: false },
            Some(r) => {
                let mut hosts: Vec<String> = lan_ips().iter().map(|ip| ip.to_string()).collect();
                hosts.insert(0, "localhost".into());
                let urls = hosts
                    .iter()
                    .flat_map(|h| Queue::SHOWN.map(|q| format!("ipp://{h}:{}{}", r.port, q.path())))
                    .collect();
                VirtualStatus { running: true, port: Some(r.port), urls, advertised: r.mdns.is_some() }
            }
        }
    }

    pub fn stop(&self) -> VirtualStatus {
        if let Some(r) = lock(&self.running).take() {
            r.stop.store(true, Ordering::SeqCst);
            if let Some(m) = r.mdns {
                let _ = m.shutdown();
            }
            eprintln!("[virtual] stopped");
        }
        self.status()
    }

    pub fn start(&self, app: AppHandle, port: u16) -> Result<VirtualStatus, String> {
        let submit: Submit = Arc::new(move |job, from| app.state::<crate::AppState>().service.submit(&app, job, from));
        self.start_with(port, submit, true)
    }

    pub fn start_with(&self, port: u16, submit: Submit, announce: bool) -> Result<VirtualStatus, String> {
        self.stop();
        let listener = TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], port))).map_err(|e| format!("bind {port}: {e}"))?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let seed = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            lan_ips().iter().for_each(|ip| ip.hash(&mut h));
            std::env::var("USER").unwrap_or_default().hash(&mut h);
            h.finish()
        };
        let ctx = Arc::new(Ctx {
            submit,
            port,
            started: Instant::now(),
            jobs: Arc::new(Mutex::new(BTreeMap::new())),
            next_job: AtomicI32::new(1),
            uuid_seed: seed,
        });
        let stop = Arc::new(AtomicBool::new(false));
        {
            let (stop, ctx) = (stop.clone(), ctx.clone());
            std::thread::spawn(move || accept_loop(listener, stop, ctx));
        }
        let mdns = if announce { advertise(&ctx).map_err(|e| eprintln!("[virtual] bonjour: {e}")).ok() } else { None };
        eprintln!("[virtual] printers on port {port} (bonjour: {})", mdns.is_some());
        *lock(&self.running) = Some(Running { port, stop, mdns });
        Ok(self.status())
    }
}

/// Announce the POS printer over Bonjour as an AirPrint / IPP Everywhere printer.
fn advertise(ctx: &Ctx) -> Result<ServiceDaemon, String> {
    let mdns = ServiceDaemon::new().map_err(|e| e.to_string())?;
    let host = format!("dragonprinter-{:06x}.local.", ctx.uuid_seed & 0xff_ffff);
    for q in Queue::SHOWN {
        let uuid = ctx.uuid(q);
        let rp = q.path().trim_start_matches('/');
        let kind = q.kind();
        let props = [
            ("txtvers", "1"),
            ("qtotal", "1"),
            ("rp", rp),
            ("ty", q.title()),
            ("product", "(DragonPrinter)"),
            ("note", "DragonPrinter"),
            ("pdl", "application/pdf,image/urf,image/pwg-raster,image/jpeg"),
            ("URF", "V1.4,W8,SRGB24,RS300-600,CP1,IS1,MT1-2-3-4-5"),
            ("Color", "F"),
            ("Duplex", "F"),
            ("UUID", uuid.as_str()),
            ("kind", kind),
            ("priority", "50"),
            ("TLS", ""),
        ];
        let info = ServiceInfo::new("_universal._sub._ipp._tcp.local.", q.title(), &host, (), ctx.port, &props[..])
            .map_err(|e| e.to_string())?
            .enable_addr_auto();
        mdns.register(info).map_err(|e| e.to_string())?;
    }
    Ok(mdns)
}

fn accept_loop(listener: TcpListener, stop: Arc<AtomicBool>, ctx: Arc<Ctx>) {
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, peer)) => {
                if !allowed_peer(peer.ip()) {
                    eprintln!("[virtual] refused {peer}: not a private network");
                    continue;
                }
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
                    if let Err(e) = serve(stream, peer, &ctx)
                        && e.kind() != std::io::ErrorKind::UnexpectedEof
                        && e.kind() != std::io::ErrorKind::WouldBlock
                    {
                        eprintln!("[virtual] {peer}: {e}");
                    }
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => {
                eprintln!("[virtual] accept: {e}");
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    }
}

struct HttpRequest {
    method: String,
    path: String,
    host: Option<String>,
    keep_alive: bool,
    body: Vec<u8>,
}

/// Read one HTTP request: Content-Length or chunked bodies, `Expect: 100-continue`.
fn read_http(r: &mut BufReader<TcpStream>, w: &mut TcpStream) -> std::io::Result<Option<HttpRequest>> {
    let mut line = String::new();
    if r.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("").to_ascii_uppercase();
    let path = parts.next().unwrap_or("/").to_string();
    let http11 = parts.next().is_some_and(|v| v.ends_with("1.1"));
    let mut headers = BTreeMap::new();
    loop {
        let mut h = String::new();
        r.read_line(&mut h)?;
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    if headers.get("expect").is_some_and(|e| e.eq_ignore_ascii_case("100-continue")) {
        w.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
    }
    let chunked = headers.get("transfer-encoding").is_some_and(|t| t.to_ascii_lowercase().contains("chunked"));
    let mut body = Vec::new();
    if chunked {
        loop {
            let mut size = String::new();
            r.read_line(&mut size)?;
            let n = usize::from_str_radix(size.trim().split(';').next().unwrap_or("0"), 16)
                .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "bad chunk"))?;
            if n == 0 {
                // Trailers up to the empty line.
                loop {
                    let mut t = String::new();
                    if r.read_line(&mut t)? == 0 || t.trim().is_empty() {
                        break;
                    }
                }
                break;
            }
            if body.len() + n > MAX_DOC {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "document too large"));
            }
            let start = body.len();
            body.resize(start + n, 0);
            r.read_exact(&mut body[start..])?;
            let mut crlf = [0u8; 2];
            r.read_exact(&mut crlf)?;
        }
    } else {
        let len: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
        if len > MAX_DOC {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "document too large"));
        }
        body.resize(len, 0);
        r.read_exact(&mut body)?;
    }
    let keep_alive = match headers.get("connection").map(|c| c.to_ascii_lowercase()) {
        Some(c) if c.contains("close") => false,
        Some(c) if c.contains("keep-alive") => true,
        _ => http11,
    };
    Ok(Some(HttpRequest { method, path, host: headers.get("host").cloned(), keep_alive, body }))
}

fn serve(stream: TcpStream, peer: SocketAddr, ctx: &Ctx) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut w = stream;
    while let Some(req) = read_http(&mut reader, &mut w)? {
        let (status, ctype, body) = match (req.method.as_str(), Queue::from_path(&req.path)) {
            ("POST", Some(q)) => match IppRequest::parse(&req.body) {
                Some(ipp) => {
                    let host = req.host.clone().unwrap_or_else(|| format!("localhost:{}", ctx.port));
                    (200, "application/ipp", handle(ctx, q, &host, &peer, ipp))
                }
                None => (400, "text/plain", b"bad IPP request".to_vec()),
            },
            ("GET", _) if req.path.starts_with("/icon") => (200, "image/png", icon_png()),
            ("GET", _) => (200, "text/html; charset=utf-8", info_page(ctx).into_bytes()),
            _ => (404, "text/plain", b"not found".to_vec()),
        };
        let reason = match status {
            200 => "OK",
            400 => "Bad Request",
            _ => "Not Found",
        };
        write!(
            w,
            "HTTP/1.1 {status} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: {}\r\n\r\n",
            body.len(),
            if req.keep_alive { "keep-alive" } else { "close" }
        )?;
        w.write_all(&body)?;
        w.flush()?;
        if !req.keep_alive {
            break;
        }
    }
    Ok(())
}

fn info_page(ctx: &Ctx) -> String {
    let rows: String = Queue::SHOWN
        .iter()
        .map(|q| format!("<li><b>{}</b>: <code>ipp://&lt;this computer&gt;:{}{}</code></li>", q.title(), ctx.port, q.path()))
        .collect();
    format!("<!doctype html><meta charset=utf-8><title>DragonPrinter</title><h1>DragonPrinter virtual printers</h1><ul>{rows}</ul>")
}

/// Answer one IPP request.
fn handle(ctx: &Ctx, q: Queue, host: &str, peer: &SocketAddr, req: IppRequest) -> Vec<u8> {
    let printer_uri = format!("ipp://{host}{}", q.path());
    let fail = |status: u16, msg: &str| {
        let mut r = Resp::new(req.version, status, req.request_id);
        r.attr(tag::TEXT, "status-message", msg.as_bytes());
        r.finish()
    };
    // RFC 8011 §4.1: version, request id, charset/language first, a target URI.
    if !(1..=2).contains(&req.version[0]) {
        return fail(VERSION_NOT_SUPPORTED, "IPP 1.1 or 2.x only");
    }
    let op_attrs: Vec<&str> = req.attrs.iter().filter(|a| a.0 == tag::OPERATION).map(|a| a.1.as_str()).collect();
    if req.request_id == 0
        || op_attrs.first() != Some(&"attributes-charset")
        || op_attrs.get(1) != Some(&"attributes-natural-language")
        || !(op_attrs.contains(&"printer-uri") || op_attrs.contains(&"job-uri"))
    {
        return fail(BAD_REQUEST, "missing request-id, attributes-charset, attributes-natural-language or printer-uri");
    }
    let format_ok = || {
        req.text("document-format")
            .map(|f| FORMATS.iter().any(|s| s.eq_ignore_ascii_case(&f)))
            .unwrap_or(true)
    };
    match req.op {
        op::GET_PRINTER_ATTRIBUTES => {
            let mut r = Resp::new(req.version, OK, req.request_id);
            r.group(tag::PRINTER);
            printer_attributes(&mut r, ctx, q, &printer_uri, host);
            r.finish()
        }
        op::VALIDATE_JOB | op::IDENTIFY_PRINTER | op::CLOSE_JOB => {
            if !format_ok() {
                return fail(FORMAT_NOT_SUPPORTED, "send PDF, JPEG, PNG, URF or PWG raster");
            }
            Resp::new(req.version, OK, req.request_id).finish()
        }
        op::PRINT_JOB | op::CREATE_JOB => {
            if !format_ok() {
                return fail(FORMAT_NOT_SUPPORTED, "send PDF, JPEG, PNG, URF or PWG raster");
            }
            if req.op == op::PRINT_JOB && req.data.is_empty() {
                return fail(BAD_REQUEST, "no document");
            }
            let job = new_job(ctx, q, &req);
            if req.op == op::PRINT_JOB {
                start_job(ctx, job.id, req.text("document-format").unwrap_or_default(), req.data.clone(), peer.ip().to_string());
            }
            job_response(ctx, &req, &printer_uri, job.id)
        }
        op::SEND_DOCUMENT => {
            let Some(id) = job_id(&req) else {
                return fail(BAD_REQUEST, "job-id missing");
            };
            let state = lock(&ctx.jobs).get(&id).map(|j| j.state);
            match state {
                None => fail(NOT_FOUND, "no such job"),
                Some(3) if !req.data.is_empty() => {
                    start_job(ctx, id, req.text("document-format").unwrap_or_default(), req.data.clone(), peer.ip().to_string());
                    job_response(ctx, &req, &printer_uri, id)
                }
                Some(3) => {
                    if req.bool("last-document").unwrap_or(true) {
                        finish_job(ctx, id, false, Some("no document".into()));
                    }
                    job_response(ctx, &req, &printer_uri, id)
                }
                Some(_) => fail(NOT_POSSIBLE, "this job already has its document"),
            }
        }
        op::CANCEL_MY_JOBS => {
            let user = req.text("requesting-user-name").unwrap_or_else(|| "guest".into());
            for j in lock(&ctx.jobs).values_mut().filter(|j| j.queue == q && j.user == user && j.state == 3) {
                j.state = 7;
                j.completed = Some(ctx.uptime());
            }
            Resp::new(req.version, OK, req.request_id).finish()
        }
        op::CANCEL_JOB => {
            let id = job_id(&req).unwrap_or(-1);
            let mut jobs = lock(&ctx.jobs);
            match jobs.get_mut(&id) {
                None => fail(NOT_FOUND, "no such job"),
                Some(j) if j.state == 3 => {
                    j.state = 7;
                    j.completed = Some(ctx.uptime());
                    Resp::new(req.version, OK, req.request_id).finish()
                }
                Some(_) => fail(NOT_POSSIBLE, "job already printing or done"),
            }
        }
        op::GET_JOB_ATTRIBUTES => {
            let id = job_id(&req).unwrap_or(-1);
            if !lock(&ctx.jobs).contains_key(&id) {
                return fail(NOT_FOUND, "no such job");
            }
            job_response(ctx, &req, &printer_uri, id)
        }
        op::GET_JOBS => {
            let completed = req.text("which-jobs").as_deref() == Some("completed");
            let jobs: Vec<JobRec> = lock(&ctx.jobs)
                .values()
                .filter(|j| j.queue == q && (j.state >= 7) == completed)
                .cloned()
                .collect();
            let mut r = Resp::new(req.version, OK, req.request_id);
            for j in jobs.iter().rev() {
                r.group(tag::JOB);
                job_attributes(&mut r, ctx, j, &printer_uri);
            }
            r.finish()
        }
        _ => fail(OP_NOT_SUPPORTED, "operation not supported"),
    }
}

/// page-ranges (1setOf rangeOfInteger) as "1-3,5".
fn page_ranges(req: &IppRequest) -> Option<String> {
    let a = req.get("page-ranges").filter(|a| a.2 == tag::RANGE)?;
    let parts: Vec<String> = a
        .3
        .iter()
        .filter(|v| v.len() == 8)
        .map(|v| {
            let lo = i32::from_be_bytes([v[0], v[1], v[2], v[3]]);
            let hi = i32::from_be_bytes([v[4], v[5], v[6], v[7]]);
            if lo == hi { lo.to_string() } else { format!("{lo}-{hi}") }
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join(","))
}

/// job-id, or the number at the end of job-uri.
fn job_id(req: &IppRequest) -> Option<i32> {
    req.int("job-id").or_else(|| req.text("job-uri")?.rsplit('/').next()?.parse().ok())
}

fn new_job(ctx: &Ctx, q: Queue, req: &IppRequest) -> JobRec {
    let id = ctx.next_job.fetch_add(1, Ordering::SeqCst);
    let job = JobRec {
        id,
        queue: q,
        name: req.text("job-name").filter(|n| !n.trim().is_empty()).unwrap_or_else(|| q.title().to_string()),
        user: req.text("requesting-user-name").unwrap_or_else(|| "guest".into()),
        state: 3,
        message: None,
        created: ctx.uptime(),
        completed: None,
        copies: req.int("copies").filter(|c| *c >= 1).map(|c| c.min(99) as u32),
        pages: page_ranges(req),
    };
    let mut jobs = lock(&ctx.jobs);
    jobs.insert(id, job.clone());
    while jobs.len() > KEEP_JOBS {
        let first = *jobs.keys().next().expect("not empty");
        jobs.remove(&first);
    }
    job
}

fn finish_job(ctx: &Ctx, id: i32, ok: bool, message: Option<String>) {
    if let Some(j) = lock(&ctx.jobs).get_mut(&id) {
        j.state = if ok { 9 } else { 8 };
        j.message = message;
        j.completed = Some(ctx.uptime());
    }
}

/// Convert and print in the background; clients follow it with Get-Job-Attributes.
fn start_job(ctx: &Ctx, id: i32, format: String, data: Vec<u8>, from: String) {
    let job = {
        let mut jobs = lock(&ctx.jobs);
        let Some(j) = jobs.get_mut(&id) else { return };
        j.state = 5;
        j.clone()
    };
    let (submit, jobs, started) = (ctx.submit.clone(), ctx.jobs.clone(), ctx.started);
    std::thread::spawn(move || {
        let outcome = (|| -> Result<(), String> {
            let doc = crate::rasterin::to_printable(&format, data).map_err(|e| e.to_string())?;
            let o = submit(
                crate::service::Job {
                    doc,
                    name: job.name.clone(),
                    copies: job.copies,
                    queue: Some(job.queue.id().into()),
                    pages: job.pages.clone(),
                },
                format!("{from} ({})", job.user),
            )?;
            if o.ok {
                Ok(())
            } else {
                Err(o.message.unwrap_or_else(|| "printing failed".into()))
            }
        })();
        if let Err(e) = &outcome {
            eprintln!("[virtual] job {id} failed: {e}");
        }
        if let Some(j) = lock(&jobs).get_mut(&id) {
            if j.state != 7 {
                j.state = if outcome.is_ok() { 9 } else { 8 };
                j.message = outcome.err();
            }
            j.completed = Some(started.elapsed().as_secs() as i32 + 1);
        }
    });
}

fn job_response(ctx: &Ctx, req: &IppRequest, printer_uri: &str, id: i32) -> Vec<u8> {
    let job = lock(&ctx.jobs).get(&id).cloned();
    let mut r = Resp::new(req.version, OK, req.request_id);
    if let Some(j) = job {
        r.group(tag::JOB);
        job_attributes(&mut r, ctx, &j, printer_uri);
    }
    r.finish()
}

fn job_attributes(r: &mut Resp, ctx: &Ctx, j: &JobRec, printer_uri: &str) {
    r.ints(tag::INTEGER, "job-id", &[j.id]);
    r.attr(tag::URI, "job-uri", format!("{printer_uri}/{}", j.id).as_bytes());
    r.attr(tag::URI, "job-printer-uri", printer_uri.as_bytes());
    r.attr(tag::NAME, "job-name", j.name.as_bytes());
    r.attr(tag::NAME, "job-originating-user-name", j.user.as_bytes());
    r.ints(tag::ENUM, "job-state", &[j.state]);
    r.strs(tag::KEYWORD, "job-state-reasons", &[j.reasons()]);
    if let Some(m) = &j.message {
        r.attr(tag::TEXT, "job-state-message", m.as_bytes());
    }
    r.ints(tag::INTEGER, "job-printer-up-time", &[ctx.uptime()]);
    r.ints(tag::INTEGER, "time-at-creation", &[j.created]);
    r.ints(tag::INTEGER, "time-at-processing", &[j.created]);
    if let Some(c) = j.completed {
        r.ints(tag::INTEGER, "time-at-completed", &[c]);
    }
}

fn printer_attributes(r: &mut Resp, ctx: &Ctx, q: Queue, printer_uri: &str, host: &str) {
    let media = q.media();
    let queued = lock(&ctx.jobs).values().filter(|j| j.queue == q && j.state < 7).count() as i32;
    r.strs(tag::URI, "printer-uri-supported", &[printer_uri]);
    r.strs(tag::KEYWORD, "uri-security-supported", &["none"]);
    r.strs(tag::KEYWORD, "uri-authentication-supported", &["none"]);
    r.attr(tag::NAME, "printer-name", q.title().as_bytes());
    r.attr(tag::TEXT, "printer-info", q.title().as_bytes());
    r.attr(tag::TEXT, "printer-location", b"DragonPrinter");
    r.attr(tag::TEXT, "printer-make-and-model", b"DragonPrinter Virtual Printer");
    r.attr(
        tag::TEXT,
        "printer-device-id",
        b"MFG:DragonPrinter;MDL:Virtual Printer;CMD:PDF,URF,PWGRaster,JPEG;CLS:PRINTER;",
    );
    r.attr(tag::URI, "printer-uuid", format!("urn:uuid:{}", ctx.uuid(q)).as_bytes());
    r.attr(tag::URI, "printer-more-info", format!("http://{host}/").as_bytes());
    r.ints(tag::ENUM, "printer-state", &[if queued > 0 { 4 } else { 3 }]);
    r.strs(tag::KEYWORD, "printer-state-reasons", &["none"]);
    r.attr(tag::BOOLEAN, "printer-is-accepting-jobs", &[1]);
    r.ints(tag::INTEGER, "queued-job-count", &[queued]);
    r.ints(tag::INTEGER, "printer-up-time", &[ctx.uptime()]);
    r.strs(tag::KEYWORD, "ipp-versions-supported", &["1.1", "2.0"]);
    r.strs(tag::KEYWORD, "ipp-features-supported", &["ipp-everywhere"]);
    r.ints(
        tag::ENUM,
        "operations-supported",
        &[
            op::PRINT_JOB as i32,
            op::VALIDATE_JOB as i32,
            op::CREATE_JOB as i32,
            op::SEND_DOCUMENT as i32,
            op::CANCEL_JOB as i32,
            op::GET_JOB_ATTRIBUTES as i32,
            op::GET_JOBS as i32,
            op::GET_PRINTER_ATTRIBUTES as i32,
            op::CLOSE_JOB as i32,
            op::IDENTIFY_PRINTER as i32,
            op::CANCEL_MY_JOBS as i32,
        ],
    );
    r.attr(tag::CHARSET, "charset-configured", b"utf-8");
    r.strs(tag::CHARSET, "charset-supported", &["utf-8"]);
    r.attr(tag::LANGUAGE, "natural-language-configured", b"en");
    r.strs(tag::LANGUAGE, "generated-natural-language-supported", &["en"]);
    r.attr(tag::MIME, "document-format-default", b"application/pdf");
    r.strs(tag::MIME, "document-format-supported", FORMATS);
    r.strs(tag::KEYWORD, "pdl-override-supported", &["attempted"]);
    r.strs(tag::KEYWORD, "compression-supported", &["none"]);
    r.attr(tag::BOOLEAN, "multiple-document-jobs-supported", &[0]);
    r.ints(tag::INTEGER, "multiple-operation-time-out", &[60]);
    r.strs(tag::KEYWORD, "which-jobs-supported", &["completed", "not-completed"]);
    r.strs(tag::KEYWORD, "printer-kind", &[q.kind()]);
    // What a job can ask for.
    r.strs(
        tag::KEYWORD,
        "job-creation-attributes-supported",
        &["copies", "media", "media-col", "sides", "print-quality", "printer-resolution", "orientation-requested", "print-color-mode", "print-scaling"],
    );
    r.ints(tag::INTEGER, "copies-default", &[1]);
    r.range("copies-supported", 1, 99);
    r.strs(tag::KEYWORD, "media-default", &[media[0].0]);
    r.strs(tag::KEYWORD, "media-ready", &[media[0].0]);
    r.strs(tag::KEYWORD, "media-supported", &media.iter().map(|m| m.0).collect::<Vec<_>>());
    r.media_col("media-col-default", media[0].1, media[0].2, media[0].3);
    r.media_col("media-col-ready", media[0].1, media[0].2, media[0].3);
    for (i, m) in media.iter().enumerate() {
        r.media_col(if i == 0 { "media-col-database" } else { "" }, m.1, m.2, m.3);
    }
    r.strs(
        tag::KEYWORD,
        "media-col-supported",
        &["media-size", "media-bottom-margin", "media-left-margin", "media-right-margin", "media-top-margin"],
    );
    let margins = [media[0].3];
    for side in ["bottom", "left", "right", "top"] {
        r.ints(tag::INTEGER, &format!("media-{side}-margin-supported"), &margins);
    }
    r.strs(tag::KEYWORD, "sides-default", &["one-sided"]);
    r.strs(tag::KEYWORD, "sides-supported", &["one-sided"]);
    r.ints(tag::ENUM, "orientation-requested-default", &[3]);
    r.ints(tag::ENUM, "orientation-requested-supported", &[3, 4, 5, 6]);
    r.ints(tag::ENUM, "print-quality-default", &[4]);
    r.ints(tag::ENUM, "print-quality-supported", &[3, 4, 5]);
    r.resolutions("printer-resolution-default", &[600]);
    r.resolutions("printer-resolution-supported", &[300, 600]);
    r.attr(tag::BOOLEAN, "color-supported", &[0]);
    r.strs(tag::KEYWORD, "print-color-mode-default", &["monochrome"]);
    r.strs(tag::KEYWORD, "print-color-mode-supported", &["monochrome"]);
    r.strs(tag::KEYWORD, "print-scaling-default", &["auto"]);
    r.strs(tag::KEYWORD, "print-scaling-supported", &["auto", "fit", "fill", "none"]);
    r.strs(tag::KEYWORD, "output-bin-default", &["face-down"]);
    r.strs(tag::KEYWORD, "output-bin-supported", &["face-down"]);
    // Raster formats for clients that don't send PDF.
    r.strs(tag::KEYWORD, "urf-supported", &["V1.4", "W8", "SRGB24", "RS300-600", "CP1", "IS1", "MT1-2-3-4-5"]);
    r.resolutions("pwg-raster-document-resolution-supported", &[300, 600]);
    r.strs(tag::KEYWORD, "pwg-raster-document-type-supported", &["sgray_8", "srgb_8"]);
    r.strs(tag::KEYWORD, "pwg-raster-document-sheet-back", &["normal"]);
    r.strs(tag::URI_SCHEME, "reference-uri-schemes-supported", &["http"]);
    // Further attributes IPP Everywhere clients expect.
    r.ints(tag::ENUM, "finishings-default", &[3]);
    r.ints(tag::ENUM, "finishings-supported", &[3]);
    for (i, m) in media.iter().enumerate() {
        r.attr(tag::BEG_COLLECTION, if i == 0 { "media-size-supported" } else { "" }, b"");
        r.member("x-dimension");
        r.attr(tag::INTEGER, "", &m.1.to_be_bytes());
        r.member("y-dimension");
        r.attr(tag::INTEGER, "", &m.2.to_be_bytes());
        r.attr(tag::END_COLLECTION, "", b"");
    }
    r.ints(tag::INTEGER, "pages-per-minute", &[20]);
    r.strs(tag::KEYWORD, "identify-actions-default", &["display"]);
    r.strs(tag::KEYWORD, "identify-actions-supported", &["display"]);
    r.attr(tag::BOOLEAN, "job-ids-supported", &[1]);
    r.attr(tag::BOOLEAN, "preferred-attributes-supported", &[0]);
    r.strs(tag::KEYWORD, "media-source-supported", &["auto"]);
    r.strs(tag::KEYWORD, "media-type-supported", &["stationery"]);
    r.strs(tag::KEYWORD, "multiple-operation-time-out-action", &["abort-job"]);
    r.strs(tag::KEYWORD, "overrides-supported", &["document-number", "pages"]);
    r.attr(tag::BOOLEAN, "page-ranges-supported", &[1]);
    r.strs(tag::KEYWORD, "print-content-optimize-default", &["auto"]);
    r.strs(tag::KEYWORD, "print-content-optimize-supported", &["auto"]);
    r.strs(tag::KEYWORD, "print-rendering-intent-default", &["auto"]);
    r.strs(tag::KEYWORD, "print-rendering-intent-supported", &["auto"]);
    let now = date_time(std::time::SystemTime::now());
    r.attr(tag::DATE_TIME, "printer-config-change-date-time", &now);
    r.ints(tag::INTEGER, "printer-config-change-time", &[1]);
    r.attr(tag::DATE_TIME, "printer-state-change-date-time", &now);
    r.ints(tag::INTEGER, "printer-state-change-time", &[1]);
    r.attr(tag::DATE_TIME, "printer-current-time", &now);
    r.attr(tag::UNKNOWN, "printer-geo-location", b"");
    r.strs(tag::KEYWORD, "printer-get-attributes-supported", &["document-format"]);
    r.strs(tag::URI, "printer-icons", &[&format!("http://{host}/icon.png")]);
    r.attr(tag::TEXT, "printer-organization", b"");
    r.attr(tag::TEXT, "printer-organizational-unit", b"");
    // A virtual printer never runs out: report a full "supply".
    r.attr(
        tag::OCTET_STRING,
        "printer-supply",
        b"index=1;class=supplyThatIsConsumed;type=toner;unit=percent;maxcapacity=100;level=100;colorantname=black;",
    );
    r.attr(tag::TEXT, "printer-supply-description", b"Black (forwarded to the real printer)");
    r.attr(tag::URI, "printer-supply-info-uri", format!("http://{host}/").as_bytes());
}

/// RFC 2579 DateAndTime in UTC.
pub fn date_time(t: std::time::SystemTime) -> [u8; 11] {
    let secs = t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u8;
    let year = (yoe + era * 400 + i64::from(month <= 2)) as u16;
    let y = year.to_be_bytes();
    [y[0], y[1], month, day, (rem / 3600) as u8, (rem / 60 % 60) as u8, (rem % 60) as u8, 0, b'+', 0, 0]
}

/// 128×128 PNG printer icon for printer-icons.
fn icon_png() -> Vec<u8> {
    let img = image::RgbaImage::from_fn(128, 128, |x, y| {
        let inside = |x0: u32, y0: u32, x1: u32, y1: u32| x >= x0 && x < x1 && y >= y0 && y < y1;
        if inside(36, 14, 92, 46) || inside(36, 84, 92, 116) {
            image::Rgba([255, 255, 255, 255]) // paper
        } else if inside(14, 40, 114, 96) {
            image::Rgba([33, 82, 140, 255]) // body
        } else {
            image::Rgba([0, 0, 0, 0])
        }
    });
    let mut out = std::io::Cursor::new(Vec::new());
    let _ = img.write_to(&mut out, image::ImageFormat::Png);
    out.into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(op: u16, attrs: &[(u8, &str, &[u8])], data: &[u8]) -> Vec<u8> {
        let mut b = vec![2, 0];
        b.extend_from_slice(&op.to_be_bytes());
        b.extend_from_slice(&7u32.to_be_bytes());
        b.push(tag::OPERATION);
        for (t, n, v) in attrs {
            b.push(*t);
            b.extend_from_slice(&(n.len() as u16).to_be_bytes());
            b.extend_from_slice(n.as_bytes());
            b.extend_from_slice(&(v.len() as u16).to_be_bytes());
            b.extend_from_slice(v);
        }
        b.push(tag::END);
        b.extend_from_slice(data);
        b
    }

    #[test]
    fn parses_a_print_job() {
        let b = request(
            op::PRINT_JOB,
            &[
                (tag::CHARSET, "attributes-charset", b"utf-8"),
                (tag::NAME, "job-name", b"Bill 7"),
                (tag::MIME, "document-format", b"application/pdf"),
                (tag::INTEGER, "copies", &2i32.to_be_bytes()),
                (tag::KEYWORD, "requested-attributes", b"job-id"),
                (tag::KEYWORD, "", b"job-state"),
            ],
            b"%PDF-1.4 x",
        );
        let r = IppRequest::parse(&b).unwrap();
        assert_eq!((r.version, r.op, r.request_id), ([2, 0], op::PRINT_JOB, 7));
        assert_eq!(r.text("job-name").as_deref(), Some("Bill 7"));
        assert_eq!(r.int("copies"), Some(2));
        assert_eq!(r.get("requested-attributes").unwrap().3.len(), 2);
        assert_eq!(r.data, b"%PDF-1.4 x");
    }

    #[test]
    fn truncated_requests_are_rejected() {
        let b = request(op::PRINT_JOB, &[(tag::NAME, "job-name", b"x")], b"");
        assert!(IppRequest::parse(&b[..b.len() - 3]).is_none());
        assert!(IppRequest::parse(b"\x02\x00").is_none());
    }

    #[test]
    fn response_round_trips_through_our_parser() {
        let mut r = Resp::new([2, 0], OK, 9);
        r.group(tag::PRINTER);
        r.strs(tag::KEYWORD, "sides-supported", &["one-sided", "two-sided-long-edge"]);
        r.media_col("media-col-default", 8000, 29700, 0);
        r.range("copies-supported", 1, 99);
        let b = r.finish();
        // A response has the same shape as a request: status in place of op.
        let p = IppRequest::parse(&b).unwrap();
        assert_eq!((p.op, p.request_id), (OK, 9));
        assert_eq!(p.text("attributes-charset").as_deref(), Some("utf-8"));
        assert_eq!(p.get("sides-supported").unwrap().3.len(), 2);
        assert!(p.data.is_empty());
    }

    /// Apple's IPP Everywhere conformance suite (`ipptool`, macOS/CUPS) against
    /// a running server with a stand-in printer:
    /// `cargo test ipp_everywhere -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn ipp_everywhere_conformance() {
        let printed = Arc::new(Mutex::new(Vec::<(String, Option<String>, usize)>::new()));
        let log = printed.clone();
        let submit: Submit = Arc::new(move |job, _from| {
            assert!(crate::service::sniff(&job.doc).is_some(), "UI gets PDF/JPEG/PNG");
            lock(&log).push((job.name, job.queue, job.doc.len()));
            Ok(crate::service::Outcome { ok: true, job_id: Some(1), pages: Some(1), message: None })
        });
        let v = Virtual::default();
        let port = 18631;
        v.start_with(port, submit, false).unwrap();
        let dir = "/usr/share/cups/ipptool";
        for (queue, test) in [("print", "ipp-everywhere.test"), ("receipt", "ipp-everywhere.test")] {
            let out = std::process::Command::new("ipptool")
                .args(["-tI", "-T", "30", "-V", "2.0"])
                .arg(format!("ipp://localhost:{port}/ipp/{queue}"))
                .arg(format!("{dir}/{test}"))
                .current_dir(dir)
                .output()
                .expect("ipptool");
            let text = String::from_utf8_lossy(&out.stdout);
            println!("--- {queue}\n{text}");
            assert!(!text.contains("[FAIL]"), "conformance failures on {queue}");
        }
        // Real jobs: PDF and JPEG with Print-Job (waiting for completion),
        // Create-Job + Send-Document, and Apple raster from our own encoder.
        let urf_path = std::env::temp_dir().join("dragonprinter-test.urf");
        let bits = vec![0x0fu8; 8 * 16];
        let urf = crate::urf::encode(&[crate::urf::PageSize { width: 64, height: 16 }], crate::urf::Depth::Bits, &bits, 600, 4).unwrap();
        std::fs::write(&urf_path, urf).unwrap();
        let urf_file = urf_path.to_string_lossy().to_string();
        for (queue, test, file, format) in [
            ("print", "print-job-and-wait.test", "document-a4.pdf", "application/pdf"),
            ("receipt", "print-job-and-wait.test", "gray.jpg", "image/jpeg"),
            ("receipt", "create-job.test", "onepage-a4.pdf", "application/pdf"),
            ("receipt", "print-job-and-wait.test", urf_file.as_str(), "image/urf"),
        ] {
            let out = std::process::Command::new("ipptool")
                .args(["-t", "-T", "30", "-d", &format!("filetype={format}"), "-f", file])
                .arg(format!("ipp://localhost:{port}/ipp/{queue}"))
                .arg(format!("{dir}/{test}"))
                .current_dir(dir)
                .output()
                .expect("ipptool");
            let text = String::from_utf8_lossy(&out.stdout);
            println!("--- {queue} {test} {file}\n{text}");
            assert!(!text.contains("[FAIL]"), "{test} failed on {queue} with {file}");
        }
        std::thread::sleep(Duration::from_millis(500));
        let printed = lock(&printed).clone();
        println!("printed: {printed:?}");
        assert_eq!(printed.len(), 4, "every job reached the printer");
        assert_eq!(printed[0].1.as_deref(), Some("documents"));
        assert!(printed[1..].iter().all(|p| p.1.as_deref() == Some("receipts")));
        v.stop();
    }

    #[test]
    fn date_time_is_utc_calendar_time() {
        let t = std::time::UNIX_EPOCH + Duration::from_secs(1_795_500_000); // 2026-11-24 06:00:00 UTC
        assert_eq!(date_time(t), [0x07, 0xea, 11, 24, 6, 0, 0, 0, b'+', 0, 0]);
        assert_eq!(&date_time(std::time::UNIX_EPOCH)[..4], &[0x07, 0xb2, 1, 1]);
    }

    #[test]
    fn queues_by_path_and_peers_by_network() {
        assert_eq!(Queue::from_path("/ipp/receipt"), Some(Queue::Receipts));
        assert_eq!(Queue::from_path("/ipp/print/12"), Some(Queue::Documents));
        assert_eq!(Queue::from_path("/ipp/label"), Some(Queue::Labels));
        assert_eq!(Queue::from_path("/ipp/other"), None);
        assert!(allowed_peer("192.168.0.20".parse().unwrap()));
        assert!(allowed_peer("127.0.0.1".parse().unwrap()));
        assert!(allowed_peer("fe80::1".parse().unwrap()));
        assert!(!allowed_peer("8.8.8.8".parse().unwrap()));
    }
}
