//! Export jobs: run ffmpeg for one or more outputs on a thread, with progress, size-target
//! retries, cancel and clean-up. No async runtime: one thread per job, events by callback.
//!
//! Per output:
//! - CRF mode (no size limit, or a generous one; see `targets`): one pass. With a size limit
//!   the file is measured and, if it is too big after all, re-encoded in two-pass mode.
//! - Two-pass mode: pass 1 once, then pass 2 at the planned bitrate; the file is measured and
//!   pass 2 reruns at `optimise::next_bitrate` until it fits (at most 4 attempts, at most one
//!   step up when far under, never above the quality ceiling). The best fitting attempt wins;
//!   no file over `max_bytes` is ever delivered.
//! - GIF: by gifski when it is installed (ffmpeg writes PNG frames, gifski encodes them), else
//!   by ffmpeg's palette filters; if gifski fails the palette path takes over. With a size
//!   limit the picture steps down 15% per attempt.
//!
//! Files are written to a hidden temp name in the output folder, then renamed to a free name.
//! The work folder (filter scripts, pass logs) lives under `cache_dir()/work/` and is removed
//! at the end. A cancelled job keeps the outputs it already finished and removes the rest.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::encode::{self, ClipJob, EncodePlan, MezzDecode};
use crate::grid::GridSpec;
use crate::project::Soundtrack;
use crate::sequence::Joins;
use crate::{copy, optimise, ratemodel, speed};
use crate::targets::{Encoder, Target};

#[derive(Clone, Debug)]
pub struct Tools {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    /// When present, GIFs are made by gifski (better colours); else by ffmpeg's palette.
    pub gifski: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct ExportSpec {
    pub clips: Vec<ClipJob>,
    /// false = one file per clip.
    pub sequence: bool,
    /// The joins of a sequence: transitions, their seconds, the size match.
    pub joins: Joins,
    pub target: Target,
    pub out_dir: PathBuf,
    /// Source/project name for file names (clips from several sources use their own).
    pub base_name: String,
    /// File names for the outputs, in order (empty: the default names). Batch jobs name
    /// their files from a template.
    pub names: Vec<String>,
    /// ffmpeg's `-threads` (0 = its own choice): batch jobs running side by side share the
    /// cores.
    pub threads: u32,
    /// Clips side by side in one picture instead of separate files or a sequence.
    pub grid: Option<GridSpec>,
    /// Name separate files after where the clip starts (`Sunset-22m04s`) instead of its place in
    /// the export (`Sunset-02`). A clip's own name always wins.
    pub name_by_time: bool,
    /// Output names the user agreed to overwrite. Any other file that exists is kept and the
    /// new one gets a number. A clip's source is never overwritten.
    pub replace: Vec<String>,
    /// One soundtrack under a sequence or a grid (one file); separate files use their clips' own.
    pub soundtrack: Option<Soundtrack>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Output {
    pub path: PathBuf,
    pub bytes: u64,
    pub duration: f64,
    pub width: u32,
    pub height: u32,
    /// The file is made but may not play everywhere (a Web target's check): why.
    pub warning: Option<String>,
}

/// What keeps a file from playing in every browser (Chromium and Brave on Linux included):
/// H.264, 8-bit 4:2:0, BT.709 or untagged transfer. None when it is fine.
pub fn web_problem(ffprobe: &Path, file: &Path) -> Option<String> {
    let out = Command::new(ffprobe)
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=codec_name,pix_fmt,color_transfer", "-of", "default=nw=1"])
        .arg(file)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    web_problem_in(&String::from_utf8_lossy(&out.stdout))
}

/// [`web_problem`] on ffprobe's `key=value` lines.
pub fn web_problem_in(text: &str) -> Option<String> {
    let get = |k: &str| text.lines().find_map(|l| l.strip_prefix(&format!("{k}="))).unwrap_or("").trim().to_string();
    let (codec, pix, trc) = (get("codec_name"), get("pix_fmt"), get("color_transfer"));
    let mut bad = vec![];
    if codec != "h264" {
        bad.push(format!("video is {} (not H.264)", if codec.is_empty() { "missing" } else { &codec }));
    }
    if pix != "yuv420p" {
        bad.push(format!("pixels are {pix} (not 8-bit 4:2:0)"));
    }
    if !matches!(trc.as_str(), "" | "unknown" | "bt709") {
        bad.push(format!("colours are tagged {trc} (not BT.709)"));
    }
    (!bad.is_empty()).then(|| format!("May not play in every browser: {}", bad.join(", ")))
}

#[derive(Clone, Debug, PartialEq)]
pub enum JobEvent {
    /// Output number `.0` (0-based) is being made now; the ones before it are written.
    Item(usize),
    /// A new step started: "Clip 2 of 3 · pass 1", "Attempt 2 · 12% too large".
    Step(String),
    /// Overall progress 0–1 of the whole export, and seconds left when known.
    Progress { frac: f32, eta: Option<f64> },
    Done(Vec<Output>),
    Failed {
        /// One human line.
        message: String,
        /// The stderr tail.
        detail: String,
    },
    Cancelled,
}

pub struct JobHandle {
    cancel: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl JobHandle {
    /// Asks the job to stop: ffmpeg gets SIGTERM, then SIGKILL after 2 s. The job then sends
    /// `Cancelled` (unless it already finished).
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    /// True once the terminal event was sent.
    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::SeqCst)
    }

    /// Blocks until the job thread ends (tests, shutdown).
    pub fn join(mut self) {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// `out_time_us=1234` → ("out_time_us", "1234").
pub fn parse_progress_line(line: &str) -> Option<(String, String)> {
    let (k, v) = line.trim().split_once('=')?;
    let k = k.trim();
    if k.is_empty() || k.contains(char::is_whitespace) {
        return None;
    }
    Some((k.to_string(), v.trim().to_string()))
}

/// Seconds of output written, from one `-progress` line.
pub fn progress_seconds(line: &str) -> Option<f64> {
    let (k, v) = parse_progress_line(line)?;
    match k.as_str() {
        // Both are microseconds (out_time_ms is misnamed in ffmpeg).
        "out_time_us" | "out_time_ms" => v.parse::<f64>().ok().map(|us| us / 1e6).filter(|s| *s >= 0.0),
        _ => None,
    }
}

// ───────── child processes ─────────

pub(crate) enum RunEnd {
    Ok,
    Failed(Option<i32>),
    Cancelled,
}

const TAIL_LINES: usize = 40;

/// Runs a child with stdin closed and calls `on_line(line, is_stderr)` for each output line;
/// keeps the last 40 stderr lines. Polls `cancel`: SIGTERM, then SIGKILL after 2 s.
pub(crate) fn run_child(
    cmd: Command,
    cancel: &AtomicBool,
    mut on_line: impl FnMut(&str, bool),
) -> Result<(RunEnd, String), std::io::Error> {
    run_signalled(cmd, cancel, false, &|| KILL, |line| {
        if let Some((line, is_err)) = line {
            on_line(line, is_err);
        }
    })
}

/// What a cancelled child is sent, and how long after the cancel.
pub(crate) type Signals = &'static [(Duration, i32)];

#[cfg(unix)]
pub(crate) const KILL: Signals = &[(Duration::ZERO, libc::SIGTERM), (Duration::from_secs(2), libc::SIGKILL)];
#[cfg(not(unix))]
pub(crate) const KILL: Signals = &[(Duration::ZERO, 15)];

/// [`run_child`] with the cancel spelled out. With `group` the child leads a process group of
/// its own and the signals go to all of it (yt-dlp records a live stream with an ffmpeg of its
/// own, which would otherwise go on, holding our pipes). `signals` is asked once the cancel is
/// seen. `on_line(None)` is a tick, at least every 50 ms or so while the child is quiet.
pub(crate) fn run_signalled(
    mut cmd: Command,
    cancel: &AtomicBool,
    group: bool,
    signals: &dyn Fn() -> Signals,
    mut on_line: impl FnMut(Option<(&str, bool)>),
) -> Result<(RunEnd, String), std::io::Error> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(unix)]
    if group {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
        // SAFETY: only signal(2), which is async-signal-safe. A parent that ignores SIGINT (a
        // shell's background job) must not leave the child unable to be asked to stop.
        unsafe {
            cmd.pre_exec(|| {
                libc::signal(libc::SIGINT, libc::SIG_DFL);
                Ok(())
            });
        }
    }
    let mut child = cmd.spawn()?;
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let (tx, rx) = mpsc::channel::<(bool, String)>();
    let tx2 = tx.clone();
    let out_thread = std::thread::spawn(move || read_lines(stdout, false, tx));
    let err_thread = std::thread::spawn(move || read_lines(stderr, true, tx2));
    let mut tail = VecDeque::<String>::new();

    let mut stopping: Option<(Instant, Signals)> = None;
    let mut sent = 0;
    let mut stdout_open = true;
    let status = loop {
        if stdout_open {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok((is_err, line)) => {
                    if is_err {
                        if tail.len() == TAIL_LINES {
                            tail.pop_front();
                        }
                        tail.push_back(line.clone());
                    }
                    on_line(Some((&line, is_err)));
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => stdout_open = false,
            }
        } else {
            std::thread::sleep(Duration::from_millis(20));
        }
        on_line(None);
        if cancel.load(Ordering::SeqCst) {
            let (since, plan) = *stopping.get_or_insert_with(|| (Instant::now(), signals()));
            while let Some((after, signal)) = plan.get(sent)
                && since.elapsed() >= *after
            {
                send_signal(&mut child, *signal, group);
                sent += 1;
            }
        }
        if !stdout_open && let Some(st) = child.try_wait()? {
            break st;
        }
    };
    let _ = out_thread.join();
    let _ = err_thread.join();
    let tail = tail.into_iter().collect::<Vec<_>>().join("\n");
    let end = if stopping.is_some() {
        RunEnd::Cancelled
    } else if status.success() {
        RunEnd::Ok
    } else {
        RunEnd::Failed(status.code())
    };
    Ok((end, tail))
}

/// Sends each line (lossy UTF-8, without the line end; `\r` also ends a line) to `tx`.
fn read_lines(r: impl std::io::Read, is_err: bool, tx: mpsc::Sender<(bool, String)>) {
    let mut r = BufReader::new(r);
    let mut buf = vec![];
    loop {
        buf.clear();
        match r.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                for part in buf.split(|&b| b == b'\n' || b == b'\r').filter(|p| !p.is_empty()) {
                    if tx.send((is_err, String::from_utf8_lossy(part).into_owned())).is_err() {
                        return;
                    }
                }
            }
        }
    }
}

