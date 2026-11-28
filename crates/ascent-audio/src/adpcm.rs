//! Shareware `DESCENT.PIG` sound decompressor.
//!
//! The PC shareware PIG stores its sounds as 4-bit IMA-style ADPCM (Parallax's
//! `snddecom.c`, "Arne's decompress" in d1x/DXX-Rebirth `sound_decompress`):
//! - every input byte holds two codes, **low nibble first**, so `n` bytes decode to
//!   `2n` samples; the header's `data_length` is `(length + 1) / 2`, so a sound with an
//!   odd `length` decodes one padding sample that the caller drops (checked for every
//!   shareware sound in `tests/real_data.rs`: 35 of the 70 have odd lengths);
//! - the predictor starts at 0 with step index 0 (step 7); each code adds
//!   `(step * (code & 7)) / 4 + step / 8` computed with shifts, sign in bit 3, clamped to
//!   i16; the step index moves by `INDEX_TABLE[code]` (clamped 0..=88);
//! - the output sample is the predictor's high byte, converted to unsigned (`^ 0x80`),
//!   i.e. the same 8-bit unsigned 11025 Hz format as the registered PIG.

use alloc::vec::Vec;

const INDEX_TABLE: [i8; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];
const STEP_TABLE: [u16; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66, 73, 80, 88, 97,
    107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658, 724, 796,
    876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871,
    5358, 5894, 6484, 7132, 7845, 8630, 9493, 10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623,
    27086, 29794, 32767,
];

/// Number of samples `compressed_len` bytes decode to.
pub const fn decoded_len(compressed_len: usize) -> usize {
    compressed_len * 2
}

/// Appends the `2 * src.len()` decoded 8-bit unsigned samples of `src` to `out`.
pub fn decompress_into(src: &[u8], out: &mut Vec<u8>) {
    let start = out.len();
    out.resize(start + decoded_len(src.len()), 0x80);
    decompress_to(src, &mut out[start..]);
}

/// Decodes `src` into `out` without allocating: stops after `out.len()` samples (so an
/// odd-length sound's padding sample is dropped); if `src` runs out first, the rest of
/// `out` is left as it was.
pub fn decompress_to(src: &[u8], out: &mut [u8]) {
    let (mut predicted, mut index, mut step) = (0i32, 0i32, 7i32);
    let mut o = out.iter_mut();
    for &byte in src {
        for code in [byte & 15, byte >> 4] {
            let Some(slot) = o.next() else { return };
            let code = i32::from(code);
            let mut diff = step >> 3;
            if code & 4 != 0 {
                diff += step;
            }
            if code & 2 != 0 {
                diff += step >> 1;
            }
            if code & 1 != 0 {
                diff += step >> 2;
            }
            if code & 8 != 0 {
                diff = -diff;
            }
            predicted = (predicted + diff).clamp(-32768, 32767);
            *slot = ((predicted >> 8) as u8) ^ 0x80;
            index = (index + i32::from(INDEX_TABLE[code as usize])).clamp(0, 88);
            step = i32::from(STEP_TABLE[index as usize]);
        }
    }
}

/// Decodes `src` into a new buffer.
pub fn decompress(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    decompress_into(src, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_samples_per_byte_low_nibble_first() {
        // Code 0 adds step/8 = 0 (step 7): silence stays at the 0x80 midpoint.
        assert_eq!(decompress(&[0x00, 0x00]), [0x80; 4]);
        // Code 7 (low nibble) then code 0 (high nibble):
        //   7: diff = 7 + 3 + 1 + 0 = 11 -> predicted 11 -> high byte 0 -> 0x80; index 8 -> step 16.
        //   0: diff = 16 >> 3 = 2 -> predicted 13 -> 0x80; index 7 -> step 14.
        assert_eq!(decompress(&[0x07]), [0x80, 0x80]);
    }

    #[test]
    fn ramps_and_clamps() {
        // A run of code 7 ("up a lot") saturates the predictor at +32767 -> 0x7F ^ 0x80 = 0xFF.
        let up = decompress(&[0x77; 64]);
        assert_eq!(up.len(), 128);
        assert!(up.windows(2).all(|w| w[1] >= w[0]), "monotonic rise");
        assert_eq!(*up.last().unwrap(), 0xFF);
        // Code 15 is the negative mirror: saturates at -32768 -> 0x80 ^ 0x80 = 0x00.
        let down = decompress(&[0xFF; 64]);
        assert_eq!(*down.last().unwrap(), 0x00);
    }

    #[test]
    fn matches_reference_transliteration() {
        // FNV-1a of the decoding of bytes 0..=255 repeated 4 times, from an independent
        // Python transliteration of Parallax's snddecom.c.
        let src: Vec<u8> = (0..4).flat_map(|_| 0..=255u8).collect();
        let out = decompress(&src);
        assert_eq!(out.len(), 2048);
        let h = out.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &x| (h ^ u64::from(x)).wrapping_mul(0x100_0000_01b3));
        assert_eq!(h, 0x47d1_c6a4_cf06_937f);
    }
}
