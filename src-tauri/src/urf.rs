//! Apple raster (URF, `image/urf`) encoder for driverless printing.
//!
//! Many AirPrint printers (e.g. the HP LaserJet Pro M126nw) accept no PDF at
//! all, only raster. Sending our own raster also decides how every pixel
//! looks: "clear" pages come in as pure black and white, so the printer
//! prints solid black text instead of dithering grey anti-aliased edges into
//! faint dots.
//!
//! Format (as written by CUPS' raster-stream.c): `UNIRAST\0`, the page count
//! (u32 BE), then per page a 32-byte header and PackBits-style compressed
//! lines: a line-repeat byte, then runs of pixels where a control byte
//! `0..=127` repeats the next pixel `n + 1` times and `129..=255` is followed
//! by `257 - n` literal pixels.

use crate::error::{Error, Result};

/// URF colour space codes.
const CS_SGRAY: u8 = 0;
/// URF duplex code for one-sided.
const SIMPLEX: u8 = 1;
const WHITE: u8 = 0xff;
const BLACK: u8 = 0x00;

/// How a page's pixels arrive from the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Depth {
    /// 1 bit per pixel, rows padded to whole bytes, most significant bit
    /// first, 1 = black. Becomes pure black/white 8-bit grey.
    Bits,
    /// 8-bit grey, 0 = black, 255 = white.
    Gray,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageSize {
    pub width: u32,
    pub height: u32,
}

impl Depth {
    pub fn row_bytes(self, width: u32) -> usize {
        match self {
            Depth::Bits => width.div_ceil(8) as usize,
            Depth::Gray => width as usize,
        }
    }
}

/// IPP print-quality: 3 draft, 4 normal, 5 high.
pub fn encode(pages: &[PageSize], depth: Depth, data: &[u8], dpi: u32, quality: u8) -> Result<Vec<u8>> {
    let expected: usize = pages.iter().map(|p| depth.row_bytes(p.width) * p.height as usize).sum();
    if pages.is_empty() || data.len() != expected {
        return Err(Error::invalid("bad_request"));
    }
    if pages.iter().any(|p| p.width == 0 || p.height == 0 || p.width > 20_000 || p.height > 30_000) {
        return Err(Error::invalid("bad_request"));
    }
    let mut out = Vec::with_capacity(data.len() / 8 + 64);
    out.extend_from_slice(b"UNIRAST\0");
    out.extend_from_slice(&(pages.len() as u32).to_be_bytes());
    let mut offset = 0;
    let mut line = Vec::new();
    let mut prev = Vec::new();
    for page in pages {
        out.extend_from_slice(&page_header(*page, dpi, quality));
        let rb = depth.row_bytes(page.width);
        let mut repeat: Option<usize> = None; // extra copies of `prev` pending
        for _ in 0..page.height {
            let row = &data[offset..offset + rb];
            offset += rb;
            expand(row, depth, page.width as usize, &mut line);
            match repeat {
                Some(n) if line == prev && n < 255 => repeat = Some(n + 1),
                Some(n) => {
                    write_line(&mut out, n as u8, &prev);
                    std::mem::swap(&mut prev, &mut line);
                    repeat = Some(0);
                }
                None => {
                    std::mem::swap(&mut prev, &mut line);
                    repeat = Some(0);
                }
            }
        }
        if let Some(n) = repeat {
            write_line(&mut out, n as u8, &prev);
        }
    }
    Ok(out)
}

fn page_header(p: PageSize, dpi: u32, quality: u8) -> [u8; 32] {
    let mut h = [0u8; 32];
    h[0] = 8; // bits per pixel
    h[1] = CS_SGRAY;
    h[2] = SIMPLEX;
    h[3] = quality;
    h[12..16].copy_from_slice(&p.width.to_be_bytes());
    h[16..20].copy_from_slice(&p.height.to_be_bytes());
    h[20..24].copy_from_slice(&dpi.to_be_bytes());
    h
}

pub(crate) fn expand(row: &[u8], depth: Depth, width: usize, line: &mut Vec<u8>) {
    line.clear();
    match depth {
        Depth::Gray => line.extend_from_slice(&row[..width]),
        Depth::Bits => {
            for x in 0..width {
                let black = row[x / 8] & (0x80 >> (x % 8)) != 0;
                line.push(if black { BLACK } else { WHITE });
            }
        }
    }
}

/// One line: its repeat count, then the pixels as runs and literals.
pub(crate) fn write_line(out: &mut Vec<u8>, extra_copies: u8, px: &[u8]) {
    out.push(extra_copies);
    let n = px.len();
    let mut i = 0;
    while i < n {
        let mut run = 1;
        while i + run < n && run < 128 && px[i + run] == px[i] {
            run += 1;
        }
        if run >= 2 || i + 1 == n {
            out.push((run - 1) as u8);
            out.push(px[i]);
            i += run;
            continue;
        }
        // Literal: up to the next pair of equal pixels.
        let start = i;
        let mut len = 0;
        while i < n && len < 128 && !(i + 1 < n && px[i] == px[i + 1]) {
            i += 1;
            len += 1;
        }
        if len == 1 {
            out.push(0);
            out.push(px[start]);
        } else {
            out.push((257 - len) as u8);
            out.extend_from_slice(&px[start..start + len]);
        }
    }
}

