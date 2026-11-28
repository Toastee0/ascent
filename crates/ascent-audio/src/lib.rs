//! Descent 1 audio core (no_std + alloc): everything except the sound card.
//!
//! - [`bank`]: every PIG sound as 8-bit unsigned mono 11025 Hz samples (shareware
//!   sounds decompressed once by [`adpcm`], in the background or on first use), looked
//!   up by name or by Descent sound number.
//! - [`mixer`]: integer software mixer, `MAX_VOICES` voices -> 16-bit stereo at
//!   22050 Hz (or 11025), volume/pan, looping, voice stealing.
//! - [`spatial`]: Descent's 3D falloff and pan from the listener's right vector.
//! - [`hmp`] + [`songs`]: HMP music -> timed MIDI event stream, `descent.sng`.
//! - [`AudioCore`]: the pieces tied together for a platform backend (the Win95 one is
//!   `platform/win95/src/audio.rs`): sound events with 3D re-placement every
//!   `update`, a mix call for the output buffer, and a music clock that emits MIDI
//!   short messages.
//!
//! See README.md for the game-facing API.

#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

pub mod adpcm;
pub mod bank;
pub mod hmp;
pub mod mixer;
pub mod songs;
pub mod spatial;

use alloc::string::String;

use ascent_formats::hog::Hog;
use ascent_formats::pig::Pig;

pub use bank::SoundBank;
pub use hmp::{Event as MidiEvent, Song};
pub use mixer::{Mixer, Voice, MAX_VOICES};
pub use songs::{SongId, SongList};
pub use spatial::{Listener, DEFAULT_MAX_DISTANCE};

/// A request to play a sound (what the engine's `Event::Sound` turns into).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SoundEvent {
    /// Descent sound number (`sounds.h`: 0..250), remapped through `Sounds[]`.
    pub sound: u16,
    /// World position, or `None` for a non-positional (cockpit/UI) sound at centre pan.
    pub pos: Option<[f32; 3]>,
    /// Descent's `max_volume` (1.0 = `F1_0`).
    pub volume: f32,
    /// Audible distance in world units (Descent default 256; heard to 1.25x that).
    pub max_distance: f32,
    pub looped: bool,
}

impl SoundEvent {
    /// A cockpit sound at full volume, centred.
    pub fn ui(sound: u16) -> Self {
        SoundEvent { sound, pos: None, volume: 1.0, max_distance: DEFAULT_MAX_DISTANCE, looped: false }
    }
    /// A positional one-shot at full volume and the default distance.
    pub fn at(sound: u16, pos: [f32; 3]) -> Self {
        SoundEvent { pos: Some(pos), ..Self::ui(sound) }
    }
}

/// Loads the sound bank with Descent's sound-number table: the HAM `Sounds[]` for a
/// registered PIG, `bitmaps.tbl` `$SOUND` lines (from the HOG's `bitmaps.bin`) for
/// shareware. Errors are formatted for a log.
pub fn load_bank<'a>(pig_bytes: &'a [u8], hog: &Hog) -> Result<SoundBank<'a>, String> {
    let pig = Pig::parse(pig_bytes).map_err(|e| alloc::format!("PIG: {e}"))?;
    let (mut bank, bad) = SoundBank::from_pig(&pig).map_err(|e| alloc::format!("PIG sounds: {e}"))?;
    if let Some(b) = bad.first() {
        return Err(alloc::format!("{} sound(s) decode to the wrong length, e.g. #{} {} != {}", bad.len(), b.index, b.decoded, b.stated));
    }
    if pig.is_shareware() {
        let bin = hog.get("bitmaps.bin").ok_or_else(|| String::from("shareware HOG has no bitmaps.bin"))?;
        let text = ascent_formats::tbl::decode_bitmaps_bin(bin);
        bank.set_sound_names(&ascent_formats::tbl::parse_sounds(&text));
    } else {
        let (sounds, _alt) =
            ascent_formats::ham::sound_tables(&pig_bytes[pig.ham_range.clone()]).map_err(|e| alloc::format!("HAM: {e}"))?;
        bank.set_sound_table(sounds);
    }
    Ok(bank)
}

/// Loads a song from the HOG by file name.
pub fn load_song(hog: &Hog, file: &str) -> Result<Song, String> {
    let data = hog.get(file).ok_or_else(|| alloc::format!("{file}: not in the HOG"))?;
    hmp::Hmp::parse(data).and_then(|h| h.song()).map_err(|e| alloc::format!("{file}: {e}"))
}

