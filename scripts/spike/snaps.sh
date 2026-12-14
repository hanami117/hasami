#!/bin/sh
# Stage 2 headless checks: a snap of every scene, the scripted scrub drag recorded as frames.
# Never opens a window; mpv runs silent (ao=null). Output: $OUT (default target/hasami-spike/snaps).
set -eu
cd "$(dirname "$0")/../.."
BIN=${BIN:-target/release/hasami}
OUT=${OUT:-target/hasami-spike/snaps}
mkdir -p "$OUT"
for scene in $("$BIN" --list-scenes); do
    "$BIN" --snap "$OUT/$scene.png" --scene "$scene" --size 1360x860 --scale 1 >/dev/null 2>&1
    echo "$OUT/$scene.png"
done
"$BIN" --scene spike-0s --size 1360x860 --scale 1 --script scripts/spike/drag.json \
    --snap "$OUT/after-drag.png" --at mark:end --tree "$OUT/after-drag.json" >/dev/null 2>&1
grep -o '"frame [0-9]*"' "$OUT/after-drag.json" | head -1
"$BIN" --scene spike-0s --size 1360x860 --scale 1 --script scripts/spike/drag.json \
    --frames 80 --out "$OUT/drag-frames" >/dev/null 2>&1
echo "$OUT/drag-frames/"
