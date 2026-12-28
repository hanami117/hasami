# Hasami UI / UX concept

This design document includes proposals for later versions. See the [roadmap](ROADMAP.md)
for current features and press `?` in Hasami for the shortcuts available in your build.

**Design goals**

- **Fluid:** 120 Hz-capable, spring-animated (Rune springs), nothing blocks, every heavy
  thing shows progress in place.
- **Modern:** one window, no modal dialogs for everyday work (inspectors and sheets instead),
  a command palette, drag and drop everywhere.
- **Beautiful:** dark-first, calm surfaces, one bright accent, the video is the hero.
- **Keyboard-first:** every action has a key. A user who knows the keys never needs the mouse
  to cut and export.

## 0. The Library is the hub (no modes)

Hasami does two jobs, cutting clips and converting whole videos, from the Library. They share the targets, the
encoders, the size logic and the output folder.

- **Every file lands in the Library**, however it arrives: a drop anywhere on the window, a
  paste, Open (`Ctrl+O`), a folder (`Ctrl+Shift+O`, the small folder button), `hsm open`,
  `hsm batch`. As in WebmGenerator's source list, the user picks files themselves; folders are
  rare, so "Add folder" stays but is quiet. One file opens in the workspace; several at once
  open the Library overview, the first one loaded behind it.
- **One workspace, no steps**: the Sources column on the left,
  the preview and timeline in the centre, the inspector on the right (the source's facts, or
  the selected clip). The **Library overview** (a grid of every source) shows while no source
  is open and on demand (`Ctrl+L`); `Esc` or a picked card goes back.
- **One file:** open it, cut on the timeline, or `W` (clip the whole video), then Export.
- **Many whole files:** pick sources in the column or the overview (Ctrl+click, Shift+click,
  a drag across the cards, **Select**, `Ctrl+A` in the overview), then **Convert whole…** (the
  picked bar, the Sources header for the shown file, the source panel, `Ctrl+Shift+B`, the
  palette). It opens the **Convert whole sheet**: target, format, Archive options, size (Auto
  by default) and Allow bigger than source, part (whole file, first seconds, project clips), remove black
  bars, names, the files (the first six, the rest counted; × leaves one out), output folder,
  files at once, and the big **Convert N files** (`Enter`).
- **The queue is a sheet, not a page:** the top bar's pill (progress, `done/total`, the file
  going; after a run "3 converted" or "1 failed") opens it, as does `Shift+Q`. Rows show
  status, progress and ETA, the result size against the limit, and per row: open in the
  editor, cancel, retry, remove, reveal. Footer: output folder, at once, Clear finished,
  Cancel all, Convert more… The queue keeps running under everything.
- **The first screen** (nothing loaded) is one drop zone: "Drop or choose videos", Choose
  videos…, Folder…, and a link field ("or paste a link"). No Convert vs Clip choice.
- **The last session** is a card above the drop zone: "Resume: 3 videos, 5 clips · 2 hours
  ago", **Resume** and **New session**. Adding anything starts fresh and keeps that session
  under Recent. Settings → On start: Ask, Always resume, New session. Opening a project over
  work that isn't saved keeps that work under Recent too.
- **Link cards** top the Library the moment a link arrives ("Reading link…"). A failure says
  why in plain words, with yt-dlp's line under it, and offers what can help: **Try with
  <browser> cookies**, **Try again**, **Open in browser**. Scenes: `empty-resume`,
  `url-reading`, `url-login`, `url-login-first`, `url-login-cookies`, `url-errors`.
- "Look in sub-folders" for added folders is a setting (General). A folder gives at most 500
  videos.

Scenes: `empty`, `empty-drop`, `library`, `library-multi`, `library-150`,
`library-150-picked`, `library-150-lazy`, `workspace`, `workspace-folded`,
`workspace-narrow` (check at 1000 wide), `workspace-links`, `workspace-select`,
`workspace-restored`, `overview`, `overview-select`, `overview-drop`, `overview-150`,
`overview-150-picked`, `convert-sheet`, `convert-single`, `convert-first`,
`convert-4chan`, `convert-archive`, `queue-running`, `queue-empty`, `queue-done`, `batch-pill`.

## 1. Visual language

The palette and contrast tests live in `app/src/theme.rs`.

