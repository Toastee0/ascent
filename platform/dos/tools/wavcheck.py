"""Checks the emulator's recording of `ASCENT.EXE /AUDIOTEST` (86Box automation
`audio start DIR`, see emu/run-in-86box.ps1 -AudioDir).

The test's schedule, from its first sound effect at t0:
  t0 + 0..3 s   six effects (digital, main.wav)
  t0 + 4..8 s   one looped sound: hard left 0.5 s, swept over 3 s, hard right 0.5 s (main.wav)
  t0 + 9..24 s  the title song (OPL: music.wav; an MPU goes to midi.wav if any)

Checks: main.wav is not silent; the sweep starts left-heavy and ends right-heavy;
music.wav carries sound during the song. Prints RESULT: n/n.
Usage: python -I wavcheck.py DIR [--nomusic]
"""
import math
import struct
import sys
import wave


def load(path):
    with wave.open(path, "rb") as w:
        n, ch, rate, width = w.getnframes(), w.getnchannels(), w.getframerate(), w.getsampwidth()
        raw = w.readframes(n)
    if width != 2:
        raise SystemExit(f"{path}: {width}-byte samples, expected 16-bit")
    s = struct.unpack("<%dh" % (len(raw) // 2), raw)
    if ch == 1:
        return rate, list(s), list(s)
    return rate, list(s[0::2]), list(s[1::2])


def rms(x):
    return math.sqrt(sum(v * v for v in x) / max(1, len(x)))


def db(v):
    return 20 * math.log10(max(v, 1e-9) / 32768.0)


def main():
    d = sys.argv[1]
    nomusic = "--nomusic" in sys.argv
    checks = []
    rate, l, r = load(f"{d}/main.wav")
    thr = 300
    start = next((i for i in range(len(l)) if abs(l[i]) > thr or abs(r[i]) > thr), None)
    checks.append(("main.wav has sound", start is not None, f"{len(l) / rate:.1f} s at {rate} Hz"))
    if start is not None:
        t0 = start / rate
        seg = lambda a, b, x: x[int(start + a * rate):int(start + b * rate)]
        fx = max(rms(seg(0, 3, l)), rms(seg(0, 3, r)))
        checks.append(("effects audible (t0..t0+3 s)", db(fx) > -40, f"t0 = {t0:.2f} s into the recording, {db(fx):.1f} dBFS"))
        el, er = rms(seg(4.1, 4.4, l)), rms(seg(4.1, 4.4, r))
        ll, lr = rms(seg(7.6, 7.9, l)), rms(seg(7.6, 7.9, r))
        checks.append(("sweep starts on the left", el > 10 * max(er, 1), f"L {db(el):.1f} dB, R {db(er):.1f} dB"))
        checks.append(("sweep ends on the right", lr > 10 * max(ll, 1), f"L {db(ll):.1f} dB, R {db(lr):.1f} dB"))
        mid_l, mid_r = rms(seg(5.8, 6.2, l)), rms(seg(5.8, 6.2, r))
        checks.append(("sweep passes the centre", min(mid_l, mid_r) > 0.3 * max(mid_l, mid_r), f"L {db(mid_l):.1f} dB, R {db(mid_r):.1f} dB"))
        if not nomusic:
            mrate, ml, mr = load(f"{d}/music.wav")
            a, b = int((t0 + 9.5) * mrate), int((t0 + 23.5) * mrate)
            m = max(rms(ml[a:b]), rms(mr[a:b]))
            before = max(rms(ml[int((t0 + 1) * mrate):int((t0 + 8) * mrate)]), 1)
            checks.append(("music.wav plays the song (t0+9.5..23.5 s)", db(m) > -45 and m > 4 * before, f"{db(m):.1f} dBFS, before the song {db(before):.1f} dBFS"))
    for i, (what, ok, det) in enumerate(checks, 1):
        print(f"[{i}] {what}: {'OK' if ok else 'FAIL'} - {det}")
    n = sum(1 for c in checks if c[1])
    print(f"RESULT: {n}/{len(checks)} checks passed")
    return 0 if n == len(checks) else 1


if __name__ == "__main__":
    sys.exit(main())
