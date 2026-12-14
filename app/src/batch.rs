//! Convert whole in the app: the "Convert whole…" sheet's files and choices, the queue, and
//! the glue to the core's batch runner (`hasami_core::batch`). Files come from the Library
//! (the picked sources) or from `hsm batch`. The runner's events land in the state through
//! `AppHandle::update_if`; the top bar's pill shows the queue and opens its sheet. Headless
//! runs convert at once, so scripts and scenes see the results.

use std::path::{Path, PathBuf};

use hasami_core::batch::{self, ItemEvent, Runner, Task, Trim};
use hasami_core::duration;
use hasami_core::jobs::{Output, Tools};
use hasami_core::probe::size_label;
use hasami_core::project::{Clip, Merge, Resolution};
use hasami_core::targets::Target;
use rune::TextEdit;

use crate::state::{Sheet, State, ToastKind};

#[derive(Clone, Debug, PartialEq)]
pub enum RowState {
    /// Added, not started.
    Ready,
    Waiting,
    Running,
    Done(Output),
    Failed { message: String, detail: String },
    Cancelled,
}

impl RowState {
    pub fn is_active(&self) -> bool {
        matches!(self, RowState::Waiting | RowState::Running)
    }
    pub fn is_finished(&self) -> bool {
        matches!(self, RowState::Done(_) | RowState::Failed { .. } | RowState::Cancelled)
    }
}

pub struct Row {
    pub id: u64,
    pub path: PathBuf,
    /// Set once queued: what exactly runs (kept for Retry).
    pub task: Option<Task>,
    pub state: RowState,
    pub step: String,
    pub frac: f32,
    pub eta: Option<f64>,
    /// From the probe: length, width, height.
    pub info: Option<(f64, u32, u32)>,
}

impl Row {
    /// What the row shows as its name: the planned output for queued rows, else the file.
    pub fn file_name(&self) -> String {
        self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }
    pub fn limit(&self) -> u64 {
        self.task.as_ref().map_or(0, |t| t.target.max_bytes)
    }
}

/// The trim rule as the sheet offers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Whole,
    First,
    /// The clips the project already has on that file (whole files for the others).
    Clips,
}

pub struct Batch {
    pub rows: Vec<Row>,
    /// The target id.
    pub target: String,
    /// The format picked for the target (`x264` for a 4chan MP4); `None` = the target's own.
    pub format: Option<String>,
    pub size: Resolution,
    pub part: Part,
    /// "First N s": N.
    pub first: TextEdit,
    pub template: TextEdit,
    pub recursive: bool,
    /// Find black bars in each file and crop them away.
    pub remove_bars: bool,
    /// The queue's own size limit in bytes (None: the target's), as typed, and its unit.
    pub limit: Option<u64>,
    pub limit_text: TextEdit,
    pub limit_mib: bool,
    /// Files at once (1–4).
    pub parallel: usize,
    /// Unset: the export folder from the settings.
    pub out_dir: Option<PathBuf>,
    runner: Option<Runner>,
    next_id: u64,
    /// Rows finished since the queue was last empty: the summary toast's numbers.
    run_done: usize,
    run_failed: usize,
    run_outputs: Vec<PathBuf>,
}

impl Batch {
    pub fn new(settings: &hasami_core::settings::Settings) -> Batch {
        let parallel = if settings.batch_parallel == 0 { batch::default_parallel() } else { settings.batch_parallel.clamp(1, 4) };
        Batch {
            rows: Vec::new(),
            target: hasami_core::targets::canonical(settings.default_target.as_deref().unwrap_or("web")).0.to_string(),
            format: None,
            size: Resolution::Auto,
            part: Part::Whole,
            first: TextEdit::new("10"),
            limit: None,
            limit_text: TextEdit::new(""),
            limit_mib: false,
            template: TextEdit::new(settings.batch_template.clone().unwrap_or_else(|| batch::DEFAULT_TEMPLATE.into())),
            recursive: settings.batch_recursive,
            remove_bars: settings.batch_remove_bars,
            parallel,
            out_dir: None,
            runner: None,
            next_id: 1,
            run_done: 0,
            run_failed: 0,
            run_outputs: Vec::new(),
        }
    }

    pub fn active(&self) -> usize {
        self.rows.iter().filter(|r| r.state.is_active()).count()
    }

    pub fn ready(&self) -> usize {
        self.rows.iter().filter(|r| r.state == RowState::Ready).count()
    }

    /// Progress of the rows queued in this run, 0–1: finished rows count whole.
    pub fn progress(&self) -> (usize, usize, f32) {
        let run: Vec<&Row> = self.rows.iter().filter(|r| r.task.is_some() && (r.state.is_active() || r.state.is_finished())).collect();
        let total = self.run_done + self.run_failed + self.active();
        let done = self.run_done + self.run_failed;
        let running: f32 = run.iter().filter(|r| r.state == RowState::Running).map(|r| r.frac).sum();
        let frac = if total == 0 { 0.0 } else { (done as f32 + running) / total as f32 };
        (done, total, frac)
    }

