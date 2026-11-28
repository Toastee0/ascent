//! Colour formats (`SetColorFormat` values) and conversion to/from framebuffer pixels.
//!
//! The format value is a bitfield (programming-model §B.3): bits 1:0 component size class
//! (0 = 5-bit, 1 = 8-bit, 2 = 10-bit), bit 16 gray (Y), bit 20 alpha present, bit 24 packed,
//! bit 28 big-endian.

/// A colour in the engine's internal form: 8 bits per channel, alpha 0 (transparent) ..255.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const BLACK: Rgba = Rgba { r: 0, g: 0, b: 0, a: 255 };
    pub const fn rgb(r: u8, g: u8, b: u8) -> Rgba {
        Rgba { r, g, b, a: 255 }
    }
    pub const fn gray(y: u8) -> Rgba {
        Rgba { r: y, g: y, b: y, a: 255 }
    }
    /// Pack as X1R5G5B5 (the 16 bpp framebuffer format).
    pub fn to_x1r5g5b5(self) -> u16 {
        ((self.r as u16 >> 3) << 10) | ((self.g as u16 >> 3) << 5) | (self.b as u16 >> 3)
    }
    pub fn from_x1r5g5b5(v: u16) -> Rgba {
        Rgba::rgb(expand5((v >> 10) as u8), expand5((v >> 5) as u8), expand5(v as u8))
    }
}

/// 5-bit to 8-bit by bit replication, so 5 -> 8 -> 5 round-trips exactly.
#[inline]
pub fn expand5(c: u8) -> u8 {
    let c = c & 0x1F;
    (c << 3) | (c >> 2)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    R5G5B5,
    A1R5G5B5,
    Y8,
    A8Y8,
    X8R8G8B8,
    A8R8G8B8,
    X2R10G10B10,
    A2R10G10B10,
    Y16,
    A16Y16,
}

/// A decoded `SetColorFormat` value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub layout: Layout,
    /// Texels/pixels carried by one 32-bit data word.
    pub per_dword: u32,
    pub big_endian: bool,
}

pub const LE_X17R5G5B5: u32 = 0x0000_0000;
pub const LE_X16A1R5G5B5: u32 = 0x0010_0000;
pub const LE_X24Y8: u32 = 0x0001_0000;
pub const LE_X1R5G5B5_P2: u32 = 0x0100_0000;
pub const LE_A1R5G5B5_P2: u32 = 0x0110_0000;
pub const LE_Y8_P4: u32 = 0x0101_0000;
pub const LE_X8R8G8B8: u32 = 0x0000_0001;
pub const LE_A8R8G8B8: u32 = 0x0010_0001;

impl Format {
    /// Decode a format value. Unknown combinations return `None` (hardware would raise an
    /// exception; the model ignores the method).
    pub fn decode(v: u32) -> Option<Format> {
        let size = v & 3;
        let gray = v & (1 << 16) != 0;
        let alpha = v & (1 << 20) != 0;
        let packed = v & (1 << 24) != 0;
        let big_endian = v & (1 << 28) != 0;
        if v & !0x1111_0003 != 0 {
            return None;
        }
        let (layout, per_dword) = match (size, gray, alpha, packed) {
            (0, false, false, false) => (Layout::R5G5B5, 1),
            (0, false, true, false) => (Layout::A1R5G5B5, 1),
            (0, false, false, true) => (Layout::R5G5B5, 2),
            (0, false, true, true) => (Layout::A1R5G5B5, 2),
            (0, true, false, false) => (Layout::Y8, 1),
            (0, true, true, false) => (Layout::A8Y8, 1),
            (0, true, false, true) => (Layout::Y8, 4),
            (0, true, true, true) => (Layout::A8Y8, 2),
            (1, false, false, _) => (Layout::X8R8G8B8, 1),
            (1, false, true, _) => (Layout::A8R8G8B8, 1),
            (1, true, false, false) => (Layout::Y16, 1),
            (1, true, true, _) => (Layout::A16Y16, 1),
            (1, true, false, true) => (Layout::Y16, 2),
            (2, false, false, _) => (Layout::X2R10G10B10, 1),
            (2, false, true, _) => (Layout::A2R10G10B10, 1),
            _ => return None,
        };
        Some(Format { layout, per_dword, big_endian })
    }

