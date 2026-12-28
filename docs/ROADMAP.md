# Hasami roadmap

## Status

**0.1.0 is out** for Linux x86_64 (AppImage, AUR `hasami` and `hasami-bin`). The macOS disk
image follows.
This table tracks implementation. Package publication is a separate step.

| Stage | What | State |
|---|---|---|
| 1 | Analysis and plan: the WebmGenerator inventory ([FEATURES.md](FEATURES.md)), the UI concept ([UI.md](UI.md)), the architecture ([ARCHITECTURE.md](ARCHITECTURE.md)) | done |
| 2 | The preview: libmpv's software render drawn by Rune ([spikes/preview.md](spikes/preview.md)) | done |
| 3 | Timeline and cuts: clips, scene and loudness analysis, `G` scene clips, markers, undo, projects, the Library with hundreds of sources | done |
| 4 | Encode and presets: size targets for Web, Discord, Telegram, 4chan (limits read live), Archive HEVC / AV1, GIF (gifski), APNG; NVENC and VideoToolbox; the export review; Convert whole and its queue; `hsm batch` | done |
| 5 | yt-dlp: link cards, quality, sections, Reddit posts to their original media | done (see below for what is left) |
| 6 | Compose: per-clip speed, volume, fades, crop, turn, burned-in subtitles, soundtracks, sequences with 8 transitions, the grid editor, Make panorama | done (filters and keyframes are left) |
| 7 | Packaging and release 0.1: AppImage, AUR `hasami` and `hasami-bin`, macOS disk image, update notice, notices | Linux released 2026-12-15; macOS disk image pending ([RELEASING.md](RELEASING.md)) |

### Stage 7: packaging and release 0.1

- [x] `install.sh` (binaries, menu entry, hicolor icons, `--uninstall`), tested in a container.
- [x] AppStream metainfo, desktop entry, the final icon.
- [x] AppImage with FFmpeg, libmpv and gifski inside; AUR recipes for `hasami` and
      `hasami-bin`; macOS disk image with FFmpeg, libmpv and gifski inside (no Homebrew).
- [x] `packaging/release.sh`, the release workflow (`.github/workflows/release.yml`), and the
      update notice (`latest.json` on each release, read once a day, can be turned off).
- [x] README with screenshots, CONTRIBUTING, SECURITY, issue templates,
      Cargo metadata.
- [x] THIRD_PARTY_NOTICES, About with credits to WebmGenerator and the licences.
- [x] Lightness budgets measured (below).
- [ ] Recheck platform limits and test the packaged builds on both supported platforms.
- [x] Tag and publish 0.1.0, then verify the public downloads and Arch packages (Linux).
- [ ] Add the 0.1.0 macOS disk image to the release.

## Next

Left from the stages above, roughly in this order:

- **Filters and keyframes** (stage 6): a curated filter set with a live preview, keyframe lanes,
  saved looks; WebmGenerator's filter catalogue.
- **yt-dlp** (stage 5): a format sheet, playlists, live capture ("cut here, keep recording"),
  cookies from a file, logins in the keyring, a managed and self-updating yt-dlp copy.
- **Analysis:** speech regions, a loop finder, snap to action.
- **Targets:** re-verify every platform's limits before each release, a custom target editor,
  import WebmGenerator profiles.
- **Export:** history, drag the finished file out of the window.

Later:

- macOS: open files from the Finder (Apple Events), several files in one Open dialog,
  notification buttons, an Intel build, a Homebrew cask.
- Windows: a zip or installer with the tools inside, AMF / QSV encoders.
- A zero-copy GPU preview (Rune takes dmabufs since `2c23e0a`; mpv has to render to one).
- VR 360 head tracking, find similar sounds, face-aware crop, screen recording, beat-synced
  cutting.

## Lightness budgets

Release builds. Measured headless unless the row says otherwise. Package sizes are in
[RELEASING.md](RELEASING.md#sizes).

| Budget | Target | Measured |
|---|---|---|
| Stripped binary (no bundled tools) | ≤ 30 MB | over budget: 33.1 MB on Linux x86_64 (0.1.0), 34.9 MB on macOS arm64 (Rune `2c23e0a`) |
| RAM, window with a 1080p preview | ≤ 250 MB | 160–210 MB for the player headless; the window: checked live |
| CPU at rest (paused, idle) | 0% | headless: no frames drawn at rest |
| Preview render, 1080p30 | < 25% of one core | 5–7% |
| Exact seek, 1080p H.264 | ≤ 150 ms | 40 ms average, 61 ms max |
| First frame after launch | ≤ 300 ms | headless, start to first frame drawn and the process gone: 46 ms warm, 390 ms cold (macOS, M-series); the window: checked live |
| `hsm status` round trip | ≤ 20 ms | needs the live app (its socket isn't opened headless) |
| Library with 150 sources: frame CPU while scrolling and Select all (1360×860) | p95 ≤ 8 ms | p50 1.2 ms, p95 3.2 ms |
| One workspace, 150 sources: column scroll, Select all, fold, overview | p95 ≤ 8 ms | p50 1.0 ms, p95 2.9 ms |
| Export review, 200 clips: scroll, walk, group / sort / tick changes | p95 ≤ 8 ms | p50 0.7 ms, p95 3.4–3.7 ms |
| Convert sheet with 150 picked files | p95 ≤ 8 ms | p50 0.6 ms, p95 1.4 ms |
| `G` on a 4K file with no cuts known (generated 10 min H.264) | a few s | 2.0 s |