/// Decoder used by tests to check the encoder round-trips.
#[cfg(test)]
pub fn decode(data: &[u8]) -> (Vec<(PageSize, u8)>, Vec<Vec<u8>>) {
    assert_eq!(&data[..8], b"UNIRAST\0");
    let count = u32::from_be_bytes(data[8..12].try_into().unwrap());
    let mut pos = 12;
    let mut headers = vec![];
    let mut pages = vec![];
    for _ in 0..count {
        let h = &data[pos..pos + 32];
        pos += 32;
        let w = u32::from_be_bytes(h[12..16].try_into().unwrap()) as usize;
        let ht = u32::from_be_bytes(h[16..20].try_into().unwrap()) as usize;
        headers.push((PageSize { width: w as u32, height: ht as u32 }, h[3]));
        let mut pixels = Vec::with_capacity(w * ht);
        let mut y = 0;
        while y < ht {
            let copies = data[pos] as usize + 1;
            pos += 1;
            let mut line = Vec::with_capacity(w);
            while line.len() < w {
                let c = data[pos];
                pos += 1;
                if c <= 127 {
                    line.extend(std::iter::repeat_n(data[pos], c as usize + 1));
                    pos += 1;
                } else {
                    let len = 257 - c as usize;
                    line.extend_from_slice(&data[pos..pos + len]);
                    pos += len;
                }
            }
            assert_eq!(line.len(), w, "runs overflow the line");
            for _ in 0..copies {
                pixels.extend_from_slice(&line);
            }
            y += copies;
        }
        assert_eq!(y, ht, "line repeats overflow the page");
        pages.push(pixels);
    }
    assert_eq!(pos, data.len());
    (headers, pages)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gray_page_round_trips() {
        let (w, h) = (300u32, 40u32);
        let mut data = vec![WHITE; (w * h) as usize];
        // Text-like noise, a solid bar and a gradient.
        for y in 0..h as usize {
            for x in 0..w as usize {
                data[y * w as usize + x] = match y {
                    0..=9 => ((x * 7 + y * 13) % 5 * 60) as u8,
                    10..=19 => BLACK,
                    20..=29 => (x % 256) as u8,
                    _ => WHITE,
                };
            }
        }
        let size = PageSize { width: w, height: h };
        let urf = encode(&[size], Depth::Gray, &data, 600, 5).unwrap();
        let (headers, pages) = decode(&urf);
        assert_eq!(headers, vec![(size, 5)]);
        assert_eq!(pages[0], data);
    }

    #[test]
    fn bits_become_pure_black_and_white() {
        // 10 px wide → 2 bytes a row; pixel 0 and 9 black.
        let row = [0b1000_0000, 0b0100_0000];
        let data: Vec<u8> = row.iter().copied().cycle().take(2 * 3).collect();
        let size = PageSize { width: 10, height: 3 };
        let (_, pages) = decode(&encode(&[size], Depth::Bits, &data, 600, 5).unwrap());
        let line = [BLACK, WHITE, WHITE, WHITE, WHITE, WHITE, WHITE, WHITE, WHITE, BLACK];
        assert_eq!(pages[0], line.repeat(3));
    }

    #[test]
    fn blank_a4_compresses_to_a_few_kilobytes() {
        let size = PageSize { width: 4960, height: 7016 };
        let data = vec![0u8; 2 * Depth::Bits.row_bytes(size.width) * size.height as usize];
        let urf = encode(&[size, size], Depth::Bits, &data, 600, 5).unwrap();
        // ~28 line groups a page, each ~80 bytes of 128-pixel runs.
        assert!(urf.len() < 3 * 4096, "{} bytes", urf.len());
        let (headers, pages) = decode(&urf);
        assert_eq!(headers.len(), 2);
        assert!(pages[1].iter().all(|&p| p == WHITE));
    }

    #[test]
    fn header_carries_size_resolution_and_quality() {
        let size = PageSize { width: 8, height: 1 };
        let urf = encode(&[size], Depth::Bits, &[0], 600, 4).unwrap();
        assert_eq!(&urf[8..12], &1u32.to_be_bytes());
        let h = &urf[12..44];
        assert_eq!((h[0], h[1], h[2], h[3]), (8, CS_SGRAY, SIMPLEX, 4));
        assert_eq!(&h[12..16], &8u32.to_be_bytes());
        assert_eq!(&h[20..24], &600u32.to_be_bytes());
    }

    #[test]
    fn wrong_data_length_is_rejected() {
        let size = PageSize { width: 16, height: 2 };
        assert!(encode(&[size], Depth::Bits, &[0; 3], 600, 5).is_err());
        assert!(encode(&[], Depth::Bits, &[], 600, 5).is_err());
    }
}
