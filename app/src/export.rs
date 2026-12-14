//! Export glue: the project's clips become `hasami_core::jobs` exports, whose events land in
//! the state as queue rows, progress and toasts. Also the small "do something with a file"
//! helpers (reveal, open, copy to the clipboard).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use hasami_core::duration;
use hasami_core::encode::{self, ClipJob};
use hasami_core::jobs::{self, ExportSpec, JobEvent, JobHandle, Output};
use hasami_core::probe::size_label;
use hasami_core::grid::GridSpec;
use hasami_core::project::{Clip, Merge, Soundtrack};
use hasami_core::sequence::Joins;
use hasami_core::settings::{OnExists, Settings};
use hasami_core::targets::{self, Estimate, Target};
use rune::Tx;

use crate::state::{Sheet, State, ToastKind};

#[derive(Clone, Debug, PartialEq)]
pub enum JobState {
    /// Started after the part of the same export before it (another preset) ends.
    Waiting,
    Running,
    Done,
    Failed(String),
}

pub struct Job {
    pub id: u64,
    /// What is being exported, for `hsm status`.
    pub name: String,
    pub target: String,
    pub step: String,
    pub frac: f32,
    pub eta: Option<f64>,
    pub handle: Option<JobHandle>,
    pub state: JobState,
    /// What was asked for, to know the same export when Export is pressed again.
    pub recipe: Recipe,
    /// The clips being made (in order) and the file names aimed at, one per output.
    pub clips: Vec<u64>,
    pub names: Vec<String>,
    /// The output being made now (0-based).
    pub at: usize,
    /// Asked to stop: no longer counts as exporting anything.
    pub cancelling: bool,
    /// Stopped because a new export took its place: no "cancelled" message.
    pub replaced: bool,
    /// A single Export action can queue one job per preset. They run in order.
    /// Cancelling any one of them stops the entire run.
    pub run: u64,
    /// A waiting part: what it will export.
    pub waiting: Option<Box<ExportSpec>>,
}

impl Job {
    /// Still making something (not finished, not asked to stop).
    pub fn live(&self) -> bool {
        matches!(self.state, JobState::Running | JobState::Waiting) && !self.cancelling
    }

    /// The clips not written yet, each with whether it is being encoded right now. A sequence
    /// or a grid is one file: all of its clips at once.
    pub fn pending(&self) -> Vec<(u64, bool)> {
        if self.state == JobState::Waiting {
            return self.clips.iter().map(|c| (*c, false)).collect();
        }
        if self.recipe.merge != Merge::Separate {
            return self.clips.iter().map(|c| (*c, true)).collect();
        }
        self.clips.iter().enumerate().skip(self.at).map(|(i, c)| (*c, i == self.at)).collect()
    }
}

/// An export as it was asked for: the clips, how they are put together and where they go.
#[derive(Clone, Debug, PartialEq)]
pub struct Recipe {
    pub merge: Merge,
    pub target: Target,
    /// A sequence's transitions and size match (cuts for anything else).
    pub joins: Joins,
    pub grid: Option<GridSpec>,
    pub out_dir: PathBuf,
    pub name_by_time: bool,
    pub clips: Vec<(u64, ClipJob)>,
    /// The soundtrack under a sequence or a grid.
    pub soundtrack: Option<Soundtrack>,
}

impl Recipe {
    pub fn ids(&self) -> Vec<u64> {
        self.clips.iter().map(|c| c.0).collect()
    }
}

/// How an export about to start relates to the ones running.
#[derive(Clone, Debug, PartialEq)]
pub enum Clash {
    /// Nothing running makes any of these clips.
    Free,
    /// Every clip is already being made exactly like this: nothing to do.
    Already,
    /// Some clips are being made exactly like this: only the others are left to do.
    Part(Vec<u64>),
    /// Running exports (these jobs) make some of the other clips differently: another format
    /// or target, or the clips have changed. `rest` are the clips not covered exactly.
    Differs { jobs: Vec<u64>, rest: Vec<u64> },
}

/// Compares `r` with the running exports.
pub fn clash<'a>(running: impl Iterator<Item = &'a Job>, r: &Recipe) -> Clash {
    let mut covered: HashSet<u64> = HashSet::new();
    let mut other: Vec<(u64, Vec<u64>)> = Vec::new();
    for j in running.filter(|j| j.live()) {
        let o = &j.recipe;
        if o.merge == Merge::Separate && r.merge == Merge::Separate {
            // File by file: each clip is its own export.
            let same_output = o.target == r.target && o.out_dir == r.out_dir && o.name_by_time == r.name_by_time;
            let mut differ = Vec::new();
            for (id, c) in &r.clips {
                match o.clips.iter().find(|x| x.0 == *id) {
                    Some((_, was)) if same_output && was == c => {
                        covered.insert(*id);
                    }
                    Some(_) => differ.push(*id),
                    None => {}
                }
            }
            if !differ.is_empty() {
                other.push((j.id, differ));
            }
        } else {
            // One file of several clips: the same clips make "the same export".
            let (a, b): (HashSet<u64>, HashSet<u64>) = (o.ids().into_iter().collect(), r.ids().into_iter().collect());
            if a != b {
                continue;
            }
            if o == r {
                covered.extend(b);
            } else {
                other.push((j.id, r.ids()));
            }
        }
    }
    let rest: Vec<u64> = r.ids().into_iter().filter(|i| !covered.contains(i)).collect();
    if rest.is_empty() {
        return Clash::Already;
    }
    let jobs: Vec<u64> = other.iter().filter(|(_, ids)| ids.iter().any(|i| rest.contains(i))).map(|(j, _)| *j).collect();
    if !jobs.is_empty() {
        Clash::Differs { jobs, rest }
    } else if !covered.is_empty() {
        Clash::Part(rest)
    } else {
        Clash::Free
    }
}

/// An export ready to start.
#[derive(Clone, Debug)]
pub struct Plan {
    pub recipe: Recipe,
    pub spec: ExportSpec,
    /// The clips of `spec`, in order.
    pub clips: Vec<u64>,
    pub name: String,
    /// Running jobs it takes the place of: stopped when it starts.
    pub replaces: Vec<u64>,
}

impl Plan {
    /// Leaves only the clips in `ids` (separate files only: a sequence is all or nothing). The
    /// files keep the names they had in the whole export.
    fn keep(&mut self, ids: &[u64]) {
        if self.recipe.merge != Merge::Separate {
            return;
        }
        let on: Vec<bool> = self.clips.iter().map(|c| ids.contains(c)).collect();
        let mut i = on.iter();
        self.spec.clips.retain(|_| *i.next().unwrap_or(&false));
        let mut i = on.iter();
        self.spec.names.retain(|_| *i.next().unwrap_or(&false));
        let mut i = on.iter();
        self.clips.retain(|_| *i.next().unwrap_or(&false));
    }
}

/// A question about an export, shown in its own small sheet.
#[derive(Clone, Debug)]
pub enum Question {
    /// Running exports make these clips differently.
    Running { plans: Vec<Plan>, jobs: Vec<u64> },
    /// These files are there already.
    Exists { plans: Vec<Plan>, files: Vec<String> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Stop the running export of these clips and start the new one.
    Restart,
    /// Keep the running one and make the new one as well.
    Also,
    /// Keep the existing files; the new ones get a number.
    Number,
    Overwrite,
}

/// The file names of an export, settled against what is there.
#[derive(Debug, PartialEq)]
pub struct Settled {
    pub names: Vec<String>,
    /// Which of `names` are files that exist and may be asked about.
    pub existing: Vec<usize>,
}

/// A name that a running export will write (`reserved`) or that is one of the project's own
/// videos (`source`) is never aimed at: it gets a number at once. Other existing files are
/// listed, for the "If the file exists" choice.
pub fn settle(names: &[String], reserved: &HashSet<String>, exists: impl Fn(&str) -> bool, source: impl Fn(&str) -> bool) -> Settled {
    let mut out: Vec<String> = Vec::new();
    let mut existing = Vec::new();
    for (i, n) in names.iter().enumerate() {
        let there = exists(n);
        if reserved.contains(n) || (there && source(n)) {
            let free = encode::numbered_names(n).find(|c| !reserved.contains(c) && !exists(c) && !out.contains(c) && !names.contains(c)).expect("a free name");
            out.push(free);
            continue;
        }
        if there {
            existing.push(i);
        }
        out.push(n.clone());
    }
    Settled { names: out, existing }
}

/// The names with a number for each existing one.
pub fn numbered(s: &Settled, reserved: &HashSet<String>, exists: impl Fn(&str) -> bool) -> Vec<String> {
    let mut out = s.names.clone();
    for &i in &s.existing {
        out[i] = encode::numbered_names(&s.names[i]).find(|c| !reserved.contains(c) && !exists(c) && !out.contains(c)).expect("a free name");
    }
    out
}

pub struct Exports {
    pub targets: Vec<Target>,
    /// Index into `targets`.
    pub target: usize,
    /// The sheet's group filter: 0 all, then `targets::GROUPS` from 1 (share, 4chan, small,
    /// keep, animated).
    pub group: usize,
    pub settings: Settings,
    pub jobs: Vec<Job>,
    next_job: u64,
    /// The format rows show the rarely-right formats too (VP8…).
    pub more_formats: bool,
    /// The Archive levels' "More" is open (Max / placebo).
    pub more_levels: bool,
    /// The Export sheet's Options (size, max size, scale up) are open.
    pub options_open: bool,
    /// The Archive switches (Animation, black bars, HDR, two passes) are shown.
    pub archive_open: bool,
    /// The 4chan board limits in use: the day they were fetched, or why the built-in ones are.
    pub limits: LimitsState,
    /// The encoders this ffmpeg has; `None` until it was asked (then everything is offered).
    pub caps: Option<targets::EncoderSet>,
    /// The question the export sheet's follow-up is asking.
    pub question: Option<Question>,
    /// Exports made of several parts (one per preset): files written so far and in all,
    /// and what they wrote, announced once when the last part ends.
    pub runs: HashMap<u64, Run>,
    next_run: u64,
}

/// One press of Export whose clips go to several presets.
#[derive(Debug, Default)]
pub struct Run {
    /// Files of parts that ended.
    pub done: usize,
    pub outputs: Vec<Output>,
    /// The target of the last part that wrote something (the toast names its limit).
    pub target: String,
}

/// Where the 4chan targets' limits come from right now.
#[derive(Clone, Debug, PartialEq)]
pub enum LimitsState {
    /// The values built into Hasami (nothing was ever fetched).
    Builtin,
    /// 4chan's own list, fetched that day ("2026-12-04").
    Live(String),
    /// Being fetched now.
    Checking,
    /// The fetch did not work: the reason; the values in use are the last known.
    Failed(String),
}

impl Exports {
    pub fn new() -> Exports {
        let headless = crate::state::no_user_files();
        let targets = if headless { targets::builtin() } else { targets::load(&hasami_core::paths::config_dir()) };
        let limits = match (!headless).then(|| hasami_core::fourchan::load_cache(&hasami_core::fourchan::cache_path())).flatten() {
            Some(l) => LimitsState::Live(l.date()),
            None => LimitsState::Builtin,
        };
        // Scenes and tests start with the tips off, so only the tip scenes show one.
        let settings = if headless { Settings { tips_off: true, ..Settings::default() } } else { Settings::load() };
        let target = targets.iter().position(|t| t.id == "web").unwrap_or(0);
        Exports { targets, target, group: 0, settings, jobs: Vec::new(), next_job: 1, more_formats: false, more_levels: false, options_open: false, archive_open: false, limits, caps: None, question: None, runs: HashMap::new(), next_run: 1 }
    }

