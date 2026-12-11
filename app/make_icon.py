"""Writes ui/icon.ico: a little Win98-style yellow tile with a navy music note."""
import struct, zlib, os
S = 32
px = [[(0, 0, 0, 0)] * S for _ in range(S)]
for y in range(2, 30):
    for x in range(2, 30):
        edge = x in (2, 29) or y in (2, 29)
        px[y][x] = (0, 0, 0, 255) if edge else (255, 255, 0, 255)
navy = (0, 0, 128, 255)
def rect(x0, y0, x1, y1):
    for y in range(y0, y1):
        for x in range(x0, x1):
            px[y][x] = navy
rect(12, 7, 14, 22); rect(22, 5, 24, 20); rect(12, 7, 24, 10)          # stems + beam
for cx, cy in ((10, 22), (20, 20)):                                    # note heads
    for y in range(cy - 3, cy + 3):
        for x in range(cx - 4, cx + 4):
            if ((x - cx + .5) / 4) ** 2 + ((y - cy + .5) / 2.8) ** 2 <= 1:
                px[y][x] = navy
raw = b"".join(b"\x00" + b"".join(bytes(p) for p in row) for row in px)
def chunk(t, d): return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xffffffff)
png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", S, S, 8, 6, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b"")
ico = struct.pack("<HHH", 0, 1, 1) + struct.pack("<BBBBHHII", S, S, 0, 0, 1, 32, len(png), 22) + png
open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "ui", "icon.ico"), "wb").write(ico)