    /// Stops everything (the window is closing). Returns how many items were stopped.
    pub fn cancel_all(&self) -> usize {
        self.runner.as_ref().map_or(0, Runner::cancel_all)
    }

    pub fn all_finished(&self) -> bool {
        self.runner.as_ref().is_none_or(Runner::is_idle)
    }

    pub fn first_secs(&self) -> f64 {
        self.first.text.trim().trim_end_matches('s').trim().replace(',', ".").parse::<f64>().ok().filter(|v| v.is_finite() && *v > 0.0).unwrap_or(10.0)
    }
}

pub fn target(s: &State) -> Option<&Target> {
    s.x.targets.iter().find(|t| t.id == s.batch.target).or_else(|| s.x.targets.first())
}

/// The target the queue will really use: the chosen one in the format picked for it.
pub fn effective(s: &State) -> Option<Target> {
    target(s).map(|t| t.with_format_text(s.batch.format.as_deref()).with_archive(s.x.settings.archive).with_limit(s.batch.limit))
}

/// Picks the page's target; a format picked for another target does not carry over.
pub fn set_target(s: &mut State, id: String) {
    if s.batch.target != id {
        s.batch.format = None;
    }
    s.batch.target = id;
}

pub fn out_dir(s: &State) -> PathBuf {
    s.batch.out_dir.clone().unwrap_or_else(|| s.x.settings.out_dir())
}

/// "Convert whole…" (Ctrl+Shift+B): the picked sources (else the shown one) become the
/// sheet's files, and the sheet opens. Nothing starts until its Convert button.
pub fn convert_picked(s: &mut State) {
    let paths: Vec<PathBuf> = s.picked_sources().iter().filter_map(|id| s.doc.source(*id)).map(|x| x.path.clone()).collect();
    if paths.is_empty() {
        s.toast(ToastKind::Info, "Nothing to convert", "Add videos to the Library first, then pick the ones to convert.");
        return;
    }
    clear_ready(s);
    add_files(s, paths);
    s.sheet = Sheet::Convert;
}

/// The queue's sheet (the top bar's pill, Shift+Q).
pub fn open_queue(s: &mut State) {
    s.sheet = Sheet::Queue;
}

/// The Convert sheet's button: the files go to the queue, and its sheet shows them.
pub fn go(s: &mut State) {
    if !start(s).is_empty() {
        s.sheet = Sheet::Queue;
    }
}

/// The rows the queue shows: the ones sent to it (the sheet's files are not yet).
pub fn queued(s: &State) -> impl Iterator<Item = &Row> {
    s.batch.rows.iter().filter(|r| r.task.is_some())
}

/// "Open in the editor" on a queue row: the file opens in the workspace (it is in the
/// library already). The row stays in the queue.
pub fn open_in_editor(s: &mut State, id: u64) {
    let Some(r) = s.batch.rows.iter().find(|r| r.id == id) else { return };
    let path = r.path.clone();
    if !path.exists() {
        s.error_toast("The file is gone", crate::kit::home_short(&path));
        return;
    }
    s.sheet = Sheet::None;
    s.picked.clear();
    s.add_sources(&[path]);
}

/// The files the library doesn't have yet join it; the first becomes the shown one when
/// nothing is.
fn to_library(s: &mut State, files: &[PathBuf]) {
    let new: Vec<PathBuf> = files.iter().filter(|f| s.doc.source_by_path(f).is_none()).cloned().collect();
    if let Some(id) = s.library_add(&new)
        && s.cur.is_none()
    {
        s.set_current(id);
    }
}

/// Adds files as Ready rows (the sheet's files); a file already there is not added twice.
/// They land in the library too, as every loaded file does.
fn add_files(s: &mut State, files: Vec<PathBuf>) -> usize {
    to_library(s, &files);
    let mut n = 0;
    for f in files {
        if s.batch.rows.iter().any(|r| r.path == f && r.state == RowState::Ready) {
            continue;
        }
        let id = s.batch.next_id;
        s.batch.next_id += 1;
        s.batch.rows.push(Row { id, path: f, task: None, state: RowState::Ready, step: String::new(), frac: 0.0, eta: None, info: None });
        n += 1;
    }
    n
}

pub fn remove(s: &mut State, id: u64) {
    let Some(r) = s.batch.rows.iter().find(|r| r.id == id) else { return };
    match r.state {
        RowState::Running => return,
        RowState::Waiting => {
            if let Some(runner) = &s.batch.runner {
                runner.cancel(id);
            }
        }
        _ => {}
    }
    s.batch.rows.retain(|r| r.id != id);
}

pub fn clear_finished(s: &mut State) {
    s.batch.rows.retain(|r| !r.state.is_finished());
}

pub fn clear_ready(s: &mut State) {
    s.batch.rows.retain(|r| r.state != RowState::Ready);
}

