"""Draws the netbond icon: two lines joining into one.

Writes installer/netbond.ico (for the installer and shortcuts) and
src/gui/icon.rgba (64x64 raw pixels for the window). Run it again after changing
the drawing. Uses only the Python standard library.
"""
import math
import pathlib
import struct
import zlib

ROOT = pathlib.Path(__file__).resolve().parent.parent
TEAL = (15, 118, 110)
WHITE = (255, 255, 255)
SAMPLES = 4  # per pixel side, for smooth edges


def segment_distance(px, py, a, b):
    ax, ay = a
    bx, by = b
    dx, dy = bx - ax, by - ay
    t = max(0.0, min(1.0, ((px - ax) * dx + (py - ay) * dy) / (dx * dx + dy * dy)))
    return math.hypot(px - (ax + t * dx), py - (ay + t * dy))


def inside(x, y):
    """Colour at a point of the 64x64 drawing, or None outside the icon."""
    # Rounded square.
    r = 14
    cx = min(max(x, r), 64 - r)
    cy = min(max(y, r), 64 - r)
    if math.hypot(x - cx, y - cy) > r:
        return None
    lines = [((12, 19), (31, 32)), ((12, 45), (31, 32)), ((31, 32), (52, 32))]
    if any(segment_distance(x, y, a, b) <= 3.4 for a, b in lines):
        return WHITE
    return TEAL


def render(size):
    scale = 64 / size
    pixels = bytearray()
    for py in range(size):
        for px in range(size):
            r = g = b = a = 0
            for sy in range(SAMPLES):
                for sx in range(SAMPLES):
                    x = (px + (sx + 0.5) / SAMPLES) * scale
                    y = (py + (sy + 0.5) / SAMPLES) * scale
                    colour = inside(x, y)
                    if colour:
                        r += colour[0]
                        g += colour[1]
                        b += colour[2]
                        a += 1
            n = SAMPLES * SAMPLES
            if a:
                pixels += bytes((r // a, g // a, b // a, 255 * a // n))
            else:
                pixels += bytes(4)
    return bytes(pixels)


def png(size, rgba):
    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))

    rows = b"".join(b"\0" + rgba[y * size * 4:(y + 1) * size * 4] for y in range(size))
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(rows, 9))
        + chunk(b"IEND", b"")
    )


def ico(sizes):
    images = [png(s, render(s)) for s in sizes]
    header = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    entries = b""
    for size, image in zip(sizes, images):
        entries += struct.pack(
            "<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(image), offset
        )
        offset += len(image)
    return header + entries + b"".join(images)


(ROOT / "installer" / "netbond.ico").write_bytes(ico([16, 32, 48, 256]))
(ROOT / "src" / "gui" / "icon.rgba").write_bytes(render(64))
print("icon written")
