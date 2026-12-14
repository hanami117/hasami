# Hasami: convert whole videos, and cut clips, WebMs and GIFs (Rust + Rune)

Instructions for coding agents working in this repository. People: start with
[CONTRIBUTING.md](CONTRIBUTING.md). A maintainer may keep private notes in `CLAUDE.local.md`
(ignored by git); read it too when it exists.

Hasami (鋏, "scissors" / crab claws) follows the ideas of WebmGenerator (dfaker, Python/Tkinter,
MPL-2.0, no longer maintained) as a fluid, modern GPU app: cuts on a timeline, filters,
sequences with transitions, grids, size-targeted encoding with platform presets (4chan,
Discord…), and yt-dlp downloads.

**There are no modes: the Library is the hub.**

- Every file, however it arrives (drop, paste, Open, a folder, `hsm open`, `hsm batch`),
  lands in the Library as a source.
- **Clip:** open a source, cut on the timeline (or `W` for the whole video), Export.
- **Convert whole** is an action on picked sources: a sheet with the target, size, format and
  options sends them to the batch queue (`core/src/batch.rs`, `app/src/batch.rs`,
  `app/src/ui/batch.rs`). The queue is a sheet opened from the top bar's pill.
- The Library stays fast with hundreds of sources: a virtual list, probes and posters only for
  the rows on screen.

- App id, desktop entry, icon name, Wayland `app_id` and macOS bundle id:
  `io.github.hanami117.hasami`. Binaries: `hasami` (app) and `hsm` (control CLI).
- Licence: GPL-3.0-or-later. See docs/LICENSING.md for WebmGenerator attribution and data.
  **Never copy WebmGenerator code.**
- Platforms: Linux first, then macOS, then Windows.

## Read first

1. `docs/ARCHITECTURE.md`: crates, the preview design (libmpv SW render → Rune `NativeSurface`),
   jobs, yt-dlp, data formats, paths, packaging.
2. `docs/FEATURES.md`: the WebmGenerator inventory with port / improve / drop verdicts.
3. `docs/UI.md`: screens, flow, visual language, keyboard map, scenes.
4. `docs/ROADMAP.md`: what is done and what is next. `docs/RELEASING.md`: packages and releases.
5. `docs/MACOS.md`: building and checking macOS.

## Architecture

- **UI:** Rust + [Rune](https://github.com/anomalyco/rune), pinned to one commit
  (`f3d04f3f2069d177d04c963b0ba9f6b2065e46eb`).
- **Crates:** `app` (Rune UI), `core` (no UI: model, undo, graph, encoders, targets, optimiser,
  jobs, yt-dlp, analysis, paths, update check), `media` (libmpv preview + ffmpeg
  frames/waveform), `ctl` (`hsm` protocol and binary).
- **Preview:** libmpv via dlopen, software render API, frames pushed to `rune::NativeSurface`.
  Never `--wid` embedding (broken on Wayland).
- **External tools are processes:** ffmpeg, ffprobe, yt-dlp, gifski, curl, spawned with argv
  vectors, never through a shell. Filtergraphs go in script files.
- **No async runtime:** blocking threads and channels; results reach the UI through
  `AppHandle::update_if`, returning true only on a visible change.
- **`hsm`:** JSON lines over `$XDG_RUNTIME_DIR/hasami.sock` (`HASAMI_CTL_SOCKET` overrides).
  The same socket gives single instance.
- **Storage:** XDG paths (`core/src/paths.rs`), TOML for user data, JSON for projects. Never
  write next to the binary or into the current directory.

## Constraints

- **macOS must keep compiling.** Before the last commit of a branch, run the check in
  `docs/MACOS.md` §7. Linux-only code (Wayland, D-Bus, portals, CUDA/NVENC, `/sys`, `/proc`)
  goes behind `#[cfg(target_os = "linux")]` with a macOS path or a no-op.
- **No DRM circumvention.** yt-dlp is used as-is; Hasami never adds extractors or decryption.
- **Credentials** (site logins for yt-dlp) live in the system keyring, never in files or logs.
- **No personal data in committed files:** no real names, e-mail addresses, home paths with
  usernames, tokens, or real user files or URLs. Test media is generated
  (`ffmpeg -f lavfi testsrc2/sine`).
- **Licences:** dependencies pass `cargo deny check licenses`. Keep upstream attributions.
  Bundled tools are listed in `THIRD_PARTY_NOTICES.md` with their
  licence and source.
- **Platform limits in targets** are facts that change: re-check them before each release.
  Record the month in `verified` or keep `"unverified"` until confirmed.

## Rules that keep the developer's setup safe

- **Never run the app windowed from an agent.** Check UI headless:
  ```
  ./target/debug/hasami --snap /var/tmp/hasami-snaps/out.png --scene <name> --size 1360x860 --scale 1
  ```
  `--tree FILE` dumps the element tree, `--script FILE` drives input, `--frames N --out DIR`
  records frames, and `--list-scenes` lists scenes. Every view and state gets a scene with fake
  data. Guard mpv playback with sound, network, yt-dlp, the socket, the update check and the
  clipboard with `rune::is_headless()`.
- **A second copy for tests** needs `HASAMI_TEST_INSTANCE=1`, a scratch `HASAMI_CTL_SOCKET`,
  `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_CACHE_HOME` and `XDG_STATE_HOME`, and
  `HASAMI_OFFLINE=1` unless network is the point.
- **Scratch files go on disk, not in RAM.** `/tmp` may be a RAM disk (tmpfs): generated media,
  frames, snapshots, test exports and builds can fill it. Put them under
  `/var/tmp/hasami-<topic>/` (or `TMPDIR=/var/tmp/hasami-tmp` for test runs), and delete them
  when the work is done.
- **Don't touch the user's mpv config** (libmpv runs with `config=no`), their yt-dlp config
  (`--ignore-config`), their browsers' cookies, or their videos.
- **Don't download from the internet in tests.** Never hit real sites in CI.
- **Performance:**
  - `poll` and `update_if` return true only on a visible change
  - never block in view, handler or poll
  - virtualise the timeline and lists
  - thumbnails at display size
  - measure with release builds

## Git

- Commit messages: imperative subject ≤ 72 chars, body explaining why.
- Before committing, check the diff for personal names, e-mails, home paths and tokens.
- CHANGELOG: Keep a Changelog format, an `## [Unreleased]` line for each merged feature.
- Write in plain, short English: in docs, commit messages, UI text and `hsm` output.
