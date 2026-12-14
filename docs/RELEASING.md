# Packages and releases

## Package targets

These are build outputs and packaging recipes. The table does not track publication.
The release workflow stages the packages separately. AUR publication follows the GitHub release.

| Package | Built by | What is inside | Uses from the system |
|---|---|---|---|
| `Hasami-<release>-x86_64.AppImage` (+ `Hasami-x86_64.AppImage`, the same bytes under a stable name) | `packaging/appimage/container.sh` (ubuntu:22.04) | Hasami, `hsm`, FFmpeg 9.1 (ffmpeg, ffprobe, libav*), libmpv, libass, zimg, gifski | glibc ≥ 2.35, libstdc++, Vulkan + the GPU driver, X11/Wayland, fontconfig/freetype/harfbuzz, ALSA, libpulse, curl, yt-dlp |
| `Hasami-<release>.dmg` (+ `Hasami-macOS.dmg`) | `packaging/macos/build.sh` on a Mac | Hasami.app: Hasami, `hsm`, FFmpeg 9.1 with libass, libmpv, gifski, and every library they need | macOS 13+, curl, yt-dlp |
| AUR `hasami` | `packaging/aur/PKGBUILD` (the release tarball) | Hasami, `hsm` | ffmpeg, mpv, curl; optional yt-dlp, gifski |
| AUR `hasami-bin` | `packaging/aur-bin/PKGBUILD` (the AppImage's two binaries) | Hasami, `hsm` | the same as `hasami` |
| `hasami-<release>.tar.gz` | `git archive` of the tag | the source | – |
| `hasami-<release>-bundled-sources.tar` | `packaging/release.sh --linux` | the sources of FFmpeg (macOS build), mpv, libplacebo and gifski | – |

[tools.env](../packaging/tools.env) pins the main tools. System library versions also
depend on the build environment. Check the package inventory and licence texts before
distribution. The bundled source archive includes the macOS FFmpeg source. For Linux,
retain the matching BtbN sources and build scripts separately, along with the sources
for other bundled libraries covered by the [source offer](../THIRD_PARTY_NOTICES.md).

### Why these choices

- **FFmpeg:** a GPL build (`--enable-gpl --enable-version3`), the licence Hasami already has, so
  x264, x265 and libass can be in it. libass is needed to burn in text subtitles (ASS, SRT);
  the Mac build enables it explicitly. On Linux, BtbN's
  `gpl-shared` build of the 9.1 branch is used as it is: glibc 2.28, every codec Hasami uses
  (x264, x265, libvpx, SVT-AV1, libaom, dav1d, Opus, LAME), NVENC and VAAPI, libass, and shared
  libraries so libmpv can use the same copy. Building it ourselves would mean pinning and
  building some forty libraries for no gain.
- **libmpv:** built from source on both systems against that FFmpeg, with only what Hasami's
  software render needs (no GL, Vulkan, Cocoa, X11, Wayland or Lua). One FFmpeg serves both the
  preview and the exports, and libmpv itself is 3 MB.
- **gifski: bundled.** It is small (about 2 MB), rarely changes, and makes the best GIFs. It is
  AGPL-3.0, which may be combined with Hasami's GPL-3.0; it also runs as a separate program.
- **yt-dlp: not bundled.** Sites change every few weeks and yt-dlp follows them; a copy frozen in
  a read-only AppImage or a signed app would break within a month, and the standalone builds add
  30 to 35 MB. Hasami uses the system's (pacman, Homebrew, pip, or yt-dlp's own binary, which
  updates itself with `yt-dlp -U`) and says so when it is missing.
- **What the AppImage leaves to the system:** glibc and libstdc++ (a GPU driver needs the
  system's, newer ones), the graphics stack, fontconfig/freetype/harfbuzz (the system's fonts and
  configuration), ALSA and libpulse (they must match the sound server; every desktop has them).
  The build stops if a binary needs any other library that isn't bundled.

### Sizes

Local build measurements from 2026-12-14 (Hasami 0.1.0).

| What | Size |
|---|---|
| AppImage (zstd squashfs) | 91 MB (239 MB unpacked: libavcodec alone is 118 MB, as BtbN builds every codec in) |
| macOS disk image | 36 MB (the app: 77 MB; `Contents/Frameworks` 49 MB, 28 libraries) |
| AUR `hasami-bin` package | 15 MB |
| `hasami` binary, stripped | 33.1 MB Linux x86_64, 24.3 MB macOS arm64 (`strip -x`) |
| `hsm` | 3.0 MB Linux, 2.6 MB macOS |
| Bundled tools: ffmpeg + ffprobe programs / gifski / libmpv | 0.8 MB / 1.5 MB / 3 MB (the FFmpeg libraries are the bulk) |
| yt-dlp, if it were bundled | +30 to 35 MB (standalone build), and stale within weeks |