#[derive(Clone, Copy)]
struct Source {
    voice: Voice,
    pos: [f32; 3],
    max_volume: f32,
    max_distance: f32,
}

/// Descent's `MAX_SOUND_OBJECTS`: how many looping sources a level can register.
pub const MAX_LOOPS: usize = 16;
/// How many of them hold a mixer voice at once, so one-shots always have voices left
/// (looping voices are never stolen).
pub const MAX_LOOP_VOICES: usize = 4;

/// A looping sound source (Descent's `SoundObject` with `SOF_PLAY_FOREVER`: a wall's
/// effect-clip hum, the boss's roar). Registered for as long as the game wants it; it
/// holds a mixer voice only while it is audible, as `digi_sync_sounds` did.
#[derive(Clone, Copy, Debug)]
struct LoopSource {
    key: u32,
    sound: u16,
    /// `None`: at the listener (always audible, centred).
    pos: Option<[f32; 3]>,
    max_volume: f32,
    max_distance: f32,
    voice: Voice,
}

/// Mixer + bank + listener + music clock. Platform code owns one (behind a lock if a
/// separate thread mixes), calls `mix` for the output device and `music_poll` with the
/// elapsed time to get the MIDI messages to send.
pub struct AudioCore<'a> {
    bank: &'a SoundBank<'a>,
    pub mixer: Mixer<'a>,
    listener: Listener,
    sources: [Option<Source>; MAX_VOICES],
    loops: alloc::vec::Vec<LoopSource>,
    music: Option<(Song, hmp::Player)>,
    music_us: u64,
    /// 0..=127 scale applied to the songs' channel volume (CC 7) messages.
    music_volume: u8,
    channel_volume: [u8; 16],
    /// Keep every music channel centred (drop the songs' pan, CC 10). For FM synths: an
    /// OPL voice can only be left, right or both, so the drivers snap Descent's per-channel
    /// pan positions hard to one side (Carc's SoundPort OPL3 played the music in the right
    /// ear only, 2026-11-02).
    pub center_pan: bool,
    /// Send no pan controller at all: the synth keeps its default (both speakers on an
    /// OPL driver), for drivers that mis-handle even a centred pan.
    pub drop_pan: bool,
    /// Events dropped because the sound number has no PIG sound.
    pub missing: u32,
    /// Times a looping source came into range and got a voice.
    pub loop_starts: u32,
}

impl<'a> AudioCore<'a> {
    pub fn new(bank: &'a SoundBank<'a>, rate: u32) -> Self {
        AudioCore {
            bank,
            mixer: Mixer::new(rate),
            listener: Listener::default(),
            sources: [None; MAX_VOICES],
            loops: alloc::vec::Vec::with_capacity(MAX_LOOPS),
            music: None,
            music_us: 0,
            music_volume: 127,
            channel_volume: [100; 16],
            center_pan: false,
            drop_pan: false,
            missing: 0,
            loop_starts: 0,
        }
    }

    pub fn bank(&self) -> &'a SoundBank<'a> {
        self.bank
    }

    /// Plays a sound event; positional events are placed (and culled if out of range)
    /// relative to the current listener, and re-placed by every `update`.
    pub fn play_event(&mut self, ev: &SoundEvent) -> Voice {
        let Some(samples) = self.bank.number_samples(usize::from(ev.sound)) else {
            self.missing += 1;
            return Voice::NONE;
        };
        match ev.pos {
            None => self.mixer.play(samples, ev.volume, 0.5, ev.looped),
            Some(pos) => {
                let placed = spatial::locate(&self.listener, pos, ev.volume, ev.max_distance);
                // A looping source out of range still starts (silent) so it fades in.
                let (vol, pan) = match placed {
                    Some(vp) => vp,
                    None if ev.looped => (0.0, 0.5),
                    None => return Voice::NONE,
                };
                let v = self.mixer.play(samples, vol, pan, ev.looped);
                if let Some(slot) = v.slot() {
                    self.sources[slot] =
                        Some(Source { voice: v, pos, max_volume: ev.volume, max_distance: ev.max_distance });
                }
                v
            }
        }
    }

    /// Plays PIG sound `index` directly (tests, menus).
    pub fn play_index(&mut self, index: usize, vol: f32, pan: f32, looped: bool) -> Voice {
        self.mixer.play(self.bank.samples(index), vol, pan, looped)
    }

