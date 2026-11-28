# ascent-audio

Descent 1 audio for Ascent (Track B). Two halves:

- **`crates/ascent-audio`** (this crate, `no_std` + `alloc`, host-testable): PIG sound
  bank (shareware ADPCM decoded once at load), integer software mixer, Descent's 3D
  falloff/pan, HMP music parser and sequencer, `descent.sng`.
- **`platform/win95/src/audio.rs`**: the Win95 backend `Audio` (DirectSound streaming
  buffer, waveOut fallback, MIDI out through winmm, one high-priority audio thread).

## API for the game (Track A, `play.rs`)

```rust
use crate::audio::{Audio, AudioConfig};
use ascent_audio::{Listener, SoundEvent, SongId};

// Once, after the window exists. hog/pig: the &'static mapped DESCENT.HOG / DESCENT.PIG
// bytes (the same mappings the renderer uses). Never fails for lack of a sound card
// (audio.backend == "none" then); Err only for unreadable game data.
let audio = Audio::new(hwnd, hog_bytes, pig_bytes, AudioConfig::from_cmdline(&cmdline))?;
for line in &audio.report { log!("{line}"); }

// Level start: level 1.. (negative = secret level). Loops until changed or stopped.
audio.music(level);                       // or audio.music_song(SongId::Briefing / Title / EndLevel / ...)

// Every frame, after Game::step:
let (cam, _seg) = game.camera();
audio.set_listener(Listener { pos: [cam.pos.x, cam.pos.y, cam.pos.z],
                              right: [cam.orient.r.x, cam.orient.r.y, cam.orient.r.z] });
for ev in game.drain_events() {
    if let Event::Sound { id, pos, volume } = ev {          // ascent_engine::api::Event
        if id >= 0 {
            audio.play_event(&SoundEvent { sound: id as u16, pos: pos.map(|p| [p.x, p.y, p.z]), volume,
                                           max_distance: ascent_audio::DEFAULT_MAX_DISTANCE, looped: false });
        }
    }
}
audio.update();                           // re-places every positional voice for the new listener

// Looping sounds attached to objects (robot hums, the afterburner):
let v = audio.play_event(&SoundEvent { looped: true, ..SoundEvent::at(sound, obj_pos) });
audio.set_voice_pos(v, obj_pos_now);      // each frame while it lives
audio.stop(v);                            // stale handles are ignored: no need to track lifetimes

audio.stop_music();
audio.set_music_volume(0..=127);  audio.set_sfx_volume(0.0..=1.0 /* default 0.5 */);
audio.shutdown();                         // on exit: stops the thread, closes DirectSound/waveOut/MIDI
```

- `SoundEvent::sound` is a **Descent sound number** (`sounds.h`, 0..250: 10 laser fired,
  11 big explosion, ...), remapped to a PIG sound through the HAM `Sounds[]` table
  (registered) or `bitmaps.tbl` `$SOUND` lines (shareware). Unmapped numbers are counted
  in `AudioCore::missing` and ignored. `volume` is Descent's `max_volume` (1.0 = `F1_0`).