- **Palette**
  - Surfaces: neutral graphite, so the warm accent and the video carry the colour: bg `#0c0d10`,
    side `#111216`, surface `#15171b`, raised `#1c1f25`, field `#0f1014`, border `#25282f`,
    border_strong `#343841`, stage (behind the video) `#060709`, track `#2a2e36`.
  - Text: `#eef0f3` / `#a8aeb8` / `#7c838f`.
  - **Accent: "shrimp" `#ff7043`**, the orange-red of a cooked shrimp (hi/hover `#ff8d66`,
    lo/pressed `#e85b30`, soft tint = accent at 14%, on_accent `#230b03`). Primary buttons, the selected clip, the active waveform, switches.
  - **Claw `#f0472c`**, a deeper red-orange: the cut handles (both sides, outside the clip's
    range, like a crab's claws), markers and in/out fields. Focus ring `#ffa588`.
  - Semantic: danger `#ff4d63` (errors, destructive actions, "over budget"), ok `#4fcf85`,
    warn `#f3b740`, info `#6aa8ff` (scene markers).
  - Layout look: floating rounded panels (radius 12, 8 pt gutters) on the bg, as in modern
    editors; one accent; the video is the brightest thing on screen.
- **Type:** Inter 400/500/600 (bundled), with the following scale (TITLE 20/600, SECTION 15/600,
  ROW 14/500, BODY 13/400, LABEL 12, CAPTION 11/500 +0.5), and **tabular figures for every
  timecode and size**. Timecodes use IBM Plex Mono where
  columns must align.
- **Shape:** radii 4/6/8/12/16; 32 px controls; line icons on a 24 grid, 1.6 stroke
  (`line_icon!`). New icons: scissors, claw, target, waveform, film strip, magnet,
  loop, layers, grid.
- **Motion:** 120 ms hover, 160 ms ease-out panels, 200 ms screen cross-fade; springs
  (`Spring::new(0.24, 0.0)`) for drag/reorder/zoom; `tx.instant()` when data lands.
  Respect a "reduce motion" setting.
- **Glass:** the preview's dominant colours tint a blurred backdrop behind the side panels
  (`backdrop` + scrim), very subtle, updated only on clip change.
- **Intro:** a 0.6 s skippable claw "snip" on first launch.

## 2. Window layout

```
┌───────────────────────────────────────────────────────────────────────────────┐
│ ◖ Hasami   Sunset.mp4 · 3 clips                  ⌘K search…   ⟳2  ⚙  Export │  top bar
├────────┬──────────────────────────────────────────────────────┬───────────────┤
│        │                                                      │               │
│ Sources│                    PREVIEW (hero)                    │  Inspector    │
│ column │           mpv texture + native overlays              │  (the source, │
│ (Ctrl+B│                                                      │  or the clip) │
│ folds; │                                                      │               │
│ links, │──────────────────────────────────────────────────────│               │
│        │ transport  ◀◀ ▶ ▶▶  00:01:23.12 / 00:04:10.00  1× 🔊 │               │
│        ├──────────────────────────────────────────────────────┤               │
│        │ TIMELINE: ruler · thumbnails · waveform · clips ·    │               │
│        │ markers · keyframe lanes                             │               │
├────────┴──────────────────────────────────────────────────────┴───────────────┤
│ Budget: 3 clips · 00:28.40 / 00:30.00 ▰▰▰▰▰▰▰▰▱  Target: Discord 10 MB ≈ 8.7 MB│  status strip
└───────────────────────────────────────────────────────────────────────────────┘
                                                   Queue drawer slides up from ⟳
```

- **One workspace, no steps**. The Sources column folds to a 56 pt strip of
  posters (`Ctrl+B`, remembered); the **Library overview** (`Ctrl+L`) covers the body with a
  grid of every source and goes with `Esc` or a picked card; the player stays loaded behind
  it. (WebmGenerator had a separate mpv per tab.)
- **Narrow windows** (1100–1280 px) slim the side panels and drop the key hints from the status
  strip; under 1240 px the column folds by itself (`Ctrl+B` opens it while the window stays
  narrow).
- **Compact layout** (< 1100 px: a 1080p monitor turned portrait, half a screen, down to the
  720 × 560 minimum) stacks the editor:

  ```
  ┌ top bar: icon · title ················ search-icon · queue · settings · Export ┐
  │ preview (grows up to 16:9 at full width)                                     │
  │ transport                                                                    │
  │ timeline panel                                                               │
  │ [Sources · 2 | Clip · name] ⊞                            I O in/out  B clip  │
  │ the chosen pane at full width (sources list, or the inspector) — min 240 pt  │
  └ status strip ────────────────────────────────────────────────────────────────┘
  ```

  The pane switch shows the Sources list or the inspector (`Ctrl+B` flips it); ⊞ opens the
  overview; clicking a clip in the list opens the Clip pane. The inspector pane leaves the target card to the status strip. A window too
  short for all of it scrolls instead of crushing a panel. The layout uses no measured
  heights, so overlays such as the crop box line up from the first frame. Scenes are checked
  at 1000×1800, 800×1400, 1000×900 and 720×560, with a script that flags anything past the
  window's or its parent's right edge.
- **Command palette (Ctrl+K):** every action, every filter, every target, every recent file,
  fuzzy search.
- **macOS menu bar:** the palette's commands again, in Hasami, File, Edit, Clip, Find, View,
  Window and Help (MACOS.md §5), each with its real key and greyed when that key wouldn't act.
  On a Mac the UI names keys with ⌘ ⇧ ⌥ wherever this document says Ctrl, Shift, Alt.
- **KDE Plasma's Global Menu:** the same menus on Linux (File, Edit, Clip, Find, View, Help;
  Settings in Edit, Check Dependencies in Help), shown in the panel's Global Menu widget when
  there is one. Keys are shown as hints; the window keeps its own UI.