#[cfg(unix)]
fn send_signal(child: &mut std::process::Child, signal: i32, group: bool) {
    let pid = child.id() as libc::pid_t;
    // SAFETY: plain kill(2) on our own child's pid (or the group it leads), which has not been
    // reaped yet, so the number is still its own.
    unsafe {
        libc::kill(if group { -pid } else { pid }, signal);
    }
}

#[cfg(not(unix))]
fn send_signal(child: &mut std::process::Child, _signal: i32, _group: bool) {
    let _ = child.kill();
}

// ───────── export ─────────

/// Below this video bitrate a sized encode is pointless.
const MIN_VIDEO_BPS: u64 = 16_000;

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn unique_id() -> String {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    format!("{}-{}-{}", std::process::id(), nanos, COUNTER.fetch_add(1, Ordering::SeqCst))
}

enum Stop {
    Cancelled,
    Failed { message: String, detail: String },
}

fn failed(message: impl Into<String>, detail: impl Into<String>) -> Stop {
    Stop::Failed { message: message.into(), detail: detail.into() }
}

/// Removes the work folder and any temp file left at the end.
struct Cleanup {
    work: PathBuf,
    temps: Vec<PathBuf>,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        for t in &self.temps {
            let _ = std::fs::remove_file(t);
        }
        let _ = std::fs::remove_dir_all(&self.work);
    }
}

/// Overall progress over outputs (weighted by length), passes and attempts. Throttled.
struct Progress<'a> {
    emit: &'a dyn Fn(JobEvent),
    total: f64,
    done: f64,
    weight: f64,
    /// Within the current output: where the current run starts and how much it covers.
    base: f64,
    span: f64,
    within: f64,
    started: Instant,
    last: Option<Instant>,
    eta: Option<f64>,
}

impl Progress<'_> {
    fn frac(&self) -> f64 {
        ((self.done + self.weight * self.within) / self.total.max(1e-9)).clamp(0.0, 1.0)
    }

    /// The current run is `run` (0–1) done.
    fn run_at(&mut self, run: f64) {
        let w = self.base + self.span * run.clamp(0.0, 1.0);
        if w <= self.within {
            return;
        }
        self.within = w;
        self.send(false);
    }

    /// The next run covers `share` of what is left of this output.
    fn next_run(&mut self, share: f64) {
        self.base = self.within;
        self.span = (1.0 - self.within) * share;
    }

    fn output_done(&mut self) {
        self.done += self.weight;
        self.within = 0.0;
        self.base = 0.0;
        self.span = 0.0;
    }

    fn send(&mut self, force: bool) {
        let now = Instant::now();
        if !force && self.last.is_some_and(|l| now.duration_since(l) < Duration::from_millis(100)) {
            return;
        }
        self.last = Some(now);
        let frac = self.frac();
        let elapsed = self.started.elapsed().as_secs_f64();
        if frac > 0.02 && elapsed > 0.5 {
            let raw = elapsed / frac - elapsed;
            self.eta = Some(match self.eta {
                Some(e) => 0.8 * e + 0.2 * raw,
                None => raw,
            });
        }
        (self.emit)(JobEvent::Progress { frac: frac as f32, eta: self.eta.map(|e| e.max(0.0)) });
    }
}

/// One human line from ffmpeg's stderr.
fn ffmpeg_message(tail: &str, code: Option<i32>) -> String {
    if let Some(name) = tail.lines().find_map(|l| {
        let i = l.find("Unknown encoder '")?;
        let rest = &l[i + "Unknown encoder '".len()..];
        Some(rest[..rest.find('\'')?].to_string())
    }) {
        return format!("ffmpeg has no encoder {name}");
    }
    let low = tail.to_lowercase();
    if low.contains("no space left") {
        return "The disk is full".into();
    }
    if low.contains("permission denied") {
        return "The output folder can't be written".into();
    }
    if low.contains("no such file or directory") || low.contains("invalid data found when processing input") {
        return "The source file can't be read".into();
    }
    match tail.lines().rev().map(str::trim).find(|l| !l.is_empty()) {
        Some(l) => {
            let l: String = l.chars().take(160).collect();
            format!("ffmpeg failed: {l}")
        }
        None => format!("ffmpeg failed (exit code {})", code.map_or("?".into(), |c| c.to_string())),
    }
}

