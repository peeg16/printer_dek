mod bitpages;
mod bitpdf;
mod bridge;
mod client;
mod density;
mod device;
mod discovery;
mod error;
mod escl;
mod escpos;
mod hosts;
mod installed;
mod ipp;
mod ippserver;
mod labels;
mod ledm;
mod link;
mod netscan;
mod office;
mod pdf;
mod pwg;
mod rasterin;
mod reach;
mod service;
mod session;
mod urf;
#[cfg(windows)]
mod winprint;
mod wsscan;
mod xml;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, State};

use client::Printer;
use device::Hints;
use error::{Error, Result};
use session::{Session, SessionView};

#[derive(Default)]
struct AppState {
    session: Mutex<Session>,
    scanning: AtomicBool,
    cancel_scan: AtomicBool,
    /// Progress of the running scan, for screens that open while it runs.
    scan_progress: Mutex<Option<ScanProgress>>,
    /// Two concurrent mDNS browsers on one host disturb each other and
    /// miss slow responders, so discoveries run one at a time.
    discovery: std::sync::Arc<Mutex<()>>,
    /// Local HTTP print service for other programs.
    service: service::Service,
    /// Network printers other devices print to ("DragonPrinter Receipts", …).
    virtual_printer: ippserver::Virtual,
}

/// Lock a mutex even if a panic poisoned it: the data (pages, progress)
/// stays usable, and one failed command shouldn't break every later one.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn blocking_err(e: tauri::Error) -> Error {
    Error::Protocol(e.to_string())
}

// ------------------------------------------------------------- devices

type Found = std::sync::Arc<Mutex<BTreeMap<String, discovery::Discovered>>>;

/// Fold new finds into the shared list and stream the whole list to the UI.
fn add_found(app: &AppHandle, found: &Found, list: Vec<discovery::Discovered>) {
    if list.is_empty() {
        return;
    }
    let snapshot: Vec<_> = {
        let mut f = lock(found);
        for d in list {
            hosts::remember(&d.host, &d.addresses);
            discovery::merge(&mut f, d);
        }
        f.values().cloned().collect()
    };
    let _ = app.emit("discovery-update", &snapshot);
}

/// Name a port-scan hit. Port 631 alone also opens on computers and routers,
/// so an address counts as a printer only if it answers IPP or has port 9100.
async fn describe_hit(hit: netscan::Hit) -> Option<discovery::Discovered> {
    let host = hit.ip.to_string();
    let info = if hit.ipp {
        tokio::time::timeout(Duration::from_secs(5), ipp::printer_info(&host, None))
            .await
            .ok()
            .and_then(|r| r.ok())
    } else {
        None
    };
    if info.is_none() && !hit.raw {
        return None;
    }
    let raw_only = info.is_none();
    let name = info
        .and_then(|i| i.make_and_model.or(i.name))
        .unwrap_or_else(|| host.clone());
    Some(discovery::Discovered {
        host: host.clone(),
        name,
        addresses: vec![host],
        scanner: false,
        printer: true,
        escl_root: None,
        ipp_resource: None,
        sources: vec!["network".to_string()],
        raw_only,
    })
}

/// Bonjour, a port scan of the local subnet and the computer's installed
/// printers, all at once. Results stream through `discovery-update`.
#[tauri::command]
async fn discover_printers(
    app: AppHandle,
    state: State<'_, AppState>,
    extra: Option<Vec<String>>,
) -> Result<Vec<discovery::Discovered>> {
    let found: Found = Default::default();
    let extra = extra.unwrap_or_default();

    let bonjour = {
        let (lock, app, found) = (state.discovery.clone(), app.clone(), found.clone());
        tauri::async_runtime::spawn_blocking(move || {
            let _one_at_a_time = lock.lock().unwrap_or_else(|e| e.into_inner());
            discovery::discover(Duration::from_secs(8), |list| add_found(&app, &found, list.to_vec()))
        })
    };
    let installed = {
        let (app, found) = (app.clone(), found.clone());
        tauri::async_runtime::spawn_blocking(move || add_found(&app, &found, installed::list()))
    };
    let network = {
        let (app, found) = (app.clone(), found.clone());
        tauri::async_runtime::spawn(async move {
            let hits = tauri::async_runtime::spawn_blocking(move || {
                let (targets, errors) = netscan::targets(&extra);
                for e in errors {
                    eprintln!("[netscan] skipped range: {e}");
                }
                eprintln!("[netscan] trying {} address(es)", targets.len());
                netscan::scan(targets)
            })
            .await
            .unwrap_or_default();
            eprintln!("[netscan] {} address(es) with printer ports open", hits.len());
            let named: Vec<_> = hits.into_iter().map(|h| tauri::async_runtime::spawn(describe_hit(h))).collect();
            for task in named {
                if let Ok(Some(d)) = task.await {
                    add_found(&app, &found, vec![d]);
                }
            }
            // Second pass on large office networks: the neighbouring /24 blocks.
            let wider = netscan::wider_targets();
            if wider.is_empty() {
                return;
            }
            eprintln!("[netscan] second pass: {} address(es) around this network", wider.len());
            let hits = tauri::async_runtime::spawn_blocking(move || netscan::scan(wider)).await.unwrap_or_default();
            eprintln!("[netscan] second pass: {} with printer ports open", hits.len());
            let named: Vec<_> = hits.into_iter().map(|h| tauri::async_runtime::spawn(describe_hit(h))).collect();
            for task in named {
                if let Ok(Some(d)) = task.await {
                    add_found(&app, &found, vec![d]);
                }
            }
        })
    };

    // One source failing (e.g. mDNS blocked) shouldn't hide the others.
    if let Err(e) = bonjour.await.map_err(blocking_err)? {
        eprintln!("[discovery] bonjour failed: {e}");
    }
    let _ = installed.await;
    let _ = network.await;

    let list: Vec<_> = lock(&found).values().cloned().collect();
    eprintln!("[discovery] {} device(s): {:?}", list.len(), list.iter().map(|d| (&d.host, &d.sources)).collect::<Vec<_>>());
    Ok(list)
}