    pub fn is_packed(&self) -> bool {
        self.per_dword > 1
    }

    /// Unpack one data word into `per_dword` colours, first texel first.
    /// Little-endian packing puts the first texel in the lowest bits (§B.3).
    pub fn unpack(&self, word: u32, out: &mut [Rgba; 4]) -> usize {
        let n = self.per_dword as usize;
        let bits = 32 / n as u32;
        for (i, slot) in out.iter_mut().enumerate().take(n) {
            let idx = if self.big_endian { n - 1 - i } else { i } as u32;
            let mask = if bits == 32 { u32::MAX } else { (1u32 << bits) - 1 };
            let v = (word >> (idx * bits)) & mask;
            *slot = self.convert(v);
        }
        n
    }

    /// Convert one unpacked element to the internal colour.
    pub fn convert(&self, v: u32) -> Rgba {
        match self.layout {
            Layout::R5G5B5 => Rgba::from_x1r5g5b5(v as u16),
            Layout::A1R5G5B5 => {
                let mut c = Rgba::from_x1r5g5b5(v as u16);
                c.a = if v & 0x8000 != 0 { 255 } else { 0 };
                c
            }
            Layout::Y8 => Rgba::gray(v as u8),
            Layout::A8Y8 => {
                let mut c = Rgba::gray(v as u8);
                c.a = (v >> 8) as u8;
                c
            }
            Layout::X8R8G8B8 => Rgba::rgb((v >> 16) as u8, (v >> 8) as u8, v as u8),
            Layout::A8R8G8B8 => Rgba { r: (v >> 16) as u8, g: (v >> 8) as u8, b: v as u8, a: (v >> 24) as u8 },
            Layout::X2R10G10B10 => Rgba::rgb((v >> 22) as u8, (v >> 12) as u8, (v >> 2) as u8),
            Layout::A2R10G10B10 => Rgba {
                r: (v >> 22) as u8,
                g: (v >> 12) as u8,
                b: (v >> 2) as u8,
                a: ((v >> 30) as u8) * 85,
            },
            Layout::Y16 => Rgba::gray((v >> 8) as u8),
            Layout::A16Y16 => {
                let mut c = Rgba::gray((v >> 8) as u8);
                c.a = (v >> 24) as u8;
                c
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_formats_put_first_texel_low() {
        let f = Format::decode(LE_X1R5G5B5_P2).unwrap();
        let mut out = [Rgba::default(); 4];
        assert_eq!(f.unpack(0x001F_7C00, &mut out), 2);
        assert_eq!(out[0], Rgba::rgb(255, 0, 0)); // low half: 0x7C00 = red
        assert_eq!(out[1], Rgba::rgb(0, 0, 255)); // high half: 0x001F = blue
        let y = Format::decode(LE_Y8_P4).unwrap();
        assert_eq!(y.unpack(0x4433_2211, &mut out), 4);
        assert_eq!(out[0], Rgba::gray(0x11));
        assert_eq!(out[3], Rgba::gray(0x44));
        let a = Format::decode(LE_A1R5G5B5_P2).unwrap();
        a.unpack(0x8000_7FFF, &mut out);
        assert_eq!(out[0].a, 0);
        assert_eq!(out[1].a, 255);
    }

    #[test]
    fn rgb555_round_trips() {
        for v in [0u16, 0x7FFF, 0x1234 & 0x7FFF, 0x0421] {
            assert_eq!(Rgba::from_x1r5g5b5(v).to_x1r5g5b5(), v);
        }
    }
}
