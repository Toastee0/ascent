//! 8-bit PCX images (menu backgrounds, briefing screens: `menu.pcx`, `brief01.pcx`...).
//!
//! ```text
//! u8 manufacturer (10), version, encoding (1 = RLE), bits_per_pixel (8)
//! u16 xmin, ymin, xmax, ymax, hdpi, vdpi; u8 egapal[48], reserved, planes (1)
//! u16 bytes_per_line, ...                    // header is 128 bytes
//! RLE data: a byte with the top two bits set is a run of (b & 0x3F) copies of the next byte
//! u8 0x0C, u8 palette[256][3]                // last 769 bytes, 8-bit RGB
//! ```

use alloc::vec::Vec;

use crate::{Error, Reader, Result};

/// An 8-bit indexed image with its own palette (used by PCX and IFF/BBM).
#[derive(Debug, Clone)]
pub struct Image {
    pub width: u16,
    pub height: u16,
    /// `width * height` palette indices.
    pub pixels: Vec<u8>,
    /// 8-bit RGB (0..=255 per channel).
    pub palette: [[u8; 3]; 256],
}

impl Image {
    pub fn pixel(&self, x: usize, y: usize) -> u8 {
        self.pixels[y * usize::from(self.width) + x]
    }
}

pub fn parse(data: &[u8]) -> Result<Image> {
    let mut r = Reader::new(data);
    let hdr = r.bytes(128, "PCX header")?;
    if hdr[0] != 10 || hdr[2] != 1 {
        return Err(Error::BadMagic { what: "PCX" });
    }
    let w16 = |o: usize| u16::from_le_bytes([hdr[o], hdr[o + 1]]);
    let (bpp, planes) = (hdr[3], hdr[65]);
    if bpp != 8 || planes != 1 {
        return Err(Error::Invalid { what: "PCX bpp*planes (only 8-bit indexed)", value: i64::from(bpp) * i64::from(planes) });
    }
    let (xmin, ymin, xmax, ymax) = (w16(4), w16(6), w16(8), w16(10));
    if xmax < xmin || ymax < ymin {
        return Err(Error::Invalid { what: "PCX extents", value: i64::from(xmax) });
    }
    let width = xmax - xmin + 1;
    let height = ymax - ymin + 1;
    let bpl = usize::from(w16(66));
    if bpl < usize::from(width) {
        return Err(Error::Invalid { what: "PCX bytes per line", value: bpl as i64 });
    }
    if data.len() < 128 + 769 || data[data.len() - 769] != 0x0C {
        return Err(Error::BadMagic { what: "PCX 256-colour palette" });
    }
    let mut palette = [[0u8; 3]; 256];
    for (i, c) in palette.iter_mut().enumerate() {
        let o = data.len() - 768 + i * 3;
        *c = [data[o], data[o + 1], data[o + 2]];
    }
    let rle = &data[128..data.len() - 769];
    let (w, h) = (usize::from(width), usize::from(height));
    let mut pixels = Vec::with_capacity(w * h);
    let mut line = Vec::with_capacity(bpl);
    let mut it = rle.iter().copied();
    for _ in 0..h {
        line.clear();
        while line.len() < bpl {
            let b = it.next().ok_or(Error::Truncated { what: "PCX RLE data", offset: 128 })?;
            if b & 0xC0 == 0xC0 {
                let v = it.next().ok_or(Error::Truncated { what: "PCX RLE run", offset: 128 })?;
                let n = usize::from(b & 0x3F).min(bpl - line.len());
                line.extend(core::iter::repeat_n(v, n));
            } else {
                line.push(b);
            }
        }
        pixels.extend_from_slice(&line[..w]);
    }
    Ok(Image { width, height, pixels, palette })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    pub(crate) fn sample() -> Vec<u8> {
        let mut d = vec![0u8; 128];
        d[0] = 10;
        d[1] = 5;
        d[2] = 1;
        d[3] = 8;
        d[8] = 2; // xmax = 2 -> width 3
        d[10] = 1; // ymax = 1 -> height 2
        d[65] = 1;
        d[66] = 4; // bytes per line (padded)
        // row 0: run of 3 x 7, pad 0 ; row 1: 1, 0xC5 literal via run of 1, 2, pad
        d.extend_from_slice(&[0xC3, 7, 0, 1, 0xC1, 0xC5, 2, 0]);
        d.push(0x0C);
        for i in 0..256u32 {
            d.extend_from_slice(&[i as u8, 0, 255 - i as u8]);
        }
        d
    }

    #[test]
    fn decodes_rle_and_palette() {
        let img = parse(&sample()).unwrap();
        assert_eq!((img.width, img.height), (3, 2));
        assert_eq!(img.pixels, [7, 7, 7, 1, 0xC5, 2]);
        assert_eq!(img.palette[7], [7, 0, 248]);
    }

    #[test]
    fn rejects_non_pcx() {
        let mut d = sample();
        d[0] = 0;
        assert!(parse(&d).is_err());
    }
}