/// Whether each printer answers right now, and how fast (closest first in the list).
#[tauri::command]
async fn printer_reach(hosts: Vec<String>) -> Result<Vec<reach::Reach>> {
    tauri::async_runtime::spawn_blocking(move || reach::check_all(&hosts))
        .await
        .map_err(blocking_err)
}

#[tauri::command]
async fn probe_device(host: String, hints: Option<Hints>) -> Result<device::DeviceProfile> {
    device::probe(&host, &hints.unwrap_or_default()).await
}

#[tauri::command]
async fn device_overview(host: String, hints: Option<Hints>, ledm: bool) -> Result<device::Overview> {
    device::overview(&host, &hints.unwrap_or_default(), ledm).await
}

// ------------------------------------------------- HP email profiles

#[tauri::command]
async fn email_accounts(host: String) -> Result<Vec<ledm::EmailAccount>> {
    ledm::list_accounts(&Printer::new(&host)?).await
}

#[tauri::command]
async fn email_account_save(host: String, account: ledm::EmailAccount) -> Result<Option<String>> {
    let p = Printer::new(&host)?;
    match account.id.clone() {
        Some(id) => ledm::update_account(&p, &id, &account).await.map(|_| Some(id)),
        None => ledm::create_account(&p, &account).await,
    }
}

#[tauri::command]
async fn email_account_delete(host: String, id: String) -> Result<()> {
    ledm::delete_account(&Printer::new(&host)?, &id).await
}

#[tauri::command]
async fn email_account_test(host: String, id: String) -> Result<String> {
    ledm::test_account(&Printer::new(&host)?, &id).await
}

#[tauri::command]
async fn scan_to_email_get(host: String) -> Result<ledm::ScanToEmailConfig> {
    ledm::get_scan_to_email(&Printer::new(&host)?).await
}

#[tauri::command]
async fn scan_to_email_set(host: String, settings: ledm::ScanToEmailSettings) -> Result<()> {
    ledm::set_scan_to_email(&Printer::new(&host)?, &settings).await
}

// ------------------------------------------------------------ scanning

/// Scanner reachable via the protocol chosen at probe time.
enum Scanner {
    Escl(Printer),
    Ws(wsscan::WsScanner),
}

async fn scanner(host: &str, hints: &Hints) -> Result<Scanner> {
    if hints.scan_protocol.as_deref() == Some("wsscan") {
        // The cached URL may be stale after a device reboot: re-locate.
        if let Some(url) = &hints.wsscan_url {
            let ws = wsscan::WsScanner::new(url.clone())?;
            if ws.status().await.is_ok() {
                return Ok(Scanner::Ws(ws));
            }
        }
        let p = Printer::new(host)?;
        return Ok(Scanner::Ws(wsscan::WsScanner::locate(&p.host_name()).await?));
    }
    match hints.scan_protocol.as_deref() {
        Some("escl") => Ok(Scanner::Escl(device::printer(host, hints)?)),
        _ => Err(Error::Unsupported("scan")),
    }
}

#[tauri::command]
async fn scanner_info(host: String, hints: Option<Hints>) -> Result<(escl::ScannerCaps, escl::ScannerStatus)> {
    match scanner(&host, &hints.unwrap_or_default()).await? {
        Scanner::Escl(p) => {
            let (caps, status) = tokio::join!(escl::capabilities(&p), escl::status(&p));
            Ok((caps?, status?))
        }
        Scanner::Ws(ws) => {
            let (caps, status, _) = ws.elements().await?;
            Ok((caps, status))
        }
    }
}

/// Cheap status poll (feeder loaded/empty, busy) for the scan screen.
#[tauri::command]
async fn scanner_status(host: String, hints: Option<Hints>) -> Result<escl::ScannerStatus> {
    match scanner(&host, &hints.unwrap_or_default()).await? {
        Scanner::Escl(p) => escl::status(&p).await,
        Scanner::Ws(ws) => ws.status().await,
    }
}

#[derive(Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
enum BatchMode {
    /// Append pages (single-sided, or hardware duplex).
    Append,
    /// Manual duplex, first pass: front sides.
    Fronts,
    /// Manual duplex, second pass: back sides of the pending fronts.
    Backs,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct ScanProgress {
    phase: &'static str,
    pages: usize,
}

/// Clears the "scanning" flag and the progress even if the scan fails or panics.
struct ScanGuard<'a>(&'a AppState);
impl Drop for ScanGuard<'_> {
    fn drop(&mut self) {
        *lock(&self.0.scan_progress) = None;
        self.0.scanning.store(false, Ordering::SeqCst);
    }
}

