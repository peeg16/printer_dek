//! Printer languages of older office printers, which have no IPP but take a
//! job on raw port 9100 (or USB): PCL (HP LaserJet and nearly every office
//! laser since the 1990s) and PostScript. Each page goes as one 1-bit image,
//! so it prints solid black whatever fonts or greys the bill used.

use crate::bitpages::{BitPages, packbits, row_bytes};
use crate::error::Result;

const ESC: u8 = 0x1b;
/// Universal Exit Language: puts PJL printers back in their job-language parser.
const UEL: &[u8] = b"\x1b%-12345X";

/// Paper the printer should feed (PCL page-size code).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Paper {
    A4,
    A5,
    Letter,
    Legal,
}

impl Paper {
    fn pcl_code(self) -> u32 {
        match self {
            Paper::A4 => 26,
            Paper::A5 => 25,
            Paper::Letter => 2,
            Paper::Legal => 3,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Job {
    pub dpi: u32,
    pub copies: u32,
    pub paper: Paper,
}

/// PCL 5 raster. The PCL logical page starts 1/4 inch in from the paper's
/// left edge, so that strip of our full-page image is skipped to keep
/// everything where it was laid out (the printer can't print there anyway).
pub fn pcl(pages: &BitPages, job: Job) -> Result<Vec<u8>> {
    let dpi = match job.dpi {
        d if d >= 600 => 600,
        d if d >= 300 => 300,
        d if d >= 200 => 200,
        d if d >= 150 => 150,
        _ => 75,
    };
    let mut out = Vec::new();
    out.extend_from_slice(UEL);
    out.extend_from_slice(b"@PJL JOB NAME=\"DragonPrinter\"\r\n@PJL ENTER LANGUAGE=PCL\r\n");
    out.extend_from_slice(&[ESC, b'E']);
    out.extend_from_slice(format!("\x1b&l{}X", job.copies.clamp(1, 99)).as_bytes());
    out.extend_from_slice(format!("\x1b&l{}A\x1b&l0O\x1b&l0E", job.paper.pcl_code()).as_bytes());
    let skip_px = (dpi / 4) as usize; // 1/4 inch
    let mut packed = Vec::new();
    for (n, (size, bits)) in pages.pages().enumerate() {
        if n > 0 {
            out.push(0x0c); // form feed
        }
        let rb = row_bytes(size.width);
        let skip = (skip_px / 8).min(rb.saturating_sub(1));
        let width = size.width as usize - skip * 8;
        out.extend_from_slice(format!("\x1b*t{dpi}R\x1b*p0x0Y\x1b*r{width}S\x1b*r1A\x1b*b2M").as_bytes());
        for row in bits.chunks(rb) {
            let row = &row[skip..];
            // Drop trailing white; an empty row is a blank line.
            let used = row.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
            packed.clear();
            if used > 0 {
                packbits(&row[..used], &mut packed);
            }
            out.extend_from_slice(format!("\x1b*b{}W", packed.len()).as_bytes());
            out.extend_from_slice(&packed);
        }
        out.extend_from_slice(b"\x1b*rC");
    }
    out.push(0x0c);
    out.extend_from_slice(&[ESC, b'E']);
    out.extend_from_slice(UEL);
    Ok(out)
}

/// PostScript level 2: each page an image, run-length compressed and
/// ASCII85-wrapped (7-bit safe on any connection).
pub fn postscript(pages: &BitPages, job: Job) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    out.extend_from_slice(UEL);
    out.extend_from_slice(b"@PJL ENTER LANGUAGE=POSTSCRIPT\r\n");
    out.extend_from_slice(format!("%!PS-Adobe-3.0\n%%Creator: DragonPrinter\n%%Pages: {}\n%%EndComments\n", pages.sizes.len()).as_bytes());
    out.extend_from_slice(format!("<< /NumCopies {} >> setpagedevice\n", job.copies.clamp(1, 99)).as_bytes());
    let mut rle = Vec::new();
    for (n, (size, bits)) in pages.pages().enumerate() {
        let (w, h) = (size.width, size.height);
        let wpt = w as f64 * 72.0 / job.dpi as f64;
        let hpt = h as f64 * 72.0 / job.dpi as f64;
        out.extend_from_slice(
            format!(
                "%%Page: {p} {p}\n<< /PageSize [{wpt:.2} {hpt:.2}] >> setpagedevice\ngsave\n{wpt:.2} {hpt:.2} scale\n/DeviceGray setcolorspace\n\
                 << /ImageType 1 /Width {w} /Height {h} /BitsPerComponent 1 /Decode [1 0] /ImageMatrix [{w} 0 0 -{h} 0 {h}] \
                 /DataSource currentfile /ASCII85Decode filter /RunLengthDecode filter >> image\n",
                p = n + 1
            )
            .as_bytes(),
        );
        rle.clear();
        packbits(bits, &mut rle);
        rle.push(128); // RunLengthDecode end of data
        ascii85(&rle, &mut out);
        out.extend_from_slice(b"\ngrestore\nshowpage\n");
    }
    out.extend_from_slice(b"%%EOF\n");
    out.extend_from_slice(UEL);
    Ok(out)
}

/// ASCII85 with `~>` at the end, lines of at most 76 characters.
fn ascii85(data: &[u8], out: &mut Vec<u8>) {
    let mut col = 0;
    let mut push = |out: &mut Vec<u8>, c: u8| {
        out.push(c);
        col += 1;
        if col == 76 {
            out.push(b'\n');
            col = 0;
        }
    };
    for chunk in data.chunks(4) {
        let mut b = [0u8; 4];
        b[..chunk.len()].copy_from_slice(chunk);
        let v = u32::from_be_bytes(b);
        if v == 0 && chunk.len() == 4 {
            push(out, b'z');
            continue;
        }
        let mut digits = [0u8; 5];
        let mut x = v;
        for d in digits.iter_mut().rev() {
            *d = (x % 85) as u8 + b'!';
            x /= 85;
        }
        for &d in &digits[..chunk.len() + 1] {
            push(out, d);
        }
    }
    out.extend_from_slice(b"~>");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bitpages::unpackbits;
    use crate::urf::PageSize;

    fn a85_decode(s: &[u8]) -> Vec<u8> {
        let mut out = vec![];
        let mut group = vec![];
        for &c in s.iter().filter(|c| !c.is_ascii_whitespace()) {
            if c == b'~' {
                break;
            }
            if c == b'z' {
                out.extend_from_slice(&[0; 4]);
                continue;
            }
            group.push(c - b'!');
            if group.len() == 5 {
                let v = group.iter().fold(0u32, |a, &d| a * 85 + d as u32);
                out.extend_from_slice(&v.to_be_bytes());
                group.clear();
            }
        }
        if !group.is_empty() {
            let n = group.len();
            group.resize(5, 84);
            let v = group.iter().fold(0u32, |a, &d| a * 85 + d as u32);
            out.extend_from_slice(&v.to_be_bytes()[..n - 1]);
        }
        out
    }

    #[test]
    fn ascii85_round_trips() {
        for data in [vec![], vec![1], vec![0, 0, 0, 0, 9], (0..200u8).collect::<Vec<_>>()] {
            let mut enc = vec![];
            ascii85(&data, &mut enc);
            assert!(enc.ends_with(b"~>"));
            assert_eq!(a85_decode(&enc), data);
        }
    }

    /// The rows of a PCL job, unpacked (ESC * b <n> W <n bytes>).
    fn pcl_rows(out: &[u8]) -> Vec<Vec<u8>> {
        let mut rows = vec![];
        let mut i = 0;
        while let Some(at) = out[i..].windows(3).position(|w| w == b"\x1b*b") {
            let mut j = i + at + 3;
            let digits_start = j;
            while out[j].is_ascii_digit() {
                j += 1;
            }
            if out[j] == b'W' {
                let n: usize = std::str::from_utf8(&out[digits_start..j]).unwrap().parse().unwrap();
                rows.push(unpackbits(&out[j + 1..j + 1 + n]));
                i = j + 1 + n;
            } else {
                i = j;
            }
        }
        rows
    }

    #[test]
    fn pcl_rows_skip_the_unprintable_quarter_inch() {
        // 600 dpi: skip 150 px = 18 whole bytes. Row: 20 bytes, last two black.
        let mut row = vec![0u8; 20];
        row[18] = 0xff;
        row[19] = 0x0f;
        let data = [row.clone(), vec![0u8; 20]].concat();
        let pages = BitPages::new(vec![PageSize { width: 160, height: 2 }], &data).unwrap();
        let out = pcl(&pages, Job { dpi: 600, copies: 2, paper: Paper::A4 }).unwrap();
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("\x1b&l2X") && text.contains("\x1b&l26A") && text.contains("\x1b*t600R"));
        assert!(text.contains("\x1b*r16S"), "width after skipping 18 bytes");
        assert_eq!(pcl_rows(&out), vec![vec![0xff, 0x0f], vec![]]);
        assert!(out.starts_with(UEL) && out.ends_with(UEL));
    }

    #[test]
    fn postscript_image_data_decodes_back() {
        let data: Vec<u8> = (0..8 * 3).map(|i| if i % 5 == 0 { 0xff } else { 0 }).collect();
        let pages = BitPages::new(vec![PageSize { width: 64, height: 3 }], &data).unwrap();
        let out = postscript(&pages, Job { dpi: 300, copies: 1, paper: Paper::A4 }).unwrap();
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("%%Pages: 1") && text.contains("/Width 64 /Height 3"));
        let start = text.find(">> image\n").unwrap() + ">> image\n".len();
        let rle = a85_decode(&out[start..]);
        assert_eq!(*rle.last().unwrap(), 128);
        assert_eq!(unpackbits(&rle[..rle.len() - 1]), data);
    }
}
