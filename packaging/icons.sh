#!/bin/sh
# Export the app icon from its SVG sources. Run from the repo root after editing either SVG:
#
#   packaging/icons.sh
#
# Sources (hand-written SVG, 1024 x 1024 viewBox, no raster):
#   assets/icons/io.github.hanami117.hasami.svg   the icon, used at 48 px and up
#   assets/icons/hasami-small.svg                 same crab with fewer, bolder shapes, for 16-32 px
#
# Outputs (committed, so packaging needs no SVG renderer):
#   assets/icons/hicolor/NxN/apps/io.github.hanami117.hasami.png   N = 16 24 32 48 64 128 256 512
#   packaging/windows/hasami.ico     16 24 32 48 64 as BMP, 256 as PNG
#   packaging/macos/Hasami.icns      16-1024, art at 90% of the canvas (Apple's icon grid)
#
# Needs: rsvg-convert (librsvg), magick (ImageMagick 7) and python3. Every size is rendered from
# the SVG, never scaled down from a bigger PNG. The AppImage's .DirIcon is the 256 px PNG.
set -eu

die() { echo "icons.sh: $*" >&2; exit 1; }
[ -f assets/icons/io.github.hanami117.hasami.svg ] || die "run me from the repo root"
for tool in rsvg-convert magick python3; do
    command -v "$tool" >/dev/null || die "$tool is missing"
done

APP_ID=io.github.hanami117.hasami
big=assets/icons/$APP_ID.svg
small=assets/icons/hasami-small.svg
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

src() { if [ "$1" -le 32 ]; then echo "$small"; else echo "$big"; fi; }

# Linux: hicolor theme.
for px in 16 24 32 48 64 128 256 512; do
    dir=assets/icons/hicolor/${px}x${px}/apps
    mkdir -p "$dir"
    rsvg-convert -w "$px" -h "$px" "$(src "$px")" -o "$dir/$APP_ID.png"
done

# Windows: one .ico. ImageMagick writes the small sizes as BMP; the 256 px entry is added as PNG
# (Windows Vista and later), which keeps the file small.
for px in 16 24 32 48 64 256; do
    rsvg-convert -w "$px" -h "$px" "$(src "$px")" -o "$work/ico-$px.png"
done
magick "$work"/ico-16.png "$work"/ico-24.png "$work"/ico-32.png "$work"/ico-48.png \
    "$work"/ico-64.png "$work/small.ico"
python3 -I - "$work/small.ico" "$work/ico-256.png" packaging/windows/hasami.ico <<'PY'
import struct, sys
ico, png, out = (open(sys.argv[1], "rb").read(), open(sys.argv[2], "rb").read(), sys.argv[3])
count = struct.unpack_from("<H", ico, 4)[0]
entries = [list(struct.unpack_from("<BBBBHHII", ico, 6 + 16 * i)) for i in range(count)]
images = [ico[e[7]:e[7] + e[6]] for e in entries]
entries.append([0, 0, 0, 0, 1, 32, len(png), 0])  # 0 means 256 px
images.append(png)
offset = 6 + 16 * len(entries)
head = struct.pack("<HHH", 0, 1, len(entries))
for e, data in zip(entries, images):
    e[6], e[7] = len(data), offset
    head += struct.pack("<BBBBHHII", *e)
    offset += len(data)
open(out, "wb").write(head + b"".join(images))
PY

# macOS: the tile fills 90% of the canvas with a 5% margin.
for px in 16 32 64 128 256 512 1024; do
    art=$(( (px * 9 + 5) / 10 ))
    off=$(( (px - art) / 2 ))
    rsvg-convert -w "$art" -h "$art" --page-width "$px" --page-height "$px" \
        --left "$off" --top "$off" "$(src "$px")" -o "$work/mac-$px.png"
done
python3 -I - "$work" packaging/macos/Hasami.icns <<'PY'
import struct, sys
work, out = sys.argv[1], sys.argv[2]
# icns element types holding PNG data, and the pixel size each one wants.
types = [("icp4", 16), ("icp5", 32), ("ic11", 32), ("ic12", 64), ("ic07", 128), ("ic13", 256),
         ("ic08", 256), ("ic14", 512), ("ic09", 512), ("ic10", 1024)]
body = b""
for kind, px in types:
    data = open(f"{work}/mac-{px}.png", "rb").read()
    body += kind.encode() + struct.pack(">I", 8 + len(data)) + data
open(out, "wb").write(b"icns" + struct.pack(">I", 8 + len(body)) + body)
PY

echo "icons.sh: done"
