# python crates/ascent-lobby/assets/mkico.py crates/ascent-lobby/assets/ascent-proxy.ico
# Generates crates/ascent-lobby/assets/ascent-proxy.ico: a navy disc with an orange
# upward chevron ("ascent"), 16/24/32/48 px, 32-bit BGRA with alpha. No third-party art.
import struct, sys, math
def px(size, x, y):
    # 4x4 supersampling
    acc = [0.0, 0.0, 0.0, 0.0]
    for sy in range(4):
        for sx in range(4):
            u = (x + (sx + 0.5) / 4) / size * 2 - 1
            v = (y + (sy + 0.5) / 4) / size * 2 - 1   # v down
            col = None
            if u*u + v*v <= 0.94**2:
                col = (0x1b, 0x2a, 0x4a)
                if u*u + v*v >= 0.80**2:
                    col = (0x3c, 0x5a, 0x8c)
                # chevron: two thick strokes from (-0.5,0.35)->(0,-0.35)->(0.5,0.35)
                def seg(ax, ay, bx, by):
                    dx, dy = bx-ax, by-ay
                    t = max(0, min(1, ((u-ax)*dx + (v-ay)*dy) / (dx*dx+dy*dy)))
                    return math.hypot(u-(ax+t*dx), v-(ay+t*dy))
                d = min(seg(-0.48, 0.38, 0, -0.42), seg(0, -0.42, 0.48, 0.38))
                if d <= 0.16:
                    col = (0xff, 0x8c, 0x1a)
            if col:
                acc[0] += col[2]; acc[1] += col[1]; acc[2] += col[0]; acc[3] += 255
    a = acc[3] / 16
    if a == 0:
        return (0, 0, 0, 0)
    n = acc[3] / 255
    return (int(acc[0]/n), int(acc[1]/n), int(acc[2]/n), int(a))

images = []
for s in (16, 24, 32, 48):
    hdr = struct.pack('<IiiHHIIiiII', 40, s, s*2, 1, 32, 0, 0, 0, 0, 0, 0)
    rows = b''
    for y in range(s-1, -1, -1):
        for x in range(s):
            rows += bytes(px(s, x, y))
    mask_row = ((s + 31) // 32) * 4
    mask = b'\0' * (mask_row * s)
    images.append((s, hdr + rows + mask))
out = struct.pack('<HHH', 0, 1, len(images))
off = 6 + 16 * len(images)
for s, data in images:
    out += struct.pack('<BBBBHHII', s % 256, s % 256, 0, 0, 1, 32, len(data), off)
    off += len(data)
for s, data in images:
    out += data
open(sys.argv[1], 'wb').write(out)
