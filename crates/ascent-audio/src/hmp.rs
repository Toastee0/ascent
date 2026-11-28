//! HMP music (HMI's "HMIMIDIP" MIDI variant, used for every Descent 1 song) parsed into
//! one time-ordered MIDI event stream, plus a [`Player`] that plays it against a clock.
//!
//! # Format (as implemented; little-endian)
//!
//! ```text
//! 0x000  "HMIMIDIP" + zero padding          (magic, checked: 8 bytes)
//! 0x020  u32  file/branch size (informational, ignored)
//! 0x030  u32  number of tracks (1..=32)
//! 0x034  u32  (song length hint, ignored)
//! 0x038  u32  ticks per second  -> DXX passes it as the stream time division with a
//!                                   fixed tempo of 1 000 000 us per quarter note
//! 0x03C..0x308  per-track device/channel maps for HMI's driver (ignored)
//! 0x308  tracks, back to back:
//!          u32 track number, u32 chunk length (including this 12-byte header),
//!          u32 (ignored), then chunk length - 12 bytes of events
//! ```
//!
//! Track events: `delta, status, data...` where
//! - `delta` is an HMI variable-length number: 7-bit groups, **least significant
//!   first**, the **last** byte has bit 7 set (the reverse of standard MIDI);
//! - there is no running status: every event carries its status byte;
//! - channel messages have the standard MIDI lengths (`Cn`/`Dn` take one data byte);
//! - `FF type len data` meta events use a standard MIDI var-length `len`;
//!   `FF 2F` ends the track (its delta is not counted, as in DXX `get_event`);
//! - sysex (`F0`..`FE`) is not allowed (none occur in Descent's songs);
//! - HMI's private controllers 108..=111 (`6C`..`6F`) carry data bytes with bit 7 set
//!   (e.g. `B0 6D 80`, `B0 6E FF`); they are kept in the stream as read (DXX does the
//!   same) and [`Event::is_hmi_private`] tells a player not to send them to a synth.
//!
//! Looping (DXX `hmp.cpp`): controller 110 (`Bn 6E xx`) marks the loop start and
//! controller 111 (`Bn 6F xx`) the loop end. The first pass plays from tick 0; when the
//! song reaches the loop end (or its last event) it continues from the loop start
//! (tick 0 without a marker). Controller 110/111 events are kept in the stream
//! (synths ignore them).
//!
//! The tick rate (offset 0x38) is 120 in every registered song; the shareware HOG has
//! two songs at 60.

use alloc::vec::Vec;

use ascent_formats::{Error, Result};

pub const MAGIC: &[u8; 8] = b"HMIMIDIP";
pub const MAX_TRACKS: usize = 32;
const TRACKS_AT: usize = 0x308;
pub const CC_LOOP_START: u8 = 0x6E;
pub const CC_LOOP_END: u8 = 0x6F;

/// One track's raw event bytes.
#[derive(Debug, Clone, Copy)]
pub struct Track<'a> {
    pub number: u32,
    pub data: &'a [u8],
}

/// A parsed HMP file (borrowing its bytes).
#[derive(Debug, Clone)]
pub struct Hmp<'a> {
    pub ticks_per_second: u32,
    pub tracks: Vec<Track<'a>>,
}

/// One MIDI channel message at an absolute tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Event {
    pub tick: u32,
    /// Status byte (0x80..=0xEF).
    pub status: u8,
    pub data1: u8,
    /// 0 for the one-data-byte messages (program change, channel pressure).
    pub data2: u8,
}

impl Event {
    /// `midiOutShortMsg` packing: status | data1 << 8 | data2 << 16.
    pub fn short_msg(&self) -> u32 {
        u32::from(self.status) | u32::from(self.data1) << 8 | u32::from(self.data2) << 16
    }
    /// HMI driver controls (CC 108..=111: loop/branch markers) or any event with an
    /// out-of-range data byte: not valid MIDI, so never sent to a synth.
    pub fn is_hmi_private(&self) -> bool {
        (self.status & 0xF0 == 0xB0 && (0x6C..=0x6F).contains(&self.data1)) || (self.data1 | self.data2) & 0x80 != 0
    }
    pub fn is_controller(&self, cc: u8) -> bool {
        self.status & 0xF0 == 0xB0 && self.data1 == cc
    }
}

