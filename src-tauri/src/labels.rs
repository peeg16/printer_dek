//! Label printers: Zebra (ZPL) and the TSC / Xprinter / Gprinter family
//! (TSPL). Each label goes as one 1-bit graphic the size of the label.

use crate::bitpages::{BitPages, row_bytes};
use crate::error::Result;

#[derive(Debug, Clone, Copy)]
pub struct Job {
    /// Dots per inch of the print head (203 or 300).
    pub dpi: u32,
    pub copies: u32,
    /// 1 (lightest) to 5 (darkest).
    pub darkness: u8,
    /// Gap between labels, mm (TSPL; ZPL printers sense it themselves).
    pub gap_mm: f32,
}

/// ZPL II: `^GFA` graphic field, 1 = black, hex rows.
pub fn zpl(pages: &BitPages, job: Job) -> Result<Vec<u8>> {
    // ~SD darkness runs 0–30.
    let sd = [10, 15, 20, 25, 30][job.darkness.clamp(1, 5) as usize - 1];
    let mut out = String::new();
    for (size, bits) in pages.pages() {
        let rb = row_bytes(size.width);
        let total = bits.len();
        out.push_str(&format!(
            "~SD{sd}\n^XA\n^PW{}\n^LL{}\n^LH0,0\n^PQ{}\n^FO0,0^GFA,{total},{total},{rb},",
            size.width,
            size.height,
            job.copies.clamp(1, 999)
        ));
        for b in bits {
            out.push_str(&format!("{b:02X}"));
        }
        out.push_str("^FS\n^XZ\n");
    }
    Ok(out.into_bytes())
}

/// TSPL: `BITMAP x,y,width-bytes,height,mode,data` where a 0 bit prints.
pub fn tspl(pages: &BitPages, job: Job) -> Result<Vec<u8>> {
    // DENSITY runs 0–15.
    let density = [4, 6, 8, 11, 14][job.darkness.clamp(1, 5) as usize - 1];
    let mm = |dots: u32| dots as f32 * 25.4 / job.dpi as f32;
    let mut out = Vec::new();
    for (size, bits) in pages.pages() {
        let rb = row_bytes(size.width);
        out.extend_from_slice(
            format!(
                "SIZE {:.1} mm,{:.1} mm\r\nGAP {:.1} mm,0 mm\r\nDENSITY {density}\r\nDIRECTION 1\r\nCLS\r\nBITMAP 0,0,{rb},{},0,",
                mm(size.width),
                mm(size.height),
                job.gap_mm.clamp(0.0, 20.0),
                size.height
            )
            .as_bytes(),
        );
        out.extend(bits.iter().map(|b| !b));
        out.extend_from_slice(format!("\r\nPRINT 1,{}\r\n", job.copies.clamp(1, 999)).as_bytes());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::urf::PageSize;

    const JOB: Job = Job { dpi: 203, copies: 3, darkness: 3, gap_mm: 2.0 };

    #[test]
    fn zpl_graphic_field() {
        let data = [0xf0u8, 0x0f];
        let pages = BitPages::new(vec![PageSize { width: 16, height: 1 }], &data).unwrap();
        let out = String::from_utf8(zpl(&pages, JOB).unwrap()).unwrap();
        assert!(out.contains("^PW16\n^LL1\n"));
        assert!(out.contains("^PQ3\n"));
        assert!(out.contains("^GFA,2,2,2,F00F^FS"));
        assert!(out.contains("~SD20"));
    }

    #[test]
    fn tspl_bitmap_is_inverted() {
        let data = [0xf0u8, 0x0f];
        let pages = BitPages::new(vec![PageSize { width: 16, height: 1 }], &data).unwrap();
        let out = tspl(&pages, JOB).unwrap();
        let head = b"BITMAP 0,0,2,1,0,";
        let at = out.windows(head.len()).position(|w| w == head).unwrap() + head.len();
        assert_eq!(&out[at..at + 2], &[0x0f, 0xf0]);
        let text = String::from_utf8_lossy(&out);
        assert!(text.starts_with("SIZE 2.0 mm,0.1 mm\r\nGAP 2.0 mm,0 mm\r\nDENSITY 8"));
        assert!(text.ends_with("PRINT 1,3\r\n"));
    }
}
