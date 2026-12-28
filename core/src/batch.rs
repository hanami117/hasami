//! Batch convert: many files through one target, each its own export. Used by the app's Batch
//! sheet and by `hsm batch` (through the app, or on its own without a window).
//!
//! - [`scan`] turns dropped files and folders into the files to convert (video extensions
//!   only inside folders, optionally recursive, hidden files and our own temp files skipped).
//! - [`render_name`] and [`plan_names`] name the outputs from a template (`{name}-{target}.{ext}`)
//!   without two items of a batch, or a file already in the folder, sharing a name. The final
//!   rename never replaces a file either (`encode::move_to_free_name`).
//! - [`Runner`] works through a queue with N workers (no async runtime: plain threads that
//!   exist only while there is work), each running ffprobe then the usual export
//!   (`jobs::export_blocking`: size targeting, Auto size, retries). Cancel, retry and remove are
//!   per item; ffmpeg threads are split between the workers.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use serde::{Deserialize, Serialize};

use crate::encode::{self, ClipJob};
use crate::jobs::{self, ExportSpec, JobEvent, Output, Tools};
use crate::probe::{self, MediaInfo};
use crate::project::{Clip, Filters, Resolution};
use crate::targets::Target;

/// The extensions a folder is searched for. No GIF (our own outputs) and no sound-only files.
pub const VIDEO_EXT: [&str; 17] = ["mp4", "mkv", "webm", "mov", "avi", "m4v", "ts", "m2ts", "mts", "flv", "wmv", "mpg", "mpeg", "ogv", "3gp", "vob", "divx"];

/// The default file name template.
pub const DEFAULT_TEMPLATE: &str = "{name}-{target}.{ext}";

/// At most this many files from one scan (a dropped home folder must not queue 50 000 files).
pub const SCAN_LIMIT: usize = 2000;

pub fn is_video(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| VIDEO_EXT.contains(&e.to_ascii_lowercase().as_str()))
}

fn hidden(p: &Path) -> bool {
    p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with('.'))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scan {
    pub files: Vec<PathBuf>,
    /// Paths that don't exist, and folders with no video in them.
    pub skipped: usize,
    /// More than [`SCAN_LIMIT`] files were found; the rest were left out.
    pub truncated: bool,
}

/// The files to convert: files named as they are (whatever their extension: the user picked
/// them), the videos inside folders (sorted by name; `recursive` goes into sub-folders, never
/// following links to folders), no duplicates.
pub fn scan(paths: &[PathBuf], recursive: bool) -> Scan {
    let mut out = Scan::default();
    let mut seen = HashSet::new();
    let mut push = |out: &mut Scan, p: PathBuf| {
        if out.files.len() >= SCAN_LIMIT {
            out.truncated = true;
            return;
        }
        let key = std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
        if seen.insert(key) {
            out.files.push(p);
        }
    };
    for p in paths {
        if p.is_dir() {
            let mut found = vec![];
            walk(p, recursive, 0, &mut found);
            found.sort_by_key(|a| natural_key(a));
            if found.is_empty() {
                out.skipped += 1;
            }
            for f in found {
                push(&mut out, f);
            }
        } else if p.is_file() {
            push(&mut out, p.clone());
        } else {
            out.skipped += 1;
        }
    }
    out
}

fn walk(dir: &Path, recursive: bool, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 12 || out.len() > SCAN_LIMIT {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if hidden(&p) {
            continue;
        }
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            if recursive {
                walk(&p, true, depth + 1, out);
            }
        } else if (ft.is_file() || (ft.is_symlink() && p.is_file())) && is_video(&p) {
            out.push(p);
        }
    }
}

/// Sorts "clip 2" before "clip 10": the path in lower case with numbers padded.
fn natural_key(p: &Path) -> String {
    let s = p.to_string_lossy().to_lowercase();
    let mut out = String::with_capacity(s.len() + 8);
    let mut digits = String::new();
    for c in s.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
        } else {
            if !digits.is_empty() {
                out.push_str(&format!("{digits:0>12}"));
                digits.clear();
            }
            out.push(c);
        }
    }
    if !digits.is_empty() {
        out.push_str(&format!("{digits:0>12}"));
    }
    out
}

