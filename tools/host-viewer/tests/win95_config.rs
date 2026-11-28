//! Host tests for the Win95 build's ASCENT.CFG parser (`platform/win95/src/config.rs`, whose
//! Win32 glue is left out under `cfg(test)`).

extern crate alloc;

#[path = "../../../platform/win95/src/config.rs"]
#[allow(dead_code)] // FILE_NAME is for the Win32 glue
mod config;

use config::*;

const HAL: [u8; 16] = [0xE0, 0x3D, 0xE6, 0x84, 0xAA, 0x46, 0xCF, 0x11, 0x81, 0x6F, 0x00, 0x00, 0xC0, 0x20, 0x15, 0x6E];
const RGB: [u8; 16] = [0x60, 0x5C, 0x66, 0xA4, 0x73, 0x26, 0xCF, 0x11, 0xA3, 0x1A, 0x00, 0xAA, 0x00, 0xB9, 0x33, 0x56];
const SB16: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
const VORTEX: [u8; 16] = [0xAA; 16];

#[test]
fn guid_text_round_trip() {
    // IID_IDirect3DHALDevice, in Windows' binary layout.
    assert_eq!(guid_text(&HAL), "{84E63DE0-46AA-11CF-816F-0000C020156E}");
    assert_eq!(parse_guid("{84E63DE0-46AA-11CF-816F-0000C020156E}"), Some(HAL));
    assert_eq!(parse_guid("84e63de0-46aa-11cf-816f-0000c020156e"), Some(HAL));
    for g in [HAL, RGB, SB16, VORTEX, [0; 16]] {
        assert_eq!(parse_guid(&guid_text(&g)), Some(g));
    }
    assert_eq!(parse_guid("{84E63DE0-46AA-11CF-816F}"), None);
    assert_eq!(parse_guid("{84E63DE0-46AA-11CF-816F-0000C020156G}"), None);
}

#[test]
fn missing_file_is_defaults() {
    let (c, notes) = Config::parse("");
    assert_eq!(c, Config::default());
    assert!(notes.is_empty());
    assert_eq!(c.display, Display::Auto);
    assert_eq!((c.width, c.height, c.bits, c.rate), (640, 480, 16, 22050));
    assert_eq!(c.sound, Sound::Default);
    assert_eq!(c.music, Music::Mapper);
    assert!(c.briefings && c.joystick && !c.cockpit && !c.invert_pitch);
    assert_eq!(
        c.summary(),
        "display=auto, resolution=640x480, bits=16, cockpit=0, briefings=1, sound=default, rate=22050, music=mapper, joystick=1, invert_pitch=0, mouse=1"
    );
    let k = c.controls;
    assert!(k.mouse && k.mouse_sensitivity == 8);
    assert_eq!(k.mouse_buttons, [Some(Action::FirePrimary), Some(Action::FireSecondary), Some(Action::Flare)]);
    assert_eq!(k.keys_of(Action::Forward), [b'W', 0]);
    assert_eq!(k.keys_of(Action::FirePrimary), [0x11, 0]);
    assert_eq!(k.keys_of(Action::PitchUp), [0x26, 0x68]);
}

#[test]
fn round_trip() {
    let c = Config {
        display: Display::Device { guid: HAL, name: "Direct3D HAL".into() },
        width: 512,
        height: 384,
        bits: 32,
        cockpit: true,
        briefings: false,
        sound: Sound::DirectSound { guid: SB16, name: "Creative SB16 Wave Out".into() },
        rate: 11025,
        music: Music::Device { index: 1, name: "SB16 MIDI Out (port)".into() },
        joystick: false,
        invert_pitch: true,
        controls: Controls::default(),
        proxy: Some([192, 168, 1, 20]),
    };
    let text = c.to_text();
    assert!(text.contains("\r\nkey_forward=W\r\n"), "{text}");
    assert!(text.contains("\r\nkey_slide_left=A,NUM1\r\n"));
    assert!(text.contains("\r\nkey_slide_up=NUM-\r\n"));
    assert!(text.contains("\r\nmouse_middle=flare\r\n"));
    assert!(text.contains("\r\ndisplay={84E63DE0-46AA-11CF-816F-0000C020156E} Direct3D HAL\r\n"));
    assert!(text.contains("\r\nmusic=1 SB16 MIDI Out (port)\r\n"));
    assert!(text.contains("\r\nproxy=192.168.1.20\r\n"));
    assert!(text.ends_with("\r\n"));
    assert!(!text.replace("\r\n", "").contains('\n'), "CRLF only");
    let (back, notes) = Config::parse(&text);
    assert_eq!(back, c);
    assert!(notes.is_empty(), "{notes:?}");
    // Every other choice round-trips too.
    for (sound, music) in [(Sound::WaveOut, Music::None), (Sound::None, Music::Mapper), (Sound::Default, Music::Mapper)] {
        let c = Config { sound, music, ..Config::default() };
        assert_eq!(Config::parse(&c.to_text()).0, c);
    }
    assert_eq!(Config::parse(&Config::default().to_text()).0, Config::default());
}