pub fn cancel(s: &mut State, id: u64) {
    if let Some(runner) = &s.batch.runner {
        runner.cancel(id);
    }
    if let Some(r) = s.batch.rows.iter_mut().find(|r| r.id == id && r.state == RowState::Running) {
        r.step = "Cancelling…".into();
    }
}

pub fn cancel_everything(s: &mut State) {
    s.batch.cancel_all();
    for r in s.batch.rows.iter_mut().filter(|r| r.state == RowState::Running) {
        r.step = "Cancelling…".into();
    }
}

pub fn set_parallel(s: &mut State, n: usize) {
    s.batch.parallel = n.clamp(1, 4);
    if let Some(r) = &s.batch.runner {
        r.set_parallel(s.batch.parallel);
    }
    s.x.settings.batch_parallel = s.batch.parallel;
    s.save_settings();
}

pub fn toggle_recursive(s: &mut State) {
    s.batch.recursive = !s.batch.recursive;
    s.x.settings.batch_recursive = s.batch.recursive;
    s.save_settings();
}

pub fn toggle_bars(s: &mut State) {
    s.batch.remove_bars = !s.batch.remove_bars;
    s.x.settings.batch_remove_bars = s.batch.remove_bars;
    s.save_settings();
}

pub fn template_done(s: &mut State) {
    let t = s.batch.template.text.trim().to_string();
    s.x.settings.batch_template = (!t.is_empty() && t != batch::DEFAULT_TEMPLATE).then_some(t);
    s.save_settings();
}

/// A preview of the template on the first row (or a made-up name).
pub fn name_example(s: &State) -> String {
    let Some(t) = effective(s) else { return String::new() };
    let stem = s.batch.rows.first().and_then(|r| r.path.file_stem()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Beach day".into());
    let clip = if s.batch.part == Part::Clips { "clip 1" } else { "" };
    batch::render_name(&s.batch.template.text, &batch::NameVars { name: &stem, target: &t.id, ext: &t.container, clip, n: 1 })
}

/// The project's clips of a file, for the "Project clips" rule.
fn project_clips(s: &State, path: &Path) -> Vec<Clip> {
    let Some(src) = s.doc.source_by_path(path) else { return vec![] };
    s.doc.clips_of(src.id).into_iter().cloned().collect()
}

fn tools(s: &State) -> Option<Tools> {
    Some(Tools { ffmpeg: s.tools.ffmpeg.clone()?, ffprobe: s.tools.ffprobe.clone()?, gifski: s.tools.gifski.clone() })
}

/// The Ready files (or their clips) longer than the target takes, each its own file:
/// "beach.mp4 is 6:10, over 5:00 (+2 more)". Files not read yet are not judged.
pub fn length_warning(s: &State, t: &Target) -> Option<String> {
    let mut parts: Vec<(String, f64)> = vec![];
    for r in s.batch.rows.iter().filter(|r| r.state == RowState::Ready) {
        let clips = if s.batch.part == Part::Clips { project_clips(s, &r.path) } else { vec![] };
        if clips.is_empty() {
            let Some(len) = s.doc.source_by_path(&r.path).and_then(|x| x.info.as_ref()).map(|i| i.duration) else { continue };
            let first = s.batch.first_secs();
            let len = if s.batch.part == Part::First && first > 0.0 { len.min(first) } else { len };
            parts.push((r.file_name(), len));
        } else {
            parts.extend(clips.iter().map(|c| (format!("{} #{}", r.file_name(), c.number), c.out_len())));
        }
    }
    let lens: Vec<f64> = parts.iter().map(|p| p.1).collect();
    duration::check(t.max_duration, Merge::Separate, &lens, &Default::default(), 0.0).warning(|i| parts[i].0.clone())
}

/// Starts every Ready row with the sheet's choices. Returns the ids queued.
pub fn start(s: &mut State) -> Vec<u64> {
    let Some(tools) = tools(s) else {
        s.error_toast("ffmpeg isn't installed", "Install ffmpeg (with ffprobe), then start Hasami again.");
        return vec![];
    };
    let Some(target) = effective(s).and_then(|t| crate::export::usable(s, t)) else { return vec![] };
    let ready: Vec<PathBuf> = s.batch.rows.iter().filter(|r| r.state == RowState::Ready).map(|r| r.path.clone()).collect();
    if ready.is_empty() {
        s.toast(ToastKind::Info, "Nothing to convert", "Pick videos in the Library first.");
        return vec![];
    }
    let dir = out_dir(s);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        s.error_toast("The output folder can't be made", format!("{}: {e}", dir.display()));
        return vec![];
    }
    let trim = match s.batch.part {
        Part::First => Trim::First(s.batch.first_secs()),
        _ => Trim::Whole,
    };
    let use_clips = s.batch.part == Part::Clips;
    let clips = |p: &Path| if use_clips { project_clips(s, p) } else { vec![] };
    let mut tasks = batch::plan(&ready, &clips, trim, &target, s.batch.size, s.doc.upscale, &dir, &s.batch.template.text);
    for t in &mut tasks {
        t.bars = s.batch.remove_bars;
        if let Some(src) = s.doc.sources.iter().find(|x| x.path == t.path) {
            t.tracks = crate::tracks::ask_for(s, src);
        }
    }
    template_done(s);
    // The Ready rows become one row per task (a file with three clips: three rows).
    s.batch.rows.retain(|r| r.state != RowState::Ready);
    if s.batch.active() == 0 {
        s.batch.run_done = 0;
        s.batch.run_failed = 0;
        s.batch.run_outputs.clear();
    }
    let mut queued = vec![];
    for task in tasks {
        let id = s.batch.next_id;
        s.batch.next_id += 1;
        s.batch.rows.push(Row { id, path: task.path.clone(), task: Some(task), state: RowState::Waiting, step: "Waiting".into(), frac: 0.0, eta: None, info: None });
        queued.push(id);
    }
    hasami_core::log::info(format!("batch: {} item(s) → {} in {} ({} at once)", queued.len(), target.id, dir.display(), s.batch.parallel));
    run(s, tools, &queued);
    queued
}

