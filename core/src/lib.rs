//! Hasami's core: everything without a UI. The project model and undo, probing, targets
//! (presets), the ffmpeg command builder, the size optimiser, the export jobs, yt-dlp and
//! Reddit links.

pub mod awake;
pub mod batch;
pub mod cache;
pub mod duration;
pub mod copy;
pub mod cutops;
pub mod disk;
pub mod encode;
pub mod fourchan;
pub mod grid;
pub mod iogate;
pub mod jobs;
pub mod log;
pub mod optimise;
pub mod panorama;
pub mod paths;
pub mod analyse;
pub mod sceneclip;
pub mod probe;
pub mod project;
pub mod ratemodel;
pub mod recent;
pub mod reddit;
pub mod sequence;
pub mod session;
pub mod settings;
pub mod speed;
pub mod subcache;
pub mod targets;
pub mod timecode;
pub mod tools;
pub mod tracks;
pub mod undo;
pub mod update;
pub mod ytdlp;

/// Wayland app_id, desktop entry, icon name and macOS bundle id.
pub const APP_ID: &str = "io.github.hanami117.hasami";

/// The build number (the `BUILD` file), shown next to the version.
pub const BUILD: &str = include_str!("../../BUILD");

/// Package version and build number, as shown by both binaries.
pub fn version_line() -> String {
    format!("{} (build {})", env!("CARGO_PKG_VERSION"), BUILD.trim())
}
