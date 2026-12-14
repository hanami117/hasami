//! 4chan's upload limits, live. Every board has its own (size, length, sound), and they change
//! now and then, so the targets with a `board` take theirs from 4chan's own board list:
//!
//! - Source: <https://a.4cdn.org/boards.json>, the read-only JSON API (documented at
//!   <https://github.com/4chan/4chan-API>). Per board: `max_filesize` and `max_webm_filesize`
//!   in bytes (4 194 304 = 4 MiB), `max_webm_duration` in seconds, and `webm_audio` = 1 on the
//!   boards that take sound (the field is absent elsewhere).
//! - Checked on 2026-12-04: /tv/ and most boards 4 MiB · 120 s · no sound; /gif/ 4 MiB · 300 s ·
//!   sound; /wsg/ 6 MiB · 400 s · sound; /b/ 2 MiB · 120 s · no sound. Those are the values
//!   built into `data/targets.toml`, used when nothing was ever fetched.
//! - The list has no field for MP4. 4chan takes MP4 only as H.264 + AAC, under the same
//!   limits (decided 2026-12-04): the MP4 format of a board target uses them too.
//!
//! The answer is kept in the cache folder for a day ([`TTL`]). It is fetched by `curl` (a
//! process, as every external tool here; no HTTP code in Hasami), never in headless runs and
//! never with `HASAMI_OFFLINE=1`. Without curl or a network the last answer stays in use,
//! however old; without any, the built-in values.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::targets::{AudioRule, Target};

pub const URL: &str = "https://a.4cdn.org/boards.json";
/// How long a fetched list is trusted before it is fetched again.
pub const TTL: Duration = Duration::from_secs(24 * 3600);
/// The sound bitrate a board target gets when its board starts taking sound.
const DEFAULT_AUDIO_KBPS: u32 = 64;

/// One board's limits, as 4chan names them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Board {
    /// `tv`, `gif`, `wsg`…
    pub board: String,
    /// Bytes, for any file.
    pub max_filesize: u64,
    /// Bytes, for videos.
    pub max_webm_filesize: u64,
    /// Seconds.
    pub max_webm_duration: f64,
    /// 1 when videos may have sound.
    pub webm_audio: u8,
}

impl Board {
    /// The size limit of a video: the video limit, never above the board's file limit.
    pub fn video_bytes(&self) -> u64 {
        match (self.max_webm_filesize, self.max_filesize) {
            (0, f) => f,
            (w, 0) => w,
            (w, f) => w.min(f),
        }
    }
}

/// A fetched board list and when it was fetched (seconds since 1970).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Limits {
    pub fetched: u64,
    pub boards: Vec<Board>,
}

impl Limits {
    pub fn board(&self, name: &str) -> Option<&Board> {
        self.boards.iter().find(|b| b.board == name)
    }

    /// Fetched less than [`TTL`] before `now`.
    pub fn is_fresh(&self, now: u64) -> bool {
        now >= self.fetched && now - self.fetched < TTL.as_secs()
    }

    /// "2026-12-04", the day it was fetched (UTC).
    pub fn date(&self) -> String {
        let (y, m, d) = civil(self.fetched / 86_400);
        format!("{y:04}-{m:02}-{d:02}")
    }
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Days since 1970-01-01 → (year, month, day), UTC.
fn civil(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + u64::from(m <= 2), m, d)
}

/// The boards of a `boards.json` answer. An answer without usable boards is an error (a
/// captive portal's page, an API change): it must never wipe good limits.
pub fn parse(json: &str) -> Result<Vec<Board>, String> {
    #[derive(Deserialize)]
    struct Answer {
        boards: Vec<Board>,
    }
    let a: Answer = serde_json::from_str(json).map_err(|e| format!("not a board list ({e})"))?;
    let boards: Vec<Board> = a.boards.into_iter().filter(|b| !b.board.is_empty() && b.video_bytes() > 0).collect();
    if boards.is_empty() {
        return Err("the board list has no boards with limits".into());
    }
    Ok(boards)
}

/// `$XDG_CACHE_HOME/hasami/4chan-boards.json`.
pub fn cache_path() -> PathBuf {
    crate::paths::cache_dir().join("4chan-boards.json")
}

pub fn load_cache(path: &Path) -> Option<Limits> {
    let l: Limits = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    (!l.boards.is_empty()).then_some(l)
}

pub fn save_cache(path: &Path, limits: &Limits) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string(limits).unwrap_or_default())?;
    std::fs::rename(&tmp, path)
}

