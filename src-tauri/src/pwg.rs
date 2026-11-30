//! PWG raster (`image/pwg-raster`, PWG 5102.4) encoder: the raster every
//! IPP Everywhere / Mopria printer must accept, including ones that take
//! neither PDF nor Apple's URF. Pages go as 8-bit grey (`sgray_8`, required
//! by IPP Everywhere); "clear" pages are pure black and white in it.
//!
//! Layout: `RaS2`, then per page a 1796-byte big-endian header (the CUPS
//! page header) and lines compressed exactly like URF.

use crate::error::{Error, Result};
use crate::urf::{self, Depth, PageSize};

const HEADER: usize = 1796;
/// cupsColorSpace for sRGB-grey ("sgray").
const CS_SGRAY: u32 = 18;

fn put(h: &mut [u8], at: usize, v: u32) {
    h[at..at + 4].copy_from_slice(&v.to_be_bytes());
}

fn page_header(p: PageSize, dpi: u32, quality: u8, total: u32) -> Vec<u8> {
    let mut h = vec![0u8; HEADER];
    h[..9].copy_from_slice(b"PwgRaster");
    put(&mut h, 276, dpi); // HWResolution
    put(&mut h, 280, dpi);
    put(&mut h, 340, 1); // NumCopies (copies come from the IPP job)
    // PageSize in points.
    put(&mut h, 352, (p.width as u64 * 72 / dpi as u64) as u32);
    put(&mut h, 356, (p.height as u64 * 72 / dpi as u64) as u32);
    put(&mut h, 372, p.width); // cupsWidth
    put(&mut h, 376, p.height); // cupsHeight
    put(&mut h, 384, 8); // cupsBitsPerColor
    put(&mut h, 388, 8); // cupsBitsPerPixel
    put(&mut h, 392, p.width); // cupsBytesPerLine
    put(&mut h, 400, CS_SGRAY);
    put(&mut h, 420, 1); // cupsNumColors
    put(&mut h, 452, total); // TotalPageCount
    put(&mut h, 456, 1); // CrossFeedTransform
    put(&mut h, 460, 1); // FeedTransform
    put(&mut h, 484, quality as u32); // PrintQuality
    h
}

/// Same input as [`urf::encode`]; IPP print-quality 3–5.
pub fn encode(pages: &[PageSize], depth: Depth, data: &[u8], dpi: u32, quality: u8) -> Result<Vec<u8>> {
    let expected: usize = pages.iter().map(|p| depth.row_bytes(p.width) * p.height as usize).sum();
    if pages.is_empty() || data.len() != expected || pages.iter().any(|p| p.width == 0 || p.height == 0) {
        return Err(Error::invalid("bad_request"));
    }
    let mut out = Vec::with_capacity(data.len() / 8 + HEADER * pages.len() + 4);
    out.extend_from_slice(b"RaS2");
    let mut offset = 0;
    let (mut line, mut prev) = (Vec::new(), Vec::new());
    for page in pages {
        out.extend_from_slice(&page_header(*page, dpi, quality, pages.len() as u32));
        let rb = depth.row_bytes(page.width);
        let mut repeat: Option<usize> = None;
        for _ in 0..page.height {
            urf::expand(&data[offset..offset + rb], depth, page.width as usize, &mut line);
            offset += rb;
            match repeat {
                Some(n) if line == prev && n < 255 => repeat = Some(n + 1),
                Some(n) => {
                    urf::write_line(&mut out, n as u8, &prev);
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
            urf::write_line(&mut out, n as u8, &prev);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_through_the_virtual_printers_decoder() {
        // 16×4: a black first column, a blank row, a black row.
        let bits = [0x80, 0, 0, 0, 0xff, 0xff, 0x80, 0x01];
        let doc = encode(&[PageSize { width: 16, height: 4 }], Depth::Bits, &bits, 300, 5).unwrap();
        assert!(doc.starts_with(b"RaS2"));
        let pages = crate::rasterin::decode_pwg(&doc).unwrap();
        assert_eq!(pages.len(), 1);
        let p = &pages[0];
        assert_eq!((p.width, p.height, p.dpi), (16, 4, 300));
        assert_eq!(p.pixels[0], 0);
        assert_eq!(p.pixels[1], 255);
        assert!(p.pixels[16..32].iter().all(|&v| v == 255));
        assert!(p.pixels[32..48].iter().all(|&v| v == 0));
        assert_eq!((p.pixels[48], p.pixels[63]), (0, 0));
    }

    #[test]
    fn header_fields() {
        let doc = encode(&[PageSize { width: 4960, height: 7016 }], Depth::Gray, &vec![255; 4960 * 7016], 600, 4).unwrap();
        let h = &doc[4..4 + HEADER];
        let be = |at: usize| u32::from_be_bytes(h[at..at + 4].try_into().unwrap());
        assert_eq!(&h[..9], b"PwgRaster");
        assert_eq!((be(352), be(356)), (595, 841)); // A4 in points
        assert_eq!((be(400), be(420), be(452)), (CS_SGRAY, 1, 1));
        // A blank A4 page compresses to almost nothing.
        assert!(doc.len() < 8_000, "{}", doc.len());
    }
}
