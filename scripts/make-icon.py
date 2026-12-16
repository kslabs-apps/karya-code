#!/usr/bin/env python3
"""Draws the app's icon (our own design: code brackets and a slash on a rounded square) and writes it as
a macOS .icns and a Windows .ico, with the standard library only. The DEV variant is amber, not teal.

    python3 scripts/make-icon.py
"""
import math
import os
import struct
import zlib

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "desktop")
TEAL = ((0.10, 0.50, 0.46), (0.03, 0.30, 0.28))
AMBER = ((0.80, 0.42, 0.06), (0.55, 0.25, 0.02))
CREAM = (0.99, 0.98, 0.96)
SAND = (0.97, 0.78, 0.42)
# In a square of 1 x 1.
BRACKETS = [(0.355, 0.335, 0.205, 0.50), (0.205, 0.50, 0.355, 0.665), (0.645, 0.335, 0.795, 0.50), (0.795, 0.50, 0.645, 0.665)]
SLASH = (0.555, 0.285, 0.445, 0.715)
WIDTH = 0.045


def clamp(x):
    return min(1.0, max(0.0, x))


def line(px, py, ax, ay, bx, by):
    dx, dy = bx - ax, by - ay
    t = clamp(((px - ax) * dx + (py - ay) * dy) / (dx * dx + dy * dy))
    return math.hypot(px - ax - t * dx, py - ay - t * dy) - WIDTH


def pixel(x, y, n, margin, background):
    """The colour of one pixel, with soft edges one pixel wide."""
    half, r = 0.5 - margin, (1 - 2 * margin) * 0.225
    qx, qy = abs(x - 0.5) - half + r, abs(y - 0.5) - half + r
    edge = math.hypot(max(qx, 0), max(qy, 0)) + min(max(qx, qy), 0) - r
    alpha = clamp(0.5 - edge * n)
    if alpha == 0:
        return 0, 0, 0, 0
    top, bottom = background
    color = [a + (b - a) * y for a, b in zip(top, bottom)]
    # The signs keep their place inside the square when it has a margin.
    s = 1 - 2 * margin
    u, v = (x - margin) / s, (y - margin) / s
    for d, ink in ((line(u, v, *SLASH), SAND), (min(line(u, v, *b) for b in BRACKETS), CREAM)):
        a = clamp(0.5 - d * s * n)
        color = [c + (i - c) * a for c, i in zip(color, ink)]
    return (*(round(c * 255) for c in color), round(alpha * 255))


def png(n, margin, background):
    rows = b"".join(b"\0" + b"".join(bytes(pixel((x + 0.5) / n, (y + 0.5) / n, n, margin, background)) for x in range(n)) for y in range(n))
    chunk = lambda kind, data: struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", n, n, 8, 6, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(rows, 9)) + chunk(b"IEND", b"")


def icns(background):
    # The empty edge of the macOS icon grid: 824 of 1024.
    kinds = [(b"icp4", 16), (b"icp5", 32), (b"ic11", 32), (b"ic12", 64), (b"ic07", 128), (b"ic13", 256), (b"ic08", 256), (b"ic14", 512), (b"ic09", 512), (b"ic10", 1024)]
    drawn = {n: png(n, 100 / 1024, background) for n in {n for _, n in kinds}}
    body = b"".join(kind + struct.pack(">I", len(drawn[n]) + 8) + drawn[n] for kind, n in kinds)
    return b"icns" + struct.pack(">I", len(body) + 8) + body


def ico(background):
    sizes = [16, 20, 24, 32, 40, 48, 64, 256]
    pictures = [png(n, 0.02, background) for n in sizes]
    at = 6 + 16 * len(sizes)
    head = struct.pack("<HHH", 0, 1, len(sizes))
    for n, p in zip(sizes, pictures):
        head += struct.pack("<BBBBHHII", n % 256, n % 256, 0, 0, 1, 32, len(p), at)
        at += len(p)
    return head + b"".join(pictures)


for name, background in (("icon", TEAL), ("icon-dev", AMBER)):
    for path, data in ((f"mac/{name}.icns", icns(background)), (f"windows/{name}.ico", ico(background))):
        with open(os.path.join(ROOT, path), "wb") as f:
            f.write(data)