fn mb(bytes: u64) -> String {
    if crate::targets::is_mib(bytes) {
        format!("{} MiB", bytes >> 20)
    } else if bytes < 1_000_000 {
        format!("{} kB", bytes / 1000)
    } else {
        format!("{:.1} MB", bytes as f64 / 1e6).replace(".0 MB", " MB")
    }
}

/// Output duration from ffprobe, if it answers.
fn probe_duration(ffprobe: &Path, file: &Path) -> Option<f64> {
    let out = Command::new(ffprobe)
        .args(["-v", "error", "-show_entries", "format=duration", "-of", "default=nw=1:nk=1"])
        .arg(file)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

struct Ctx<'a> {
    spec: &'a ExportSpec,
    tools: &'a Tools,
    cancel: &'a AtomicBool,
    id: String,
    work: PathBuf,
    /// The all-GPU path failed once: the rest of this export decodes and scales on the CPU.
    cpu_frames: AtomicBool,
    /// ffmpeg's `-threads` (0 = its own choice).
    threads: u32,
}

impl Ctx<'_> {
    /// One ffmpeg run; `dur` is the expected output seconds for progress.
    /// `grid` is the spec's, or None when `clips` is a mezzanine (the grid is in its picture).
    #[allow(clippy::too_many_arguments)]
    fn ffmpeg(&self, clips: &[ClipJob], grid: Option<&GridSpec>, plan: &EncodePlan, pass: u8, out: &Path, dur: f64, prog: &mut Progress) -> Result<(), Stop> {
        if self.cancel.load(Ordering::SeqCst) {
            return Err(Stop::Cancelled);
        }
        let mut t = self.spec.target.clone();
        t.cpu_frames |= self.cpu_frames.load(Ordering::SeqCst);
        let gpu = grid.is_none() && encode::gpu_path(&t, clips);
        let args = self.args(&t, clips, grid, plan, pass, out)?;
        match self.run_ffmpeg(&args, dur, prog) {
            // The card can't decode this file (or has no CUDA here): once more on the CPU.
            Err(Stop::Failed { message, detail }) if gpu => {
                crate::log::warn(format!("the all-GPU path failed ({message}); encoding again with CPU frames\n{detail}"));
                self.cpu_frames.store(true, Ordering::SeqCst);
                t.cpu_frames = true;
                let args = self.args(&t, clips, grid, plan, pass, out)?;
                self.run_ffmpeg(&args, dur, prog)
            }
            other => other,
        }
    }

    /// The soundtrack under this output: a sequence's or a grid's, never a mezzanine's (its
    /// sound has it already) nor a separate file's.
    fn under(&self, clips: &[ClipJob]) -> Option<&Soundtrack> {
        let one_file = self.spec.grid.is_some() || (self.spec.sequence && self.spec.clips.len() > 1);
        let mezz = clips.len() == 1 && clips[0].source.starts_with(&self.work);
        self.spec.soundtrack.as_ref().filter(|_| one_file && !mezz)
    }

    fn args(&self, t: &Target, clips: &[ClipJob], grid: Option<&GridSpec>, plan: &EncodePlan, pass: u8, out: &Path) -> Result<Vec<String>, Stop> {
        match grid {
            Some(g) => encode::grid_args(t, clips, g, plan, pass, &self.work, out, self.under(clips)),
            None => encode::ffmpeg_args(t, clips, &self.spec.joins, plan, pass, &self.work, out, self.under(clips)),
        }
        .map_err(|m| failed(m, ""))
    }

    /// `-threads N` before the output (the last argument) when the spec limits threads.
    fn threaded(&self, mut args: Vec<String>) -> Vec<String> {
        if self.threads > 0 && !args.is_empty() {
            let at = args.len() - 1;
            args.splice(at..at, ["-threads".to_string(), self.threads.to_string()]);
        }
        args
    }

    fn run_ffmpeg(&self, args: &[String], dur: f64, prog: &mut Progress) -> Result<(), Stop> {
        let args = &self.threaded(args.to_vec())[..];
        crate::log::debug(format!("ffmpeg {}", args.join(" ")));
        let mut cmd = Command::new(&self.tools.ffmpeg);
        // SVT-AV1 prints its settings whatever ffmpeg's log level is: errors only.
        cmd.args(args).current_dir(&self.work).env("SVT_LOG", "1");
        let res = run_child(cmd, self.cancel, |line, is_err| {
            if !is_err && let Some(s) = progress_seconds(line) {
                prog.run_at(s / dur.max(0.001));
            }
        });
        match res {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(failed("ffmpeg was not found", e.to_string())),
            Err(e) => Err(failed("Couldn't start ffmpeg", e.to_string())),
            Ok((RunEnd::Cancelled, _)) => Err(Stop::Cancelled),
            Ok((RunEnd::Failed(code), tail)) => Err(failed(ffmpeg_message(&tail, code), tail)),
            Ok((RunEnd::Ok, _)) => {
                prog.run_at(1.0);
                Ok(())
            }
        }
    }

    /// A clip's loudness curve (for "Loudest cell"); empty when it can't be measured.
    fn loudness(&self, c: &ClipJob) -> Vec<(f64, f64)> {
        if !c.has_audio() || self.cancel.load(Ordering::SeqCst) {
            return vec![];
        }
        let mut cmd = Command::new(&self.tools.ffmpeg);
        cmd.args(encode::loudness_args(c)).current_dir(&self.work);
        let mut curve = encode::Curve::default();
        let _ = run_child(cmd, self.cancel, |line, is_err| {
            if !is_err {
                curve.line(line);
            }
        });
        crate::log::debug(format!("grid: {} has {} loudness points", c.source.display(), curve.points.len()));
        curve.points
    }

    #[allow(clippy::too_many_arguments)]
    /// A GIF by gifski: ffmpeg writes PNG frames into the work folder, gifski encodes them.
    fn gifski(&self, gifski: &Path, clips: &[ClipJob], plan: &EncodePlan, quality: u32, out: &Path, dur: f64, prog: &mut Progress) -> Result<(), Stop> {
        if self.cancel.load(Ordering::SeqCst) {
            return Err(Stop::Cancelled);
        }
        let frames = self.work.join("frames");
        let _ = std::fs::remove_dir_all(&frames);
        std::fs::create_dir_all(&frames).map_err(|e| failed("The cache folder can't be written", e.to_string()))?;
        let args = encode::ffmpeg_frames_args(&self.spec.target, clips, &self.spec.joins, plan, &self.work, &frames).map_err(|m| failed(m, ""))?;
        let whole = prog.span;
        prog.span = whole * 0.5;
        self.run_ffmpeg(&args, dur, prog)?;
        prog.base = prog.within;
        prog.span = whole * 0.5;
        let mut files: Vec<PathBuf> = std::fs::read_dir(&frames)
            .map_err(|e| failed("The cache folder can't be read", e.to_string()))?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "png"))
            .collect();
        files.sort();
        if files.is_empty() {
            return Err(failed("ffmpeg wrote no frames", ""));
        }
        let args = encode::gifski_args(plan, quality, out);
        crate::log::debug(format!("gifski {} ({} frames)", args.join(" "), files.len()));
        let mut cmd = Command::new(gifski);
        cmd.args(&args).args(&files).current_dir(&self.work);
        let res = run_child(cmd, self.cancel, |_, _| {});
        let _ = std::fs::remove_dir_all(&frames);
        match res {
            Err(e) => Err(failed("Couldn't start gifski", e.to_string())),
            Ok((RunEnd::Cancelled, _)) => Err(Stop::Cancelled),
            Ok((RunEnd::Failed(code), tail)) => Err(failed(format!("gifski failed (exit code {})", code.map_or("?".into(), |c| c.to_string())), tail)),
            Ok((RunEnd::Ok, _)) => {
                prog.run_at(1.0);
                Ok(())
            }
        }
    }

    /// Encodes one output (one clip or a sequence) and moves it to its final name.
    fn output(&self, clips: &[ClipJob], name: &str, label: &str, prog: &mut Progress, cleanup: &mut Cleanup) -> Result<Output, Stop> {
        let t = &self.spec.target;
        let xf = &self.spec.joins;
        // "Loudest cell" is measured once, here.
        let grid = self.spec.grid.as_ref().map(|g| {
            let g = encode::grid_follow(clips, g, |j| self.loudness(&clips[j]));
            if !g.follow.is_empty() {
                crate::log::info(format!("grid: loudest cell over time {:?}", g.follow));
            }
            g
        });
        let grid = grid.as_ref();
        let (dur, mut plan) = match grid {
            Some(g) => (encode::grid_len(clips, g), encode::grid_plan_under(t, clips, g, self.under(clips))),
            None => (encode::sequence_len(clips, xf), encode::plan_under(t, clips, xf, self.under(clips))),
        };
        if t.encoder == Encoder::Copy {
            return self.lossless(clips, name, label, dur, prog, cleanup);
        }
        if let Some(o) = self.try_copy(clips, name, label, dur, prog, cleanup)? {
            return Ok(o);
        }
        // The subtitle track copied out of the video, and its fonts: the filter reads all of
        // what it is given.
        let mut ready = clips.to_vec();
        let emit = prog.emit;
        let done = crate::subcache::prepare(&self.tools.ffmpeg, &mut ready, &self.work, &|| self.cancel.load(Ordering::SeqCst), &|| emit(JobEvent::Step("Reading subtitles…".into())));
        if !done {
            return Err(Stop::Cancelled);
        }
        // The time left is counted from here.
        if prog.done <= 0.0 && prog.within <= 0.0 {
            prog.started = Instant::now();
        }
        let clips = &ready[..];
        let sized = t.max_bytes > 0;
        let gif = t.encoder == Encoder::Gif;
        let too_long = || failed(format!("Too long for {}: try a shorter clip or another target", mb(t.max_bytes)), "");
        if sized && !gif && plan.video_bps > 0 && plan.video_bps < MIN_VIDEO_BPS {
            return Err(too_long());
        }

        // Two passes and maybe retries ahead: cut, filter and scale once into the mezzanine,
        // and let every pass read that instead of the source.
        let mezz_wanted = speed::options().mezzanine
            && sized
            && !gif
            && plan.video_bps > 0
            && t.encoder.two_pass()
            && (speed::nvdec_usable() || heavy_source(clips))
            && !(self.spec.grid.is_none() && encode::gpu_path(t, clips))
            && speed::free_bytes(&self.work).is_none_or(|free| free / 2 > encode::mezz_bytes_estimate(&plan, dur));
        let mezz = if mezz_wanted { self.mezzanine(clips, grid, &plan, dur, label, prog)? } else { None };
        let (enc_clips, enc_grid) = match &mezz {
            Some(path) => {
                let c = encode::mezz_clip(path, &plan, dur, encode::kept_hdr(t, clips));
                // The pad to 16:9 is in the mezzanine's picture.
                plan.content = None;
                (vec![c], None)
            }
            None => (clips.to_vec(), grid),
        };
        let res = self.encode_loop(clips, &enc_clips, enc_grid, grid.is_some(), plan, dur, name, label, prog, cleanup);
        if let Some(m) = mezz {
            let _ = std::fs::remove_file(m);
        }
        res
    }

    /// Writes this output's mezzanine (see [`encode::mezzanine_args`]): on the graphics card
    /// when it can, else on the CPU. None when it can't be made: the passes then read the source.
    fn mezzanine(&self, clips: &[ClipJob], grid: Option<&GridSpec>, plan: &EncodePlan, dur: f64, label: &str, prog: &mut Progress) -> Result<Option<PathBuf>, Stop> {
        let out = self.work.join(format!("mezz-{}.mkv", COUNTER.fetch_add(1, Ordering::SeqCst)));
        let mut tries = vec![];
        if speed::nvdec_usable() {
            tries.push(if encode::mezz_card_scale_ok(clips, grid, plan) { MezzDecode::NvdecScale } else { MezzDecode::Nvdec });
        }
        // Decoding on the CPU only pays off for big sources (measured: a slower 1080p export).
        if heavy_source(clips) {
            tries.push(MezzDecode::Cpu);
        }
        (prog.emit)(JobEvent::Step(format!("{label} · preparing")));
        prog.next_run(0.2);
        for d in tries {
            let args = encode::mezzanine_args(&self.spec.target, clips, &self.spec.joins, grid, plan, d, &self.work, &out, self.under(clips)).map_err(|m| failed(m, ""))?;
            match self.run_ffmpeg(&args, dur, prog) {
                Ok(()) => return Ok(Some(out)),
                Err(Stop::Cancelled) => return Err(Stop::Cancelled),
                Err(Stop::Failed { message, detail }) => {
                    let _ = std::fs::remove_file(&out);
                    if d == MezzDecode::Cpu {
                        crate::log::warn(format!("the work file failed ({message}); the passes read the source\n{detail}"));
                    } else {
                        crate::log::warn(format!("decoding on the graphics card failed ({message}); decoding on the CPU\n{detail}"));
                        let low = detail.to_lowercase();
                        if ["device creation failed", "cuda", "cuinit", "no device"].iter().any(|k| low.contains(k)) && !low.contains("scale_cuda") {
                            speed::nvdec_failed();
                        }
                    }
                }
            }
        }
        Ok(None)
    }

    /// The encodes of one output (`enc_clips` is the mezzanine or the clips themselves), then
    /// the move to its final name.
    #[allow(clippy::too_many_arguments)]
    fn encode_loop(&self, clips: &[ClipJob], enc_clips: &[ClipJob], enc_grid: Option<&GridSpec>, is_grid: bool, mut plan: EncodePlan, dur: f64, name: &str, label: &str, prog: &mut Progress, cleanup: &mut Cleanup) -> Result<Output, Stop> {
        let t = &self.spec.target;
        let sized = t.max_bytes > 0;
        let gif = t.encoder == Encoder::Gif;
        let ceiling = (t.encoder.ceiling_bpp() * plan.width as f64 * plan.height as f64 * plan.fps) as u64;
        let retry_share = if sized { 0.85 } else { 1.0 };
        let mut attempts: Vec<(u64, u64)> = vec![];
        let mut best: Option<(PathBuf, u64, u32, u32)> = None;
        let mut went_up = false;
        let mut pass1_done = false;
        let mut last_bytes = 0;
        // The first bitrate from what this encoder did on earlier exports (`ratemodel`).
        let learn = speed::options().learn && sized && !gif;
        let rate_key = ratemodel::key(t.encoder, &t.container, t.encoder.two_pass());
        if learn
            && plan.video_bps > 0
            && let Some(r) = ratemodel::learned(&rate_key)
        {
            let b = ratemodel::first_bitrate(t.max_bytes, dur, plan.audio_kbps, &t.container, r);
            let b = if ceiling > 0 { b.min(ceiling) } else { b };
            // Only ever up: see `ratemodel::RATIO_MAX`.
            if b > plan.video_bps {
                crate::log::debug(format!("{label}: first bitrate {} → {b} (learned ratio {r:.3})", plan.video_bps));
                plan.video_bps = b;
            }
        }
        // Grids go through ffmpeg's palette (gifski's frames path has no grid).
        let mut gifski = self.tools.gifski.clone().filter(|_| gif && !is_grid);
        for n in 1..=optimise::MAX_ATTEMPTS + 1 {
            let tmp = self.spec.out_dir.join(format!(".hasami-{}-{n}.{}.part", self.id, t.container));
            cleanup.temps.push(tmp.clone());
            // A bitrate is aimed at (a size budget that CRF alone would overshoot): in two
            // passes where the encoder has them, in one run on the hardware encoders.
            let rated = plan.video_bps > 0 && !gif;
            let two_pass = (rated && t.encoder.two_pass()) || t.archive_two_pass();
            let step = if n == 1 {
                label.to_string()
            } else {
                let off = last_bytes as f64 / t.max_bytes as f64 - 1.0;
                let how = if off > 0.0 { "too large" } else { "too small" };
                format!("{label} · attempt {n} · {:.0}% {how}", off.abs() * 100.0)
            };
            prog.next_run(retry_share);
            if two_pass {
                if !pass1_done {
                    (prog.emit)(JobEvent::Step(format!("{step} · pass 1")));
                    let whole = prog.span;
                    prog.span = whole * 0.35;
                    self.ffmpeg(enc_clips, enc_grid, &plan, 1, &tmp, dur, prog)?;
                    prog.base = prog.within;
                    prog.span = whole * 0.65;
                    pass1_done = true;
                }
                (prog.emit)(JobEvent::Step(format!("{step} · pass 2")));
                self.ffmpeg(enc_clips, enc_grid, &plan, 2, &tmp, dur, prog)?;
            } else if rated {
                (prog.emit)(JobEvent::Step(step));
                self.ffmpeg(enc_clips, enc_grid, &plan, 0, &tmp, dur, prog)?;
            } else if let Some(tool) = gifski.clone() {
                (prog.emit)(JobEvent::Step(format!("{step} · gifski")));
                // Later attempts also give up a little quality: it shrinks GIFs a lot.
                let quality = if n == 1 { 90 } else { 80 };
                match self.gifski(&tool, clips, &plan, quality, &tmp, dur, prog) {
                    Ok(()) => {}
                    Err(Stop::Cancelled) => return Err(Stop::Cancelled),
                    Err(Stop::Failed { message, detail }) => {
                        // gifski is optional: the palette path always works.
                        crate::log::warn(format!("{message}; using ffmpeg's palette instead\n{detail}"));
                        gifski = None;
                        (prog.emit)(JobEvent::Step(step));
                        self.ffmpeg(enc_clips, enc_grid, &plan, 0, &tmp, dur, prog)?;
                    }
                }
            } else {
                (prog.emit)(JobEvent::Step(step));
                self.ffmpeg(enc_clips, enc_grid, &plan, 0, &tmp, dur, prog)?;
            }
            let bytes = std::fs::metadata(&tmp).map(|m| m.len()).map_err(|e| failed("ffmpeg wrote no file", e.to_string()))?;
            last_bytes = bytes;
            if learn && rated {
                ratemodel::learn(&rate_key, optimise::predict_bytes(plan.video_bps, plan.audio_kbps, dur, &t.container), bytes);
            }
            if !sized {
                best = Some((tmp, bytes, plan.width, plan.height));
                break;
            }
            let fits = bytes <= t.max_bytes;
            if fits {
                match &best {
                    Some((_, b, _, _)) if *b >= bytes => {
                        let _ = std::fs::remove_file(&tmp);
                    }
                    _ => {
                        if let Some((old, ..)) = best.take() {
                            let _ = std::fs::remove_file(old);
                        }
                        best = Some((tmp, bytes, plan.width, plan.height));
                    }
                }
            } else {
                let _ = std::fs::remove_file(&tmp);
            }
            if n > optimise::MAX_ATTEMPTS {
                break;
            }
            if gif {
                if fits {
                    break;
                }
                let f = 0.85f64.min((t.max_bytes as f64 / bytes as f64).sqrt());
                plan.width = ((plan.width as f64 * f / 2.0).round() as u32 * 2).max(16);
                plan.height = ((plan.height as f64 * f / 2.0).round() as u32 * 2).max(16);
                continue;
            }
            if !rated {
                // CRF at the quality ceiling: fine if it fits, else the budget's bitrate.
                if fits {
                    break;
                }
                let b = optimise::video_bitrate(t.max_bytes, dur, plan.audio_kbps, &t.container);
                if b < MIN_VIDEO_BPS {
                    break;
                }
                plan.video_bps = b;
                continue;
            }
            attempts.push((plan.video_bps, bytes));
            let Some(mut next) = optimise::next_bitrate(t.max_bytes, optimise::TOLERANCE, &attempts, optimise::MAX_ATTEMPTS) else { break };
            if next < MIN_VIDEO_BPS {
                break;
            }
            if fits {
                // Far under: one step up, never past the quality ceiling.
                if went_up || ceiling == 0 {
                    break;
                }
                next = next.min(ceiling);
                if next <= plan.video_bps {
                    break;
                }
                went_up = true;
            }
            plan.video_bps = next;
        }

        let Some((tmp, bytes, width, height)) = best else {
            return Err(failed(
                format!("Couldn't fit under {}: try a shorter clip or another target", mb(t.max_bytes)),
                format!("attempts (bitrate, bytes): {attempts:?}"),
            ));
        };
        self.finish(&tmp, bytes, width, height, name, dur, prog)
    }

    /// Moves a finished temp file to its name and closes the output's progress.
    #[allow(clippy::too_many_arguments)]
    fn finish(&self, tmp: &Path, bytes: u64, width: u32, height: u32, name: &str, dur: f64, prog: &mut Progress) -> Result<Output, Stop> {
        let wanted = self.spec.out_dir.join(name);
        let over = self.spec.replace.iter().any(|n| n == name) && !self.spec.clips.iter().any(|c| encode::same_file(&c.source, &wanted));
        let moved = if over { std::fs::rename(tmp, &wanted).map(|()| wanted) } else { encode::move_to_free_name(tmp, &self.spec.out_dir, name) };
        let dest = moved.map_err(|e| failed("The output folder can't be written", e.to_string()))?;
        let duration = probe_duration(&self.tools.ffprobe, &dest).unwrap_or(dur);
        prog.within = 1.0;
        prog.output_done();
        prog.send(false);
        let warning = if self.spec.target.web { web_problem(&self.tools.ffprobe, &dest) } else { None };
        if let Some(w) = &warning {
            crate::log::warn(format!("{}: {w}", dest.display()));
        }
        Ok(Output { path: dest, bytes, duration, width, height, warning })
    }

    /// A lossless cut: the clip's streams copied from the keyframe at or before its start.
    fn lossless(&self, clips: &[ClipJob], name: &str, label: &str, dur: f64, prog: &mut Progress, cleanup: &mut Cleanup) -> Result<Output, Stop> {
        if let Some(why) = copy::cut_refusal(clips, self.spec.sequence && self.spec.clips.len() > 1, self.spec.grid.is_some()) {
            return Err(failed(why, ""));
        }
        let [c] = clips else { return Err(failed("A lossless cut makes one file per clip", "")) };
        let t = &self.spec.target;
        let tmp = self.spec.out_dir.join(format!(".hasami-{}-cut-{}.{}.part", self.id, COUNTER.fetch_add(1, Ordering::SeqCst), t.container));
        cleanup.temps.push(tmp.clone());
        (prog.emit)(JobEvent::Step(format!("{label} · lossless cut")));
        prog.next_run(1.0);
        self.run_ffmpeg(&copy::cut_args(t, c, &tmp), dur, prog)?;
        let bytes = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
        if bytes == 0 {
            return Err(failed("The lossless cut wrote nothing", ""));
        }
        self.finish(&tmp, bytes, c.src_width, c.src_height, name, dur, prog)
    }

    /// The whole file already fits the target: copy its streams (see [`copy`]). None when it
    /// doesn't, or when the copy fails or comes out too big (the export then encodes).
    fn try_copy(&self, clips: &[ClipJob], name: &str, label: &str, dur: f64, prog: &mut Progress, cleanup: &mut Cleanup) -> Result<Option<Output>, Stop> {
        let t = &self.spec.target;
        let [c] = clips else { return Ok(None) };
        if !speed::options().stream_copy || self.spec.grid.is_some() || t.max_bytes == 0 || t.encoder == Encoder::Gif {
            return Ok(None);
        }
        if c.start > 0.05 || !encode::video_filters(c).is_empty() {
            return Ok(None);
        }
        let Some(st) = copy::probe(&self.tools.ffprobe, &c.source) else { return Ok(None) };
        if !copy::copy_ok(t, clips, &st) {
            return Ok(None);
        }
        let tmp = self.spec.out_dir.join(format!(".hasami-{}-copy-{}.{}.part", self.id, COUNTER.fetch_add(1, Ordering::SeqCst), t.container));
        cleanup.temps.push(tmp.clone());
        (prog.emit)(JobEvent::Step(format!("{label} · copy")));
        prog.next_run(1.0);
        let args = copy::copy_args(t, &c.source, st.acodec.is_some(), &tmp);
        match self.run_ffmpeg(&args, dur, prog) {
            Ok(()) => {}
            Err(Stop::Cancelled) => return Err(Stop::Cancelled),
            Err(Stop::Failed { message, detail }) => {
                crate::log::warn(format!("stream copy failed ({message}); encoding instead\n{detail}"));
                let _ = std::fs::remove_file(&tmp);
                return Ok(None);
            }
        }
        let bytes = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
        if bytes == 0 || bytes > t.max_bytes {
            let _ = std::fs::remove_file(&tmp);
            return Ok(None);
        }
        crate::log::info(format!("{label}: the file already fits {}, streams copied", t.id));
        self.finish(&tmp, bytes, st.width, st.height, name, dur, prog).map(Some)
    }
}

