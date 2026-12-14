//! The user's settings: `$XDG_CONFIG_HOME/hasami/config.toml`.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// What an export does when a file with the name it wants is already there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OnExists {
    /// Keep the old file; the new one is `name (2)`.
    Number,
    /// Replace the old file.
    Overwrite,
    /// Ask each time.
    #[default]
    Ask,
}

/// What a start does with the last session (the autosave).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OnStart {
    /// The first screen offers Resume or New session.
    #[default]
    Ask,
    Resume,
    /// Start empty; the last session goes to Recent.
    Fresh,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// "On start".
    pub on_start: OnStart,
    /// Where finished clips go; unset = `~/Videos/Hasami`.
    pub out_dir: Option<PathBuf>,
    /// Where panoramas go; unset = `~/Pictures/Hasami`.
    pub pano_dir: Option<PathBuf>,
    /// Put the finished file on the clipboard.
    pub copy_when_done: bool,
    /// Show the finished files in the file manager after an export or a batch.
    pub open_after_export: bool,
    /// A browser name for yt-dlp's `--cookies-from-browser`. Unset (the default) = never
    /// touch browser cookies.
    pub cookies_from_browser: Option<String>,
    /// The target new projects start with; unset = Discord Free.
    pub default_target: Option<String>,
    /// An ffmpeg to use instead of the one on `PATH` (ffprobe is looked for next to it).
    pub ffmpeg_path: Option<PathBuf>,
    /// A yt-dlp to use instead of the one on `PATH`.
    pub ytdlp_path: Option<PathBuf>,
    /// Decode the preview on the GPU (`hwdec=auto-copy`). Off: software decoding, which seeks
    /// faster.
    pub hwdec: bool,
    /// No springs or fades.
    pub reduce_motion: bool,
    /// Batch convert: files converted at once (0 = 2 on machines with 8 threads or more, else 1).
    pub batch_parallel: usize,
    /// Batch convert: the file name template (unset = `{name}-{target}.{ext}`).
    pub batch_template: Option<String>,
    /// Batch convert: dropped folders are searched in their sub-folders too.
    pub batch_recursive: bool,
    /// Batch convert: find black bars in each file and crop them away.
    pub batch_remove_bars: bool,
    /// Look for black bars when a video is opened; new clips of it start without them.
    pub bars_on_open: bool,
    /// The Archive HEVC target's choices (quality level, Animation, Pad to 16:9, two passes).
    pub archive: crate::targets::ArchiveOpts,
    /// The length of a new clip (`B`, the Clip button, scene and loud clips cap at it), in
    /// seconds. WebmGenerator's "slice length" is 30.
    pub clip_length: f64,
    /// Name exported clips after where they start (`-22m04s`) instead of their place in the
    /// export (`-02`).
    pub name_by_time: bool,
    /// "If the file exists": ask (the default), add a number, or overwrite. Clip exports only:
    /// batch convert never replaces a file.
    pub on_exists: OnExists,
    /// "Clip this scene" (`G`): a scene up to this long is taken whole; a longer one is cut at
    /// pauses or camera moves to at most this, in seconds.
    pub scene_clip_max: f64,
    /// The shortest clip `G` cuts from a long scene, in seconds.
    pub scene_clip_min: f64,
    /// The quality new download cards start with.
    pub download_quality: crate::ytdlp::Quality,
    /// The most the cache of thumbnails, waveforms and scene cuts may hold, in megabytes.
    pub cache_limit_mb: u64,
    /// Export speed switches (`[speed]`: mezzanine, gpu_decode, stream_copy, parallel, learn).
    pub speed: crate::speed::SpeedOptions,
    /// The clip inspector's sections the user folded ("sound", "frame", "output", "tools").
    pub closed_sections: Vec<String>,
    /// The first-run tips already seen (their ids), so each shows once.
    pub tips_seen: Vec<String>,
    /// "Hide tips": none show until Settings brings them back.
    pub tips_off: bool,
    /// The Sources column is folded to a strip of posters (`Ctrl+B`).
    pub sources_collapsed: bool,
    /// The Sources column lists the clips of every source, not only the open one's.
    pub all_clips: bool,
    /// Ask once a day whether a newer Hasami is out (`core::update`). Off: nothing is sent.
    pub check_updates: bool,
}

/// A clip length setting inside its limits (0.1 s to 1 h); anything else is the default.
pub fn clean_clip_length(x: f64) -> f64 {
    if x.is_finite() && x > 0.0 { x.clamp(0.1, 3600.0) } else { crate::project::DEFAULT_CLIP }
}

impl Default for Settings {
    fn default() -> Self {
        Settings { on_start: OnStart::Ask, out_dir: None, pano_dir: None, copy_when_done: true, open_after_export: false, cookies_from_browser: None, default_target: None, ffmpeg_path: None, ytdlp_path: None, hwdec: false, reduce_motion: false, batch_parallel: 0, batch_template: None, batch_recursive: false, batch_remove_bars: false, bars_on_open: false, archive: crate::targets::ArchiveOpts::default(), clip_length: crate::project::DEFAULT_CLIP, name_by_time: false, on_exists: OnExists::Ask, scene_clip_max: crate::sceneclip::DEFAULT_MAX, scene_clip_min: crate::sceneclip::DEFAULT_MIN, speed: crate::speed::SpeedOptions::default(), cache_limit_mb: crate::cache::DEFAULT_LIMIT_MB, download_quality: crate::ytdlp::Quality::default(), closed_sections: Vec::new(), tips_seen: Vec::new(), tips_off: false, sources_collapsed: false, all_clips: false, check_updates: true }
    }
}