/// Retry a failed or cancelled row: the same task again (a free name is taken at the end).
pub fn retry(s: &mut State, id: u64) {
    let Some(tools) = tools(s) else { return };
    let Some(r) = s.batch.rows.iter_mut().find(|r| r.id == id && matches!(r.state, RowState::Failed { .. } | RowState::Cancelled)) else { return };
    if r.task.is_none() {
        return;
    }
    if matches!(r.state, RowState::Failed { .. }) {
        s.batch.run_failed = s.batch.run_failed.saturating_sub(1);
    }
    let r = s.batch.rows.iter_mut().find(|r| r.id == id).unwrap();
    r.state = RowState::Waiting;
    r.step = "Waiting".into();
    r.frac = 0.0;
    r.eta = None;
    run(s, tools, &[id]);
}

/// Hands rows to the runner (made on first use).
fn run(s: &mut State, tools: Tools, ids: &[u64]) {
    let tasks: Vec<(u64, Task)> = ids.iter().filter_map(|id| s.batch.rows.iter().find(|r| r.id == *id).and_then(|r| Some((*id, r.task.clone()?)))).collect();
    if rune::is_headless() {
        // Scripts and scenes: convert now, then apply what happened in order.
        let (txc, rxc) = std::sync::mpsc::channel();
        let runner = Runner::new(tools, s.batch.parallel, move |id, ev| {
            let _ = txc.send((id, ev));
        });
        for (id, t) in tasks {
            runner.push(id, t);
        }
        runner.wait_idle();
        for (id, ev) in rxc.try_iter() {
            if let ItemEvent::Done(o) = &ev {
                println!("hasami: batch: {} ({} bytes)", o.path.display(), o.bytes);
            }
            if let ItemEvent::Failed { message, .. } = &ev {
                println!("hasami: batch failed: {message}");
            }
            event(s, id, ev);
        }
        return;
    }
    if s.batch.runner.is_none() {
        let Some(handle) = s.handle.clone() else { return };
        s.batch.runner = Some(Runner::new(tools, s.batch.parallel, move |id, ev| {
            handle.update_if(move |s: &mut State, tx| {
                tx.instant();
                event(s, id, ev)
            });
        }));
    }
    if let Some(r) = &s.batch.runner {
        for (id, t) in tasks {
            r.push(id, t);
        }
    }
}

/// One runner event. True when something visible changed.
pub fn event(s: &mut State, id: u64, ev: ItemEvent) -> bool {
    if let ItemEvent::Done(o) = &ev
        && s.batch.rows.iter().any(|r| r.id == id)
    {
        crate::export::warn_outputs(s, std::slice::from_ref(o));
    }
    let Some(r) = s.batch.rows.iter_mut().find(|r| r.id == id) else { return false };
    let terminal = ev.is_terminal();
    match ev {
        ItemEvent::Started => {
            r.state = RowState::Running;
            r.step = "Reading".into();
        }
        ItemEvent::Probed(i) => r.info = Some((i.duration, i.width, i.height)),
        ItemEvent::Step(step) => {
            if r.step == step {
                return false;
            }
            r.step = step;
        }
        ItemEvent::Progress { frac, eta } => {
            let same = (r.frac * 200.0) as i32 == (frac * 200.0) as i32 && r.eta.map(|e| e as i64) == eta.map(|e| e as i64);
            r.frac = frac;
            r.eta = eta;
            return !same;
        }
        ItemEvent::Done(o) => {
            r.frac = 1.0;
            r.step.clear();
            s.batch.run_done += 1;
            s.batch.run_outputs.push(o.path.clone());
            r.state = RowState::Done(o);
        }
        ItemEvent::Failed { message, detail } => {
            r.step.clear();
            s.batch.run_failed += 1;
            r.state = RowState::Failed { message, detail };
        }
        ItemEvent::Cancelled => {
            r.step.clear();
            r.state = RowState::Cancelled;
        }
    }
    if terminal && s.batch.active() == 0 && s.batch.run_done + s.batch.run_failed > 0 {
        summary(s);
    }
    true
}