/// Sources above 1440p: decoding them takes much of the machine, so decoding them once for the
/// mezzanine pays off even on the CPU. Smaller ones decode quickly on cores the encoder leaves
/// idle (docs/perf/encode-bench.md).
fn heavy_source(clips: &[ClipJob]) -> bool {
    clips.iter().any(|c| c.src_width as u64 * c.src_height as u64 > 2560 * 1440)
}

/// What each output file is made of: its clips, its file name and how the queue calls it.
fn groups(spec: &ExportSpec) -> Vec<(Vec<ClipJob>, String, String)> {
    let t = &spec.target;
    let mut groups: Vec<(Vec<ClipJob>, String, String)> = if let Some(g) = &spec.grid {
        let used: Vec<ClipJob> = spec.clips.clone();
        let n = g.cells.iter().filter(|c| !c.is_empty()).count();
        vec![(used, encode::grid_file_name(&spec.base_name, t), format!("Grid of {n} clips"))]
    } else if spec.sequence && spec.clips.len() > 1 {
        let n = spec.clips.len();
        vec![(spec.clips.clone(), encode::sequence_file_name(&spec.base_name, t), format!("Sequence of {n} clips"))]
    } else {
        let n = spec.clips.len();
        // Clips of several sources are named after their own source.
        let mixed = spec.clips.iter().any(|c| c.source != spec.clips[0].source);
        spec.clips
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let base = if mixed { c.source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| spec.base_name.clone()) } else { spec.base_name.clone() };
                (vec![c.clone()], encode::file_name(&base, c, i + 1, n, spec.name_by_time, t), format!("Clip {} of {n}", i + 1))
            })
            .collect()
    };
    for (g, name) in groups.iter_mut().zip(&spec.names) {
        if !name.trim().is_empty() {
            g.1 = name.clone();
        }
    }
    // Two outputs of one export never share a name (two clips called alike).
    let mut seen: Vec<String> = vec![];
    for g in &mut groups {
        let name = encode::numbered_names(&g.1).find(|n| !seen.contains(&n.to_lowercase())).expect("a free name");
        seen.push(name.to_lowercase());
        g.1 = name;
    }
    groups
}