- **Queue:** a pill in the top bar shows the convert queue (progress while it runs, how it went
  after). Clicking it, or `Shift+Q`, opens the queue sheet (§0). Clip exports have their own
  pill with progress and cancel.

## 3. The main flow: paste URL / drop file → clip ready and copied

1. **Start (empty Library):** a big drop zone, "Drop videos, or paste a link", with a URL
   field focused. `Ctrl+V` anywhere pastes a URL or files. The recent projects and clips are
   below.
2. **A URL is pasted:** a URL card appears **instantly** in the Library from `yt-dlp -J`:
   thumbnail, title, duration, site icon. The card offers **Download** (best ≤ 1080p by
   default), a **format sheet** (resolution/codec/size), and **"Just a part…"** (pick an
   approximate range on a coarse thumbnail strip → `--download-sections`). The download
   progress fills the card's border, and the card becomes a normal source when done. Live
   streams show a red LIVE dot, elapsed time, size, and "Cut here, keep recording".
3. **A file is dropped:** a card with a thumbnail appears; the preview loads it at once and
   thumbnails and the waveform stream into the timeline (shimmer while computing).
4. **The workspace:**
   - Play with `Space`, scrub by dragging anywhere on the timeline, shuttle with `J`/`K`/`L`.
   - `I` / `O` set in and out → a clip pill appears with springy handles. Or press `B` for a
     clip of the **Clip length** (30 s by default, as WebmGenerator's "slice length") centred on
     the playhead: half before, half after, slid to stay inside the source instead of cut short.
     The length is a number of seconds in the timeline toolbar (next to Clip; Enter sets it) and
     in Settings; it is saved.
   - Handles snap (magnet) to markers, scene cuts, the playhead and other clips, with a small
     haptic-like bounce. Hold `Alt` to disable snapping.
   - While dragging a handle the preview follows it frame by frame (keyframe seeks while
     moving, exact on release), and a floating timecode chip shows `in 00:01:23.12 · 4.20 s`.
5. **Pick a target (status strip or Export):** clicking the target chip opens the **preset
   picker** (§5.4) with live size estimates. Pick "Discord · Free 10 MB".
6. **Export (`Ctrl+Enter`):** the job goes to the queue. A compact progress toast appears:
   "Pass 2 · 63% · 0:07 left". Work can continue meanwhile.
7. **Done:** the toast becomes a result card with a looping mini-preview: final size against
   the budget (`8.9 / 10 MB ✓`), resolution and duration. **The clip is already on the
   clipboard** (setting on by default: the file for chat apps, plus image data for GIF/WebP).
   Actions: Copy again · Reveal in folder · Drag out (drag the card into Discord/Telegram) ·
   Re-export with another target · Delete.

A "fast lane" for power users: paste URL → `I`/`O` on the streaming preview (mpv plays the URL
while yt-dlp fetches only the section) → `Ctrl+Enter` → clip on the clipboard. Five keys.

## 4. Screens

### 4.1 Library: the Sources column and the overview

- The hub (§0). **The Sources column:** rows of a 72 × 40 poster with the length, the name, a
  facts line (resolution, codec, size), small marks (from a link, scene cuts, loud parts,
  black bars, markers, analysing now) and the number of clips; link cards on top while they
  read or download. The header has the grid button (overview), folder, add and fold; under it
  the link field, then **Select** and **Convert whole…**; two or more picked show the picked
  bar (count, Convert whole…, Remove, Done). Folded (`Ctrl+B`): a strip of small posters with
  open, overview, add, the links waiting and Convert whole while picking.
- **Clips in the column**: only the open source lists its clips, a step in
  under its row. Every other source with clips is one row with a count chip and a chevron
  that unfolds it. The header's **All clips** button lists every source's clips (remembered).
  Right-click on a clip: **Export with…**. Scenes `column-clips`, `column-unfolded`,
  `column-all-clips`, `column-150`.
- **The overview** (`Ctrl+L`, the grid button; by itself when no source is open or several
  files arrive at once): a grid of 208 pt cards (6 a row at 1360), poster, name, facts,
  marks, clips; the same Select / Convert whole… / picked bar; link field, Folder…, Choose
  videos…, `Back to the video` (Esc). Right-click or `⋯` for remove / delete file / reveal /
  relink (later).
- **Fast with hundreds of sources:** the list is virtual (only rows near the viewport are
  built, one list of rows per view). A card's probe and poster (one frame at 2× its size) are
  made only when its row shows, on three worker threads, newest view first; rows scrolled
  away before their turn leave the queue. The timeline's strip and waveform are made only for
  the shown source and sources with clips. Measured with `library-150` in a release build.
- Sections: **Sources**, **Clips** (all clips across sources, filterable), **Projects**.
- Top of the rail: URL field + "+" (files, folder, image as video, screen recording later).
- Clipboard watcher (opt-in): a toast "Link copied: youtube.com/… · Add?".

### 4.2 Cut

- **Timeline lanes**, from top to bottom: ruler (adaptive ticks, timecode or frames); a
  minimap of the whole source with the zoom window (only when zoomed); a thumbnail strip;
  the waveform (mirrored bars, accent-tinted inside clips) with an optional loudness curve and
  speech regions; a markers lane (manual, scene, loop, analysis; colour per kind); a clips
  lane (pills with labels, duration and a speed badge).
- **Zoom and scroll**: the wheel scrolls through time, `Ctrl+wheel` zooms
  around the pointer, `+`/`-` around the playhead; a notched wheel glides (an exponential ease,
  ~65 ms), a trackpad moves at once. On macOS a trackpad pinch zooms around the fingers, at
  once and with the same limits (winit 0.30 has no pinch on Linux). `\` fits everything;
  `Shift+\` or a double-click on a clip fits that clip. While playing, the next page glides in
  when the playhead leaves the window.
- **Clip names:** every clip has a number that never changes (`#8` stays `#8` after `#7` is
  deleted). Without a name of its own it reads `#8 · 22:04` (number and start) on its pill, in
  the clip list and in the inspector; a narrow pill shows only `#8`. Separate export files are
  numbered `-01`, `-02` in export order, or named after the start (`-22m04s`) by a setting.