    /// Moves a positional voice (e.g. a looping sound attached to a moving object).
    pub fn set_voice_pos(&mut self, v: Voice, pos: [f32; 3]) {
        if let Some(Some(s)) = v.slot().map(|i| &mut self.sources[i]) {
            if s.voice == v {
                s.pos = pos;
            }
        }
    }

    pub fn stop(&mut self, v: Voice) {
        self.mixer.stop(v);
    }

    pub fn set_listener(&mut self, l: Listener) {
        self.listener = l;
    }

    pub fn listener(&self) -> Listener {
        self.listener
    }

    // ------------------------------------------------------------------ looping sources

    /// Registers looping source `key` (`digi_link_sound_to_pos/object(..., forever)`), or
    /// moves it if it is already registered. It plays from the next `update` on while
    /// the listener is within range. False if the table is full or the sound is missing;
    /// `ev.looped` is implied.
    pub fn loop_start(&mut self, key: u32, ev: &SoundEvent) -> bool {
        if let Some(l) = self.loops.iter_mut().find(|l| l.key == key) {
            l.pos = ev.pos;
            l.max_volume = ev.volume;
            l.max_distance = ev.max_distance;
            return true;
        }
        if self.loops.len() >= MAX_LOOPS {
            return false;
        }
        if self.bank.by_number(usize::from(ev.sound)).is_none() {
            self.missing += 1;
            return false;
        }
        self.loops.push(LoopSource { key, sound: ev.sound, pos: ev.pos, max_volume: ev.volume, max_distance: ev.max_distance, voice: Voice::NONE });
        true
    }

    /// Moves looping source `key` (a sound linked to a moving object).
    pub fn loop_move(&mut self, key: u32, pos: [f32; 3]) {
        if let Some(l) = self.loops.iter_mut().find(|l| l.key == key) {
            l.pos = Some(pos);
        }
    }

    /// Removes looping source `key` (`digi_kill_sound_linked_to_*`), silencing it now.
    pub fn loop_stop(&mut self, key: u32) {
        if let Some(i) = self.loops.iter().position(|l| l.key == key) {
            let l = self.loops.swap_remove(i);
            self.mixer.stop(l.voice);
        }
    }

    /// Removes every looping source (a level ends; `digi_init_sounds`).
    pub fn loops_stop_all(&mut self) {
        for l in self.loops.drain(..) {
            self.mixer.stop(l.voice);
        }
    }

    /// Looping sources registered, how many have a voice now, and how many times one
    /// has come into range since the start.
    pub fn loops_active(&self) -> (usize, usize, u32) {
        (self.loops.len(), self.loops.iter().filter(|l| self.mixer.is_playing(l.voice)).count(), self.loop_starts)
    }

    /// Re-places every positional voice for the current listener (call once per frame),
    /// and gives the loudest audible looping sources their voices (`digi_sync_sounds`).
    pub fn update(&mut self) {
        for src in self.sources.iter_mut() {
            let Some(s) = *src else { continue };
            if !self.mixer.is_playing(s.voice) {
                *src = None;
                continue;
            }
            let (vol, pan) = spatial::locate(&self.listener, s.pos, s.max_volume, s.max_distance).unwrap_or((0.0, 0.5));
            self.mixer.set(s.voice, vol, pan);
        }
        if self.loops.is_empty() {
            return;
        }
        let mut placed = [None::<(f32, f32)>; MAX_LOOPS];
        for (i, l) in self.loops.iter().enumerate() {
            placed[i] = match l.pos {
                Some(p) => spatial::locate(&self.listener, p, l.max_volume, l.max_distance),
                None => Some((l.max_volume, 0.5)),
            };
        }
        // The MAX_LOOP_VOICES loudest audible sources play; the rest fall silent and
        // free their voices (a source that comes back starts its sample over).
        let mut chosen = [false; MAX_LOOPS];
        for _ in 0..MAX_LOOP_VOICES {
            let mut best: Option<(usize, f32)> = None;
            for (i, p) in placed.iter().enumerate().take(self.loops.len()) {
                if let (false, Some((v, _))) = (chosen[i], *p) {
                    if best.is_none_or(|(_, bv)| v > bv) {
                        best = Some((i, v));
                    }
                }
            }
            match best {
                Some((i, _)) => chosen[i] = true,
                None => break,
            }
        }
        for (i, l) in self.loops.iter_mut().enumerate() {
            let playing = self.mixer.is_playing(l.voice);
            match (chosen[i], placed[i]) {
                (true, Some((vol, pan))) => {
                    if playing {
                        self.mixer.set(l.voice, vol, pan);
                    } else if let Some(samples) = self.bank.number_samples(usize::from(l.sound)) {
                        l.voice = self.mixer.play(samples, vol, pan, true);
                        self.loop_starts += u32::from(!l.voice.is_none());
                    }
                }
                _ => {
                    if playing {
                        self.mixer.stop(l.voice);
                    }
                    l.voice = Voice::NONE;
                }
            }
        }
    }