/// The end of a run: one toast with the numbers and the files made, with Open folder. It stays
/// until dismissed; in the background the desktop is told too.
fn summary(s: &mut State) {
    let (done, failed) = (s.batch.run_done, s.batch.run_failed);
    let title = match (done, failed) {
        (d, 0) => format!("Batch done · {d} file{}", if d == 1 { "" } else { "s" }),
        (0, f) => format!("Batch failed · {f} file{}", if f == 1 { "" } else { "s" }),
        (d, f) => format!("Batch done · {d} converted, {f} failed"),
    };
    let mut files = std::mem::take(&mut s.batch.run_outputs);
    // Listed by name, not by which finished first.
    files.sort();
    let bytes: u64 = s.batch.rows.iter().filter_map(|r| if let RowState::Done(o) = &r.state { files.contains(&o.path).then_some(o.bytes) } else { None }).sum();
    let folder = if files.is_empty() { out_dir(s) } else { crate::export::common_folder(&files) };
    let mut detail = format!("{} in {}", size_label(bytes), crate::kit::home_short(&folder));
    if failed > 0 {
        detail.push_str(". The queue (Shift+Q) says why and can retry.");
    }
    let body = if files.is_empty() { "See the queue.".to_string() } else { crate::export::listed(&files, 4).join("\n") };
    match (failed, files.as_slice()) {
        (_, []) => {
            s.toast(ToastKind::Error, title.clone(), detail);
        }
        (0, [one]) => s.toast_file(title.clone(), detail, one.clone()),
        _ => s.toast_files(if failed > 0 { ToastKind::Warn } else { ToastKind::Ok }, title.clone(), detail, files.clone(), false),
    }
    crate::export::finished(s, title, body, files);
    s.batch.run_done = 0;
    s.batch.run_failed = 0;
}

pub fn pick_folder(tx: &mut rune::Tx) {
    let options = rune::FileDialogOptions { title: "Where the converted files go".into(), ..Default::default() };
    tx.open_folder(options, |s: &mut State, result, tx| {
        tx.instant();
        match result {
            Ok(Some(dir)) => s.batch.out_dir = Some(dir),
            Ok(None) => {}
            Err(e) => s.error_toast("No folder dialog", e.to_string()),
        }
    });
}

/// `hsm batch` through the window: queue these files with these choices (the sheet keeps its
/// own), and return the ids. The files were found by `hsm`; nothing here searches folders.
pub fn from_ctl(s: &mut State, a: &hasami_ctl::BatchArgs) -> Result<Vec<u64>, String> {
    let Some(target) = hasami_core::targets::find(&s.x.targets, &a.target).cloned() else {
        return Err(format!("no target named {} (see `hsm targets`)", a.target));
    };
    let target = match &a.format {
        Some(f) => target.with_format(target.find_format(f).ok_or_else(|| format!("{} has no format {f} (see `hsm targets`)", target.id))?),
        None => target,
    };
    let target = crate::export::usable(s, target).ok_or("this ffmpeg has no encoder for that format")?;
    let limit = match &a.limit {
        Some(l) => hasami_core::targets::parse_limit(l, false)?,
        None => None,
    };
    let target = target.with_limit(limit);
    let size = match &a.size {
        Some(z) => batch::parse_size(z).ok_or_else(|| format!("not a size: {z} (auto, source, 720p, 1280w, 720h)"))?,
        None => Resolution::Auto,
    };
    let files: Vec<PathBuf> = a.items.iter().map(PathBuf::from).filter(|p| p.is_absolute() && p.is_file()).collect();
    if files.is_empty() {
        return Err("no video files found".into());
    }
    let tools = tools(s).ok_or("ffmpeg isn't installed")?;
    to_library(s, &files);
    let dir = a.out.as_ref().map(PathBuf::from).unwrap_or_else(|| out_dir(s));
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if let Some(n) = a.parallel {
        set_parallel(s, n);
    }
    let trim = a.first.filter(|f| *f > 0.0).map_or(Trim::Whole, Trim::First);
    let template = a.template.clone().unwrap_or_else(|| s.batch.template.text.clone());
    let mut tasks = batch::plan(&files, &|_| vec![], trim, &target, size, false, &dir, &template);
    let subs = hasami_core::tracks::SubAsk::parse(a.subs.as_deref().unwrap_or("auto")).unwrap_or_default();
    for t in &mut tasks {
        t.bars = a.bars;
        let src = s.doc.sources.iter().find(|x| x.path == t.path);
        t.tracks = match (src, &subs) {
            // Auto: the file's choices as the Library has them.
            (Some(src), hasami_core::tracks::SubAsk::Auto) => crate::tracks::ask_for(s, src),
            (Some(src), _) => hasami_core::tracks::TrackAsk { subs: subs.clone(), ..crate::tracks::ask_for(s, src) },
            (None, _) => hasami_core::tracks::TrackAsk { subs: subs.clone(), style: s.doc.sub_style, ..Default::default() },
        };
    }
    if s.batch.active() == 0 {
        s.batch.run_done = 0;
        s.batch.run_failed = 0;
        s.batch.run_outputs.clear();
    }
    let mut ids = vec![];
    for task in tasks {
        let id = s.batch.next_id;
        s.batch.next_id += 1;
        s.batch.rows.push(Row { id, path: task.path.clone(), task: Some(task), state: RowState::Waiting, step: "Waiting".into(), frac: 0.0, eta: None, info: None });
        ids.push(id);
    }
    hasami_core::log::info(format!("hsm batch: {} item(s) → {} in {}", ids.len(), target.id, dir.display()));
    run(s, tools, &ids);
    Ok(ids)
}

