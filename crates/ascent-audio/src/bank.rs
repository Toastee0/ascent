//! The game's sound effects: every PIG sound as 8-bit unsigned mono 11025 Hz samples,
//! plus Descent's sound-number remap table (`Sounds[]`).
//!
//! Game code names sounds by **Descent sound number** (`SOUND_LASER_FIRED` = ...,
//! 0..250, the numbers in `sounds.h` / the HAM / `bitmaps.tbl`). The remap table turns
//! that into a PIG sound index:
//! - registered: the HAM's `Sounds[250]` (`Ham::sounds`; 255 = no sound);
//! - shareware: `bitmaps.tbl`'s `$SOUND <num> <file>.raw` lines
//!   (`tbl::parse_sounds`), looked up by name in the PIG. `@$SOUND` lines are
//!   registered-only sounds that the shareware PIG lacks.
//!
//! Registered sounds are borrowed straight from the PIG bytes. Shareware sounds are
//! ADPCM and decode into one buffer allocated up front (`from_pig`); the decoding
//! itself is deferred so loading does not stall on it (~450 ms on a P166): a platform
//! calls [`SoundBank::decode_some`] from its audio thread a slice at a time, and
//! [`SoundBank::samples`] decodes a sound on the spot if it is asked for first. Neither
//! allocates.

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, UnsafeCell};

use ascent_formats::pig::Pig;

use crate::adpcm;

/// Size of Descent's sound-number space (`MAX_SOUNDS`).
pub const MAX_SOUNDS: usize = 250;
const NONE: u16 = u16::MAX;

enum Data<'a> {
    Borrowed(&'a [u8]),
    /// ADPCM `stored` bytes, decoded into `SoundBank::decoded[start..end]`.
    Adpcm { stored: &'a [u8], start: usize, end: usize },
}

struct Entry<'a> {
    name: String,
    data: Data<'a>,
    /// For `Data::Adpcm`: decoded yet? (`Borrowed` sounds are always true.)
    ready: Cell<bool>,
}

/// All PIG sounds, borrowed from the PIG bytes (registered) or decompressed into one
/// owned buffer (shareware).
pub struct SoundBank<'a> {
    entries: Vec<Entry<'a>>,
    /// Decoded shareware samples, sized at load, written by `decode_one`.
    decoded: UnsafeCell<Vec<u8>>,
    /// Entries still to decode.
    pending: Cell<usize>,
    /// Descent sound number -> PIG sound index (`NONE` if undefined).
    digi: [u16; MAX_SOUNDS],
}

/// A shareware sound whose header length disagrees with its compressed size
/// (`data_length` must be `(length + 1) / 2`): it decodes to silence padding instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LengthMismatch {
    pub index: usize,
    pub stated: usize,
    pub decoded: usize,
}

impl<'a> SoundBank<'a> {
    /// Loads every sound of `pig`. Compressed (shareware) sounds get their buffer now
    /// and are decoded later (see the module docs); any whose compressed size cannot
    /// decode to the header's `length` are reported in the second return value (they
    /// decode as far as the data goes, the rest is silence).
    pub fn from_pig(pig: &Pig<'a>) -> ascent_formats::Result<(Self, Vec<LengthMismatch>)> {
        let mut entries = Vec::with_capacity(pig.sounds.len());
        let mut bad = Vec::new();
        let total: usize = pig.sounds.iter().filter(|s| s.is_compressed()).map(|s| s.length as usize).sum();
        let mut pending = 0;
        let mut next = 0;
        for (i, h) in pig.sounds.iter().enumerate() {
            let stored = pig.sound_stored(i)?;
            let (data, ready) = if h.is_compressed() {
                let want = h.length as usize;
                let got = adpcm::decoded_len(stored.len());
                // An odd `length` is stored as (length + 1) / 2 bytes: the final high
                // nibble is padding and decodes to one extra (dropped) sample.
                if got != want && got != want + 1 {
                    bad.push(LengthMismatch { index: i, stated: want, decoded: got });
                }
                let d = Data::Adpcm { stored, start: next, end: next + want };
                next += want;
                pending += 1;
                (d, false)
            } else {
                (Data::Borrowed(stored), true)
            };
            entries.push(Entry { name: String::from(h.name()), data, ready: Cell::new(ready) });
        }
        debug_assert_eq!(next, total);
        let mut decoded = Vec::new();
        decoded.resize(total, 0x80);
        Ok((Self { entries, decoded: UnsafeCell::new(decoded), pending: Cell::new(pending), digi: [NONE; MAX_SOUNDS] }, bad))
    }