    /// Fills the output buffer (interleaved stereo i16).
    pub fn mix(&mut self, out: &mut [i16]) {
        self.mixer.mix(out);
    }

    // ------------------------------------------------------------------ music

    /// Starts `song` from the beginning (looping). The caller should silence the synth
    /// first (`music_stop` returns the messages for that).
    pub fn music_start(&mut self, song: Song) {
        self.music = Some((song, hmp::Player::new(true)));
        self.music_us = 0;
        self.channel_volume = [100; 16];
    }

    /// Stops the music; emits all-notes-off / reset-controllers on every channel.
    pub fn music_stop(&mut self, mut emit: impl FnMut(u32)) {
        self.music = None;
        for ch in 0..16u32 {
            emit(0xB0 | ch | 123 << 8); // all notes off
            emit(0xB0 | ch | 120 << 8); // all sounds off
            emit(0xB0 | ch | 121 << 8); // reset all controllers
            // Reset-all-controllers leaves pan alone (GM RP-015), so the last song's
            // positions would carry into the next one: centre it, as DXX-Rebirth does.
            emit(0xB0 | ch | 10 << 8 | 64 << 16);
        }
    }

    pub fn music_playing(&self) -> bool {
        self.music.as_ref().is_some_and(|(_, p)| !p.finished)
    }

    /// Song time in microseconds and the number of completed loops.
    pub fn music_position(&self) -> (u64, u32) {
        (self.music_us, self.music.as_ref().map_or(0, |(_, p)| p.passes))
    }

    /// Music volume 0..=127 (scales CC 7); returns the CC 7 messages to apply it now.
    pub fn set_music_volume(&mut self, vol: u8, mut emit: impl FnMut(u32)) {
        self.music_volume = vol.min(127);
        for ch in 0..16 {
            let v = u32::from(self.channel_volume[ch]) * u32::from(self.music_volume) / 127;
            emit(0xB0 | ch as u32 | 7 << 8 | v << 16);
        }
    }

