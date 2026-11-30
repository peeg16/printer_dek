//! Pages of 1-bit pixels as the UI sends them: rows padded to whole bytes,
//! most significant bit first, 1 = black. Every printer language below
//! (PCL, PostScript, ZPL, TSPL, PDF, PWG raster) is written from these.

use crate::error::{Error, Result};
use crate::urf::PageSize;

pub struct BitPages<'a> {
    pub sizes: Vec<PageSize>,
    pub data: &'a [u8],
}

pub const fn row_bytes(width: u32) -> usize {
    width.div_ceil(8) as usize
}

impl<'a> BitPages<'a> {
    pub fn new(sizes: Vec<PageSize>, data: &'a [u8]) -> Result<Self> {
        let expected: usize = sizes.iter().map(|p| row_bytes(p.width) * p.height as usize).sum();
        if sizes.is_empty()
            || data.len() != expected
            || sizes.iter().any(|p| p.width == 0 || p.height == 0 || p.width > 20_000 || p.height > 40_000)
        {
            return Err(Error::invalid("bad_request"));
        }
        Ok(Self { sizes, data })
    }

    /// Each page with its pixel rows.
    pub fn pages(&self) -> impl Iterator<Item = (PageSize, &'a [u8])> + '_ {
        let mut offset = 0;
        self.sizes.iter().map(move |&p| {
            let len = row_bytes(p.width) * p.height as usize;
            let part = &self.data[offset..offset + len];
            offset += len;
            (p, part)
        })
    }
}

/// PackBits (TIFF, PCL mode 2, PostScript RunLengthDecode without the end
/// marker): `0..=127` = the next n+1 bytes literally, `129..=255` (as i8
/// -1..=-127) = repeat the next byte 1-n times.
pub fn packbits(src: &[u8], out: &mut Vec<u8>) {
    let n = src.len();
    let mut i = 0;
    while i < n {
        let mut run = 1;
        while i + run < n && run < 128 && src[i + run] == src[i] {
            run += 1;
        }
        if run >= 2 {
            out.push((257 - run) as u8);
            out.push(src[i]);
            i += run;
            continue;
        }
        let start = i;
        let mut len = 0;
        while i < n && len < 128 && !(i + 1 < n && src[i] == src[i + 1]) {
            i += 1;
            len += 1;
        }
        out.push((len - 1) as u8);
        out.extend_from_slice(&src[start..start + len]);
    }
}

#[cfg(test)]
pub fn unpackbits(src: &[u8]) -> Vec<u8> {
    let mut out = vec![];
    let mut i = 0;
    while i < src.len() {
        let c = src[i];
        i += 1;
        if c < 128 {
            out.extend_from_slice(&src[i..i + c as usize + 1]);
            i += c as usize + 1;
        } else if c > 128 {
            out.extend(std::iter::repeat_n(src[i], 257 - c as usize));
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packbits_round_trips() {
        for src in [vec![], vec![7], vec![0; 300], vec![1, 2, 3, 3, 3, 3, 4, 5], (0..=255u8).collect::<Vec<_>>()] {
            let mut enc = vec![];
            packbits(&src, &mut enc);
            assert_eq!(unpackbits(&enc), src);
        }
        let mut enc = vec![];
        packbits(&[0; 300], &mut enc);
        assert!(enc.len() <= 6, "long runs compress");
    }

    #[test]
    fn pages_split_and_validate() {
        let data = [0u8; 2 * 3 + 1 * 2];
        let p = BitPages::new(vec![PageSize { width: 16, height: 3 }, PageSize { width: 5, height: 2 }], &data).unwrap();
        let lens: Vec<_> = p.pages().map(|(_, d)| d.len()).collect();
        assert_eq!(lens, vec![6, 2]);
        assert!(BitPages::new(vec![PageSize { width: 16, height: 5 }], &data).is_err());
    }
}