/// The file names the export will aim at, in order: one per output.
pub fn output_names(spec: &ExportSpec) -> Vec<String> {
    groups(spec).into_iter().map(|g| g.1).collect()
}

/// The names of separate files when the clips of one export go to different targets (each
/// clip's own preset): numbered by the clip's place among them all (`-01`, `-02`…), each with
/// its own target's extension, never two alike. The same names [`output_names`] gives when
/// every clip has the same target.
pub fn separate_names(clips: &[(&ClipJob, &Target)], base_name: &str, name_by_time: bool) -> Vec<String> {
    let n = clips.len();
    let mixed = clips.iter().any(|(c, _)| c.source != clips[0].0.source);
    let mut seen: Vec<String> = vec![];
    clips
        .iter()
        .enumerate()
        .map(|(i, (c, t))| {
            let base = if mixed { c.source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| base_name.to_string()) } else { base_name.to_string() };
            let name = encode::file_name(&base, c, i + 1, n, name_by_time, t);
            let name = encode::numbered_names(&name).find(|x| !seen.contains(&x.to_lowercase())).expect("a free name");
            seen.push(name.to_lowercase());
            name
        })
        .collect()
}

fn export(spec: &ExportSpec, tools: &Tools, cancel: &AtomicBool, emit: &dyn Fn(JobEvent)) -> Result<Vec<Output>, Stop> {
    if spec.clips.is_empty() {
        return Err(failed("Nothing to export", ""));
    }
    if let Some(c) = spec.clips.iter().find(|c| c.out_len() <= 0.0) {
        return Err(failed(format!("A clip of {} has no length", c.source.display()), ""));
    }
    let _awake = crate::awake::hold("Hasami is exporting");
    let id = unique_id();
    let probe = spec.out_dir.join(format!(".hasami-{id}.test"));
    std::fs::create_dir_all(&spec.out_dir)
        .and_then(|_| std::fs::write(&probe, b""))
        .map_err(|e| failed("The output folder can't be written", e.to_string()))?;
    let _ = std::fs::remove_file(&probe);
    let work = crate::paths::cache_dir().join("work").join(&id);
    std::fs::create_dir_all(&work).map_err(|e| failed("The cache folder can't be written", e.to_string()))?;
    let mut cleanup = Cleanup { work: work.clone(), temps: vec![] };

    let groups = groups(spec);
    let len = |c: &[ClipJob]| match &spec.grid {
        Some(g) => encode::grid_len(c, g),
        None => encode::sequence_len(c, &spec.joins),
    };
    let total = groups.iter().map(|g| len(&g.0)).sum();
    let mut prog = Progress { emit, total, done: 0.0, weight: 0.0, base: 0.0, span: 0.0, within: 0.0, started: Instant::now(), last: None, eta: None };
    // Batch jobs already share the machine (`threads` set): one output at a time there.
    let par = if spec.threads > 0 { 1 } else { speed::parallel_outputs(spec.target.encoder, groups.len()) };
    if par > 1 {
        return export_parallel(spec, tools, cancel, &groups, &id, &work, par, &mut prog);
    }
    let ctx = Ctx { spec, tools, cancel, id, work, cpu_frames: AtomicBool::new(false), threads: spec.threads };
    let mut outputs = vec![];
    for (i, (clips, name, label)) in groups.iter().enumerate() {
        emit(JobEvent::Item(i));
        prog.weight = len(clips);
        outputs.push(ctx.output(clips, name, label, &mut prog, &mut cleanup)?);
    }
    prog.send(true);
    Ok(outputs)
}