/// Sent as `scan-finished` when a scan ends, whoever started it: the window
/// may have been reloaded or the screen left while the scanner worked.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct ScanFinished {
    session: Option<SessionView>,
    /// The error as the UI receives it from a command: `{ code, message, params }`.
    error: Option<serde_json::Value>,
}

/// Progress of the running scan, or null when none runs.
#[tauri::command]
fn scan_status(state: State<'_, AppState>) -> Option<ScanProgress> {
    lock(&state.scan_progress).clone()
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
async fn session_scan(
    app: AppHandle,
    state: State<'_, AppState>,
    host: String,
    hints: Option<Hints>,
    request: escl::ScanRequest,
    mode: BatchMode,
    reverse_backs: bool,
    skip_blank: bool,
) -> Result<SessionView> {
    if state.scanning.swap(true, Ordering::SeqCst) {
        return Err(Error::invalid("scan_in_progress"));
    }
    let _guard = ScanGuard(&state);
    state.cancel_scan.store(false, Ordering::SeqCst);
    let report = |p: ScanProgress| {
        *lock(&state.scan_progress) = Some(p.clone());
        let _ = app.emit("scan-progress", p);
    };
    report(ScanProgress { phase: "scanning", pages: 0 });

    let result = run_scan(&state, &report, &host, hints, &request, mode, reverse_backs, skip_blank).await;
    match &result {
        Ok(view) => {
            let _ = app.emit("scan-finished", ScanFinished { session: Some(view.clone()), error: None });
        }
        Err(e) => {
            eprintln!("[scan] failed: {e}");
            let error = serde_json::to_value(e).ok();
            let _ = app.emit("scan-finished", ScanFinished { session: None, error });
        }
    }
    result
}

#[allow(clippy::too_many_arguments)]
async fn run_scan(
    state: &AppState,
    report: &(dyn Fn(ScanProgress) + Sync),
    host: &str,
    hints: Option<Hints>,
    request: &escl::ScanRequest,
    mode: BatchMode,
    reverse_backs: bool,
    skip_blank: bool,
) -> Result<SessionView> {
    let progress = |n| report(ScanProgress { phase: "scanning", pages: n });
    let raw = match scanner(host, &hints.unwrap_or_default()).await? {
        Scanner::Escl(p) => escl::scan(&p, request, &state.cancel_scan, progress).await?,
        Scanner::Ws(ws) => ws.scan(request, &state.cancel_scan, progress).await?,
    };
    eprintln!("[scan] {} page(s), processing", raw.len());

    report(ScanProgress { phase: "processing", pages: raw.len() });
    // Decoding and blank detection are CPU work: keep them off the async runtime.
    let prepared = tauri::async_runtime::spawn_blocking(move || {
        raw.into_iter().map(session::prepare).collect::<Result<Vec<_>>>()
    })
    .await
    .map_err(blocking_err)??;

    // A page on the glass is placed on purpose: never drop it as blank
    // (a light page at low resolution can look empty).
    let skip_blank = skip_blank && request.source != escl::Source::Platen;
    let received = prepared.len();
    let mut s = lock(&state.session);
    let before = s.len();
    match mode {
        BatchMode::Append => s.add_batch(prepared, request.resolution, false, skip_blank),
        BatchMode::Fronts => s.add_batch(prepared, request.resolution, true, skip_blank),
        BatchMode::Backs => s.add_backs(prepared, request.resolution, reverse_backs, skip_blank)?,
    }
    let mut view = s.view();
    view.skipped_blank = (before + received).saturating_sub(s.len());
    if view.skipped_blank > 0 {
        eprintln!("[scan] left out {} blank page(s)", view.skipped_blank);
    }
    Ok(view)
}

#[tauri::command]
fn scan_cancel(state: State<'_, AppState>) {
    state.cancel_scan.store(true, Ordering::SeqCst);
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CloseStatus {
    unsaved_pages: bool,
    scanning: bool,
}

#[tauri::command]
fn session_close_status(state: State<'_, AppState>) -> CloseStatus {
    CloseStatus {
        unsaved_pages: lock(&state.session).has_unsaved_pages(),
        scanning: state.scanning.load(Ordering::SeqCst),
    }
}

#[tauri::command]
fn session_get(state: State<'_, AppState>) -> SessionView {
    lock(&state.session).view()
}

#[tauri::command]
fn session_finish_fronts(state: State<'_, AppState>, skip_blank: bool) -> SessionView {
    let mut s = lock(&state.session);
    s.finish_without_backs(skip_blank);
    s.view()
}

#[tauri::command]
fn session_rotate(state: State<'_, AppState>, id: u64) -> Result<SessionView> {
    let mut s = lock(&state.session);
    s.rotate(id)?;
    Ok(s.view())
}

#[tauri::command]
fn session_delete(state: State<'_, AppState>, id: u64) -> Result<SessionView> {
    let mut s = lock(&state.session);
    s.delete(id)?;
    Ok(s.view())
}

#[tauri::command]
fn session_delete_blank(state: State<'_, AppState>) -> SessionView {
    let mut s = lock(&state.session);
    s.delete_blank();
    s.view()
}

#[tauri::command]
fn session_move(state: State<'_, AppState>, id: u64, to: usize) -> Result<SessionView> {
    let mut s = lock(&state.session);
    s.move_to(id, to)?;
    Ok(s.view())
}

#[tauri::command]
fn session_clear(state: State<'_, AppState>) -> SessionView {
    let mut s = lock(&state.session);
    s.clear();
    s.view()
}

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
enum OutputFormat {
    Pdf,
    Jpeg,
}

/// Write the session. JPEG with several pages becomes `<stem>-1.jpg`, ...
#[tauri::command]
async fn session_save(state: State<'_, AppState>, format: OutputFormat, path: PathBuf) -> Result<Vec<String>> {
    // Encode under the lock (fast for PDF), write files outside it.
    let (output, snapshot): (Vec<(PathBuf, Vec<u8>)>, _) = {
        let s = lock(&state.session);
        if s.is_empty() {
            return Err(Error::invalid("no_pages"));
        }
        let output = match format {
            OutputFormat::Pdf => vec![(path.clone(), s.to_pdf()?)],
            OutputFormat::Jpeg => {
                let pages = s.to_jpegs()?;
                if pages.len() == 1 {
                    vec![(path.clone(), pages.into_iter().next().unwrap())]
                } else {
                    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("scan").to_string();
                    let dir = path.parent().map(PathBuf::from).unwrap_or_default();
                    pages
                        .into_iter()
                        .enumerate()
                        .map(|(i, j)| (dir.join(format!("{stem}-{}.jpg", i + 1)), j))
                        .collect()
                }
            }
        };
        (output, s.snapshot())
    };
    // Disk writes block: keep them off the async runtime's threads.
    let files = tauri::async_runtime::spawn_blocking(move || {
        let mut files = Vec::new();
        for (f, bytes) in output {
            std::fs::write(&f, bytes)?;
            files.push(f.display().to_string());
        }
        Ok::<_, Error>(files)
    })
    .await
    .map_err(blocking_err)??;
    lock(&state.session).mark_saved(snapshot);
    Ok(files)
}

/// Add a page from a file. Body: JPEG or PNG bytes; header `x-dpi`.
#[tauri::command]
async fn session_import(state: State<'_, AppState>, request: tauri::ipc::Request<'_>) -> Result<SessionView> {
    let tauri::ipc::InvokeBody::Raw(data) = request.body() else {
        return Err(Error::invalid("bad_request"));
    };
    let dpi = request
        .headers()
        .get("x-dpi")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .filter(|&d: &u32| (50..=1200).contains(&d))
        .unwrap_or(200);
    let data = data.clone();
    let page = tauri::async_runtime::spawn_blocking(move || session::prepare(data))
        .await
        .map_err(blocking_err)??;
    let mut s = lock(&state.session);
    s.add_imported(page, dpi)?;
    Ok(s.view())
}

/// One scanned page at full size (JPEG bytes), for the page viewer.
#[tauri::command]
fn session_page(state: State<'_, AppState>, id: u64) -> Result<tauri::ipc::Response> {
    let jpeg = lock(&state.session).page_jpeg(id)?;
    Ok(tauri::ipc::Response::new(jpeg))
}

/// The scanned document as PDF bytes (for printing).
#[tauri::command]
fn session_pdf(state: State<'_, AppState>) -> Result<tauri::ipc::Response> {
    let s = lock(&state.session);
    if s.is_empty() {
        return Err(Error::invalid("no_pages"));
    }
    Ok(tauri::ipc::Response::new(s.to_pdf()?))
}

// ------------------------------------------------------------- printing

#[tauri::command]
async fn print_caps(host: String, hints: Option<Hints>) -> Result<ipp::PrintCaps> {
    let p = Printer::new(&host)?;
    ipp::print_caps(&p.host_name(), hints.unwrap_or_default().ipp_resource.as_deref()).await
}

/// Print a PDF. Body: the PDF; headers `x-host`, `x-resource`, `x-options` (JSON).
#[tauri::command]
async fn print_document(request: tauri::ipc::Request<'_>) -> Result<Option<i32>> {
    let tauri::ipc::InvokeBody::Raw(pdf) = request.body() else {
        return Err(Error::invalid("bad_request"));
    };
    let header = |k: &str| request.headers().get(k).and_then(|v| v.to_str().ok()).map(str::to_string);
    // Sent percent-encoded (header values must be plain ASCII).
    let host = header("x-host").map(|h| installed::percent_decode(&h)).ok_or_else(|| Error::invalid("host_empty"))?;
    let resource = header("x-resource").map(|r| installed::percent_decode(&r)).unwrap_or_else(|| "ipp/print".into());
    let opts: ipp::JobOptions = header("x-options")
        .and_then(|o| serde_json::from_str(&o).ok())
        .unwrap_or_default();
    if !pdf.starts_with(b"%PDF") {
        return Err(Error::invalid("bad_request"));
    }
    let p = Printer::new(&host)?;
    eprintln!("[print] {} bytes to {host}/{resource}: {opts:?}", pdf.len());
    ipp::print_pdf(&p.host_name(), &resource, &opts, pdf).await
}

/// Print pages rendered by the UI on an IPP printer. Body: the pixels of
/// every page back to back; headers: `x-pages` ([[width, height], …]),
/// `x-depth` ("bits" = 1-bit black/white, "gray" = 8-bit), `x-dpi`,
/// `x-format` ("urf", "pwg" or "pdf" = black/white pages as PDF), plus the
/// same host/resource/options headers as `print_document`.
#[tauri::command]
async fn print_raster(request: tauri::ipc::Request<'_>) -> Result<Option<i32>> {
    let tauri::ipc::InvokeBody::Raw(data) = request.body() else {
        return Err(Error::invalid("bad_request"));
    };
    let header = |k: &str| request.headers().get(k).and_then(|v| v.to_str().ok()).map(str::to_string);
    // Sent percent-encoded (header values must be plain ASCII).
    let host = header("x-host").map(|h| installed::percent_decode(&h)).ok_or_else(|| Error::invalid("host_empty"))?;
    let resource = header("x-resource").map(|r| installed::percent_decode(&r)).unwrap_or_else(|| "ipp/print".into());
    let opts: ipp::JobOptions = header("x-options")
        .and_then(|o| serde_json::from_str(&o).ok())
        .unwrap_or_default();
    let pages = page_sizes(header("x-pages"))?;
    let depth = match header("x-depth").as_deref() {
        Some("gray") => urf::Depth::Gray,
        _ => urf::Depth::Bits,
    };
    let dpi: u32 = header("x-dpi").and_then(|d| d.parse().ok()).unwrap_or(600);
    let format = header("x-format").unwrap_or_else(|| "urf".into());
    let quality = opts.print_quality.unwrap_or(4).clamp(3, 5) as u8;
    let data = data.clone();
    let fmt = format.clone();
    let doc = tauri::async_runtime::spawn_blocking(move || match fmt.as_str() {
        "pwg" => pwg::encode(&pages, depth, &data, dpi, quality),
        "pdf" if depth == urf::Depth::Bits => bitpdf::encode(&bitpages::BitPages::new(pages, &data)?, dpi),
        "urf" => urf::encode(&pages, depth, &data, dpi, quality),
        _ => Err(Error::invalid("bad_request")),
    })
    .await
    .map_err(blocking_err)??;
    let mime = match format.as_str() {
        "pwg" => ipp::PWG,
        "pdf" => ipp::PDF,
        _ => ipp::URF,
    };
    let p = Printer::new(&host)?;
    eprintln!("[print] {format} {} bytes ({depth:?}, {dpi} dpi) to {host}/{resource}: {opts:?}", doc.len());
    ipp::print_document(&p.host_name(), &resource, &opts, mime, &doc).await
}

fn page_sizes(json: Option<String>) -> Result<Vec<urf::PageSize>> {
    let sizes: Vec<(u32, u32)> = json.and_then(|p| serde_json::from_str(&p).ok()).ok_or_else(|| Error::invalid("bad_request"))?;
    Ok(sizes.into_iter().map(|(width, height)| urf::PageSize { width, height }).collect())
}

/// Print 1-bit pages in a printer's own language over any connection.
/// Body: the pages' bits; headers: `x-link` (JSON [`link::Link`]), `x-lang`
/// ("escpos", "pcl", "ps", "zpl", "tspl"), `x-pages`, `x-dpi`, `x-copies`,
/// and per language: `x-feed`, `x-cut`, `x-cut-mode`, `x-drawer` (escpos),
/// `x-paper` (pcl/ps), `x-darkness`, `x-gap` (labels).
#[tauri::command]
async fn print_raw(request: tauri::ipc::Request<'_>) -> Result<()> {
    let tauri::ipc::InvokeBody::Raw(data) = request.body() else {
        return Err(Error::invalid("bad_request"));
    };
    let header = |k: &str| request.headers().get(k).and_then(|v| v.to_str().ok()).map(str::to_string);
    let num = |k: &str, d: u32| header(k).and_then(|v| v.parse::<u32>().ok()).unwrap_or(d);
    let link: link::Link = header("x-link")
        .and_then(|l| serde_json::from_str(&l).ok())
        .ok_or_else(|| Error::invalid("host_empty"))?;
    let lang = header("x-lang").unwrap_or_else(|| "escpos".into());
    let pages = page_sizes(header("x-pages"))?;
    let dpi = num("x-dpi", 203).clamp(72, 1200);
    let copies = num("x-copies", 1).clamp(1, 99);
    let darkness = num("x-darkness", 3).clamp(1, 5) as u8;
    let gap_mm = header("x-gap").and_then(|g| g.parse::<f32>().ok()).unwrap_or(2.0);
    let paper: office::Paper = header("x-paper")
        .and_then(|p| serde_json::from_value(serde_json::Value::String(p)).ok())
        .unwrap_or(office::Paper::A4);
    let escpos_opts = escpos::Options {
        copies: copies.min(20) as u8,
        feed: num("x-feed", 4).min(255) as u8,
        cut: header("x-cut").as_deref() != Some("0"),
        full_cut: header("x-cut-mode").as_deref() == Some("full"),
        drawer: header("x-drawer").as_deref() == Some("1"),
    };
    let data = data.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let pages = bitpages::BitPages::new(pages, &data)?;
        let bytes = match lang.as_str() {
            "escpos" => {
                let (size, bits) = pages.pages().next().ok_or_else(|| Error::invalid("bad_request"))?;
                escpos::encode(escpos::Receipt { width: size.width, height: size.height, bits }, escpos_opts)?
            }
            "pcl" => office::pcl(&pages, office::Job { dpi, copies, paper })?,
            "ps" => office::postscript(&pages, office::Job { dpi, copies, paper })?,
            "zpl" => labels::zpl(&pages, labels::Job { dpi, copies, darkness, gap_mm })?,
            "tspl" => labels::tspl(&pages, labels::Job { dpi, copies, darkness, gap_mm })?,
            _ => return Err(Error::invalid("bad_request")),
        };
        eprintln!("[raw] {lang} {} bytes to {link:?}", bytes.len());
        link::send(&link, &bytes)
    })
    .await
    .map_err(blocking_err)?
}

