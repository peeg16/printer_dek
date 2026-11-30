//! Reading raster documents that computers and phones send to the virtual
//! printer: Apple raster (`image/urf`, from Macs and iPhones) and PWG raster
//! (`image/pwg-raster`, from Android, Windows and CUPS). Pages become grey
//! JPEGs in a PDF, which the UI prints like any other document (clear mode,
//! receipt trimming, …).
//!
//! Both formats compress lines the same way: a line-repeat byte, then runs
//! where a control byte `0..=127` repeats the next pixel `n + 1` times, `128`
//! fills the rest of the line with white, and `129..=255` is followed by
//! `257 - n` literal pixels.

use std::io::Cursor;

use crate::error::{Error, Result};
use crate::pdf::{jpegs_to_pdf, PdfPage};

pub struct GrayPage {
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
    pub pixels: Vec<u8>,
}

fn bad(what: &str) -> Error {
    Error::Protocol(format!("invalid raster document: {what}"))
}

fn be32(b: &[u8], at: usize) -> Result<u32> {
    b.get(at..at + 4)
        .map(|x| u32::from_be_bytes([x[0], x[1], x[2], x[3]]))
        .ok_or_else(|| bad("truncated header"))
}

/// Decode one page of compressed lines into grey, starting at `pos`.
/// `bpp` bytes a pixel: 1 (grey) or 3 (RGB, turned grey).
fn decode_page(data: &[u8], pos: &mut usize, width: usize, height: usize, bpp: usize) -> Result<Vec<u8>> {
    if width == 0 || height == 0 || width > 20_000 || height > 40_000 || !(bpp == 1 || bpp == 3) {
        return Err(bad("unsupported page size or colour"));
    }
    let line_bytes = width * bpp;
    let mut out = Vec::with_capacity(width * height);
    let mut line = vec![0u8; line_bytes];
    let mut y = 0;
    let next = |pos: &mut usize| -> Result<u8> {
        let b = *data.get(*pos).ok_or_else(|| bad("truncated page"))?;
        *pos += 1;
        Ok(b)
    };
    while y < height {
        let copies = next(pos)? as usize + 1;
        let mut x = 0; // bytes filled
        while x < line_bytes {
            let c = next(pos)?;
            match c {
                0..=127 => {
                    let px = data.get(*pos..*pos + bpp).ok_or_else(|| bad("truncated run"))?;
                    *pos += bpp;
                    for _ in 0..=c as usize {
                        if x >= line_bytes {
                            break;
                        }
                        line[x..x + bpp].copy_from_slice(px);
                        x += bpp;
                    }
                }
                128 => {
                    line[x..].fill(0xff);
                    x = line_bytes;
                }
                _ => {
                    let n = (257 - c as usize) * bpp;
                    let px = data.get(*pos..*pos + n).ok_or_else(|| bad("truncated literal"))?;
                    *pos += n;
                    let n = n.min(line_bytes - x);
                    line[x..x + n].copy_from_slice(&px[..n]);
                    x += n;
                }
            }
        }
        let gray: Vec<u8> = if bpp == 1 {
            line.clone()
        } else {
            line.as_chunks::<3>()
                .0
                .iter()
                .map(|p| ((p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114) / 1000) as u8)
                .collect()
        };
        for _ in 0..copies.min(height - y) {
            out.extend_from_slice(&gray);
        }
        y += copies;
    }
    Ok(out)
}

/// Apple raster: `UNIRAST\0`, page count, then per page a 32-byte header.
pub fn decode_urf(data: &[u8]) -> Result<Vec<GrayPage>> {
    if !data.starts_with(b"UNIRAST\0") {
        return Err(bad("not URF"));
    }
    let count = be32(data, 8)? as usize;
    let mut pos = 12;
    let mut pages = Vec::new();
    for _ in 0..count.min(500) {
        let h = data.get(pos..pos + 32).ok_or_else(|| bad("truncated page header"))?;
        pos += 32;
        let bpp = match h[0] {
            8 => 1,
            24 => 3,
            n => return Err(bad(&format!("{n} bits a pixel"))),
        };
        let width = be32(h, 12)? as usize;
        let height = be32(h, 16)? as usize;
        let dpi = be32(h, 20)?.clamp(72, 1200);
        let pixels = decode_page(data, &mut pos, width, height, bpp)?;
        pages.push(GrayPage { width: width as u32, height: height as u32, dpi, pixels });
    }
    Ok(pages)
}