- **Clip pill interaction:** drag the ends to trim, the body to slide (frame-accurate, magnets
  at the playhead, the source's ends, other clips, markers and scene cuts; the drag card names
  the magnet, `Alt` drags free). A clicked handle or clip is "held" (white ring): `←`/`→` move
  it one frame, `Shift` one second, `Esc` lets go. `Ctrl`+click adds a clip to the selection,
  `Shift`+click selects up to it, dragging on the clips lane (or `Shift`+drag anywhere) draws a
  rubber band, `Ctrl+A` selects every clip, `Del` deletes them all (one undo step).
- **Hover and drag cards:** hovering the lanes shows the frame and timecode under the pointer
  with a thin line through the lanes; dragging a handle shows the edge's frame, timecode,
  frame number and the clip's length.
- **Thumbnails and waveform follow the zoom:** when the strip is too sparse, pictures for the
  visible tiles are made on a worker (nearest the middle first, newest request wins, ~600 kept
  per source); waveform bars sit on a fixed grid and widen past the peaks' resolution instead
  of repeating.
- **Inspector (selected clip):** exact in/out/duration fields (typing `1:23.4` or `+2s`
  works), label, speed (0.25-4×, with a frame-interpolation toggle), loop preview toggle,
  "Find loop point", "Snap to action", "Expand to markers", split, duplicate, delete.
  A foldable **Soundtrack** section (after Sound): "Add soundtrack…", then the file (Change…,
  remove), Replace / Mix, the balance (Clip ↔ Soundtrack), volume, start in file, delay,
  loop and fade out; amber when the clip's preset makes no sound. The clip's right-click menu
  has Add / Change / Remove soundtrack; the review's output box has the one under a sequence
  or grid. Scenes: `soundtrack`, `soundtrack-add`, `soundtrack-menu`, `soundtrack-review`,
  `soundtrack-sequence`, `soundtrack-sequence-gif`.
