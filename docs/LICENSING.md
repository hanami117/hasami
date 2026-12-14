# Licensing and credits

Hasami is copyright © 2026 hanami117 and distributed under the
[GNU General Public License, version 3 or later](../LICENSE) (`GPL-3.0-or-later`).
The AppStream metadata declares CC0-1.0.

## WebmGenerator

[dfaker's WebmGenerator](https://github.com/dfaker/WebmGenerator) (MPL-2.0) inspired
the workflow. Hasami implements it independently in Rust. The
[feature inventory](FEATURES.md) describes the original design and planned changes.
Hasami 0.1.0 contains no WebmGenerator code, data files, icons or fonts.

If a future version uses MPL data, preserve the original files and their licence under
`data/webmgenerator/`. Include a notice with the author, upstream URL, revision, file list
and any modifications. Verify the origin and licence of third-party models separately.

## Dependencies and bundles

- [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md) records the Rust dependencies, Rune
  and the SIL Open Font License for Inter and IBM Plex Mono. See the [contribution
  guide](../CONTRIBUTING.md) for regeneration and dependency checks.
- Hasami runs FFmpeg, ffprobe and gifski as processes and loads libmpv for playback.
  The AppImage and macOS build scripts bundle these tools. Source builds and the Arch
  packaging recipes use system copies. Link downloads always use an external yt-dlp.
- Check each package's `BUNDLED.txt`, licence texts, build scripts and corresponding
  sources against the actual binaries before distribution. The
  [release process](RELEASING.md) describes the source archives and their scope.
