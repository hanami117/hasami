//! yt-dlp: metadata (`-J`) and downloads with line-oriented JSON progress. yt-dlp always runs
//! with `--ignore-config` (never the user's config) and touches browser cookies only when the
//! caller passes a browser. No extractors or decryption are added: yt-dlp is used as-is.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::process::Stdio;
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::jobs::{KILL, RunEnd, Signals, run_child, run_signalled};
use crate::probe;

/// The URL in pasted text, if the text is (just) one http(s) URL: trims whitespace, rejects
/// text with spaces/newlines inside, file paths, other schemes.
pub fn url_in(text: &str) -> Option<String> {
    let t = text.trim();
    if t.is_empty() || t.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let lower = t.to_ascii_lowercase();
    let rest = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://"))?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit('@').next().unwrap_or("");
    let host = host.split(':').next().unwrap_or("");
    if host.is_empty() || host.starts_with('.') || host.ends_with('.') || host.starts_with('-') {
        return None;
    }
    if !host.chars().all(|c| c.is_alphanumeric() || c == '.' || c == '-' || c == '[' || c == ']') {
        return None;
    }
    Some(t.to_string())
}

/// The links in pasted or dropped text: the text itself when it is one URL, else every URL
/// in it ("Look at this https://…"). `www.…` gets `https://`. At most [`MAX_LINKS`].
pub fn links_in(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        let word = word.trim_start_matches(['<', '(', '[', '"', '\'']).trim_end_matches(['>', ')', ']', '"', '\'', ',', ';', '.', '!']);
        let url = if word.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("www.")) { url_in(&format!("https://{word}")) } else { url_in(word) };
        if let Some(u) = url
            && !out.contains(&u)
        {
            out.push(u);
        }
        if out.len() == MAX_LINKS {
            break;
        }
    }
    out
}

pub const MAX_LINKS: usize = 20;

/// A link without its tracking parameters (`igsh`, `cnvx`, `utm_*`, `si`…): what yt-dlp gets.
/// A Reddit post link needs no query at all.
pub fn clean_url(url: &str) -> String {
    let (head, fragment) = match url.split_once('#') {
        Some((h, f)) => (h, Some(f)),
        None => (url, None),
    };
    let Some((base, query)) = head.split_once('?') else { return url.to_string() };
    let query = if crate::reddit::link(base).is_some() { "" } else { query };
    let tracking = |pair: &&str| {
        let key = pair.split('=').next().unwrap_or("").to_ascii_lowercase();
        key.starts_with("utm_") || matches!(key.as_str(), "igsh" | "igshid" | "cnvx" | "si")
    };
    let kept: Vec<&str> = query.split('&').filter(|p| !p.is_empty() && !tracking(p)).collect();
    let mut out = base.to_string();
    if !kept.is_empty() {
        out.push('?');
        out.push_str(&kept.join("&"));
    }
    if let Some(f) = fragment {
        out.push('#');
        out.push_str(f);
    }
    out
}

/// Why yt-dlp couldn't read or download a link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    LoginRequired,
    /// Private, removed or never there.
    Unavailable,
    GeoBlocked,
    Unsupported,
    Network,
    /// A post that was read, with no video or GIF in it.
    NoVideo,
    Other,
}

impl ErrorKind {
    /// For the log.
    pub fn label(self) -> &'static str {
        match self {
            ErrorKind::LoginRequired => "login required",
            ErrorKind::Unavailable => "private or unavailable",
            ErrorKind::GeoBlocked => "geo-blocked",
            ErrorKind::Unsupported => "unsupported link",
            ErrorKind::Network => "network",
            ErrorKind::NoVideo => "no video",
            ErrorKind::Other => "other",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub kind: ErrorKind,
    /// One human line, mostly yt-dlp's own.
    pub detail: String,
    /// Browser cookies could get past it: a login, or a private video yt-dlp says to sign
    /// in for.
    pub cookies_may_help: bool,
}

impl Problem {
    pub fn other(detail: impl Into<String>) -> Problem {
        Problem { kind: ErrorKind::Other, detail: detail.into(), cookies_may_help: false }
    }

    /// From yt-dlp's stderr; `fallback` when it has no `ERROR:` line.
    pub fn from_stderr(stderr: &str, fallback: &str) -> Problem {
        let full = stderr.lines().rev().find(|l| l.trim_start().starts_with("ERROR:")).unwrap_or("");
        let kind = classify(full);
        let asks = full.contains("--cookies");
        Problem {
            kind,
            detail: error_line(stderr).unwrap_or_else(|| fallback.to_string()),
            cookies_may_help: kind == ErrorKind::LoginRequired || (kind == ErrorKind::Unavailable && asks),
        }
    }
}

/// The kind of one `ERROR:` line. The order matters: a private video's message also talks
/// about cookies.
pub fn classify(line: &str) -> ErrorKind {
    let l = line.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| l.contains(w));
    if has(&["available in your country", "geo restriction", "geo-restrict", "geo restricted", "from your location", "in your region", "in your country"]) {
        ErrorKind::GeoBlocked
    } else if has(&["unsupported url"]) {
        ErrorKind::Unsupported
    } else if has(&["name resolution", "name or service not known", "failed to resolve", "getaddrinfo", "connection refused", "connection reset", "connection aborted", "network is unreachable", "no route to host", "timed out", "unable to connect", "certificate_verify_failed", "remote end closed", "transporterror"]) {
        ErrorKind::Network
    } else if has(&["private video", "video is private", "video unavailable", "has been removed", "no longer available", "does not exist", "http error 404", "http error 410", "is unavailable", "account has been terminated", "been deleted"]) {
        ErrorKind::Unavailable
    } else if has(&["empty media response", "login required", "log in", "logged-in", "logged in", "login_required", "sign in", "--cookies", "http error 401", "members-only", "available to members", "join this channel", "registered users"]) {
        ErrorKind::LoginRequired
    } else {
        ErrorKind::Other
    }
}

/// A yt-dlp line for the log: links in it become their host.
pub fn without_links(line: &str) -> String {
    line.split(' ').map(|w| if w.contains("://") { crate::log::host_of(w.trim_matches(['(', ')', '"', '\'', '<', '>'])) } else { w.to_string() }).collect::<Vec<_>>().join(" ")
}