- **Analyse menu** (also in the palette): scene detection, loud sections, speech, auto
  highlights, find perfect loops, remove black bars. Results appear as **suggestions**
  (dashed ghost pills / markers) that you accept with `Enter` or drag in, instead of
  polluting the timeline at once.
  - **Clips from scenes:** every scene of 1.5 s or more gives one clip of at most the Clip
    length (a scene that fits is taken whole; a longer one gets its busiest stretch, the
    highest mean frame difference). With a clip selected, **Split the selected clip at
    scenes** cuts it at the scene cuts inside it.
  - **Representative scene centres** (WebmGenerator's): a clip of the Clip length around the
    most typical frame of every three clip lengths of footage (ffmpeg `thumbnail`).
  - **Only inside a selection:** with a clip selected (or an in point waiting, then the
    playhead), scene detection, scene clips, scene centres and loud sections look only there.
    Nothing selected: the whole source.
  - On a source over 2 minutes the scene scan is cut into chunks that the CPU and, when there
    is one, the NVIDIA card work through side by side.
- **Budget chip** (status strip): total selected time against the target length, minus the
  transition overlap. It fills and turns danger red when over.

### 4.3 Proposed filter editor

- **Left:** the clip strip (all clips in order, `[`/`]` to move between them), with filter-count
  badges.
- **Centre:** the preview with live filters, plus overlays for rect-bound params (crop/delogo/
  text/overlay boxes with handles, aspect presets 1:1, 4:5, 9:16, 16:9…, rule-of-thirds and
  safe-area guides).
- **Right: filter stack** as cards (drag to reorder, toggle, solo, delete). Each param is a
  real widget: sliders with fine drag (`Shift` = slow), a colour picker with alpha (not a
  140-name list), a font picker, file pickers, enum segmented controls.
- **Add filter:** a searchable sheet with **Curated** (big cards with a live still of the
  current frame through the filter) and **All ffmpeg filters** (the catalogue, a compact list).
  Plus **Looks:** saved stacks and the "finishing looks" (VHS, neon edge, mirror, chroma shift,
  rainbow).
- **Keyframes:** a param's ◇ button turns it into a keyframe lane below the timeline. Diamonds
  can be dragged in time and value; easing per segment (linear/ease/hold/smooth); `K` adds a
  keyframe at the playhead, `Shift+K` removes it; values can also be set by dragging the
  overlay on the preview (move a text box at 3 points in time → a motion path).
- **Copy / paste stacks** between clips, "Apply to all clips", "Save as look".

### 4.4 Export

**The Export review** is the way to export: `Export` in the top bar or
`Ctrl+E`. It is a page under the top bar, not a sheet:

- **Header:** "Export review", how many clips from how many sources and how many have their own
  preset; **Default: …** (the old Export sheet, now "Default preset") and **Back to the video**.
- **Toolbar:** All / None / Only this video; Group (Source, Preset, None); Sort (Order, Name,
  Length, Size); with rows picked, "N picked · Preset" sets one preset for all of them.
- **Table** (virtual, 56 pt rows): tick, picture, name and facts (or a red warning: over the
  preset's length or size; an `HDR → SDR` chip), source, in–out, length, the **Preset**
  dropdown ("Same as export" first, then every target by group), the estimated size and a
  warning icon. Group heads tick their group and show count, length and size; grouped by
  source with the export order, ↑ ↓ move a source's clips earlier or later; grouped by preset,
  **Change…** sets the group's preset. Click picks and previews, Ctrl / Shift add or extend,
  double-click edits the clip in the workspace, right-click is **Export with…**.
- **Preview pane:** the clip loops in the preview (the mpv player behind the workspace), its
  preset, size and notes, the review's keys, and **Output**: Separate files (each its preset)
  · One sequence · Grid (the default preset; **Edit layout…** opens the grid editor). One
  sequence shows a small strip of the clips in order, Cut / ¼ / ½ / 1 s and **Edit sequence…**
  (the sequence timeline, §5.3.4).
- **Footer:** a chip per preset (count and size), "N clips · K presets · ≈ total", the warning
  count and **Export N clips** (`Ctrl+Enter`). Export runs one part per preset, one after
  another, as one run.
- Narrow (< 1240 pt): the source and in–out columns drop out, the preview pane narrows.
  Scenes: `review`, `review-by-preset`, `review-picked`, `review-sequence`, `review-200`,
  `e2e-presets` (a real export of three presets).

The sections below describe the export options (now in the review and the Default preset
sheet):

- **Merge style** as a segmented control with tiny animated diagrams: Separate · Sequence ·
  Grid · Lossless cut · Fast cut · Whole file.
- **Sequence:** a storyboard strip (drag to reorder, with spring animations). Between cards
  there are **transition chips**: click one for a grid of animated transition thumbnails (all
  xfade styles), a duration slider, and "apply to all", "random" or "cycle". Plus "Seamless
  loop", a soundtrack (file + offset + mix balance, with a waveform) and a whole-output speed.
- **Grid:** quick layouts in the Export sheet and **Edit layout…**, the grid editor sheet
  (§5.3.3): a canvas where clips are dragged into cells of nested rows and columns with a
  live layout preview (pad colour and gap, fit or fill, shape, length, sound).
- **Target:** the target card (§5.4), with an **Advanced** disclosure for everything from
  WebmGenerator's advanced flags modal (encoder, passes, bitrate mode, quality floor, max
  dimension, fps, audio channels/bitrate, encoder options from the spec).
- **Output:** filename template with live preview, folder, "copy to clipboard when done",
  "open when done".
- **Big Export button** with the estimate: "Export · ≈ 8.7 MB · 3 clips · 0:28". `Ctrl+Enter`.
- **While clips export,** the top bar's button and the sheet's read "Exporting… 3/11" (a
  percentage for one file) and their pills carry a thin line along the bottom (bright for the
  one being made). Pressing Export again for the same output starts nothing. Another format,
  target or edited clips: a small question, **Cancel and restart in …** / **Also export …** /
  Cancel. Scenes: `export-running`, `export-running-sheet`, `export-ask-running`.
- **If the file exists** (setting, Ask by default): "3 files already exist" with **Add a
  number** (`Enter`) and **Overwrite**. Scene: `export-ask-exists`.

### 4.5 Queue drawer

- **When it is done:** the result message stays until dismissed. One file: Reveal / Copy file /
  Open. Several: their names, Open folder, Copy files. With the window in the background, a
  desktop notification too, with Open folder. Setting: open the folder after export (off).
  Scenes: `export-done`, `export-done-many`.
- Rows: thumbnail, name, target, step chips (cut · mezzanine · pass 1 · pass 2 · attempt
  2/4 "file 12% too large → bitrate −11%"), progress, ETA, cancel/pause.
- **Done** shelf: result cards (see §3, step 7). History (`history.jsonl`) is searchable, and
  "re-export" restores the exact project state that made a clip.
- Failure: a red card with a one-line human cause ("ffmpeg can't find encoder h264_nvenc"),
  plus a "Details" disclosure with the stderr tail and a "Copy report" button.

### 4.6 Settings

A sheet with sections: General (output folder, naming, clipboard, notifications, reduce
motion, theme), Defaults (clip length, target length, transition), Preview (hardware
decoding, preview quality cap, subtitles), Tools (ffmpeg/ffprobe/libmpv/yt-dlp/gifski paths,
versions, "install/update managed yt-dlp", hardware encoders found), Downloads (template,
format rule, cookies source, accounts in the keyring, delete downloads on exit), Storage (cache
size and clean), Targets and Encoders (open folder, reload, import WebmGenerator profiles),
Updates. About ends with **Support Hasami** (a **Support on Ko-fi** button); the palette has
"Support Hasami on Ko-fi" too.

## 5. Components

### 5.1 GPU timeline

- Built from Rune elements: lanes are flex rows. Thumbnails are `Pixels` tiles (one per
  visible strip chunk, from the cache). The waveform is `Pixels` tiles rendered on a worker
  from the peak pyramid (cheaper than thousands of elements). Pills, handles and markers are
  real elements (for hit testing, hover and accessibility).
- The playhead and the time readout use `Live` values, updated at display rate with no view
  rebuild.
- Virtualised: only the visible time window (plus a margin) is built.

### 5.2 Drag handles

- Pointer drag with `rune::Drag`; snapping magnets within 8 px (visual tick on snap); `Esc`
  cancels a drag and springs back; undo records one step per drag.

### 5.3 Keyboard map (default)

| Key | Action |
|---|---|
| `Space` | play / pause |
| `J` `K` `L` | shuttle back / stop / forward (press again: 2×, 4×) |
| `←` `→` | 1 frame (`Shift` 1 s; `Ctrl` jump to the previous/next marker or clip edge); with a held handle or clip, nudge it |
| `Home` `End` | start / end of source; with a clip selected, its in / out |
| `I` `O` | set in / out (creates or edits the clip) |
| `V` | one-key range: press at the start, press at the end (either way round) |
| Right-click | timeline or clip menu with every cutting action and its key |
| Alt+wheel | over a clip: nudge it a frame (Shift: a second) |
| Shift while dragging | snapping off (playhead, handles, clips) |
| `R` | a random source not shown by `R` yet |
| Ctrl+V | in the workspace: pasted times (`1:23-1:45`, one per line) become clips |
| `B` | add a clip of the Clip length (30 s by default) centred on the playhead; near the start or end it slides, it only shrinks when the source is shorter |
| `W` | clip the whole video: one clip from the start to the end (also a button on an empty timeline and on the source panel) |
| `G` | clip this scene: a scene up to the longest scene clip (60 s) is taken whole, cut to cut; a longer one is cut at a pause or a camera move around the playhead (min..max), else the max centred on the playhead. Scans only around the playhead when the cuts there aren't known (Esc stops). Never makes a clip that already exists (also a timeline toolbar button) |
| `Shift+G` | clip the whole scene, however long |
| `S` or `C` | split the clip at the playhead |
| `M` | add or remove a marker at the playhead (`Shift+M` mutes the preview) |
| `D` / `Delete` | delete the clip (or the pending range), then review on: the next clip is selected (the previous when it was the last; the first left after a group), the timeline glides there and the playhead goes to its start |
| `Ctrl+W` | close the selected clip(s) like a browser tab: the same as Delete. It never closes the window; plain `W` is still "clip the whole video" |
| `Ctrl+Shift+T` | bring back the clips closed last, in their old place and selected; again for the ones before (a stack of 50; clips removed with Delete count too; clips already back after an undo are skipped) |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | select the next / previous clip of the source, wrapping round, and glide the timeline to it (the same walk as `[` `]`) |
| `,` `.` | previous / next frame |
| `Ctrl+A` | select every clip of the source; in the overview or Select mode, pick every source |
| `Ctrl+R` / `Ctrl+Shift+R` | turn the selected clip right / left 90° |
| `[` `]` | previous / next clip |
| `Q` `E` | previous / next source (from WebmGenerator); `Shift+Q` opens the convert queue |
| `P` | toggle loop playback of the selected clip |
| `N` | toggle snapping |
| `Ctrl+K` | command palette |
| `Ctrl+,` | settings |
| `Ctrl+Z` / `Ctrl+Shift+Z` | undo / redo |
| `Ctrl+E` (or `Ctrl+Enter`) | the Export review; in it, `Ctrl+Enter` exports the ticked clips |
| In the review | `↑` `↓` walk the rows, `X` ticks, `Space` plays, `Enter` edits the clip, `Ctrl+A` picks all, `G` the grid editor (Grid), `S` the sequence timeline (One sequence), `Esc` drops the picks, then closes |
| `Ctrl+Shift+B` | Convert whole…: the picked sources, or the shown one (`Enter` in the sheet converts) |
| `Ctrl+O` / `Ctrl+Shift+O` | add files / every video of a folder to the Library |
| Drag on a clip of several selected | all selected clips move together, gaps kept, stopped by the source's ends (one undo step); the arrows move them together too |
| `Ctrl`/`Shift`+click on a clip row in the Library | pick several clips (Delete removes them all) |
| `Ctrl`/`Shift`+click, drag on source cards | pick several sources (`Esc` picks none) |
| `Ctrl+C` on a finished clip | copy file to the clipboard |
| `Ctrl+B` | show or fold the Sources column (stacked layout: flip the pane) |
| `Ctrl+L` | the Library overview, and back (also `Esc`) |
| `1`-`4` | free (the step keys are gone) |
| `?` | shortcut sheet |

### 5.3.1 Several sources and Batch convert

- **Sources column**: source cards take Ctrl+click (add / remove), Shift+click (the run from the shown
  source) and a press-drag across cards. Two or more picked: a bar on top with Batch convert,
  Remove and Clear. The shown source has a remove button; a missing one a relink button.
  Clips are grouped under a header per source (name, count, length, ↑ ↓ for the export order)
  as soon as two sources have clips.
- **Export sheet:** "N clips from M sources"; Output is Separate files / One sequence / Grid
  (quick layouts 2×1, 1×2, 2×2, 1+2 and Edit layout…); a one-line note says how mixed clips
  are joined (for a grid: its size, length mode and sound).
- **Convert whole sheet and queue sheet:** see §0.

### 5.3.2 Grid editor

A page over the workspace (`app/src/ui/grid_editor.rs`), like the
sequence timeline, opened from the review or the Export sheet (G, **Edit layout…**). Header:
**Back to …**, the title with cells, length, size, length mode and estimate, **Done**. Middle:
the clips (a picture, `#n` and name, where it plays or "not used", its digit); the canvas at
the output's shape, which is also the preview (the grid played from its proxy; while that
renders, each cell's still at the playhead and a progress line under it), each cell with its
number, clip, `+n` for clips played after, "auto" for a cell that takes the next free clip, a
speaker on the cell heard alone, and the transport; right, the options (starting layouts drawn
small, the selected cell's Split ⇆ / Split ⇅ / Empty / Remove, Fit whole / Fill cell, shape,
gap and pad colour, length, sound, "Place sound by cell", the soundtrack box). Bottom, the
timeline: toolbar (zoom, fit, the song's fit, length, length mode), one lane per cell (its
clips with pictures, names and trim edges; a held last frame in amber, loop rounds dashed, the
part not used dimmed, an empty cell as the pad colour; a thin sound line, bright where heard),
the grid's end line, and the Soundtrack lane (as in the sequence).

- **Pointer:** drag a clip onto a cell to put it there, onto the cell's lower band ("Play after")
  to play it after the cell's clips; a click on a clip puts it in the selected cell. Drag a cell
  onto another to swap what they show. Drag the line between two cells to resize them (the
  picture keeps its size during the drag; one undo step on release). On the timeline: drag the
  ruler to scrub, a clip's edges to trim it, the song to move it; wheel pans, Ctrl+wheel zooms.
- **Keys:** ← → ↑ ↓ pick a cell; V (or |) split side by side, H stacked;
  Shift+arrows resize; Ctrl+arrows swap with the neighbour; 1–9 put that clip in the cell,
  Shift+1–9 after its clips; 0 empties; Delete removes; Space play, J K L, `,` `.`, Home / End;
  `+` `−` `\` zoom; Ctrl+Z / Ctrl+Shift+Z undo and redo; Enter or Esc go back.
- **Scenes:** `grid-editor`, `grid-editor-custom`, `grid-editor-drag`, `grid-editor-divider`,
  `grid-len-hold`, `grid-len-shortest`, `grid-len-loop`, `grid-empty-cell`, `grid-preparing`,
  `grid-playing`, `grid-song-short`, `grid-song-long`, `grid-loudest`, `grid-panned`.

### 5.3.3 Sequence timeline

A page over the workspace (`app/src/ui/sequence.rs`), opened from the review
or the Export sheet (S, **Edit sequence…**). Header: **Back to …**, the title with clips, length,
size and estimate, Fit / Crop / Blur fill, **Done**. Middle: the preview (the sequence played
from its proxy; while that renders, a still of the clip under the playhead with the progress)
and its transport; right, the transition picker (nine moving pictures; "Every join" or
"Join #a → #b"), the length (field, ¼ ½ 1 s, an amber note for shorter joins) and the
soundtrack box (Add…, Replace / Mix, balance, loop, Change…, Remove). Bottom, the timeline:
toolbar (zoom, fit, the song's fit to the video, length and estimate), track names, ruler,
Video (blocks with pictures, `#n` name and length, a tick, trim edges; transitions as boxes
where blocks overlap, cuts as diamonds), Clip sound (thin waveforms; "replaced" in Replace),
Soundtrack (its waveform at its real length, "not used" past the end, "Silence" or loop rounds,
a fade handle and a volume line; "Add soundtrack…" when empty), and the Left out tray.