#[test]
fn hand_edited_lf_spaces_case_comments_unknown_keys() {
    let text = "# my settings\n[ascent]\n  Display = AUTO \nRESOLUTION=320 x 200\nmouse_look=1\nfuture_key = whatever\n; comment\nsound=WaveOut\njoystick=no\ncockpit=yes\n";
    let (c, notes) = Config::parse(text);
    assert!(notes.is_empty(), "unknown keys are ignored silently: {notes:?}");
    assert_eq!(c.display, Display::Auto);
    assert_eq!((c.width, c.height), (320, 200));
    assert_eq!(c.sound, Sound::WaveOut);
    assert!(!c.joystick && c.cockpit);
}

#[test]
fn bad_values_keep_defaults_with_notes() {
    let (c, notes) = Config::parse("resolution=huge\nbits=24\nrate=48000\ndisplay={nonsense} X\nmusic=synth\ncockpit=maybe\nno equals sign here\nkey_forward=NUM11\nmouse_left=warp\nmouse_sensitivity=40\nkey_fire_primary=A,B,C\n");
    assert_eq!(c, Config::default());
    assert_eq!(notes.len(), 11, "{notes:?}");
}

#[test]
fn key_bindings_parse_and_round_trip() {
    let text = "key_fire_primary = ctrl\nKEY_FORWARD=num8, w\nkey_bomb=none\nkey_flare=F,f11\nmouse=0\nmouse_sensitivity=12\nmouse_right=none\nmouse_middle=slide_up\nkey_slide_up=num-\nkey_turn_left=[\n";
    let (c, notes) = Config::parse(text);
    assert!(notes.is_empty(), "{notes:?}");
    let k = &c.controls;
    assert_eq!(k.keys_of(Action::FirePrimary), [0x11, 0]);
    assert_eq!(k.keys_of(Action::Forward), [0x68, b'W']);
    assert_eq!(k.keys_of(Action::Bomb), [0, 0]);
    assert_eq!(k.keys_of(Action::Flare), [b'F', 0x7A]);
    assert_eq!(k.keys_of(Action::SlideUp), [0x6D, 0]);
    assert_eq!(k.keys_of(Action::TurnLeft), [0xDB, 0]);
    assert_eq!(k.keys_of(Action::Reverse), [b'S', 0], "unmentioned actions keep their defaults");
    assert!(!k.mouse && k.mouse_sensitivity == 12);
    assert_eq!(k.mouse_buttons, [Some(Action::FirePrimary), None, Some(Action::SlideUp)]);
    let (back, notes) = Config::parse(&c.to_text());
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(back, c);
    // Every key name round-trips through its text.
    for vk in 1..=255u8 {
        if let Some(name) = key_name(vk) {
            assert_eq!(parse_key(&name), Some(vk), "{name}");
        }
    }
    assert_eq!(parse_key("F13"), None);
    assert_eq!(parse_key("escape"), None, "Esc is not bindable");
}

#[test]
fn display_lookup() {
    let devs = [(HAL, "Direct3D HAL"), (RGB, "RGB Emulation")];
    let auto = Config::default();
    assert_eq!(auto.find_display(&devs), (None, None));
    let hal = Config { display: Display::Device { guid: HAL, name: "Direct3D HAL".into() }, ..Config::default() };
    assert_eq!(hal.find_display(&devs), (Some(0), None));
    let rgb = Config { display: Display::Device { guid: RGB, name: "RGB Emulation".into() }, ..Config::default() };
    assert_eq!(rgb.find_display(&devs[1..]), (Some(0), None));
    // A machine without the HAL (the NV1 board moved to another box): automatic, with a note.
    let (i, note) = hal.find_display(&devs[1..]);
    assert_eq!(i, None);
    assert!(note.unwrap().contains("not on this machine"));
    // Same name, different GUID: found by name.
    let other = Config { display: Display::Device { guid: [7; 16], name: "rgb emulation".into() }, ..Config::default() };
    let (i, note) = other.find_display(&devs);
    assert_eq!(i, Some(1));
    assert!(note.is_some());
}