/// `HASAMI_OFFLINE` is set (to anything but 0): nothing is fetched.
pub fn offline() -> bool {
    std::env::var("HASAMI_OFFLINE").is_ok_and(|v| !v.is_empty() && v != "0")
}

/// The curl arguments for the board list: quiet, failing on HTTP errors, at most `secs`.
pub fn curl_args(secs: u32) -> Vec<String> {
    let agent = format!("hasami/{}", env!("CARGO_PKG_VERSION"));
    ["-fsSL", "--max-time", &secs.to_string(), "--proto", "=https", "-A", &agent, URL].map(String::from).to_vec()
}

/// Fetches the board list with `curl`. Blocks up to `secs` seconds: call off the UI thread.
pub fn fetch(curl: &Path, secs: u32) -> Result<Limits, String> {
    let out = Command::new(curl).args(curl_args(secs)).stdin(Stdio::null()).stderr(Stdio::piped()).output().map_err(|e| format!("curl: {e}"))?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr).trim().lines().last().unwrap_or("").to_string();
        return Err(if why.is_empty() { format!("curl stopped (exit code {})", out.status.code().map_or("?".into(), |c| c.to_string())) } else { why });
    }
    Ok(Limits { fetched: now(), boards: parse(&String::from_utf8_lossy(&out.stdout))? })
}

/// What [`refresh`] did.
#[derive(Clone, Debug, PartialEq)]
pub enum Refresh {
    /// The cached list is young enough.
    Fresh(Limits),
    /// A new list was fetched and cached.
    Fetched(Limits),
    /// Nothing fetched (offline, no curl, no network): the old list if there is one, and why.
    Kept(Option<Limits>, String),
}

impl Refresh {
    pub fn limits(&self) -> Option<&Limits> {
        match self {
            Refresh::Fresh(l) | Refresh::Fetched(l) => Some(l),
            Refresh::Kept(l, _) => l.as_ref(),
        }
    }
}

/// The board limits to use now: the cache when it is fresh (and `force` is off), else a fetch
/// (cached for next time), else whatever the cache has. Blocks for the fetch.
pub fn refresh(cache: &Path, force: bool, secs: u32) -> Refresh {
    let cached = load_cache(cache);
    if !force
        && let Some(l) = cached.clone().filter(|l| l.is_fresh(now()))
    {
        return Refresh::Fresh(l);
    }
    if offline() {
        return Refresh::Kept(cached, "offline (HASAMI_OFFLINE)".into());
    }
    let Some(curl) = crate::tools::which("curl") else { return Refresh::Kept(cached, "curl is not installed".into()) };
    match fetch(&curl, secs) {
        Ok(l) => {
            if let Err(e) = save_cache(cache, &l) {
                crate::log::warn(format!("4chan limits not cached: {e}"));
            }
            Refresh::Fetched(l)
        }
        Err(e) => Refresh::Kept(cached, e),
    }
}

