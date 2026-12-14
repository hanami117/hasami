# Hasami: feature inventory of WebmGenerator

This design inventory compares [WebmGenerator](https://github.com/dfaker/WebmGenerator)
with plans for Hasami. See the [roadmap](ROADMAP.md) for implementation status.

The December 2026 inventory covers about 23,400 lines of Python/Tkinter, two mpv Lua scripts
and JSON data files. WebmGenerator uses MPL-2.0
(see [LICENSING.md](LICENSING.md)).

Each feature gets a **verdict**:

- **PORT**: same behaviour, new UI.
- **IMPROVE**: keep the idea, redesign it (UX, reliability, or a better tool).
- **DROP**: leave it out, with the reason given.
- **LATER**: worth keeping, but not before 1.0.

In the ffmpeg columns, `…` stands for arguments that change with the clip.

---

## 0. Summary

| Area | Count in WebmGenerator | Hasami plan |
|---|---|---|
| Screens / tabs | 3 tabs (Cuts, Filters, Merge/Encode) + about 14 modal dialogs | 4 screens (Library, Cut, Look, Export) + Queue drawer |
| Video filters | ~47 hand-written (`filterSpec.py`) + 136 JSON video | Curated ~40 "first class" + searchable "all ffmpeg" catalogue |
| Audio filters | 65 JSON (+2 mixing) | ~10 curated, rest in the catalogue |
| Post filters | 6 (`postFilters/*.txt`, raw filtergraph snippets) | "Finishing looks", rewritten as specs |
| Filter templates | 1 ("4 Second Header Text") | Generalised: user-saved filter stacks |
| Output encoders | 9 built-in + JSON spec encoder (2 specs shipped) | 9 targets, one data-driven encoder engine |
| Encode presets | 4 built-in + 7 JSON (4chan ×4, Discord ×3) | Refreshed preset library, limits updated |
| Merge styles | 6 | 6, renamed |
| Transitions | 44 xfade + 6 cycling combos | All xfade transitions + cycles, with a live preview |
| Size optimisers | 3 (Linear, Nelder-Mead early exit / exhaustive) | 1 smart bisection + an optional quality floor |
| Analysis scans | 9 (scene, loudness, VAD, loops ×3, similar sounds, representative, autocrop) | 7 ported, 2 dropped |
| Settings | ~60 keys in `configuration.json` | ~25 in the UI, the rest internal |

**Proposed drops:** Windows-only screen capture (gdigrab/ddagrab), the "boring mode" boss key,
`pigo` face detection (an external Go binary), the webrtcvad Python VAD (replaced by an ffmpeg-native
approach), Tk-specific player-background options, the Nelder-Mead optimisers (folded into one
better search), the `ytdlpCreds.json` plain-text credentials file, the mpv `--wid` embedding
(the root cause of the Linux breakage, see ARCHITECTURE.md), the in-app "update yt-dlp" button
for distro installs (kept for bundled installs only), and the unused Rank images.

---

## 1. Global shell

| Feature | What it does | Tools / flags | Verdict |
|---|---|---|---|
| Tabbed workflow | Cuts → Filters → Merge, each tab with its own mpv instance embedded via `wid` | python-mpv `MPV(wid=…)` | **IMPROVE**: one shared preview surface that moves between screens (ARCHITECTURE §3). |
| Drag and drop | Drop files or URL text onto the window (tkinterdnd2) | – | **PORT**: drop files, folders, URLs, `.hasami` projects. |
| Projects | Save/Open `*.webgproj` JSON (loaded files, subclips, marks, filters, sequence) | json | **IMPROVE**: versioned `.hasami` JSON (serde), relative and absolute paths, a "missing source" relink dialog (replaces `loadRelativeCopyOnFileNotExists`). |
| Autosave | `autosave.webgproj`, "Load last autosave", optional auto-load | – | **PORT**: autosave to `$XDG_STATE_HOME/hasami/autosave/`, offer restore on start. |
| Recent files/projects | Menu of recently opened items | – | **PORT** |
| CLI arguments | `webmGenerator.py file [startSeconds]` or a project file | – | **IMPROVE**: `hasami [files|urls|project]`, plus `hsm` control CLI. |
| Version check | Hits GitHub releases, shows "new version" in a menu | GitHub API | **IMPROVE**: a `latest.json` update notice. |
| Always on top, fullscreen | Window toggles | Tk | **PORT** (fullscreen yes; always-on-top only where the compositor allows). |
| Dark mode flag | `darkMode` option on a light Tk theme | ttk | **DROP**: Hasami is dark-first, with an optional light theme from the shared theme. |
| Boring mode (Ctrl+B) | Boss key: covers the UI with a fake black screen | Tk | **DROP**: a gimmick. Minimise works. |
| Help overlay (Ctrl+Shift+?) | Per-tab HTML help text | `helptextTemplate.html` | **IMPROVE**: in-app shortcut sheet (`?`), with contextual hints. |
| Global status bar + progress | Text and progress fed by all services | callbacks | **IMPROVE**: Queue drawer with per-job progress, ETA, pass number. |
| Temp folders | `tempVideoFiles`, `tempDownloadedVideoFiles` in the CWD, deleted at exit | – | **IMPROVE**: `$XDG_CACHE_HOME/hasami/{work,downloads}` with a size cap and a "clean" button. Never write next to the binary. |
| Free-space check | "Checking free space..." menu entry | psutil | **PORT**: shown in the Export footer. |

## 2. Cuts screen (source loading + subclip selection)

### 2.1 Loading sources

| Feature | What it does | Tools / flags | Verdict |
|---|---|---|---|
| Load video files | Multi-select, optional shuffle prompt (`askToShuffleLoadedFiles`) | ffprobe-like parse of `ffmpeg -i` stderr (`ffmpegInfoParser.py`) | **IMPROVE**: real `ffprobe -print_format json -show_streams -show_format`. Drop the shuffle prompt (make it a list action). |
| Source list | List of loaded videos, click to switch, remove, "Remove and delete file" | – | **PORT**: Library rail with thumbnails, duration, codec chip, subclip count. |
| Load image as static video | Asks for a duration, renders a still clip | `ffmpeg -loop 1 -i img -t D …` | **PORT** |
| Load from URL (yt-dlp) | See §7 | yt-dlp | **PORT/IMPROVE** |
| Clipboard watcher | Background thread polls the clipboard and auto-downloads URLs | Tk clipboard | **IMPROVE**: opt-in, with a toast "URL detected, add?" (no silent downloads). |
| Screen capture | gdigrab / ddagrab (Windows only) + NVENC | `ffmpeg -f gdigrab` | **DROP** for 1.0: Windows-only. Linux would need the xdg-desktop-portal ScreenCast + PipeWire path, which is a separate product. Note as a LATER idea. |
| Delete all downloaded files | Clears the download folder | – | **PORT** (Settings → Storage). |

### 2.2 Timeline and player

| Feature | What it does | Tools / flags | Verdict |
|---|---|---|---|
| Embedded mpv player | Loop, mute, OSC, `autofit_larger=1280`, observes `time-pos`, `duration`, `pause`, `fps` | libmpv via python-mpv, `wid` embedding | **IMPROVE**: libmpv render API into our own GPU surface (ARCHITECTURE §3). |
| Timeline scrub | Click/drag anywhere to seek | mpv `seek absolute` | **PORT**: GPU timeline, `hr-seek` exact frames while paused. |
| Zoom + scroll | Mouse wheel zooms, a top bar pans the zoomed view | – | **IMPROVE**: pinch/ctrl-wheel zoom around the cursor, momentum panning, minimap strip. |
| Thumbnail strip | Timeline background thumbnails (`generateTimelineThumbnails`) | `ffmpeg -ss T -i … -frames:v 1 -vf scale` per frame, worker pool | **IMPROVE**: one decoder pass per zoom level, cached on disk (§ARCH 3.5). |
| Hover previews | Frame previews when hovering subclip edges (`generateRIDHoverPreviews`) | ffmpeg single frames | **IMPROVE**: always-on hover filmstrip tooltip from the thumbnail cache. |
| Audio waveform ("spectra") | General waveform; "voice" and "speech" variants pass audio through `arnndn` RNNoise models first | `ffmpeg -ac 1 -af arnndn=model.rnnn,loudnorm,aresample -f data -` | **PORT**: waveform by default (computed once, multi-resolution peaks). Keep the RNNoise "voice-isolated" waveform as a toggle (the `.rnnn` models are data, see LICENSING). |
| Subclip (range) blocks | Blue start / red end handles, green middle bar; drag either end or the whole block; mouse wheel on the bar shifts it | – | **PORT** with new visuals: rounded clip pills, magnetic snapping to marks/scene cuts/playhead/other clips. |
| Selected handle + arrows | Selected marker moves ±1 frame with ←/→ | `frame-step` / exact seek | **PORT** |
| Drag offset | While dragging a whole block, preview seeks `defaultDragOffset` back from the end (ctrl: forward from start) | – | **PORT** as a setting ("preview pre-roll"). |
| Seek speeds | Normal / fast (shift) / slow (ctrl+shift) multipliers | – | **PORT** |
| Clamp seeks to FPS | `clampSeeksToFPS` rounds to frame boundaries | – | **IMPROVE**: always frame-quantised; time shown as `hh:mm:ss.ff` or frame number. |
| Interest marks | Manual marks + scene-change marks on the timeline | – | **PORT** ("markers"; colours by kind). |
| Keyboard cutting | `b` add block of slice length centred on playhead; `v` start/end a free range; `c` split block at playhead; `m` merge overlapping blocks in the pending range; `d` delete block (or all in pending range); `q`/`e` previous/next source; `r` random source; `space` play/pause | Tk binds | **PORT**, extended into the keyboard map in UI.md (I/O marks, J/K/L shuttle). |
| Context menu on a block | Add / delete / clone / copy / paste timestamps; double or halve length; expand to the neighbouring interest marks; edit subclip (exact numbers); add subclip to interest marks; "move centre on highest inter-frame difference" (start/middle/end); loop tools; find similar sounds | see §5 | **PORT** all, as a radial/context menu plus command palette entries. |
| Edit subclip modal | Type exact start/end/duration, label, sequence group | – | **PORT** as an inline inspector, not a modal. |
| Add subclip by text range | Parses `1:23 to 1:48.2`, `12s - 13.5s`, many formats, optional "negative from end", or N subclips spread over a range | regex | **PORT** (command palette: "Add range…"). |
| Split into N equal / into subclips of N s | Bulk split utilities | – | **PORT** |
| Fill gaps between subclips | Adds subclips covering the gaps | – | **PORT** |
| Clear all subclips / marks on clip | – | – | **PORT** (with undo). |
| Slice settings panel | Slice length, target length, target trim (expected crossfade loss), drag offset | – | **PORT** into a compact "Budget" chip: total selected, % of target, minus transition overlap; turns red when over. |
| Volume control | Preview volume | mpv `volume` | **PORT** |
| Screenshot | Saves the current frame to the temp folder | mpv `screenshot-to-file` | **IMPROVE**: "Copy frame" to the clipboard + save PNG. |
| Crop/rect tools on the player | Drag a rect on the video (for crop, delogo, overlays…), aspect presets (1:1, 4:3, 16:9, 16:10, 2:1, 9:16, match), scale to 720/1080, fit screen | mpv Lua `screenspacetools.lua` drawing ASS overlays | **IMPROVE**: drawn natively in Rune over the preview texture (no Lua/ASS round trip). |
| Registration marks, sketch, vector lines | Crosshair/h-line/v-line guides, freehand sketch overlay, rotate-to-line alignment (ctrl+shift drag), XY warp target | `screenspacetools.lua` | **PORT** guides and rotate-to-line; sketch is **LATER**. |

### 2.3 Undo

WebmGenerator has **no undo**. **IMPROVE**: Hasami gets a command-based undo/redo stack for every
edit to the project model (cuts, marks, filters, sequence).

## 3. Filters screen ("Look")

| Feature | What it does | Tools / flags | Verdict |
|---|---|---|---|
| Per-subclip filter stack | Add filters from a dropdown; remove/enable/reorder; edit params | builds an ffmpeg `-filter_complex` chain | **PORT** |
| Live filtered preview | mpv plays the clip with the filter chain applied | mpv `vf=lavfi=[…]` / `lavfi-complex` | **PORT**: same trick via libmpv (`vf add lavfi=[…]`); fall back to a still-frame preview from ffmpeg for filters mpv can't run live. |
| Filter preview stills | Per-filter thumbnails (`getFilteredScreenshot`) | `ffmpeg -ss T -i … -vf CHAIN -frames:v 1` | **PORT** (filter browser cards show the effect on the current frame). |
| Param types | `float`, `int`, `cycle` (enum), `string`, `file` (font/image/audio/subtitle), `filename`; `range`, `inc`, `rectProp` (bind to the drawn rect) | – | **PORT**: same schema (see ARCHITECTURE §6), richer widgets (sliders with fine drag, colour picker instead of a 140-name cycle, font picker). |
| Filter presets | Some filters ship presets (e.g. Draw text: "Corner filename white", "Centered large white/violet") | – | **PORT** |
| Keyframed params ("T" / "S" buttons) | Switch a param to timeline mode; lower timeline shows keyframes; ↑/↓ add or increment a keyframe; `N` jump to the biggest gap; `I` add 0-23 spline in-betweens per second; ctrl+←/→ jump between gap midpoints | Generates ffmpeg expressions / `sendcmd` (`_commandVar`) | **IMPROVE**: real keyframe lanes with easing curves (linear, ease, hold, Catmull-Rom); compiled to `sendcmd` files or piecewise expressions. |
| Rect-driven params | x/y/w/h bound to a rectangle drawn on the preview | Lua overlay | **PORT** natively. |
| Face-detect helpers | "Add rect from face detector", "Centre selected rect", "Align eyes horizontal" | `pigo` Go binary + cascade files | **DROP** for 1.0: needs an external binary, Windows paths hard-coded. **LATER**: an ONNX face model via `ort` if users want it. |
| Copy / paste / clear / append-to-all | Filter stack clipboard per subclip | – | **PORT** (+ "apply to selected clips"). |
| Filter templates | `filterTemplates/*.json`: saved stacks (shipped: "4 Second Header Text" = drawbox + drawtext ending at 4 s) | – | **IMPROVE**: "Save stack as look", user looks in `$XDG_DATA_HOME/hasami/looks/`. |
| Quick filters | `quickFilters` option: pinned filter shortcuts | – | **PORT** as favourites. |
| Autocrop | Detect black bars | `ffmpeg -ss S -i … -t 1 -vf cropdetect -f null -` | **PORT** (one-click "Remove black bars"). Implemented: 20 samples, the most common area, letterbox / pillarbox / windowbox, a warning when the bars change; also on open and in Convert / `hsm batch --remove-bars`. |
| VR 360 → flat | v360 filter + head-tracking modal: play in mpv, record mouse-look yaw/pitch/roll/zoom as keyframes | `v360` filter + `vrscript.lua` | **LATER**: niche, but the keyframe recorder idea is solid. |
| Speed per clip | `perClipSpeedAdjustment` | `setpts` + `atempo` chain | **PORT** |
| Subtitles burn-in | "Subtitles" filter with `.srt`; the subclip range is cut out of the SRT so timings match | `subtitles=filename=…:force_style=…`; `subtitleCutter.py` trims SRT | **PORT** (SRT/ASS/VTT, via ffmpeg's own subtitle filter after re-timing). |
| Extract subtitles | Modal: choose a subtitle stream, optionally strip hardcoded font attributes, export `.srt` | `ffmpeg -i … -map 0:s:N out.srt` | **PORT** |

### 3.1 Filter catalogue (by category, from `filterSpecs.json` + `filterSpec.py`)

Hand-written in `filterSpec.py` (~47): Pallet Reduce, Draw Box, **Crop**, VHSish Effect, Scale Down,
Pad by Border, Pad in Frame, Lagfun, Perspective, Zoom PiP (+ feathered squircle), Gaussian blur
(whole / inside or outside a squircle mask), Hue inside/outside a mask, Trans Text, Invert,
Colour temperature/contrast/correct/balance, **Reverse**, Amplify, Vibrance, Posterize area,
Flip area, Box blur area, **Subtitles**, **VR 360**, **Overlay** (+ delay, + squircle mask,
+ blend), **Scale**, Tonemap+zscale to bt709, Curves, Colour key, Chroma shift, Add ROI, Lens
correction, Rainbow, **Rotate**, Spin, **Loop**, Grayworld, Manual expression, **Draw text**.

JSON (`filterSpecs.json`, 201 entries, 118 with timeline support):

| Category | n | Examples |
|---|---|---|
| Audio filters | 65 | compressor, loudnorm, dynaudnorm, speechnorm, equalizer, bass/treble, highpass/lowpass, de-esser, dialogue enhance, rubberband, echo, chorus, flanger, gate, afftdn/anlmdn denoise, volume |
| Audio mixing | 2 | amix, sidechain compress |
| Colour manipulation | 29 | colormatrix, colorspace, eq, geq (RGB/YCbCr), histeq, normalize, palettegen/paletteuse, selectivecolor, tonemap, huesaturation, monochrome |
| Visualisation | 14 | histogram, waveform, vectorscope, oscilloscope, showwaves, codecview |
| Resize/pad/crop | 12 | setsar/setdar, epx, hqx, xbr, super2xsai, zoompan, zscale, DNN super-res |
| Timing | 12 | fps, framerate, minterpolate, decimate, fade, trim, framestep, thumbnail |
| Overlay/text/masks | 9 | delogo, removelogo, drawtext full, drawgrid, fillborders, zoompan-centre |
| Denoising | 9 | bm3d, dctdnoiz, deblock, nlmeans, hqdn3d-like, vaguedenoiser, removegrain |
| Filter effects | 9 | edgedetect, noise, unsharp, vignette, pixelize, frei0r, random |
| Deinterlacing | 8 | bwdif, yadif, kerndeint, mcdeint, interlace |
| Frame/pixel reordering | 7 | tiltandshift, weave, shuffleframes/pixels/planes, scroll |
| Blur and blending | 6 | bilateral, boxblur, dblur, gradfun, sab, smartblur |
| Postprocessing | 6 | fspp, pp, pp7, spp, uspp, vpp_qsv |
| Stabilisation | 4 | deshake, dejudder, vidstabdetect/transform |
| Metadata | 3 | metadata, sendcmd, sidedata |
| Flip/basic | 4 | hflip, vflip, hue/sat/brightness, transpose |
| VR & 3D | 2 | stereo3d, "wiggle 3D" |

**Verdict:** IMPROVE. Two tiers:

1. **Curated (~40)**, with hand-tuned widgets and good defaults: crop, scale, pad, rotate/flip,
   speed, reverse, loop (boomerang), text, overlay/watermark, blur (+region), delogo, colour
   (eq/curves/temperature/vibrance/huesat), LUT (`lut3d`, new), denoise, deband, sharpen,
   stabilise (vidstab 2-pass), deinterlace, fade in/out, subtitles, tonemap HDR→SDR, autocrop,
   chroma key, vignette, pixelate, plus audio: volume, normalise (loudnorm 2-pass), fade, mute
   range, denoise (afftdn/arnndn), speech norm, high/low-pass, compressor.
2. **Catalogue**: every other spec, loaded from the MPL-2.0 `filterSpecs.json` data file
   (kept in `data/webmgenerator/`), searchable, with a generic param editor. Specs whose
   filter isn't in the user's ffmpeg build (`ffmpeg -filters`) are hidden automatically.
   Hardware-only ones (QuickSync `*_qsv`) are hidden on hardware without it.

Dropped from the catalogue: `frei0r` (plugin path roulette), DNN processing / DNN super-res
(needs model files the user won't have), visualisation filters as *output* filters (they stay
available as a preview "scope" overlay, which is what they're useful for).

## 4. Merge / Export screen

### 4.1 Merge styles

| WebmGenerator name | What it does | ffmpeg core | Hasami |
|---|---|---|---|
| Individual Files | Each subclip → its own output file | per-clip cut + encode | **PORT** ("Separate clips") |
| Sequence | Join clips in order with optional transitions | intermediates → `xfade` + `acrossfade` chain, or `concat=n=N:v=1:a=1` when the transition is 0 | **PORT** ("Sequence") |
| Grid | Pack clips into a masonry grid of columns/rows of variable size; audio merge mode; loop or end on shortest; pad colour and width | custom `Brick`/`Stack` layout → `scale`, `pad`, `hstack`/`vstack`/`xstack`, `amix`, `loop` | **IMPROVE** ("Grid"): visual drag-to-arrange grid editor, live layout preview. *Round 5: fixed 2×1, 1×2, 2×2 with equal cells, mixed sound, last frame held. The grid editor supports custom layouts.* |
| Stream Copy | No filters or re-encode, cut + join | `-c copy`, concat demuxer | **PORT** ("Lossless cut"), with a keyframe-snap warning. |
| Full Source Reencode | Ignore cuts and filters, re-encode the whole source to the target | single pass | **PORT** ("Convert whole file") *Round 5: the Batch sheet and `hsm batch` do this for many files at once.* |
| Clip Reencode | Ignore filters, re-encode cut segments straight from the source (no temp files) | `-ss/-to` + encode | **PORT** ("Fast cut", default for clips without filters) |

### 4.2 Sequence options

| Feature | Details | Verdict |
|---|---|---|
| Sequence editor | Order clips (arrows), remove/re-add from "available cuts", per-clip preview thumbnails; auto-filled on first visit | **IMPROVE**: drag-and-drop storyboard strip with animated reordering. *Done: a sequence timeline with clip blocks, trims, transitions as overlaps, the soundtrack at its length and playback of the real result.* |
| Transition duration + style | 44 `xfade` transitions (fade, fadeblack/white/grays, wipe×8, slide×4, smooth×4, circle×3, diag×4, h/v slices, squeeze, zoomin, pixelize, radial, dissolve, distance, hblur…) + 6 cycling combos | **PORT** + animated thumbnails per transition, "random" and "cycle" modes. *Partly done: Cut + 8 styles with moving thumbnails, a transition per join, a typed length; left: the other 36 styles, random and cycle.* |
| Loop start and end | Crossfades the end back into the start for seamless loops (`loopStartAndEnd`) | **PORT** ("Seamless loop") |
| Speed adjustment | Whole output 0.5-2×, `setpts` + chained `atempo`; optional `minterpolate` (`interpolateSpeedChange`, flags `mi_mode=mci:mc_mode=aobmc:…:fps=30`) | **PORT** |
| Size match strategy | "Rescale to largest with black bars" / "Rescale to largest and centre crop smaller" | **PORT** (+ "blur-fill bars", a modern look). *Done: Fit, Crop, Blur fill; the size is the first clip's.* |
| Audio override (dub) | Replace or mix an external audio track with delay and bias (`audioOverride`, `audiOverrideDelay`, `audioOverrideBias` → weighted `amix`) | **PORT** ("Soundtrack"), **done**: per clip too, plus start in file, loop, volume and fade out; heard in the preview. |
| Sequence preview + audio sync | Modal player for the assembled sequence with music track; "Audio Sync Specification Planner" lays out cuts against a loaded song | **IMPROVE**: preview built into the storyboard; beat detection for cutting to music is **LATER**. |
| Sequence groups | `seqGroup` per clip, used as grid columns | **PORT** (grid editor): a cell plays a list of clips in order. |

### 4.3 Output options

| Option | Values in WebmGenerator | Verdict |
|---|---|---|
| Output format | `mp4:x264`, `mp4:x264_Nvenc`, `mp4:H265_Nvenc`, `mp4:AV1` (SVT), `webm:VP8`, `webm:VP9`, + custom specs (`H265 mp4` libx265, `VP9 10bpp`), `gif`, `gifski`, `apng` | **IMPROVE** (§4.4) |
| Maximum file size (MB) | 0 = unlimited | **PORT**: headline control. |
| Bitrate control | Average / Limit Maximum (`-maxrate`) / Constant (`-minrate=-maxrate`) | **PORT** (advanced). |
| Initial / max bitrate | `initialbitrate`, `maximumBitrate` | **IMPROVE**: computed automatically from duration and budget; advanced override. |
| Limit largest dimension | 13 presets: 3840 4K, 2560 QHD, 2048 2K, 1920 FHD, 1600 HD+, 1440, 1280 720p (default), 1024 XGA, 960 qHD, 854 480p, 720 NTSC, 640 nHD, 480 SD; scale `…min(maxDim,iw)…`, pad to even | **PORT** |
| Audio channels + rate | Stereo / Mono (default, 64 kbps) / No audio (+ hidden "copy source") | **PORT** + "Copy" exposed when the codec is compatible. |
| Minimum PSNR | If the encode's PSNR is below the floor, shrink dimensions (`defaultPSNRWidthReductionFactor`) and retry | **IMPROVE**: "Quality floor" which lowers resolution or fps before dropping quality; uses ffmpeg's `-flags +psnr` stats like the original, VMAF optional when libvmaf is available. |
| Optimiser | Linear search / Nelder-Mead early exit / Nelder-Mead exhaustive | **IMPROVE** (§4.5) |
| Post-processing filter | `postFilters/*.txt` raw snippets appended to the graph: add QR code, chroma shift, mirror, neon edge, rainbow, VHS-ish clean | **IMPROVE**: rewrite as "finishing looks" specs (the QR one depends on a GIF asset, drop it). |
| Filename prefix / automatic naming | Prefix guessed from source names; auto-increment free name | **PORT**: template `{source}-{start}-{preset}`. |
| Title metadata | `title=prefix + " WmG"`, `WritingApp=WebmGenerator vX`, `DateUTC` | **PORT** with `WritingApp=Hasami x.y`; suffix optional. |
| Profiles | Load/save named option sets (`customEncodeprofiles`), editable flag | **IMPROVE**: preset system (§4.6). |
| Advanced encode flags modal | Force "best" deadline; disable VP9 column tiling; force 18 fps GIFs; force fixed fps for all encodes; PSNR running average + sample counts; constant-quality mode (CQ/CRF search instead of bitrate); qmax override; SVT-AV1 preset; bitrate constraint mode | **PORT** into an "Advanced" disclosure in Export, per encoder. |
| Output folder | `finalVideos/` next to the script | **IMPROVE**: `$XDG_VIDEOS_DIR/Hasami` by default, configurable, "Reveal in folder", "Copy to clipboard". |
| Completed-clips panel | "Toggle completed frame": list of finished encodes, play, delete | **IMPROVE**: Queue drawer "Done" section with an inline player, copy-file / copy-path / drag-out. |

### 4.4 Encoders

All encoders follow the same two-stage pipeline: (1) **cut + filter each subclip into an
intermediate** `tempVideoFiles/{i}_{name}_{start}_{end}_{filterHash}_{run}_{nv}.mp4`, cached by an
MD5 of the filter strings (`libx264 -preset veryfast` or `h264_nvenc -preset losslesshp`,
`-pix_fmt yuv420p10le`), then (2) **join/compose + final encode**, retried by the size optimiser.
The filtergraph is written to a file and passed with `-filter_complex_script`.

| Encoder | Key flags | Verdict |
|---|---|---|
| WebM VP8 | `libvpx`, 2-pass (`-pass 1/2 -passlogfile`), `-crf 4 -b:v BR -bufsize 2×BR`, `-auto-alt-ref 1 -lag-in-frames 25 -deadline best -cpu-used 16 -slices 8`, `-flags +psnr`, audio `libvorbis` 44.1 kHz, `-qmax 50` when unlimited | **PORT** (still needed: some boards prefer VP8). Audio → libopus. |
| WebM VP9 | `libvpx-vp9`, 2-pass, `-row-mt 1 -tile-columns N`, `-auto-alt-ref`, `-lag-in-frames`, `-aq-mode`, opus audio | **PORT**: default WebM encoder. |
| VP9 10-bit (spec) | profile 2 `yuv420p10le`, `-enable-tpl 1`, `-arnr-*` | **PORT** as a quality option on VP9. |
| MP4 x264 | `libx264`, 2-pass, `-preset slower` (`mp4Libx264TuneParam`), `-movflags +faststart`, AAC | **PORT** |
| MP4 x264 NVENC | `h264_nvenc -preset hq -tune hq`, optional `-hwaccel cuda` | **IMPROVE**: generic hardware encoder detection: NVENC, VAAPI (`h264_vaapi`), QSV, VideoToolbox (macOS), AMF (Windows). Probe by test-encoding one frame at startup. |
| MP4 H.265 NVENC | `hevc_nvenc` | **IMPROVE** as above + software `libx265` (from the custom spec). Implemented (both, `hvc1` tag, "HEVC small" preset, detection with a test encode). |
| MP4 AV1 | `libsvtav1 -preset N` | **PORT** + hardware AV1 (`av1_nvenc` on RTX 40, `av1_vaapi`) where present. Implemented: SVT-AV1, libaom and av1_nvenc, WebM or MP4, "AV1 small" preset (VAAPI later). |
| GIF (ffmpeg) | `fps=18` optional, `scale=…:flags=area`, `split → palettegen=stats_mode=diff → paletteuse=dither=floyd_steinberg`; size targeting by **dimension** (`area = maxBytes/(dur×fps)`, width from that) | **PORT** with better defaults (`bayer` dither option, `max_colors`). |
| gifski | ffmpeg → PNG frames → `gifski --extra --width W -o out.gif -` | **PORT** when `gifski` is installed (optional dependency); it gives the best GIF quality. |
| APNG | `-f apng -plays 0` | **PORT** |
| Spec encoder | JSON `customEnoderSpecs/*.json`: `commandBlocks` with `cmds`, `conditions` (`["audioChannels","contains","Mono"]`), `altCmds`, `selection` (user-tunable int or option list), placeholders `{br}`, `{audoBitrate}`, `{encoderStageThreads}`, `{tileColumns}`, `{metadata_title}`, `multi-pass-encode` | **IMPROVE**: becomes *the* encoder engine. Every built-in encoder is a spec in TOML, user specs go in `$XDG_CONFIG_HOME/hasami/encoders/`. Same idea, typed and validated, conditions as a small enum, not string matching. |
| New: WebP (animated) | – | **NEW** (`libwebp_anim`; good GIF replacement for Discord/Telegram). |
| New: Opus/MP3 audio-only | – | **NEW** (cheap: "extract audio clip"). |

### 4.5 Size targeting (the optimisers)

How it works in WebmGenerator:

- `sizeLimitMax = MB×1024²`, `sizeLimitMin = max × (1 − allowableTargetSizeUnderrun)` (0.15 by
  default, VP8 used 0.25), target = midpoint.
- Initial bitrate = `(targetBytes/dur − audioBytes/dur) × 8`.
- **Linear**: encode, then `br ×= target/size`; once it has seen both an over and an under
  result, bisect between the best bounds; early exit if the first pass already fits;
  `maxEncodeAttempts` = 6 (GIF 10). CQ mode searches CRF 4-50 instead of bitrate.
- **Nelder-Mead** (numpy): optimises `[bitrate]`, `[bitrate, widthReduction]` when there is a
  PSNR floor, or `[bitrate, widthReduction, bufsize]` (exhaustive).
- PSNR floor: when the PSNR is too low, add a width reduction (×0.05 steps) and retry.

**Hasami verdict: IMPROVE.** One optimiser:

1. Estimate from duration + audio budget (as above), minus a container overhead model
   (WebM/MP4 overhead per second and per frame).
2. Two-pass encode at the estimate. Record `(bitrate, bytes)`.
3. Next guess by **secant/regula falsi** on log(bytes) against log(bitrate). Converges in 1-3
   retries; bisection fallback when the bounds cross.
4. Optional quality floor: if the bitrate per pixel per frame falls below a codec-specific
   threshold *before* encoding, step resolution down a ladder (or fps for GIF) **before**
   wasting passes. Then verify with the PSNR stats.
5. Live **size estimate** in the UI from the same model, without encoding (UI.md: preset picker).
6. Cache pass-1 logs when only the bitrate changes (pass-1 stats don't depend on the bitrate for
   libvpx/x264 in our use, so retries only redo pass 2).

### 4.6 Encode presets (profiles)

Shipped in WebmGenerator (`customEncodeprofiles/*.json` plus hard-coded):

| Preset | Format | Max size | Audio |
|---|---|---|---|
| None | – | – | – |
| Default max quality mp4 | mp4:x264 | unlimited | (default mono 64k) |
| Sub 4M max quality vp8 webm | webm:VP8 | 4 MB | default |
| Sub 100M max quality mp4 | mp4:x264 | 100 MB | default |
| 4chan /tv/ – 3Meg webm with no sound | webm:VP8 | 3 MB | none |
| 4chan /gif/ – 4Meg webm with sound | webm:VP8 | 4 MB | mono 64k |
| 4chan /gif/ – VP9 – 4Meg webm with sound | webm:VP9 | 4 MB | mono 64k |
| 4chan /wsg/ – 6Meg webm with sound | webm:VP8 | 6 MB | mono 64k |
| Discord basic 8M mp4 | mp4:x264 | 8 MB | mono 64k |
| Discord basic 8M mp4 with hwaccel | mp4:x264_Nvenc | 8 MB | mono 64k |
| Discord basic 100M mp4 with hwaccel | mp4:x264_Nvenc | 100 MB | mono 64k |

A profile can set any of: `outputFormat`, `frameSizeStrategy`, `maximumSize`, `maximumWidth`,
`transDuration`, `transStyle`, `speedAdjustment`, `audioChannels`, `audioMergeOptions`,
`gridLoopMergeOptions`, `audioRate`; `editable:false` marks it read-only.

**Hasami verdict: IMPROVE.** Presets become **targets**: a platform card (icon, name, limits)
with one or more variants. Fields: container/codec allow-list, max bytes, max duration, max
dimensions, max fps, audio allowed y/n, preferred encoder chain (hardware → software fallback),
notes. The Discord limits are out of date (the free tier dropped to **10 MB** in early 2025),
so the built-in set must be re-checked against each platform's current rules in Stage 4 and
carry a `verified: YYYY-MM` field. Candidate built-ins (all to re-verify):

- **4chan**: no-sound boards (WebM, VP8/VP9, ≤ 4 MB, ≤ 120 s, no audio); /gif/ (4 MB, sound);
  /wsg/ (6 MB, sound); /tv/ 3 MB variant if still current.
- **Discord**: free (10 MB), Nitro Basic (50 MB), Nitro (500 MB): mp4/h264 for inline playback
  everywhere (WebM plays too).
- **Telegram** (2 GB cap; mp4 h264 for inline; "GIF" = silent mp4 or WebM sticker preset
  ≤ 256 KB, 512 px, 3 s, VP9, no audio).
- **X/Twitter**, **Bluesky**, **Mastodon** (default instance limits), **Reddit**, **WhatsApp**
  (16 MB mp4), **Signal**, **Matrix/Element**, **GitHub** (README GIF ≤ 10 MB / mp4 attachments
  ≤ 10 MB free).
- Generic: "Best quality mp4", "Small WebM VP9", "High quality GIF (gifski)", "Animated WebP",
  "Lossless cut".

## 5. Analysis services (stats worker)

| Feature | What it does | ffmpeg / tool | Verdict |
|---|---|---|---|
| Scene change detection | Adds marks (or subclips) at scene changes; threshold 0.3; optional range | `-filter_complex select=gt(scene\,T),showinfo -f null -` parse `pts_time` | **IMPROVE**: use `scdet=threshold=…` (newer, gives a score), show scores as a heat strip on the timeline. |
| Representative scene centres | Picks the most representative frame per N-second window and adds subclips there | `-vf scale=400:400,thumbnail=n=N -f null -` | **PORT** ("Auto highlights"). Implemented as "Representative scene centres" (palette and a timeline button): clips of the Clip length around the picks, only inside the selection when there is one. |
| Audio loudness threshold | Finds loud (non-silent) sections, adds subclips | `-af silencedetect=n=-XdB:d=10` | **IMPROVE**: `ebur128`/`astats` momentary loudness curve drawn on the waveform; threshold slider shows the resulting regions live. |
| Voice activity detection | Adds subclips where speech is detected; 9 knobs (frame ms, aggressiveness, window, min duration, bridge gaps, start/end confidence, ZCR min/max) | `webrtcvad` Python + ffmpeg PCM pipe (calls `ffmpeg.exe`, so Windows-only in practice) | **IMPROVE**: drop webrtcvad; use the RNNoise `arnndn` voice-isolated energy plus hysteresis (start/end thresholds, min duration, bridge gaps), 4 knobs. A Rust VAD (`webrtc-vad` crate or `silero` via `ort`) is **LATER** if quality isn't enough. |
| Perfect loop: nudge | Move a clip's ends ±N% to minimise the first/last frame difference (MSE on downscaled grey frames) | ffmpeg rawvideo pipe + numpy MSE | **PORT** ("Find loop point"), in Rust on downscaled frames. |
| Perfect loop: find near here | Search loops of length L1-L2 s centred on a point | same | **PORT** |
| Full perfect-loop scan | Whole-file scan; thresholds, IFD offset mode, min/max length, skip, selection mode | same, very slow | **IMPROVE**: same algorithm with frame hashing + SIMD, in the background with a progress bar. |
| Max inter-frame difference | Move a clip so its start/middle/end sits on the biggest motion | ffmpeg frames + numpy | **PORT** ("Snap to action"). |
| Find similar sounds | Takes a clip's audio, finds similar segments elsewhere (cross-correlation, max matches, min distance) | ffmpeg PCM + numpy | **LATER**: fun, but niche. |
| Optical-flow similar regions | `lucas_kanade_np`, `find_similar_regions` helper | numpy | **DROP**: experimental and unused in the UI. |
| Autocrop | see §3 | `cropdetect` | **PORT** |
| Face detection | see §3 | `pigo` | **DROP** (1.0) |

## 6. yt-dlp service

| Feature | What it does | Flags | Verdict |
|---|---|---|---|
| Download URL | Queue worker runs `yt-dlp --ignore-errors --keep-video --restrict-filenames [extra] URL -o TEMPL --merge-output-format mp4`; parses `[download] Destination:`, `[Merger] Merging formats into`, `has already been downloaded`, `Deleting original file`, `%` progress | yt-dlp | **IMPROVE**: use `--newline --progress-template` with a JSON template, `--print after_move:filepath`, so no screen-scraping. |
| Output name template | `%(title)s-%(id)s.%(uploader,creator,channel)s.{passNumber}.%(ext)s` | `-o` | **PORT** (configurable). |
| Playlist limit | "Max download count" | `--max-downloads N` | **PORT** + playlist picker (`--flat-playlist -J` → choose entries). |
| Format selection | default / `bestvideo+bestaudio/best` / `bestvideo*+bestaudio/best` / `best` | `-f` | **IMPROVE**: format sheet from `-J` (resolution/codec/size), plus `-S` sort presets ("≤1080p", "smallest", "best"). |
| Login | Username/password, video password, 2FA code | `--username --password --video-password --twofactor` | **PORT**, secrets kept in the system keyring (`keyring` crate / Secret Service), never in plain JSON. |
| Cookies | `cookies.txt` in the CWD, or browser cookies (brave, chrome, chromium, edge, firefox, opera, safari, vivaldi) | `--cookies`, `--cookies-from-browser` | **PORT** (browser list probed per OS; cookies file picker). |
| Credentials file | `ytdlpCreds.json` | – | **DROP** (keyring instead). |
| Live stream capture | Downloads a live HLS stream; preview thumbnails of the current segment (ffmpeg grabs one frame from the `.ts` URL being fetched) | yt-dlp + ffmpeg | **IMPROVE**: live progress card with elapsed time, size and a moving thumbnail; `--live-from-start` option. |
| Split stream | Ends the current capture file and immediately starts a new one (`splitEvent`, SIGTERM then restart with `{passNumber}+1`), so you can start cutting while the stream continues | signals | **PORT** ("Cut here and keep recording"). Partial `.part` files are loaded as growing sources. |
| Cancel download | Graceful SIGTERM (CTRL_BREAK on Windows) so the file is finalised | signals | **PORT** |
| Retry count | Stream retry count | `--retries` / loop | **PORT** |
| Update yt-dlp | `yt-dlp --update` | – | **IMPROVE**: only for a yt-dlp that Hasami manages itself (see ARCHITECTURE §5). |
| Auto-load result | Finished files are added as sources | – | **PORT** |
| New: section download | – | `--download-sections "*START-END"` | **NEW**: grab just the part you want from a long video (huge time saver). |
| New: timestamps from URL | `?t=123` → initial playhead | – | **NEW** |

## 7. mpv Lua scripts

| Script | What it does | Verdict |
|---|---|---|
| `screenspacetools.lua` (388 lines) | Draws crop rects, dimmed outside area, registration marks, mouse crosshair, vectors and sketches as ASS overlays; driven by `script-message` from Python | **DROP**: all of this is drawn natively in Rune over the video texture (sharper, animated, no IPC). |
| `vrscript.lua` (352 lines) | VR360 head-tracking recorder: mouse-look drives `v360` yaw/pitch/roll/zoom, `r` record, `s` smoothing, writes keyframes | **LATER**, reimplemented natively with the VR 360 filter. |

## 8. Settings (`configuration.json`, ~60 keys)

| Group | Keys | Verdict |
|---|---|---|
| Workers | `statsWorkers`, `encodeWorkers`, `imageWorkers`, `encoderStageThreads`, `parallelVideoJobs` | **IMPROVE**: auto from the CPU count; one "Parallel exports" setting. |
| Size targeting | `maxSizeOptimizationRetries`, `maxEncodeAttempts(Gif)`, `allowableTargetSizeUnderrun`, `allowEarlyExitIfUndersized`, `initialBr`, `defaultPSNRWidthReductionFactor` | **IMPROVE**: "Fill the budget: tight (95%) / normal (85%) / fast (first fit)"; the rest internal. |
| Encoder tuning | `vp8lagInFrames`, `mp4NvencTuneParam`, `mp4NvencPresetParam`, `mp4Libx264TuneParam`, `nvEncIntermediateFiles`, `alwaysForcenvEncIntermediateFiles`, `passCudaFlags`, `intermediatePixelFormat`, `useNewCrossfade`, `defaultMinterpolateFlags` | Moved into encoder spec files (advanced users edit TOML). |
| Defaults | `defaultProfile`, `defaultPostProcessingFilter`, `defaultSliceLength` (30), `defaultTargetLength` (60), `defaultTrimLength` (0), `defaultDragOffset` (0.1) | **PORT** |
| Folders | `tempFolder`, `tempDownloadFolder`, `default{Video,Image,Audio,Font,Subtitle}Folder`, `defaultAutosaveFilename` | **IMPROVE**: XDG + "remember last folder per kind" (automatic). |
| Loop tools | `loopNudgeLimit1/2` (10/25 %), `loopSearchLower/Upper1/2` (2-3 s, 3-6 s) | **PORT** |
| Seeking | `seekSpeedNormal/Fast/Slow` (1/5/0.1), `clampSeeksToFPS`, `autoResumeAfterSeek`, `initialseekpc` | **PORT** |
| UI | `startFullscreen`, `darkMode`, `cutsTabPlayerBackgroundColour`, `filtersTabPlayerBackgroundColour`, `embedSequencePlanner`, `generateTimelineThumbnails`, `generateRIDHoverPreviews`, `disableSubtitlesInPlayers` | Mostly **DROP** (handled by the theme / always on). Keep "show subtitles in preview". |
| Misc | `titleMetadataSuffix`, `downloadNameFormat`, `deleteDownloadsAtExit`, `autoLoadLastAutosave`, `askToShuffleLoadedFiles`, `perClipSpeedAdjustment`, `loadRelativeCopyOnFileNotExists`, `quickFilters` | **PORT** the useful ones (download template, delete downloads at exit, autosave restore). |

## 9. New in Hasami (not in WebmGenerator)

- **Undo/redo** for every edit.
- **One-shot "Quick clip" flow**: paste URL → mark in/out → pick a target → clip copied to the
  clipboard (as a file URI and, for GIF/WebP, as image data).
- **Live size estimate** on every preset card before encoding.
- **Hardware encoder auto-detection** (NVENC/VAAPI/QSV/VideoToolbox/AMF) with software fallback.
- **yt-dlp section download** and a playlist/format picker.
- **Command palette** (Ctrl+K) for every action.
- **`hsm` control CLI** and headless batch mode: `hsm export --preset discord-free in.mp4 --from 1:20 --to 1:32`.
- **Animated WebP** output, audio-only clip export.
- **Encode history** with "re-export with another preset".