#[test]
fn sound_lookup_survives_card_swaps() {
    // DirectSoundEnumerate order: the primary device (no GUID) first.
    let sb_box = [(None, "Primary Sound Driver"), (Some(SB16), "Creative SB16 Wave Out")];
    let vortex_box = [(None, "Primary Sound Driver"), (Some(VORTEX), "Aureal Vortex")];
    let sb = Config { sound: Sound::DirectSound { guid: SB16, name: "Creative SB16 Wave Out".into() }, ..Config::default() };
    assert_eq!(sb.find_sound(&sb_box), (SoundChoice::DirectSound(1), None));
    // The SB16 was swapped for a Vortex: Windows' default, with a note for RESULT.TXT.
    let (choice, note) = sb.find_sound(&vortex_box);
    assert_eq!(choice, SoundChoice::Default);
    assert!(note.unwrap().contains("Creative SB16 Wave Out"));
    // Driver re-installed: new GUID, same name.
    let reinstalled = [(None, "Primary Sound Driver"), (Some(VORTEX), "Aureal Vortex"), (Some([9; 16]), "Creative SB16 Wave Out")];
    let (choice, note) = sb.find_sound(&reinstalled);
    assert_eq!(choice, SoundChoice::DirectSound(2));
    assert!(note.is_some());
    // The primary entry never matches by name (it has no GUID to pass).
    let primary = Config { sound: Sound::DirectSound { guid: [3; 16], name: "Primary Sound Driver".into() }, ..Config::default() };
    assert_eq!(primary.find_sound(&sb_box).0, SoundChoice::Default);
    for (s, want) in [(Sound::Default, SoundChoice::Default), (Sound::WaveOut, SoundChoice::WaveOut), (Sound::None, SoundChoice::None)] {
        assert_eq!(Config { sound: s, ..Config::default() }.find_sound(&[]), (want, None));
    }
}

#[test]
fn music_lookup() {
    let midi = ["SB16 MIDI Out (port)", "Creative Music Synth (FM)"];
    let fm = Config { music: Music::Device { index: 1, name: "Creative Music Synth (FM)".into() }, ..Config::default() };
    assert_eq!(fm.find_music(&midi), (MusicChoice::Device(1), None));
    // Another card added in front of it: found by name at its new index.
    let moved = ["Vortex MIDI (port)", "SB16 MIDI Out (port)", "Creative Music Synth (FM)"];
    let (choice, note) = fm.find_music(&moved);
    assert_eq!(choice, MusicChoice::Device(2));
    assert!(note.is_some());
    // Gone: the MIDI mapper.
    let (choice, note) = fm.find_music(&["Vortex MIDI (port)"]);
    assert_eq!(choice, MusicChoice::Mapper);
    assert!(note.unwrap().contains("MIDI mapper"));
    // A hand-written index without a name is taken as is when it exists.
    let (c, _) = Config::parse("music=0\n");
    assert_eq!(c.find_music(&midi), (MusicChoice::Device(0), None));
    assert_eq!(c.find_music(&[]).0, MusicChoice::Mapper);
    assert_eq!(Config { music: Music::None, ..Config::default() }.find_music(&midi), (MusicChoice::None, None));
}

#[test]
fn proxy_address() {
    assert_eq!(parse_ipv4("10.0.0.255"), Some([10, 0, 0, 255]));
    for bad in ["", "10.0.0", "10.0.0.256", "10.0.0.1.2", "a.b.c.d", "10..0.1", "1234.0.0.1"] {
        assert_eq!(parse_ipv4(bad), None, "{bad}");
    }
    let (c, notes) = Config::parse("proxy=192.168.1.8\r\n");
    assert_eq!(c.proxy, Some([192, 168, 1, 8]));
    assert!(notes.is_empty());
    let (c, notes) = Config::parse("proxy=nowhere\r\n");
    assert_eq!(c.proxy, None);
    assert_eq!(notes.len(), 1);
    // No proxy found yet: no line at all.
    assert!(!Config::default().to_text().contains("proxy="));
}