- `SoundEvent::ui(n)` (centred cockpit sound) and `SoundEvent::at(n, pos)` are shorthands.
- 3D: Descent's rule. Heard up to `1.25 * max_distance`, volume `max_volume - d / (1.25 *
  max_distance)`, pan `(dot(right, dir) + 1) / 2`. `d` is the straight-line distance; if
  the engine has Descent's segment-path distance, call
  `ascent_audio::spatial::locate_with_distance` itself and play with a fixed pan via
  `AudioCore`.
- Threading: all `Audio` methods take `&self` and lock a CRITICAL_SECTION shared with the
  audio thread; each call is microseconds. The thread mixes in 20 ms+ slices keeping
  ~100 ms queued.
- Command-line options read by `AudioConfig::from_cmdline`: `/rate:11025` (half the mix
  cost, Descent's native rate), `/wave` (skip DirectSound), `/nomusic`.

`Event::Sound { id: i16, pos: Option<Vec3>, volume }` in `ascent_engine::api` already
carries everything a one-shot needs. For looping object-linked sounds (robot hums, the
afterburner) a `looped: bool` plus an object handle would let `play.rs` keep the voice
following the object with `set_voice_pos`.

## Mixer

- `MAX_VOICES = 8`. Voices are 8-bit unsigned mono 11025 Hz; output is interleaved
  16-bit stereo at 22050 Hz (default) or 11025 Hz.
- No float, no multiply, no allocation in the mix: each voice has a 256-entry
  (left, right) i16 table for `(sample - 128) * gain * master`, rebuilt only when its gain
  changes; at 22050 Hz each source sample is looked up once and written to two frames.
- Pan law (DXX): the near channel at full gain, the far one fades linearly.
- Voice stealing: the quietest non-looping voice (ties: oldest). Looping voices are never
  stolen; with all 8 looping a new sound is dropped (`Voice::NONE`).

Measured cost (`ASCENT95 /audiotest`, emulated P166 in 86Box, Win95 OSR2 + DX5, SB16;
timings include ~7 us per QueryPerformanceCounter call):

| rate | 8 voices looping (worst case) | whole test (~1 voice average) |
|---|---|---|
| 22050 Hz (default) | 17.1 ms CPU per s of audio (1.7 %), 380 us per 490-frame fill | 6.4 ms/s (0.6 %) |
| 11025 Hz (`/rate:11025`) | 27.1 ms/s (2.7 %), 570 us per 232-frame fill | 5.8 ms/s (0.6 %) |

11025 Hz is not cheaper: 22050 Hz takes the 2x path (one table lookup per *source*
sample written to two frames), while 11025 goes through the generic phase-step loop.
An earlier multiply-per-sample mixer cost 10.1 % (22050, 8 voices); the table mixer is 6x
cheaper. Decision: 22050 Hz stays the default; `/rate:11025` exists if a real P166 says otherwise.

### Start-up (`Audio::new`)

QPC checkpoints go into `audio.report` (`init N ms: hog .. bank .. songs .. dsound-open ..
prime+play .. midi-open .. thread`). Emulated P166, Win95 OSR2 + DX5, SB16, DirectSound:

| step | registered | shareware | what it is |
|---|---|---|---|
| hog | 635 ms | 289 ms | `Hog::parse` first touch of the memory-mapped HOG. `/play` passes the HOG it already parsed, so this is ~0 there. |
| bank | 62 ms | 94 ms | `Pig::parse` + the sound table. Shareware ADPCM is **not** decoded here any more (that was 459 ms): the audio thread decodes 16 KB per pass (~35 passes), and a sound played before its turn is decoded on demand (`decoded_on_demand` in the stats). |
| dsound-open | 413 ms | 329 ms | 230-270 ms `LoadLibrary(DSOUND.DLL)`, 65-105 ms `DirectSoundCreate`, ~10 ms cooperative level + primary format, 1 ms secondary buffer. Fixed cost of the DirectX runtime. |
| prime+play, midi-open, thread, songs | < 25 ms | | |

Total 1141 ms registered / 736 ms shareware in `/audiotest`; in `/play` expect roughly
`dsound-open + 100 ms`. The 1261 KB (registered) of memory-mapped sample data is paged
in by the audio thread, 64 KB per pass, so the first play of a sound does not fault in
the mixer (done by pass ~20, ~100 ms).

## Formats implemented

- **Shareware sounds** (`adpcm.rs`): 4-bit IMA-style ADPCM, low nibble first, `data_length
  = (length + 1) / 2`. All 70 shareware sounds decode to their stated length; hashes
  match an independent transliteration of Parallax's `snddecom.c`.
- **HMP** (`hmp.rs`): header, track layout, HMI var-length deltas, loop controllers 110/111
  and the HMI-private controllers 108..111 (data bytes >= 0x80, never sent to a synth) are
  documented in the module. All 27 registered and 8 shareware songs parse; test vector:
  registered `game01.hmp` = 13 tracks, 120 ticks/s, 15037 events, end tick 23939 (199 s),
  loop start tick 12, first event `C3 50` (channel 4 program 80).
- **Songs** (`songs.rs`): `descent.sng` (title, briefing, end level, end game, credits,
  then levels; `(level - 1) % n`); shareware falls back to DXX's default list
  (`game0.hmp`..`game4.hmp`).

## Tests

`cargo test -p ascent-audio` (unit tests + `tests/real_data.rs` against `gamedata/`
and the shareware data in `reference/shareware/...` or `$ASCENT_SHAREWARE_DIR`; skipped
when absent).
