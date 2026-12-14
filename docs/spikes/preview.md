# Spike: the preview (stage 2)

**Question:** can libmpv's software render API, drawing into Rune's `NativeSurface`, play,
pause, scrub and step through video smoothly enough for a cutting tool? Or does Hasami need the
GL → dmabuf zero-copy path (which needs a change in Rune)?

**Verdict: the software path is good enough. No GL/dmabuf work is needed now.** Rendering a
frame at preview size costs 1–2.5 ms, 3–7% of one core at 30 fps, far under the 25% budget.
Exact seeks on 1080p H.264 land in 40–50 ms (budget 150 ms). What costs CPU is decoding, which a
GL path would not change. A live test covers GPU upload, A/V sync and responsiveness on
Wayland with NVIDIA.

## What was built

- `media::mpv`: libmpv loaded with `dlopen` (libloading, 21 symbols, client API ≥ 2.0), a thin
  safe layer over the client and SW render APIs.
- `media::Player`: one mpv core with `vo=libmpv`, `config=no` (never the user's mpv config),
  `ytdl=no`, `load-scripts=no`, `hr-seek=yes`, `keep-open=always`. Three threads:
  - the UI thread sends asynchronous commands only (`mpv_command_async`, `set_property_async`);
  - the event thread turns property changes into `PlayerEvent`s;
  - the render thread is woken by mpv's update callback, renders `bgr0` into a 64-byte aligned
    scratch buffer at the preview's **pixel** size (never above the video's), packs it into BGRA
    with alpha 255 and hands it to the sink. It calls only `mpv_render_*` (render.h threading).
- `app/preview.rs`: the sink pushes each frame into a `NativeSurface` (latest wins); Rune
  redraws only when a frame arrives. The timecode, frame number and playhead move through
  `LiveText` / `Live<[f32; 4]>` set from the event thread, so playback rebuilds no view. Only
  discrete changes (pause, duration, size, errors) go through `AppHandle::update_if`.
- The window: drop or open a file, the video, play/pause, frame step (`,` `.`), J/K/L shuttle
  (backwards via `play-direction`), ←/→ ±5 s (Shift ±1 s), Home/End, a draggable scrub bar,
  timecode + frame number, `I` toggles a live render-stats overlay.

## Findings

1. **mpv's exact seek shows the first frame at or after the target.** Seeking to `n/fps + ε`
   shows frame `n+1`. Frame `n` is reached with `(n - 0.5)/fps` (`frame_seek_time`), robust to
   timestamps that aren't exact multiples. The UI names the frame on screen at `t` as
   `floor(t·fps)` and every exact seek goes through `State::frame_target`, so the frame chip and
   the picture always agree (checked by the scripted drag, below).
2. **The `bgr0` padding byte is garbage and Rune's BGRA surface uses alpha** (the shader
   premultiplies). The pack step sets it to 255: 0.4 ms (720p) to 0.9 ms (1080p) per frame,
   including the row copy that Rune's tightly packed planes need anyway.
3. **No sleeping in the render call.** `BLOCK_FOR_TARGET_TIME=0` + `video-timing-offset=0`:
   mpv hands each frame over at its display time; due → in the surface takes 1.2–3 ms on average.
4. **Hardware decoding (`auto-copy`, NVDEC here) is not worth it by default:** about 7% less
   CPU at 1080p, but exact seeks take ~2× longer (79 vs 40 ms on 1080p H.264, 280 vs 120 ms on 4K)
   and RSS grows by ~150 MB. The preview defaults to `hwdec=no`; `HASAMI_HWDEC=auto-copy` switches.
   Worth re-checking for 4K60/HEVC/AV1 sources in stage 3.
5. **A paused seek can be followed by a redraw of the old picture** before the new one, so
   "a frame arrived after the seek" is not proof. Headless code waits for the restart event,
   then forces one redraw (`Player::redraw_and_wait`). The live UI doesn't care (latest wins).