/// A size as typed on a command line: `auto`, `source`, `720p`, `1280w`, `720h`, `4k`.
pub fn parse_size(text: &str) -> Option<Resolution> {
    match text.trim().to_ascii_lowercase().as_str() {
        "auto" | "" => Some(Resolution::Auto),
        "source" | "src" | "original" => Some(Resolution::Source),
        "4k" | "uhd" => Some(Resolution::Short(2160)),
        "2k" | "qhd" => Some(Resolution::Short(1440)),
        other => Resolution::parse(other),
    }
}

/// What part of each file a batch converts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "secs")]
pub enum Trim {
    /// The whole file.
    #[default]
    Whole,
    /// The first N seconds (the whole file when shorter).
    First(f64),
}

/// The values a name template can use.
pub struct NameVars<'a> {
    /// The source file's name without its extension.
    pub name: &'a str,
    /// The target id (`discord-free`).
    pub target: &'a str,
    /// The container (`mp4`, `webm`, `gif`).
    pub ext: &'a str,
    /// The clip's label (`clip 2` when it has none); empty for whole files.
    pub clip: &'a str,
    /// The item's place in the batch, 1-based.
    pub n: usize,
}

/// A file name from `template`: `{name}`, `{target}`, `{ext}`, `{clip}` and `{n}` are
/// replaced, anything else in braces stays as written. The result is safe for every file
/// system and always ends in `.ext` (added when the template has no `{ext}`).
pub fn render_name(template: &str, v: &NameVars) -> String {
    let template = if template.trim().is_empty() { DEFAULT_TEMPLATE } else { template.trim() };
    let mut out = String::new();
    let mut rest = template;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after.find('}') {
            Some(j) => {
                let key = &after[..j];
                match key {
                    "name" => out.push_str(v.name),
                    "target" => out.push_str(v.target),
                    "ext" => out.push_str(v.ext),
                    "clip" => out.push_str(v.clip),
                    "n" => out.push_str(&v.n.to_string()),
                    _ => {
                        out.push('{');
                        out.push_str(key);
                        out.push('}');
                    }
                }
                rest = &after[j + 1..];
            }
            None => {
                out.push_str(&rest[i..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    // A clip-less name with `{clip}` leaves a dangling separator: "a--b", "a-.mp4".
    let mut name = out.replace("--", "-").replace("-.", ".").replace(" – .", ".");
    let dot_ext = format!(".{}", v.ext);
    if !template.contains("{ext}") || !name.ends_with(&dot_ext) {
        name = format!("{}{dot_ext}", name.trim_end_matches(&dot_ext));
    }
    let safe = encode::safe_name(&name);
    if safe.len() > dot_ext.len() {
        return safe;
    }
    // Nothing but the extension: fall back to the source's name.
    let base = encode::safe_name(v.name);
    format!("{}{dot_ext}", if base.is_empty() { "video" } else { &base })
}

/// Makes the names of one batch distinct from each other and from the files already in
/// `dir`: a repeat becomes `stem (2).ext`, `(3)`…
pub fn plan_names(names: &[String], dir: &Path) -> Vec<String> {
    let mut taken: HashSet<String> = HashSet::new();
    names
        .iter()
        .map(|n| {
            let (stem, ext) = match n.rsplit_once('.') {
                Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
                _ => (n.clone(), String::new()),
            };
            let mut k = 1;
            loop {
                let cand = if k == 1 { n.clone() } else { format!("{stem} ({k}){ext}") };
                if !taken.contains(&cand.to_lowercase()) && !dir.join(&cand).exists() {
                    taken.insert(cand.to_lowercase());
                    return cand;
                }
                k += 1;
            }
        })
        .collect()
}

/// One file (or one clip of a file) to convert, with everything it needs: later changes to the
/// sheet don't touch what is queued.
#[derive(Clone, Debug, PartialEq)]
pub struct Task {
    pub path: PathBuf,
    /// A clip of the project (its range, speed, crop…); `None` = `trim` of the whole file.
    pub clip: Option<Clip>,
    pub trim: Trim,
    pub target: Target,
    /// The output size when the clip has none of its own.
    pub size: Resolution,
    pub upscale: bool,
    pub out_dir: PathBuf,
    /// The planned file name (the final one may get a ` (2)` if the folder changed meanwhile).
    pub name: String,
    /// Find black bars first and crop them away (unless the clip has its own crop).
    pub bars: bool,
    /// The sound and subtitle choices, resolved once the file is probed.
    pub tracks: crate::tracks::TrackAsk,
}

/// The source part a task converts: `(start, end)` in seconds, `None` when nothing is left.
pub fn range_of(task: &Task, duration: f64) -> Option<(f64, f64)> {
    let dur = duration.max(0.0);
    let (a, b) = match (&task.clip, task.trim) {
        (Some(c), _) => (c.start.max(0.0), if dur > 0.0 { c.end.min(dur) } else { c.end }),
        (None, Trim::Whole) => (0.0, dur),
        (None, Trim::First(n)) => (0.0, if n > 0.0 { n.min(dur) } else { dur }),
    };
    (b - a > 0.01).then_some((a, b))
}

/// "6:10, over 2:00 (4chan /tv/ allows 2:00 per file…)" when the part of a probed file this
/// task converts is longer than its target takes (the same check as the status strip).
pub fn length_warning(task: &Task, duration: f64) -> Option<String> {
    let (a, b) = range_of(task, duration)?;
    let speed = task.clip.as_ref().map_or(1.0, |c| if c.speed > 0.0 { c.speed } else { 1.0 });
    let t = &task.target;
    let check = crate::duration::check(t.max_duration, crate::project::Merge::Separate, &[(b - a) / speed], &crate::sequence::Joins::cut(), Default::default());
    let w = check.warning(|_| "It".to_string())?;
    Some(format!("{} ({}) The file is made all the same.", w.trim_start_matches("It is "), crate::duration::limit_origin(t)))
}

/// The encoder job for a probed task.
pub fn clip_job(task: &Task, info: &MediaInfo) -> Result<ClipJob, String> {
    if !info.has_video || info.width == 0 {
        return Err("No video in this file: Hasami makes videos and GIFs".into());
    }
    let Some((start, end)) = range_of(task, info.duration) else { return Err("Nothing to convert: the part is empty".into()) };
    let (mut filters, speed, mute, volume, label) = match &task.clip {
        Some(c) => (c.filters.clone(), c.speed, c.mute, c.volume, c.label.clone()),
        None => (Filters::default(), 1.0, false, 1.0, String::new()),
    };
    filters.size = Some(filters.size.unwrap_or(task.size));
    let (audio_track, subs) = crate::tracks::resolve(&task.tracks, info);
    Ok(ClipJob {
        source: task.path.clone(),
        start,
        end,
        speed,
        mute,
        volume,
        src_width: info.width,
        src_height: info.height,
        src_fps: info.fps,
        src_has_audio: info.has_audio,
        filters,
        upscale: task.upscale,
        label,
        audio_track,
        subs,
        hdr: info.hdr.clone(),
        soundtrack: task.clip.as_ref().and_then(|c| c.soundtrack.clone()),
    })
}

/// What happens to one item, in order: `Started`, `Probed`, any number of `Step` / `Progress`,
/// then exactly one of `Done`, `Failed` or `Cancelled` (a waiting item that is cancelled only
/// gets `Cancelled`).
#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)] // One probe per file: not worth a box.
pub enum ItemEvent {
    Started,
    Probed(MediaInfo),
    Step(String),
    Progress { frac: f32, eta: Option<f64> },
    Done(Output),
    Failed { message: String, detail: String },
    Cancelled,
}

impl ItemEvent {
    pub fn is_terminal(&self) -> bool {
        matches!(self, ItemEvent::Done(_) | ItemEvent::Failed { .. } | ItemEvent::Cancelled)
    }
}

type Emit = Arc<dyn Fn(u64, ItemEvent) + Send + Sync>;

struct Inner {
    queue: VecDeque<(u64, Task)>,
    running: Vec<(u64, Arc<AtomicBool>)>,
    parallel: usize,
    workers: usize,
}

/// The batch queue. Cloning shares it.
#[derive(Clone)]
pub struct Runner {
    inner: Arc<(Mutex<Inner>, Condvar)>,
    tools: Tools,
    emit: Emit,
}

/// The default number of files converted at once: 2 on machines with 8 threads or more, else 1.
pub fn default_parallel() -> usize {
    if cores() >= 8 { 2 } else { 1 }
}

fn cores() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get())
}

/// ffmpeg threads per job when `parallel` jobs share the machine (0 = ffmpeg's own choice).
pub fn threads_for(parallel: usize) -> u32 {
    if parallel <= 1 { 0 } else { (cores() / parallel).max(1) as u32 }
}

impl Runner {
    pub fn new(tools: Tools, parallel: usize, on_event: impl Fn(u64, ItemEvent) + Send + Sync + 'static) -> Runner {
        let inner = Inner { queue: VecDeque::new(), running: vec![], parallel: parallel.clamp(1, 8), workers: 0 };
        Runner { inner: Arc::new((Mutex::new(inner), Condvar::new())), tools, emit: Arc::new(on_event) }
    }

    /// How many files run at once (1–8). More workers start at once when work is waiting;
    /// fewer take effect as running items finish.
    pub fn set_parallel(&self, n: usize) {
        let mut g = self.inner.0.lock().unwrap();
        g.parallel = n.clamp(1, 8);
        self.spawn_workers(&mut g);
    }

    pub fn parallel(&self) -> usize {
        self.inner.0.lock().unwrap().parallel
    }

    /// Queues `task` as item `id` (ids are the caller's, unique per runner).
    pub fn push(&self, id: u64, task: Task) {
        let mut g = self.inner.0.lock().unwrap();
        g.queue.push_back((id, task));
        self.spawn_workers(&mut g);
    }

    /// Stops item `id`: a waiting one leaves the queue, a running one's ffmpeg is stopped.
    /// Either way it gets `Cancelled`. False when it is neither waiting nor running.
    pub fn cancel(&self, id: u64) -> bool {
        let mut g = self.inner.0.lock().unwrap();
        if let Some(i) = g.queue.iter().position(|(q, _)| *q == id) {
            g.queue.remove(i);
            drop(g);
            (self.emit)(id, ItemEvent::Cancelled);
            self.inner.1.notify_all();
            return true;
        }
        if let Some((_, flag)) = g.running.iter().find(|(r, _)| *r == id) {
            flag.store(true, Ordering::SeqCst);
            return true;
        }
        false
    }

    /// Stops everything, waiting items first (so none starts meanwhile). Returns how many.
    pub fn cancel_all(&self) -> usize {
        let mut g = self.inner.0.lock().unwrap();
        let waiting: Vec<u64> = g.queue.drain(..).map(|(id, _)| id).collect();
        for (_, flag) in &g.running {
            flag.store(true, Ordering::SeqCst);
        }
        let n = waiting.len() + g.running.len();
        drop(g);
        for id in waiting {
            (self.emit)(id, ItemEvent::Cancelled);
        }
        self.inner.1.notify_all();
        n
    }

    /// Items waiting and running.
    pub fn pending(&self) -> (usize, usize) {
        let g = self.inner.0.lock().unwrap();
        (g.queue.len(), g.running.len())
    }

    pub fn is_idle(&self) -> bool {
        let g = self.inner.0.lock().unwrap();
        g.queue.is_empty() && g.running.is_empty() && g.workers == 0
    }

    /// Blocks until the queue is empty and every worker has stopped (the CLI, headless runs,
    /// tests). The terminal events have all been sent by then.
    pub fn wait_idle(&self) {
        let (m, cv) = &*self.inner;
        let mut g = m.lock().unwrap();
        while !(g.queue.is_empty() && g.running.is_empty() && g.workers == 0) {
            g = cv.wait(g).unwrap();
        }
    }

    fn spawn_workers(&self, g: &mut Inner) {
        // One worker per item in hand, at most `parallel`.
        while g.workers < g.parallel && g.workers < g.queue.len() + g.running.len() {
            g.workers += 1;
            let me = self.clone();
            let spawned = std::thread::Builder::new().name("hasami-batch".into()).spawn(move || me.work());
            if spawned.is_err() {
                g.workers -= 1;
                break;
            }
        }
    }

    /// A worker: takes items until the queue is empty (or there are more workers than wanted).
    fn work(self) {
        let _awake = crate::awake::hold("Hasami is converting");
        loop {
            let next = {
                let mut g = self.inner.0.lock().unwrap();
                let too_many = g.running.len() >= g.parallel;
                match (too_many, g.queue.pop_front()) {
                    (false, Some((id, task))) => {
                        let flag = Arc::new(AtomicBool::new(false));
                        g.running.push((id, flag.clone()));
                        let threads = threads_for(g.parallel);
                        Some((id, task, flag, threads))
                    }
                    (true, Some(item)) => {
                        g.queue.push_front(item);
                        None
                    }
                    (_, None) => None,
                }
            };
            let Some((id, task, flag, threads)) = next else { break };
            let ev = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.run_one(id, &task, &flag, threads)))
                .unwrap_or_else(|_| ItemEvent::Failed { message: "The conversion stopped on an internal error".into(), detail: String::new() });
            {
                let mut g = self.inner.0.lock().unwrap();
                g.running.retain(|(r, _)| *r != id);
            }
            log_end(&task, &ev);
            (self.emit)(id, ev);
            self.inner.1.notify_all();
        }
        let mut g = self.inner.0.lock().unwrap();
        g.workers -= 1;
        // Work may have arrived between the last look and now.
        self.spawn_workers(&mut g);
        drop(g);
        self.inner.1.notify_all();
    }

    fn run_one(&self, id: u64, task: &Task, cancel: &AtomicBool, threads: u32) -> ItemEvent {
        (self.emit)(id, ItemEvent::Started);
        (self.emit)(id, ItemEvent::Step("Reading".into()));
        if !task.path.exists() {
            return ItemEvent::Failed { message: "The file is gone".into(), detail: task.path.display().to_string() };
        }
        let info = match probe::probe(&self.tools.ffprobe, &task.path) {
            Ok(i) => i,
            Err(e) => return ItemEvent::Failed { message: e, detail: String::new() },
        };
        (self.emit)(id, ItemEvent::Probed(info.clone()));
        if cancel.load(Ordering::SeqCst) {
            return ItemEvent::Cancelled;
        }
        let mut job = match clip_job(task, &info) {
            Ok(j) => j,
            Err(e) => return ItemEvent::Failed { message: e, detail: String::new() },
        };
        if task.bars && job.filters.crop.is_none() {
            (self.emit)(id, ItemEvent::Step("Finding black bars".into()));
            match crate::analyse::detect_bars(&self.tools.ffmpeg, &task.path, job.start, job.end, (info.width, info.height), cancel, |_| {}) {
                Ok(None) => return ItemEvent::Cancelled,
                Ok(Some(b)) => {
                    crate::log::info(format!("batch: {}: {}{}", task.path.display(), b.summary(), if b.varies { " (the bars change across the video)" } else { "" }));
                    job.filters.crop = b.crop();
                }
                // Not worth failing the file for: it is converted as it is.
                Err(e) => crate::log::warn(format!("batch: black bars of {}: {e}", task.path.display())),
            }
        }
        let base = task.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let spec = ExportSpec {
            clips: vec![job],
            sequence: false,
            joins: crate::sequence::Joins::cut(),
            target: task.target.clone(),
            out_dir: task.out_dir.clone(),
            base_name: base,
            names: vec![task.name.clone()],
            threads,
            grid: None,
            name_by_time: false,
            replace: vec![],
            soundtrack: None,
        };
        let emit = self.emit.clone();
        let on = move |e: JobEvent| match e {
            JobEvent::Step(s) => emit(id, ItemEvent::Step(s.replace("Clip 1 of 1", "Encoding").replace("Clip 1 of 1 · ", ""))),
            JobEvent::Progress { frac, eta } => emit(id, ItemEvent::Progress { frac, eta }),
            _ => {}
        };
        match jobs::export_blocking(&spec, &self.tools, cancel, &on) {
            JobEvent::Done(mut outs) if !outs.is_empty() => ItemEvent::Done(outs.remove(0)),
            JobEvent::Done(_) => ItemEvent::Failed { message: "ffmpeg wrote no file".into(), detail: String::new() },
            JobEvent::Failed { message, detail } => ItemEvent::Failed { message, detail },
            _ => ItemEvent::Cancelled,
        }
    }
}

