//! Local print service: other programs (billing, POS, ERP, a web page) send
//! documents here and DragonPrinter prints them with the saved auto-print
//! settings, the same way as the Print screen (clear raster, darkness, …).
//!
//! ```text
//! POST /print            body: PDF / JPEG / PNG bytes          → 200 {"ok":true,"jobId":12,"pages":1}
//!   headers: X-Api-Key: <key>   (or Authorization: Bearer <key>)
//!   query:   ?copies=2&name=Bill%201042&queue=receipts&pages=1-2
//! POST /print            JSON {"document":"<base64>","name":"…","copies":2}
//! GET  /health           → 200 {"ok":true,"app":"DragonPrinter"}
//! ```
//!
//! The HTTP side is deliberately tiny (std only, one thread per request,
//! `Connection: close`). Rendering and printing run in the UI, which already
//! does both: a request becomes a `remote-job` event, the UI fetches the bytes
//! with `remote_job_take`, prints, and answers with `remote_job_finish`; the
//! request waits for that answer.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

pub const MAX_BODY: usize = 50 * 1024 * 1024;
// Long enough for a cashier to answer a held job on the POS jobs page.
const JOB_TIMEOUT: Duration = Duration::from_secs(600);
const IO_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub port: u16,
    pub api_key: String,
    /// Listen on every network interface, not only this computer.
    pub allow_lan: bool,
}

/// What the UI gets told about a document waiting to print.
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RemoteJob {
    pub id: u64,
    pub name: String,
    pub mime: String,
    pub size: usize,
    pub copies: Option<u32>,
    /// "documents", "receipts" or "labels"; None lets DragonPrinter decide from the page size.
    pub queue: Option<String>,
    /// Pages to print, e.g. "1-3,5"; None = all.
    pub pages: Option<String>,
    /// Address of the program that sent it.
    pub from: String,
    /// The web site that sent it from a browser on this computer, without an
    /// API key: the app asks once whether that site may print. None = trusted
    /// (sent with the key, or by the virtual printer / cloud relay).
    pub site: Option<String>,
    /// For an HTML document: the site its images and styles come from
    /// (`base=` parameter, else the sending page's Origin).
    pub base: Option<String>,
}

/// The UI's answer, passed back to the sender as JSON.
#[derive(Deserialize, Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    pub ok: bool,
    pub job_id: Option<i32>,
    pub pages: Option<u32>,
    pub message: Option<String>,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub running: bool,
    pub address: Option<String>,
}

pub(crate) struct Pending {
    bytes: Option<Vec<u8>>,
    done: mpsc::Sender<Outcome>,
}

struct Running {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    /// The settings it runs with: starting again with the same ones keeps it.
    key: String,
    allow_lan: bool,
}

#[derive(Default)]
pub struct Service {
    running: Mutex<Option<Running>>,
    pending: Arc<Mutex<HashMap<u64, Pending>>>,
    next_id: Arc<AtomicU64>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Service {
    pub fn status(&self) -> Status {
        let r = lock(&self.running);
        Status { running: r.is_some(), address: r.as_ref().map(|r| r.addr.to_string()) }
    }

    pub fn stop(&self) -> Status {
        if let Some(r) = lock(&self.running).take() {
            r.stop.store(true, Ordering::SeqCst);
            eprintln!("[service] stopped {}", r.addr);
        }
        self.status()
    }

    pub fn start(&self, app: AppHandle, config: Config) -> Result<Status, String> {
        if config.api_key.trim().len() < 16 {
            return Err("api_key_short".into());
        }
        // Already running with these settings (e.g. the screen asked twice): keep it.
        if lock(&self.running)
            .as_ref()
            .is_some_and(|r| r.addr.port() == config.port && r.key == config.api_key.trim() && r.allow_lan == config.allow_lan)
        {
            return Ok(self.status());
        }
        self.stop();
        let ip = if config.allow_lan { [0, 0, 0, 0] } else { [127, 0, 0, 1] };
        // The stopped listener lets go of the port within ~100 ms: retry briefly.
        let mut tries = 0;
        let listener = loop {
            match TcpListener::bind(SocketAddr::from((ip, config.port))) {
                Ok(l) => break l,
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && tries < 20 => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                Err(e) => return Err(format!("bind: {e}")),
            }
        };
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        let stop = Arc::new(AtomicBool::new(false));
        let ctx = Ctx {
            app,
            key: config.api_key.trim().to_string(),
            pending: self.pending.clone(),
            next_id: self.next_id.clone(),
        };
        {
            let stop = stop.clone();
            std::thread::spawn(move || accept_loop(listener, stop, ctx));
        }
        eprintln!("[service] listening on {addr}");
        *lock(&self.running) = Some(Running {
            addr,
            stop,
            key: config.api_key.trim().to_string(),
            allow_lan: config.allow_lan,
        });
        Ok(self.status())
    }

    /// The document of a waiting job (once).
    pub fn take(&self, id: u64) -> Option<Vec<u8>> {
        lock(&self.pending).get_mut(&id).and_then(|p| p.bytes.take())
    }

    /// Print a document from elsewhere in the app (the virtual printer) and wait.
    pub fn submit(&self, app: &AppHandle, job: Job, from: String) -> Result<Outcome, String> {
        submit(app, &self.pending, &self.next_id, job, from, None, None)
    }

    /// Same, for an HTML document whose images and styles come from `base`.
    pub fn submit_html(&self, app: &AppHandle, job: Job, from: String, base: Option<String>) -> Result<Outcome, String> {
        submit(app, &self.pending, &self.next_id, job, from, None, base)
    }

    pub fn finish(&self, id: u64, outcome: Outcome) -> bool {
        match lock(&self.pending).remove(&id) {
            Some(p) => p.done.send(outcome).is_ok(),
            None => false,
        }
    }
}

#[derive(Clone)]
struct Ctx {
    app: AppHandle,
    key: String,
    pending: Arc<Mutex<HashMap<u64, Pending>>>,
    next_id: Arc<AtomicU64>,
}

fn accept_loop(listener: TcpListener, stop: Arc<AtomicBool>, ctx: Ctx) {
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, peer)) => {
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
                    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
                    if let Err(e) = handle(stream, peer, &ctx) {
                        eprintln!("[service] {peer}: {e}");
                    }
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => {
                eprintln!("[service] accept: {e}");
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    }
}

