//! Checks against the real game data. Skipped (with a note) when the data is absent:
//! registered v1.5 in `gamedata/`, shareware in `reference/shareware/.../d1shar/` (the
//! d1x-rebirth package) or the directory named by `ASCENT_SHAREWARE_DIR`.

use std::path::{Path, PathBuf};

use ascent_audio::hmp::{Hmp, Player};
use ascent_audio::{load_bank, load_song, AudioCore, SongId, SongList, SoundBank, SoundEvent};
use ascent_formats::hog::Hog;
use ascent_formats::pig::Pig;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn load(dir: &Path) -> Option<(Vec<u8>, Vec<u8>)> {
    let read = |n: &str| std::fs::read(dir.join(n)).or_else(|_| std::fs::read(dir.join(n.to_ascii_lowercase()))).ok();
    Some((read("DESCENT.HOG")?, read("DESCENT.PIG")?))
}

fn registered() -> Option<(Vec<u8>, Vec<u8>)> {
    let d = load(&root().join("gamedata"));
    if d.is_none() {
        eprintln!("registered data not found in gamedata/: skipping");
    }
    d
}

fn shareware() -> Option<(Vec<u8>, Vec<u8>)> {
    let dir = std::env::var_os("ASCENT_SHAREWARE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root().join("reference/shareware/rpm/usr/share/d1x/d1shar"));
    let d = load(&dir);
    if d.is_none() {
        eprintln!("shareware data not found in {}: skipping", dir.display());
    }
    d
}

fn fnv(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &x| (h ^ u64::from(x)).wrapping_mul(0x100_0000_01b3))
}

#[test]
fn shareware_sounds_decode_to_their_stated_length() {
    let Some((_, pig_bytes)) = shareware() else { return };
    let pig = Pig::parse(&pig_bytes).unwrap();
    assert!(pig.is_shareware());
    assert_eq!(pig.sounds.len(), 70);
    let (bank, bad) = SoundBank::from_pig(&pig).unwrap();
    assert_eq!(bad, [], "every shareware sound decodes to its header length");
    assert_eq!(bank.pending(), 70, "decoding is deferred");
    // Background decoding in 16 KB slices, as the audio thread does it.
    let mut passes = 0;
    while !bank.decode_some(16 * 1024) {
        passes += 1;
    }
    eprintln!("shareware bank: {} KB decoded in {} slices of 16 KB", bank.bytes() / 1024, passes + 1);
    assert_eq!(bank.pending(), 0);
    let mut odd = 0;
    for (i, h) in pig.sounds.iter().enumerate() {
        assert!(h.is_compressed(), "{}", h.name());
        assert_eq!(h.data_length, h.length.div_ceil(2), "{}", h.name());
        assert_eq!(bank.samples(i).len(), h.length as usize);
        odd += (h.length % 2) as usize;
    }
    assert_eq!(odd, 35);
    // Hashes from an independent Python transliteration of Parallax's snddecom.c
    // (2 * data_length samples, i.e. including the odd-length padding sample).
    for (name, len, hash) in [
        ("laser03", 3652, 0x93a5_685f_8b52_2dd5u64),
        ("explode1", 14598, 0xced0_b78d_cca5_ab03),
        ("laser01", 6528, 0x836f_52af_5635_f536),
    ] {
        let i = bank.find(name).unwrap();
        let full = ascent_audio::adpcm::decompress(pig.sound_stored(i).unwrap());
        assert_eq!(full.len(), len, "{name}");
        assert_eq!(fnv(&full), hash, "{name}");
        assert_eq!(bank.samples(i), &full[..pig.sounds[i].length as usize]);
    }
}

#[test]
fn sound_numbers_registered_and_shareware_agree() {
    let (Some((rh, rp)), Some((sh, sp))) = (registered(), shareware()) else { return };
    let (rhog, shog) = (Hog::parse(&rh).unwrap(), Hog::parse(&sh).unwrap());
    let reg = load_bank(&rp, &rhog).unwrap();
    let sw = load_bank(&sp, &shog).unwrap();
    let (mut both, mut reg_only, mut differ) = (0, 0, 0);
    for n in 0..ascent_audio::bank::MAX_SOUNDS {
        match (reg.by_number(n), sw.by_number(n)) {
            (Some(r), Some(s)) => {
                if !reg.name(r).eq_ignore_ascii_case(sw.name(s)) {
                    // The shareware table substitutes a few sounds (e.g. 82 extra life
                    // -> power03, as written in its bitmaps.tbl).
                    eprintln!("sound {n}: registered {} vs shareware {}", reg.name(r), sw.name(s));
                    differ += 1;
                }
                // Some shareware recordings are shorter edits of the registered ones.
                if reg.samples(r).len() != sw.samples(s).len() {
                    eprintln!("sound {n} {}: {} registered vs {} shareware samples", reg.name(r), reg.samples(r).len(), sw.samples(s).len());
                }
                both += 1;
            }
            (Some(_), None) => reg_only += 1,
            (None, Some(s)) => panic!("sound {n} ({}) only in shareware", sw.name(s)),
            (None, None) => {}
        }
    }
    eprintln!("sound numbers: {both} in both, {reg_only} registered-only");
    assert!(both >= 60, "{both}");
    assert!(differ <= both / 10, "{differ} of {both} differ");
    // SOUND_LASER_FIRED (10) and SOUND_BADASS_EXPLOSION (11).
    assert_eq!(reg.name(reg.by_number(10).unwrap()), "laser03");
    assert_eq!(reg.name(reg.by_number(11).unwrap()), "explode1");
}

