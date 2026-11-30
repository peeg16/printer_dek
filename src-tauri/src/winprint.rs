//! Windows printing through the print spooler: every installed printer,
//! including USB ones (Windows gives them all to the spooler) and
//! "Windows-only" printers that nothing but their own driver can drive.
//!
//! - raw: bytes straight to the printer (ESC/POS, ZPL, PCL…), `RAW` datatype;
//! - bitmaps: our 1-bit pages drawn through the printer's driver (GDI), so
//!   even a host-based printer prints DragonPrinter's solid black pages.

use std::ffi::c_void;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFOHEADER, CreateDCW, DIB_RGB_COLORS, DeleteDC, GetDeviceCaps, LOGPIXELSX, LOGPIXELSY, PHYSICALOFFSETX,
    PHYSICALOFFSETY, RGBQUAD, SRCCOPY, StretchDIBits,
};
use windows_sys::Win32::Graphics::Printing::{
    ClosePrinter, DOC_INFO_1W, EndDocPrinter, EndPagePrinter, EnumPrintersW, OpenPrinterW, PRINTER_ENUM_CONNECTIONS,
    PRINTER_ENUM_LOCAL, PRINTER_HANDLE, PRINTER_INFO_4W, StartDocPrinterW, StartPagePrinter, WritePrinter,
};
use windows_sys::Win32::Storage::Xps::{DOCINFOW, EndDoc, EndPage, StartDocW, StartPage};

use crate::bitpages::{BitPages, row_bytes};
use crate::error::{Error, Result};
use crate::link::{Link, Port};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn from_wide(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, n) })
}

fn last_error(what: &str) -> Error {
    Error::Protocol(format!("{what}: {}", std::io::Error::last_os_error()))
}

/// Installed printers (local and shared connections).
pub fn list_queues() -> Vec<Port> {
    let flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
    let (mut needed, mut count) = (0u32, 0u32);
    unsafe { EnumPrintersW(flags, null(), 4, null_mut(), 0, &mut needed, &mut count) };
    if needed == 0 {
        return vec![];
    }
    // u64 buffer: PRINTER_INFO_4W needs pointer alignment.
    let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
    if unsafe { EnumPrintersW(flags, null(), 4, buf.as_mut_ptr().cast(), needed, &mut needed, &mut count) } == 0 {
        return vec![];
    }
    let infos = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<PRINTER_INFO_4W>(), count as usize) };
    infos
        .iter()
        .map(|i| unsafe { from_wide(i.pPrinterName) })
        .filter(|n| !n.is_empty())
        .map(|name| Port { label: name.clone(), link: Link::Queue { name }, kind: "queue" })
        .collect()
}

/// Bytes straight to the printer, past its driver.
pub fn send_raw(name: &str, data: &[u8]) -> Result<()> {
    let wname = wide(name);
    // windows-sys 0.60+: the printer handle is its own type, not a bare pointer.
    let mut h: PRINTER_HANDLE = unsafe { std::mem::zeroed() };
    if unsafe { OpenPrinterW(wname.as_ptr(), &mut h, null()) } == 0 {
        return Err(last_error(name));
    }
    let doc_name = wide("DragonPrinter");
    let datatype = wide("RAW");
    let info = DOC_INFO_1W { pDocName: doc_name.as_ptr() as _, pOutputFile: null_mut(), pDatatype: datatype.as_ptr() as _ };
    let result = (|| {
        if unsafe { StartDocPrinterW(h, 1, &info) } == 0 {
            return Err(last_error("StartDocPrinter"));
        }
        unsafe { StartPagePrinter(h) };
        let mut sent = 0usize;
        while sent < data.len() {
            let chunk = &data[sent..data.len().min(sent + 64 * 1024)];
            let mut written = 0u32;
            if unsafe { WritePrinter(h, chunk.as_ptr() as *const c_void, chunk.len() as u32, &mut written) } == 0 || written == 0 {
                unsafe {
                    EndPagePrinter(h);
                    EndDocPrinter(h);
                }
                return Err(last_error("WritePrinter"));
            }
            sent += written as usize;
        }
        unsafe {
            EndPagePrinter(h);
            EndDocPrinter(h);
        }
        Ok(())
    })();
    unsafe { ClosePrinter(h) };
    result
}