## Checking build paths

Build distribution artifacts in a clean checkout with a neutral account and a fresh
target directory. Rust panic locations can include the Cargo cache path even after
stripping. FFmpeg can record its configure prefix. On macOS keep the checkout and
`CARGO_TARGET_DIR` outside the user home and remap Rust paths before building, including
the bundled tools. For example, with a home path without spaces, set
`export RUSTFLAGS="--remap-path-prefix=$HOME=/build"`.

Run `python3 -I scripts/check-build-paths.py target/macos.noindex/Hasami.app` on the Mac.
The Mac release script runs this check before upload. For local Linux builds, pass
`target/appimage/Hasami.AppDir` instead. This checks for the current builder's home in
unpacked files. Also review archive ownership, links, screenshots, package metadata and
sources from other build hosts. Rebuild any affected components from clean inputs.

## Making a release

Pushing a release tag starts the checks and creates a draft if they pass. Adding the DMG,
publishing and submitting Arch packages are separate steps.

1. **On a branch, then main:** set `version` in `Cargo.toml` (`[workspace.package]`), keep
   `BUILD` at 1 for a new version (raise it to rebuild the same version's packages), finalise the
   `## [<version>] - <date>` section of `CHANGELOG.md`, and set the matching entry to
   `type="stable"` with the release date and tag URL in
   `packaging/io.github.hanami117.hasami.metainfo.xml`, re-check the targets' `verified` dates
   (`data/targets.toml`), and regenerate the notices
   (`python3 -I scripts/third-party-notices.py > THIRD_PARTY_NOTICES.md`). Check the README
   and installation guides against the actual artifacts. Only advertise download links and
   AUR packages once verified. Merge to main.
2. **Tag:** `git tag -s v<version> -m "Hasami <version>"` on that main commit, then
   `git push origin v<version>`. The release workflow (`.github/workflows/release.yml`) checks
   the tag, runs the tests, builds the source tarball, `notes.md`, `latest.json`, the bundled
   sources and the AppImage, creates a **draft** release with them, and fills in the PKGBUILDs
   (artifact `aur`, with a diff in the run's summary).
3. **The DMG, on the Mac:** `git checkout v<version>`, then `packaging/macos/release.sh
   v<version>` (add `--dry-run` first to see what it would upload). It builds the DMG from the tag
   and adds it, its checksums and the complete `SHA256SUMS` to the draft. If the Linux files were
   published first (step 4 done by hand with `gh release edit --draft=false --latest`), it adds
   the DMG to the published release without replacing any file except `SHA256SUMS`, whose
   published lines it keeps. When the tag's copy of the script is older, run main's copy from
   outside the checkout (see the comment at the top of the script).
4. **Publish:** run the workflow by hand (Actions → release → Run workflow) with action
   `publish` and the tag. It checks that the draft has every file and that they match
   `SHA256SUMS`, publishes it and marks it Latest. From then on
   `releases/latest/download/latest.json` (the update notice) and the stable download names
   point at it. They only work once the repository is public.
5. **AUR:** review the generated PKGBUILDs, checksums and `.SRCINFO` files after
   publication. The manual `aur` job verifies the sources and needs `AUR_SSH_KEY` and
   `AUR_KNOWN_HOSTS` in the `release` environment. Its current `PUSH_FLAGS` expression
   resolves to `--dry-run` even with `AUR_PUSH=true` because the empty string is falsy.
   Verify the submission step separately before announcing either package.

Never replace a file after its checksum is pinned (the AUR pins the tarball and the AppImage): to
redo a release, delete the draft and the tag and start again; to repackage the same code, raise
`BUILD` and tag `v<version>-<build>`.

### Trying it without releasing

- AppImage: `CARGO_BUILD_JOBS=4 packaging/appimage/container.sh` (Docker or Podman; on an Apple
  silicon Mac it runs emulated, about 25 minutes the first time). Or run the workflow by hand
  with action `appimage-dry-run` (a Linux job only; the AppImage is kept as an artifact).
- macOS: `packaging/macos/build.sh`.
- AUR: in an Arch container, `makepkg --printsrcinfo` and `namcap PKGBUILD`; once a release
  exists, `makepkg -si`.
