"""Receiver for the game's `/record:PORT` stream (platform/win95/src/record.rs).

usage: python -I tools/record/recsink.py HOST PORT OUT.rec [--retry SECS]

Connects to the recording game (retrying for SECS, default 90, while it starts up) and
writes the stream to OUT.rec until the game closes the connection. Prints progress.
Turn OUT.rec into a video with rec2mp4.py.
"""
import socket
import sys
import time


def main(argv):
    if len(argv) < 3:
        print(__doc__)
        return 2
    host, port, out = argv[0], int(argv[1]), argv[2]
    retry = 90.0
    if "--retry" in argv:
        retry = float(argv[argv.index("--retry") + 1])
    t0 = time.time()
    s = None
    while s is None:
        try:
            s = socket.create_connection((host, port), timeout=5)
        except OSError as e:
            if time.time() - t0 > retry:
                print(f"recsink: no recorder at {host}:{port} after {retry:.0f} s ({e})")
                return 1
            time.sleep(0.5)
    s.settimeout(120)
    print(f"recsink: connected to {host}:{port} after {time.time() - t0:.1f} s")
    total = 0
    last = time.time()
    t_start = last
    with open(out, "wb") as f:
        while True:
            try:
                d = s.recv(1 << 16)
            except socket.timeout:
                print("recsink: no data for 120 s, giving up")
                break
            except ConnectionError as e:
                print(f"recsink: connection lost ({e}); keeping what arrived")
                break
            if not d:
                break
            f.write(d)
            total += len(d)
            if time.time() - last >= 5:
                last = time.time()
                print(f"recsink: {total / 1e6:.1f} MB ({total / 1e6 / (last - t_start):.2f} MB/s)", flush=True)
    dt = time.time() - t_start
    print(f"recsink: done, {total / 1e6:.1f} MB in {dt:.1f} s ({total / 1e6 / max(dt, 1e-3):.2f} MB/s) -> {out}")
    return 0 if total > 8 else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
