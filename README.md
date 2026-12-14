<p align="center">
  <img src="assets/icons/io.github.hanami117.hasami.svg" width="76" alt="">
</p>

<h1 align="center">Hasami 鋏</h1>

<p align="center">
  Press <strong>G</strong> to clip a scene. Preview the cut and export it to fit your upload limit.<br>
  A native video editor and batch converter for Linux and macOS.
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> ·
  <a href="#build-from-source">Build from source</a> ·
  <a href="#gallery">Gallery</a> ·
  <a href="CHANGELOG.md">Changelog</a>
</p>

[![Hasami with three clips, a sunset in the preview and the selected range highlighted on the waveform](docs/screenshots/hero.webp)](docs/screenshots/hero.webp)

**0.1.0 is in preparation.** [Build from source](#build-from-source) while we prepare the
[AppImage, macOS disk image and Arch packages](docs/RELEASING.md).

## Quick start

1. **Find a moment.** Drop a video into the Library. Scrub the timeline or press `Space` to play.
2. **Press `G`** to clip the scene at the playhead. For long scenes, Hasami selects a shorter
   range. Use `Shift+G` for the whole scene. Drag the handles to trim.
3. **Review with `Ctrl+E`.** Choose a preset for each file and untick clips you want to skip.
   Press `Ctrl+Enter` to export.

On macOS, use `Command` in place of `Ctrl`. Press `?` for shortcuts.

<details>
<summary>See the 17-second clip selected by G</summary>

[![The playhead at 27.58 seconds inside the selected scene from 23 to 40 seconds](docs/screenshots/g-scene-clip.webp)](docs/screenshots/g-scene-clip.webp)

</details>

Check size estimates and warnings before rendering. Export MP4, WebM, GIF or APNG.
For a specific upload limit, enter the size in MB or MiB.

[![Export review with Web, Discord and GIF presets, file size estimates and two warnings](docs/screenshots/export-review.webp)](docs/screenshots/export-review.webp)

For **whole videos**, select files in the Library, press `Ctrl+Shift+B` and choose a batch target.

## Build from source

You need stable Rust (edition 2024), Cargo, Git, a C toolchain, pkg-config, FFmpeg 7+
with ffprobe, and mpv with libmpv.

- **Linux x86_64** needs Wayland or X11 and a working Vulkan driver.
- **macOS 13+ on Apple silicon** needs the Xcode command line tools. See the
  [macOS guide](docs/MACOS.md) for dependencies and how to build the app bundle.

From the project root, run the following commands.

```sh
cargo build --workspace --release --locked
./target/release/hsm doctor
./target/release/hasami
```

For a Linux desktop installation, run `./install.sh`. It installs both programs under
`~/.local`. Use `./install.sh --uninstall` to remove them.

Optional tools include **yt-dlp** for links, **gifski** for GIFs and **curl** for Reddit,
board limits and update checks. Text subtitles require FFmpeg with libass.

## Gallery

### Sequence and soundtrack

Choose **One sequence** in the review, then **Edit sequence…**. Drag clips to reorder
them, select a join to change the transition, and mix or replace the original audio.
The soundtrack lane shows where the track loops and fades out.

[![Six clips on the sequence timeline with overlapping fades and a looping soundtrack below](docs/screenshots/sequence.webp)](docs/screenshots/sequence.webp)

<details>
<summary><strong>Grid</strong> · Play several clips side by side</summary>

Choose **Grid → Edit layout…** in the review. Drag clips into cells, resize them
and choose how to handle shorter clips.

[![A two-by-two grid with four playback lanes and a rendered preview](docs/screenshots/grid-editor.webp)](docs/screenshots/grid-editor.webp)

</details>

<details>
<summary><strong>Panorama</strong> · Turn a camera pan into one PNG</summary>

Right-click a clip and choose **Make panorama…**. Check the detected movement, adjust
the first and last frames, then save the stitched picture.

[![Panorama preview of a vertical camera move over a city at night](docs/screenshots/panorama.webp)](docs/screenshots/panorama.webp)

</details>

<details>
<summary><strong>Library</strong> · Pick videos for a batch</summary>

Press `Ctrl+L` to see all sources. Open any video to return to its clips.

[![Library overview showing a grid of generated video thumbnails](docs/screenshots/library.webp)](docs/screenshots/library.webp)

</details>

Click any screenshot for full resolution. All use generated media in Hasami’s headless scenes.

## Command line

`hsm` can convert files or stitch a panorama without opening the editor.
Use `./target/release/hsm` if you built from source without installing.

```sh
hsm targets
hsm batch --standalone --target web \
  --first 3 --out converted input.mp4
hsm panorama pan.mkv --from 0 --to 4 \
  -o panorama.png
```

Use `hsm open`, `hsm status` and `hsm export` to control a running session.
Run `hsm --help` for the full list.

## Privacy and support

Local editing needs no account. Hasami can check for updates and refresh 4chan board
limits daily. Set `HASAMI_OFFLINE=1` to disable those checks. Link downloads still use the
network. Browser cookies are off by default.

Before [reporting a bug](https://github.com/hanami117/hasami/issues), remove names, paths
and private links from logs and diagnostics. See [Security](SECURITY.md) for private reports.

[Contributing](CONTRIBUTING.md) · [Roadmap](docs/ROADMAP.md) ·
[Architecture](docs/ARCHITECTURE.md) · [Support on Ko-fi](https://ko-fi.com/hanami117)

## Credits and licence

Inspired by [WebmGenerator](https://github.com/dfaker/WebmGenerator) by dfaker.
Hasami is written in Rust with [Rune](https://github.com/anomalyco/rune).
FFmpeg handles encoding and analysis, and libmpv powers playback.

Copyright © 2026 hanami117 · [GPL-3.0-or-later](LICENSE) ·
[Licensing](docs/LICENSING.md) · [Third-party notices](THIRD_PARTY_NOTICES.md)