    pub fn pick_target(&mut self, id: &str) {
        let id = targets::canonical(id).0;
        if let Some(i) = self.targets.iter().position(|t| t.id == id) {
            self.target = i;
        }
    }

    pub fn current(&self) -> Option<&Target> {
        self.targets.get(self.target)
    }

    /// The Export button while clips export: `Exporting… 3/11`, or a percentage for one file.
    pub fn progress_label(&self) -> Option<String> {
        let live: Vec<&Job> = self.jobs.iter().filter(|j| j.live()).collect();
        let first = live.iter().find(|j| j.state == JobState::Running).or(live.first())?;
        // A run of several parts counts all of its files, the ended parts' too.
        let mut runs: Vec<u64> = live.iter().map(|j| j.run).collect();
        runs.dedup();
        let ended: usize = runs.iter().filter_map(|r| self.runs.get(r)).map(|r| r.done).sum();
        let files: usize = live.iter().map(|j| j.names.len()).sum::<usize>() + ended;
        match files {
            0 | 1 => Some(format!("Exporting… {:.0}%", first.frac * 100.0)),
            _ => {
                let done: usize = live.iter().map(|j| j.at).sum::<usize>() + ended;
                Some(format!("Exporting… {}/{files}", (done + 1).min(files)))
            }
        }
    }

    /// The clips being exported, each with whether it is being encoded now.
    pub fn exporting(&self) -> HashMap<u64, bool> {
        let mut out = HashMap::new();
        for j in self.jobs.iter().filter(|j| j.live()) {
            for (id, now) in j.pending() {
                *out.entry(id).or_insert(false) |= now;
            }
        }
        out
    }

    pub fn running(&self) -> impl Iterator<Item = &Job> {
        self.jobs.iter().filter(|j| j.state == JobState::Running)
    }

    /// Asks every running export to stop. Returns how many there were.
    pub fn cancel_all(&mut self) -> usize {
        self.jobs.retain(|j| j.state != JobState::Waiting);
        let live: Vec<&JobHandle> = self.jobs.iter().filter_map(|j| j.handle.as_ref()).collect();
        for h in &live {
            h.cancel();
        }
        live.len()
    }

