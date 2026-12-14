//! Learns how close each encoder lands to the bitrate it is given, from finished encodes, so a
//! sized export's first attempt aims better: fewer retries, and less of the budget left unused.
//!
//! Per encoder, container and mode (two passes or one) it keeps a moving average of
//! `real bytes / predicted bytes` (`optimise::predict_bytes` of the asked bitrate). The first
//! bitrate is then the one whose prediction times that ratio lands on [`FIRST_AIM`] of the
//! limit. Stored in `cache_dir()/rate-model.json`: safe to delete.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::optimise;
use crate::targets::Encoder;

/// Where a first attempt aims with a learned ratio, as a share of the limit.
pub const FIRST_AIM: f64 = 0.955;
/// Weight of the newest encode in the moving average.
const ALPHA: f64 = 0.35;
/// Learned ratios are trusted within these bounds only. Never above 1: an encoder that
/// undershoots its bitrate gets more, but one that overshot elsewhere keeps the plain plan (the
/// retry already catches an overshoot, and x265's ratio measured on 4K made a 1080p export land
/// 11% short).
const RATIO_MIN: f64 = 0.85;
const RATIO_MAX: f64 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub ratio: f64,
    pub samples: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Model {
    pub schema: u32,
    pub entries: BTreeMap<String, Entry>,
}

impl Model {
    /// Adds one encode: `predicted` bytes for the bitrate asked, `real` bytes written. Absurd
    /// ratios (a failed encode, a broken file) are ignored.
    pub fn record(&mut self, key: &str, predicted: u64, real: u64) {
        if predicted == 0 || real == 0 {
            return;
        }
        let r = real as f64 / predicted as f64;
        if !(0.5..=2.0).contains(&r) {
            return;
        }
        let e = self.entries.entry(key.to_string()).or_insert(Entry { ratio: r, samples: 0 });
        if e.samples > 0 {
            e.ratio = (1.0 - ALPHA) * e.ratio + ALPHA * r;
        }
        e.samples += 1;
    }

    pub fn ratio(&self, key: &str) -> Option<f64> {
        self.entries.get(key).filter(|e| e.samples > 0 && e.ratio.is_finite()).map(|e| e.ratio.clamp(RATIO_MIN, RATIO_MAX))
    }
}

/// "vp9/webm/2".
pub fn key(enc: Encoder, container: &str, two_pass: bool) -> String {
    format!("{}/{container}/{}", enc.id(), if two_pass { 2 } else { 1 })
}

/// The video bitrate whose predicted size times `ratio` lands on [`FIRST_AIM`] of `max_bytes`.
pub fn first_bitrate(max_bytes: u64, duration: f64, audio_kbps: u32, container: &str, ratio: f64) -> u64 {
    if max_bytes == 0 || duration <= 0.0 || ratio <= 0.0 {
        return 0;
    }
    let (fixed, frac) = optimise::container_overhead(container);
    let want = FIRST_AIM * max_bytes as f64 / ratio;
    let stream_bytes = (want - fixed) / (1.0 + frac);
    let per_sec = stream_bytes * 8.0 / duration - audio_kbps as f64 * 1000.0 * 1.02;
    per_sec.max(0.0) as u64
}

static MODEL: Mutex<Option<Model>> = Mutex::new(None);

fn path() -> PathBuf {
    crate::paths::cache_dir().join("rate-model.json")
}

fn with_model<R>(f: impl FnOnce(&mut Model) -> R) -> R {
    let mut g = MODEL.lock().unwrap_or_else(|e| e.into_inner());
    let m = g.get_or_insert_with(|| std::fs::read_to_string(path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default());
    f(m)
}

/// The learned ratio for `key`, if any encode taught one.
pub fn learned(key: &str) -> Option<f64> {
    with_model(|m| m.ratio(key))
}

/// Records an encode and saves the model (a failed save only loses the lesson).
pub fn learn(key: &str, predicted: u64, real: u64) {
    let text = with_model(|m| {
        m.schema = 1;
        m.record(key, predicted, real);
        serde_json::to_string_pretty(m).ok()
    });
    if let Some(text) = text {
        let p = path();
        let tmp = p.with_extension(format!("json.{}.tmp", std::process::id()));
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, &p)).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn learns_a_moving_ratio() {
        let mut m = Model::default();
        assert_eq!(m.ratio("vp9/webm/2"), None);
        m.record("vp9/webm/2", 1_000_000, 930_000);
        assert!((m.ratio("vp9/webm/2").unwrap() - 0.93).abs() < 1e-9);
        m.record("vp9/webm/2", 1_000_000, 970_000);
        assert!((m.ratio("vp9/webm/2").unwrap() - (0.65 * 0.93 + 0.35 * 0.97)).abs() < 1e-9);
        // Nonsense is ignored; ratios are clamped when used.
        m.record("vp9/webm/2", 1_000_000, 10);
        m.record("vp9/webm/2", 0, 10);
        assert_eq!(m.entries["vp9/webm/2"].samples, 2);
        m.record("x265/mp4/2", 1_000_000, 1_900_000);
        assert_eq!(m.ratio("x265/mp4/2"), Some(1.0));
        assert_eq!(key(Encoder::Vp9, "webm", true), "vp9/webm/2");
    }

    #[test]
    fn first_bitrate_lands_on_the_aim() {
        for &(max, dur, audio, c, r) in &[(10_000_000u64, 60.0, 128u32, "mp4", 0.93), (4_194_304, 30.0, 64, "webm", 1.05), (10_000_000, 60.0, 0, "webm", 1.0)] {
            let b = first_bitrate(max, dur, audio, c, r);
            let landed = optimise::predict_bytes(b, audio, dur, c) as f64 * r;
            assert!((landed / max as f64 - FIRST_AIM).abs() < 0.002, "{landed} for {max}");
        }
        // An encoder that undershoots gets more than the plain budget, one that overshoots less.
        let plain = optimise::video_bitrate(10_000_000, 60.0, 128, "mp4");
        assert!(first_bitrate(10_000_000, 60.0, 128, "mp4", 0.9) > plain);
        assert!(first_bitrate(10_000_000, 60.0, 128, "mp4", 1.0) <= plain);
        assert_eq!(first_bitrate(0, 60.0, 0, "mp4", 1.0), 0);
    }
}
