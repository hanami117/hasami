# Hasami on macOS

Hasami targets Apple silicon and macOS 13 or later. Version 0.1.0 is in preparation.
Use the source instructions below until a disk image is published.

## 1. Using a locally built disk image

Open `Hasami-<release>.dmg` and drag Hasami to Applications. The app includes FFmpeg,
libmpv and gifski. It is signed ad hoc and has no Apple notarisation. Verify the origin and
checksum of any downloaded build before opening it.

Link downloads require a separate copy of yt-dlp on the app's search path.

## 2. Build from source

What you need (once):

```sh
xcode-select --install          # the compiler and linker
brew install rust               # or rustup
```

To run a development build, Hasami uses the system's tools (`brew install mpv ffmpeg`, and
`yt-dlp`, `gifski` if wanted):

```sh
cargo build --workspace --release --locked
./target/release/hsm doctor     # should find ffmpeg, ffprobe, yt-dlp and libmpv
./target/release/hasami         # the window
```

Run `hsm doctor` to see whether your FFmpeg has the subtitles filter. The bundled build
includes libass for text subtitles.

## 3. Build the app and the disk image

```sh
brew install x264 x265 libvpx svt-av1 aom dav1d opus lame libass zimg   # build time only
packaging/macos/build.sh        # → target/macos.noindex/Hasami.app and Hasami-<release>.dmg
```

`build.sh` runs `packaging/macos/build-tools.sh` first, which builds (once, about 5 minutes):

- **FFmpeg** from the release tarball (pinned in `packaging/tools.env`), GPL, with libass, x264,
  x265, libvpx, SVT-AV1, libaom, dav1d, Opus, LAME and VideoToolbox, nothing autodetected;
- **libmpv** from source against that FFmpeg (libplacebo inside, Core Audio for sound, no
  Cocoa, GL or Lua: Hasami draws the frames itself);
- **gifski** from crates.io.

meson, ninja and pkgconf come from PyPI into a private virtualenv in the build folder; nothing is
installed system-wide. Then `build.sh` copies the tools into the app (`Contents/MacOS/tools`),
copies every library they need into `Contents/Frameworks` and relinks them all to `@rpath`, signs
everything ad hoc and makes the disk image. It stops if anything still points outside the app
(other than `/usr/lib` and `/System`).

To check that the app needs no Homebrew, run it in a sandbox that can't read Homebrew's folders:

```sh
P='(version 1)(allow default)(deny file-read* (subpath "/opt/homebrew") (subpath "/usr/local"))'
sandbox-exec -p "$P" target/macos.noindex/Hasami.app/Contents/MacOS/hsm doctor
```

## 4. Where things are

| What | macOS |
|---|---|
| Settings (`config.toml`, own targets) | `~/Library/Application Support/Hasami` |
| Autosave, window state, log (`hasami.log`) | `~/Library/Application Support/Hasami/State` |
| Thumbnails, waveforms, work files | `~/Library/Caches/Hasami` |
| Exports (default) | `~/Movies/Hasami` |
| `hsm` socket | `$TMPDIR/hasami.sock` (per user) |

An absolute `XDG_CONFIG_HOME` (or the other `XDG_*`) still wins, as on Linux: test instances use
it. Note that a terminal with `XDG_*` set and the app opened from the Finder then use different
folders.

## 5. What is different from Linux

- **Encoders on the card:** VideoToolbox, the Mac's media engine: "H.264 (Mac)" and
  "HEVC (Mac)" take the place of NVENC in every target that offers the card (Web, Discord's
  "More", Archive HEVC). HEVC is tagged `hvc1`; Archive HEVC with "Keep HDR" writes 10-bit
  Main 10 with the BT.2020 tags (no mastering-display metadata, unlike x265). Sized exports use
  `-b:v` with `-maxrate`; unsized ones use VideoToolbox's constant quality (`-q:v`, Apple
  silicon). AV1 on the card has no Mac encoder: that format is left out. Hasami tries each
  encoder on a few black frames at start, as on Linux, and hides the ones that fail.
- **No CUDA:** the NVDEC mezzanine, the all-GPU Archive path and the card's scene scan are off;
  analysis runs on the CPU (fast on Apple silicon). The preview decodes with
  `hwdec=auto-copy` (VideoToolbox) when "Hardware decoding" is on.
- **Window:** no separate title bar. The traffic lights sit centred in the top bar
  (`theme::TRAFFIC_LIGHTS`), which starts after them; in full screen they take no room. The
  bar's empty parts drag the window.
- **Trackpad pinch** zooms the timeline around the fingers (`on_magnify`, `State::pinch`), at
  once, with the same limits as ⌘+wheel. Only here: winit 0.30 reports pinches on macOS and
  iOS alone, so on Linux a touchpad pinch sends nothing (Ctrl+wheel and the keys still zoom).
