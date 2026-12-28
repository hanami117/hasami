# Changelog

This project follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Added

- macOS: drop a link from a browser on the window, as on Linux.
- macOS: open files from the Finder. Use "Open With", double-click a `.hasami` project, or drop
  files on the Dock icon.
- macOS: pick several files at once in the Open dialog.
- macOS: the Mac stays awake while Hasami exports or converts. The screen may still turn off.

### Changed

- Rune, which draws Hasami, is a month newer. File names in any script your system has a font
  for are shown. Files dropped on a Wayland window now arrive through Rune.
- The dialogs for a subtitle file and a soundtrack let you pick one file, as they use one.

### Fixed

- Opening a project no longer replaces unsaved work. That work is kept under Recent.

## [0.1.0] - 2026-12-15

### Added

- Open files, folders and links in one Library. Pick whole videos to convert in a queue,
  or cut clips on a timeline with thumbnails, a waveform, scene boundaries and markers.
- Press `G` to clip the scene at the playhead. For long scenes, Hasami looks for a shorter
  section around the playhead. `Shift+G` requests the whole scene.
- Trim, split, crop, rotate and mirror clips. Adjust speed, fades, volume, frame rate
  and output size. Select audio tracks and burn in text or bitmap subtitles.
- Review clips, size estimates and warnings before export. Use a preset per file or a
  shared target for a sequence or grid. Set custom size limits in MB or MiB.
- Export MP4, WebM, GIF and APNG. Archive HEVC and AV1 support HDR preservation.
  Stream copy cuts at keyframes. Available encoders depend on the FFmpeg build and hardware.
- Arrange a sequence with eight transition styles, or build a grid with custom layouts,
  lengths and audio rules. Add a soundtrack to a clip, sequence or grid and preview the mix.
- Stitch a camera pan into a wide or tall PNG with **Make panorama** or `hsm panorama`.
- Fetch links and selected time ranges using an external yt-dlp installation.
- Save `.hasami` projects, recover autosaves and undo edits. Use the command palette
  and desktop shortcuts, KDE Global Menu or the macOS menu bar.
- Check tools with `hsm doctor`, control the running app and convert files independently
  with `hsm batch --standalone`.
- Build scripts for Linux x86_64 and macOS on Apple silicon, Arch packaging templates,
  an optional update check and third-party notices.