enum Msg {
    Event(usize, JobEvent),
    End(usize, Result<Output, Stop>),
}

/// Several outputs at once, `par` workers splitting the cores. Each output has its own work
/// folder and temp names. Events reach `prog.emit` on this thread: overall progress weighted
/// by length, the latest step, and `Item` with the first output not written yet. The first
/// failure stops the others (the outputs already written stay, as when one at a time).
#[allow(clippy::too_many_arguments)]
fn export_parallel(
    spec: &ExportSpec,
    tools: &Tools,
    cancel: &AtomicBool,
    groups: &[(Vec<ClipJob>, String, String)],
    id: &str,
    work: &Path,
    par: usize,
    prog: &mut Progress,
) -> Result<Vec<Output>, Stop> {
    let n = groups.len();
    let len = |c: &[ClipJob]| match &spec.grid {
        Some(g) => encode::grid_len(c, g),
        None => encode::sequence_len(c, &spec.joins),
    };
    let weights: Vec<f64> = groups.iter().map(|g| len(&g.0)).collect();
    let threads = speed::threads_each(par);
    crate::log::info(format!("export: {n} outputs, {par} at once, {threads} threads each"));
    // Set by the user's cancel or by a failure: every worker's ffmpeg stops.
    let stop = AtomicBool::new(false);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let (tx, rx) = mpsc::channel::<Msg>();
    let mut results: Vec<Option<Output>> = vec![None; n];
    let mut fracs = vec![0.0f64; n];
    let mut first_fail: Option<Stop> = None;
    std::thread::scope(|sc| {
        for _ in 0..par {
            let tx = tx.clone();
            let (stop, next, weights) = (&stop, &next, &weights);
            sc.spawn(move || {
                loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    if i >= n || stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let (clips, name, label) = &groups[i];
                    let w = work.join(format!("out-{i}"));
                    let res = std::fs::create_dir_all(&w).map_err(|e| failed("The cache folder can't be written", e.to_string())).and_then(|()| {
                        let ctx = Ctx { spec, tools, cancel: stop, id: format!("{id}-{i}"), work: w.clone(), cpu_frames: AtomicBool::new(false), threads };
                        let mut cleanup = Cleanup { work: w.clone(), temps: vec![] };
                        let send = |e: JobEvent| {
                            let _ = tx.send(Msg::Event(i, e));
                        };
                        let mut p = Progress { emit: &send, total: weights[i], done: 0.0, weight: weights[i], base: 0.0, span: 0.0, within: 0.0, started: Instant::now(), last: None, eta: None };
                        ctx.output(clips, name, label, &mut p, &mut cleanup)
                    });
                    if res.is_err() {
                        stop.store(true, Ordering::SeqCst);
                    }
                    let _ = tx.send(Msg::End(i, res));
                }
            });
        }
        drop(tx);
        let mut item = usize::MAX;
        loop {
            if cancel.load(Ordering::SeqCst) {
                stop.store(true, Ordering::SeqCst);
            }
            let first_open = (0..n).find(|&i| results[i].is_none()).unwrap_or(n);
            if first_open != item && first_open < n {
                item = first_open;
                (prog.emit)(JobEvent::Item(item));
            }
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Msg::Event(i, JobEvent::Progress { frac, .. })) => {
                    fracs[i] = fracs[i].max(frac as f64);
                    prog.done = weights.iter().zip(&fracs).map(|(w, f)| w * f).sum();
                    prog.send(false);
                }
                Ok(Msg::Event(_, JobEvent::Step(s))) => (prog.emit)(JobEvent::Step(s)),
                Ok(Msg::Event(..)) => {}
                Ok(Msg::End(i, Ok(o))) => {
                    fracs[i] = 1.0;
                    results[i] = Some(o);
                }
                Ok(Msg::End(_, Err(Stop::Cancelled))) => {}
                Ok(Msg::End(_, Err(e))) => {
                    if first_fail.is_none() {
                        first_fail = Some(e);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    });
    if cancel.load(Ordering::SeqCst) {
        return Err(Stop::Cancelled);
    }
    if let Some(e) = first_fail {
        return Err(e);
    }
    let outputs: Option<Vec<Output>> = results.into_iter().collect();
    let outputs = outputs.ok_or_else(|| failed("An output was not written", ""))?;
    prog.done = prog.total;
    prog.send(true);
    Ok(outputs)
}

/// Runs an export on the calling thread (batch workers) and returns its terminal event (Done,
/// Failed or Cancelled); the other events go to `emit` as they happen.
pub fn export_blocking(spec: &ExportSpec, tools: &Tools, cancel: &AtomicBool, emit: &dyn Fn(JobEvent)) -> JobEvent {
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| export(spec, tools, cancel, emit)));
    match res {
        Ok(Ok(outputs)) => JobEvent::Done(outputs),
        Ok(Err(Stop::Cancelled)) => JobEvent::Cancelled,
        Ok(Err(Stop::Failed { message, detail })) => JobEvent::Failed { message, detail },
        Err(_) => JobEvent::Failed { message: "The export stopped on an internal error".into(), detail: String::new() },
    }
}