/// Print 1-bit pages through an installed printer's own driver. Body: the
/// pages' bits; headers: `x-queue`, `x-pages`, `x-dpi`, `x-copies`.
#[tauri::command]
async fn print_driver(request: tauri::ipc::Request<'_>) -> Result<()> {
    let tauri::ipc::InvokeBody::Raw(data) = request.body() else {
        return Err(Error::invalid("bad_request"));
    };
    let header = |k: &str| request.headers().get(k).and_then(|v| v.to_str().ok()).map(str::to_string);
    let queue = header("x-queue").filter(|q| !q.trim().is_empty()).ok_or_else(|| Error::invalid("host_empty"))?;
    let pages = page_sizes(header("x-pages"))?;
    let dpi = header("x-dpi").and_then(|d| d.parse().ok()).unwrap_or(300u32).clamp(72, 1200);
    let copies = header("x-copies").and_then(|d| d.parse().ok()).unwrap_or(1u32);
    let data = data.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let pages = bitpages::BitPages::new(pages, &data)?;
        eprintln!("[driver] {} page(s) at {dpi} dpi to {queue}", pages.sizes.len());
        link::print_through_driver(&queue, &pages, dpi, copies)
    })
    .await
    .map_err(blocking_err)?
}

/// USB printers, serial/Bluetooth ports and printers installed on this computer.
#[tauri::command]
async fn list_ports() -> Result<Vec<link::Port>> {
    tauri::async_runtime::spawn_blocking(link::list).await.map_err(blocking_err)
}