/// BITMAPINFO with the two-colour palette a 1-bit DIB needs.
#[repr(C)]
struct MonoBitmapInfo {
    header: BITMAPINFOHEADER,
    colors: [RGBQUAD; 2],
}

/// Draw 1-bit pages through the printer's own driver, at their real size,
/// with the paper's top-left corner as origin.
pub fn print_bitmaps(name: &str, pages: &BitPages, dpi: u32, copies: u32) -> Result<()> {
    let wname = wide(name);
    let dc = unsafe { CreateDCW(null(), wname.as_ptr(), null(), null()) };
    if dc.is_null() {
        return Err(last_error(name));
    }
    let doc_name = wide("DragonPrinter");
    let info = DOCINFOW { cbSize: size_of::<DOCINFOW>() as i32, lpszDocName: doc_name.as_ptr(), ..unsafe { std::mem::zeroed() } };
    let result = (|| {
        if unsafe { StartDocW(dc, &info) } <= 0 {
            return Err(last_error("StartDoc"));
        }
        // windows-sys 0.61 declares the index as i32 but the constants as u32.
        let caps = |i: u32| unsafe { GetDeviceCaps(dc, i as i32) };
        let (px, py) = (caps(LOGPIXELSX as u32), caps(LOGPIXELSY as u32));
        let (ox, oy) = (caps(PHYSICALOFFSETX as u32), caps(PHYSICALOFFSETY as u32));
        for _ in 0..copies.clamp(1, 99) {
            for (size, bits) in pages.pages() {
                // DIB rows are padded to 4 bytes.
                let rb = row_bytes(size.width);
                let stride = rb.div_ceil(4) * 4;
                let mut dib = vec![0u8; stride * size.height as usize];
                for (y, row) in bits.chunks(rb).enumerate() {
                    dib[y * stride..y * stride + rb].copy_from_slice(row);
                }
                let bmi = MonoBitmapInfo {
                    header: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: size.width as i32,
                        biHeight: -(size.height as i32), // top-down
                        biPlanes: 1,
                        biBitCount: 1,
                        biCompression: BI_RGB as u32,
                        ..unsafe { std::mem::zeroed() }
                    },
                    // Bit 0 = white, bit 1 = black (our bits: 1 = black).
                    colors: [
                        RGBQUAD { rgbBlue: 255, rgbGreen: 255, rgbRed: 255, rgbReserved: 0 },
                        RGBQUAD { rgbBlue: 0, rgbGreen: 0, rgbRed: 0, rgbReserved: 0 },
                    ],
                };
                let w = (size.width as i64 * px as i64 / dpi as i64) as i32;
                let h = (size.height as i64 * py as i64 / dpi as i64) as i32;
                if unsafe { StartPage(dc) } <= 0 {
                    return Err(last_error("StartPage"));
                }
                let drawn = unsafe {
                    StretchDIBits(
                        dc,
                        -ox,
                        -oy,
                        w,
                        h,
                        0,
                        0,
                        size.width as i32,
                        size.height as i32,
                        dib.as_ptr() as *const c_void,
                        (&bmi as *const MonoBitmapInfo).cast(),
                        DIB_RGB_COLORS,
                        SRCCOPY,
                    )
                };
                unsafe { EndPage(dc) };
                if drawn == 0 {
                    return Err(last_error("StretchDIBits"));
                }
            }
        }
        unsafe { EndDoc(dc) };
        Ok(())
    })();
    unsafe { DeleteDC(dc) };
    result
}