impl Settings {
    pub fn path() -> PathBuf {
        crate::paths::config_dir().join("config.toml")
    }

    /// The settings file, or the defaults when it is missing or can't be read (a damaged
    /// file is logged and left alone until the next save).
    pub fn load() -> Settings {
        let Ok(text) = std::fs::read_to_string(Self::path()) else { return Settings::default() };
        match toml::from_str(&text) {
            Ok(s) => s,
            Err(e) => {
                crate::log::warn(format!("config.toml can't be read, using the defaults: {e}"));
                Settings::default()
            }
        }
    }

    pub fn save(&self) {
        let path = Self::path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match toml::to_string_pretty(self) {
            Ok(s) => {
                if let Err(e) = std::fs::write(&path, s) {
                    crate::log::warn(format!("settings not saved to {}: {e}", path.display()));
                }
            }
            Err(e) => crate::log::warn(format!("settings not saved: {e}")),
        }
    }

    /// The clip length in seconds, inside its limits.
    pub fn clip_len(&self) -> f64 {
        clean_clip_length(self.clip_length)
    }

    /// "Longest scene clip", inside its limits (1 s to 1 h).
    pub fn scene_max(&self) -> f64 {
        let x = self.scene_clip_max;
        if x.is_finite() && x > 0.0 { x.clamp(1.0, 3600.0) } else { crate::sceneclip::DEFAULT_MAX }
    }

    /// "Scene clip min", inside its limits (0.1 s to the max).
    pub fn scene_min(&self) -> f64 {
        let x = self.scene_clip_min;
        // 3 s was the default before G grouped shots into scenes: a saved 3 is that old
        // default, not a choice.
        let x = if x.is_finite() && x > 0.0 && x != 3.0 { x } else { crate::sceneclip::DEFAULT_MIN };
        x.clamp(0.1, self.scene_max())
    }

    pub fn out_dir(&self) -> PathBuf {
        self.out_dir.clone().unwrap_or_else(crate::paths::default_output_dir)
    }

    pub fn pano_dir(&self) -> PathBuf {
        self.pano_dir.clone().unwrap_or_else(crate::paths::default_pictures_dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_round_trip() {
        let s: Settings = toml::from_str("").unwrap();
        assert!(s.copy_when_done && !s.open_after_export && s.out_dir.is_none() && s.cookies_from_browser.is_none());
        let s = Settings { out_dir: Some(PathBuf::from("/tmp/clips")), copy_when_done: false, hwdec: true, ytdlp_path: Some(PathBuf::from("/opt/yt-dlp")), ..Settings::default() };
        let back: Settings = toml::from_str(&toml::to_string_pretty(&s).unwrap()).unwrap();
        assert_eq!(s, back);
    }

    #[test]
    fn a_start_asks_by_default() {
        let s: Settings = toml::from_str("").unwrap();
        assert_eq!(s.on_start, OnStart::Ask);
        let s: Settings = toml::from_str("on_start = \"fresh\"").unwrap();
        assert_eq!(s.on_start, OnStart::Fresh);
    }

    #[test]
    fn an_existing_file_is_asked_about_by_default() {
        let s: Settings = toml::from_str("").unwrap();
        assert_eq!(s.on_exists, OnExists::Ask);
        let s: Settings = toml::from_str("on_exists = \"overwrite\"").unwrap();
        assert_eq!(s.on_exists, OnExists::Overwrite);
    }

    #[test]
    fn scene_clip_limits_default_and_stay_sane() {
        let s: Settings = toml::from_str("").unwrap();
        assert_eq!((s.scene_min(), s.scene_max()), (10.0, 60.0));
        let s: Settings = toml::from_str("scene_clip_max = 20.0\nscene_clip_min = 45.0").unwrap();
        assert_eq!((s.scene_min(), s.scene_max()), (20.0, 20.0));
        let s: Settings = toml::from_str("scene_clip_max = -1.0\nscene_clip_min = 0.0").unwrap();
        assert_eq!((s.scene_min(), s.scene_max()), (10.0, 60.0));
    }

    #[test]
    fn clip_length_defaults_to_thirty_seconds_and_stays_sane() {
        let s: Settings = toml::from_str("").unwrap();
        assert_eq!(s.clip_len(), 30.0);
        let s: Settings = toml::from_str("clip_length = 12.5").unwrap();
        assert_eq!(s.clip_len(), 12.5);
        for bad in [0.0, -3.0, f64::NAN, f64::INFINITY] {
            assert_eq!(clean_clip_length(bad), 30.0, "{bad}");
        }
        assert_eq!(clean_clip_length(0.001), 0.1);
        assert_eq!(clean_clip_length(1e9), 3600.0);
    }
}