/// Gives every target with a `board` that board's limits: size, length, and whether sound is
/// allowed. Stamps them verified in the month of the fetch. Returns how many changed.
pub fn apply(targets: &mut [Target], limits: &Limits) -> usize {
    let mut changed = 0;
    let (y, m, _) = civil(limits.fetched / 86_400);
    for t in targets.iter_mut().filter(|t| !t.board.is_empty()) {
        let Some(b) = limits.board(&t.board) else { continue };
        let before = t.clone();
        t.max_bytes = b.video_bytes();
        if b.max_webm_duration > 0.0 {
            t.max_duration = b.max_webm_duration;
        }
        if b.webm_audio == 1 {
            if t.audio == AudioRule::Forbidden {
                t.audio = AudioRule::Optional;
            }
            if t.audio_bitrate == 0 {
                t.audio_bitrate = DEFAULT_AUDIO_KBPS;
            }
        } else {
            t.audio = AudioRule::Forbidden;
            t.audio_bitrate = 0;
        }
        t.verified = format!("{y:04}-{m:02}");
        t.render_variant();
        if *t != before {
            changed += 1;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::targets::{builtin, find};

    /// The shape of the real answer (2026-12-04), cut down to four boards, one of them changed.
    const SAMPLE: &str = r#"{"boards":[
        {"board":"tv","title":"Television & Film","ws_board":1,"per_page":15,"pages":10,"max_filesize":4194304,"max_webm_filesize":4194304,"max_comment_chars":2000,"max_webm_duration":120,"bump_limit":300,"image_limit":150,"cooldowns":{"threads":600,"replies":60,"images":60},"meta_description":"x","is_archived":1},
        {"board":"gif","max_filesize":4194304,"max_webm_filesize":4194304,"max_webm_duration":300,"webm_audio":1},
        {"board":"wsg","max_filesize":8388608,"max_webm_filesize":8388608,"max_webm_duration":600,"webm_audio":1},
        {"board":"s4s","max_filesize":2097152,"max_webm_filesize":4194304,"max_webm_duration":120},
        {"board":"","max_filesize":1}
    ]}"#;

    #[test]
    fn parses_the_board_list() {
        let b = parse(SAMPLE).unwrap();
        assert_eq!(b.len(), 4);
        assert_eq!((b[0].board.as_str(), b[0].video_bytes(), b[0].max_webm_duration, b[0].webm_audio), ("tv", 4 << 20, 120.0, 0));
        assert_eq!(b[1].webm_audio, 1);
        // A video is never larger than the board's own file limit.
        assert_eq!(b[3].video_bytes(), 2 << 20);
        assert!(parse("<html>Sign in to the hotel Wi-Fi</html>").is_err());
        assert!(parse(r#"{"boards":[]}"#).is_err());
        assert!(parse(r#"{"boards":[{"board":"tv"}]}"#).is_err());
    }

    #[test]
    fn dates() {
        assert_eq!(civil(0), (1970, 1, 1));
        // 2026-12-04 00:00 UTC.
        let l = Limits { fetched: 1_796_342_400, boards: vec![] };
        assert_eq!(l.date(), "2026-12-04");
        assert_eq!(civil(11_016), (2000, 2, 29));
        assert!(l.is_fresh(l.fetched + 3600) && !l.is_fresh(l.fetched + 25 * 3600) && !l.is_fresh(l.fetched - 5));
    }

    #[test]
    fn board_targets_follow_the_list() {
        let mut all = builtin();
        let limits = Limits { fetched: 1_796_342_400 + 40 * 86_400, boards: parse(SAMPLE).unwrap() };
        let wsg0 = find(&all, "4chan-wsg").unwrap().clone();
        assert_eq!((wsg0.max_bytes, wsg0.max_duration), (6 << 20, 400.0));
        // Only /wsg/ differs from what is built in: 8 MiB, 600 s. /b/ is not in the sample.
        assert_eq!(apply(&mut all, &limits), 3, "tv, gif and wsg get the new stamp");
        let wsg = find(&all, "4chan-wsg").unwrap();
        assert_eq!((wsg.max_bytes, wsg.max_duration, wsg.audio), (8 << 20, 600.0, AudioRule::Optional));
        assert_eq!(wsg.variant, "8 MiB · sound");
        assert_eq!(wsg.verified, "2027-01");
        let tv = find(&all, "4chan-tv").unwrap();
        assert_eq!((tv.max_bytes, tv.audio, tv.audio_bitrate), (4 << 20, AudioRule::Forbidden, 0));
        assert_eq!(find(&all, "4chan-b").unwrap().max_bytes, 2 << 20);
        // Targets without a board never change.
        assert_eq!(find(&all, "discord-free"), find(&builtin(), "discord-free"));
        // A board that starts taking sound gets a bitrate; one that stops loses it.
        let mut flip = limits.clone();
        flip.boards[0].webm_audio = 1;
        flip.boards[1].webm_audio = 0;
        apply(&mut all, &flip);
        let tv = find(&all, "4chan-tv").unwrap();
        assert_eq!((tv.audio, tv.audio_bitrate), (AudioRule::Optional, 64));
        let gif = find(&all, "4chan-gif").unwrap();
        assert_eq!((gif.audio, gif.audio_bitrate), (AudioRule::Forbidden, 0));
    }

    #[test]
    fn the_cache_round_trips_and_offline_keeps_it() {
        let dir = std::env::temp_dir().join(format!("hasami-4chan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("cache/4chan-boards.json");
        assert_eq!(load_cache(&path), None);
        let l = Limits { fetched: now() - 10, boards: parse(SAMPLE).unwrap() };
        save_cache(&path, &l).unwrap();
        assert_eq!(load_cache(&path), Some(l.clone()));
        // Fresh: used as it is, no fetch.
        assert_eq!(refresh(&path, false, 1), Refresh::Fresh(l.clone()));
        // A damaged cache is no cache.
        std::fs::write(&path, "{").unwrap();
        assert_eq!(load_cache(&path), None);
        let _ = std::fs::remove_dir_all(&dir);
        let a = curl_args(8);
        assert_eq!(a.last().map(String::as_str), Some(URL));
        assert!(a.windows(2).any(|w| w[0] == "--max-time" && w[1] == "8") && a.windows(2).any(|w| w[0] == "--proto" && w[1] == "=https"));
    }
}