/// Toner density (HP LEDM printers).
#[tauri::command]
async fn printer_density(host: String) -> Result<density::Density> {
    density::get(&Printer::new(&host)?).await
}

#[tauri::command]
async fn printer_density_set(host: String, level: u8) -> Result<density::Density> {
    density::set(&Printer::new(&host)?, level).await
}

// ------------------------------------------------------------- print service

#[tauri::command]
fn service_start(app: AppHandle, state: State<'_, AppState>, config: service::Config) -> Result<service::Status> {
    state
        .service
        .start(app, config)
        .map_err(|e| Error::invalid_with("service_start", &[("detail", e)]))
}

#[tauri::command]
fn service_stop(state: State<'_, AppState>) -> service::Status {
    state.service.stop()
}

#[tauri::command]
fn service_status(state: State<'_, AppState>) -> service::Status {
    state.service.status()
}

#[tauri::command]
fn virtual_start(app: AppHandle, state: State<'_, AppState>, port: u16) -> Result<ippserver::VirtualStatus> {
    state
        .virtual_printer
        .start(app, port)
        .map_err(|e| Error::invalid_with("virtual_start", &[("detail", e)]))
}

#[tauri::command]
fn virtual_stop(state: State<'_, AppState>) -> ippserver::VirtualStatus {
    state.virtual_printer.stop()
}

