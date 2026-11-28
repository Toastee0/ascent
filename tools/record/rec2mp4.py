"""Stitches a `.rec` recording (recsink.py / platform/win95/src/record.rs) into an MP4.

usage: python -I tools/record/rec2mp4.py IN.rec OUT.mp4 [options]
  --fps N          output frame rate (default 60; each recorded frame is held until the next)
  --scale N        integer upscale, nearest neighbour (default 4: 320x240 -> 1280x960)
  --skip SECS      drop the first SECS seconds (menus) (default 0)
  --end SECS       stop at SECS seconds of recording time
  --audio-delay MS shift the sound later (+) or earlier (-) by MS (default 0)
  --no-audio       picture only
  --ffmpeg PATH    the ffmpeg executable (default: ffmpeg on PATH)
  --info           only print what the recording holds

Timing is the recording's own: every frame and sound block carries the time it was made on
the test machine, so dropped frames show as held frames, never as a faster video.
"""
import os
import shutil
import struct
import subprocess
import sys
import tempfile


def parse(path):
    """Yields ('P', rgb768) | ('F', t_us, w, h, bpp, masks, pixels) | ('A', t_us, rate, pcm)."""
    with open(path, "rb") as f:
        head = f.readline()
        if head.rstrip(b"\r\n") != b"ASCREC1":
            raise SystemExit(f"{path}: not an ASCREC1 stream (starts with {head[:16]!r})")
        while True:
            tag = f.read(1)
            if not tag:
                return
            if tag == b"P":
                yield ("P", f.read(768))
            elif tag == b"F":
                hdr = f.read(24)
                if len(hdr) < 24:
                    return
                t, w, h, bpp, _p0, _p1, _p2, rm, gm, bm = struct.unpack("<IHHBBBBIII", hdr)
                n = w * h * (bpp // 8)
                px = f.read(n)
                if len(px) < n:
                    return
                yield ("F", t, w, h, bpp, (rm, gm, bm), px)
            elif tag == b"A":
                hdr = f.read(12)
                if len(hdr) < 12:
                    return
                t, rate, n = struct.unpack("<III", hdr)
                pcm = f.read(n)
                if len(pcm) < n:
                    return
                yield ("A", t, rate, pcm)
            else:
                raise SystemExit(f"{path}: bad record tag {tag!r} at offset {f.tell() - 1}")


def translate_tables(pal):
    """Per-channel 256-byte translation tables for an 8-bit frame -> planar G, B, R."""
    return [bytes(pal[i * 3 + c] for i in range(256)) for c in (1, 2, 0)]


def main(argv):
    if len(argv) < 1:
        print(__doc__)
        return 2
    opts = {"fps": 60, "scale": 4, "skip": 0.0, "end": None, "audio_delay": 0.0, "audio": True, "ffmpeg": "ffmpeg", "info": False}
    args = []
    i = 0
    while i < len(argv):
        a = argv[i]
        if a == "--fps":
            opts["fps"] = int(argv[i + 1]); i += 1
        elif a == "--scale":
            opts["scale"] = int(argv[i + 1]); i += 1
        elif a == "--skip":
            opts["skip"] = float(argv[i + 1]); i += 1
        elif a == "--end":
            opts["end"] = float(argv[i + 1]); i += 1
        elif a == "--audio-delay":
            opts["audio_delay"] = float(argv[i + 1]); i += 1
        elif a == "--no-audio":
            opts["audio"] = False
        elif a == "--ffmpeg":
            opts["ffmpeg"] = argv[i + 1]; i += 1
        elif a == "--info":
            opts["info"] = True
        else:
            args.append(a)
        i += 1
    src = args[0]
    out = args[1] if len(args) > 1 else os.path.splitext(src)[0] + ".mp4"

    # ---- pass 1: what is in there
    frames = 0
    first_t = None
    last_t = 0
    size = None
    bpp = None
    pal_changes = 0
    audio_bytes = 0
    rate = None
    gaps = []
    prev = None
    for rec in parse(src):
        if rec[0] == "F":
            frames += 1
            t = rec[1]
            if first_t is None:
                first_t = t
            if prev is not None:
                gaps.append(t - prev)
            prev = t
            last_t = max(last_t, t)
            size = (rec[2], rec[3])
            bpp = rec[4]
        elif rec[0] == "P":
            pal_changes += 1
        elif rec[0] == "A":
            audio_bytes += len(rec[3])
            rate = rec[2]
            last_t = max(last_t, rec[1])
    if frames == 0:
        raise SystemExit(f"{src}: no frames")
    secs = (last_t - first_t) / 1e6
    gaps.sort()
    med = gaps[len(gaps) // 2] / 1000 if gaps else 0
    worst = gaps[-1] / 1000 if gaps else 0
    print(f"{src}: {frames} frames of {size[0]}x{size[1]}x{bpp} over {secs:.1f} s = {frames / max(secs, 1e-3):.1f} fps "
          f"(frame gap median {med:.0f} ms, worst {worst:.0f} ms); {pal_changes} palette changes; "
          f"{audio_bytes / 4 / rate if rate else 0:.1f} s of sound at {rate} Hz" if rate else
          f"{src}: {frames} frames of {size[0]}x{size[1]}x{bpp} over {secs:.1f} s; no sound")
    if opts["info"]:
        return 0

    ffmpeg = opts["ffmpeg"]
    if shutil.which(ffmpeg) is None and not os.path.exists(ffmpeg):
        raise SystemExit(f"ffmpeg not found ({ffmpeg}); pass --ffmpeg PATH")

    # ---- pass 2: the sound, placed by its time stamps (silence for gaps, overlaps dropped)
    tmpdir = tempfile.mkdtemp(prefix="rec2mp4-")
    pcm_path = os.path.join(tmpdir, "audio.pcm")
    skip_us = int(opts["skip"] * 1e6)
    t_origin = first_t + skip_us
    have_audio = opts["audio"] and rate is not None and audio_bytes > 0
    if have_audio:
        delay_us = int(opts["audio_delay"] * 1000)
        written = 0  # frames (stereo samples) written
        with open(pcm_path, "wb") as pf:
            for rec in parse(src):
                if rec[0] != "A":
                    continue
                t = rec[1] + delay_us - t_origin
                pcm = rec[3]
                n = len(pcm) // 4
                if t < 0:
                    # Starts before the video: keep the tail that overlaps.
                    cut = min(n, int(-t * rate / 1e6))
                    pcm = pcm[cut * 4:]
                    n -= cut
                    t = 0
                    if n <= 0:
                        continue
                want = int(t * rate / 1e6)
                if want > written + rate // 50:   # a gap over 20 ms: silence
                    pf.write(b"\0" * ((want - written) * 4))
                    written = want
                elif want < written - rate // 50:  # overlapping by over 20 ms: trim
                    cut = min(n, written - want)
                    pcm = pcm[cut * 4:]
                    n -= cut
                pf.write(pcm)
                written += n

    # ---- pass 3: the picture at a constant frame rate, each frame held until the next
    w, h = size
    fps = opts["fps"]
    scale = opts["scale"]
    if bpp == 8:
        pix_fmt = "gbrp"
    elif bpp == 16:
        rm = None
        for rec in parse(src):
            if rec[0] == "F":
                rm = rec[5]
                break
        pix_fmt = "rgb565le" if rm and rm[1] == 0x7E0 else "rgb555le"
    else:
        raise SystemExit(f"unsupported bpp {bpp}")
    cmd = [ffmpeg, "-hide_banner", "-loglevel", "warning", "-y",
           "-f", "rawvideo", "-pix_fmt", pix_fmt, "-s", f"{w}x{h}", "-r", str(fps), "-i", "pipe:0"]
    if have_audio:
        cmd += ["-f", "s16le", "-ar", str(rate), "-ac", "2", "-i", pcm_path]
    cmd += ["-vf", f"scale={w * scale}:{h * scale}:flags=neighbor",
            "-c:v", "libx264", "-preset", "slow", "-crf", "17", "-pix_fmt", "yuv420p", "-r", str(fps)]
    if have_audio:
        cmd += ["-c:a", "aac", "-b:a", "160k", "-shortest"]
    cmd += ["-movflags", "+faststart", out]
    print("ffmpeg:", " ".join(cmd[1:]))
    proc = subprocess.Popen(cmd, stdin=subprocess.PIPE)
    tables = None
    cur = None          # the frame currently shown (converted bytes)
    emitted = 0         # output frames written so far
    end_us = int(opts["end"] * 1e6) if opts["end"] is not None else None
    frame_us = 1e6 / fps

    def emit_until(t_rel):
        """Writes the current frame for every output tick up to recording time t_rel."""
        nonlocal emitted
        if cur is None:
            return
        n = int(t_rel / frame_us)
        while emitted < n:
            proc.stdin.write(cur)
            emitted += 1

    for rec in parse(src):
        if rec[0] == "P":
            tables = translate_tables(rec[1])
        elif rec[0] == "F":
            t = rec[1] - t_origin
            if end_us is not None and t > end_us:
                break
            if t >= 0:
                emit_until(t)
            if bpp == 8:
                if tables is None:
                    tables = translate_tables(bytes(range(256)) * 3)  # grey until a palette arrives
                px = rec[6]
                cur = px.translate(tables[0]) + px.translate(tables[1]) + px.translate(tables[2])
            else:
                cur = rec[6]
    # Hold the last frame to the end of the recording (or the cut).
    stop_us = last_t - t_origin
    if end_us is not None:
        stop_us = min(stop_us, end_us)
    emit_until(stop_us)
    proc.stdin.close()
    rc = proc.wait()
    shutil.rmtree(tmpdir, ignore_errors=True)
    if rc != 0:
        raise SystemExit(f"ffmpeg failed ({rc})")
    print(f"{out}: {emitted} frames at {fps} fps ({emitted / fps:.1f} s), {w * scale}x{h * scale}" + (", with sound" if have_audio else ", silent"))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