/// How the items `ids` are doing, for `hsm batch`.
pub fn status(s: &State, ids: &[u64]) -> Vec<hasami_ctl::ItemStatus> {
    ids.iter()
        .filter_map(|id| s.batch.rows.iter().find(|r| r.id == *id))
        .map(|r| {
            let (state, detail) = match &r.state {
                RowState::Ready => ("waiting", String::new()),
                RowState::Waiting => ("waiting", String::new()),
                RowState::Running => ("running", r.step.clone()),
                RowState::Done(o) => ("done", o.path.display().to_string()),
                RowState::Failed { message, .. } => ("failed", message.clone()),
                RowState::Cancelled => ("cancelled", String::new()),
            };
            let bytes = if let RowState::Done(o) = &r.state { o.bytes } else { 0 };
            let warning = match (&r.task, r.info) {
                (Some(t), Some((dur, _, _))) => batch::length_warning(t, dur).unwrap_or_default(),
                _ => String::new(),
            };
            hasami_ctl::ItemStatus { id: r.id, file: r.path.display().to_string(), state: state.into(), frac: r.frac, detail, bytes, limit: r.limit(), warning }
        })
        .collect()
}

pub mod scenes {
    use super::*;

    fn rows(s: &mut State) {
        let t = target(s).cloned().unwrap();
        let mk = |name: &str| Task { path: PathBuf::from(format!("/demo/Videos/Trip/{name}")), clip: None, trim: Trim::Whole, target: t.clone(), size: Resolution::Auto, upscale: false, out_dir: PathBuf::from("/demo/Videos/Hasami"), name: String::new(), bars: false, tracks: Default::default() };
        let out = |name: &str, bytes: u64, w: u32, h: u32, d: f64| Output { path: PathBuf::from(format!("/demo/Videos/Hasami/{name}")), bytes, duration: d, width: w, height: h, warning: None };
        type Fake<'a> = (&'a str, RowState, &'a str, f32, Option<(f64, u32, u32)>);
        let list: Vec<Fake> = vec![
            ("Harbour at dawn.mp4", RowState::Done(out("Harbour at dawn-discord-free.mp4", 8_412_000, 1280, 720, 24.0)), "", 1.0, Some((24.0, 1920, 1080))),
            ("Phone - market.mov", RowState::Done(out("Phone - market-discord-free.mp4", 9_730_000, 720, 1280, 41.5)), "", 1.0, Some((41.5, 1080, 1920))),
            ("Drone over the ridge.mkv", RowState::Running, "Encoding · pass 2", 0.62, Some((58.0, 3840, 2160))),
            ("Night street.webm", RowState::Running, "Encoding · attempt 2 · 9% too large", 0.31, Some((95.0, 1920, 1080))),
            ("Kids on the beach.mp4", RowState::Waiting, "Waiting", 0.0, None),
            ("Old camcorder.avi", RowState::Failed { message: "Unreadable: invalid data found when processing input".into(), detail: String::new() }, "", 0.0, None),
            ("Sunset timelapse.mov", RowState::Cancelled, "", 0.0, Some((12.0, 1920, 1080))),
        ];
        for (name, st, step, frac, info) in list {
            let id = s.batch.next_id;
            s.batch.next_id += 1;
            let task = mk(name);
            s.batch.rows.push(Row { id, path: task.path.clone(), task: Some(task), state: st, step: step.into(), frac, eta: if frac > 0.0 && frac < 1.0 { Some(14.0) } else { None }, info });
        }
        s.batch.run_done = 2;
        s.batch.run_failed = 1;
        s.batch.out_dir = Some(PathBuf::from("/demo/Videos/Hasami"));
    }

