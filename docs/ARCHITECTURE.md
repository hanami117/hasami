# Hasami architecture

Hasami (鋏: scissors / crab claws) is a Rust desktop app on the Rune GPU UI toolkit. It makes
clips, WebMs and GIFs from local files and anything yt-dlp can fetch. It reimplements the
workflow of WebmGenerator (see [FEATURES.md](FEATURES.md)) from scratch.

- **App id:** `io.github.hanami117.hasami` (desktop file, icon, Wayland app_id, macOS bundle id)
- **Binaries:** `hasami` (the app) and `hsm` (the control CLI)
- **License:** GPL-3.0-or-later (see [LICENSING.md](LICENSING.md))
- **Platforms** — Linux x86_64 (Wayland and X11) and macOS 13+ (Apple silicon).

This document includes design proposals. See the [roadmap](ROADMAP.md) for implementation status.

## 1. Principles

1. **External tools are processes, never linked libraries,** with one exception: ffmpeg,
   ffprobe, yt-dlp and gifski are spawned with argv vectors (no shell). The exception is
   **libmpv**, which is loaded with `dlopen` for the preview (§3).
2. **Everything heavy runs off the UI thread.** Workers report through `AppHandle::update_if`,
   returning true only on a visible change, and never block in `view`, handlers or `poll`.
3. **The core is pure and testable.** The project model, presets, encoder specs, the
   filtergraph builder and the size optimiser's maths have no I/O. Golden tests pin the exact
   ffmpeg argv generated for each scenario.
4. **Headless first.** Every screen and state has a scene with fake data, checked with
   `--snap`, `--tree` and `--script`. Side effects (mpv, ffmpeg, network, the socket) sit
   behind `rune::is_headless()`, except where a scene needs a deterministic frame (§3.6).
5. **Worker threads** communicate with the UI through channels. The update check uses curl.

## 2. Workspace layout

| Crate | Responsibilities |
|---|---|
| [app](../app/src/main.rs) | Rune views and input, the Library, timeline, export review, headless scenes and socket server |
| [core](../core/src/lib.rs) | Project model, analysis, editing, FFmpeg jobs, size targeting, link handling and storage |
| [media](../media/src/lib.rs) | libmpv playback, thumbnail strips, frames and waveforms |
| [ctl](../ctl/src/lib.rs) | Socket protocol, diagnostics and the [hsm CLI](../ctl/src/bin/hsm.rs) |

The desktop app depends on all three libraries. The CLI uses core and media directly for
standalone work. Only the app depends on Rune. [Built-in targets](../data/targets.toml)
are shared by the GUI and CLI.

## 3. Preview: the critical risk

The preview has to:

- play with sound at native frame rate;
- **scrub smoothly** while dragging;
- land on **exact frames** when paused (for cutting);
- apply **ffmpeg filters live** (crop, colour, text…);
- draw **our own overlays** on top (crop rect, safe areas, guides);
- run on Wayland and X11, on NVIDIA, AMD and Intel.

WebmGenerator embeds mpv into a Tk frame with `wid`. On Wayland there is no foreign window
embedding, which is why it is broken on Linux today.

### 3.1 Options