/// Runs the export on a new thread; events come on that thread. Exactly one terminal event
/// (Done / Failed / Cancelled).
pub fn run_export(spec: ExportSpec, tools: Tools, on_event: impl Fn(JobEvent) + Send + 'static) -> JobHandle {
    let cancel = Arc::new(AtomicBool::new(false));
    let finished = Arc::new(AtomicBool::new(false));
    let (c, f) = (cancel.clone(), finished.clone());
    let thread = std::thread::Builder::new()
        .name("hasami-export".into())
        .spawn(move || {
            crate::log::info(format!(
                "export: {} clip(s) → {} ({}) in {}{}",
                spec.clips.len(),
                spec.target.id,
                if spec.sequence { "one sequence" } else { "separate files" },
                spec.out_dir.display(),
                if tools.gifski.is_some() && spec.target.encoder == Encoder::Gif { " · gifski" } else { "" }
            ));
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| export(&spec, &tools, &c, &on_event)));
            match &res {
                Ok(Ok(outputs)) => {
                    for o in outputs {
                        crate::log::info(format!("export done: {} · {} bytes · {}×{} · {:.2} s", o.path.display(), o.bytes, o.width, o.height, o.duration));
                    }
                }
                Ok(Err(Stop::Cancelled)) => crate::log::info("export cancelled"),
                Ok(Err(Stop::Failed { message, detail })) => crate::log::error(format!("export failed: {message}\n{detail}")),
                Err(_) => crate::log::error("export stopped on a panic"),
            }
            let ev = match res {
                Ok(Ok(outputs)) => JobEvent::Done(outputs),
                Ok(Err(Stop::Cancelled)) => JobEvent::Cancelled,
                Ok(Err(Stop::Failed { message, detail })) => JobEvent::Failed { message, detail },
                Err(_) => JobEvent::Failed { message: "The export stopped on an internal error".into(), detail: String::new() },
            };
            on_event(ev);
            f.store(true, Ordering::SeqCst);
        })
        .expect("spawn the export thread");
    JobHandle { cancel, finished, thread: Some(thread) }
}

