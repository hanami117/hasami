//! Diagnostics and the JSON-lines protocol shared by `hsm` and the desktop app.

use std::fmt::Write;

/// One line per tool: what was found, its version, or what's missing.
pub fn doctor() -> String {
    let mut out = String::new();
    let _ = writeln!(out, "hasami {}", hasami_core::version_line());
    for (name, flag, need) in [
        ("ffmpeg", "-version", "needed for export and thumbnails"),
        ("ffprobe", "-version", "needed to read files"),
        ("yt-dlp", "--version", "optional: downloads from websites"),
        ("gifski", "--version", "optional: best quality GIFs"),
    ] {
        match hasami_core::tools::find(name, flag) {
            Some(f) => {
                let v = f.version.unwrap_or_else(|| "version unknown".into());
                let _ = writeln!(out, "ok       {name:8} {v} ({})", f.path.display());
            }
            None => {
                let _ = writeln!(out, "missing  {name:8} {need}");
            }
        }
    }
    // Which video encoders this ffmpeg has (the hardware ones are tried, not just listed); on a
    // Mac, without NVIDIA's, which VideoToolbox's replace.
    if let Some(set) = hasami_core::tools::which("ffmpeg").and_then(|f| hasami_core::targets::EncoderSet::detect(&f)) {
        use hasami_core::targets::Encoder;
        let (have, miss): (Vec<Encoder>, Vec<Encoder>) = Encoder::ALL.into_iter().filter(|e| !e.always_there() && e.on_this_system() == Some(*e) && (cfg!(target_os = "macos") || !e.is_videotoolbox())).partition(|e| set.has(*e));
        let names = |v: &[Encoder]| v.iter().map(|e| e.ffmpeg_name()).collect::<Vec<_>>().join(", ");
        let _ = writeln!(out, "ok       encoders {}", names(&have));
        if !miss.is_empty() {
            let _ = writeln!(out, "missing  encoders {} (their formats can't be used)", names(&miss));
        }
    }
    if let Some(ff) = hasami_core::tools::which("ffmpeg")
        && !hasami_core::tools::has_filter(&ff, "subtitles")
    {
        let _ = writeln!(out, "missing  libass   this ffmpeg can't burn in text subtitles (SRT, ASS)");
    }
    match hasami_media::libmpv_version() {
        Ok(v) => {
            let _ = writeln!(out, "ok       libmpv   {v}");
        }
        Err(e) => {
            let _ = writeln!(out, "missing  libmpv   needed for the preview: {e}");
        }
    }
    let _ = writeln!(out, "socket   {}", hasami_core::paths::ctl_socket().display());
    let _ = writeln!(out, "output   {}", hasami_core::paths::default_output_dir().display());
    out
}

// ── The socket protocol: one JSON line each way ─────────────────────────────────────────

use std::io::{BufRead, BufReader, Write as _};
use std::time::Duration;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    /// What is open and what is running.
    Status,
    /// Add files or links to the library (absolute paths, or http(s) URLs).
    Open { items: Vec<String> },
    /// Export the project's clips, with the chosen target or the one named.
    Export {
        target: Option<String>,
        /// A format of the target: `mp4`, `webm`, `x264`… (default: as chosen in the app).
        #[serde(default)]
        format: Option<String>,
    },
    /// Convert files in a batch (the Batch sheet's queue): the files, already found (`hsm`
    /// searches folders itself).
    Batch(BatchArgs),
    /// How the batch items `ids` are doing.
    BatchStatus { ids: Vec<u64> },
    /// Bring the window to the front.
    Show,
    Quit,
}

/// `hsm batch`'s choices, sent to the app as they are.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BatchArgs {
    /// Absolute paths of files (folders are searched by `hsm` before sending).
    pub items: Vec<String>,
    pub target: String,
    /// `auto` (default), `source`, `720p`, `1280w`…
    pub size: Option<String>,
    /// The output folder (default: the app's).
    pub out: Option<String>,
    pub parallel: Option<usize>,
    /// Only the first N seconds of each file.
    pub first: Option<f64>,
    /// The file name template (default `{name}-{target}.{ext}`).
    pub template: Option<String>,
    /// A format of the target: `mp4`, `webm`, `x264`, `vp9`… (default: the target's own).
    pub format: Option<String>,
    /// Find black bars in each file and crop them away.
    #[serde(default)]
    pub bars: bool,
    /// Subtitles to burn in: `off`, `auto`, a track number (from 1) or a language (`eng`).
    /// None: auto (the series' last choice, else a forced / signs track).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subs: Option<String>,
    /// The file size limit over the target's: `8MB`, `4MiB`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<String>,
}

