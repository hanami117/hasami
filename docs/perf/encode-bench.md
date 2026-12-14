# Encode benchmark

How fast sized exports are, measured through the real export code.
2026-12-04, 12 threads, RTX 4070 Super, ffmpeg 9.1 (Arch), SVT-AV1 4.3.

## How to run

```
scripts/bench/run.sh LABEL [CASE_REGEX]     # appends to target/bench/results-LABEL.jsonl
scripts/bench/table.sh target/bench/results-*.jsonl
```

- `make-media.sh` generates the sources (nothing is downloaded): a zooming Mandelbrot with a
  moving `testsrc2` panel and grain. `src-4k-hevc10.mkv` 3840×2160 30 fps 60 s HEVC Main10;
  `src-1080p-h264.mp4` 1920×1080 60 fps 60 s H.264; `src-1080p-fits.mp4` 10 s H.264 + AAC that
  already fits Discord's 10 MB.
- Each case runs `core/examples/encode_bench.rs`: one export through `jobs::export_blocking` in
  scratch XDG folders (under `target/bench/scratch`), then VMAF of each output against the
  source scaled to the output's size (every 3rd frame).
- Columns: wall time; CPU % (1200 % = all 12 threads); the largest output against the limit;
  encodes per output (first passes not counted; a retry adds one); mean VMAF.
- `HASAMI_ENCODE_MEZZ`, `_NVDEC`, `_COPY`, `_LEARN` (0/1) and `_PARALLEL` (`auto`, `1`, N)
  switch each optimisation; all off is the old behaviour.

**Noise:** other exports, builds and indexing ran concurrently
(load average 9 to 43 during some runs), so times move by ±20 % between runs of the same
command (one VP9 command took 79 s and 138 s). Sizes, encode counts and VMAF are exact and
repeatable; trust large time differences only.

## Before and after

Discord Free (10 MB) from the 60 s sources with each encoder, the 10-clip export (30 s clips
of the 4K source to 4chan /gif/, 4 MiB, VP9) and the 10 s file that already fits.

| case | before s | after s | size before → after | encodes | VMAF before → after |
|---|---:|---:|---:|---:|---:|
| 4k-vp9 | 96.6 | 79.8 | 93.0 → 93.0 % | 1 → 1 | 94.0 → 94.6 |
| 4k-x264 | 26.9 | 10.6 | 94.6 → 93.9 % | 1 → 1 | 97.6 → 97.8 |
| 4k-x265 | 75.0 | 32.6 | 96.9 → 97.0 % | 2 → 2 | 93.6 → 93.9 |
| 4k-svtav1 | 31.1 | 14.5 | 89.0 → 89.3 % | 1 → 1 | 97.0 → 97.1 |
| 1080p-vp9 | 86.8 | 82.2 | 93.2 → 95.8 % | 1 → 1 | 97.3 → 97.4 |
| 1080p-x264 | 9.2 | 8.8 | 94.8 → 96.5 % | 1 → 1 | 97.2 → 97.3 |
| 1080p-x265 | 26.6 | 27.2 | 96.1 → 96.5 % | 1 → 1 | 97.2 → 97.3 |
| 1080p-svtav1 | 15.9 | 15.6 | 89.3 → 95.7 % | 1 → 1 | 96.6 → 96.7 |
| 4k-10clips-gif | 435 | 320 | 95.6 → 95.5 % | 1 → 1 | 96.2 → 96.2 |
| 1080p-fits-x264 | 9.7 | 0.2 | 95.9 → 50.6 % | 2 → 0 (copy) | 96.1 → 99.7 |

"After" times: the single files from the run with the mezzanine on the card (`b`, the least
loaded), the 10 clips from the 2-at-once run (`d-par2`; its one-at-a-time twin on the same
busy machine took 687 s, so 435 s → 320 s understates the gain). Sizes, encodes and VMAF are
from the final run with everything on (`final`), whose times were starved (load ~20: 1080p
x265 ran at 93 % CPU). "Before" for the fitting file is the old path (two encodes; 9.7 s on a
quiet moment, 39 s in a busy one); after, 1 is the copy.
The 4K rows run first in a fresh cache, so the learned bitrate (e) shows from the second
export of an encoder on (the 1080p rows).


## What was tried

| | idea | verdict | why |
|---|---|---|---|
| a | Mezzanine: cut, filter and scale once to a lossless file (x264 `-qp 0 ultrafast` + PCM in MKV); passes and retries read it | **kept** | 4K: x264 27→17 s, x265 75→42 s, SVT-AV1 31→23 s, VP9 97→82 s, output byte-identical. On the 1080p60 source it was slower (VP9 87→96 s, x265 27→39 s): H.264 1080p decodes on cores the encoder leaves idle, and the mezzanine is an extra serial step. So on the CPU alone it is only used for sources above 1440p. |
| b | NVDEC decode + `scale_cuda` for the mezzanine, CPU fallback | **kept** | 4K mezzanine 11 s → 4 s; 4K: x264 10.6 s, x265 32.6 s, SVT-AV1 14.5 s, VP9 79.8 s; 1080p neutral (−5 % to +2 %). VMAF equal or up to +0.6 (the card's lanczos). |
| c | Threading flags | **dropped** | VP9: `-threads 12`, `-tile-columns 2`, `-frame-parallel 1` give byte-identical files: ffmpeg already passes all cores and the widest tiles at 720p. `-threads` doesn't reach libx265 or libsvtav1, but capping them (`pools=6`, `lp=3`) for two side-by-side jobs was the same (x265) or slower (SVT-AV1 6.2 → 8.5 s): the scheduler shares the cores fine. |
| d | Several outputs of one export at once | **kept** | 10 clips: 687 s one at a time, 320 s two at once, 329 s three at once (same sizes, VMAF). Auto = one per 6 threads. |
| e | Learn each encoder's real/predicted size ratio (cache `rate-model.json`) for the first bitrate | **kept, raise only** | With both ways: VP9 93→96 %, x264 95→96.5 %, SVT-AV1 89→93 % of the limit (VMAF same or +0.1), but x265's ratio from 4K (it overshot) made the 1080p file land at 88.6 % (VMAF −0.3). Now a learned ratio only raises the first bitrate of encoders that undershoot; overshoots are left to the retry. |
| e′ | Accept up to 25 % under the limit (WebmGenerator) | **dropped** | No run here was retried for being too small; it would only make files smaller. The window stays 12 %. |
| f | Stream copy when the whole file already fits (codecs, 8-bit 4:2:0, size, limits, no edit) | **kept** | See the `1080p-fits-x264` row. Keyframe-aligned copy cuts for Archive: not done (Archive re-encodes on purpose; a cut copy needs UI). |