- **Pointer:** drag a block (orange line where it lands), drag its edges to trim, click its
  tick to leave it out, click a join for its transition, drag the ruler to scrub, drag the
  song to slide it, its round handle for the fade out, its line for the volume.
- **Scenes:** `sequence`, `sequence-song-short`, `sequence-song-long`, `sequence-song-loop`,
  `sequence-picker`, `sequence-rendering`, `sequence-drag`, `sequence-zoomed`.

### 5.3.4 Format row

When the chosen target takes more than one format, a **Format** row of chips shows under it,
in the Export sheet and in the Convert whole sheet: the target's own first ("WebM · VP9 + Opus"),
then the others the platform takes ("MP4 · H.264 + AAC"), then **More…** for the rarely-right
ones (VP8). A format with a catch shows one line of caution under the row. The chosen target's
card, the inspector's card and the status strip all speak for the picked format. Scenes:
`export-4chan`, `convert-4chan`.

### 5.4 Preset picker with a live size estimate

- A grid of **target cards**: platform icon, name, variant, limits as chips (`10 MB · mp4 ·
  ≤1280p · sound`), and the **estimate for the current project**: "≈ 8.7 MB at 1280×720,
  1.9 Mb/s, quality: good". It is computed from the size model in under a millisecond per card
  while the clips change.
