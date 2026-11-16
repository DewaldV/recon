"""Generate Recon's dependency-free, maskable PNG app icons."""
from pathlib import Path
import struct
import zlib


def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))


def icon(size):
    rows = bytearray()
    for y in range(size):
        rows.append(0)
        for x in range(size):
            # A geometric R, contained within the central maskable safe zone.
            u, v = x / size, y / size
            mark = (0.29 <= u < 0.39 and 0.25 <= v < 0.75
                    or 0.39 <= u < 0.65 and (0.25 <= v < 0.34 or 0.46 <= v < 0.55)
                    or 0.59 <= u < 0.69 and 0.32 <= v < 0.48
                    or 0.52 <= v < 0.75 and 0.45 + (v - 0.52) * 0.65 <= u < 0.57 + (v - 0.52) * 0.65)
            rows.extend((216, 238, 228) if mark else (18, 59, 52))
    return (b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows, 9)) + chunk(b"IEND", b""))


if __name__ == "__main__":
    for size in (192, 512):
        (Path(__file__).resolve().parent.parent / "static" / f"icon-{size}.png").write_bytes(icon(size))