/// PWG raster: `RaS2`, then per page a 1796-byte CUPS page header.
pub fn decode_pwg(data: &[u8]) -> Result<Vec<GrayPage>> {
    if !data.starts_with(b"RaS2") {
        return Err(bad("not PWG raster"));
    }
    let mut pos = 4;
    let mut pages = Vec::new();
    while pos < data.len() && pages.len() < 500 {
        let h = data.get(pos..pos + 1796).ok_or_else(|| bad("truncated page header"))?;
        pos += 1796;
        let dpi = be32(h, 276)?.clamp(72, 1200);
        let width = be32(h, 372)? as usize;
        let height = be32(h, 376)? as usize;
        let bits = be32(h, 388)?;
        let bpp = match bits {
            8 => 1,
            24 => 3,
            n => return Err(bad(&format!("{n} bits a pixel"))),
        };
        let pixels = decode_page(data, &mut pos, width, height, bpp)?;
        pages.push(GrayPage { width: width as u32, height: height as u32, dpi, pixels });
    }
    Ok(pages)
}

/// Grey pages as a PDF of JPEGs at their own resolution.
pub fn pages_to_pdf(pages: &[GrayPage]) -> Result<Vec<u8>> {
    let mut jpegs = Vec::with_capacity(pages.len());
    for p in pages {
        let mut buf = Cursor::new(Vec::new());
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 92);
        enc.encode(&p.pixels, p.width, p.height, image::ExtendedColorType::L8)?;
        jpegs.push((buf.into_inner(), p.dpi));
    }
    let pdf_pages: Vec<_> = jpegs.iter().map(|(j, dpi)| PdfPage { jpeg: j, dpi: *dpi, rotation: 0 }).collect();
    jpegs_to_pdf(&pdf_pages)
}

/// Any accepted document as something the UI can print (PDF, JPEG or PNG).
pub fn to_printable(format: &str, doc: Vec<u8>) -> Result<Vec<u8>> {
    let format = if format == "application/octet-stream" || format.is_empty() {
        if doc.starts_with(b"UNIRAST") {
            "image/urf"
        } else if doc.starts_with(b"RaS2") {
            "image/pwg-raster"
        } else {
            "application/pdf"
        }
    } else {
        format
    };
    match format {
        "image/urf" => pages_to_pdf(&decode_urf(&doc)?),
        "image/pwg-raster" => pages_to_pdf(&decode_pwg(&doc)?),
        _ if crate::service::sniff(&doc).is_some() => Ok(doc),
        other => Err(bad(&format!("unsupported format {other}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::urf;

    #[test]
    fn urf_from_our_encoder_decodes_back() {
        let size = urf::PageSize { width: 10, height: 3 };
        let bits = [0b1000_0000u8, 0b0100_0000].repeat(3);
        let doc = urf::encode(&[size], urf::Depth::Bits, &bits, 600, 5).unwrap();
        let pages = decode_urf(&doc).unwrap();
        assert_eq!((pages[0].width, pages[0].height, pages[0].dpi), (10, 3, 600));
        let row = [0, 255, 255, 255, 255, 255, 255, 255, 255, 0];
        assert_eq!(pages[0].pixels, row.repeat(3));
    }

    fn pwg_header(width: u32, height: u32, bits: u32) -> Vec<u8> {
        let mut h = vec![0u8; 1796];
        h[276..280].copy_from_slice(&300u32.to_be_bytes());
        h[372..376].copy_from_slice(&width.to_be_bytes());
        h[376..380].copy_from_slice(&height.to_be_bytes());
        h[388..392].copy_from_slice(&bits.to_be_bytes());
        h
    }

    #[test]
    fn pwg_rgb_page_with_white_fill_and_line_repeat() {
        let mut doc = b"RaS2".to_vec();
        doc.extend(pwg_header(4, 3, 24));
        // Line 1 (shown twice): one black pixel, then fill the rest with white.
        doc.extend([1, 0, 0, 0, 0, 128]);
        // Line 2: literal of 4 pixels: red, green, blue, white.
        doc.extend([0, 253, 255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255]);
        let pages = decode_pwg(&doc).unwrap();
        assert_eq!((pages[0].width, pages[0].height, pages[0].dpi), (4, 3, 300));
        assert_eq!(&pages[0].pixels[..8], &[0, 255, 255, 255, 0, 255, 255, 255]);
        assert_eq!(&pages[0].pixels[8..], &[76, 149, 29, 255]);
    }

    #[test]
    fn truncated_documents_are_errors_not_panics() {
        let mut doc = b"RaS2".to_vec();
        doc.extend(pwg_header(4, 3, 8));
        doc.extend([2, 3]);
        assert!(decode_pwg(&doc).is_err());
        assert!(decode_urf(b"UNIRAST\0\0\0\0\x01").is_err());
    }

    #[test]
    fn raster_becomes_a_pdf() {
        let page = GrayPage { width: 16, height: 16, dpi: 300, pixels: vec![128; 256] };
        let pdf = pages_to_pdf(&[page]).unwrap();
        assert!(pdf.starts_with(b"%PDF"));
        assert!(to_printable("image/jpeg", b"%PDF-1.4".to_vec()).is_ok());
        assert!(to_printable("text/plain", b"hello".to_vec()).is_err());
    }
}