#[cfg(test)]
mod tests {

    #[test]
    fn web_check_reads_ffprobe() {
        assert_eq!(web_problem_in("codec_name=h264\npix_fmt=yuv420p\ncolor_transfer=bt709\n"), None);
        assert_eq!(web_problem_in("codec_name=h264\npix_fmt=yuv420p\n"), None);
        let w = web_problem_in("codec_name=h264\npix_fmt=yuv420p10le\ncolor_transfer=smpte2084\n").unwrap();
        assert!(w.contains("yuv420p10le") && w.contains("smpte2084"), "{w}");
        assert!(web_problem_in("codec_name=hevc\npix_fmt=yuv420p\n").unwrap().contains("not H.264"));
    }
    use super::*;

    #[test]
    fn names_across_presets_follow_the_place_and_never_clash() {
        let clip = |src: &str, start: f64| ClipJob {
            source: PathBuf::from(src),
            start,
            end: start + 5.0,
            speed: 1.0,
            mute: false,
            volume: 1.0,
            src_width: 640,
            src_height: 360,
            src_fps: 30.0,
            src_has_audio: true,
            filters: Default::default(),
            upscale: false,
            label: String::new(),
            audio_track: 0,
            subs: None,
            hdr: None,
            soundtrack: None,
        };
        let all = crate::targets::builtin();
        let t = |id: &str| all.iter().find(|t| t.id == id).unwrap();
        let (a, b, c) = (clip("/v/Sun.mp4", 0.0), clip("/v/Sun.mp4", 10.0), clip("/v/Sun.mp4", 20.0));
        // Two MP4 presets and a GIF: numbered by place, never the same file.
        let names = separate_names(&[(&a, t("web")), (&b, t("gif-hq")), (&c, t("discord-free"))], "Sun", false);
        assert_eq!(names, ["Sun-01.mp4", "Sun-02.gif", "Sun-03.mp4"]);
        // One preset for all: what one export of them names them.
        let spec = ExportSpec { clips: vec![a.clone(), b.clone()], sequence: false, joins: Joins::cut(), target: t("web").clone(), out_dir: PathBuf::from("/o"), base_name: "Sun".into(), names: vec![], threads: 0, grid: None, name_by_time: false, replace: vec![], soundtrack: None };
        assert_eq!(separate_names(&[(&a, t("web")), (&b, t("web"))], "Sun", false), output_names(&spec));
    }

    #[test]
    fn progress_lines() {
        assert_eq!(parse_progress_line("out_time_us=1234"), Some(("out_time_us".into(), "1234".into())));
        assert_eq!(parse_progress_line("progress=end\n"), Some(("progress".into(), "end".into())));
        assert_eq!(parse_progress_line("=12"), None);
        assert_eq!(parse_progress_line("bit rate=12"), None);
        assert_eq!(parse_progress_line("nothing"), None);
        assert_eq!(progress_seconds("out_time_us=1500000"), Some(1.5));
        assert_eq!(progress_seconds("out_time_ms=2000000"), Some(2.0));
        assert_eq!(progress_seconds("out_time_us=N/A"), None);
        assert_eq!(progress_seconds("total_size=100"), None);
    }

    #[test]
    fn messages() {
        assert_eq!(ffmpeg_message("[vost#0:0] Unknown encoder 'libvpx-vp9'\nError opening output", Some(1)), "ffmpeg has no encoder libvpx-vp9");
        assert_eq!(ffmpeg_message("/x/out.webm: Permission denied", Some(1)), "The output folder can't be written");
        assert_eq!(ffmpeg_message("/x/in.mkv: No such file or directory", Some(1)), "The source file can't be read");
        assert_eq!(ffmpeg_message("something odd\n  last thing  \n", Some(1)), "ffmpeg failed: last thing");
        assert_eq!(ffmpeg_message("", Some(8)), "ffmpeg failed (exit code 8)");
        assert_eq!(mb(4 * 1024 * 1024), "4 MiB");
        assert_eq!(mb(20_000_000), "20 MB");
        assert_eq!(mb(150_000), "150 kB");
        assert_eq!(mb(2_500_000), "2.5 MB");
    }

    #[test]
    fn progress_is_monotonic_and_weighted() {
        let seen = std::cell::RefCell::new(vec![]);
        let emit = |e: JobEvent| {
            if let JobEvent::Progress { frac, .. } = e {
                seen.borrow_mut().push(frac)
            }
        };
        let mut p = Progress { emit: &emit, total: 4.0, done: 0.0, weight: 1.0, base: 0.0, span: 0.0, within: 0.0, started: Instant::now(), last: None, eta: None };
        p.next_run(1.0);
        p.run_at(0.5);
        assert!((p.frac() - 0.125).abs() < 1e-9);
        p.run_at(0.2);
        assert!((p.frac() - 0.125).abs() < 1e-9);
        p.run_at(1.0);
        p.output_done();
        p.weight = 3.0;
        p.next_run(0.85);
        p.run_at(1.0);
        assert!((p.frac() - (1.0 + 3.0 * 0.85) / 4.0).abs() < 1e-9);
        assert!(seen.borrow().windows(2).all(|w| w[0] <= w[1]));
    }
}
