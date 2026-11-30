//! 1-bit pages as a PDF: one black-and-white image per page, deflated.
//!
//! For printers that take PDF but no raster we can write (and for printing
//! through an installed driver): the page is already pure black and white at
//! the printer's resolution, so the driver has no grey left to fade.

use std::io::Write;

use flate2::Compression;
use flate2::write::ZlibEncoder;

use crate::bitpages::BitPages;
use crate::error::Result;

pub fn encode(pages: &BitPages, dpi: u32) -> Result<Vec<u8>> {
    let mut out: Vec<u8> = Vec::new();
    let mut offsets: Vec<usize> = Vec::new();
    out.extend_from_slice(b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n");
    let n = pages.sizes.len();
    // Objects: 1 catalog, 2 pages, then per page: page, content, image.
    let obj = |i: usize| 3 + i * 3;
    let begin = |out: &mut Vec<u8>, offsets: &mut Vec<usize>| offsets.push(out.len());

    begin(&mut out, &mut offsets);
    out.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
    begin(&mut out, &mut offsets);
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", obj(i))).collect();
    out.extend_from_slice(format!("2 0 obj\n<< /Type /Pages /Kids [{}] /Count {n} >>\nendobj\n", kids.join(" ")).as_bytes());

    for (i, (size, bits)) in pages.pages().enumerate() {
        let w_pt = size.width as f64 * 72.0 / dpi as f64;
        let h_pt = size.height as f64 * 72.0 / dpi as f64;
        let (page, content, image) = (obj(i), obj(i) + 1, obj(i) + 2);
        begin(&mut out, &mut offsets);
        out.extend_from_slice(
            format!(
                "{page} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w_pt:.2} {h_pt:.2}] \
                 /Resources << /XObject << /Im0 {image} 0 R >> >> /Contents {content} 0 R >>\nendobj\n"
            )
            .as_bytes(),
        );
        let draw = format!("q {w_pt:.2} 0 0 {h_pt:.2} 0 0 cm /Im0 Do Q\n");
        begin(&mut out, &mut offsets);
        out.extend_from_slice(format!("{content} 0 obj\n<< /Length {} >>\nstream\n{draw}endstream\nendobj\n", draw.len()).as_bytes());
        let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
        z.write_all(bits)?;
        let data = z.finish()?;
        begin(&mut out, &mut offsets);
        // Our bits are 1 = black; DeviceGray 1-bit is 0 = black, so Decode flips it.
        out.extend_from_slice(
            format!(
                "{image} 0 obj\n<< /Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /DeviceGray \
                 /BitsPerComponent 1 /Decode [1 0] /Interpolate false /Filter /FlateDecode /Length {} >>\nstream\n",
                size.width,
                size.height,
                data.len()
            )
            .as_bytes(),
        );
        out.extend_from_slice(&data);
        out.extend_from_slice(b"\nendstream\nendobj\n");
    }

    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes());
    for o in &offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", offsets.len() + 1).as_bytes());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::urf::PageSize;

    #[test]
    fn writes_one_image_per_page_with_a_valid_xref() {
        let data = vec![0xffu8; 2 * 10 + 1 * 4];
        let pages = BitPages::new(vec![PageSize { width: 16, height: 10 }, PageSize { width: 8, height: 4 }], &data).unwrap();
        let pdf = encode(&pages, 300).unwrap();
        let text = String::from_utf8_lossy(&pdf);
        assert!(text.starts_with("%PDF-1.4"));
        assert_eq!(text.matches("/Subtype /Image").count(), 2);
        assert!(text.contains("/Count 2"));
        assert!(text.contains("/MediaBox [0 0 3.84 2.40]"));
        // Every xref offset points at "N 0 obj" (offsets are in bytes, not text).
        let find = |needle: &[u8]| pdf.windows(needle.len()).rposition(|w| w == needle).unwrap();
        let tail = &pdf[find(b"startxref\n") + 10..];
        let xref_at: usize = std::str::from_utf8(tail).unwrap().lines().next().unwrap().parse().unwrap();
        let table = std::str::from_utf8(&pdf[xref_at..]).unwrap();
        for (i, line) in table.lines().skip(3).take(8).enumerate() {
            let off: usize = line[..10].parse().unwrap();
            assert!(pdf[off..].starts_with(format!("{} 0 obj", i + 1).as_bytes()), "object {}", i + 1);
        }
    }
}