fn u32_at(d: &[u8], at: usize, what: &'static str) -> Result<u32> {
    d.get(at..at + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or(Error::Truncated { what, offset: at })
}

/// HMI var-length number (LSB group first, terminator has bit 7 set): (value, bytes).
fn hmi_var(d: &[u8]) -> Option<(u32, usize)> {
    let mut v = 0u32;
    for (i, &b) in d.iter().enumerate().take(5) {
        v |= u32::from(b & 0x7F) << (7 * i);
        if b & 0x80 != 0 {
            return Some((v, i + 1));
        }
    }
    None
}

/// Standard MIDI var-length number (MSB group first, continuation bit set).
fn midi_var(d: &[u8]) -> Option<(u32, usize)> {
    let mut v = 0u32;
    for (i, &b) in d.iter().enumerate().take(4) {
        v = (v << 7) | u32::from(b & 0x7F);
        if b & 0x80 == 0 {
            return Some((v, i + 1));
        }
    }
    None
}

impl<'a> Hmp<'a> {
    pub fn parse(d: &'a [u8]) -> Result<Self> {
        if d.len() < TRACKS_AT || &d[..8] != MAGIC {
            return Err(Error::BadMagic { what: "HMP" });
        }
        let n = u32_at(d, 0x30, "HMP track count")? as usize;
        if !(1..=MAX_TRACKS).contains(&n) {
            return Err(Error::Invalid { what: "HMP track count", value: n as i64 });
        }
        let tps = u32_at(d, 0x38, "HMP tick rate")?;
        if !(1..=10_000).contains(&tps) {
            return Err(Error::Invalid { what: "HMP tick rate", value: tps.into() });
        }
        let mut at = TRACKS_AT;
        let mut tracks = Vec::with_capacity(n);
        for _ in 0..n {
            let number = u32_at(d, at, "HMP track number")?;
            let len = u32_at(d, at + 4, "HMP track length")? as usize;
            if len < 12 {
                return Err(Error::Invalid { what: "HMP track length", value: len as i64 });
            }
            let data = d.get(at + 12..at + len).ok_or(Error::Truncated { what: "HMP track data", offset: at })?;
            tracks.push(Track { number, data });
            at += len;
        }
        Ok(Self { ticks_per_second: tps, tracks })
    }

    /// Decodes one track into `out` (absolute ticks); returns the track's last tick.
    pub fn track_events(track: &Track, out: &mut Vec<Event>) -> Result<u32> {
        let d = track.data;
        let mut i = 0;
        let mut tick = 0u32;
        let bad = |what: &'static str, at: usize| Error::Invalid { what, value: at as i64 };
        while i < d.len() {
            let (delta, n) = hmi_var(&d[i..]).ok_or(bad("HMP delta", i))?;
            i += n;
            let status = *d.get(i).ok_or(Error::Truncated { what: "HMP status", offset: i })?;
            match status {
                0xFF => {
                    let ty = *d.get(i + 1).ok_or(Error::Truncated { what: "HMP meta", offset: i })?;
                    if ty == 0x2F {
                        return Ok(tick);
                    }
                    tick += delta;
                    let (len, n) = midi_var(d.get(i + 2..).unwrap_or(&[])).ok_or(bad("HMP meta length", i))?;
                    i += 2 + n + len as usize;
                }
                0x80..=0xEF => {
                    tick += delta;
                    let two = !matches!(status & 0xF0, 0xC0 | 0xD0);
                    let n = if two { 2 } else { 1 };
                    let data = d.get(i + 1..i + 1 + n).ok_or(Error::Truncated { what: "HMP event data", offset: i })?;
                    out.push(Event { tick, status, data1: data[0], data2: if two { data[1] } else { 0 } });
                    i += 1 + n;
                }
                _ => return Err(bad("HMP status (sysex or data)", i)),
            }
        }
        if i > d.len() {
            return Err(Error::Truncated { what: "HMP track", offset: i });
        }
        // No end-of-track marker: tolerated, ends at the last event.
        Ok(tick)
    }

    /// All tracks merged into one stream, ordered by tick (ties keep track order).
    pub fn song(&self) -> Result<Song> {
        let mut events = Vec::new();
        for t in &self.tracks {
            Self::track_events(t, &mut events)?;
        }
        events.sort_by_key(|e| e.tick); // stable: per-track order preserved within a tick
        let loop_start = events.iter().find(|e| e.is_controller(CC_LOOP_START)).map(|e| e.tick);
        let loop_end = events.iter().find(|e| e.is_controller(CC_LOOP_END)).map(|e| e.tick);
        let last = events.last().map_or(0, |e| e.tick);
        let end_tick = match loop_end {
            Some(t) if loop_start.is_none_or(|s| t > s) => t,
            _ => last,
        };
        let loop_tick = loop_start.filter(|&s| s < end_tick).unwrap_or(0);
        let loop_index = events.iter().position(|e| e.tick >= loop_tick).unwrap_or(0);
        Ok(Song { ticks_per_second: self.ticks_per_second, events, end_tick, loop_tick, loop_index })
    }
}

/// A song as one ordered event list.
#[derive(Debug, Clone)]
pub struct Song {
    pub ticks_per_second: u32,
    pub events: Vec<Event>,
    /// Where a pass ends: the loop-end marker, else the last event.
    pub end_tick: u32,
    /// Where later passes resume (loop-start marker, else 0) and its first event.
    pub loop_tick: u32,
    pub loop_index: usize,
}

impl Song {
    /// Length of the first pass in milliseconds.
    pub fn duration_ms(&self) -> u64 {
        u64::from(self.end_tick) * 1000 / u64::from(self.ticks_per_second)
    }

    /// Events of the first pass (up to and including `end_tick`).
    pub fn first_pass(&self) -> impl Iterator<Item = &Event> {
        let end = self.end_tick;
        self.events.iter().take_while(move |e| e.tick <= end)
    }
}

/// Plays a [`Song`] against a microsecond clock, looping forever (or once).
#[derive(Debug, Clone, Default)]
pub struct Player {
    next: usize,
    /// Song time (us) at which the current pass's tick 0 happens.
    pass_origin_us: u64,
    /// Tick the current pass started at (0 first, then `loop_tick`).
    pass_tick: u32,
    pub passes: u32,
    pub sent: u64,
    pub finished: bool,
    pub looping: bool,
}

impl Player {
    pub fn new(looping: bool) -> Self {
        Player { looping, ..Default::default() }
    }

    fn tick_us(song: &Song, ticks: u32) -> u64 {
        u64::from(ticks) * 1_000_000 / u64::from(song.ticks_per_second)
    }

    /// Emits every event due at song time `now_us` (time since the song started),
    /// in order. Returns the number emitted.
    pub fn poll(&mut self, song: &Song, now_us: u64, mut emit: impl FnMut(&Event)) -> usize {
        let mut n = 0;
        if song.events.is_empty() {
            self.finished = true;
            return 0;
        }
        while !self.finished {
            let ev = song.events.get(self.next).filter(|e| e.tick <= song.end_tick);
            match ev {
                Some(e) => {
                    let at = self.pass_origin_us + Self::tick_us(song, e.tick - self.pass_tick);
                    if at > now_us {
                        break;
                    }
                    emit(e);
                    n += 1;
                    self.sent += 1;
                    self.next += 1;
                }
                None => {
                    // End of a pass: wait for end_tick, then continue at the loop point.
                    let end_at = self.pass_origin_us + Self::tick_us(song, song.end_tick - self.pass_tick);
                    if !self.looping {
                        self.finished = true;
                        break;
                    }
                    if end_at > now_us {
                        break;
                    }
                    self.passes += 1;
                    self.pass_origin_us = end_at;
                    self.pass_tick = song.loop_tick;
                    self.next = song.loop_index;
                    if song.end_tick <= song.loop_tick {
                        self.finished = true; // degenerate: nothing to loop
                    }
                }
            }
        }
        n
    }
}

#[cfg(test)]
pub(crate) mod tests_support {
    use super::*;
    use alloc::vec;

    /// Builds an HMP file from raw track bodies.
    pub fn build(tps: u32, tracks: &[&[u8]]) -> Vec<u8> {
        let mut d = vec![0u8; TRACKS_AT];
        d[..8].copy_from_slice(MAGIC);
        d[0x30..0x34].copy_from_slice(&(tracks.len() as u32).to_le_bytes());
        d[0x38..0x3C].copy_from_slice(&tps.to_le_bytes());
        for (i, t) in tracks.iter().enumerate() {
            d.extend_from_slice(&(i as u32).to_le_bytes());
            d.extend_from_slice(&((t.len() + 12) as u32).to_le_bytes());
            d.extend_from_slice(&0u32.to_le_bytes());
            d.extend_from_slice(t);
        }
        d
    }

}

#[cfg(test)]
mod tests {
    use super::tests_support::build;
    use super::*;

    #[test]
    fn var_numbers() {
        assert_eq!(hmi_var(&[0x80]), Some((0, 1)));
        assert_eq!(hmi_var(&[0x81]), Some((1, 1)));
        // LSB first: 0x05 + (0x01 << 7) = 133.
        assert_eq!(hmi_var(&[0x05, 0x81]), Some((133, 2)));
        assert_eq!(hmi_var(&[0x05, 0x01]), None);
        assert_eq!(midi_var(&[0x81, 0x05]), Some((133, 2)));
        assert_eq!(midi_var(&[0x05]), Some((5, 1)));
    }

    #[test]
    fn parses_merges_and_loops() {
        // Track 0: meta (tempo) then end. Track 1: program change, note on/off, loop
        // markers. Track 2: a note interleaved in time.
        let t0: &[u8] = &[0x80, 0xFF, 0x51, 0x03, 0x0F, 0x42, 0x40, 0x80, 0xFF, 0x2F, 0x00];
        let t1: &[u8] = &[
            0x80, 0xC0, 0x05, // t=0 program 5
            0x8A, 0xB0, 0x6E, 0x00, // t=10 loop start
            0x80, 0x90, 0x3C, 0x64, // t=10 note on
            0xBC, 0x80, 0x3C, 0x00, // t=70 note off
            0x9E, 0xB0, 0x6F, 0x00, // t=100 loop end
            0x90, 0xFF, 0x2F, 0x00, // end (delta 16 ignored)
        ];
        let t2: &[u8] = &[0x94, 0x91, 0x40, 0x50, 0x80, 0xFF, 0x2F, 0x00]; // t=20 note on ch1
        let d = build(120, &[t0, t1, t2]);
        let hmp = Hmp::parse(&d).unwrap();
        assert_eq!(hmp.tracks.len(), 3);
        let song = hmp.song().unwrap();
        let ticks: Vec<u32> = song.events.iter().map(|e| e.tick).collect();
        assert_eq!(ticks, [0, 10, 10, 20, 70, 100]);
        assert_eq!(song.events[3].short_msg(), 0x0050_4091);
        assert_eq!(song.events[0], Event { tick: 0, status: 0xC0, data1: 5, data2: 0 });
        assert_eq!((song.end_tick, song.loop_tick, song.loop_index), (100, 10, 1));
        assert_eq!(song.duration_ms(), 833);

        // Play: 120 ticks/s -> tick 10 = 83333 us.
        let mut p = Player::new(true);
        let mut got = Vec::new();
        p.poll(&song, 0, |e| got.push(e.tick));
        assert_eq!(got, [0]);
        p.poll(&song, 200_000, |e| got.push(e.tick));
        assert_eq!(got, [0, 10, 10, 20]);
        // End of pass 1 at tick 100 (833333 us); pass 2 restarts at tick 10, so its
        // tick-10 events are due at 833333 us and tick 20 at 916666 us.
        got.clear();
        p.poll(&song, 900_000, |e| got.push(e.tick));
        assert_eq!(got, [70, 100, 10, 10]);
        assert_eq!(p.passes, 1);
        got.clear();
        p.poll(&song, 916_667, |e| got.push(e.tick));
        assert_eq!(got, [20]);

        // Without looping it finishes.
        let mut once = Player::new(false);
        let mut n = 0;
        once.poll(&song, 10_000_000, |_| n += 1);
        assert!(once.finished);
        assert_eq!(n, 6);
    }

    #[test]
    fn rejects_garbage() {
        assert!(Hmp::parse(b"HMIMIDIR").is_err());
        let d = build(120, &[&[0x80, 0xF0, 0x01, 0xF7]]);
        assert!(Hmp::parse(&d).unwrap().song().is_err(), "sysex is invalid");
        let d = build(120, &[&[0x80, 0x90, 0x3C]]);
        assert!(Hmp::parse(&d).unwrap().song().is_err(), "truncated note");
        let mut d = build(120, &[&[0x80, 0xFF, 0x2F, 0x00]]);
        d[0x30] = 33;
        assert!(Hmp::parse(&d).is_err(), "too many tracks");
    }
}