    /// A bank from raw sample buffers (tests, generated sounds).
    pub fn from_samples(sounds: &[(&str, &'a [u8])]) -> Self {
        let entries = sounds
            .iter()
            .map(|(n, d)| Entry { name: String::from(*n), data: Data::Borrowed(d), ready: Cell::new(true) })
            .collect();
        Self { entries, decoded: UnsafeCell::new(Vec::new()), pending: Cell::new(0), digi: [NONE; MAX_SOUNDS] }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn name(&self, index: usize) -> &str {
        &self.entries[index].name
    }

    /// Total bytes of sample data (decoded size).
    pub fn bytes(&self) -> usize {
        self.entries
            .iter()
            .map(|e| match e.data {
                Data::Borrowed(d) => d.len(),
                Data::Adpcm { start, end, .. } => end - start,
            })
            .sum()
    }

    /// True if sound `index` is borrowed from the PIG bytes (memory-mapped on the
    /// platform, so worth paging in ahead of its first play) rather than decoded into
    /// the heap.
    pub fn is_borrowed(&self, index: usize) -> bool {
        matches!(self.entries[index].data, Data::Borrowed(_))
    }

    /// Sounds not yet decoded.
    pub fn pending(&self) -> usize {
        self.pending.get()
    }

    /// Decodes sound `index` if it is ADPCM and not yet done. No allocation.
    fn decode_one(&self, index: usize) {
        let e = &self.entries[index];
        if e.ready.get() {
            return;
        }
        if let Data::Adpcm { stored, start, end } = e.data {
            // SAFETY: the region [start, end) belongs to this sound alone, and no
            // slice of it has been handed out: `samples` decodes before it borrows, and
            // the only other writer is this function for a different region. The
            // platform serialises every call on the bank (one lock for the mixer and
            // the game thread).
            let buf = unsafe { &mut *self.decoded.get() };
            adpcm::decompress_to(stored, &mut buf[start..end]);
        }
        e.ready.set(true);
        self.pending.set(self.pending.get() - 1);
    }

    /// Decodes pending sounds until about `budget` output bytes have been produced
    /// (one sound at least). Returns true when everything is decoded. For an audio
    /// thread: 16 KB is ~8 ms on a P166.
    pub fn decode_some(&self, budget: usize) -> bool {
        let mut done = 0;
        for (i, e) in self.entries.iter().enumerate() {
            if e.ready.get() {
                continue;
            }
            if done >= budget {
                return false;
            }
            if let Data::Adpcm { start, end, .. } = e.data {
                done += end - start;
            }
            self.decode_one(i);
        }
        true
    }

    /// Decodes everything now.
    pub fn decode_all(&self) {
        while !self.decode_some(usize::MAX) {}
    }

    /// 8-bit unsigned mono 11025 Hz samples of PIG sound `index` (decoded first if
    /// it is still pending).
    pub fn samples(&self, index: usize) -> &[u8] {
        self.decode_one(index);
        match self.entries[index].data {
            Data::Borrowed(d) => d,
            // SAFETY: decoded and never written again (see `decode_one`).
            Data::Adpcm { start, end, .. } => {
                let buf: &Vec<u8> = unsafe { &*self.decoded.get() };
                &buf[start..end]
            }
        }
    }

    /// PIG sound index by name (case-insensitive, without extension).
    pub fn find(&self, name: &str) -> Option<usize> {
        let name = name.split('.').next().unwrap_or(name);
        self.entries.iter().position(|e| e.name.eq_ignore_ascii_case(name))
    }

    /// Installs the registered HAM `Sounds[]` table (`Ham::sounds`; 255 = none).
    pub fn set_sound_table(&mut self, table: &[u8]) {
        self.digi = [NONE; MAX_SOUNDS];
        for (d, &s) in self.digi.iter_mut().zip(table) {
            if s != 255 && usize::from(s) < self.entries.len() {
                *d = u16::from(s);
            }
        }
    }

    /// Installs the shareware table from `bitmaps.tbl` `$SOUND` lines
    /// (`(number, file name, registered_only)`). Returns how many were mapped.
    pub fn set_sound_names<S: AsRef<str>>(&mut self, sounds: &[(u16, S, bool)]) -> usize {
        self.digi = [NONE; MAX_SOUNDS];
        let mut n = 0;
        for (num, name, registered_only) in sounds {
            if *registered_only || usize::from(*num) >= MAX_SOUNDS {
                continue;
            }
            if let Some(i) = self.find(name.as_ref()) {
                self.digi[usize::from(*num)] = i as u16;
                n += 1;
            }
        }
        n
    }

    /// PIG sound index of Descent sound number `num`.
    pub fn by_number(&self, num: usize) -> Option<usize> {
        self.digi.get(num).filter(|&&d| d != NONE).map(|&d| usize::from(d))
    }

    /// Samples of Descent sound number `num`.
    pub fn number_samples(&self, num: usize) -> Option<&[u8]> {
        self.by_number(num).map(|i| self.samples(i))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A shareware-layout PIG with two ADPCM sounds (one odd-length) and no bitmaps.
    fn adpcm_pig() -> Vec<u8> {
        let a = [0x77u8; 8]; // 16 samples
        let b = [0x44u8; 5]; // 10 samples stored for a stated length of 9
        let mut d = Vec::new();
        d.extend_from_slice(&0i32.to_le_bytes());
        d.extend_from_slice(&2i32.to_le_bytes());
        for (name, len, dl, off) in [("up", 16u32, 8u32, 0u32), ("odd", 9, 5, 8)] {
            let mut n = [0u8; 8];
            n[..name.len()].copy_from_slice(name.as_bytes());
            d.extend_from_slice(&n);
            d.extend_from_slice(&len.to_le_bytes());
            d.extend_from_slice(&dl.to_le_bytes());
            d.extend_from_slice(&off.to_le_bytes());
        }
        d.extend_from_slice(&a);
        d.extend_from_slice(&b);
        d
    }

    #[test]
    fn decodes_lazily_and_on_demand() {
        let d = adpcm_pig();
        let pig = Pig::parse(&d).unwrap();
        let (bank, bad) = SoundBank::from_pig(&pig).unwrap();
        assert!(bad.is_empty());
        assert_eq!((bank.pending(), bank.bytes()), (2, 25));
        // Asking for the second sound decodes just that one.
        let odd = bank.samples(1);
        assert_eq!(odd.len(), 9);
        assert_eq!(odd, &adpcm::decompress(&[0x44; 5])[..9]);
        assert_eq!(bank.pending(), 1);
        // Background decoding finishes the rest.
        assert!(bank.decode_some(1));
        assert_eq!(bank.pending(), 0);
        assert_eq!(bank.samples(0), adpcm::decompress(&[0x77; 8]).as_slice());
    }

    #[test]
    fn length_mismatch_is_reported_from_the_header() {
        let mut d = adpcm_pig();
        // Claim the first sound is 20 samples: its 8 bytes can only give 16.
        d[8 + 8] = 20;
        let pig = Pig::parse(&d).unwrap();
        let (bank, bad) = SoundBank::from_pig(&pig).unwrap();
        assert_eq!(bad, [LengthMismatch { index: 0, stated: 20, decoded: 16 }]);
        bank.decode_all();
        let s = bank.samples(0);
        assert_eq!(s.len(), 20);
        assert_eq!(&s[16..], [0x80; 4], "padding is silence");
    }
}