| | A. libmpv render API → Rune `NativeSurface` | B. Our own ffmpeg decode → `NativeSurface` | C. mpv in a child window (`--wid`) or a separate window | D. Rune's native `Player` |
|---|---|---|---|---|
| How | `mpv_render_context` with `MPV_RENDER_API_TYPE_SW`; mpv renders BGR0 into our buffer; we `push_bytes(Bgra)` | spawn `ffmpeg -ss T -i … -f rawvideo -pix_fmt nv12 -` (or link libav*); our own audio clock via cpal/rodio | python-mpv style `wid`, or an mpv window next to ours | `rune::video::Player` |
| Wayland / X11 | Same on both: no foreign windows, we only draw a texture | Same on both | **Broken on Wayland** (no `wid` embedding); a separate window can't be positioned or overlaid | macOS only (others report `Failed`) |
| NVIDIA | Fine: hwdec `auto-copy` (NVDEC) or software; no GL interop needed | Fine (NVDEC via `-hwaccel cuda` + download) | Depends on the compositor | – |
| Latency / scrubbing | mpv's demuxer cache + keyframe seeks while dragging, `hr-seek` on release: good | One process per seek: 80-300 ms per frame; would need linked libav* and our own decoder cache to compete | Good | – |
| Frame accuracy | `hr-seek=yes`, `frame-step`, `frame-back-step`, exact `time-pos`, `estimated-frame-number` | Exact (decode from the keyframe) | Good | AVPlayer: approximate |
| Audio + A/V sync | mpv (PipeWire/Pulse/ALSA, CoreAudio, WASAPI) | **We would build it** (clock, resampling, drift): large | mpv | AVPlayer |
| Live filters | `vf add lavfi=[…]`: the same ffmpeg filters we export with | `-vf` per spawn (no live playback) | `vf` | No |
| Formats | Everything ffmpeg reads, incl. growing `.part` files and HLS | Everything ffmpeg reads | Everything | No WebM/VP9 audio, limited |
| Overlays | Ours, drawn by Rune over the texture | Ours | Impossible to overlay on Wayland | Ours |
| Cost | CPU colour conversion + scaling in mpv's SW renderer (zimg/swscale); 1 upload/frame. We render at **display size**, not source size | CPU decode; same upload | Lowest | Zero-copy |
| Dependency | libmpv (`dlopen`, LGPL/GPL build; fine for GPL-3) | none extra (spawn) or libav* (heavy linking) | mpv binary | none |
| Headless `--snap` | Works: the SW render API needs no window or GPU; paused + `hr-seek` is deterministic | Works (one ffmpeg frame) | No | Headless never creates a player |

### 3.2 Decision: A (libmpv SW render into `NativeSurface`), with B as a helper

- **Primary:** libmpv with the software render API. mpv owns demuxing, decoding (hardware
  decoding with copy-back: `hwdec=auto-copy`), audio, A/V sync, exact seeking, loops and live
  lavfi filters. Every render update callback, a media thread calls `mpv_render_context_render`
  into a reused buffer at the preview's **on-screen pixel size** (capped at the source size)
  and hands it to `NativeSurface::push_bytes(ByteFrame{format: Bgra, …})`. Rune's surface is
  "latest wins", so a slow frame is dropped, never queued.
- **Helper (B, spawn only):** ffmpeg rawvideo pipes for everything that isn't live playback:
  timeline thumbnails, hover filmstrips, filter-card stills, export-preview stills and the
  waveform. These run on a worker pool, are cached on disk, and never touch mpv.
- **Rejected:** C, because it is the bug we are escaping. D is macOS-only, can't play WebM
  and has no filters. It is a possible fast path on macOS much later.

**Why not the OpenGL render API?** Rune renders with wgpu. The GL path would need a second
(EGL) context plus either a readback (no better than SW) or dmabuf export and import into wgpu.
Rune's `NativeSurface` has zero-copy import only for IOSurface (macOS) and D3D shared textures
(Windows) today. **Later optimisation:** mpv GL render → EGL dmabuf → a Linux import path in
Rune's `NativeSurface`, to be raised upstream once SW is measured. SW is the safe first step,
and the measurements decide whether we ever need more.

### 3.3 Player model (`media::Player`)

```
UI thread ──commands (mpsc)──▶ media thread (owns mpv_handle + render ctx)
                                   │  mpv events: time-pos, duration, pause, eof, seeking,
                                   │               estimated-frame-number, video-params
                                   ├─▶ NativeSurface::push_bytes(frame)       (latest wins)
                                   └─▶ AppHandle::update_if(|s| s.player.apply(ev))  (≤ 30 Hz)
```