// ------------------------------------------------------------------ HTTP

#[derive(Debug, PartialEq)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub query: HashMap<String, String>,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

/// Read one HTTP/1.x request. Errors carry the status to answer with.
pub fn read_request(r: &mut impl BufRead) -> Result<Request, (u16, String)> {
    let mut line = String::new();
    r.read_line(&mut line).map_err(|e| (400, e.to_string()))?;
    let mut parts = line.split_whitespace();
    let (Some(method), Some(target)) = (parts.next(), parts.next()) else {
        return Err((400, "bad request line".into()));
    };
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut headers = HashMap::new();
    loop {
        let mut h = String::new();
        r.read_line(&mut h).map_err(|e| (400, e.to_string()))?;
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if headers.len() > 100 {
            return Err((431, "too many headers".into()));
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let len: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    if len > MAX_BODY {
        return Err((413, format!("document larger than {} MB", MAX_BODY / 1024 / 1024)));
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body).map_err(|e| (400, format!("body: {e}")))?;
    Ok(Request {
        method: method.to_ascii_uppercase(),
        path: path.to_string(),
        query: query
            .split('&')
            .filter_map(|kv| kv.split_once('='))
            .map(|(k, v)| (url_decode(k), url_decode(v)))
            .collect(),
        headers,
        body,
    })
}

pub fn url_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        match (b[i], hex) {
            (b'%', Some(v)) => {
                out.push(v);
                i += 3;
            }
            (b'+', _) => {
                out.push(b' ');
                i += 1;
            }
            (c, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The web site (`Origin`, e.g. `https://pos.example.com`) of a request a
/// browser on this computer sent; None for other computers, for programs that
/// aren't browsers, and for local files (`Origin: null`).
pub fn browser_site(req: &Request, peer: SocketAddr) -> Option<String> {
    if !peer.ip().is_loopback() {
        return None;
    }
    let origin = req.headers.get("origin")?.trim();
    (origin.starts_with("http://") || origin.starts_with("https://")).then(|| origin.trim_end_matches('/').to_string())
}

/// The API key from `X-Api-Key` or `Authorization: Bearer`.
pub fn presented_key(req: &Request) -> Option<&str> {
    req.headers
        .get("x-api-key")
        .map(String::as_str)
        .or_else(|| req.headers.get("authorization").and_then(|a| a.strip_prefix("Bearer ")))
        .map(str::trim)
}

/// Same length and bytes, without stopping at the first difference.
fn keys_match(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn sniff(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"%PDF") {
        Some("application/pdf")
    } else if b.starts_with(&[0xff, 0xd8]) {
        Some("image/jpeg")
    } else if b.starts_with(&[0x89, b'P', b'N', b'G']) {
        Some("image/png")
    } else if looks_like_html(b) {
        Some("text/html")
    } else {
        None
    }
}

/// A receipt or page as HTML (what a web POS prints): starts with a tag and
/// has a typical HTML element near the start.
pub fn looks_like_html(b: &[u8]) -> bool {
    let head = String::from_utf8_lossy(&b[..b.len().min(2048)]).to_ascii_lowercase();
    let t = head.trim_start_matches('\u{feff}').trim_start();
    t.starts_with('<')
        && ["<!doctype html", "<html", "<head", "<body", "<div", "<table", "<style", "<p", "<span", "<img", "<svg"]
            .iter()
            .any(|tag| t.contains(tag))
}

#[derive(Deserialize)]
struct JsonJob {
    #[serde(alias = "base64", alias = "pdf")]
    document: String,
    name: Option<String>,
    copies: Option<u32>,
    queue: Option<String>,
    pages: Option<String>,
}

/// A document to print, as a request asked for it.
#[derive(Debug, PartialEq)]
pub struct Job {
    pub doc: Vec<u8>,
    pub name: String,
    pub copies: Option<u32>,
    pub queue: Option<String>,
    /// Pages to print, e.g. "1-3,5"; None = all.
    pub pages: Option<String>,
}

/// Only the queues DragonPrinter has; anything else means "decide by size".
pub fn queue_name(q: Option<&str>) -> Option<String> {
    match q.map(|q| q.trim().to_ascii_lowercase()).as_deref() {
        Some("receipt" | "receipts" | "pos") => Some("receipts".into()),
        Some("document" | "documents" | "a4" | "invoice") => Some("documents".into()),
        Some("label" | "labels" | "sticker" | "shipping") => Some("labels".into()),
        _ => None,
    }
}

/// Document, name and copies from a raw or JSON body.
pub fn parse_job(req: &Request) -> Result<Job, (u16, String)> {
    let is_json = req.headers.get("content-type").is_some_and(|t| t.starts_with("application/json"));
    let (doc, name, copies, queue, pages) = if is_json {
        let j: JsonJob = serde_json::from_slice(&req.body).map_err(|e| (400, format!("json: {e}")))?;
        let b64 = j.document.split_once("base64,").map(|(_, d)| d).unwrap_or(&j.document);
        let doc = base64::engine::general_purpose::STANDARD
            .decode(b64.trim())
            .map_err(|e| (400, format!("document is not base64: {e}")))?;
        (doc, j.name, j.copies, j.queue, j.pages)
    } else {
        (
            req.body.clone(),
            req.query.get("name").cloned(),
            req.query.get("copies").and_then(|c| c.parse().ok()),
            req.query.get("queue").cloned(),
            req.query.get("pages").cloned(),
        )
    };
    if doc.is_empty() {
        return Err((400, "empty document".into()));
    }
    if sniff(&doc).is_none() {
        return Err((415, "send a PDF, JPEG, PNG or HTML document".into()));
    }
    let copies = copies.map(|c| c.clamp(1, 99));
    let name: String = name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| "Document".into()).chars().take(100).collect();
    let pages = pages.filter(|p| !p.trim().is_empty() && p.chars().all(|c| c.is_ascii_digit() || " ,-".contains(c)));
    Ok(Job { doc, name, copies, queue: queue_name(queue.as_deref()), pages })
}

fn respond(s: &mut TcpStream, status: u16, body: &serde_json::Value) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        502 => "Bad Gateway",
        504 => "Gateway Timeout",
        _ => "Error",
    };
    let text = if status == 204 { String::new() } else { body.to_string() };
    write!(
        s,
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\n\
         Access-Control-Allow-Origin: *\r\n\
         Access-Control-Allow-Methods: GET, POST, OPTIONS\r\n\
         Access-Control-Allow-Headers: Content-Type, X-Api-Key, Authorization\r\n\
         Access-Control-Allow-Private-Network: true\r\n\
         Connection: close\r\n\r\n{text}",
        text.len()
    )?;
    s.flush()
}

fn error(s: &mut TcpStream, status: u16, msg: &str) -> std::io::Result<()> {
    respond(s, status, &serde_json::json!({ "ok": false, "error": msg }))
}

fn handle(stream: TcpStream, peer: SocketAddr, ctx: &Ctx) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut s = stream;
    let req = match read_request(&mut reader) {
        Ok(r) => r,
        Err((status, msg)) => return error(&mut s, status, &msg),
    };
    match (req.method.as_str(), req.path.trim_end_matches('/')) {
        ("OPTIONS", _) => respond(&mut s, 204, &serde_json::Value::Null),
        ("GET", "/health") | ("GET", "") => respond(
            &mut s,
            200,
            &serde_json::json!({ "ok": true, "app": "DragonPrinter", "version": env!("CARGO_PKG_VERSION") }),
        ),
        ("POST", "/print") => {
            // With the API key: any program. Without it: only a web page in a
            // browser on this computer (it names its site in Origin), which the
            // app lets print once the person allows that site.
            let site = if presented_key(&req).is_some_and(|k| keys_match(k, &ctx.key)) {
                None
            } else {
                match browser_site(&req, peer) {
                    Some(site) => Some(site),
                    None => return error(&mut s, 401, "missing or wrong API key (X-Api-Key header)"),
                }
            };
            let job = match parse_job(&req) {
                Ok(j) => j,
                Err((status, msg)) => return error(&mut s, status, &msg),
            };
            // Where an HTML receipt's images and styles come from.
            let base = req
                .query
                .get("base")
                .cloned()
                .or_else(|| req.headers.get("origin").cloned())
                .filter(|b| b.starts_with("http://") || b.starts_with("https://"));
            match submit(&ctx.app, &ctx.pending, &ctx.next_id, job, peer.ip().to_string(), site, base) {
                Ok(o) if o.ok => respond(&mut s, 200, &serde_json::json!({ "ok": true, "jobId": o.job_id, "pages": o.pages })),
                Ok(o) => error(&mut s, 502, o.message.as_deref().unwrap_or("printing failed")),
                Err(msg) => error(&mut s, 504, &msg),
            }
        }
        _ => error(&mut s, 404, "not found: use POST /print or GET /health"),
    }
}