    pub fn all_finished(&self) -> bool {
        self.jobs.iter().filter_map(|j| j.handle.as_ref()).all(JobHandle::is_finished)
    }
}

/// The target the export will really use: the chosen one in the format picked for it.
pub fn effective(s: &State) -> Option<Target> {
    s.x.current().map(|t| t.with_format_text(s.doc.format.as_deref()).with_archive(s.x.settings.archive).with_limit(s.doc.size_limit))
}

/// Asks ffmpeg which encoders it has (and tries the hardware ones), once. In a window this
/// runs on a thread at start; headless runs ask when an export first needs to know.
pub fn detect_encoders(s: &mut State) {
    let Some(ffmpeg) = s.tools.ffmpeg.clone() else { return };
    if rune::is_headless() {
        if s.x.caps.is_none() && !cfg!(test) {
            s.x.caps = targets::EncoderSet::detect(&ffmpeg);
        }
        return;
    }
    let Some(handle) = s.handle.clone() else { return };
    std::thread::spawn(move || {
        let Some(set) = targets::EncoderSet::detect(&ffmpeg) else { return };
        let have: Vec<&str> = targets::Encoder::ALL.into_iter().filter(|e| !e.always_there() && set.has(*e)).map(|e| e.ffmpeg_name()).collect();
        hasami_core::log::info(format!("encoders: {}", have.join(", ")));
        handle.update(move |s: &mut State, tx| {
            tx.instant();
            s.x.caps = Some(set);
        });
    });
}

/// False only when ffmpeg was asked and does not have this encoder.
pub fn has_encoder(s: &State, e: targets::Encoder) -> bool {
    s.x.caps.as_ref().is_none_or(|c| c.has(e))
}

/// `t` as this machine can encode it (another encoder for the same codec when its own is
/// missing, with a note), or a message when it can't at all.
pub fn usable(s: &mut State, t: Target) -> Option<Target> {
    detect_encoders(s);
    let Some(caps) = &s.x.caps else { return Some(t) };
    match caps.usable(&t) {
        Ok(u) => {
            if u.encoder != t.encoder {
                s.toast(ToastKind::Warn, format!("Using {}", u.encoder.label()), format!("This ffmpeg has no {}.", t.encoder.ffmpeg_name()));
            }
            // Another encoder has another CRF: the Archive choices set it again.
            let opts = u.opts;
            Some(u.with_archive(opts))
        }
        Err(e) => {
            s.error_toast("This format can't be made here", format!("{e}. Pick another format or target."));
            None
        }
    }
}

/// Picks target number `i` (one undo step); a format picked for another target does not
/// carry over.
pub fn choose_target(s: &mut State, i: usize) {
    let Some(id) = s.x.targets.get(i).map(|t| t.id.clone()) else { return };
    s.x.target = i;
    s.edit(|d| {
        if d.target != id {
            d.format = None;
        }
        d.target = id;
    });
}

/// Fetches 4chan's board limits when the cached ones are older than a day (`force`: now), on
/// a thread, and gives them to the 4chan targets. Never in headless runs or offline.
pub fn refresh_limits(s: &mut State, force: bool) {
    use hasami_core::fourchan::{self, Refresh};
    if rune::is_headless() || crate::state::no_user_files() {
        return;
    }
    let Some(handle) = s.handle.clone() else { return };
    if fourchan::offline() {
        if force {
            s.toast(ToastKind::Info, "Offline", "HASAMI_OFFLINE is set: the 4chan limits are not fetched.");
        }
        return;
    }
    if s.x.limits == LimitsState::Checking {
        return;
    }
    let before = std::mem::replace(&mut s.x.limits, LimitsState::Checking);
    std::thread::spawn(move || {
        let r = fourchan::refresh(&fourchan::cache_path(), force, 10);
        handle.update(move |s: &mut State, tx| {
            tx.instant();
            match r {
                Refresh::Fresh(l) => s.x.limits = LimitsState::Live(l.date()),
                Refresh::Fetched(l) => {
                    let changed = fourchan::apply(&mut s.x.targets, &l);
                    hasami_core::log::info(format!("4chan limits: fetched {} boards, {changed} target(s) updated", l.boards.len()));
                    s.x.limits = LimitsState::Live(l.date());
                    if force {
                        s.toast(ToastKind::Ok, "4chan limits are up to date", format!("{} boards read from a.4cdn.org.", l.boards.len()));
                    }
                }
                Refresh::Kept(old, why) => {
                    hasami_core::log::warn(format!("4chan limits not fetched: {why}"));
                    s.x.limits = if force || old.is_none() && before == LimitsState::Builtin { LimitsState::Failed(why.clone()) } else { before };
                    if force {
                        s.error_toast("The 4chan limits could not be fetched", format!("{why}. The last known limits stay in use."));
                    }
                }
            }
        });
    });
}

/// The preview's mpv `vf` value (empty = none): the source's own rotation (mpv runs with
/// `video-rotate=no`, see the player), then the selected clip's geometry, if any. `crop`
/// false leaves the crop out (the crop handles draw over the whole, turned picture).
pub fn preview_vf(rotation: u32, clip: Option<&Clip>, crop: bool) -> String {
    let mut parts: Vec<String> = Vec::new();
    match rotation % 360 {
        90 => parts.push("transpose=clock".into()),
        180 => parts.push("hflip,vflip".into()),
        270 => parts.push("transpose=cclock".into()),
        _ => {}
    }
    if let Some(c) = clip {
        clip_vf(c, crop, &mut parts);
    }
    if parts.is_empty() { String::new() } else { format!("lavfi=[{}]", parts.join(",")) }
}

/// A clip's crop, turn and flips, as lavfi filters, in the export's order.
fn clip_vf(c: &Clip, crop: bool, parts: &mut Vec<String>) {
    let f = &c.filters;
    if let Some(k) = f.crop.filter(|k| crop && !k.is_full()) {
        parts.push(format!("crop=iw*{:.5}:ih*{:.5}:iw*{:.5}:ih*{:.5}", k.w, k.h, k.x, k.y));
    }
    match f.rotate % 360 {
        90 => parts.push("transpose=1".into()),
        180 => parts.push("hflip,vflip".into()),
        270 => parts.push("transpose=2".into()),
        _ => {}
    }
    if f.hflip {
        parts.push("hflip".into());
    }
    if f.vflip {
        parts.push("vflip".into());
    }
}

/// Every clip of the export as an encoder job, in export order.
pub fn clip_jobs(s: &State) -> Vec<ClipJob> {
    clip_list(s).into_iter().map(|c| c.1).collect()
}

/// The clips a grid export uses (each once) and the grid over them; `None` without clips.
pub fn grid_export(s: &State) -> Option<(Vec<ClipJob>, GridSpec)> {
    let list = clip_list(s);
    if list.is_empty() {
        return None;
    }
    let order: Vec<u64> = list.iter().map(|c| c.0).collect();
    let (used, g) = s.doc.grid.spec(&order);
    let clips = used.iter().filter_map(|id| list.iter().find(|c| c.0 == *id).map(|c| c.1.clone())).collect();
    Some((clips, g))
}

/// The clips the export takes: all of them, or those asked for ("Export this clip", the
/// review's ticks: `CutUi::export_only`).
///
/// One sequence takes them in the storyboard's order, without the clips left out of it.
pub fn export_clips(s: &State) -> std::vec::IntoIter<&Clip> {
    let only = s.cut.export_only.as_deref();
    let all: Vec<&Clip> = if s.doc.merge == Merge::Sequence { s.doc.sequence() } else { s.doc.clips.iter().collect() };
    all.into_iter().filter(|c| only.is_none_or(|o| o.contains(&c.id))).collect::<Vec<_>>().into_iter()
}

/// The joins of a sequence of these clips (ids in its order).
pub fn seq_joins(s: &State, ids: &[u64]) -> Joins {
    s.doc.joins(ids)
}

/// [`clip_jobs`] with each clip's id.
fn clip_list(s: &State) -> Vec<(u64, ClipJob)> {
    export_clips(s).filter_map(|c| Some((c.id, clip_job(s, c)?))).collect()
}

/// The export makes one file of all its clips (a sequence or a grid of two or more): the
/// clips' own presets wait, the default makes it.
pub fn one_file(s: &State) -> bool {
    s.doc.merge != Merge::Separate && export_clips(s).nth(1).is_some()
}

/// A clip's preset: its own when that target exists, else the export's default
/// (`Project::target`). A one-off "Export with…" (`CutUi::export_with`) wins over both.
pub fn preset_of<'a>(s: &'a State, c: &'a Clip) -> &'a str {
    if let Some(w) = s.cut.export_with.as_deref() {
        return w;
    }
    match c.target.as_deref() {
        Some(t) if s.x.targets.iter().any(|x| x.id == t) => t,
        _ => &s.doc.target,
    }
}

/// The clip follows the export's default preset (it has none of its own, or the same).
pub fn on_default(s: &State, c: &Clip) -> bool {
    preset_of(s, c) == s.doc.target
}

/// The target `id` as this export makes it: the default with its picked format, size limit
/// and Archive choices; any other preset in its own format with the Archive choices.
pub fn preset_target(s: &State, id: &str) -> Option<Target> {
    if id == s.doc.target {
        return effective(s);
    }
    s.x.targets.iter().find(|t| t.id == id).map(|t| t.with_archive(s.x.settings.archive))
}

/// The target a clip is made with as a file of its own.
pub fn clip_target(s: &State, c: &Clip) -> Option<Target> {
    preset_target(s, preset_of(s, c))
}

/// The clips that follow the default preset, as jobs: what the preset sheet's cards and the
/// status strip estimate. A sequence or a grid is all of them.
fn default_list(s: &State) -> Vec<(u64, ClipJob)> {
    if one_file(s) {
        return clip_list(s);
    }
    export_clips(s).filter(|c| on_default(s, c)).filter_map(|c| Some((c.id, clip_job(s, c)?))).collect()
}

/// How many clips have a preset of their own (not the default), and how many presets.
pub fn own_presets(s: &State) -> (usize, usize) {
    if one_file(s) {
        return (0, 0);
    }
    let mut ids: Vec<&str> = Vec::new();
    let mut n = 0;
    for c in export_clips(s).filter(|c| !on_default(s, c)) {
        n += 1;
        let id = preset_of(s, c);
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    (n, ids.len())
}

/// One clip as an encoder job, with its output size resolved (its own, else the export's).
pub fn clip_job(s: &State, c: &Clip) -> Option<ClipJob> {
    let src = s.doc.source(c.source)?;
    let i = src.info.as_ref()?;
    let mut filters = c.filters.clone();
    filters.size = Some(c.filters.size.unwrap_or(s.doc.resolution));
    let (audio_track, subs) = crate::tracks::for_export(s, src);
    Some(ClipJob {
        source: src.path.clone(),
        start: c.start,
        end: c.end,
        speed: c.speed,
        mute: c.mute,
        volume: c.volume,
        src_width: i.width,
        src_height: i.height,
        src_fps: i.fps,
        src_has_audio: i.has_audio,
        filters,
        upscale: s.doc.upscale,
        label: c.label.clone(),
        audio_track,
        subs,
        hdr: i.hdr.clone(),
        soundtrack: c.soundtrack.clone(),
    })
}

/// The default preset's clips against `t`'s length limit, as the output mode puts them in
/// files.
pub fn length_check(s: &State, t: &Target) -> duration::Check {
    let clips = default_clips(s);
    let lens: Vec<f64> = clips.iter().map(|c| c.out_len()).collect();
    let ids: Vec<u64> = clips.iter().map(|c| c.id).collect();
    let grid_len = grid_export(s).map_or(0.0, |(clips, g)| encode::grid_len(&clips, &g));
    duration::check(t.max_duration, s.doc.merge, &lens, &seq_joins(s, &ids), grid_len)
}

/// The project's clips that follow the default preset (all of them for one file).
fn default_clips(s: &State) -> Vec<&Clip> {
    let one = one_file(s);
    export_clips(s).filter(|c| one || on_default(s, c)).collect()
}

/// "#7 is 6:10, over 5:00", when the export would write a file longer than `t` takes.
pub fn length_warning(s: &State, t: &Target) -> Option<String> {
    let clips = default_clips(s);
    length_check(s, t).warning(|i| clips.get(i).map_or_else(String::new, |c| format!("#{}", c.number)))
}

/// The size estimate for the default preset's clips on `t`. With separate files it describes
/// the largest file (each file has its own budget), or one that is too long. A length
/// warning is worded as [`length_warning`] has it.
pub fn estimate(s: &State, t: &Target) -> Option<Estimate> {
    let mut e = estimate_files(s, t)?;
    if let Some(w) = length_warning(s, t) {
        e.warn = Some(w);
    }
    Some(e)
}

fn estimate_files(s: &State, t: &Target) -> Option<Estimate> {
    let (ids, clips): (Vec<u64>, Vec<ClipJob>) = default_list(s).into_iter().unzip();
    if clips.is_empty() {
        return None;
    }
    match s.doc.merge {
        Merge::Sequence if clips.len() > 1 => return Some(encode::estimate_clips_under(t, &clips, &seq_joins(s, &ids), s.doc.soundtrack.as_ref())),
        Merge::Grid if clips.len() > 1 => return grid_export(s).map(|(clips, g)| encode::grid_estimate_under(t, &clips, &g, s.doc.soundtrack.as_ref())),
        _ => {}
    }
    clips
        .iter()
        .map(|c| (duration::over(t.max_duration, c.out_len()), encode::estimate_clips(t, std::slice::from_ref(c), &Joins::cut())))
        .max_by_key(|(long, e)| (*long, e.warn.is_some(), e.bytes))
        .map(|(_, e)| e)
}

/// The total bytes the default preset's clips are expected to take on `t`.
pub fn estimate_total(s: &State, t: &Target) -> u64 {
    let (ids, clips): (Vec<u64>, Vec<ClipJob>) = default_list(s).into_iter().unzip();
    if clips.is_empty() {
        return 0;
    }
    match s.doc.merge {
        Merge::Sequence if clips.len() > 1 => return encode::estimate_clips_under(t, &clips, &seq_joins(s, &ids), s.doc.soundtrack.as_ref()).bytes,
        Merge::Grid if clips.len() > 1 => return grid_export(s).map_or(0, |(clips, g)| encode::grid_estimate_under(t, &clips, &g, s.doc.soundtrack.as_ref()).bytes),
        _ => {}
    }
    clips.iter().map(|c| encode::estimate_clips(t, std::slice::from_ref(c), &Joins::cut()).bytes).sum()
}

/// A finished export: the toast that stays, the clipboard, the desktop notification when the
/// window is in the background, and the folder when "Open the folder after export" is on.
/// A file a Web target made that may not play everywhere: a message (the log has it too).
pub fn warn_outputs(s: &mut State, outputs: &[Output]) {
    for o in outputs {
        if let Some(w) = &o.warning {
            let name = o.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            s.toast(crate::state::ToastKind::Warn, format!("{name} may not play everywhere"), w.clone());
        }
    }
}

pub fn announce(s: &mut State, tx: Option<&mut Tx>, outputs: &[Output], target: &str) {
    let Some(first) = outputs.first() else { return };
    warn_outputs(s, outputs);
    let files: Vec<PathBuf> = outputs.iter().map(|o| o.path.clone()).collect();
    let limit = s.x.targets.iter().find(|t| t.id == target).map_or(0, |t| t.max_bytes);
    let copied = match tx {
        Some(tx) if s.x.settings.copy_when_done && !rune::is_headless() => {
            tx.copy_rich(rune::ClipboardContent::new("").with_files(files.clone()));
            " · copied to the clipboard"
        }
        _ => "",
    };
    let (title, detail, body) = if files.len() == 1 {
        let size = if limit > 0 { format!("{} of {}", targets::size_for_limit(first.bytes, limit), crate::ui::export::bytes_label(limit)) } else { size_label(first.bytes) };
        let detail = format!("{} · {}×{} · {}{copied}", file_label(&first.path), first.width, first.height, crate::kit::len_short(first.duration));
        (format!("Exported · {size}"), detail, file_label(&first.path))
    } else {
        let bytes: u64 = outputs.iter().map(|o| o.bytes).sum();
        let detail = format!("{} in {}{copied}", size_label(bytes), crate::kit::home_short(&common_folder(&files)));
        (format!("Exported {} clips", files.len()), detail, listed(&files, 4).join("\n"))
    };
    if files.len() == 1 {
        s.toast_file(title.clone(), detail, first.path.clone());
    } else {
        s.toast_files(ToastKind::Ok, title.clone(), detail, files.clone(), true);
    }
    finished(s, title, body, files);
}

/// What every finished run does besides its toast.
pub fn finished(s: &State, title: String, body: String, files: Vec<PathBuf>) {
    if s.x.settings.open_after_export && !files.is_empty() {
        let files = files.clone();
        desktop_action(s, "Can't open the folder", move || show_files(&files, ""));
    }
    if !s.focused {
        crate::notify::send(crate::notify::Note { title, body, files });
    }
}

pub fn file_label(p: &Path) -> String {
    p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// Up to `max` file names, then "and N more".
pub fn listed(files: &[PathBuf], max: usize) -> Vec<String> {
    let mut out: Vec<String> = files.iter().take(max).map(|f| file_label(f)).collect();
    if files.len() > max {
        out.push(format!("and {} more", files.len() - max));
    }
    out
}

/// The deepest folder that holds every file.
pub fn common_folder(files: &[PathBuf]) -> PathBuf {
    let mut dirs = files.iter().filter_map(|f| f.parent());
    let Some(mut common) = dirs.next() else { return PathBuf::new() };
    for d in dirs {
        while !d.starts_with(common) {
            let Some(up) = common.parent() else { break };
            common = up;
        }
    }
    common.to_path_buf()
}

fn job_event(s: &mut State, tx: &mut Tx, id: u64, ev: JobEvent) -> bool {
    let Some(j) = s.x.jobs.iter_mut().find(|j| j.id == id) else { return false };
    match ev {
        JobEvent::Step(step) if !j.cancelling => j.step = step,
        JobEvent::Step(_) => return false,
        JobEvent::Item(i) => {
            let same = j.at == i;
            j.at = i;
            return !same;
        }
        JobEvent::Progress { frac, eta } => {
            let same = (j.frac * 200.0) as i32 == (frac * 200.0) as i32 && j.eta.map(|e| e as i64) == eta.map(|e| e as i64);
            j.frac = frac;
            j.eta = eta;
            return !same;
        }
        JobEvent::Done(outputs) => {
            j.state = JobState::Done;
            j.frac = 1.0;
            j.handle = None;
            // Finished rows leave the queue; the toast carries the result.
            part_done(s, Some(tx), id, outputs);
        }
        JobEvent::Failed { message, detail } => {
            j.state = JobState::Failed(message.clone());
            j.handle = None;
            let tail: Vec<&str> = detail.lines().rev().take(3).collect();
            let tail = tail.into_iter().rev().collect::<Vec<_>>().join("\n");
            part_failed(s, id, message, tail);
        }
        JobEvent::Cancelled => {
            let (quiet, run) = (j.replaced, j.run);
            s.x.jobs.retain(|j| j.id != id);
            if !quiet {
                s.toast(ToastKind::Info, "Export cancelled", "");
            }
            // Replaced alone: the rest of its run goes on. Cancelled: nothing of it is left.
            if s.x.jobs.iter().any(|j| j.run == run) {
                next_part(s, run);
            } else if let Some(r) = s.x.runs.remove(&run)
                && !r.outputs.is_empty()
            {
                announce(s, Some(tx), &r.outputs, &r.target);
            }
        }
    }
    true
}

/// The export the project asks for right now, one recipe per preset in export order (one for
/// a sequence or a grid). Empty: no clips, or no target.
pub fn recipes(s: &State) -> Vec<Recipe> {
    let mut clips = clip_list(s);
    if clips.is_empty() {
        return Vec::new();
    }
    let out_dir = s.x.settings.out_dir();
    let name_by_time = s.x.settings.name_by_time;
    if clips.len() > 1 && s.doc.merge != Merge::Separate {
        let id = s.cut.export_with.clone().unwrap_or_else(|| s.doc.target.clone());
        let Some(target) = preset_target(s, &id) else { return Vec::new() };
        let merge = s.doc.merge;
        let mut grid = None;
        if merge == Merge::Grid {
            let order: Vec<u64> = clips.iter().map(|c| c.0).collect();
            let (used, g) = s.doc.grid.spec(&order);
            clips = used.iter().filter_map(|id| clips.iter().find(|c| c.0 == *id).cloned()).collect();
            grid = Some(g);
        }
        let joins = if merge == Merge::Sequence { seq_joins(s, &clips.iter().map(|c| c.0).collect::<Vec<_>>()) } else { Joins::cut() };
        let soundtrack = s.doc.soundtrack.clone();
        return vec![Recipe { merge, target, joins, grid, out_dir, name_by_time, clips, soundtrack }];
    }
    // Separate files: the clips of each preset together, presets in the order of their first clip.
    let mut parts: Vec<(String, Vec<(u64, ClipJob)>)> = Vec::new();
    for (id, job) in clips {
        let Some(c) = s.doc.clip(id) else { continue };
        let p = preset_of(s, c);
        match parts.iter_mut().find(|x| x.0 == p) {
            Some(x) => x.1.push((id, job)),
            None => parts.push((p.to_string(), vec![(id, job)])),
        }
    }
    parts
        .into_iter()
        .filter_map(|(p, clips)| Some(Recipe { merge: Merge::Separate, target: preset_target(s, &p)?, joins: Default::default(), grid: None, out_dir: out_dir.clone(), name_by_time, clips, soundtrack: None }))
        .collect()
}

/// The first of [`recipes`] (the whole export when it has one preset).
pub fn recipe(s: &State) -> Option<Recipe> {
    recipes(s).into_iter().next()
}

/// What a press of Export would do next to the exports running now: `Already` only when every
/// part is already being made.
pub fn clash_all(s: &State) -> Option<Clash> {
    let rs = recipes(s);
    if rs.is_empty() {
        return None;
    }
    let all: Vec<Clash> = rs.iter().map(|r| clash(s.x.jobs.iter(), r)).collect();
    if all.iter().all(|c| *c == Clash::Already) {
        return Some(Clash::Already);
    }
    if all.iter().all(|c| matches!(c, Clash::Already | Clash::Part(_))) && all.iter().any(|c| matches!(c, Clash::Part(_))) {
        let rest = rs.iter().zip(&all).flat_map(|(r, c)| if let Clash::Part(rest) = c { rest.clone() } else if *c == Clash::Free { r.ids() } else { vec![] }).collect();
        return Some(Clash::Part(rest));
    }
    Some(if all.iter().any(|c| matches!(c, Clash::Differs { .. })) { Clash::Differs { jobs: vec![], rest: vec![] } } else { Clash::Free })
}

/// Checks that an export can start and puts it together, one plan per preset. Says why in a
/// toast when it can't.
fn plan(s: &mut State) -> Result<Vec<Plan>, String> {
    let fail = |s: &mut State, title: &str, why: String| {
        s.error_toast(title.to_string(), why.clone());
        Err(format!("{title}: {why}"))
    };
    let recipes = recipes(s);
    if recipes.is_empty() {
        s.toast(ToastKind::Info, "No clips to export", "Mark a clip with I and O first.");
        return Err("no clips to export".into());
    }
    if let Some((_, c)) = recipes.iter().flat_map(|r| &r.clips).find(|(_, c)| c.src_width == 0 || c.src_height == 0) {
        let name = c.source.file_name().map_or_else(|| c.source.display().to_string(), |n| n.to_string_lossy().into_owned());
        return fail(s, "Nothing to see in this clip", format!("{name} has no video: Hasami exports videos and GIFs. Remove its clips to export the rest."));
    }
    if s.tools.ffmpeg.is_none() || s.tools.ffprobe.is_none() {
        return fail(s, "ffmpeg isn't installed", "Install ffmpeg (with ffprobe), then start Hasami again.".into());
    }
    let out_dir = recipes[0].out_dir.clone();
    if let Err(e) = std::fs::create_dir_all(&out_dir) {
        let why = format!("{}: {e}", out_dir.display());
        return fail(s, "The output folder can't be made", why);
    }
    let base = Path::new(&s.title()).file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "clip".into());
    // Several presets: the files are numbered by the clips' places in the whole export.
    let names: HashMap<u64, String> = if recipes.len() > 1 {
        let mut all: Vec<(u64, &ClipJob, &Target)> = recipes.iter().flat_map(|r| r.clips.iter().map(move |(id, c)| (*id, c, &r.target))).collect();
        let order: Vec<u64> = s.doc.clips.iter().map(|c| c.id).collect();
        all.sort_by_key(|(id, ..)| order.iter().position(|x| x == id));
        let pairs: Vec<(&ClipJob, &Target)> = all.iter().map(|(_, c, t)| (*c, *t)).collect();
        all.iter().map(|x| x.0).zip(jobs::separate_names(&pairs, &base, recipes[0].name_by_time)).collect()
    } else {
        HashMap::new()
    };
    let mut plans = Vec::new();
    for recipe in recipes {
        let Some(target) = usable(s, recipe.target.clone()) else { return Err("this format can't be made with this ffmpeg".into()) };
        let ids = recipe.ids();
        let clips: Vec<ClipJob> = recipe.clips.iter().map(|c| c.1.clone()).collect();
        let name = if let Some(g) = &recipe.grid {
            format!("{base} · grid {}", g.layout.label())
        } else if recipe.merge == Merge::Sequence {
            format!("{base} · {} clips", clips.len())
        } else if clips.len() == 1 {
            s.doc.clip(ids[0]).map(crate::kit::clip_name).unwrap_or_default()
        } else {
            format!("{} clips", clips.len())
        };
        let mut spec = ExportSpec {
            clips,
            sequence: recipe.merge == Merge::Sequence,
            joins: recipe.joins.clone(),
            target,
            out_dir: recipe.out_dir.clone(),
            base_name: base.clone(),
            names: vec![],
            threads: 0,
            grid: recipe.grid.clone(),
            name_by_time: recipe.name_by_time,
            replace: vec![],
            soundtrack: recipe.soundtrack.clone(),
        };
        spec.names = if names.is_empty() { jobs::output_names(&spec) } else { ids.iter().filter_map(|id| names.get(id).cloned()).collect() };
        plans.push(Plan { recipe, spec, clips: ids, name, replaces: vec![] });
    }
    Ok(plans)
}

/// Starts the export of the project's clips, each with its preset: Export in the review,
/// `Enter` there. It never doubles a running export, and asks when the answer isn't obvious.
pub fn start(s: &mut State) {
    let _ = begin(s, true);
}

/// [`start`] for `hsm export`, which can't be asked: another format is exported as well, and
/// existing files are kept unless the setting says to overwrite.
pub fn start_from_ctl(s: &mut State) -> Result<String, String> {
    begin(s, false)
}

fn begin(s: &mut State, ask: bool) -> Result<String, String> {
    let all = plan(s)?;
    let mut plans = Vec::new();
    let mut differ: Vec<u64> = Vec::new();
    let (mut skipped, mut kept) = (0, 0);
    for mut p in all {
        match clash(s.x.jobs.iter(), &p.recipe) {
            Clash::Free => {}
            Clash::Already => {
                skipped += p.clips.len();
                continue;
            }
            Clash::Part(rest) => {
                skipped += p.clips.len() - rest.len();
                p.keep(&rest);
            }
            Clash::Differs { jobs, rest } => {
                p.keep(&rest);
                for j in jobs {
                    if !differ.contains(&j) {
                        differ.push(j);
                    }
                }
            }
        }
        kept += p.clips.len();
        plans.push(p);
    }
    if plans.is_empty() {
        s.sheet = Sheet::None;
        s.toast(ToastKind::Info, "Already exporting", "These clips are being made like this right now: nothing new was started.");
        return Err("these clips are already exporting".into());
    }
    if skipped > 0 && differ.is_empty() {
        s.toast(ToastKind::Info, format!("Exporting the {} new", count(kept, "clip", "clips")), format!("{} already exporting.", count(skipped, "clip is", "clips are")));
    }
    if !differ.is_empty() && ask {
        s.x.question = Some(Question::Running { plans, jobs: differ });
        s.sheet = Sheet::Ask;
        return Ok("asked".into());
    }
    files_then_launch(s, plans, ask)
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Settles the file names of every part (asking, if that is the setting and some exist), then
/// launches.
fn files_then_launch(s: &mut State, mut plans: Vec<Plan>, ask: bool) -> Result<String, String> {
    let sources: Vec<PathBuf> = s.doc.sources.iter().map(|x| x.path.clone()).collect();
    let replaced: Vec<u64> = plans.iter().flat_map(|p| p.replaces.clone()).collect();
    let mut files = Vec::new();
    let mut settled_all = Vec::new();
    // Names the parts before this one will write are taken too.
    let mut taken: HashSet<String> = HashSet::new();
    for p in &mut plans {
        let dir = p.spec.out_dir.clone();
        let mut reserved = reserved(s, &dir, &replaced);
        reserved.extend(taken.iter().cloned());
        let exists = |n: &str| dir.join(n).exists();
        let settled = settle(&p.spec.names, &reserved, exists, |n| sources.iter().any(|x| encode::same_file(x, &dir.join(n))));
        p.spec.names = settled.names.clone();
        files.extend(settled.existing.iter().map(|&i| settled.names[i].clone()));
        taken.extend(settled.names.iter().cloned());
        settled_all.push((settled, reserved));
    }
    if !files.is_empty() {
        match s.x.settings.on_exists {
            OnExists::Overwrite => {
                for (p, (st, _)) in plans.iter_mut().zip(&settled_all) {
                    p.spec.replace = st.existing.iter().map(|&i| st.names[i].clone()).collect();
                }
            }
            OnExists::Ask if ask => {
                s.x.question = Some(Question::Exists { plans, files });
                s.sheet = Sheet::Ask;
                return Ok("asked".into());
            }
            OnExists::Ask | OnExists::Number => number_existing(s, &mut plans, &files),
        }
    }
    launch(s, plans)
}

/// Gives a number to every name in `files` (they exist), each free of the others' names.
fn number_existing(s: &State, plans: &mut [Plan], files: &[String]) {
    let replaced: Vec<u64> = plans.iter().flat_map(|p| p.replaces.clone()).collect();
    let mut taken: HashSet<String> = plans.iter().flat_map(|p| p.spec.names.iter().cloned()).collect();
    for p in plans.iter_mut() {
        let dir = p.spec.out_dir.clone();
        let mut reserved = reserved(s, &dir, &replaced);
        reserved.extend(taken.iter().cloned());
        let existing = p.spec.names.iter().enumerate().filter(|(_, n)| files.contains(n)).map(|(i, _)| i).collect();
        let settled = Settled { names: p.spec.names.clone(), existing };
        p.spec.names = numbered(&settled, &reserved, |n| dir.join(n).exists());
        taken.extend(p.spec.names.iter().cloned());
    }
}

/// The names running exports will write in `dir` (but not those about to be replaced).
fn reserved(s: &State, dir: &Path, replaced: &[u64]) -> HashSet<String> {
    s.x.jobs.iter().filter(|j| j.live() && j.recipe.out_dir == dir && !replaced.contains(&j.id)).flat_map(|j| j.names.iter().cloned()).collect()
}

/// A choice made in the question sheet.
pub fn answer(s: &mut State, a: Answer) {
    let Some(q) = s.x.question.take() else { return };
    s.sheet = Sheet::None;
    match (q, a) {
        (Question::Running { mut plans, jobs }, Answer::Restart | Answer::Also) => {
            if a == Answer::Restart
                && let Some(p) = plans.first_mut()
            {
                p.replaces = jobs;
            }
            let _ = files_then_launch(s, plans, true);
        }
        (Question::Exists { mut plans, files }, Answer::Number | Answer::Overwrite) => {
            if a == Answer::Overwrite {
                for p in &mut plans {
                    p.spec.replace = p.spec.names.iter().filter(|n| files.contains(n)).cloned().collect();
                }
            } else {
                number_existing(s, &mut plans, &files);
            }
            let _ = launch(s, plans);
        }
        // An answer to another question: ask again.
        (q, _) => {
            s.x.question = Some(q);
            s.sheet = Sheet::Ask;
        }
    }
}

/// Closes the question sheet: nothing is started, nothing stopped.
pub fn dismiss(s: &mut State) {
    s.x.question = None;
    s.sheet = Sheet::None;
}

/// Starts the parts of one export: the first now, the others waiting their turn (each part
/// already makes several files at once, so two parts side by side would only share the cores).
fn launch(s: &mut State, plans: Vec<Plan>) -> Result<String, String> {
    if s.tools.ffmpeg.is_none() || s.tools.ffprobe.is_none() {
        return Err("ffmpeg isn't installed".into());
    }
    for id in plans.iter().flat_map(|p| p.replaces.clone()).collect::<Vec<_>>() {
        if let Some(j) = s.x.jobs.iter_mut().find(|j| j.id == id) {
            j.replaced = true;
            hasami_core::log::info(format!("export: stopping \"{}\" for a new one", j.name));
        }
        cancel_one(s, id);
    }
    s.sheet = Sheet::None;
    let run = s.x.next_run;
    s.x.next_run += 1;
    let clips: usize = plans.iter().map(|p| p.clips.len()).sum();
    let parts = plans.len();
    let dir = plans.first().map(|p| p.spec.out_dir.clone()).unwrap_or_default();
    if parts > 1 {
        s.x.runs.insert(run, Run::default());
    }
    let mut first = None;
    for p in plans {
        let id = s.x.next_job;
        s.x.next_job += 1;
        let mut job = new_job(id, p.name.clone(), p.recipe, p.clips, p.spec.names.clone(), p.spec.target.id.clone());
        job.run = run;
        job.state = JobState::Waiting;
        job.step = "Waiting".into();
        job.waiting = Some(Box::new(p.spec));
        s.x.jobs.push(job);
        first.get_or_insert(id);
    }
    let presets = if parts > 1 { format!(" with {parts} presets") } else { String::new() };
    let said = format!("exporting {}{presets} to {}", count(clips, "clip", "clips"), dir.display());
    if rune::is_headless() {
        // Scripted runs: do every part now, then apply what happened.
        while let Some(id) = s.x.jobs.iter().find(|j| j.run == run && j.state == JobState::Waiting).map(|j| j.id) {
            run_now(s, id);
        }
        return Ok(said);
    }
    if let Some(id) = first {
        start_part(s, id)?;
    }
    Ok(said)
}

/// A headless part, start to end on this thread.
fn run_now(s: &mut State, id: u64) {
    let (Some(ffmpeg), Some(ffprobe)) = (s.tools.ffmpeg.clone(), s.tools.ffprobe.clone()) else { return };
    let tools = jobs::Tools { ffmpeg, ffprobe, gifski: s.tools.gifski.clone() };
    let Some(spec) = s.x.jobs.iter_mut().find(|j| j.id == id).and_then(|j| {
        j.state = JobState::Running;
        j.waiting.take()
    }) else {
        return;
    };
    let (txc, rxc) = std::sync::mpsc::channel();
    jobs::run_export(*spec, tools, move |ev| {
        let _ = txc.send(ev);
    })
    .join();
    let last = rxc.try_iter().filter(|ev| matches!(ev, JobEvent::Done(_) | JobEvent::Failed { .. } | JobEvent::Cancelled)).last();
    match last {
        Some(JobEvent::Done(outputs)) => {
            for o in &outputs {
                println!("hasami: exported {} ({} bytes)", o.path.display(), o.bytes);
            }
            part_done(s, None, id, outputs);
        }
        Some(JobEvent::Failed { message, detail }) => {
            println!("hasami: export failed: {message}\n{detail}");
            part_failed(s, id, message, String::new());
        }
        _ => {
            s.x.jobs.retain(|j| j.id != id);
        }
    }
}

/// Starts a waiting part on its thread.
fn start_part(s: &mut State, id: u64) -> Result<(), String> {
    let (Some(ffmpeg), Some(ffprobe)) = (s.tools.ffmpeg.clone(), s.tools.ffprobe.clone()) else { return Err("ffmpeg isn't installed".into()) };
    let tools = jobs::Tools { ffmpeg, ffprobe, gifski: s.tools.gifski.clone() };
    let Some(handle) = s.handle.clone() else { return Err("Hasami is closing".into()) };
    let Some(j) = s.x.jobs.iter_mut().find(|j| j.id == id) else { return Ok(()) };
    let Some(spec) = j.waiting.take() else { return Ok(()) };
    j.state = JobState::Running;
    j.step = "Starting…".into();
    let h = jobs::run_export(*spec, tools, move |ev| {
        handle.update_if(move |s: &mut State, tx| {
            tx.instant();
            job_event(s, tx, id, ev)
        });
    });
    j.handle = Some(h);
    Ok(())
}

/// After a part of `run` ended: the next waiting part starts.
fn next_part(s: &mut State, run: u64) {
    if let Some(id) = s.x.jobs.iter().find(|j| j.run == run && j.state == JobState::Waiting && !j.cancelling).map(|j| j.id)
        && !rune::is_headless()
        && let Err(e) = start_part(s, id)
    {
        s.x.jobs.retain(|j| j.id != id);
        s.error_toast("Export failed", e);
    }
}

/// A part wrote its files. One part alone says so at once; a run of several says it once,
/// when its last part ends.
fn part_done(s: &mut State, tx: Option<&mut Tx>, id: u64, outputs: Vec<Output>) {
    let Some(j) = s.x.jobs.iter().find(|j| j.id == id) else { return };
    let (run, target, files) = (j.run, j.target.clone(), j.names.len());
    s.x.jobs.retain(|j| j.id != id);
    match s.x.runs.get_mut(&run) {
        Some(r) => {
            r.done += files;
            if !outputs.is_empty() {
                r.target = target;
            }
            r.outputs.extend(outputs);
        }
        None => {
            announce(s, tx, &outputs, &target);
            return;
        }
    }
    end_of_part(s, tx, run);
}

fn part_failed(s: &mut State, id: u64, message: String, tail: String) {
    let Some(j) = s.x.jobs.iter().find(|j| j.id == id) else { return };
    let (run, files) = (j.run, j.names.len());
    s.x.jobs.retain(|j| j.id != id);
    s.error_toast(format!("Export failed: {message}"), tail);
    if let Some(r) = s.x.runs.get_mut(&run) {
        r.done += files;
    }
    end_of_part(s, None, run);
}

/// The next part starts, or, the run over, what it wrote is announced.
fn end_of_part(s: &mut State, tx: Option<&mut Tx>, run: u64) {
    if s.x.jobs.iter().any(|j| j.run == run) {
        next_part(s, run);
        return;
    }
    if let Some(r) = s.x.runs.remove(&run)
        && !r.outputs.is_empty()
    {
        announce(s, tx, &r.outputs, &r.target);
    }
}

fn new_job(id: u64, name: String, recipe: Recipe, clips: Vec<u64>, names: Vec<String>, target: String) -> Job {
    Job { id, name, target, step: "Starting…".into(), frac: 0.0, eta: None, handle: None, state: JobState::Running, recipe, clips, names, at: 0, cancelling: false, replaced: false, run: 0, waiting: None }
}

/// Stops an export: the part and every other part of its run (waiting ones go at once).
pub fn cancel(s: &mut State, id: u64) {
    let Some(run) = s.x.jobs.iter().find(|j| j.id == id).map(|j| j.run) else { return };
    let waiting_only = s.x.jobs.iter().filter(|j| j.run == run).all(|j| j.state == JobState::Waiting);
    s.x.jobs.retain(|j| !(j.run == run && j.state == JobState::Waiting));
    let running: Vec<u64> = s.x.jobs.iter().filter(|j| j.run == run).map(|j| j.id).collect();
    for id in running {
        cancel_one(s, id);
    }
    if waiting_only {
        s.x.runs.remove(&run);
        s.toast(ToastKind::Info, "Export cancelled", "");
    }
}

/// Stops one part (a new export takes its place); the rest of its run goes on.
fn cancel_one(s: &mut State, id: u64) {
    if let Some(j) = s.x.jobs.iter_mut().find(|j| j.id == id) {
        if j.state == JobState::Waiting {
            s.x.jobs.retain(|j| j.id != id);
            return;
        }
        j.step = "Cancelling…".into();
        j.cancelling = true;
        if let Some(h) = &j.handle {
            h.cancel();
        }
    }
}

/// Runs a desktop helper and waits for it. True when it started and exited with success.
fn helper_ok(cmd: &str, args: &[String]) -> bool {
    match Command::new(cmd).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status() {
        Ok(st) => st.success(),
        Err(e) => {
            hasami_core::log::debug(format!("{cmd}: {e}"));
            false
        }
    }
}

/// `file:///a/b%20c.mp4`: every byte outside the unreserved set is escaped.
pub fn file_uri(p: &Path) -> String {
    let mut out = String::from("file://");
    for b in p.to_string_lossy().bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Desktop helpers run on a thread (they can take a second); a failure comes back as a toast.
fn desktop_action(s: &State, what: &'static str, work: impl FnOnce() -> Result<(), String> + Send + 'static) {
    if rune::is_headless() {
        return;
    }
    let handle = s.handle.clone();
    std::thread::spawn(move || {
        if let Err(e) = work()
            && let Some(h) = handle
        {
            h.update(move |s: &mut State, tx| {
                tx.instant();
                s.error_toast(what, e);
            });
        }
    });
}

fn open_with_desktop(p: &Path) -> Result<(), String> {
    let arg = vec![p.to_string_lossy().into_owned()];
    if cfg!(target_os = "macos") {
        return helper_ok("open", &arg).then_some(()).ok_or_else(|| format!("`open` could not open {}", p.display()));
    }
    // xdg-open first; KDE's and GNOME's own openers when it is missing or fails.
    for (cmd, args) in [("xdg-open", arg.clone()), ("kde-open", arg.clone()), ("gio", vec!["open".into(), arg[0].clone()])] {
        if helper_ok(cmd, &args) {
            return Ok(());
        }
    }
    Err(format!("No desktop helper could open {} (tried xdg-open, kde-open, gio).", p.display()))
}

/// Opens the output folder (made first, so a fresh install has something to show).
pub fn open_out_dir(s: &State) {
    let dir = s.x.settings.out_dir();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        hasami_core::log::warn(format!("{}: {e}", dir.display()));
    }
    open_path(s, &dir);
}

/// Opens a web link in the user's browser.
pub fn open_url(s: &State, url: &str) {
    let url = url.to_string();
    if hasami_core::ytdlp::url_in(&url).is_none() {
        return;
    }
    hasami_core::log::info(format!("opening {} in the browser", hasami_core::log::host_of(&url)));
    desktop_action(s, "Can't open the browser", move || open_with_desktop(Path::new(&url)).map_err(|_| "No desktop helper could open the link (tried xdg-open, kde-open, gio).".to_string()));
}

/// Opens a file or folder with the desktop's default app.
pub fn open_path(s: &State, p: &Path) {
    let p = p.to_path_buf();
    desktop_action(s, "Can't open it", move || {
        if !p.exists() {
            return Err(format!("{} is gone.", p.display()));
        }
        open_with_desktop(&p)
    });
}

/// Shows a file selected in the file manager (its folder alone when that isn't possible).
pub fn reveal(s: &State, p: &Path) {
    show_folder(s, vec![p.to_path_buf()]);
}

/// "Open folder" for finished files: [`show_files`] on a thread.
pub fn show_folder(s: &State, files: Vec<PathBuf>) {
    desktop_action(s, "Can't show it in the file manager", move || show_files(&files, ""));
}

/// Shows the files' folder with them selected when they share one, else the folder that holds
/// them all. `token` is an activation token for the file manager (may be empty). Blocks.
pub fn show_files(files: &[PathBuf], token: &str) -> Result<(), String> {
    let Some(first) = files.first() else { return Err("Nothing to show.".into()) };
    let folder = common_folder(files);
    let here: Vec<&PathBuf> = files.iter().filter(|f| f.exists() && f.parent() == Some(folder.as_path())).collect();
    if cfg!(target_os = "macos") {
        let mut args = vec!["-R".to_string()];
        args.extend(here.iter().map(|f| f.to_string_lossy().into_owned()));
        return (!here.is_empty() && helper_ok("open", &args)).then_some(()).ok_or_else(|| "`open -R` failed.".to_string());
    }
    // The freedesktop file manager interface (Dolphin, Nautilus, Nemo…) selects the files.
    let shown = !here.is_empty()
        && helper_ok(
            "dbus-send",
            &[
                "--session".into(),
                "--print-reply".into(),
                "--reply-timeout=3000".into(),
                "--dest=org.freedesktop.FileManager1".into(),
                "--type=method_call".into(),
                "/org/freedesktop/FileManager1".into(),
                "org.freedesktop.FileManager1.ShowItems".into(),
                format!("array:string:{}", here.iter().map(|f| file_uri(f)).collect::<Vec<_>>().join(",")),
                format!("string:{token}"),
            ],
        );
    if shown {
        return Ok(());
    }
    hasami_core::log::debug("FileManager1.ShowItems did not work; opening the folder");
    // The nearest folder that still exists.
    let mut dir = if files.len() > 1 { Some(folder.as_path()) } else if first.is_dir() { Some(first.as_path()) } else { first.parent() };
    while let Some(d) = dir {
        if d.is_dir() {
            return open_with_desktop(d);
        }
        dir = d.parent();
    }
    Err(format!("{} is gone.", first.display()))
}

/// Puts several finished files on the clipboard.
pub fn copy_files(s: &mut State, tx: &mut Tx, files: &[PathBuf]) {
    let here: Vec<PathBuf> = files.iter().filter(|p| p.exists()).cloned().collect();
    if here.is_empty() {
        s.error_toast("The files are gone", "");
        return;
    }
    if !rune::is_headless() {
        let text: Vec<String> = here.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        tx.copy_rich(rune::ClipboardContent::new(text.join("\n")).with_files(here.clone()));
        hasami_core::log::info(format!("copied {} files to the clipboard", here.len()));
    }
    s.toast(ToastKind::Ok, "Copied to the clipboard", format!("{} files", here.len()));
}

/// Puts the file itself on the clipboard (paste it into a chat).
pub fn copy_file(s: &mut State, tx: &mut Tx, p: &Path) {
    if !p.exists() {
        s.error_toast("The file is gone", p.display().to_string());
        return;
    }
    if !rune::is_headless() {
        // The path as text too: where files can't be pasted, the path still can.
        tx.copy_rich(rune::ClipboardContent::new(p.to_string_lossy().into_owned()).with_files([p.to_path_buf()]));
        hasami_core::log::info(format!("copied to the clipboard: {}", p.display()));
    }
    s.toast(ToastKind::Ok, "Copied to the clipboard", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
}

pub fn pick_folder(tx: &mut Tx) {
    let options = rune::FileDialogOptions { title: "Where finished clips go".into(), ..Default::default() };
    tx.open_folder(options, |s: &mut State, result, tx| {
        tx.instant();
        match result {
            Ok(Some(dir)) => {
                s.x.settings.out_dir = Some(dir);
                s.save_settings();
            }
            Ok(None) => {}
            Err(e) => s.error_toast("No folder dialog", format!("{e}. Set out_dir in {} instead.", crate::kit::home_short(&Settings::path()))),
        }
    });
}

pub fn out_dir_label(s: &State) -> String {
    crate::kit::home_short(&s.x.settings.out_dir())
}

pub mod scenes {
    use super::*;
    use crate::scenes::clips;

    pub fn export(s: &mut State) {
        clips(s);
        s.sheet = Sheet::Export;
    }

    pub fn sequence(s: &mut State) {
        clips(s);
        s.doc.merge = Merge::Sequence;
        s.doc.crossfade = 0.5;
        s.x.pick_target("4chan-wsg");
        s.x.group = 2;
        s.sheet = Sheet::Export;
    }

    /// A 4chan board picked, in its MP4 format.
    pub fn fourchan(s: &mut State) {
        clips(s);
        s.x.pick_target("4chan-gif");
        s.doc.target = "4chan-gif".into();
        s.doc.format = Some("x264".into());
        s.x.group = 2;
        s.sheet = Sheet::Export;
    }

    /// HEVC picked for Discord: the size budget holds, and the sheet says what won't play it.
    pub fn hevc(s: &mut State) {
        clips(s);
        s.x.pick_target("discord-free");
        s.doc.format = Some("x265".into());
        s.x.group = 1;
        s.sheet = Sheet::Export;
    }

    /// The Archive target: its quality levels, Animation, Pad and two-pass switches.
    pub fn archive(s: &mut State) {
        clips(s);
        s.x.pick_target("archive-hevc");
        s.doc.target = "archive-hevc".into();
        s.x.group = 4;
        s.x.settings.archive = targets::ArchiveOpts { level: targets::ArchiveLevel::High, animation: true, ..Default::default() };
        s.sheet = Sheet::Export;
    }

    /// Archive on the graphics card: only Pad is a choice.
    pub fn archive_card(s: &mut State) {
        archive(s);
        s.doc.format = Some("hevc_nvenc".into());
        s.x.settings.archive.pad = true;
    }

    /// The AV1 preset on a machine whose ffmpeg has no SVT-AV1 and no AV1 on the card.
    pub fn av1(s: &mut State) {
        clips(s);
        s.x.pick_target("av1-10mb");
        s.doc.target = "av1-10mb".into();
        s.x.group = 3;
        s.x.more_formats = true;
        s.x.caps = Some(targets::EncoderSet::of(&["libx264", "libx265", "libvpx", "libvpx-vp9", "libaom-av1"]));
        s.sheet = Sheet::Export;
    }

    pub fn running(s: &mut State) {
        clips(s);
        let Some(r) = recipe(s) else { return };
        let ids = r.ids();
        let names = (1..=ids.len()).map(|n| format!("Sunset over the bay-{n:02}.mp4")).collect();
        let job = new_job(1, "3 clips".into(), r, ids, names, "discord-free".into());
        s.x.jobs.push(Job { step: "Clip 2 of 3 · pass 2".into(), frac: 0.63, eta: Some(7.0), at: 1, ..job });
    }

    /// An export waiting for a subtitle track to be copied out of its video.
    pub fn reading(s: &mut State) {
        running(s);
        if let Some(j) = s.x.jobs.first_mut() {
            (j.step, j.frac, j.eta, j.at) = ("Reading subtitles…".into(), 0.0, None, 0);
        }
    }

    /// The sheet again while those clips export: the button shows the progress.
    pub fn running_sheet(s: &mut State) {
        running(s);
        s.sheet = Sheet::Export;
    }

    /// Another format picked while the clips export, and Export pressed.
    pub fn ask_running(s: &mut State) {
        running(s);
        s.x.pick_target("4chan-wsg");
        s.doc.target = "4chan-wsg".into();
        let Some(r) = recipe(s) else { return };
        let ids = r.ids();
        let spec = ExportSpec { clips: vec![], sequence: false, joins: Default::default(), target: r.target.clone(), out_dir: r.out_dir.clone(), base_name: String::new(), names: vec![], threads: 0, grid: None, name_by_time: false, replace: vec![], soundtrack: None };
        s.x.question = Some(Question::Running { plans: vec![Plan { recipe: r, spec, clips: ids, name: "3 clips".into(), replaces: vec![] }], jobs: vec![1] });
        s.sheet = Sheet::Ask;
    }

    /// Some of the files are there already.
    pub fn ask_exists(s: &mut State) {
        clips(s);
        let Some(r) = recipe(s) else { return };
        let ids = r.ids();
        let spec = ExportSpec { clips: vec![], sequence: false, joins: Default::default(), target: r.target.clone(), out_dir: PathBuf::from("/demo/Videos/Hasami"), base_name: String::new(), names: vec![], threads: 0, grid: None, name_by_time: false, replace: vec![], soundtrack: None };
        let files = (1..=6).map(|n| format!("Sunset over the bay-{n:02}.mp4")).collect();
        s.x.question = Some(Question::Exists { plans: vec![Plan { recipe: r, spec, clips: ids, name: "6 clips".into(), replaces: vec![] }], files });
        s.sheet = Sheet::Ask;
    }

    /// Several clips finished: listed, with one Open folder.
    pub fn done_many(s: &mut State) {
        clips(s);
        let files: Vec<PathBuf> = (1..=7).map(|n| PathBuf::from(format!("/demo/Videos/Hasami/Sunset over the bay-{n:02}.mp4"))).collect();
        s.toast_files(ToastKind::Ok, "Exported 7 clips", "38.4 MB in ~/Videos/Hasami · copied to the clipboard", files, true);
    }

    pub fn done(s: &mut State) {
        clips(s);
        s.toast_file("Exported · 8.7 MB of 10 MB", "Sun touches the ridge.mp4 · 1280×720 · 5.8 s · copied to the clipboard", PathBuf::from("/tmp/hasami/Sun touches the ridge.mp4"));
        s.toasts[0].until = None;
    }

    pub fn failed(s: &mut State) {
        clips(s);
        s.error_toast("Export failed: ffmpeg has no encoder libvpx-vp9", "Unknown encoder 'libvpx-vp9'\nError opening output files: Encoder not found");
        s.toasts[0].until = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(id: u64, start: f64) -> (u64, ClipJob) {
        let c = ClipJob {
            source: PathBuf::from("/v/a.mp4"),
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
        (id, c)
    }

    fn recipe(target: &str, merge: Merge, ids: &[u64]) -> Recipe {
        let t = targets::builtin().into_iter().find(|t| t.id == target).unwrap();
        Recipe { merge, target: t, joins: Default::default(), grid: None, out_dir: PathBuf::from("/out"), name_by_time: false, clips: ids.iter().map(|&i| clip(i, i as f64 * 10.0)).collect(), soundtrack: None }
    }

    fn job(id: u64, r: Recipe) -> Job {
        let ids = r.ids();
        let names = ids.iter().map(|i| format!("a-{i:02}.mp4")).collect();
        new_job(id, "x".into(), r, ids, names, "t".into())
    }

    #[test]
    fn pressing_export_again_never_doubles_a_running_export() {
        let jobs = [job(1, recipe("discord-free", Merge::Separate, &[1, 2, 3]))];
        let ask = |r: &Recipe| clash(jobs.iter(), r);
        assert_eq!(ask(&recipe("discord-free", Merge::Separate, &[1, 2, 3])), Clash::Already);
        assert_eq!(ask(&recipe("discord-free", Merge::Separate, &[2])), Clash::Already);
        assert_eq!(ask(&recipe("discord-free", Merge::Separate, &[1, 2, 3, 4])), Clash::Part(vec![4]));
        assert_eq!(ask(&recipe("discord-free", Merge::Separate, &[7])), Clash::Free);
        // Another format of the same clips (the live incident: MP4, then WebM): asked.
        assert_eq!(ask(&recipe("4chan-wsg", Merge::Separate, &[1, 2, 3])), Clash::Differs { jobs: vec![1], rest: vec![1, 2, 3] });
        // The same clips as one sequence is another export too; other clips are not.
        assert_eq!(ask(&recipe("discord-free", Merge::Sequence, &[1, 2, 3])), Clash::Differs { jobs: vec![1], rest: vec![1, 2, 3] });
        assert_eq!(ask(&recipe("discord-free", Merge::Sequence, &[1, 2])), Clash::Free);
        // A trimmed clip is not what is being made.
        let mut trimmed = recipe("discord-free", Merge::Separate, &[1, 2, 3]);
        trimmed.clips[1].1.end += 1.0;
        assert_eq!(ask(&trimmed), Clash::Differs { jobs: vec![1], rest: vec![2] });
    }

    #[test]
    fn once_both_formats_run_either_is_already_exporting() {
        let jobs = [job(1, recipe("discord-free", Merge::Separate, &[1, 2])), job(2, recipe("4chan-wsg", Merge::Separate, &[1, 2]))];
        for t in ["discord-free", "4chan-wsg"] {
            assert_eq!(clash(jobs.iter(), &recipe(t, Merge::Separate, &[1, 2])), Clash::Already, "{t}");
        }
    }

    #[test]
    fn a_stopping_export_holds_nothing() {
        let mut j = job(1, recipe("discord-free", Merge::Separate, &[1, 2]));
        j.cancelling = true;
        assert_eq!(clash([j].iter(), &recipe("discord-free", Merge::Separate, &[1, 2])), Clash::Free);
    }

    #[test]
    fn progress_counts_files_and_marks_what_is_left() {
        let mut x = Exports::new();
        assert_eq!(x.progress_label(), None);
        let mut j = job(1, recipe("discord-free", Merge::Separate, &[1, 2, 3]));
        j.at = 1;
        x.jobs.push(j);
        assert_eq!(x.progress_label().as_deref(), Some("Exporting… 2/3"));
        assert_eq!(x.exporting(), HashMap::from([(2, true), (3, false)]));
        let mut one = job(2, recipe("discord-free", Merge::Sequence, &[8, 9]));
        one.names.truncate(1);
        one.frac = 0.4;
        x.jobs = vec![one];
        assert_eq!(x.progress_label().as_deref(), Some("Exporting… 40%"));
        assert_eq!(x.exporting(), HashMap::from([(8, true), (9, true)]));
    }

    #[test]
    fn names_make_way_for_running_exports_and_sources() {
        let names: Vec<String> = ["a-01.mp4", "a-02.mp4", "a-03.mp4"].map(String::from).to_vec();
        let reserved = HashSet::from(["a-01.mp4".to_string()]);
        let there = |n: &str| n == "a-02.mp4" || n == "a-03.mp4";
        let s = settle(&names, &reserved, there, |n| n == "a-03.mp4");
        // 01 will be written by a running export, 03 is a video of the project: both get a
        // number at once; 02 is an ordinary file, to ask about.
        assert_eq!(s.names, ["a-01 (2).mp4", "a-02.mp4", "a-03 (2).mp4"]);
        assert_eq!(s.existing, [1]);
        assert_eq!(numbered(&s, &reserved, there), ["a-01 (2).mp4", "a-02 (2).mp4", "a-03 (2).mp4"]);
    }

    #[test]
    fn keeping_the_new_clips_keeps_their_names() {
        let r = recipe("discord-free", Merge::Separate, &[1, 2, 3]);
        let spec = ExportSpec { clips: r.clips.iter().map(|c| c.1.clone()).collect(), sequence: false, joins: Default::default(), target: r.target.clone(), out_dir: r.out_dir.clone(), base_name: "a".into(), names: vec!["a-01.mp4".into(), "a-02.mp4".into(), "a-03.mp4".into()], threads: 0, grid: None, name_by_time: false, replace: vec![], soundtrack: None };
        let mut p = Plan { clips: r.ids(), recipe: r, spec, name: String::new(), replaces: vec![] };
        p.keep(&[1, 3]);
        assert_eq!(p.clips, [1, 3]);
        assert_eq!(p.spec.names, ["a-01.mp4", "a-03.mp4"]);
        assert_eq!(p.spec.clips.iter().map(|c| c.start).collect::<Vec<_>>(), [10.0, 30.0]);
    }

    #[test]
    fn finished_exports_stay_until_dismissed_and_list_their_files() {
        let mut s = State::new(rune::NativeSurface::new(), std::sync::Arc::new(crate::preview::Live2::new()));
        let out = |n: u32| Output { path: PathBuf::from(format!("/out/a-{n:02}.mp4")), bytes: 1000, duration: 3.0, width: 640, height: 360, warning: None };
        announce(&mut s, None, &[out(1)], "discord-free");
        announce(&mut s, None, &(1..=6).map(out).collect::<Vec<_>>(), "discord-free");
        assert!(s.toasts.iter().all(|t| t.until.is_none()));
        assert_eq!((s.toasts[0].file.is_some(), s.toasts[0].files.len()), (true, 0));
        assert_eq!((s.toasts[1].title.as_str(), s.toasts[1].files.len()), ("Exported 6 clips", 6));
        assert_eq!(listed(&s.toasts[1].files, 4), ["a-01.mp4", "a-02.mp4", "a-03.mp4", "a-04.mp4", "and 2 more"]);
        // Passing messages make room for each other, never pushing a finished export out.
        for i in 0..6 {
            s.toast(ToastKind::Info, format!("note {i}"), "");
        }
        assert_eq!(s.toasts.len(), 4);
        assert_eq!(s.toasts.iter().filter(|t| t.until.is_none()).count(), 2);
        for n in 10..16 {
            announce(&mut s, None, &[out(n)], "discord-free");
        }
        assert_eq!(s.toasts.len(), 4);
        assert!(s.toasts.iter().all(|t| t.until.is_none()));
        assert!(s.toasts[3].detail.starts_with("a-15.mp4"));
        s.toast(ToastKind::Info, "over four finished ones", "");
        assert_eq!(s.toasts.len(), 5);
        s.toast(ToastKind::Info, "and another", "");
        assert_eq!(s.toasts.len(), 5);
        assert_eq!(s.toasts[4].title, "and another");
    }

    #[test]
    fn open_folder_takes_the_folder_that_holds_them_all() {
        let f = |p: &str| PathBuf::from(p);
        assert_eq!(common_folder(&[f("/o/a.mp4"), f("/o/b.mp4")]), f("/o"));
        assert_eq!(common_folder(&[f("/o/x/a.mp4"), f("/o/y/z/b.mp4"), f("/o/c.mp4")]), f("/o"));
        assert_eq!(common_folder(&[]), f(""));
    }
}