fn log_end(task: &Task, ev: &ItemEvent) {
    let name = task.path.display();
    match ev {
        ItemEvent::Done(o) => crate::log::info(format!("batch: {name} → {} · {} bytes", o.path.display(), o.bytes)),
        ItemEvent::Failed { message, .. } => crate::log::warn(format!("batch: {name} failed: {message}")),
        ItemEvent::Cancelled => crate::log::info(format!("batch: {name} cancelled")),
        _ => {}
    }
}

/// The tasks for `files` with one target and rule, named from `template` (distinct names, none
/// taken in `out_dir`). `clips` gives a file's project clips when the rule is "the clips of the
/// project": a file with several gets one task per clip (the template gets ` – {clip}` when it
/// has no `{clip}` or `{n}`, so the names say which); a file with none is converted whole.
#[allow(clippy::too_many_arguments)]
pub fn plan(
    files: &[PathBuf],
    clips: &dyn Fn(&Path) -> Vec<Clip>,
    trim: Trim,
    target: &Target,
    size: Resolution,
    upscale: bool,
    out_dir: &Path,
    template: &str,
) -> Vec<Task> {
    let mut tasks = vec![];
    let mut names = vec![];
    let mut n = 0;
    for f in files {
        let stem = f.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "video".into());
        let own = clips(f);
        let many = own.len() > 1;
        let parts: Vec<Option<Clip>> = if own.is_empty() { vec![None] } else { own.into_iter().map(Some).collect() };
        for (i, c) in parts.into_iter().enumerate() {
            n += 1;
            let label = match &c {
                Some(c) if !c.label.trim().is_empty() => c.label.trim().to_string(),
                Some(_) => format!("clip {}", i + 1),
                None => String::new(),
            };
            let tpl = if many && !template.contains("{clip}") && !template.contains("{n}") {
                let t = if template.trim().is_empty() { DEFAULT_TEMPLATE } else { template.trim() };
                match t.rfind(".{ext}") {
                    Some(k) => format!("{} – {{clip}}{}", &t[..k], &t[k..]),
                    None => format!("{t} – {{clip}}"),
                }
            } else {
                template.to_string()
            };
            names.push(render_name(&tpl, &NameVars { name: &stem, target: &target.id, ext: &target.container, clip: &label, n }));
            tasks.push(Task { path: f.clone(), clip: c, trim, target: target.clone(), size, upscale, out_dir: out_dir.to_path_buf(), name: String::new(), bars: false, tracks: Default::default() });
        }
    }
    for (t, name) in tasks.iter_mut().zip(plan_names(&names, out_dir)) {
        t.name = name;
    }
    tasks
}