- A quality meter per card (bits per pixel per frame → poor/ok/good/great). If a target can't
  hold the clips at a sane quality: "Too long for this target: try 720p or ≤ 18 s", with
  one-click fixes (lower resolution, fps, drop audio, shorten).
- Favourites pinned on top; "Custom…" opens the target editor (saved as TOML).
- A badge on each built-in shows when its limits were last verified.

## 6. Accessibility and polish

- Every control has a key and a label (Rune accessibility on); focus rings in the accent;
  contrast checked by unit tests.
- Tooltips show the shortcut. The first run shows up to seven small tips, one at a time, each
  with an arrow to its control and shown once: drop, clip keys, target,
  range keys, right-click, convert whole, bell. `Got it`, `Hide tips`, `Esc`; Settings has
  `Show tips again`.
- Numbers use tabular figures; sizes use MB (decimal, as the platforms count) with MiB in the
  tooltip.
- Errors never block the window: toasts and the queue's red cards, never modal message boxes.
- Toasts: top right under the top bar, never over the timeline or the player; two at most, the
  rest in Messages (the bell); one line in the status strip when a sheet is open. Four kinds
  (info, success, warning, error), one look in the toast and in Messages. Repeats merge (`×3`).
  Edits that Ctrl+Z takes back carry an Undo button. Tooltips are 12 words or fewer, key hints
  as `Label (Key)`.

## 7. Headless scenes (to build with the UI)

`empty`, `library-url-card`, `library-downloading`, `library-live`, `cut-empty`,
`cut-one-clip`, `cut-many-zoomed`, `cut-dragging-handle`, `cut-suggestions`, `look-stack`,
`look-add-sheet`, `look-keyframes`, `export-sequence`, `export-grid`, `grid-editor` (and
`-custom`, `-drag`, `-divider`), `export-targets`,
`export-too-long`, `queue-running`, `queue-done`, `queue-failed`, `settings-tools`,
`palette`, `narrow` variants, and `light` theme variants for each. Export review: `review`,
`review-by-preset`, `review-picked`, `review-sequence`, `review-200`, `e2e-presets`; Sources
column: `column-clips`, `column-unfolded`, `column-all-clips`, `column-150`.