    /// Advances the music clock by `dt_us` and emits the due MIDI short messages
    /// (HMI-private controllers are filtered out). Returns how many were emitted.
    pub fn music_poll(&mut self, dt_us: u64, mut emit: impl FnMut(u32)) -> usize {
        self.music_us += dt_us;
        let Some((song, player)) = self.music.as_mut() else { return 0 };
        let (cv, mv, center, drop) = (&mut self.channel_volume, self.music_volume, self.center_pan, self.drop_pan);
        let mut n = 0;
        player.poll(song, self.music_us, |e| {
            if e.is_hmi_private() || (drop && e.is_controller(10)) {
                return;
            }
            n += 1;
            let mut msg = *e;
            if e.is_controller(7) {
                cv[usize::from(e.status & 15)] = e.data2;
                msg.data2 = (u32::from(e.data2) * u32::from(mv) / 127) as u8;
            }
            if center && e.is_controller(10) {
                msg.data2 = 64;
            }
            emit(msg.short_msg());
        });
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static TONE: [u8; 64] = [200; 64];

    #[test]
    fn events_use_the_number_table_and_3d() {
        let mut bank = SoundBank::from_samples(&[("laser", &TONE), ("boom", &TONE)]);
        bank.set_sound_names(&[(10u16, "laser.raw", false), (11, "boom.raw", false), (12, "fusion.raw", true)]);
        assert_eq!(bank.by_number(11), Some(1));
        assert_eq!(bank.by_number(12), None);
        let mut a = AudioCore::new(&bank, 22050);
        assert!(a.play_event(&SoundEvent::ui(12)).is_none());
        assert_eq!(a.missing, 1);
        a.set_listener(Listener { pos: [0.0; 3], right: [1.0, 0.0, 0.0] });
        let v = a.play_event(&SoundEvent { looped: true, ..SoundEvent::at(10, [100.0, 0.0, 0.0]) });
        assert!(!v.is_none());
        assert!(a.play_event(&SoundEvent::at(11, [0.0, 0.0, 1000.0])).is_none(), "out of range one-shot culled");
        // Turn around: the source is now on the left. update() re-pans it.
        a.set_listener(Listener { pos: [0.0; 3], right: [-1.0, 0.0, 0.0] });
        a.update();
        a.mixer.set_master(1.0);
        let mut out = [0i16; 4];
        a.mix(&mut out);
        assert!(out[0] > 0 && out[1] == 0, "{out:?}");
    }

    #[test]
    fn looping_sources_play_only_in_range_and_only_the_loudest_few() {
        let mut bank = SoundBank::from_samples(&[("hum", &TONE)]);
        bank.set_sound_names(&[(40u16, "hum.raw", false)]);
        let mut a = AudioCore::new(&bank, 22050);
        a.set_listener(Listener { pos: [0.0; 3], right: [1.0, 0.0, 0.0] });
        assert!(!a.loop_start(1, &SoundEvent::at(99, [0.0; 3])), "unknown sound refused");
        // A hum 1000 units away: registered, silent.
        let far = SoundEvent { looped: true, volume: 0.5, ..SoundEvent::at(40, [1000.0, 0.0, 0.0]) };
        assert!(a.loop_start(1, &far));
        a.update();
        assert_eq!(a.loops_active(), (1, 0, 0));
        // Walk up to it: it gets a voice; walk away: it gives it back.
        a.set_listener(Listener { pos: [990.0, 0.0, 0.0], right: [1.0, 0.0, 0.0] });
        a.update();
        assert_eq!(a.loops_active(), (1, 1, 1));
        assert_eq!(a.mixer.active(), 1);
        a.set_listener(Listener { pos: [0.0; 3], right: [1.0, 0.0, 0.0] });
        a.update();
        assert_eq!((a.loops_active(), a.mixer.active()), ((1, 0, 1), 0));
        // Re-registering the same key moves it instead of adding one.
        assert!(a.loop_start(1, &SoundEvent { pos: Some([10.0, 0.0, 0.0]), ..far }));
        a.update();
        assert_eq!(a.loops_active(), (1, 1, 2));
        // Six hums in range: only MAX_LOOP_VOICES play, the nearest ones.
        for k in 2..=6u32 {
            assert!(a.loop_start(k, &SoundEvent { pos: Some([k as f32 * 20.0, 0.0, 0.0]), ..far }));
        }
        a.update();
        assert_eq!(a.loops_active(), (6, MAX_LOOP_VOICES, 5));
        let playing: alloc::vec::Vec<u32> = a.loops.iter().filter(|l| a.mixer.is_playing(l.voice)).map(|l| l.key).collect();
        assert_eq!(playing, [1, 2, 3, 4]);
        // One-shots still find a voice beside them.
        assert!(!a.play_event(&SoundEvent::ui(40)).is_none());
        // Stopping one frees its voice for the next loudest.
        a.loop_stop(1);
        a.update();
        assert_eq!(a.loops_active(), (5, MAX_LOOP_VOICES, 6));
        assert!(a.loops.iter().any(|l| l.key == 5 && a.mixer.is_playing(l.voice)));
        a.loops_stop_all();
        assert_eq!(a.loops_active(), (0, 0, 6));
        assert_eq!(a.mixer.active(), 1, "only the one-shot is left");
        // The table is finite.
        for k in 0..MAX_LOOPS as u32 {
            assert!(a.loop_start(100 + k, &far));
        }
        assert!(!a.loop_start(999, &far));
    }

    #[test]
    fn music_volume_scales_cc7() {
        let d = hmp::tests_support::build(120, &[&[0x80, 0xB2, 0x07, 0x64, 0x80, 0xFF, 0x2F, 0x00]]);
        let song = hmp::Hmp::parse(&d).unwrap().song().unwrap();
        let bank = SoundBank::from_samples(&[]);
        let mut a = AudioCore::new(&bank, 22050);
        a.music_start(song);
        let mut sent = alloc::vec::Vec::new();
        a.set_music_volume(64, |_| {});
        a.music_poll(1000, |m| sent.push(m));
        assert_eq!(sent, [0x0032_07B2]); // 100 * 64 / 127 = 50
    }
}