    /// The Library with every source picked, and the Convert whole sheet over it.
    pub fn sheet(s: &mut State) {
        let ids = crate::scenes::multi(s);
        if let (Some(a), Some(b)) = (ids.first(), ids.last()) {
            s.pick_run(*a, *b);
        }
        s.select(None);
        s.overview = true;
        s.batch.out_dir = Some(PathBuf::from("/demo/Videos/Hasami"));
        convert_picked(s);
    }

    /// The sheet with First seconds and black bars on.
    pub fn first(s: &mut State) {
        sheet(s);
        s.batch.part = Part::First;
        s.batch.target = "4chan-wsg".into();
        s.batch.remove_bars = true;
    }

    /// One of the picked files is longer than the board takes.
    pub fn too_long(s: &mut State) {
        sheet(s);
        s.batch.target = "4chan-gif".into();
        let path = s.batch.rows.first().map(|r| r.path.clone());
        if let Some(i) = s.doc.sources.iter_mut().find(|x| Some(&x.path) == path.as_ref()).and_then(|x| x.info.as_mut()) {
            i.duration = 370.0;
        }
    }

    /// The queue running, seen from the editor: the top bar's pill.
    pub fn pill(s: &mut State) {
        crate::scenes::clips(s);
        rows(s);
    }

    /// The queue's sheet while it runs.
    pub fn running(s: &mut State) {
        pill(s);
        open_queue(s);
    }

    /// The queue's sheet with nothing in it.
    pub fn empty(s: &mut State) {
        crate::scenes::clips(s);
        s.batch.out_dir = Some(PathBuf::from("/demo/Videos/Hasami"));
        open_queue(s);
    }

    /// Everything finished: the pill says so and still opens the queue.
    pub fn done(s: &mut State) {
        pill(s);
        for r in s.batch.rows.iter_mut().filter(|r| r.state.is_active()) {
            r.state = RowState::Cancelled;
            r.step.clear();
        }
    }

    /// A 4chan board picked, with the old VP8 format showing its caution.
    pub fn fourchan(s: &mut State) {
        sheet(s);
        s.batch.target = "4chan-tv".into();
        s.batch.format = Some("vp8".into());
    }

    /// The Archive target.
    pub fn archive(s: &mut State) {
        sheet(s);
        s.batch.target = "archive-hevc".into();
        s.x.settings.archive = hasami_core::targets::ArchiveOpts { level: hasami_core::targets::ArchiveLevel::VeryHigh, ..Default::default() };
    }