#[tauri::command]
fn virtual_status(state: State<'_, AppState>) -> ippserver::VirtualStatus {
    state.virtual_printer.status()
}

/// The document of a job sent to the print service (once).
#[tauri::command]
fn remote_job_take(state: State<'_, AppState>, id: u64) -> Result<tauri::ipc::Response> {
    state
        .service
        .take(id)
        .map(tauri::ipc::Response::new)
        .ok_or_else(|| Error::invalid("job_gone"))
}

/// One line in DragonPrinter's log (errors the screens hit, with details),
/// so a problem on someone's computer can be read afterwards:
/// macOS ~/Library/Logs/<app id>/dragonprinter.log, Windows
/// %LOCALAPPDATA%\<app id>\logs\dragonprinter.log.
#[tauri::command]
fn log_line(app: AppHandle, text: String) {
    use std::io::Write;
    use tauri::Manager;
    let Ok(dir) = app.path().app_log_dir() else { return };
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("dragonprinter.log");
    // Keep it small: start over past 1 MB.
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 1_000_000) {
        let _ = std::fs::remove_file(&path);
    }
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let text: String = text.chars().take(4000).collect();
    eprintln!("[log] {text}");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{secs} v{} {}", env!("CARGO_PKG_VERSION"), text.replace('\n', " ⏎ "));
    }
}

