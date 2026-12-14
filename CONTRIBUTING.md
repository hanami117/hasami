# Contributing to Hasami

Thank you for your interest. Bug reports, ideas and pull requests are welcome. For a bigger change, please
open an issue first, so we can agree on the approach before you spend time on it.

By contributing, you agree that your contribution is licensed under the project's licence,
`GPL-3.0-or-later`.

## Layout

| Folder | What it is |
|---|---|
| `app/` | The desktop app (`hasami`): Rust and [Rune](https://github.com/anomalyco/rune), pinned to one commit of Rune's `dev` branch. `app/src/ui/` has the views, `app/src/state/` the app state, `app/src/scenes.rs` the headless test scenes. |
| `core/` | Everything without a UI: the project model, undo, targets, encoders, the size optimiser, jobs, yt-dlp, analysis, paths. |
| `media/` | The preview (libmpv, loaded at run time, software render) and ffmpeg frames, thumbnails and waveforms. |
| `ctl/` | `hsm`, the command line. It talks to the app over a Unix socket; the protocol is in `ctl/src/lib.rs`. |
| `data/` | `targets.toml`, the built-in export targets with their limits and a `verified` date. |
| `packaging/` | The desktop entry, AppStream metainfo and icons; the AppImage (`appimage/`), the macOS app and disk image (`macos/`), the AUR packages (`aur/`, `aur-bin/`), the bundled tools' pins (`tools.env`) and `release.sh`. |
| `docs/` | [Architecture](docs/ARCHITECTURE.md), [features](docs/FEATURES.md), [UI](docs/UI.md), [roadmap](docs/ROADMAP.md), [macOS](docs/MACOS.md), [releasing](docs/RELEASING.md). |

## Build and run

You need Rust (stable, edition 2024), git, pkg-config, `ffmpeg` 7 or newer and `mpv` (for libmpv).
`yt-dlp` and `gifski` are optional.

```sh
cargo run -p hasami                 # the app
cargo run -p hasami-ctl --bin hsm   # hsm, against the running app
cargo run -p hasami-ctl --bin hsm -- doctor
```

On macOS, see [docs/MACOS.md](docs/MACOS.md).

## Tests

```sh
cargo test --workspace
cargo clippy --workspace --all-targets
```

The tests make their own media with ffmpeg (`testsrc2`, `sine`) in temporary folders. They need no network
and never touch your videos. The optional network tests are ignored by default.

macOS must keep compiling. If you change platform code, run the check in [docs/MACOS.md](docs/MACOS.md) §7
(`cargo clippy --target aarch64-apple-darwin --workspace --all-targets`), and put Linux-only code
(Wayland, D-Bus, `/proc`, NVENC…) behind `#[cfg(target_os = "linux")]`.

## Check the UI without a window

The app can render a scene with made-up data to a PNG, with no window and no sound. This is the best way to
check a UI change:

```sh
cargo run -p hasami -- --list-scenes
cargo run -p hasami -- --snap /var/tmp/hasami-snaps/workspace.png --scene workspace --size 1360x860 --scale 1
```

`--tree FILE` writes the element tree, `--script FILE` drives input, and `--frames N --out DIR` records
frames. Every view and state should have a scene. For the README, `sequence-playing` and
`grid-playing` render real, silent previews with generated media. `review`, `panorama` and
`library-150` exercise the other gallery views. Use a fresh scratch directory for
`TMPDIR` and the isolated settings below. Inspect visible text, paths and metadata before
committing a screenshot.

## Test a second copy beside your own

Hasami allows one copy at a time. To run another one (for a test) without touching your own settings, give it
its own folders and socket:

```sh
export HASAMI_TEST_INSTANCE=1 HASAMI_OFFLINE=1
export HASAMI_CTL_SOCKET=/var/tmp/hasami-test/hasami.sock
export XDG_CONFIG_HOME=/var/tmp/hasami-test/config XDG_DATA_HOME=/var/tmp/hasami-test/data
export XDG_CACHE_HOME=/var/tmp/hasami-test/cache XDG_STATE_HOME=/var/tmp/hasami-test/state
```

## Rules

- **External tools are processes** (ffmpeg, ffprobe, yt-dlp, gifski), started with an argument list, never
  through a shell. Filtergraphs go in script files.
- **No async runtime:** blocking threads and channels. Never block in a view, a handler or a poll.
- **No DRM circumvention.** yt-dlp is used as it is; Hasami adds no extractors and no decryption.
- **No WebmGenerator code.** Hasami follows WebmGenerator's ideas, but its code is written from scratch.
- **Test media is generated**, never real films or downloads. Don't commit personal paths or e-mail
  addresses.
- Write in plain, short English: in the UI, in messages and in docs.
- Add a line to [CHANGELOG.md](CHANGELOG.md) under `[Unreleased]` for a change people will notice.
- If you add or update a dependency, run `cargo deny check` and regenerate the notices:
  `python3 -I scripts/third-party-notices.py > THIRD_PARTY_NOTICES.md`. CI checks the generated notices.