/// Hand a document to the UI to print and wait for the outcome. Also used
/// by the virtual IPP printer.
pub(crate) fn submit(
    app: &AppHandle,
    pending: &Mutex<HashMap<u64, Pending>>,
    next_id: &AtomicU64,
    job: Job,
    from: String,
    site: Option<String>,
    base: Option<String>,
) -> Result<Outcome, String> {
    let id = next_id.fetch_add(1, Ordering::SeqCst) + 1;
    let (tx, rx) = mpsc::channel();
    let remote = RemoteJob {
        id,
        name: job.name,
        mime: sniff(&job.doc).unwrap_or_default().to_string(),
        size: job.doc.len(),
        copies: job.copies,
        queue: job.queue,
        pages: job.pages,
        from,
        site,
        base,
    };
    lock(pending).insert(id, Pending { bytes: Some(job.doc), done: tx });
    eprintln!("[service] job {id} from {}: {} ({} bytes, queue {:?})", remote.from, remote.name, remote.size, remote.queue);
    if app.emit("remote-job", &remote).is_err() {
        lock(pending).remove(&id);
        return Err("DragonPrinter window is not ready".into());
    }
    rx.recv_timeout(JOB_TIMEOUT).map_err(|_| {
        lock(pending).remove(&id);
        "timed out waiting for the printer".to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(raw: &[u8]) -> Result<Request, (u16, String)> {
        read_request(&mut BufReader::new(raw))
    }

    #[test]
    fn parses_a_raw_pdf_post() {
        let r = req(b"POST /print?copies=2&name=Bill%20No+7 HTTP/1.1\r\nX-Api-Key: k\r\nContent-Length: 8\r\n\r\n%PDF-1.4").unwrap();
        assert_eq!((r.method.as_str(), r.path.as_str()), ("POST", "/print"));
        assert_eq!(presented_key(&r), Some("k"));
        let j = parse_job(&r).unwrap();
        assert_eq!(j.doc, b"%PDF-1.4");
        assert_eq!(j.name, "Bill No 7");
        assert_eq!(j.copies, Some(2));
        assert_eq!(j.queue, None);
    }

    #[test]
    fn parses_a_json_base64_post() {
        let b64 = base64::engine::general_purpose::STANDARD.encode(b"%PDF-1.7 x");
        let body = format!(r#"{{"document":"data:application/pdf;base64,{b64}","name":"Invoice","copies":120,"queue":"POS"}}"#);
        let raw = format!(
            "POST /print HTTP/1.1\r\nContent-Type: application/json\r\nAuthorization: Bearer abc\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let r = req(raw.as_bytes()).unwrap();
        assert_eq!(presented_key(&r), Some("abc"));
        let j = parse_job(&r).unwrap();
        assert_eq!(j.doc, b"%PDF-1.7 x");
        assert_eq!(j.name, "Invoice");
        assert_eq!(j.copies, Some(99), "clamped to the IPP maximum");
        assert_eq!(j.queue.as_deref(), Some("receipts"));
    }

    #[test]
    fn rejects_unknown_documents_and_huge_bodies() {
        let r = req(b"POST /print HTTP/1.1\r\nContent-Length: 5\r\n\r\nhello").unwrap();
        assert_eq!(parse_job(&r).unwrap_err().0, 415);
        let big = format!("POST /print HTTP/1.1\r\nContent-Length: {}\r\n\r\n", MAX_BODY + 1);
        assert_eq!(req(big.as_bytes()).unwrap_err().0, 413);
    }

    #[test]
    fn keys_compare_exactly() {
        assert!(keys_match("abcdef", "abcdef"));
        assert!(!keys_match("abcdef", "abcdeg"));
        assert!(!keys_match("abc", "abcdef"));
    }

    #[test]
    fn url_decoding() {
        assert_eq!(url_decode("a%20b+c"), "a b c");
        assert_eq!(url_decode("100%"), "100%");
        assert_eq!(url_decode("%zz"), "%zz");
    }
}