6. **Scrubbing:** with exact seeks at 40–80 ms, scrubbing with exact seeks all the way is smooth
   enough on ≤1080p (mpv drops seeks it can't keep up with). `HASAMI_SCRUB=keyframes` gives the
   keyframe-while-moving / exact-on-rest (120 ms) protocol for heavy sources.

## Measurements

Release build, `media/examples/bench.rs`: the same `Player`, silent (`ao=null`), frames counted
and dropped instead of uploaded (the GPU upload is measured live, below). Machine: Ryzen 5 7600X
(6 cores / 12 threads), RTX 4070 SUPER, Arch, mpv 0.42.0, ffmpeg 9.1. Sources: `testsrc2` +
burnt-in frame number + sine, 30 fps, GOP 120 frames (4 s, harsher than most downloads), H.264
(`libx264 fast`) and VP9 (`libvpx-vp9 realtime`). Seeks: 12 random positions, paused, command →
restart event with a frame rendered. CPU is the whole process (decode + render) per wall second;
100% = one core.

### Playback at 1× (software decoding)

| Source | Preview | fps | CPU (process) | Render avg / p95 | Pack | Due → surface avg / max | Drops | RSS |
|---|---|---|---|---|---|---|---|---|
| H.264 1080p30 | 1280×720 | 29.9 | 29% | 0.84 / 1.04 ms | 0.39 ms | 1.2 / 2.1 ms | 0 | 203 MB |
| H.264 1080p30 | 1920×1080 | 29.9 | 30% | 1.02 / 1.26 ms | 0.88 ms | 1.9 / 10.8 ms | 0 | 209 MB |
| VP9 1080p30 | 1920×1080 | 29.7 | 29% | 1.17 / 1.78 ms | 1.00 ms | 2.2 / 3.9 ms | 0 | 158 MB |
| H.264 2160p30 | 1280×720 | 29.9 | 69% | 1.95 / 2.37 ms | 0.44 ms | 2.4 / 4.1 ms | 0 | 490 MB |
| H.264 2160p30 | 1920×1080 | 29.9 | 77% | 2.13 / 2.59 ms | 0.83 ms | 3.0 / 4.2 ms | 0 | 495 MB |
| VP9 2160p30 | 1920×1080 | 29.7 | 72% | 2.12 / 2.43 ms | 0.86 ms | 3.0 / 4.3 ms | 0 | 346 MB |

With `hwdec=auto-copy`: H.264 1080p 23% CPU (RSS 357 MB), VP9 1080p 23% (422 MB), H.264 4K 54%
(572 MB), VP9 4K 58% (485 MB); render times the same.

**Render share of one core at 30 fps** (render + pack): 1080p preview 5–7%, 720p preview 3–4%.

### Seeks and steps (paused, software decoding, 1920×1080 preview)

| Source | Keyframe seek avg | Exact seek avg / max | Frame step | Frame back step avg / max |
|---|---|---|---|---|
| H.264 1080p30 | 10 ms | **40 / 61 ms** | 30 ms | 38 / 41 ms |
| VP9 1080p30 | 14 ms | 51 / 88 ms | 30 ms | 62 / 82 ms |
| H.264 2160p30 | 33 ms | 122 / 207 ms | 31 ms | 88 / 124 ms |
| VP9 2160p30 | 37 ms | 172 / 242 ms | 31 ms | 70 / 125 ms |

(`frame-step` while paused plays one frame in real time, hence ~1/fps.) With `auto-copy`, exact
seeks: H.264 1080p 79 ms, H.264 4K 278 ms, VP9 1080p 38 ms, VP9 4K 189 ms. One run of VP9 1080p
at 720p preview measured 191 ms (outlier, not reproduced at 1080p preview: 51 ms).

### Throughput (no clock, no audio: how much headroom there is)

| Source | Preview 1920×1080, `hwdec=no` | `auto-copy` |
|---|---|---|
| H.264 1080p | 360 fps (304% CPU) | 360 fps (186%) |
| VP9 1080p | 180 fps (143%) | 180 fps (95%) |
| H.264 4K | 180 fps (484%) | 180 fps (272%) |
| VP9 4K | 120 fps (285%) | 120 fps (199%) |

### Against the exit criteria (ARCHITECTURE §3.6)

| Criterion | Result |
|---|---|
| 1080p30 plays with < 25% of one core spent on rendering | ✅ 5–7% (render + pack); the whole process incl. decode is 30% |
| Exact seek on 1080p H.264 ≤ 150 ms | ✅ 40 ms avg, 61 ms max |
| No tearing or stutter | Requires a live test (0 dropped/delayed frames headless) |

## Headless checks

- `cargo test -p hasami-media --test exact`: a generated 320×180 clip; after an exact seek to
  frames 0, 1, 37, 45, 71 and 88, libmpv's frame is closer to ffmpeg's frame N (mean abs diff
  ~3/255, colour conversion) than to N±1 (~6–8). Alpha is 255 everywhere.
- Scenes `spike-0s`, `spike-1.5s`, `spike-end` show frames 0, 45 and 299 (the last) of the 10 s
  test clip; `playing` and `scrubbing` show 126 and 180, each matching the frame chip.
- `scripts/spike/drag.json` drags the scrub bar by 400 pt: recorded frames show monotonic frame
  numbers (0 → 150 → 154 → 164 → 179 → 196 → 213 → 228 → 239 → 243), the burnt-in number equal to
  the chip every time. In headless runs only, scrub seeks wait for their frame so the recording is
  deterministic; live they never block.
- `scripts/spike/snaps.sh` runs all of the above into `target/hasami-spike/snaps`.

## Not measured yet (live test)

- The GPU upload and draw in a real window: `I` in the app (or `HASAMI_STATS=1` on stderr) shows
  fps, render ms, due → surface ms and Rune's GPU time for the surface draw.
- A/V sync: frames reach the surface 1–3 ms after their display time, plus Rune's present (one
  vsync). If it reads late by ear, `audio-delay` can compensate.
- CPU at rest with the window open and paused (headless: Rune draws no frames at rest).
- The first frame after launch with a file argument.

## If the live test fails

- CPU or GPU upload too high: render below the pixel size while playing (full size when paused),
  or push NV12 (Rune's `NativeSurface` has `Nv12Video`/`Nv12Full`) instead of BGRA through an
  `mpv` `vf=format=nv12` + our own repack. Only then the GL → dmabuf import in Rune.
- Seeks too slow on 4K: keyframes while dragging (`HASAMI_SCRUB=keyframes`), a proxy file for
  4K+ sources (later stage), larger `demuxer-max-back-bytes`.