#[cfg(test)]
mod tests {

    #[test]
    fn length_warning_per_file() {
        let t = crate::targets::find(&crate::targets::builtin(), "4chan-tv").unwrap().clone();
        let task = Task { path: "/v/a.mkv".into(), clip: None, trim: Trim::Whole, target: t, size: Resolution::Auto, upscale: false, out_dir: "/o".into(), name: "a.webm".into(), bars: false, tracks: Default::default() };
        let w = length_warning(&task, 370.0).unwrap();
        assert!(w.starts_with("6:10, over 2:00 (4chan /tv/ allows 2:00"), "{w}");
        assert!(length_warning(&task, 100.0).is_none());
        // Only the first 90 s are converted: fine.
        assert!(length_warning(&Task { trim: Trim::First(90.0), ..task }, 370.0).is_none());
    }
    use super::*;
    use crate::targets::{builtin, find};

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hasami-batch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn touch(p: &Path) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"x").unwrap();
    }

    fn vars<'a>(name: &'a str, clip: &'a str) -> NameVars<'a> {
        NameVars { name, target: "discord-free", ext: "mp4", clip, n: 3 }
    }

    #[test]
    fn templates() {
        assert_eq!(render_name("{name}-{target}.{ext}", &vars("Beach day", "")), "Beach day-discord-free.mp4");
        assert_eq!(render_name("", &vars("a", "")), "a-discord-free.mp4");
        assert_eq!(render_name("{name}", &vars("a", "")), "a.mp4");
        assert_eq!(render_name("{n}_{name}.{ext}", &vars("a", "")), "3_a.mp4");
        assert_eq!(render_name("{name}-{clip}.{ext}", &vars("a", "Best bit")), "a-Best bit.mp4");
        // An empty clip leaves no dangling dash.
        assert_eq!(render_name("{name}-{clip}-{target}.{ext}", &vars("a", "")), "a-discord-free.mp4");
        assert_eq!(render_name("{name}-{clip}.{ext}", &vars("a", "")), "a.mp4");
        // Unknown keys stay; separators can't sneak in through a value or the template.
        assert_eq!(render_name("{name}-{date}.{ext}", &vars("a", "")), "a-{date}.mp4");
        assert_eq!(render_name("../{name}.{ext}", &vars("a/b", "")), "_a_b.mp4");
        assert_eq!(render_name("{name}.webm", &vars("a", "")), "a.webm.mp4");
        assert_eq!(render_name("{nope", &vars("a", "")), "{nope.mp4");
    }

    #[test]
    fn sizes_from_the_command_line() {
        assert_eq!(parse_size("Auto"), Some(Resolution::Auto));
        assert_eq!(parse_size("source"), Some(Resolution::Source));
        assert_eq!(parse_size("720p"), Some(Resolution::Short(720)));
        assert_eq!(parse_size("4K"), Some(Resolution::Short(2160)));
        assert_eq!(parse_size("1280w"), Some(Resolution::Width(1280)));
        assert_eq!(parse_size("big"), None);
    }

    #[test]
    fn names_never_collide() {
        let d = dir("names");
        touch(&d.join("a-discord-free.mp4"));
        let names = ["a-discord-free.mp4", "b.mp4", "B.mp4", "b.mp4", "a-discord-free.mp4"].map(String::from);
        assert_eq!(plan_names(&names, &d), ["a-discord-free (2).mp4", "b.mp4", "B (2).mp4", "b (3).mp4", "a-discord-free (3).mp4"]);
    }

    #[test]
    fn scans_folders_for_videos() {
        let d = dir("scan");
        for f in ["clip 10.mp4", "clip 2.MKV", "notes.txt", ".hidden.mp4", ".hasami-x-1.mp4.part", "out.gif", "song.mp3", "sub/deep.webm", "sub/.git/x.mp4", ".cache/y.mp4"] {
            touch(&d.join(f));
        }
        let flat = scan(std::slice::from_ref(&d), false);
        let names: Vec<String> = flat.files.iter().map(|p| p.strip_prefix(&d).unwrap().display().to_string()).collect();
        assert_eq!(names, ["clip 2.MKV", "clip 10.mp4"]);
        let deep = scan(std::slice::from_ref(&d), true);
        let names: Vec<String> = deep.files.iter().map(|p| p.strip_prefix(&d).unwrap().display().to_string()).collect();
        assert_eq!(names, ["clip 2.MKV", "clip 10.mp4", "sub/deep.webm"]);
        // Files named directly are taken as they are; twice is once; missing ones are counted.
        let picked = scan(&[d.join("notes.txt"), d.join("clip 2.MKV"), d.clone(), d.join("gone.mp4")], false);
        assert_eq!(picked.files.len(), 3);
        assert_eq!(picked.skipped, 1);
        let empty = dir("scan-empty");
        assert_eq!(scan(&[empty], true).skipped, 1);
    }

    #[test]
    fn plans_tasks_and_names() {
        let t = find(&builtin(), "4chan-wsg").unwrap().clone();
        let d = dir("plan");
        let files = [PathBuf::from("/v/a.mp4"), PathBuf::from("/v/b.mkv"), PathBuf::from("/w/a.mp4")];
        let mut c1 = Clip { id: 1, number: 1, source: 1, start: 1.0, end: 3.0, label: String::new(), speed: 1.0, mute: false, volume: 1.0, filters: Filters::default(), target: None, soundtrack: None };
        let mut c2 = c1.clone();
        c2.id = 2;
        c2.start = 5.0;
        c2.end = 9.0;
        c2.label = "The jump".into();
        c1.label = String::new();
        let clips = move |p: &Path| if p == Path::new("/v/b.mkv") { vec![c1.clone(), c2.clone()] } else { vec![] };
        let tasks = plan(&files, &clips, Trim::First(10.0), &t, Resolution::Auto, false, &d, DEFAULT_TEMPLATE);
        let names: Vec<&str> = tasks.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["a-4chan-wsg.webm", "b-4chan-wsg – clip 1.webm", "b-4chan-wsg – The jump.webm", "a-4chan-wsg (2).webm"]);
        assert!(tasks[0].clip.is_none() && tasks[1].clip.is_some());
        // Ranges: the first 10 s, or the whole of a shorter file, or the clip.
        assert_eq!(range_of(&tasks[0], 60.0), Some((0.0, 10.0)));
        assert_eq!(range_of(&tasks[0], 4.0), Some((0.0, 4.0)));
        assert_eq!(range_of(&tasks[2], 60.0), Some((5.0, 9.0)));
        assert_eq!(range_of(&tasks[2], 7.0), Some((5.0, 7.0)));
        assert_eq!(range_of(&tasks[2], 4.0), None);
        let whole = Task { trim: Trim::Whole, ..tasks[0].clone() };
        assert_eq!(range_of(&whole, 12.5), Some((0.0, 12.5)));
    }

    #[test]
    fn jobs_carry_the_size_and_refuse_sound_only_files() {
        let t = find(&builtin(), "discord-free").unwrap().clone();
        let task = Task { path: "/v/a.mp4".into(), clip: None, trim: Trim::Whole, target: t, size: Resolution::Short(720), upscale: false, out_dir: "/o".into(), name: "a.mp4".into(), bars: false, tracks: Default::default() };
        let info = MediaInfo { duration: 8.0, width: 1920, height: 1080, fps: 30.0, has_video: true, has_audio: false, ..Default::default() };
        let j = clip_job(&task, &info).unwrap();
        assert_eq!((j.start, j.end, j.filters.size, j.src_has_audio), (0.0, 8.0, Some(Resolution::Short(720)), false));
        let sound = MediaInfo { duration: 8.0, has_audio: true, ..Default::default() };
        assert!(clip_job(&task, &sound).unwrap_err().contains("No video"));
    }

    #[test]
    fn runner_cancels_waiting_items_and_reports_missing_files() {
        let events = Arc::new(Mutex::new(vec![]));
        let ev2 = events.clone();
        let tools = Tools { ffmpeg: "/nonexistent/ffmpeg".into(), ffprobe: "/nonexistent/ffprobe".into(), gifski: None };
        let r = Runner::new(tools, 1, move |id, e| ev2.lock().unwrap().push((id, e)));
        let t = find(&builtin(), "discord-free").unwrap().clone();
        let task = |p: &str| Task { path: p.into(), clip: None, trim: Trim::Whole, target: t.clone(), size: Resolution::Auto, upscale: false, out_dir: "/tmp".into(), name: "x.mp4".into(), bars: false, tracks: Default::default() };
        for i in 1..=5 {
            r.push(i, task(&format!("/nowhere/{i}.mp4")));
        }
        r.cancel(5);
        r.wait_idle();
        let ev = events.lock().unwrap();
        let ends: Vec<(u64, bool)> = ev.iter().filter(|(_, e)| e.is_terminal()).map(|(id, e)| (*id, matches!(e, ItemEvent::Cancelled))).collect();
        assert_eq!(ends.len(), 5, "{ev:?}");
        assert!(ends.contains(&(5, true)));
        assert!(ev.iter().any(|(_, e)| matches!(e, ItemEvent::Failed { message, .. } if message == "The file is gone")));
        assert!(r.is_idle());
    }
}