/// One item of a batch as `BatchStatus` reports it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ItemStatus {
    pub id: u64,
    pub file: String,
    /// `waiting`, `running`, `done`, `failed`, `cancelled`.
    pub state: String,
    pub frac: f32,
    /// The step while running, the output path when done, the reason when failed.
    pub detail: String,
    pub bytes: u64,
    pub limit: u64,
    /// Longer than the target takes ("6:10, over 2:00 …"); empty when fine or not known yet.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub warning: String,
}

impl ItemStatus {
    pub fn is_finished(&self) -> bool {
        matches!(self.state.as_str(), "done" | "failed" | "cancelled")
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub ok: bool,
    /// One plain line for the terminal.
    pub message: String,
    /// Details for a program (`batch`: the item ids; `batch_status`: the items).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

impl Reply {
    pub fn ok(message: impl Into<String>) -> Reply {
        Reply { ok: true, message: message.into(), data: None }
    }
    pub fn err(message: impl Into<String>) -> Reply {
        Reply { ok: false, message: message.into(), data: None }
    }
    pub fn with(mut self, data: serde_json::Value) -> Reply {
        self.data = Some(data);
        self
    }
}

/// Sends one request to the running Hasami. `Err` when none is running.
#[cfg(unix)]
pub fn send(req: &Request) -> Result<Reply, String> {
    let path = hasami_core::paths::ctl_socket();
    let mut stream = std::os::unix::net::UnixStream::connect(&path).map_err(|_| "Hasami isn't running.".to_string())?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let line = serde_json::to_string(req).map_err(|e| e.to_string())?;
    writeln!(stream, "{line}").map_err(|e| e.to_string())?;
    let mut answer = String::new();
    BufReader::new(stream).read_line(&mut answer).map_err(|e| e.to_string())?;
    serde_json::from_str(&answer).map_err(|e| format!("bad reply: {e}"))
}

#[cfg(not(unix))]
pub fn send(_req: &Request) -> Result<Reply, String> {
    Err("hsm's socket is not available on this system yet.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_tagged_json_lines() {
        let r = Request::Open { items: vec!["/tmp/a.mp4".into()] };
        let j = serde_json::to_string(&r).unwrap();
        assert_eq!(j, r#"{"cmd":"open","items":["/tmp/a.mp4"]}"#);
        assert_eq!(serde_json::from_str::<Request>(&j).unwrap(), r);
        assert_eq!(serde_json::from_str::<Request>(r#"{"cmd":"status"}"#).unwrap(), Request::Status);
        assert_eq!(serde_json::from_str::<Request>(r#"{"cmd":"export","target":null}"#).unwrap(), Request::Export { target: None, format: None });
        assert!(serde_json::from_str::<Request>(r#"{"cmd":"nope"}"#).is_err());
        let b = Request::Batch(BatchArgs { items: vec!["/v/a.mp4".into()], target: "discord-free".into(), parallel: Some(2), ..Default::default() });
        let j = serde_json::to_string(&b).unwrap();
        assert!(j.starts_with(r#"{"cmd":"batch","items":["/v/a.mp4"],"target":"discord-free""#), "{j}");
        assert_eq!(serde_json::from_str::<Request>(&j).unwrap(), b);
        assert_eq!(serde_json::from_str::<Request>(r#"{"cmd":"batch_status","ids":[3,4]}"#).unwrap(), Request::BatchStatus { ids: vec![3, 4] });
        // Old replies (no data) still read.
        assert_eq!(serde_json::from_str::<Reply>(r#"{"ok":true,"message":"hi"}"#).unwrap(), Reply::ok("hi"));
    }
}