/// "youtube.com" from a URL (no "www.").
pub fn site_of(url: &str) -> String {
    let t = url.trim();
    let rest = match t.find("://") {
        Some(i) => &t[i + 3..],
        None => t,
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit('@').next().unwrap_or("");
    let host = if host.starts_with('[') { host.split(']').next().map(|h| &h[1..]).unwrap_or("") } else { host.split(':').next().unwrap_or("") };
    let host = host.to_ascii_lowercase();
    host.strip_prefix("www.").map(str::to_string).unwrap_or(host)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct VideoInfo {
    pub id: String,
    pub title: String,
    pub duration: Option<f64>,
    pub thumbnail: Option<String>,
    pub uploader: Option<String>,
    pub webpage_url: String,
    pub site: String,
    pub is_live: bool,
    pub width: u32,
    pub height: u32,
    /// filesize or filesize_approx.
    pub filesize: Option<u64>,
}

fn str_of(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_string).filter(|s| !s.is_empty())
}

fn num_of(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(Value::as_f64).filter(|x| x.is_finite() && *x >= 0.0)
}

/// From `yt-dlp -J`.
pub fn parse_info(json: &str) -> Result<VideoInfo, String> {
    let v: Value = serde_json::from_str(json).map_err(|_| "yt-dlp gave no readable answer".to_string())?;
    if !v.is_object() {
        return Err("yt-dlp gave no readable answer".into());
    }
    if v.get("_type").and_then(Value::as_str) == Some("playlist") {
        return Err("This is a playlist: open one video from it".into());
    }
    let webpage_url = str_of(&v, "webpage_url").or_else(|| str_of(&v, "original_url")).unwrap_or_default();
    let site = if webpage_url.is_empty() {
        str_of(&v, "extractor_key").or_else(|| str_of(&v, "extractor")).unwrap_or_default().to_lowercase()
    } else {
        site_of(&webpage_url)
    };
    let is_live = v.get("is_live").and_then(Value::as_bool).unwrap_or(false) || v.get("live_status").and_then(Value::as_str) == Some("is_live");
    let filesize = num_of(&v, "filesize").or_else(|| num_of(&v, "filesize_approx")).map(|x| x as u64);
    Ok(VideoInfo {
        id: str_of(&v, "id").unwrap_or_default(),
        title: str_of(&v, "title").or_else(|| str_of(&v, "fulltitle")).unwrap_or_else(|| "Untitled".into()),
        duration: num_of(&v, "duration"),
        thumbnail: str_of(&v, "thumbnail"),
        uploader: str_of(&v, "uploader").or_else(|| str_of(&v, "channel")),
        webpage_url,
        site,
        is_live,
        width: num_of(&v, "width").unwrap_or(0.0) as u32,
        height: num_of(&v, "height").unwrap_or(0.0) as u32,
        filesize,
    })
}

fn s(x: &str) -> String {
    x.to_string()
}

/// `yt-dlp` arguments for metadata: `--ignore-config --no-playlist -J --no-warnings … -- URL`.
/// The URL goes without its tracking parameters; cookies only when a browser is named.
pub fn info_args(url: &str, cookies_from_browser: Option<&str>) -> Vec<String> {
    let mut a = vec![s("--ignore-config"), s("--no-playlist"), s("-J"), s("--no-warnings"), s("--no-colors")];
    if let Some(b) = cookies_from_browser.filter(|b| !b.is_empty()) {
        a.extend([s("--cookies-from-browser"), s(b)]);
    }
    a.extend(reddit_file_args(url));
    a.extend([s("--"), clean_url(url)]);
    a
}

/// Reddit's file hosts answer a browser that asks for a web page with a viewer page instead of
/// the file: ask for anything.
fn reddit_file_args(url: &str) -> Vec<String> {
    if matches!(site_of(url).as_str(), "i.redd.it" | "preview.redd.it") { vec![s("--add-headers"), s("Accept:*/*")] } else { vec![] }
}

/// The last `ERROR:` line of yt-dlp's stderr, trimmed, as one human line.
fn error_line(stderr: &str) -> Option<String> {
    let l = stderr.lines().rev().find(|l| l.trim_start().starts_with("ERROR:"))?;
    let msg = l.trim_start().trim_start_matches("ERROR:").trim();
    // "[youtube] abc123: Video unavailable" → "Video unavailable".
    let msg = match msg.strip_prefix('[').and_then(|r| r.split_once("] ")) {
        Some((_, rest)) => match rest.split_once(": ") {
            Some((id, tail)) if !id.contains(' ') => tail,
            _ => rest,
        },
        None => msg,
    };
    let msg: String = msg.chars().take(200).collect();
    (!msg.is_empty()).then_some(msg)
}

/// Runs yt-dlp to its end, at most 90 s: how it ended, its stdout and the end of its stderr.
pub(crate) fn run_timed(cmd: Command) -> Result<(RunEnd, String, String), Problem> {
    let cancel = Arc::new(AtomicBool::new(false));
    let c2 = cancel.clone();
    let done = Arc::new(AtomicBool::new(false));
    let d2 = done.clone();
    let started = Instant::now();
    // A watchdog: yt-dlp can hang on a dead site.
    std::thread::spawn(move || {
        while !d2.load(Ordering::SeqCst) {
            if started.elapsed() > Duration::from_secs(90) {
                c2.store(true, Ordering::SeqCst);
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    });
    let mut out = String::new();
    let res = run_child(cmd, &cancel, |line, is_err| {
        if !is_err {
            out.push_str(line);
            out.push('\n');
        }
    });
    done.store(true, Ordering::SeqCst);
    match res {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(Problem::other("yt-dlp was not found")),
        Err(e) => Err(Problem::other(format!("Couldn't start yt-dlp: {e}"))),
        Ok((end, tail)) => Ok((end, out, tail)),
    }
}

/// Blocking (up to 90 s); a classified problem on failure.
pub fn fetch_info(ytdlp: &Path, url: &str, cookies_from_browser: Option<&str>) -> Result<VideoInfo, Problem> {
    let mut cmd = Command::new(ytdlp);
    cmd.args(info_args(url, cookies_from_browser));
    match run_timed(cmd)? {
        (RunEnd::Cancelled, ..) => Err(Problem { kind: ErrorKind::Network, detail: "yt-dlp took too long to answer".into(), cookies_may_help: false }),
        (RunEnd::Failed(_), _, tail) => Err(Problem::from_stderr(&tail, "yt-dlp couldn't read this link")),
        (RunEnd::Ok, out, _) => parse_info(&out).map_err(Problem::other),
    }
}

/// How much picture a download takes. The numbers cap the picture's shorter side, so a portrait
/// 1080×1920 counts as 1080p.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Quality {
    #[serde(rename = "best")]
    Best,
    #[serde(rename = "2160p")]
    P2160,
    #[serde(rename = "1440p")]
    P1440,
    #[default]
    #[serde(rename = "1080p")]
    P1080,
    #[serde(rename = "720p")]
    P720,
    #[serde(rename = "audio")]
    Audio,
}

impl Quality {
    pub const ALL: [Quality; 6] = [Quality::Best, Quality::P2160, Quality::P1440, Quality::P1080, Quality::P720, Quality::Audio];

    pub fn label(self) -> &'static str {
        match self {
            Quality::Best => "Best",
            Quality::P2160 => "2160p",
            Quality::P1440 => "1440p",
            Quality::P1080 => "1080p",
            Quality::P720 => "720p",
            Quality::Audio => "Audio only",
        }
    }

    /// The cap on the shorter side; 0 = none.
    pub fn cap(self) -> u32 {
        match self {
            Quality::P2160 => 2160,
            Quality::P1440 => 1440,
            Quality::P1080 => 1080,
            Quality::P720 => 720,
            Quality::Best | Quality::Audio => 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Download {
    pub url: String,
    pub out_dir: PathBuf,
    pub section: Option<(f64, f64)>,
    pub quality: Quality,
    /// A live stream: recorded as MPEG-TS, and what a failure leaves behind is kept.
    pub live: bool,
    pub ffmpeg: Option<PathBuf>,
    /// None = never touch browser cookies.
    pub cookies_from_browser: Option<String>,
    /// The file's name as a yt-dlp template without the extension; `None` = title and id.
    pub name: Option<String>,
}

fn secs(x: f64) -> String {
    let t = format!("{:.3}", x.max(0.0));
    t.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Download arguments: progress as `HSMPROG {json}` lines, the final path as `HSMFILE "path"`.
/// Merges prefer MP4, then WebM, and fall back to MKV only when the streams need it.
pub fn download_args(d: &Download) -> Vec<String> {
    let mut a: Vec<String> = [
        "--ignore-config",
        "--no-playlist",
        "--newline",
        "--no-colors",
        "--progress",
        "--no-simulate",
        "--progress-template",
        "download:HSMPROG %(progress)j",
        "--print",
        "before_dl:HSMNAME %(filename)j",
        "--print",
        "after_move:HSMFILE %(filepath)j",
        "-P",
    ]
    .map(s)
    .to_vec();
    a.push(d.out_dir.to_string_lossy().into_owned());
    let name = d.name.as_deref().unwrap_or("%(title).100B [%(id)s]");
    a.extend([s("-o"), format!("{name}.%(ext)s")]);
    if d.quality == Quality::Audio {
        // The best sound track as it is (else the sound taken out of the video).
        a.extend([s("-f"), s("ba/b"), s("--extract-audio")]);
    } else {
        a.extend([s("-f"), s("bv*+ba/b"), s("--merge-output-format"), s("mp4/webm/mkv")]);
    }
    if d.quality.cap() > 0 {
        // yt-dlp's `res` is the shorter side: the largest up to the cap, else the smallest above
        // it. A height filter would cut portrait video down. `lang` stays first, as by default.
        a.extend([s("-S"), format!("lang,res:{}", d.quality.cap())]);
    }
    if d.live {
        // Readable however the recording ends.
        a.push(s("--hls-use-mpegts"));
    }
    if let Some((from, to)) = d.section {
        a.extend([s("--download-sections"), format!("*{}-{}", secs(from), secs(to)), s("--force-keyframes-at-cuts")]);
    }
    if let Some(ff) = &d.ffmpeg {
        a.extend([s("--ffmpeg-location"), ff.to_string_lossy().into_owned()]);
    }
    if let Some(b) = d.cookies_from_browser.as_deref().filter(|b| !b.is_empty()) {
        a.extend([s("--cookies-from-browser"), s(b)]);
    }
    a.extend(reddit_file_args(&d.url));
    a.extend([s("--"), clean_url(&d.url)]);
    a
}

#[derive(Clone, Debug, PartialEq)]
pub enum DlEvent {
    Progress {
        frac: f32,
        /// Bytes per second.
        speed: f64,
        eta: Option<f64>,
        downloaded: u64,
        total: Option<u64>,
    },
    Done(PathBuf),
    /// Stopped (or a live stream broke off) and what had arrived was made into a file.
    Kept(PathBuf),
    Failed(Problem),
    Cancelled,
}

fn progress_json(line: &str) -> Option<Value> {
    let json = line.trim().strip_prefix("HSMPROG ")?;
    serde_json::from_str::<Value>(json).ok().filter(Value::is_object)
}

/// An `HSMPROG {json}` line → Progress. Section downloads through ffmpeg may lack totals: then
/// frac is 0 (or the fragment share) and the bytes are still reported.
pub fn parse_progress(line: &str) -> Option<DlEvent> {
    let v = progress_json(line)?;
    let downloaded = num_of(&v, "downloaded_bytes").unwrap_or(0.0) as u64;
    let total = num_of(&v, "total_bytes").or_else(|| num_of(&v, "total_bytes_estimate")).map(|x| x as u64).filter(|t| *t > 0);
    let finished = v.get("status").and_then(Value::as_str) == Some("finished");
    let frac = if finished {
        1.0
    } else if let Some(t) = total {
        (downloaded as f64 / t as f64).clamp(0.0, 1.0)
    } else {
        match (num_of(&v, "fragment_index"), num_of(&v, "fragment_count")) {
            (Some(i), Some(n)) if n > 0.0 => (i / n).clamp(0.0, 1.0),
            _ => 0.0,
        }
    };
    Some(DlEvent::Progress { frac: frac as f32, speed: num_of(&v, "speed").unwrap_or(0.0), eta: num_of(&v, "eta"), downloaded, total })
}

/// An `HSMFILE "path"` line → the path.
fn parse_file_line(line: &str) -> Option<PathBuf> {
    let json = line.trim().strip_prefix("HSMFILE ")?;
    serde_json::from_str::<String>(json).ok().filter(|p| !p.is_empty()).map(PathBuf::from)
}

/// What stopping a download does with what has arrived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// yt-dlp is asked to finish (as Ctrl+C does), and what it got is made into a file.
    Keep,
    /// Everything this download wrote is removed.
    Discard,
    /// Hasami is closing: yt-dlp is asked to finish, and its files are left where they are.
    Leave,
}

const RUNNING: u8 = 0;

fn code(how: Stop) -> u8 {
    match how {
        Stop::Keep => 1,
        Stop::Discard => 2,
        Stop::Leave => 3,
    }
}

/// SIGINT, which yt-dlp takes as "stop and finish the file"; only much later by force.
#[cfg(unix)]
const FINISH: Signals = &[(Duration::ZERO, libc::SIGINT), (Duration::from_secs(60), libc::SIGTERM), (Duration::from_secs(63), libc::SIGKILL)];
#[cfg(not(unix))]
const FINISH: Signals = KILL;

pub struct DlHandle {
    cancel: Arc<AtomicBool>,
    how: Arc<AtomicU8>,
    finished: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl DlHandle {
    /// Stops the download; then `Kept`, `Cancelled` or `Failed` (nothing worth keeping). The
    /// first call decides.
    pub fn cancel(&self, how: Stop) {
        let _ = self.how.compare_exchange(RUNNING, code(how), Ordering::SeqCst, Ordering::SeqCst);
        self.cancel.store(true, Ordering::SeqCst);
    }

    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::SeqCst)
    }

    /// Blocks until the download thread ends.
    pub fn join(mut self) {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// What one download writes: the name yt-dlp announced, the temporary files its progress names,
/// and when it began.
struct Written {
    out_dir: PathBuf,
    planned: Option<PathBuf>,
    touched: Vec<PathBuf>,
    began: SystemTime,
}

/// What a file yt-dlp left is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Left {
    /// `name.ext`: a finished file.
    Final,
    /// `name.ext.part`, `name.f137.ext`, `name.temp.ext`: media on the way.
    Media,
    /// `.ytdl` state and single fragments: nothing to play.
    Scrap,
}

/// What `rest`, the file name after "<stem>.", says the file is.
fn left_kind(rest: &str) -> Left {
    if rest.ends_with(".ytdl") || rest.contains(".part-Frag") {
        return Left::Scrap;
    }
    if rest.ends_with(".part") {
        return Left::Media;
    }
    match rest.split_once('.') {
        None => Left::Final,
        Some((first, ext)) if !ext.contains('.') && (first == "temp" || (first.starts_with('f') && first.len() > 1)) => Left::Media,
        Some(_) => Left::Scrap,
    }
}

impl Written {
    /// The name without folder and extension that all this download's files start with.
    fn stem(&self) -> Option<(PathBuf, String)> {
        if let Some(p) = &self.planned {
            let p = if p.is_absolute() { p.clone() } else { self.out_dir.join(p) };
            return Some((p.parent()?.to_path_buf(), p.file_stem()?.to_string_lossy().into_owned()));
        }
        // No announcement: from a temporary file's name.
        let t = self.touched.first()?;
        let name = t.file_name()?.to_string_lossy().into_owned();
        let name = name.strip_suffix(".part").unwrap_or(&name);
        let mut stem = name.rsplit_once('.')?.0;
        if let Some((head, f)) = stem.rsplit_once('.')
            && f.starts_with('f')
        {
            stem = head;
        }
        Some((t.parent()?.to_path_buf(), stem.to_string()))
    }

    /// The files on disk that this download wrote. A file from before it began is never one.
    fn files(&self) -> Vec<(PathBuf, Left)> {
        let Some((dir, stem)) = self.stem() else { return Vec::new() };
        let Ok(read) = std::fs::read_dir(&dir) else { return Vec::new() };
        // A little slack: file times are coarser than the clock.
        let since = self.began - Duration::from_secs(2);
        let prefix = format!("{stem}.");
        let mut out: Vec<(PathBuf, Left)> = read
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                let rest = name.strip_prefix(&prefix)?;
                let m = e.metadata().ok()?;
                (m.is_file() && m.modified().is_ok_and(|t| t >= since)).then(|| (e.path(), left_kind(rest)))
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    fn bytes(&self) -> u64 {
        self.files().iter().filter_map(|(p, _)| p.metadata().ok()).map(|m| m.len()).sum()
    }

    /// Removes everything but finished files.
    fn clean(&self) {
        for (p, kind) in self.files() {
            if kind != Left::Final {
                let _ = std::fs::remove_file(p);
            }
        }
    }

    /// Makes what arrived into one playable file: the finished one if yt-dlp got that far, else
    /// the partial picture and sound copied (not re-encoded) into `name (partial).mkv`. The
    /// pieces go once that worked; otherwise they stay.
    fn salvage(&self, ffmpeg: &Path) -> Result<PathBuf, String> {
        let ffprobe = Some(ffmpeg.with_file_name("ffprobe")).filter(|p| p.is_file()).or_else(|| crate::tools::which("ffprobe")).ok_or("ffprobe was not found")?;
        let playable = |p: &Path| probe::probe(&ffprobe, p).ok().filter(|i| i.has_video || i.has_audio);
        let files = self.files();
        if let Some((p, _)) = files.iter().find(|(p, k)| *k == Left::Final && playable(p).is_some()) {
            self.clean();
            return Ok(p.clone());
        }
        let (dir, stem) = self.stem().ok_or("Nothing had arrived yet")?;
        let mut media: Vec<(u64, PathBuf, probe::MediaInfo)> = files.iter().filter(|(_, k)| *k == Left::Media).filter_map(|(p, _)| Some((p.metadata().ok()?.len(), p.clone(), playable(p)?))).collect();
        media.sort_by_key(|m| std::cmp::Reverse(m.0));
        let video = media.iter().find(|m| m.2.has_video);
        let audio = if video.is_some_and(|v| v.2.has_audio) { None } else { media.iter().find(|m| m.2.has_audio && !m.2.has_video) };
        let inputs: Vec<&PathBuf> = video.into_iter().chain(audio).map(|m| &m.1).collect();
        if inputs.is_empty() {
            return Err(if files.is_empty() { "Nothing had arrived yet".into() } else { format!("What arrived can't be played; the pieces stay in {}", dir.display()) });
        }
        let mut out = dir.join(format!("{stem} (partial).mkv"));
        let mut n = 2;
        while out.exists() {
            out = dir.join(format!("{stem} (partial {n}).mkv"));
            n += 1;
        }
        let mut cmd = Command::new(ffmpeg);
        cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-n"]);
        for i in &inputs {
            cmd.args(["-err_detect", "ignore_err", "-fflags", "+genpts", "-i"]).arg(i);
        }
        if inputs.len() == 2 {
            cmd.args(["-map", "0:v:0", "-map", "1:a:0"]);
        } else {
            cmd.args(["-map", "0:v?", "-map", "0:a?"]);
        }
        cmd.args(["-c", "copy", "-f", "matroska"]).arg(&out);
        let run = cmd.stdin(Stdio::null()).output().map_err(|e| format!("ffmpeg: {e}"))?;
        // A cut-off input can end in an error with a good file written.
        if playable(&out).is_none_or(|i| i.duration <= 0.0) {
            let _ = std::fs::remove_file(&out);
            let why = String::from_utf8_lossy(&run.stderr).lines().last().unwrap_or("ffmpeg failed").to_string();
            return Err(format!("What arrived couldn't be put together ({why}); the pieces stay in {}", dir.display()));
        }
        self.clean();
        Ok(out)
    }
}

/// Runs the download on a thread; exactly one terminal event.
pub fn download(ytdlp: &Path, d: Download, on_event: impl Fn(DlEvent) + Send + 'static) -> DlHandle {
    let cancel = Arc::new(AtomicBool::new(false));
    let how = Arc::new(AtomicU8::new(RUNNING));
    let finished = Arc::new(AtomicBool::new(false));
    let (c, h, f) = (cancel.clone(), how.clone(), finished.clone());
    let ytdlp = ytdlp.to_path_buf();
    let thread = std::thread::Builder::new()
        .name("hasami-download".into())
        .spawn(move || {
            let ev = run_download(&ytdlp, &d, &c, &h, &on_event);
            on_event(ev);
            f.store(true, Ordering::SeqCst);
        })
        .expect("spawn the download thread");
    DlHandle { cancel, how, finished, thread: Some(thread) }
}

/// `HSMNAME "path"`: the name yt-dlp is about to write.
fn parse_name_line(line: &str) -> Option<PathBuf> {
    let json = line.trim().strip_prefix("HSMNAME ")?;
    serde_json::from_str::<String>(json).ok().filter(|p| !p.is_empty()).map(PathBuf::from)
}

fn run_download(ytdlp: &Path, d: &Download, cancel: &AtomicBool, how: &AtomicU8, on_event: &dyn Fn(DlEvent)) -> DlEvent {
    if let Err(e) = std::fs::create_dir_all(&d.out_dir) {
        return DlEvent::Failed(Problem::other(format!("The download folder can't be written: {e}")));
    }
    let mut cmd = Command::new(ytdlp);
    cmd.args(download_args(d));
    let mut file: Option<PathBuf> = None;
    let mut w = Written { out_dir: d.out_dir.clone(), planned: None, touched: vec![], began: SystemTime::now() };
    let mut last: Option<Instant> = None;
    // When yt-dlp last reported progress, and the last size seen on disk: a live recording is
    // made by ffmpeg, which reports none, so the files are measured.
    let mut heard = Instant::now();
    let mut measured: (Instant, u64) = (Instant::now(), 0);
    let signals = || if how.load(Ordering::SeqCst) == code(Stop::Discard) { KILL } else { FINISH };
    let res = run_signalled(cmd, cancel, true, &signals, |line| {
        let Some((line, _)) = line else {
            if heard.elapsed() >= Duration::from_secs(2) && measured.0.elapsed() >= Duration::from_secs(1) {
                let n = w.bytes();
                let speed = n.saturating_sub(measured.1) as f64 / measured.0.elapsed().as_secs_f64();
                measured = (Instant::now(), n);
                if n > 0 {
                    on_event(DlEvent::Progress { frac: 0.0, speed, eta: None, downloaded: n, total: None });
                }
            }
            return;
        };
        if let Some(p) = parse_file_line(line) {
            file = Some(p);
            return;
        }
        if let Some(p) = parse_name_line(line) {
            w.planned = Some(p);
            return;
        }
        if let Some(v) = progress_json(line) {
            heard = Instant::now();
            for key in ["tmpfilename", "filename"] {
                if let Some(p) = str_of(&v, key).map(PathBuf::from)
                    && !w.touched.contains(&p)
                {
                    w.touched.push(p);
                }
            }
            let finished = v.get("status").and_then(Value::as_str) == Some("finished");
            let now = Instant::now();
            if finished || last.is_none_or(|l| now.duration_since(l) >= Duration::from_millis(100)) {
                last = Some(now);
                if let Some(ev) = parse_progress(line) {
                    on_event(ev);
                }
            }
        }
    });
    let ffmpeg = d.ffmpeg.clone().or_else(|| crate::tools::which("ffmpeg"));
    let keep = |w: &Written| ffmpeg.as_deref().ok_or_else(|| "ffmpeg was not found".to_string()).and_then(|f| w.salvage(f));
    match res {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => DlEvent::Failed(Problem::other("yt-dlp was not found")),
        Err(e) => DlEvent::Failed(Problem::other(format!("Couldn't start yt-dlp: {e}"))),
        Ok((RunEnd::Cancelled, _)) => match how.load(Ordering::SeqCst) {
            h if h == code(Stop::Keep) => match file {
                Some(p) if p.is_file() => DlEvent::Kept(p),
                _ => match keep(&w) {
                    Ok(p) => DlEvent::Kept(p),
                    Err(e) => DlEvent::Failed(Problem::other(e)),
                },
            },
            h if h == code(Stop::Leave) => DlEvent::Cancelled,
            _ => {
                w.clean();
                DlEvent::Cancelled
            }
        },
        Ok((RunEnd::Failed(_), tail)) => {
            let problem = Problem::from_stderr(&tail, "The download failed");
            if !d.live {
                w.clean();
                return DlEvent::Failed(problem);
            }
            // A live stream can't be had again: what was recorded stays.
            match keep(&w) {
                Ok(p) => {
                    crate::log::warn(format!("the recording broke off ({}); what had arrived is kept", without_links(&problem.detail)));
                    DlEvent::Kept(p)
                }
                Err(_) => DlEvent::Failed(problem),
            }
        }
        Ok((RunEnd::Ok, _)) => match file {
            Some(p) => DlEvent::Done(p),
            None => DlEvent::Failed(Problem::other("yt-dlp finished but reported no file")),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        let table: &[(&str, Option<&str>)] = &[
            ("https://www.youtube.com/watch?v=abc123", Some("https://www.youtube.com/watch?v=abc123")),
            ("  https://example.org/a \n", Some("https://example.org/a")),
            ("http://example.org", Some("http://example.org")),
            ("https://youtu.be/abc123?t=42", Some("https://youtu.be/abc123?t=42")),
            ("HTTPS://Example.org/x?a=1&b=2#t", Some("HTTPS://Example.org/x?a=1&b=2#t")),
            ("hello http://x", None),
            ("http://x\nhttp://y", None),
            ("/home/x/a.mp4", None),
            ("file:///home/x/a.mp4", None),
            ("ftp://example.org/a", None),
            ("javascript:alert(1)", None),
            ("https://", None),
            ("https:///path", None),
            ("", None),
            ("example.org/video", None),
        ];
        for (text, want) in table {
            assert_eq!(url_in(text).as_deref(), *want, "{text:?}");
        }
    }

    #[test]
    fn sites() {
        assert_eq!(site_of("https://www.youtube.com/watch?v=x"), "youtube.com");
        assert_eq!(site_of("https://youtu.be/x"), "youtu.be");
        assert_eq!(site_of("http://user:pw@Vimeo.com:8080/1"), "vimeo.com");
        assert_eq!(site_of("https://m.example.org?x=1"), "m.example.org");
        assert_eq!(site_of("https://[::1]:80/a"), "::1");
        assert_eq!(site_of("example.org/a"), "example.org");
    }

    #[test]
    fn info() {
        let json = r#"{"id":"abc123","title":"A test clip","duration":12.5,"thumbnail":"https://i.example.org/t.jpg",
            "uploader":"Someone","webpage_url":"https://www.example.org/v/abc123","extractor_key":"Generic",
            "is_live":false,"width":1280,"height":720,"filesize":null,"filesize_approx":1048576.0,"formats":[]}"#;
        let i = parse_info(json).unwrap();
        assert_eq!(
            i,
            VideoInfo {
                id: "abc123".into(),
                title: "A test clip".into(),
                duration: Some(12.5),
                thumbnail: Some("https://i.example.org/t.jpg".into()),
                uploader: Some("Someone".into()),
                webpage_url: "https://www.example.org/v/abc123".into(),
                site: "example.org".into(),
                is_live: false,
                width: 1280,
                height: 720,
                filesize: Some(1_048_576),
            }
        );
        let live = parse_info(r#"{"id":"x","live_status":"is_live","extractor_key":"Twitch"}"#).unwrap();
        assert!(live.is_live && live.duration.is_none());
        assert_eq!((live.site.as_str(), live.title.as_str()), ("twitch", "Untitled"));
        assert!(parse_info(r#"{"_type":"playlist","entries":[]}"#).unwrap_err().contains("playlist"));
        assert!(parse_info("not json").is_err());
        assert!(parse_info("[1]").is_err());
    }

    #[test]
    fn errors() {
        let err = "WARNING: something\nERROR: [youtube] abc123: Video unavailable. This video is private\n";
        assert_eq!(error_line(err).as_deref(), Some("Video unavailable. This video is private"));
        assert_eq!(error_line("ERROR: Unsupported URL: https://x.org/").as_deref(), Some("Unsupported URL: https://x.org/"));
        assert_eq!(error_line("nothing here"), None);
    }

    /// stderr as yt-dlp prints it (ids and links made up).
    const SAMPLES: &[(&str, ErrorKind, bool)] = &[
        ("ERROR: [Instagram] C0abcDEF123: Instagram sent an empty media response. Check if this post is accessible in your browser without being logged-in. If it is not, then use --cookies-from-browser or --cookies for the authentication. See  https://github.com/yt-dlp/yt-dlp/wiki/FAQ#how-do-i-pass-cookies-to-yt-dlp  for how to manually pass cookies. Otherwise, if the post is accessible in browser without being logged-in, please report this issue on  https://github.com/yt-dlp/yt-dlp/issues", ErrorKind::LoginRequired, true),
        ("WARNING: [Instagram] C0abc: Main webpage is locked behind the login page\nERROR: [Instagram] C0abc: Requested content is not available, rate-limit reached or login required. Use --cookies, --cookies-from-browser, --username and --password, --netrc-cmd, or --netrc (instagram) to provide account credentials", ErrorKind::LoginRequired, true),
        ("ERROR: [youtube] abc123def45: Sign in to confirm you\u{2019}re not a bot. Use --cookies-from-browser or --cookies for the authentication.", ErrorKind::LoginRequired, true),
        ("ERROR: [youtube] abc123def45: Sign in to confirm your age. This video may be inappropriate for some users.", ErrorKind::LoginRequired, true),
        ("ERROR: [youtube] abc123def45: Private video. Sign in if you've been granted access to this video. Use --cookies-from-browser or --cookies for the authentication.", ErrorKind::Unavailable, true),
        ("ERROR: [youtube] abc123def45: Video unavailable. This video has been removed by the uploader", ErrorKind::Unavailable, false),
        ("ERROR: [generic] Unable to download webpage: HTTP Error 404: Not Found (caused by <HTTPError 404: Not Found>)", ErrorKind::Unavailable, false),
        ("ERROR: [youtube] abc123def45: The uploader has not made this video available in your country", ErrorKind::GeoBlocked, false),
        ("ERROR: [Example] 1: This video is not available from your location due to geo restriction", ErrorKind::GeoBlocked, false),
        ("ERROR: Unsupported URL: https://example.com/page", ErrorKind::Unsupported, false),
        ("ERROR: [generic] Unable to download webpage: [Errno -3] Temporary failure in name resolution (caused by TransportError())", ErrorKind::Network, false),
        ("ERROR: [youtube] abc: Unable to download API page: HTTPSConnectionPool(host='www.youtube.com', port=443): Read timed out.", ErrorKind::Network, false),
        ("ERROR: Postprocessing: Conversion failed!", ErrorKind::Other, false),
        ("Traceback (most recent call last):", ErrorKind::Other, false),
    ];

    #[test]
    fn recorded_errors_are_classified() {
        for (stderr, kind, cookies) in SAMPLES {
            let p = Problem::from_stderr(stderr, "fallback");
            assert_eq!((p.kind, p.cookies_may_help), (*kind, *cookies), "{stderr}");
            assert!(!p.detail.is_empty() && p.detail.chars().count() <= 200);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_yt_dlp_gives_a_classified_problem() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("hasami-fake-ytdlp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("stderr.txt"), SAMPLES[0].0).unwrap();
        let tool = dir.join("yt-dlp");
        std::fs::write(&tool, "#!/bin/sh\ncat \"$(dirname \"$0\")/stderr.txt\" >&2\nexit 1\n").unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        // "Text file busy" can happen while another test forks: try again.
        let mut got = fetch_info(&tool, "https://www.instagram.com/reel/C0abc/", None);
        for _ in 0..20 {
            if !got.as_ref().is_err_and(|p| p.detail.starts_with("Couldn't start")) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
            got = fetch_info(&tool, "https://www.instagram.com/reel/C0abc/", None);
        }
        assert_eq!(got.unwrap_err().kind, ErrorKind::LoginRequired);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn tracking_parameters_are_stripped() {
        for (from, want) in [
            ("https://www.instagram.com/reel/C0abc/?igsh=MXY%3D&utm_source=ig_web", "https://www.instagram.com/reel/C0abc/"),
            ("https://www.instagram.com/reel/C0abc/?cnvx=1&img_index=2", "https://www.instagram.com/reel/C0abc/?img_index=2"),
            ("https://youtu.be/abc?si=XyZ&t=42", "https://youtu.be/abc?t=42"),
            ("https://www.youtube.com/watch?v=abc&UTM_Medium=x#t=3", "https://www.youtube.com/watch?v=abc#t=3"),
            ("https://example.org/a?size=2&sig=3", "https://example.org/a?size=2&sig=3"),
            ("https://example.org/a#x?si=1", "https://example.org/a#x?si=1"),
            ("https://example.org/a", "https://example.org/a"),
            ("https://www.reddit.com/r/test/comments/1abcde/t/?utm_source=share&share_id=x&rdt=1", "https://www.reddit.com/r/test/comments/1abcde/t/"),
        ] {
            assert_eq!(clean_url(from), want);
        }
    }

    #[test]
    fn links_inside_text() {
        assert_eq!(links_in("Look at this https://example.org/v/1, great"), ["https://example.org/v/1"]);
        assert_eq!(links_in("<https://a.example/1>\nwww.example.org/x https://a.example/1"), ["https://a.example/1", "https://www.example.org/x"]);
        assert!(links_in("no link here, /tmp/a.mp4").is_empty());
        assert_eq!(without_links("Unsupported URL: https://x.example/private?id=1"), "Unsupported URL: x.example");
    }

    #[test]
    fn progress() {
        let l = r#"HSMPROG {"status":"downloading","downloaded_bytes":1048576,"total_bytes":4194304,"speed":524288.0,"eta":6,"tmpfilename":"/d/a.mp4.part"}"#;
        assert_eq!(parse_progress(l), Some(DlEvent::Progress { frac: 0.25, speed: 524288.0, eta: Some(6.0), downloaded: 1_048_576, total: Some(4_194_304) }));
        let est = r#"HSMPROG {"status":"downloading","downloaded_bytes":100,"total_bytes":null,"total_bytes_estimate":400.0,"speed":null,"eta":null}"#;
        assert_eq!(parse_progress(est), Some(DlEvent::Progress { frac: 0.25, speed: 0.0, eta: None, downloaded: 100, total: Some(400) }));
        // ffmpeg section downloads: no totals.
        let ff = r#"HSMPROG {"status":"downloading","downloaded_bytes":2048,"elapsed":1.5}"#;
        assert_eq!(parse_progress(ff), Some(DlEvent::Progress { frac: 0.0, speed: 0.0, eta: None, downloaded: 2048, total: None }));
        let frag = r#"HSMPROG {"status":"downloading","downloaded_bytes":10,"fragment_index":3,"fragment_count":12}"#;
        assert!(matches!(parse_progress(frag), Some(DlEvent::Progress { frac, .. }) if frac == 0.25));
        let fin = r#"HSMPROG {"status":"finished","downloaded_bytes":4194304,"total_bytes":4194304}"#;
        assert!(matches!(parse_progress(fin), Some(DlEvent::Progress { frac, .. }) if frac == 1.0));
        assert_eq!(parse_progress("[download]  10.0% of 4MiB"), None);
        assert_eq!(parse_progress("HSMPROG not json"), None);
        assert_eq!(parse_file_line(r#"HSMFILE "/d/A \"quoted\" title [x].mp4""#), Some(PathBuf::from("/d/A \"quoted\" title [x].mp4")));
        assert_eq!(parse_file_line("HSMFILE NA"), None);
    }

    fn dl() -> Download {
        Download { url: "https://example.org/v/1".into(), out_dir: PathBuf::from("/dl"), section: None, quality: Quality::Best, live: false, ffmpeg: None, cookies_from_browser: None, name: None }
    }

    #[test]
    fn args() {
        let info = info_args("https://example.org/v/1?utm_source=x", None);
        assert!(!info.iter().any(|x| x.contains("cookies")));
        let with = info_args("https://example.org/v/1", Some("firefox"));
        assert!(with.windows(2).any(|w| w == [s("--cookies-from-browser"), s("firefox")]));
        assert_eq!(info[..3], [s("--ignore-config"), s("--no-playlist"), s("-J")]);
        assert_eq!(info.last().unwrap(), "https://example.org/v/1");

        let a = download_args(&dl());
        assert!(a.contains(&s("--ignore-config")));
        assert!(!a.iter().any(|x| x.contains("cookies")));
        assert!(a.windows(2).any(|w| w == [s("-f"), s("bv*+ba/b")]));
        assert!(a.windows(2).any(|w| w == [s("--progress-template"), s("download:HSMPROG %(progress)j")]));
        assert!(a.windows(2).any(|w| w == [s("--print"), s("after_move:HSMFILE %(filepath)j")]));
        assert!(a.windows(2).any(|w| w == [s("-P"), s("/dl")]));
        assert!(!a.contains(&s("--download-sections")) && !a.contains(&s("-S")));
        assert_eq!(a[a.len() - 2..], [s("--"), s("https://example.org/v/1")]);

        let a = download_args(&Download {
            section: Some((10.0, 25.5)),
            quality: Quality::P720,
            ffmpeg: Some(PathBuf::from("/usr/bin/ffmpeg")),
            cookies_from_browser: Some("firefox".into()),
            ..dl()
        });
        assert!(a.windows(2).any(|w| w == [s("-f"), s("bv*+ba/b")]));
        assert!(a.windows(2).any(|w| w == [s("-S"), s("lang,res:720")]));
        assert!(a.windows(3).any(|w| w == [s("--download-sections"), s("*10-25.5"), s("--force-keyframes-at-cuts")]));
        assert!(a.windows(2).any(|w| w == [s("--ffmpeg-location"), s("/usr/bin/ffmpeg")]));
        assert!(a.windows(2).any(|w| w == [s("--cookies-from-browser"), s("firefox")]));
        assert!(a.contains(&s("--ignore-config")));
        assert!(!a.contains(&s("--add-headers")));

        // A Reddit file: its own name, and no viewer page.
        let a = download_args(&Download { url: "https://i.redd.it/madeup.gif".into(), name: Some("A post [madeup]".into()), ..dl() });
        assert!(a.windows(2).any(|w| w == [s("-o"), s("A post [madeup].%(ext)s")]));
        assert!(a.windows(2).any(|w| w == [s("--add-headers"), s("Accept:*/*")]));
        assert_eq!(a[a.len() - 2..], [s("--"), s("https://i.redd.it/madeup.gif")]);
        assert!(info_args("https://i.redd.it/madeup.gif", None).contains(&s("--add-headers")));
    }

    /// What the system yt-dlp picks, with our arguments, among made-up formats of these sizes
    /// (and one sound track). Reads a local info file: no network.
    fn picked(tool: &Path, dir: &Path, cap: u32, sizes: &[(u32, u32)]) -> String {
        let mut formats: Vec<String> = sizes.iter().map(|(w, h)| format!(r#"{{"format_id":"{w}x{h}","url":"https://example.org/v","ext":"mp4","vcodec":"avc1","acodec":"none","width":{w},"height":{h}}}"#)).collect();
        formats.push(r#"{"format_id":"sound","url":"https://example.org/a","ext":"m4a","vcodec":"none","acodec":"mp4a"}"#.into());
        let info = dir.join("info.json");
        std::fs::write(&info, format!(r#"{{"id":"x","title":"t","extractor":"generic","extractor_key":"Generic","webpage_url":"https://example.org/x","formats":[{}]}}"#, formats.join(","))).unwrap();
        let quality = Quality::ALL.into_iter().find(|q| q.cap() == cap && *q != Quality::Audio).unwrap();
        let args = download_args(&Download { quality, ..dl() });
        let value = |flag: &str| args.iter().position(|a| a == flag).map(|i| [flag.to_string(), args[i + 1].clone()]);
        let mut cmd = Command::new(tool);
        cmd.args(["--ignore-config", "--simulate", "--no-warnings", "--print", "format_id", "--load-info-json"]).arg(&info);
        cmd.args(value("-f").into_iter().chain(value("-S")).flatten());
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    #[test]
    fn the_cap_is_on_the_short_side() {
        let Some(tool) = crate::tools::which("yt-dlp") else {
            eprintln!("no yt-dlp: skipped");
            return;
        };
        let dir = std::env::temp_dir().join(format!("hasami-formats-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let landscape = [(640, 360), (1280, 720), (1920, 1080), (3840, 2160)];
        let portrait = [(270, 480), (720, 1280), (1080, 1920), (2160, 3840)];
        let square = [(480, 480), (720, 720), (1080, 1080), (2160, 2160)];
        for (cap, sizes, want) in [
            (1080, &landscape[..], "1920x1080"),
            (1080, &portrait[..], "1080x1920"),
            (1080, &square[..], "1080x1080"),
            (720, &landscape[..], "1280x720"),
            (720, &portrait[..], "720x1280"),
            (720, &square[..], "720x720"),
            // redgifs' two sizes of a tall clip.
            (1080, &[(270, 480), (1080, 1922)][..], "1080x1922"),
            // Nothing within the cap: the smallest above it.
            (1080, &[(1440, 2560), (2160, 3840)][..], "1440x2560"),
            (0, &portrait[..], "2160x3840"),
        ] {
            assert_eq!(picked(&tool, &dir, cap, sizes), format!("{want}+sound"), "cap {cap} of {sizes:?}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn quality_and_live_become_arguments() {
        for (q, cap) in [(Quality::P2160, "lang,res:2160"), (Quality::P1440, "lang,res:1440"), (Quality::P1080, "lang,res:1080"), (Quality::P720, "lang,res:720")] {
            let a = download_args(&Download { quality: q, ..dl() });
            assert!(a.windows(2).any(|w| w == [s("-S"), s(cap)]), "{q:?}");
        }
        let best = download_args(&dl());
        assert!(!best.contains(&s("-S")) && !best.contains(&s("--hls-use-mpegts")) && !best.contains(&s("--extract-audio")));
        assert!(best.windows(2).any(|w| w == [s("--print"), s("before_dl:HSMNAME %(filename)j")]));
        let audio = download_args(&Download { quality: Quality::Audio, ..dl() });
        assert!(audio.windows(2).any(|w| w == [s("-f"), s("ba/b")]));
        assert!(audio.contains(&s("--extract-audio")) && !audio.contains(&s("--merge-output-format")) && !audio.contains(&s("-S")));
        assert!(download_args(&Download { live: true, ..dl() }).contains(&s("--hls-use-mpegts")));
        assert_eq!(Quality::default(), Quality::P1080);
        let t: std::collections::HashMap<String, Quality> = toml::from_str("a = \"audio\"\nb = \"2160p\"").unwrap();
        assert_eq!((t["a"], t["b"]), (Quality::Audio, Quality::P2160));
    }

    #[test]
    fn what_yt_dlp_leaves_is_told_apart_and_older_files_are_never_touched() {
        assert_eq!(left_kind("mp4"), Left::Final);
        for m in ["mp4.part", "f137.mp4", "f137.mp4.part", "f140.m4a", "temp.mp4", "f hls-720.mp4.part"] {
            assert_eq!(left_kind(m), Left::Media, "{m}");
        }
        for x in ["mp4.ytdl", "mp4.part-Frag3", "f137.mp4.part-Frag3.part", "en.vtt"] {
            assert_eq!(left_kind(x), Left::Scrap, "{x}");
        }
        let dir = std::env::temp_dir().join(format!("hasami-ytdlp-left-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let old = dir.join("a [x].webm");
        std::fs::write(&old, b"x").unwrap();
        std::fs::File::options().write(true).open(&old).unwrap().set_modified(SystemTime::now() - Duration::from_secs(60)).unwrap();
        let w = Written { out_dir: dir.clone(), planned: None, touched: vec![dir.join("a [x].f137.mp4.part")], began: SystemTime::now() };
        for n in ["a [x].f137.mp4.part", "a [x].mp4.ytdl", "a [x].mp4.part-Frag3", "a [x].mp4", "other.mp4.part"] {
            std::fs::write(dir.join(n), b"x").unwrap();
        }
        w.clean();
        let mut left: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, ["a [x].mp4", "a [x].webm", "other.mp4.part"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A made-up yt-dlp: it announces `name`, copies the given fixtures to the given names, and
    /// waits (with a child of its own holding the pipes, as a recording ffmpeg does). `on_int`
    /// is what it does when asked to stop.
    #[cfg(unix)]
    fn fake(dir: &Path, name: &str, copies: &[(&str, &str)], on_int: &str, then: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let out = dir.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let mut body = format!("#!/bin/sh\ntrap '{on_int}' INT\n");
        let planned = out.join(name);
        body.push_str(&format!("printf 'HSMNAME \"%s\"\\n' '{}'\n", planned.display()));
        for (from, to) in copies {
            body.push_str(&format!("cp '{}' '{}'\n", dir.join(from).display(), out.join(to).display()));
        }
        body.push_str(&format!("touch '{}'\n{then}\n", dir.join("ready").display()));
        let tool = dir.join("fake-yt-dlp");
        std::fs::write(&tool, body).unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        tool
    }

    /// Runs the fake and stops it once it has written its files.
    #[cfg(unix)]
    fn stopped(dir: &Path, tool: &Path, live: bool, how: Option<Stop>) -> DlEvent {
        let (tx, rx) = std::sync::mpsc::channel();
        let d = Download { out_dir: dir.join("out"), live, ..dl() };
        // Another test's fork can hold the script open for writing for a moment (ETXTBSY).
        let h = loop {
            let tx = tx.clone();
            let h = download(tool, d.clone(), move |e| {
                let _ = tx.send(e);
            });
            let began = Instant::now();
            while !dir.join("ready").exists() && !h.is_finished() && began.elapsed() < Duration::from_secs(10) {
                std::thread::sleep(Duration::from_millis(20));
            }
            if dir.join("ready").exists() || !h.is_finished() {
                break h;
            }
            match rx.try_iter().last() {
                Some(DlEvent::Failed(p)) if p.detail.contains("Text file busy") => continue,
                other => return other.expect("an event"),
            }
        };
        if let Some(how) = how {
            h.cancel(how);
        }
        let began = Instant::now();
        loop {
            match rx.recv_timeout(Duration::from_secs(20)).expect("the download ends") {
                DlEvent::Progress { .. } => assert!(began.elapsed() < Duration::from_secs(20)),
                end => {
                    h.join();
                    return end;
                }
            }
        }
    }

    #[cfg(unix)]
    fn fixtures(tag: &str) -> Option<PathBuf> {
        crate::tools::which("ffmpeg")?;
        let dir = std::env::temp_dir().join(format!("hasami-dl-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let make = |args: &[&str], name: &str| {
            let ok = Command::new("ffmpeg").args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y"]).args(args).arg(dir.join(name)).status().unwrap().success();
            assert!(ok, "{name}");
        };
        // What partial downloads look like: a fragmented MP4 picture cut off mid-fragment, a
        // sound track, and an MPEG-TS recording cut off mid-packet.
        make(&["-f", "lavfi", "-i", "testsrc=size=160x90:rate=10:duration=6", "-c:v", "libx264", "-preset", "ultrafast", "-g", "10", "-pix_fmt", "yuv420p", "-movflags", "frag_keyframe+empty_moov", "-f", "mp4"], "video");
        make(&["-f", "lavfi", "-i", "sine=f=440:d=6", "-c:a", "aac", "-movflags", "frag_keyframe+empty_moov", "-frag_duration", "500000", "-f", "mp4"], "audio");
        make(&["-f", "lavfi", "-i", "testsrc=size=160x90:rate=10:duration=6", "-f", "lavfi", "-i", "sine=f=440:d=6", "-c:v", "libx264", "-preset", "ultrafast", "-g", "10", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest", "-f", "mpegts"], "live");
        for name in ["video", "live"] {
            let bytes = std::fs::read(dir.join(name)).unwrap();
            std::fs::write(dir.join(name), &bytes[..bytes.len() * 3 / 4 + 7]).unwrap();
        }
        Some(dir)
    }

    #[cfg(unix)]
    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir.join("out")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    #[cfg(unix)]
    #[test]
    fn stopping_and_keeping_puts_the_partial_picture_and_sound_together() {
        let Some(dir) = fixtures("keep") else { return };
        let tool = fake(&dir, "A talk [x].mp4", &[("video", "A talk [x].f137.mp4.part"), ("audio", "A talk [x].f140.m4a")], "exit 1", "sleep 30");
        let began = Instant::now();
        let DlEvent::Kept(p) = stopped(&dir, &tool, false, Some(Stop::Keep)) else { panic!("not kept") };
        // The fake's child went with it: no waiting for its 30 s.
        assert!(began.elapsed() < Duration::from_secs(15));
        assert_eq!(p.file_name().unwrap(), "A talk [x] (partial).mkv");
        let info = probe::probe(&crate::tools::which("ffprobe").unwrap(), &p).unwrap();
        assert!(info.has_video && info.has_audio && info.duration > 2.0, "{info:?}");
        assert_eq!(names(&dir), ["A talk [x] (partial).mkv"], "the pieces went");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_recording_finished_by_yt_dlp_or_broken_off_is_kept() {
        let Some(dir) = fixtures("live") else { return };
        // Asked to stop, yt-dlp renames the recording and reports it.
        let out = dir.join("out");
        let finish = format!("mv \"{0}/L [y].mp4.part\" \"{0}/L [y].mp4\"; printf \"HSMFILE \\\"%s\\\"\\n\" \"{0}/L [y].mp4\"; exit 0", out.display());
        let tool = fake(&dir, "L [y].mp4", &[("live", "L [y].mp4.part")], &finish, "sleep 30");
        assert_eq!(stopped(&dir, &tool, true, Some(Stop::Keep)), DlEvent::Kept(out.join("L [y].mp4")));
        // The stream breaks off by itself: what arrived is made into a file.
        let _ = std::fs::remove_dir_all(&out);
        let _ = std::fs::remove_file(dir.join("ready"));
        let tool = fake(&dir, "M [z].mp4", &[("live", "M [z].mp4.part")], "exit 1", "echo 'ERROR: the connection was reset' >&2; exit 1");
        let DlEvent::Kept(p) = stopped(&dir, &tool, true, None) else { panic!("not kept") };
        assert_eq!(p, out.join("M [z] (partial).mkv"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn stopping_and_discarding_leaves_nothing_and_closing_leaves_the_files() {
        let Some(dir) = fixtures("drop") else { return };
        let tool = fake(&dir, "B [w].mp4", &[("video", "B [w].mp4.part")], "exit 1", "sleep 30");
        assert_eq!(stopped(&dir, &tool, false, Some(Stop::Discard)), DlEvent::Cancelled);
        assert!(names(&dir).is_empty(), "{:?}", names(&dir));
        let _ = std::fs::remove_file(dir.join("ready"));
        assert_eq!(stopped(&dir, &tool, true, Some(Stop::Leave)), DlEvent::Cancelled);
        assert_eq!(names(&dir), ["B [w].mp4.part"]);
        // Junk that can't be played: said so, and left there.
        let _ = std::fs::remove_dir_all(dir.join("out"));
        let _ = std::fs::remove_file(dir.join("ready"));
        std::fs::write(dir.join("junk"), b"not a video").unwrap();
        let tool = fake(&dir, "C [v].mp4", &[("junk", "C [v].mp4.part")], "exit 1", "sleep 30");
        let DlEvent::Failed(p) = stopped(&dir, &tool, false, Some(Stop::Keep)) else { panic!() };
        assert!(p.detail.contains("can't be played"), "{}", p.detail);
        assert_eq!(names(&dir), ["C [v].mp4.part"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Records a real live stream for a few seconds with the system yt-dlp and stops it:
    /// `HASAMI_LIVE_URL=… cargo test -p hasami-core live_stream_stopped -- --ignored --nocapture`.
    #[cfg(unix)]
    #[test]
    #[ignore]
    fn live_stream_stopped_keeps_the_recording() {
        let Ok(url) = std::env::var("HASAMI_LIVE_URL") else { return };
        let tool = crate::tools::which("yt-dlp").expect("yt-dlp");
        let info = fetch_info(&tool, &url, None).unwrap();
        println!("live: {}, title: {}", info.is_live, info.title);
        for (live, how) in [(info.is_live, Stop::Keep), (info.is_live, Stop::Discard)] {
            let out = std::env::temp_dir().join(format!("hasami-livetest-{}-{}", std::process::id(), code(how)));
            let (tx, rx) = std::sync::mpsc::channel();
            let h = download(&tool, Download { url: url.clone(), out_dir: out.clone(), live, quality: Quality::P720, ..dl() }, move |e| {
                let _ = tx.send(e);
            });
            let began = Instant::now();
            let mut bytes = 0;
            while began.elapsed() < Duration::from_secs(15) {
                if let Ok(e) = rx.recv_timeout(Duration::from_millis(500)) {
                    match e {
                        DlEvent::Progress { downloaded, .. } => bytes = downloaded,
                        end => panic!("ended early: {end:?}"),
                    }
                }
            }
            println!("after 15 s: {bytes} bytes; stopping with {how:?}");
            let asked = Instant::now();
            h.cancel(how);
            let end = loop {
                match rx.recv_timeout(Duration::from_secs(90)).expect("ends") {
                    DlEvent::Progress { .. } => {}
                    end => break end,
                }
            };
            println!("{end:?} after {:.1} s", asked.elapsed().as_secs_f64());
            for e in std::fs::read_dir(&out).unwrap().flatten() {
                println!("  {} ({} bytes)", e.file_name().to_string_lossy(), e.metadata().unwrap().len());
            }
            if let DlEvent::Kept(p) = &end {
                let i = probe::probe(&crate::tools::which("ffprobe").unwrap(), p).unwrap();
                println!("kept: {:.1} s, video {}, audio {}", i.duration, i.has_video, i.has_audio);
                assert!(i.duration > 1.0);
            } else {
                assert_eq!((how, end), (Stop::Discard, DlEvent::Cancelled));
            }
            let _ = std::fs::remove_dir_all(&out);
        }
    }
}
