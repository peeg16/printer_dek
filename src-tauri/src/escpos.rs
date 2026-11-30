//! ESC/POS for thermal receipt printers (Epson TM, Xprinter, Rongta, …).
//!
//! These printers don't speak IPP: they take a byte stream of ESC/POS
//! commands on TCP port 9100, USB, serial or Bluetooth (see `link`). We send the receipt as one raster
//! image (`GS v 0`, 1 bit a dot, 1 = black) in bands of at most 256 rows, which
//! every ESC/POS printer understands, then feed and cut.

use crate::error::{Error, Result};

const ESC: u8 = 0x1b;
const GS: u8 = 0x1d;
/// Rows per `GS v 0` command: small enough for any printer's buffer.
const BAND: usize = 256;

#[derive(Debug, Clone, Copy)]
pub struct Receipt<'a> {
    /// Dots across (multiple of 8 is not required; rows are padded to bytes).
    pub width: u32,
    pub height: u32,
    /// 1 bit a dot, rows padded to whole bytes, MSB first, 1 = black.
    pub bits: &'a [u8],
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    pub copies: u8,
    /// Lines to feed before cutting (the cutter sits above the print head).
    pub feed: u8,
    pub cut: bool,
    /// Cut right through instead of leaving a small tab (partial cut).
    pub full_cut: bool,
    /// Open the cash drawer wired to the printer (pin 2), once per job.
    pub drawer: bool,
}

/// `ESC p 0 t1 t2`: pulse drawer pin 2 for 50 ms on, 500 ms off.
const DRAWER_KICK: [u8; 5] = [ESC, b'p', 0, 25, 250];

pub fn encode(r: Receipt, o: Options) -> Result<Vec<u8>> {
    let row_bytes = r.width.div_ceil(8) as usize;
    if r.width == 0 || r.width > 2048 || row_bytes * r.height as usize != r.bits.len() {
        return Err(Error::invalid("bad_request"));
    }
    let mut out = Vec::with_capacity(r.bits.len() * o.copies.max(1) as usize + 64);
    for copy in 0..o.copies.max(1) {
        out.extend_from_slice(&[ESC, b'@']); // initialise
        if o.drawer && copy == 0 {
            out.extend_from_slice(&DRAWER_KICK);
        }
        for band in r.bits.chunks(row_bytes * BAND) {
            let rows = band.len() / row_bytes;
            out.extend_from_slice(&[GS, b'v', b'0', 0]);
            out.extend_from_slice(&(row_bytes as u16).to_le_bytes());
            out.extend_from_slice(&(rows as u16).to_le_bytes());
            out.extend_from_slice(band);
        }
        out.extend_from_slice(&[ESC, b'd', o.feed]);
        if o.cut {
            // Feed to the cutter, then cut (65 = full, 66 = partial).
            out.extend_from_slice(&[GS, b'V', if o.full_cut { 65 } else { 66 }, 0]);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_band_with_feed_and_cut() {
        let bits = vec![0xff; 2 * 3]; // 16 dots × 3 rows
        let out = encode(Receipt { width: 16, height: 3, bits: &bits }, Options { copies: 1, feed: 4, cut: true, ..Default::default() }).unwrap();
        let mut want = vec![ESC, b'@', GS, b'v', b'0', 0, 2, 0, 3, 0];
        want.extend_from_slice(&bits);
        want.extend_from_slice(&[ESC, b'd', 4, GS, b'V', 66, 0]);
        assert_eq!(out, want);
    }

    #[test]
    fn full_cut_and_drawer_kick_once() {
        let bits = [0x80u8];
        let o = Options { copies: 2, feed: 0, cut: true, full_cut: true, drawer: true };
        let out = encode(Receipt { width: 1, height: 1, bits: &bits }, o).unwrap();
        assert_eq!(out.windows(5).filter(|w| w == &DRAWER_KICK).count(), 1);
        assert_eq!(&out[2..7], &DRAWER_KICK);
        assert_eq!(out.windows(4).filter(|w| w == &[GS, b'V', 65, 0]).count(), 2);
    }

    #[test]
    fn tall_receipts_go_in_bands_of_256_rows() {
        let (w, h) = (576u32, 600u32);
        let bits = vec![0u8; (w / 8 * h) as usize];
        let out = encode(Receipt { width: w, height: h, bits: &bits }, Options { copies: 1, feed: 0, cut: false, ..Default::default() }).unwrap();
        let headers: Vec<_> = out.windows(4).enumerate().filter(|(_, x)| x == &[GS, b'v', b'0', 0]).map(|(i, _)| i).collect();
        assert_eq!(headers.len(), 3);
        let rows: Vec<u16> = headers.iter().map(|&i| u16::from_le_bytes([out[i + 6], out[i + 7]])).collect();
        assert_eq!(rows, vec![256, 256, 88]);
    }

    #[test]
    fn copies_repeat_the_whole_receipt_and_bad_sizes_fail() {
        let bits = [0x80u8];
        let one = encode(Receipt { width: 1, height: 1, bits: &bits }, Options { copies: 1, feed: 2, cut: true, ..Default::default() }).unwrap();
        let two = encode(Receipt { width: 1, height: 1, bits: &bits }, Options { copies: 2, feed: 2, cut: true, ..Default::default() }).unwrap();
        assert_eq!(two, [one.clone(), one].concat());
        assert!(encode(Receipt { width: 8, height: 2, bits: &bits }, Options { copies: 1, feed: 0, cut: false, ..Default::default() }).is_err());
    }
}