- mpv options: `vo=libmpv`, `hr-seek=yes`, `hr-seek-framedrop=no`, `keep-open=always`,
  `idle=yes`, `hwdec=auto-copy`, `video-sync=audio`, `audio-display=no`, `sub-auto=no`,
  `input-default-bindings=no`, `osc=no`, `config=no` (never read the user's mpv config),
  `demuxer-max-back-bytes` sized for backwards scrubbing, `cache=yes` (for URLs and growing files).
- **Scrub protocol:** while a handle or the playhead is being dragged, send
  `seek <t> absolute+keyframes`, coalesced to one in flight (a newer target replaces the pending
  one). On release, or after 120 ms of rest, send `seek <t> absolute+exact`. Arrow keys use
  `frame-step` / `frame-back-step`. This is mpv's own scrub model, and it feels instant.
- **Loop a cut:** `ab-loop-a/b` set to the selected clip; `loop-file` for the whole source.
- **Live filters:** `vf set lavfi=[<graph from core::graph::preview(clip)>]`, debounced 80 ms
  while a slider moves. Filters mpv can't run in real time fall back to a still from ffmpeg (B)
  with a "preview paused for heavy filter" chip.
- **Measured in the spike (docs/spikes/preview.md):** mpv's exact seek shows the **first frame
  whose time is at or after the target**, so the frame `n` is reached with
  `seek (n - 0.5)/fps absolute+exact` (`media::player::frame_seek_time`); the UI names the frame on
  screen at `t` as `floor(t·fps)` and snaps every exact seek through that. The render thread passes
  `BLOCK_FOR_TARGET_TIME=0` with `video-timing-offset=0`: mpv hands each frame over at its display
  time and the thread renders and pushes at once (no sleeping inside `mpv_render_context_render`).
  The `bgr0` padding byte is undefined and Rune's BGRA surface uses alpha, so the copy into the
  packed frame sets it to 255 (0.8 ms per 1080p frame). Scrubbing defaults to exact seeks all the
  way (mpv coalesces them; 1080p exact seeks take 30–60 ms); `HASAMI_SCRUB=keyframes` switches to
  the keyframe-then-exact protocol above for heavy sources.
- **Position clock for the UI:** `time-pos` events plus extrapolation by `speed` between them,
  pushed through `LiveText` / `Live<f32>` so the playhead moves without
  rebuilding the view.
- **Overlays** (crop rect, guides, keyframe handles) are Rune elements positioned from the
  surface's placed rect (`SurfaceFit::Fit` → letterbox maths shared with the hit testing).

### 3.4 Alpha, colour, HDR

- mpv SW render formats are `rgb0`/`bgr0`/`0bgr`/`0rgb`/`rgb24`: the padding byte is
  undefined. The spike must confirm that Rune's `Bgra` surface ignores alpha or gets 255.
  Otherwise we set the padding byte in the copy loop, or patch Rune to take a `Bgrx` format.
- Colour: let mpv tone-map HDR→SDR (`tone-mapping=auto`, `target-trc=srgb`), so the preview
  matches the "Tonemap to bt709" export option.

### 3.5 Thumbnails and waveform

- **Thumbnails:** a file up to 150 s (or one whose codec can't be copied and that is small):
  one ffmpeg pass per source,
  `ffmpeg -skip_frame nokey -i SRC -vf fps=1/STEP,scale=-2:72 -f rawvideo -pix_fmt rgba -`.
  A longer one: ffmpeg copies the keyframe before each time out of the file, several at once
  (fewer on a spinning disk), and decodes the keyframes together at thumbnail size, coarse
  places first (`media/src/keyframes.rs`). Finer tiers are made on
  demand around the viewport. Strips are kept in the media cache (below).
- **Media cache (`core/src/cache.rs`):** `$XDG_CACHE_HOME/hasami/media/`, one file per entry
  (probe, poster, strip, waveform, scene memory), keyed by canonical path, size, mtime and the
  settings that change the output; a versioned header, atomic writes, LRU under a size limit.
- **Subtitle cache (`core/src/subcache.rs`):** `$XDG_CACHE_HOME/hasami/subs/`, embedded text
  tracks and attached fonts copied out of the video once, because the `subtitles` filter reads
  all of what it is given. Under the same limit.
- **Waveform:** `ffmpeg -i SRC -ac 1 -ar 8000 -f s16le -` → min/max peak pyramid (×2 levels),
  cached the same way. Optional "voice" waveform through `arnndn` (FEATURES §2.2). Drawn by
  Rune as instanced bars (or `Pixels` tiles if the element count gets too high: to measure).
- **Two weights per source (`app/src/work.rs`):** the *light* work (ffprobe and one
  208×116 poster with `thumbs::still`) runs only for the Library rows on screen
  (`on_visible_rows` → `work::want`), on three threads fed by a queue that the newest view
  replaces. The *full* work (probe, waveform, strip) runs only for the shown source and the
  sources with clips, one at a time. A folder of 500 files starts no ffmpeg until its rows show.

### 3.6 Spike plan (Stage 2)

Goal: **a video plays and scrubs inside a Rune window, verified headless by `--snap`.**

1. `media/mpv`: dlopen `libmpv.so.2` (macOS `libmpv.2.dylib`, Windows `libmpv-2.dll`),
   bind the ~20 symbols we need, and fail gracefully with a "libmpv not found" screen.
2. Software render loop into `NativeSurface` (BGRA), render-update callback → wake the media
   thread.
3. A `spike` scene in `app`: one preview element plus a scrub bar. Headless path: load the
   test clip paused, `seek <t> absolute+exact`, wait for `playback-restart`, render once, and
   push. `--snap` at three `--at`/scene variants (`spike-0s`, `spike-1.5s`, `spike-end`) must
   show three different, correct frames.
4. Test media: generated at test time with `ffmpeg -f lavfi -i testsrc2=…:d=3 -f lavfi -i sine`
   (frame number burned in with `drawtext`), so the assertions can OCR-free compare against
   `ffmpeg -ss T -frames:v 1` stills by pixel diff.
5. `--script` drag on the scrub bar → `--frames` output must show monotonic frame numbers.
6. Measurements (release build, 1080p H.264 and 4K VP9 sources, preview at 1280×720 and
   1920×1080): render ms per frame, CPU %, dropped frames, seek-to-frame latency (keyframe and
   exact), RAM. Run live on an NVIDIA + Wayland/KDE machine, and in
   the Docker linux-check with Mesa llvmpipe.
7. **Exit criteria:** 1080p30 plays with < 25% of one core spent on rendering, exact seeks land
   within 150 ms on 1080p H.264, no tearing or stutter in the live test. If SW misses this,
   evaluate the GL → dmabuf route before Stage 3.

## 4. Jobs: export pipeline and queue

### 4.1 Job graph

An export is a small DAG built by `core::jobs::plan(project, target)`:

```
probe(sources) ─▶ cut+filter each clip ─▶ compose (sequence / grid / separate)
                 (cached intermediates)        │
                                               ▼
                                      mezzanine (lossless, cached)
                                               │
                     ┌──── size target? ───────┤
                     ▼                         ▼
          encode pass 1 ─▶ pass 2 ─▶ measure ─▶ accept ─▶ finalise (move, metadata,
                ▲                       │                 history, clipboard, notify)
                └──── optimiser retry ◀─┘
```

- **Fast paths:** "Lossless cut" (stream copy) and "Fast cut" (no filters: `-ss/-to` straight
  from the source into the final encoder) skip the intermediates and the mezzanine.
- **Intermediates** are keyed by a hash of (source path, mtime, in, out, filter graph, speed),
  like WebmGenerator's filter-hash files, but under `$XDG_CACHE_HOME/hasami/work/`. They are
  lossless (`libx264 -qp 0 -preset ultrafast`, or `ffv1` for 10-bit/alpha, + FLAC in MKV) to
  avoid WebmGenerator's double lossy generation.
- **The mezzanine** means size-target retries only rerun the final encoder, never the filters
  or the transitions.
- Filtergraphs are always passed as a file (`-filter_complex_script`, or `-/filter_complex`
  on ffmpeg ≥ 7), never on the command line.

### 4.2 Queue and runner

- A FIFO queue with N parallel jobs (default 1; heavy encoders already use all cores) plus a
  separate lane for light work (thumbnails, waveform, probes, analysis).
- Each step is one child process with stdin null, stdout for progress and stderr captured to a
  ring buffer (last 200 lines) for error reports.
- **Progress:** ffmpeg with `-nostats -progress pipe:1` gives key=value blocks (`out_time_us`,
  `total_size`, `speed`, `progress=continue|end`). Percent = out_time / expected duration of
  that step. The total job percent is weighted by step (cut 20 / pass 1 30 / pass 2 50,
  re-weighted per attempt). ETA comes from a smoothed `speed`.
- **Cancellation:** `q` on stdin is not an option (stdin is null), so we send SIGTERM (ffmpeg
  finalises the file), then SIGKILL after 3 s. Windows: `CTRL_BREAK_EVENT` to a new process
  group, then `TerminateProcess`. Temporary outputs are deleted on cancel.
- Results reach the UI through `AppHandle::update_if`. Jobs survive closing the window when
  exports are running (`keep_running()`, a tray/notification "2 exports running").
- **Finalise:** atomic rename into the output folder, write `WritingApp=Hasami x.y` and
  `title` metadata, add to the history (`$XDG_DATA_HOME/hasami/history.jsonl`), and optionally
  copy to the clipboard (Rune `ClipboardContent` with `files` + `image` for GIF/WebP) and send
  a desktop notification.

### 4.3 Size targeting

See FEATURES §4.5. `core::optimise` is a pure function over
`(target_bytes, tolerance, history of (bitrate, bytes))`, which makes it table-testable. The
estimate model (bitrate → bytes for a duration, minus container overhead per codec) also
powers the live size estimate in the UI.

## 5. yt-dlp integration

Hasami uses the configured yt-dlp executable or one on the system search path.
It passes `--ignore-config` and reads metadata and progress from the child process.
See [ytdlp.rs](../core/src/ytdlp.rs) for the argument lists.

- **Reddit posts** (`core/src/reddit.rs`): resolved before yt-dlp, whose own Reddit reader may
  take Reddit's re-encoded preview. The post's JSON comes from `curl` (one retry on 403/429),
  else from yt-dlp (`--dump-pages`, which is also how browser cookies are used, with nothing
  written to disk). yt-dlp then gets the original: the linked site, the DASH/HLS manifest of a
  Reddit video, or the `i.redd.it` file. `preview.reddit_video_preview` is the labelled last
  resort.
- **Quality:** the card's choice (default 1080p) caps the picture's shorter side
  (`-f bv*+ba/b -S lang,res:N`), so portrait 1080×1920 stays full size; audio only is
  `-f ba/b --extract-audio`.
- **Stopping:** yt-dlp leads a process group. Keep = SIGINT to the group, then (if yt-dlp left
  no finished file) a stream copy of the partial files into MKV; Discard = SIGTERM and remove.
- **Sections:** `--download-sections "*a-b" --force-keyframes-at-cuts` when the user picks a
  range before downloading.
- **Browser cookies** are optional. A managed yt-dlp installation, playlists and keyring
  logins are on the [roadmap](ROADMAP.md#next).
- **ffmpeg for yt-dlp:** pass `--ffmpeg-location` pointing at the ffmpeg Hasami resolved, so
  merges use the same binary.

## 6. Data formats

### 6.1 Targets (presets)

The built-in [target definitions](../data/targets.toml) document the TOML format.
A user target with the same ID overrides a built-in preset. Encoder recipes live in
`core/src/encode.rs`.

- **Formats.** A target has one encoder and container of its own, plus `formats` (others the
  platform takes) and `more_formats` (rarely right, shown under "More"). A format is an
  encoder in a container, written `vp9`, `x264` or `encoder:container`
  (`targets::Format`). The pick lives in the project (`format`) and in the Convert whole sheet;
  `Target::with_format` gives the target as it will be encoded (same limits and sound rule,
  the quality carried over to the other encoder's CRF scale). The sound codec follows the
  container: AAC in MP4, Opus in WebM (Vorbis with VP8).
- **4chan boards** (`core/src/fourchan.rs`). A target with `board = "tv"` takes its size,
  length and sound rule from <https://a.4cdn.org/boards.json> (`max_webm_filesize` capped by
  `max_filesize`, `max_webm_duration`, `webm_audio`). The list is fetched by `curl` (a
  process, like every tool) at most once a day, kept in
  `$XDG_CACHE_HOME/hasami/4chan-boards.json`, and applied by `targets::load`. No network, no
  curl, `HASAMI_OFFLINE=1` or a headless run: the last answer stays, else the built-in values
  (read from the list on 2026-12-04). An answer without boards is refused, so a captive
  portal can't wipe the limits. Settings → Targets shows the date and has "Check now".
- **Old ids** (`4chan-gif-vp8`, `4chan-gif-vp9`) resolve through `targets::canonical` in
  projects, settings and `hsm`.

### 6.2 Encoders and filters

[targets.rs](../core/src/targets.rs) defines encoders and their capabilities.
[encode.rs](../core/src/encode.rs) builds FFmpeg commands, including the filter graphs
for individual clips, sequences and grids. A general filter catalogue and keyframes are
[planned](ROADMAP.md#next).

### 6.3 Project files

A `.hasami` file is a JSON document. [project.rs](../core/src/project.rs) defines the schema,
including sources, clips, markers, soundtrack settings, sequences, grid layouts and export
choices. Projects can contain file paths and original download URLs. Review them before sharing.

## 7. Storage (XDG)

In `core/src/paths.rs`, an absolute `$XDG_*` value takes precedence over the home defaults.
macOS stores settings and data in `~/Library/Application Support/Hasami`, state in its `State` folder, caches in
`~/Library/Caches/Hasami`, the socket in `$TMPDIR`, output in `~/Movies/Hasami`
([MACOS.md](MACOS.md)); an absolute `$XDG_*` still wins, for test instances.

| Kind | Path | Contents |
|---|---|---|
| Config | `$XDG_CONFIG_HOME/hasami/` | `config.toml`, `targets/*.toml` |
| Cache | `$XDG_CACHE_HOME/hasami/` | `media/` (probe, thumbnails, waveform, scene cuts: capped, LRU), `work/` (intermediates, mezzanines: capped, LRU), `downloads/` |
| State | `$XDG_STATE_HOME/hasami/` | `autosave/` (`current`, `previous`, `damaged`, `sessions/`), `recent.json`, `hasami.log` (+ `.log.1`), `update.json`, window state |
| Runtime | `$XDG_RUNTIME_DIR/hasami.sock` | control socket (`HASAMI_CTL_SOCKET` overrides) |
| Output | `$XDG_VIDEOS_DIR/Hasami` (from `user-dirs.dirs`), else `~/Videos/Hasami` | finished clips |

Test isolation uses `HASAMI_TEST_INSTANCE=1`, scratch `XDG_*`, `HASAMI_CTL_SOCKET`,
`HASAMI_OFFLINE=1`. A headless run writes `config.toml` only with `HASAMI_TEST_INSTANCE` set.

**The log** (`core/src/log.rs`): the live window always logs at info level (session, tools,
opened files, mpv warnings and errors, exports, panics with a backtrace); `HASAMI_LOG=debug`
adds commands and mpv's verbose output, `HASAMI_LOG=off` turns the file off. It rotates at
1 MB. Home paths are written as `~` and links as their host only. `hasami --safe` starts
without restoring the session, with software decoding and a debug log.

**Autosave recovery** (`project::recover_autosave`): a good `current.hasami` is copied to
`previous.hasami` at start; a damaged one is set aside as `damaged.hasami` and the previous
session is restored instead. The autosave is also written when the window closes.

## 8. Control CLI `hsm`

The [CLI](../ctl/src/bin/hsm.rs) exchanges JSON lines over the app's Unix socket.
A second launch of Hasami sends its files to the running instance.

| Command | Effect |
|---|---|
| `hsm status` | Ask the running app about the project and jobs |
| `hsm open FILE` | Add a file or link to the running app |
| `hsm show` / `hsm quit` | Control the app window |
| `hsm export [--target ID] [--format F]` | Export clips from the open project |
| `hsm targets` | List presets and formats |
| `hsm panorama FILE --from T --to T [-o OUT.png] [--smooth] [--no-crop]` | Stitch a pan into one PNG without the app |
| `hsm doctor` | Check external tools, libmpv and encoders |

**Batch conversion** runs in the app or on its own.

`hsm batch --target ID [--size S] [--out DIR] [--parallel N] [--first SECS]
[--template T] [-r] [--standalone] [--detach] FILES/DIRS`. `hsm` finds the files
(`core::batch::scan`), then sends `{"cmd":"batch","items":[…],"target":…}`; the app plans the
names, queues the items in the Batch sheet's runner and replies with `data.ids`. `hsm` then
polls `{"cmd":"batch_status","ids":[…]}` (the reply's `data` is one `ItemStatus` per item) and
prints progress lines. When no app answers, `hsm` runs `core::batch::Runner` itself. Replies
gained an optional `data` field; older replies still parse.

`core::batch`: `scan` (videos in folders), `render_name` / `plan_names` (templates, no
collisions), `plan` (files × rule → `Task`s), `Runner` (a queue with N on-demand worker
threads; per item: ffprobe, then `jobs::export_blocking` with explicit file names and
`-threads`; events `Started`, `Probed`, `Step`, `Progress`, then one of `Done` / `Failed` /
`Cancelled`). `ExportSpec` gained `names`, `threads` and `grid`; `encode::grid_args` builds
the `xstack` + `amix` graph.

`core::grid`: `GridLayout` is the project's grid, a tree of `Node`s
(weight, direction, children; a cell has none and lists the clip ids it plays in order) with
gap, pad colour, fit, length, audio and shape. `GridLayout::spec(order)` turns it into the
export's `GridSpec` (each cell's clips as indices into `ExportSpec::clips`); `cells_px` lays
the cells out in even pixels, `layout` in the editor's points with its dividers.
`encode::grid_graph` draws every cell (`clip_head`, fit or fill, `concat` of a cell's clips,
`tpad` / `trim` / `loop` or the clips read again), stacks them with `xstack` (positions in
pixels, `fill` = pad colour) and picks the sound (`grid_heard`; `jobs` settles "Loudest cell"
first with `volumedetect`, `encode::grid_loudest`).

## 9. External tools and versions

| Tool | Needed for | Minimum | AUR (`hasami`, `hasami-bin`) | AppImage | macOS app | Windows (later) |
|---|---|---|---|---|---|---|
| ffmpeg + ffprobe | everything | 7.0 | `depends=ffmpeg` | bundled: FFmpeg 9.1 GPL, BtbN's shared build | bundled: FFmpeg 9.1 GPL, built from source with libass | bundled |
| libmpv | preview | 0.35 (render API SW) | `depends=mpv` | bundled: mpv 0.42 built against that FFmpeg | bundled: the same, built on the Mac | bundled |
| gifski | best GIFs | 1.10 | `optdepends` | bundled (1.34, crates.io) | bundled (1.34, crates.io) | bundled |
| yt-dlp | URL sources | recent | `optdepends` | the system's | the system's (Homebrew or yt-dlp's own binary) | the system's |
| curl | 4chan limits, Reddit, update check | any | `depends` | the system's | macOS's own | the system's |

Bundled tools live in a `tools` folder beside the binary (`usr/lib/hasami/tools` in the AppImage,
`Contents/MacOS/tools` in the app) and are found before `PATH` (`core::tools::bundled_dir`); the
same folder goes first in the `PATH` of every process Hasami starts, so yt-dlp merges formats with
the same ffmpeg. libmpv is looked for in `lib/` beside the binary (Linux) or in
`Contents/Frameworks` (macOS) before the system's (`media/src/mpv/ffi.rs`). A setting
(`ffmpeg_path`) still overrides the bundled ffmpeg.

yt-dlp is never bundled: sites change every few weeks, and a copy frozen inside a read-only AppImage
or a signed app can't update itself.

Hardware encoders are probed at start (cached per ffmpeg build and GPU): list
`ffmpeg -hide_banner -encoders`, then a 1-frame test encode per candidate (`h264_nvenc`,
`hevc_nvenc`, `av1_nvenc`, `*_videotoolbox`, …). Only working ones are offered.

## 10. Packaging

[RELEASING.md](RELEASING.md) has the procedure, the sizes and the checks.

- **install.sh:** `PREFIX=~/.local`, checks cargo, the Vulkan loader, ffmpeg, ffprobe and libmpv
  (warns about yt-dlp and gifski), refuses while Hasami runs, installs `hasami`, `hsm`, the desktop
  file, icons, MIME type and licence notices, `--uninstall`.
- **AUR `hasami`** (from the release tarball) and **`hasami-bin`** (the two binaries from the
  AppImage): the system's FFmpeg and mpv (`packaging/aur*/PKGBUILD`).
- **AppImage** (`packaging/appimage/`, built in an ubuntu:22.04 container: glibc 2.35 or newer;
  appimagetool, the type2 runtime and FFmpeg pinned by sha256 in `packaging/tools.env`; zsync
  update info `gh-releases-zsync|hanami117|hasami|latest|Hasami-x86_64.AppImage.zsync`): Hasami,
  FFmpeg's programs and libraries, libmpv, libass, gifski. glibc, libstdc++, the graphics stack,
  fontconfig/freetype/harfbuzz, ALSA and libpulse stay the system's.
- **macOS** (`packaging/macos/build.sh`): Hasami.app and a disk image, ad hoc signed, not
  notarised; FFmpeg, libmpv, gifski and every library they need copied into the app and relinked
  to `@rpath`; nothing outside the app but `/usr/lib` and `/System` (the build checks it).
- **Releases** (`packaging/release.sh`, `.github/workflows/release.yml`, `packaging/macos/release.sh`):
  tag = Cargo version + BUILD, CHANGELOG section required; CI builds the Linux files and a draft;
  the Mac adds the DMG; publishing and the AUR push are manual workflow runs.
- **Update notice:** each release carries `latest.json`; the app reads
  `https://github.com/hanami117/hasami/releases/latest/download/latest.json` once a day with curl
  (off in Settings → About; `HASAMI_UPDATE_URL` overrides) and never downloads anything itself.
- **Desktop file:** `Categories=AudioVideo;Video;AudioVideoEditing;`, the video MIME types and
  `application/x-hasami-project`, `StartupWMClass=io.github.hanami117.hasami`; AppStream metainfo
  in `packaging/io.github.hanami117.hasami.metainfo.xml`.

## 11. Testing

See [Contributing](../CONTRIBUTING.md) for build, test and headless rendering commands.
The [media tests](../media/tests) check exact seeks and playback. The
[core integration tests](../core/tests) generate media locally, render exports and use
ffprobe to check the resulting streams. See the [roadmap](ROADMAP.md#lightness-budgets)
for performance targets.