/// This computer's private IPv4 networks, e.g. [("192.168.0.180", 24)]:
/// the screens compare a typed printer address against them.
#[tauri::command]
fn local_networks() -> Vec<(String, u32)> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| !i.is_loopback())
        .filter_map(|i| match i.addr {
            if_addrs::IfAddr::V4(v4) if v4.ip.is_private() => Some((v4.ip.to_string(), u32::from(v4.netmask).count_ones())),
            _ => None,
        })
        .collect()
}

#[derive(Serialize)]
struct Asset {
    mime: String,
    /// base64
    data: String,
}

/// An image or stylesheet an HTML receipt uses, downloaded so it can be
/// embedded in the printout. Only from the site that sent the receipt
/// (same scheme, host and port), at most 2 MB: the receipt can't make
/// DragonPrinter reach anything else on the network.
#[tauri::command]
async fn fetch_asset(url: String, site: String) -> Result<Asset> {
    use base64::Engine;
    let u = reqwest::Url::parse(&url).map_err(|_| Error::invalid("bad_request"))?;
    let s = reqwest::Url::parse(&site).map_err(|_| Error::invalid("bad_request"))?;
    let same_site = matches!(u.scheme(), "http" | "https")
        && u.scheme() == s.scheme()
        && u.host_str() == s.host_str()
        && u.port_or_known_default() == s.port_or_known_default();
    if !same_site {
        return Err(Error::invalid("bad_request"));
    }
    let http = reqwest::Client::builder().timeout(Duration::from_secs(10)).build()?;
    let resp = http.get(u).send().await?.error_for_status()?;
    let mime = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .split(';')
        .next()
        .unwrap_or("application/octet-stream")
        .trim()
        .to_string();
    let bytes = resp.bytes().await?;
    if bytes.len() > 2 * 1024 * 1024 {
        return Err(Error::invalid("too_long"));
    }
    Ok(Asset { mime, data: base64::engine::general_purpose::STANDARD.encode(&bytes) })
}

/// Does DragonPrinter start with the computer (minimized)?
#[tauri::command]
fn autostart_get(app: AppHandle) -> bool {
    use tauri_plugin_autostart::ManagerExt;
    app.autolaunch().is_enabled().unwrap_or(false)
}

#[tauri::command]
fn autostart_set(app: AppHandle, enabled: bool) -> Result<bool> {
    use tauri_plugin_autostart::ManagerExt;
    let launcher = app.autolaunch();
    let done = if enabled { launcher.enable() } else { launcher.disable() };
    done.map_err(|e| Error::Protocol(format!("start with the computer: {e}")))?;
    Ok(launcher.is_enabled().unwrap_or(enabled))
}

#[derive(Deserialize)]
struct HostAddresses {
    host: String,
    addresses: Vec<String>,
}

/// The app's saved list of found devices: their `.local` names map to their
/// addresses from the start, before (or without) a new Bonjour search.
#[tauri::command]
fn remember_hosts(devices: Vec<HostAddresses>) {
    for d in devices {
        hosts::remember(&d.host, &d.addresses);
    }
}

#[tauri::command]
fn remote_job_finish(state: State<'_, AppState>, id: u64, outcome: service::Outcome) -> bool {
    state.service.finish(id, outcome)
}

/// A bill from the cloud relay (a POS on another network): it goes through
/// the same path as the print service (default printer, the bell when it
/// needs a choice) and answers once printed, failed or canceled.
#[tauri::command]
async fn cloud_submit(
    app: AppHandle,
    document: String,
    name: String,
    copies: Option<u32>,
    pages: Option<String>,
    queue: Option<String>,
    from: String,
    base: Option<String>,
) -> Result<service::Outcome> {
    use base64::Engine;
    let doc = base64::engine::general_purpose::STANDARD
        .decode(document.trim())
        .map_err(|_| Error::Protocol("cloud job: document is not base64".into()))?;
    let job = service::Job { doc, name, copies, queue: service::queue_name(queue.as_deref()), pages };
    tauri::async_runtime::spawn_blocking(move || {
        let state = tauri::Manager::state::<AppState>(&app);
        state.service.submit_html(&app, job, from, base)
    })
    .await
    .map_err(blocking_err)?
    .map_err(Error::Protocol)
}