    /// One source: the sheet converts just the shown file.
    pub fn single(s: &mut State) {
        crate::scenes::clips(s);
        s.batch.out_dir = Some(PathBuf::from("/demo/Videos/Hasami"));
        convert_picked(s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::Live2;
    use std::sync::Arc;

    fn state() -> State {
        let mut s = State::new(rune::NativeSurface::new(), Arc::new(Live2::new()));
        s.tools.ffmpeg = Some("/nonexistent/ffmpeg".into());
        s.tools.ffprobe = Some("/nonexistent/ffprobe".into());
        s
    }

    fn files(n: usize) -> (PathBuf, Vec<String>) {
        let dir = std::env::temp_dir().join(format!("hasami-batch-app-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let items = (0..n)
            .map(|i| {
                let p = dir.join(format!("clip {i}.mp4"));
                std::fs::write(&p, b"x").unwrap();
                p.display().to_string()
            })
            .collect();
        (dir, items)
    }

    #[test]
    fn hsm_batch_queues_its_files_and_reports_them() {
        let mut s = state();
        let (dir, items) = files(3);
        // A Ready row in the sheet stays for the user.
        s.batch.rows.push(Row { id: 99, path: "/elsewhere/kept.mp4".into(), task: None, state: RowState::Ready, step: String::new(), frac: 0.0, eta: None, info: None });
        s.batch.next_id = 100;
        let out = dir.join("out");
        let a = hasami_ctl::BatchArgs { items: items.clone(), target: "4chan-wsg".into(), size: Some("480p".into()), out: Some(out.display().to_string()), parallel: Some(2), first: Some(5.0), template: None, format: Some("mp4".into()), bars: false, subs: None, limit: None };
        let ids = from_ctl(&mut s, &a).unwrap();
        assert_eq!(ids.len(), 3);
        let names: Vec<String> = s.batch.rows.iter().filter_map(|r| r.task.as_ref()).map(|t| t.name.clone()).collect();
        // The MP4 format of a 4chan target: H.264, the same limits, .mp4 names.
        assert_eq!(names, ["clip 0-4chan-wsg.mp4", "clip 1-4chan-wsg.mp4", "clip 2-4chan-wsg.mp4"]);
        let t = s.batch.rows[1].task.as_ref().unwrap();
        assert_eq!((t.target.encoder, t.target.container.as_str(), t.target.max_bytes), (hasami_core::targets::Encoder::X264, "mp4", 6 << 20));
        let t = s.batch.rows[1].task.as_ref().unwrap();
        assert_eq!((t.size, t.trim, t.out_dir.clone()), (Resolution::Short(480), Trim::First(5.0), out));
        assert_eq!(s.batch.parallel, 2);
        assert!(s.batch.rows.iter().any(|r| r.id == 99 && r.state == RowState::Ready));
        // No window here, so nothing runs: the items wait.
        let st = status(&s, &ids);
        assert_eq!(st.len(), 3);
        assert!(st.iter().all(|i| i.state == "waiting" && i.limit == 6 * 1024 * 1024));
        // Bad requests say why.
        let bad = hasami_ctl::BatchArgs { target: "nope".into(), ..a.clone() };
        assert!(from_ctl(&mut s, &bad).unwrap_err().contains("no target"));
        let bad = hasami_ctl::BatchArgs { format: Some("gif".into()), ..a.clone() };
        assert!(from_ctl(&mut s, &bad).unwrap_err().contains("no format"));
        let bad = hasami_ctl::BatchArgs { size: Some("huge".into()), ..a.clone() };
        assert!(from_ctl(&mut s, &bad).unwrap_err().contains("not a size"));
        let bad = hasami_ctl::BatchArgs { items: vec!["relative.mp4".into()], ..a };
        assert!(from_ctl(&mut s, &bad).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rows_follow_the_runner_and_end_in_one_summary() {
        let mut s = state();
        let (dir, items) = files(2);
        let paths: Vec<PathBuf> = items.iter().map(PathBuf::from).collect();
        add_files(&mut s, paths.clone());
        assert_eq!(s.batch.ready(), 2);
        // Twice the same files: no duplicate rows.
        add_files(&mut s, paths);
        assert_eq!(s.batch.ready(), 2);
        s.batch.out_dir = Some(dir.join("out"));
        let ids = start(&mut s);
        assert_eq!(ids.len(), 2);
        assert_eq!(s.batch.active(), 2);
        let out = |p: &str| Output { path: dir.join(p), bytes: 1000, duration: 2.0, width: 640, height: 360, warning: None };
        assert!(event(&mut s, ids[0], ItemEvent::Started));
        assert!(event(&mut s, ids[0], ItemEvent::Progress { frac: 0.5, eta: Some(3.0) }));
        // The same progress again changes nothing visible.
        assert!(!event(&mut s, ids[0], ItemEvent::Progress { frac: 0.501, eta: Some(3.2) }));
        event(&mut s, ids[0], ItemEvent::Done(out("a.mp4")));
        assert!(s.toasts.is_empty());
        event(&mut s, ids[1], ItemEvent::Failed { message: "Unreadable".into(), detail: String::new() });
        assert_eq!(s.toasts.len(), 1);
        assert!(s.toasts[0].title.contains("1 converted, 1 failed"), "{}", s.toasts[0].title);
        // Retry puts the failed one back in the queue.
        retry(&mut s, ids[1]);
        assert_eq!(s.batch.rows.iter().find(|r| r.id == ids[1]).unwrap().state, RowState::Waiting);
        clear_finished(&mut s);
        assert_eq!(s.batch.rows.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn convert_whole_takes_the_picked_sources_and_the_queue_shows_them() {
        let mut s = state();
        // Its own folder: the other tests remove theirs when they end.
        let (dir, _) = files(5);
        // Nothing in the library: nothing to convert, no sheet.
        convert_picked(&mut s);
        assert_eq!((s.sheet, s.batch.rows.len()), (Sheet::None, 0));
        // Files land in the library; several stay there to be picked, the first shown.
        let paths: Vec<PathBuf> = (0..4).map(|i| dir.join(format!("clip {i}.mp4"))).collect();
        s.add_paths(&paths);
        assert_eq!((s.doc.sources.len(), s.shows_overview()), (4, true));
        assert_eq!(s.cur, Some(s.doc.sources[0].id));
        // No pick: the shown file alone.
        convert_picked(&mut s);
        assert_eq!((s.sheet, s.batch.ready()), (Sheet::Convert, 1));
        // Three picked: the sheet's files are those three (the last pick replaces them).
        let ids: Vec<u64> = s.doc.sources.iter().map(|x| x.id).collect();
        s.pick_run(ids[1], ids[3]);
        convert_picked(&mut s);
        assert_eq!(s.batch.ready(), 3);
        assert_eq!(queued(&s).count(), 0);
        assert_eq!(s.doc.sources.len(), 4);
        // Convert: they go to the queue, and its sheet shows.
        s.batch.out_dir = Some(dir.join("out"));
        go(&mut s);
        assert_eq!((s.sheet, s.batch.ready(), queued(&s).count(), s.batch.active()), (Sheet::Queue, 0, 3, 3));
        // "Open in the editor" on a row: the workspace shows that file; the row stays.
        let id = queued(&s).nth(1).unwrap().id;
        open_in_editor(&mut s, id);
        assert_eq!((s.sheet, s.shows_overview(), queued(&s).count()), (Sheet::None, false, 3));
        assert_eq!(s.cur, Some(ids[2]));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