- **Drag and drop:** Rune's own (winit's), no Wayland listener.
- **Open dialogs:** the system panel (through Rune). Open… takes several files (⇧ or ⌘ click);
  Open Folder… one folder at a time. For several folders: drag them onto the window, or copy
  them in the Finder and paste (⌘V).
- **Opening from the Finder** (`main.rs`, `on_open_files`): "Open With", a double-click on a
  `.hasami` project, files dropped on the Dock icon, `open -a Hasami FILE…`. macOS sends these
  as Apple Events, which Rune reads; they do what `hasami FILE` does, whether Hasami is running
  or not. The types are in the app's Info.plist (`packaging/macos/build.sh`): projects belong to
  Hasami; for videos, sound and GIFs it is only an alternate, so the app that opens them on a
  double-click stays. Choose Hasami in the Finder's Get Info → Open with to change that.
- **Awake while exporting** (`core/src/awake.rs`): during an export and while the convert queue
  runs, the Mac doesn't go to sleep by itself, and macOS doesn't slow Hasami down in the
  background. The screen may still turn off. Closing the lid still sleeps, and so does the Apple
  menu's Sleep. `pmset -g assertions` lists it as "Hasami is exporting". `hsm batch` does the same.
- **Notifications:** `osascript`'s `display notification` (title, subtitle, text), without the
  "Open folder" button. macOS may show them as coming from "Script Editor".
- **Shortcuts:** Rune maps the primary modifier to ⌘, and the UI names keys the Mac way: ⌘ for
  "Ctrl", ⌥ for "Alt", ⇧⌘B (`kit::keycap`, `kit::key_order`, `kit::keys`; Linux keeps "Ctrl").
- **Menu bar** (`ui/menu_bar.rs`, `menu_bar_mac.rs`; Linux has none):
  - **Hasami:** About Hasami, Settings… ⌘,, Check Dependencies (what `hsm doctor` checks, as a
    message; the full report goes to the log), Services, Hide, Hide Others, Show All, Quit ⌘Q.
  - **File:** Open… ⌘O, Open Folder… ⇧⌘O, Paste Link or Files, Open Recent ▸, Save Project ⌘S,
    Close Clip ⌘W, Reopen Closed Clips ⇧⌘T, Relink Missing Source…, Convert Whole… ⇧⌘B, Convert
    Queue ⇧Q, Export… ⌘E, Show Output Folder.
  - **Edit:** Undo ⌘Z and Redo ⇧⌘Z (Hasami's history, grey when empty), Cut, Copy, Paste,
    Select All (Rune's: text fields first), Delete Clip ⌫, Duplicate Clip ⌘D, Copy and Paste
    Clip Times.
  - **Clip:** Mark In I, Mark Out O, Mark Range V, Clip Here B, Clip This Scene G, Clip the
    Whole Scene ⇧G, Whole Video W, Split at Playhead S, Turn Right ⌘R, Turn Left ⇧⌘R, Add or
    Remove Marker M, Loop P ✓, Snap N ✓.
  - **Find:** Scene Cuts, Clips from Scenes, Split Clip at Scenes, One Clip per Part, Loud
    Parts, Clips from Loud Parts, Black Bars, Clear Markers and Scene Marks.
  - **View:** Zoom In =, Zoom Out −, Fit Whole Video `\`, Zoom to Clip `⇧\`, Library Overview ⌘L ✓,
    Sources Column ⌘B, Every Source's Clips ✓, Command Palette… ⌘K, Enter Full Screen ⌃⌘F.
  - **Window:** Minimize ⌘M, Zoom, Bring All to Front, the window. No Close: ⌘W closes the
    selected clip (like a browser tab); the red button closes the window.
  - **Help:** search, Keyboard Shortcuts, Recent Messages, Show the Log File, Hasami on GitHub,
    Support Hasami on Ko-fi….

  Every item runs a row of the command palette (by name) or the same method as its key; an
  item is grey when its key wouldn't act (a sheet is open, the overview hides the timeline,
  no clip is selected…). Keys go to the window first, exactly as without the menu: a menu
  item runs only when clicked.
- **FFmpeg:** the app includes its own build. Development builds use the available system tools.

## 6. Known not to work yet

- Intel Macs: no build yet.
- Cookies from browsers for yt-dlp: Safari's need Full Disk Access for the app.

## 7. Checking macOS from Linux

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
CARGO_FEATURE_PURE=1 CC_aarch64_apple_darwin=clang \
  cargo clippy --target aarch64-apple-darwin --workspace --all-targets
```

`CARGO_FEATURE_PURE=1` makes `blake3` (a Rune dependency) skip its C/assembly code, which needs
the macOS SDK; `CC_…=clang` because gcc doesn't know `-arch`. This only type-checks: nothing
links or runs without a Mac.