/// State of a print job on the printer.
#[tauri::command]
async fn print_job_status(host: String, resource: String, job_id: i32) -> Result<ipp::JobStatus> {
    let p = Printer::new(&host)?;
    ipp::job_status(&p.host_name(), &resource, job_id).await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default();
    // First plugin: a second launch (a POS opening a dragonprinter:// link while
    // DragonPrinter already runs) goes to this copy and leaves the POS in front.
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|_app, _argv, _cwd| {}));
    builder
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--minimized"]),
        ))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            use tauri::Manager;
            use tauri_plugin_deep_link::DeepLinkExt;
            // Installers register dragonprinter:// too; this also covers copies
            // run without installing (Windows, Linux).
            #[cfg(any(windows, target_os = "linux"))]
            let _ = app.deep_link().register_all();
            // Opened by a POS link or at login: run out of the way, minimized.
            let by_link = app.deep_link().get_current().ok().flatten().is_some();
            let at_login = std::env::args().any(|a| a == "--minimized");
            if by_link || at_login {
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.minimize();
                }
            }
            Ok(())
        })
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            discover_printers,
            printer_reach,
            probe_device,
            device_overview,
            email_accounts,
            email_account_save,
            email_account_delete,
            email_account_test,
            scan_to_email_get,
            scan_to_email_set,
            scanner_info,
            scanner_status,
            session_scan,
            scan_status,
            scan_cancel,
            session_get,
            session_close_status,
            session_finish_fronts,
            session_rotate,
            session_delete,
            session_delete_blank,
            session_move,
            session_clear,
            session_save,
            session_import,
            session_page,
            session_pdf,
            print_caps,
            print_document,
            print_raster,
            print_raw,
            print_driver,
            list_ports,
            print_job_status,
            printer_density,
            printer_density_set,
            service_start,
            service_stop,
            service_status,
            virtual_start,
            virtual_stop,
            virtual_status,
            remote_job_take,
            remote_job_finish,
            cloud_submit,
            remember_hosts,
            log_line,
            local_networks,
            autostart_get,
            fetch_asset,
            autostart_set,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

/// Read-only checks against a real device:
/// `DRAGONPRINTER_HOST=192.168.1.84 cargo test live -- --ignored --nocapture`
#[cfg(test)]
mod live {
    use super::*;

    fn host() -> String {
        std::env::var("DRAGONPRINTER_HOST").expect("set DRAGONPRINTER_HOST")
    }

    #[tokio::test]
    #[ignore]
    async fn live_read_only() {
        let h = host();
        let hints = Hints::default();
        let profile = device::probe(&h, &hints).await.unwrap();
        println!("{}", serde_json::to_string_pretty(&profile).unwrap());
        let o = device::overview(&h, &hints, profile.features.ledm).await.unwrap();
        println!("{}", serde_json::to_string_pretty(&o).unwrap());
        assert!(o.model.is_some());
        println!("IPP: {:?}", ipp::printer_info(&h, None).await);
        let p = Printer::new(&h).unwrap();
        println!("accounts: {:?}", ledm::list_accounts(&p).await);
        println!("caps: {:?}", escl::capabilities(&p).await);
        let pc = ipp::print_caps(&h, None).await.unwrap();
        println!("print caps: {pc:?}");
        assert!(pc.copies_max >= 1);
        for id in [16, 17] {
            println!("job {id}: {:?}", ipp::job_status(&h, &pc.resource, id).await);
        }
    }

    /// PRINTS on paper! `DRAGONPRINTER_PRINT` = PDF file to send.
    #[tokio::test]
    #[ignore]
    async fn live_print_pdf() {
        let path = std::env::var("DRAGONPRINTER_PRINT").expect("set DRAGONPRINTER_PRINT");
        let pdf = std::fs::read(path).unwrap();
        let caps = ipp::print_caps(&host(), None).await.unwrap();
        assert!(caps.pdf, "printer doesn't take PDF");
        let opts = ipp::JobOptions {
            job_name: Some("DragonPrinter test".into()),
            ..Default::default()
        };
        let job = ipp::print_pdf(&host(), &caps.resource, &opts, &pdf).await.unwrap();
        println!("job id: {job:?}");
    }

    /// Feeds the sheets in the ADF! `DRAGONPRINTER_OUT` = output PDF path.
    #[tokio::test]
    #[ignore]
    async fn live_scan_feeder() {
        let profile = device::probe(&host(), &Hints::default()).await.unwrap();
        println!("scan protocol: {:?} {:?}", profile.scan_protocol, profile.wsscan_url);
        let hints = Hints {
            scan_protocol: profile.scan_protocol.clone(),
            wsscan_url: profile.wsscan_url.clone(),
            ..Default::default()
        };
        let req = escl::ScanRequest {
            source: escl::Source::Feeder,
            color_mode: "Grayscale8".into(),
            resolution: 75,
            paper: escl::Paper::A4,
            duplex: false,
        };
        let cancel = AtomicBool::new(false);
        let pages = match scanner(&host(), &hints).await.unwrap() {
            Scanner::Escl(p) => escl::scan(&p, &req, &cancel, |n| println!("page {n}")).await.unwrap(),
            Scanner::Ws(ws) => ws.scan(&req, &cancel, |n| println!("page {n}")).await.unwrap(),
        };
        let mut s = Session::default();
        let prepared: Vec<_> = pages.into_iter().map(|j| session::prepare(j).unwrap()).collect();
        s.add_batch(prepared, 75, false, false);
        let out = std::env::var("DRAGONPRINTER_OUT").unwrap();
        std::fs::write(&out, s.to_pdf().unwrap()).unwrap();
        println!("wrote {out}: {} pages, blank: {:?}", s.view().pages.len(), s.view().pages.iter().map(|p| p.blank).collect::<Vec<_>>());
    }

    #[test]
    #[ignore]
    fn live_discovery() {
        let found = discovery::discover(Duration::from_secs(6), |l| println!("update: {} devices", l.len())).unwrap();
        println!("{found:#?}");
        assert!(!found.is_empty());
    }
}