#[test]
fn registered_sounds_are_raw() {
    let Some((hog, pig_bytes)) = registered() else { return };
    let hog = Hog::parse(&hog).unwrap();
    let pig = Pig::parse(&pig_bytes).unwrap();
    assert!(pig.sounds.iter().all(|s| !s.is_compressed()));
    let bank = load_bank(&pig_bytes, &hog).unwrap();
    assert_eq!(bank.len(), pig.sounds.len());
    let mapped = (0..250).filter(|&n| bank.by_number(n).is_some()).count();
    eprintln!("registered: {} PIG sounds, {} sound numbers mapped", bank.len(), mapped);
    // Mix one second of a few sounds through the core: no panic, audible output.
    let mut a = AudioCore::new(&bank, 22050);
    for n in [10u16, 11, 13] {
        a.play_event(&SoundEvent::ui(n));
    }
    let mut out = vec![0i16; 2 * 22050];
    a.mix(&mut out);
    let peak = out.iter().map(|s| s.unsigned_abs()).max().unwrap();
    assert!(peak > 4000, "peak {peak}");
}

/// Every song: parses, has events on several channels, plausible length, plays
/// through two loop passes with every note-on matched by a note-off per pass.
fn check_hog_songs(label: &str, hog_bytes: &[u8]) -> Vec<(String, usize, usize, u32, u32, Option<u32>)> {
    let hog = Hog::parse(hog_bytes).unwrap();
    let mut rows = Vec::new();
    for e in hog.entries().iter().filter(|e| e.name().to_ascii_lowercase().ends_with(".hmp")) {
        let name = e.name().to_ascii_lowercase();
        let data = hog.get(&name).unwrap();
        let hmp = Hmp::parse(data).unwrap_or_else(|err| panic!("{label} {name}: {err}"));
        let song = hmp.song().unwrap_or_else(|err| panic!("{label} {name}: {err}"));
        assert!(song.events.len() > 100, "{name}");
        let secs = song.duration_ms() / 1000;
        assert!((10..=600).contains(&secs), "{label} {name}: {secs} s");
        let channels: std::collections::BTreeSet<u8> = song.events.iter().map(|e| e.status & 15).collect();
        assert!(channels.len() >= 2, "{name}");
        // Notes balance within the first pass.
        let mut on = [[0i32; 128]; 16];
        for ev in song.first_pass() {
            let (ch, kind) = (usize::from(ev.status & 15), ev.status & 0xF0);
            match kind {
                0x90 if ev.data2 > 0 => on[ch][usize::from(ev.data1)] += 1,
                0x80 | 0x90 => on[ch][usize::from(ev.data1)] -= 1,
                _ => {}
            }
        }
        let hanging: i32 = on.iter().flatten().filter(|&&c| c > 0).sum();
        assert!(hanging <= 4, "{label} {name}: {hanging} notes left on");
        // Two passes through the player.
        let mut p = Player::new(true);
        let end_us = 2 * song.duration_ms() * 1000 + 1_000_000;
        let mut t = 0;
        let mut sent = 0usize;
        while t < end_us {
            t += 10_000;
            sent += p.poll(&song, t, |_| {});
        }
        assert!(p.passes >= 1, "{name} looped");
        assert!(sent > song.events.len(), "{name}");
        let loop_start = song.events.iter().find(|e| e.is_controller(ascent_audio::hmp::CC_LOOP_START)).map(|e| e.tick);
        rows.push((name, hmp.tracks.len(), song.events.len(), hmp.ticks_per_second, song.end_tick, loop_start));
    }
    for r in &rows {
        eprintln!("{label} {:<13} tracks {:>2} events {:>5} tps {:>3} end {:>6} ({:>3} s) loop {:?}", r.0, r.1, r.2, r.3, r.4, r.4 / r.3, r.5);
    }
    rows
}

#[test]
fn registered_hmp_songs() {
    let Some((hog, _)) = registered() else { return };
    let rows = check_hog_songs("registered", &hog);
    assert_eq!(rows.len(), 27);
    let h = Hog::parse(&hog).unwrap();
    let songs = SongList::from_hog(&h);
    assert_eq!(songs.file(SongId::Title), Some("descent.hmp"));
    assert_eq!(songs.file(SongId::Level(1)), Some("game01.hmp"));
    assert_eq!(songs.file(SongId::Level(23)), Some("game01.hmp"));
    // Test vector: game01.hmp (level 1).
    let g = rows.iter().find(|r| r.0 == "game01.hmp").unwrap();
    let song = load_song(&h, "game01.hmp").unwrap();
    use ascent_audio::MidiEvent as E;
    assert_eq!((g.1, g.3), (13, 120), "tracks, ticks per second");
    assert_eq!((song.events.len(), song.end_tick, song.loop_tick), (15037, 23939, 12));
    assert_eq!(
        song.events[..4],
        [
            E { tick: 0, status: 0xC3, data1: 80, data2: 0 },  // ch 4 program 80
            E { tick: 0, status: 0xB3, data1: 10, data2: 23 }, // ch 4 pan
            E { tick: 0, status: 0xB3, data1: 7, data2: 127 }, // ch 4 volume
            E { tick: 0, status: 0xC4, data1: 51, data2: 0 },
        ]
    );
    // descent.hmp (title) uses HMI-private controller data bytes >= 0x80.
    let title = load_song(&h, "descent.hmp").unwrap();
    assert!(title.events.iter().any(|e| e.is_hmi_private() && (e.data2 & 0x80) != 0));
}

#[test]
fn shareware_hmp_songs() {
    let Some((hog, _)) = shareware() else { return };
    let rows = check_hog_songs("shareware", &hog);
    assert_eq!(rows.len(), 8);
    let songs = SongList::from_hog(&Hog::parse(&hog).unwrap());
    assert_eq!(songs.file(SongId::Level(1)), Some("game0.hmp"));
    assert_eq!(songs.levels.len(), 5);
}
