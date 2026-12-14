//! Analysis glue: scene detection on a worker thread (markers on the ruler, "Clips from
//! scenes", "Split at scenes"), WebmGenerator's representative scene centres, loud sections
//! from the waveform (ghost ranges that become clips), and the user's own markers.
//!
//! Every analysis runs only inside the selected clip, or inside an in point and the playhead
//! when an in point is waiting, as WebmGenerator's "use the selected range"; with neither it
//! takes the whole source.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use hasami_core::analyse::{self, ScanOpts, SceneScan};
use hasami_core::cache::{FileId, SceneMemory, Store};
use hasami_core::sceneclip::{self, Known, Pick, Why};
use hasami_media::thumbs::WAVE_RATE;

use crate::state::{State, ToastKind};
use hasami_core::analyse::Bars;

/// What a finished scan is for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Then {
    /// Only remember the cuts (blue marks on the ruler).
    Nothing,
    /// Split the selected clip at them, or make clips from the scenes.
    Split,
    /// One clip per scene, at most the Clip length long.
    Clips,
    /// Not a scene scan: the representative centres, as clips.
    Centres,
    /// "Clip this scene" (`G`) at this playhead time: a scan around it only, then the clip.
    /// `true`: Shift+G, the whole scene whatever its length.
    Here(f64, bool),
}

/// An analysis scan in progress for one source.
pub struct Scan {
    pub frac: f32,
    pub cancel: Arc<AtomicBool>,
    pub then: Then,
    /// Tells this scan from the one that replaced it: a scan that was cancelled answers late.
    pub token: u64,
    /// `G`: the stretch around the playhead being read, growing as the search widens.
    pub window: Option<(f64, f64)>,
}

/// Where `G` was pressed, while its search runs.
impl Scan {
    pub fn here(&self) -> Option<f64> {
        match self.then {
            Then::Here(at, _) => Some(at),
            _ => None,
        }
    }
}

/// Whether `G` pressed at `at` is the search already running from `from` (reading `window`):
/// within a second of it, or inside the stretch being read.
pub fn same_search(from: f64, window: Option<(f64, f64)>, at: f64) -> bool {
    (at - from).abs() <= 1.0 || window.is_some_and(|(a, b)| at >= a && at <= b)
}

static NEXT_TOKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl Scan {
    /// "Finding scenes", "Finding scene centres", "Finding scene" (`G`).
    pub fn label(&self) -> &'static str {
        match self.then {
            Then::Centres => "Finding scene centres",
            Then::Here(..) => "Finding scene… Esc stops",
            _ => "Finding scenes",
        }
    }
}

impl Drop for Scan {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
}

/// Loud sections shorter than this are noise, not moments.
const LOUD_MIN: f64 = 1.0;
/// At most this many loud sections are suggested.
const LOUD_MAX: usize = 8;

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The stretches the analysis looks at: inside each selected clip of the shown source, else
/// the in point to the playhead when an in point is waiting; empty = the whole source.
/// Overlapping stretches are joined.
pub fn analysis_range(s: &State) -> Vec<(f64, f64)> {
    let Some(cur) = s.cur else { return Vec::new() };
    let mut v: Vec<(f64, f64)> = s.sel.iter().chain(&s.also).filter_map(|id| s.doc.clip(*id)).filter(|c| c.source == cur).map(|c| (c.start, c.end)).collect();
    if v.is_empty() {
        let Some(a) = s.pending_in else { return v };
        let t = s.quantize(s.now());
        if t > a + 0.5 {
            v.push((a, t));
        }
    }
    analyse::merge_ranges(v)
}

/// The one stretch that holds all of `ranges`; `None` for the whole source.
fn hull(ranges: &[(f64, f64)]) -> Option<(f64, f64)> {
    let first = ranges.first()?;
    Some(ranges.iter().fold(*first, |(a, b), r| (a.min(r.0), b.max(r.1))))
}

/// Where it worked, for toasts: " in the whole video", " inside the selected clip(s)", …
fn range_note(s: &State, ranges: &[(f64, f64)]) -> String {
    if ranges.is_empty() {
        return " in the whole video".into();
    }
    let n = s.sel.iter().chain(&s.also).filter(|id| s.doc.clip(**id).is_some_and(|c| Some(c.source) == s.cur)).count();
    match n {
        0 => " between the in point and the playhead".into(),
        1 => " inside the selected clip".into(),
        _ => " inside the selected clips".into(),
    }
}

/// Adds the clips of `new` that aren't already there (both ends within 0.1 s of a clip of
/// the same source), and returns their ids.
fn add_fresh(s: &mut State, id: u64, new: &[(f64, f64)]) -> Vec<u64> {
    let have: Vec<(f64, f64)> = s.doc.clips.iter().filter(|c| c.source == id).map(|c| (c.start, c.end)).collect();
    let fresh = analyse::fresh_ranges(&have, new);
    let mut made = Vec::new();
    s.edit(|d| {
        for (a, b) in &fresh {
            if let Some(c) = d.add_clip(id, *a, *b) {
                made.push(c);
            }
        }
    });
    made
}

/// The toast after clips were made (or not): where, how many, and Show.
fn made_toast(s: &mut State, made: Vec<u64>, what: &str, note: &str, extra: &str) {
    if made.is_empty() {
        s.toast(ToastKind::Info, format!("No new clips{note}"), format!("Nothing new {what}: those clips already exist."));
        return;
    }
    s.select(made.first().copied());
    s.toast_clips(format!("{} {what}{note}", plural(made.len(), "clip", "clips")), format!("Delete the ones you don't want.{extra}"), made);
}

fn covers(have: (f64, f64), need: (f64, f64)) -> bool {
    have.0 <= need.0 + 1e-6 && have.1 >= need.1 - 1e-6
}

/// What a finished scan of one kind hands back.
enum Found {
    Scenes(SceneScan),
    /// The clips around the centres (already inside their ranges), the ranges too short for
    /// any, and where it worked.
    Centres(Vec<(f64, f64)>, usize, String),
    /// What a scan around the playhead read (`G`), and how long it took (seconds).
    Local(sceneclip::Found, f64),
}

/// The scan finished for source `id`.
fn scan_done(s: &mut State, id: u64, scan: Scan, found: Found) {
    let then = scan.then;
    drop(scan);
    if let Some(m) = s.media.get_mut(&id) {
        m.scan = None;
    }
        match found {
        Found::Centres(clips, skipped, note) => centres_found(s, id, clips, skipped, &note),
        Found::Local(f, secs) => {
            hasami_core::log::info(format!("clip this scene: read {:.0} s of the source around the playhead in {secs:.1} s ({} cut(s), {} soft edge(s))", f.read, f.cuts.len(), f.soft.len()));
            merge_local(s, id, &f);
            if let Then::Here(at, whole) = then {
                clip_scene_at(s, at, whole);
            }
        }
        Found::Scenes(sc) => {
            let n = sc.cuts.len();
            hasami_core::log::info(format!("scene detection: {n} cut(s) in {:.1}–{:.1} s", sc.range.0, sc.range.1));
            // The cuts of this stretch replace the old ones there; the rest stay.
            let (lo, hi) = sc.range;
            let cuts: Vec<f64> = s.doc.source(id).map(|x| x.scenes.iter().copied().filter(|t| *t <= lo || *t >= hi).chain(sc.cuts.iter().copied()).collect()).unwrap_or_default();
            let mut cuts = cuts;
            cuts.sort_by(f64::total_cmp);
            cuts.dedup_by(|a, b| (*a - *b).abs() < 1e-3);
            s.edit(|d| {
                if let Some(src) = d.source_mut(id) {
                    src.scenes = cuts;
                    sceneclip::add_range(&mut src.scene_ranges, (lo, hi));
                }
            });
            if let Some(m) = s.media.get_mut(&id) {
                // Keep the broadest scan: a narrower one inside it adds nothing.
                if m.scene_scan.as_ref().is_none_or(|old| !(covers(old.range, sc.range) && old.range != sc.range)) {
                    m.scene_scan = Some(sc);
                }
            }
            remember_scenes(s, id);
            match then {
                Then::Nothing => {
                    let note = range_note(s, &analysis_range(s));
                    if n == 0 {
                        s.toast(ToastKind::Info, "No scene cuts found", format!("This part of the video looks like one continuous shot{note}."));
                    } else {
                        s.toast(ToastKind::Ok, format!("{} found{note}", plural(n, "scene cut", "scene cuts")), crate::kit::keys("They are the blue marks on the ruler. Ctrl+←/→ jumps between them; handles snap to them."));
                    }
                }
                Then::Split => split_at_scenes(s),
                Then::Clips => clips_from_scenes(s),
                Then::Here(at, whole) => clip_scene_at(s, at, whole),
                Then::Centres => {}
            }
        }
    }
}

fn scan_failed(s: &mut State, id: u64, e: String) {
    if let Some(m) = s.media.get_mut(&id) {
        m.scan = None;
    }
    s.error_toast("Scene detection failed", e);
}

/// What to scan, from the shown source: its path, length, picture rate and ffmpeg.
struct Target {
    id: u64,
    path: std::path::PathBuf,
    dur: f64,
    fps: f64,
    ffmpeg: std::path::PathBuf,
}

fn scan_target(s: &mut State, what: &str) -> Option<Target> {
    let src = s.cur_source()?;
    let (id, path, dur) = (src.id, src.path.clone(), src.duration());
    let fps = src.info.as_ref().map_or(0.0, |i| i.fps);
    if !src.info.as_ref().is_some_and(|i| i.has_video) {
        s.toast(ToastKind::Info, "No picture to analyse", format!("{what} needs a video."));
        return None;
    }
    let Some(ffmpeg) = s.tools.ffmpeg.clone() else {
        s.error_toast("ffmpeg isn't installed", format!("{what} needs ffmpeg."));
        return None;
    };
    if s.media.get(&id).is_some_and(|m| m.scan.is_some()) {
        return None;
    }
    Some(Target { id, path, dur, fps, ffmpeg })
}

/// Runs `work` on a worker thread (in the foreground when headless: scripted runs wait for the
/// answer) and hands its result to [`scan_done`]. `work` gets a progress callback and a window
/// callback (the stretch being read, for `G`).
type Work = Box<dyn FnOnce(&AtomicBool, &mut dyn FnMut(f32), &mut dyn FnMut((f64, f64))) -> Result<Option<Found>, String> + Send>;

fn run_scan(s: &mut State, t: Target, then: Then, range: Option<(f64, f64)>, work: impl FnOnce(&AtomicBool, &mut dyn FnMut(f32), &mut dyn FnMut((f64, f64))) -> Result<Option<Found>, String> + Send + 'static) {
    let work: Work = Box::new(work);
    let cancel = Arc::new(AtomicBool::new(false));
    let id = t.id;
    let token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    let window = if let Then::Here(at, _) = then { Some((at, at)) } else { None };
    if let Some(m) = s.media.get_mut(&id) {
        m.scan = Some(Scan { frac: 0.0, cancel: cancel.clone(), then, token, window });
    }
    hasami_core::log::info(format!("{}: {}{}", if then == Then::Centres { "scene centres" } else { "scene detection" }, t.path.display(), range.map_or(String::new(), |(a, b)| format!(" ({a:.1}–{b:.1} s)"))));
    // Only the scan that is still the current one answers: one that was cancelled and replaced
    // (G somewhere else) must not touch its successor.
    let mine = move |s: &State| s.media.get(&id).and_then(|m| m.scan.as_ref()).is_some_and(|sc| sc.token == token);
    let finish = move |s: &mut State, res: Result<Option<Found>, String>| {
        if !mine(s) {
            return;
        }
        match res {
            Ok(Some(found)) => {
                if let Some(scan) = s.media.get_mut(&id).and_then(|m| m.scan.take()) {
                    scan_done(s, id, scan, found);
                }
            }
            Ok(None) => {
                if let Some(m) = s.media.get_mut(&id) {
                    m.scan = None;
                }
            }
            Err(e) => scan_failed(s, id, e),
        }
    };
    if rune::is_headless() {
        let res = work(&cancel, &mut |_| {}, &mut |_| {});
        finish(s, res);
        return;
    }
    let Some(handle) = s.handle.clone() else { return };
    std::thread::spawn(move || {
        let h2 = handle.clone();
        let mut report = move |frac: f32| {
            h2.update_if(move |s: &mut State, tx| {
                tx.instant();
                if !mine(s) {
                    return false;
                }
                let Some(sc) = s.media.get_mut(&id).and_then(|m| m.scan.as_mut()) else { return false };
                let changed = (sc.frac * 100.0) as i32 != (frac * 100.0) as i32;
                sc.frac = frac;
                changed
            });
        };
        let h3 = handle.clone();
        let mut widen = move |w: (f64, f64)| {
            h3.update_if(move |s: &mut State, tx| {
                tx.instant();
                if !mine(s) {
                    return false;
                }
                let Some(sc) = s.media.get_mut(&id).and_then(|m| m.scan.as_mut()) else { return false };
                sc.window = Some(w);
                s.cur == Some(id)
            });
        };
        let res = work(&cancel, &mut report, &mut widen);
        handle.update(move |s: &mut State, tx| {
            tx.instant();
            finish(s, res);
        });
    });
}

fn start_scene_scan(s: &mut State, then: Then) {
    let range = hull(&analysis_range(s));
    scan_with_range(s, then, range);
}

fn scan_with_range(s: &mut State, then: Then, range: Option<(f64, f64)>) {
    let Some(t) = scan_target(s, "Scene detection") else { return };
    let (path, ffmpeg, whole) = (t.path.clone(), t.ffmpeg.clone(), range.unwrap_or((0.0, t.dur)));
    run_scan(s, t, then, range, move |cancel, report, _| {
        let scan = analyse::scan_scenes(&ffmpeg, &path, whole, ScanOpts::default(), cancel, report)?;
        Ok(scan.map(Found::Scenes))
    });
}

/// Finds the scene cuts of the current source (ffmpeg `scdet`), in the background; only
/// inside the selected clip when there is one. With `then_split` it splits or makes clips as
/// soon as they are known.
pub fn detect_scenes(s: &mut State, then_split: bool) {
    start_scene_scan(s, if then_split { Then::Split } else { Then::Nothing });
}

pub fn cancel_scan(s: &mut State) {
    if let Some(m) = s.cur.and_then(|id| s.media.get_mut(&id)) {
        m.scan = None;
    }
}

/// Esc while `G` looks for the scene: stops it. False when there is no such scan.
pub fn cancel_scene_search(s: &mut State) -> bool {
    let busy = s.cur.and_then(|id| s.media.get(&id)).and_then(|m| m.scan.as_ref()).is_some_and(|sc| matches!(sc.then, Then::Here(..)));
    if busy {
        cancel_scan(s);
        s.toast(ToastKind::Info, "Stopped looking for the scene", "What was read so far is kept for the next G.");
    }
    busy
}

/// With a clip selected: the clip is cut at every scene cut inside it (the scene scan looks
/// only inside it). With none: [`clips_from_scenes`].
pub fn split_at_scenes(s: &mut State) {
    let Some(src) = s.cur_source() else { return };
    let (id, cuts) = (src.id, src.scenes.clone());
    let Some(clip) = s.sel_clip().filter(|c| c.source == id).map(|c| (c.id, c.start, c.end)) else {
        clips_from_scenes(s);
        return;
    };
    let (clip, a, b) = clip;
    let inside = cuts.iter().any(|t| *t > a + 1e-3 && *t < b - 1e-3);
    let scanned = s.media.get(&id).and_then(|m| m.scene_scan.as_ref()).is_some_and(|sc| covers(sc.range, (a, b)));
    if !inside && !scanned {
        start_scene_scan(s, Then::Split);
        return;
    }
    let mut pieces = Vec::new();
    s.edit(|d| pieces = d.split_at_all(clip, &cuts));
    if pieces.len() > 1 {
        s.toast_undo(ToastKind::Ok, format!("Split into {}", plural(pieces.len(), "clip", "clips")), "One per scene.");
    } else {
        s.toast(ToastKind::Info, "No scene cut inside this clip", "");
    }
}

/// One clip per scene, each at most the Clip length long: a scene that fits is taken whole, a
/// longer one gets its busiest stretch of that length (the highest mean frame difference).
/// Scenes under 1.5 s are skipped. Looks only inside the selected clip (or the in point to the
/// playhead), else the whole source; scans first when the scenes there aren't known yet.
pub fn clips_from_scenes(s: &mut State) {
    let Some(src) = s.cur_source() else { return };
    let (id, dur) = (src.id, src.duration());
    let ranges = analysis_range(s);
    let need = hull(&ranges).unwrap_or((0.0, dur));
    let Some(sc) = s.media.get(&id).and_then(|m| m.scene_scan.clone()).filter(|sc| covers(sc.range, need)) else {
        start_scene_scan(s, Then::Clips);
        return;
    };
    let len = s.x.settings.clip_len();
    let each = if ranges.is_empty() { vec![need] } else { ranges.clone() };
    let mut made_ranges = Vec::new();
    for r in &each {
        made_ranges.extend(analyse::scene_clips(&sc.cuts, *r, Some(&sc.activity), len));
    }
    let cut_down = made_ranges.iter().filter(|(a, b)| (b - a - len).abs() < 1e-6).count();
    hasami_core::log::info(format!("scene clips: {} clip(s) of at most {len} s; {cut_down} long scene(s) cut to their busiest stretch (highest mean frame difference)", made_ranges.len()));
    // A scene that fills the whole selected clip is that clip again: dropped as a duplicate.
    let made = add_fresh(s, id, &made_ranges);
    let note = range_note(s, &ranges);
    let more = if cut_down > 0 { format!(" {} longer scene{} cut to the busiest {} s.", cut_down, if cut_down == 1 { " was" } else { "s were" }, crate::kit::secs_plain(len)) } else { String::new() };
    made_toast(s, made, "from the scenes", &note, &more);
}

/// The length of the source `G` works with: ffprobe's, else mpv's.
fn scene_dur(s: &State, id: u64) -> f64 {
    let d = s.doc.source(id).map_or(0.0, |x| x.duration());
    if d > 0.0 { d } else { s.dur() }
}

/// What is known of source `id`'s cuts: the saved cuts and where they are complete (a project
/// from before that was kept, with cuts: the whole source), and this session's soft edges.
fn known(s: &State, id: u64, dur: f64) -> Known {
    let Some(src) = s.doc.source(id) else { return Known::default() };
    let ranges = if src.scene_ranges.is_empty() && !src.scenes.is_empty() { vec![(0.0, dur)] } else { src.scene_ranges.clone() };
    let soft = s.media.get(&id).map(|m| m.soft.clone()).unwrap_or_default();
    Known { cuts: src.scenes.clone(), ranges, soft }
}

/// Keeps what a scan around the playhead read: the cuts and where they are complete go into
/// the source (saved, the ruler's blue marks, reused by the next `G` and the full scan), the
/// soft edges into this session's cache.
fn merge_local(s: &mut State, id: u64, f: &sceneclip::Found) {
    let dur = scene_dur(s, id);
    let mut k = known(s, id, dur);
    k.merge(f);
    if !f.cuts.is_empty() || s.doc.source(id).is_some_and(|x| x.scene_ranges != k.ranges) {
        s.edit(|d| {
            if let Some(src) = d.source_mut(id) {
                src.scenes = k.cuts.clone();
                src.scene_ranges = k.ranges.clone();
            }
        });
    }
    if let Some(m) = s.media.get_mut(&id) {
        m.soft = k.soft;
    }
    remember_scenes(s, id);
}

/// What is known of source `id`'s cuts, for the cache.
fn scene_memory(s: &State, id: u64) -> Option<SceneMemory> {
    let src = s.doc.source(id)?;
    let k = known(s, id, src.duration());
    let scan = s.media.get(&id).and_then(|m| m.scene_scan.clone());
    Some(SceneMemory { cuts: k.cuts, ranges: k.ranges, soft: k.soft, scan })
}

/// Keeps the cuts found in source `id` for the next time its file is opened, in any project.
fn remember_scenes(s: &State, id: u64) {
    // Unit tests don't write into the user's cache.
    if cfg!(test) {
        return;
    }
    let (Some(src), Some(memory)) = (s.doc.source(id), scene_memory(s, id)) else { return };
    let Some(file) = FileId::of(&src.path) else { return };
    if rune::is_headless() {
        Store::user().put_scenes(&file, &memory);
    } else {
        std::thread::spawn(move || Store::user().put_scenes(&file, &memory));
    }
}

/// Cuts found in an earlier session come back to source `id`: where the project doesn't know
/// them yet. Not an undo step.
pub fn restore_scenes(s: &mut State, id: u64, memory: SceneMemory) {
    let Some(src) = s.doc.source(id) else { return };
    let path = src.path.clone();
    let mut k = known(s, id, src.duration());
    let mut added = false;
    for r in &memory.ranges {
        for gap in sceneclip::missing(&k.ranges, *r) {
            k.cuts.extend(memory.cuts.iter().copied().filter(|c| *c >= gap.0 && *c <= gap.1));
            sceneclip::add_range(&mut k.ranges, gap);
            added = true;
        }
    }
    k.cuts.sort_by(f64::total_cmp);
    k.cuts.dedup_by(|a, b| (*a - *b).abs() < 1e-3);
    if added {
        if let Some(src) = s.doc.source_mut(id) {
            src.scenes = k.cuts.clone();
            src.scene_ranges = k.ranges.clone();
        }
        s.history.cuts_restored(&path, &k.cuts, &k.ranges);
        s.autosave_now();
    }
    let Some(m) = s.media.get_mut(&id) else { return };
    for r in &memory.soft.ranges {
        for gap in sceneclip::missing(&m.soft.ranges, *r) {
            m.soft.add_all(gap, memory.soft.edges.iter().copied(), memory.soft.frames.iter().copied(), memory.soft.levels.iter().copied());
        }
    }
    if m.scene_scan.is_none() {
        m.scene_scan = memory.scan;
    }
}

/// "Clip this scene" (`G`): a clip of the scene the playhead is in. A scene up to the Scene
/// clip max is taken whole, cut to cut; a longer one is cut at pauses in the sound or changes
/// in the picture around the playhead (at least the Scene clip min), else the max centred on
/// the playhead. When the cuts there aren't known yet, only the stretch around the playhead is
/// scanned, growing until there is a cut on each side, or 5 minutes each side: with no cut by
/// then, the Scene clip max centred on the playhead (and a toast says so). G again at the same
/// spot while it searches does nothing; G somewhere else restarts the search there.
pub fn clip_this_scene(s: &mut State) {
    clip_scene(s, false);
}

/// Shift+G: the whole scene, cut to cut, whatever its length.
pub fn clip_whole_scene(s: &mut State) {
    clip_scene(s, true);
}

fn clip_scene(s: &mut State, whole: bool) {
    let Some(id) = s.cur_source().map(|x| x.id) else { return };
    let dur = scene_dur(s, id);
    let at = s.now().clamp(0.0, dur);
    let k = known(s, id, dur);
    let (min, max) = (s.x.settings.scene_min(), s.x.settings.scene_max());
    // Settled, or searched as far as G goes (5 minutes each side) with no scene end on a side.
    if sceneclip::decide(&k, at, dur, min, max, whole).is_some() {
        clip_scene_at(s, at, whole);
        return;
    }
    // A search already running for this source: the same one (pressed again at the same spot, or
    // inside what it reads) goes on; G somewhere else stops it and starts anew.
    if let Some(sc) = s.media.get(&id).and_then(|m| m.scan.as_ref()) {
        match sc.here() {
            Some(from) if !same_search(from, sc.window, at) => cancel_scan(s),
            _ => return,
        }
    }
    let audio = s.doc.source(id).and_then(|x| x.info.as_ref()).is_some_and(|i| i.has_audio);
    let Some(t) = scan_target(s, "Clip this scene") else { return };
    let (path, ffmpeg) = (t.path.clone(), t.ffmpeg.clone());
    run_scan(s, t, Then::Here(at, whole), Some((at, at)), move |cancel, report, widen| {
        let began = std::time::Instant::now();
        let f = sceneclip::find_scene_with(&ffmpeg, &path, at, dur, min, audio, &k, ScanOpts::default(), cancel, widen, report)?;
        Ok(f.map(|f| Found::Local(f, began.elapsed().as_secs_f64())))
    });
}

/// What the toast says about the clip's length.
fn pick_text(p: &Pick) -> (String, String) {
    let len = crate::kit::tc_short(p.len());
    let scene = crate::kit::tc_short(p.scene.1 - p.scene.0);
        match p.why {
        Why::Whole => (format!("Clip of this scene: whole scene {len}"), "Cut to cut.".to_string()),
        Why::Uncapped => (format!("Clip of the whole scene: {len}"), "Cut to cut, however long.".to_string()),
        Why::Soft { .. } => (format!("Scene {scene}, cut at {}: {len}", p.edges_text()), "Longer than the longest scene clip. Shift+G takes all.".to_string()),
        Why::Centred => (format!("Scene {scene}: {len} around the playhead"), "Nothing to cut at. Shift+G takes the whole scene.".to_string()),
        Why::NoCut => ("No scene cut near the playhead".to_string(), format!("Made a {len} clip around it.")),
    }
}

fn clip_scene_at(s: &mut State, at: f64, whole: bool) {
    let Some(id) = s.cur_source().map(|x| x.id) else { return };
    let dur = scene_dur(s, id);
    let k = known(s, id, dur);
    let Some(pick) = sceneclip::decide(&k, at, dur, s.x.settings.scene_min(), s.x.settings.scene_max(), whole) else {
        s.toast(ToastKind::Info, "The scene wasn't found", "Press G again to keep looking.");
        return;
    };
    let scene = pick.scene;
    hasami_core::log::info(format!("clip this scene at {at:.2} s: scene {:.2}–{:.2} s, clip {:.2}–{:.2} s ({:?})", scene.0, scene.1, pick.range.0, pick.range.1, pick.why));
    let (a, b) = pick.range;
    let a = s.quantize(a).max(0.0);
    let b = if b >= dur - 1e-3 { b.max(s.dur()) } else { s.quantize(b) };
    let have: Vec<(f64, f64)> = s.doc.clips.iter().filter(|c| c.source == id).map(|c| (c.start, c.end)).collect();
    if analyse::fresh_ranges(&have, &[(a, b)]).is_empty() {
        let same = |c: &hasami_core::project::Clip| (c.start - a).abs() <= analyse::SAME_CLIP && (c.end - b).abs() <= analyse::SAME_CLIP;
        let old = s.doc.clips.iter().find(|c| c.source == id && same(c)).map(|c| c.id);
        s.show_clips(&old.into_iter().collect::<Vec<_>>());
        s.toast(ToastKind::Info, "That scene is already a clip", "The clip is selected.");
        return;
    }
    let made = add_fresh(s, id, &[(a, b)]);
    if made.is_empty() {
        return;
    }
    s.show_clips(&made);
    let (title, body) = pick_text(&pick);
    s.toast_undo(ToastKind::Ok, title, body);
}

/// WebmGenerator's "representative scene centres": a clip of the Clip length around the most
/// typical frame of every three clip lengths of footage (ffmpeg's `thumbnail` filter on a
/// small copy). Only inside the selected clip or range.
pub fn representative_centres(s: &mut State) {
    let Some(dur) = s.cur_source().map(|x| x.duration()) else { return };
    let ranges = analysis_range(s);
    let len = s.x.settings.clip_len();
    let note = range_note(s, &ranges);
    let each = if ranges.is_empty() { vec![(0.0, dur)] } else { ranges.clone() };
    let (long, short): (Vec<_>, Vec<_>) = each.into_iter().partition(|r| analyse::holds_centres(*r, len));
    if long.is_empty() {
        s.toast(ToastKind::Info, "The selected clip is too short for scene centres", "Select a longer clip or nothing to use the whole video.");
        return;
    }
    let Some(t) = scan_target(s, "Scene centres") else { return };
    let skipped = short.len();
    let (path, ffmpeg, fps) = (t.path.clone(), t.ffmpeg.clone(), t.fps);
    run_scan(s, t, Then::Centres, hull(&ranges), move |cancel, report, _| {
        let mut clips = Vec::new();
        let n = long.len() as f32;
        for (i, r) in long.iter().enumerate() {
            let mut part = |f: f32| report((i as f32 + f) / n);
            let Some(centres) = analyse::representative_centres(&ffmpeg, &path, *r, fps, len, ScanOpts::default(), cancel, &mut part)? else { return Ok(None) };
            clips.extend(analyse::centre_clips(&centres, *r, len));
        }
        Ok(Some(Found::Centres(clips, skipped, note)))
    });
}

fn centres_found(s: &mut State, id: u64, clips: Vec<(f64, f64)>, skipped: usize, note: &str) {
    let len = s.x.settings.clip_len();
    hasami_core::log::info(format!("scene centres: {} clip(s) of {len} s, {skipped} range(s) too short", clips.len()));
    let made = add_fresh(s, id, &clips);
    let extra = if skipped > 0 { format!(" {} too short for scene centres: skipped.", plural(skipped, "selected clip was", "selected clips were")) } else { String::new() };
    made_toast(s, made, "around the scene centres", note, &extra);
}

/// Marks the loud stretches of the current source as suggestions on the waveform.
pub fn find_loud(s: &mut State) {
    let Some(id) = s.cur else { return };
    let ranges = analysis_range(s);
    let note = range_note(s, &ranges);
    let Some(m) = s.media.get_mut(&id) else { return };
    if m.wave.is_empty() || (!m.wave_done && m.busy) {
        let why = if m.busy { "The audio is still being read: try again in a moment." } else { "This source has no sound." };
        s.toast(ToastKind::Info, "No waveform yet", why);
        return;
    }
    // Only inside the selected clips, when there are any.
    let each = if ranges.is_empty() { vec![(0.0, m.wave.len() as f64 / WAVE_RATE)] } else { ranges };
    let mut found: Vec<(f64, f64)> = Vec::new();
    for (a, b) in each {
        let from = ((a * WAVE_RATE) as usize).min(m.wave.len());
        let to = ((b * WAVE_RATE).ceil() as usize).clamp(from, m.wave.len());
        let offset = from as f64 / WAVE_RATE;
        found.extend(analyse::loud_sections(&m.wave[from..to], WAVE_RATE, LOUD_MIN, 0.6).into_iter().map(|(a, b)| (a + offset, b + offset)));
    }
    found.truncate(LOUD_MAX);
    let n = found.len();
    m.loud = found;
    if n == 0 {
        s.toast(ToastKind::Info, format!("Nothing stands out{note}"), "The sound is about as loud all the way through.");
    } else {
        s.toast(ToastKind::Ok, format!("{} found{note}", plural(n, "loud section", "loud sections")), "They are outlined on the waveform. Click one to make it a clip, or use \"Clips from loud sections\".");
    }
}

/// Turns one suggestion (by index) into a clip, or all of them.
pub fn accept_loud(s: &mut State, which: Option<usize>) {
    let Some(id) = s.cur else { return };
    let Some(m) = s.media.get_mut(&id) else { return };
    let take: Vec<(f64, f64)> = match which {
        Some(i) if i < m.loud.len() => vec![m.loud.remove(i)],
        Some(_) => return,
        None => std::mem::take(&mut m.loud),
    };
    if take.is_empty() {
        find_loud(s);
        return;
    }
    // A little air before and after, so the clip doesn't start on the bang.
    let padded: Vec<(f64, f64)> = take.iter().map(|(a, b)| ((a - 0.3).max(0.0), b + 0.3)).collect();
    let made = add_fresh(s, id, &padded);
    made_toast(s, made, "from the loud sections", "", "");
}

pub fn clear_loud(s: &mut State) {
    if let Some(m) = s.cur.and_then(|id| s.media.get_mut(&id)) {
        m.loud.clear();
    }
}

/// `M`: a marker at the playhead, or removes the one that is there.
pub fn toggle_marker(s: &mut State) {
    let Some(id) = s.cur else { return };
    let t = s.quantize(s.now());
    let fps = s.fps_now();
    let near = if fps > 0.0 { 0.6 / fps } else { 0.02 };
    s.edit(|d| {
        d.toggle_marker(id, t, near);
    });
}

pub fn clear_marks(s: &mut State) {
    let Some(id) = s.cur else { return };
    s.edit(|d| {
        if let Some(src) = d.source_mut(id) {
            src.markers.clear();
            src.scenes.clear();
            src.scene_ranges.clear();
        }
    });
    if let Some(m) = s.media.get_mut(&id) {
        m.soft = Default::default();
    }
}

impl State {
    /// Stops every scene scan (the window is closing).
    pub fn analysis_cancel_all(&mut self) {
        for m in self.media.values_mut() {
            m.scan = None;
        }
    }
}

// ───────── black bars ─────────

/// A black bar search in progress for one source.
pub struct BarScan {
    pub frac: f32,
    pub cancel: Arc<AtomicBool>,
    /// Crop the selected clip when the answer comes (the button), or only remember it (on open).
    pub apply: bool,
}

impl Drop for BarScan {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
}

/// "Remove black bars": crops the selected clip to the picture (one undo step) and shows the
/// handles to adjust it. Looks for the bars first when this source wasn't searched yet.
pub fn remove_bars(s: &mut State) {
    let Some(clip) = s.sel_clip() else {
        s.toast(ToastKind::Info, "Select a clip first", "The bars are cropped from the selected clip.");
        return;
    };
    let id = clip.source;
    match s.media.get(&id).and_then(|m| m.bars) {
        Some(b) => apply_bars(s, id, b),
        None => start_bars(s, id, true),
    }
}

/// Searches the source when it is opened, if the setting asks for it.
pub fn bars_on_open(s: &mut State, id: u64) {
    if s.x.settings.bars_on_open && s.media.get(&id).is_some_and(|m| m.bars.is_none() && m.bar_scan.is_none()) {
        start_bars(s, id, false);
    }
}

pub fn bars_busy(s: &State, id: u64) -> Option<f32> {
    s.media.get(&id).and_then(|m| m.bar_scan.as_ref()).map(|b| b.frac)
}

fn start_bars(s: &mut State, id: u64, apply: bool) {
    let Some(src) = s.doc.source(id) else { return };
    let Some(info) = src.info.clone().filter(|i| i.has_video && i.width > 0) else {
        if apply {
            s.toast(ToastKind::Info, "No picture to look at", "This source has no video, or it is still being read.");
        }
        return;
    };
    let path = src.path.clone();
    let Some(ffmpeg) = s.tools.ffmpeg.clone() else {
        if apply {
            s.error_toast("ffmpeg isn't installed", "Finding black bars needs ffmpeg.");
        }
        return;
    };
    let Some(m) = s.media.get_mut(&id) else { return };
    if let Some(sc) = m.bar_scan.as_mut() {
        // Already looking: the button makes the answer crop the clip.
        sc.apply |= apply;
        return;
    }
    let cancel = Arc::new(AtomicBool::new(false));
    m.bar_scan = Some(BarScan { frac: 0.0, cancel: cancel.clone(), apply });
    let frame = (info.width, info.height);
    let dur = info.duration;
    hasami_core::log::info(format!("black bars: {}", path.display()));
    if rune::is_headless() {
        let res = analyse::detect_bars(&ffmpeg, &path, 0.0, dur, frame, &cancel, |_| {});
        bars_done(s, id, res);
        return;
    }
    let Some(handle) = s.handle.clone() else { return };
    std::thread::spawn(move || {
        let h2 = handle.clone();
        let res = analyse::detect_bars(&ffmpeg, &path, 0.0, dur, frame, &cancel, move |frac| {
            h2.update_if(move |s: &mut State, tx| {
                tx.instant();
                let Some(sc) = s.media.get_mut(&id).and_then(|m| m.bar_scan.as_mut()) else { return false };
                sc.frac = frac;
                true
            });
        });
        handle.update(move |s: &mut State, tx| {
            tx.instant();
            bars_done(s, id, res);
        });
    });
}

fn bars_done(s: &mut State, id: u64, res: Result<Option<Bars>, String>) {
    let Some(scan) = s.media.get_mut(&id).and_then(|m| m.bar_scan.take()) else { return };
    match res {
        Ok(None) => {}
        Err(e) => {
            if scan.apply {
                s.error_toast("Finding black bars failed", e);
            } else {
                hasami_core::log::warn(format!("black bars: {e}"));
            }
        }
        Ok(Some(b)) => {
            hasami_core::log::info(format!("black bars: {}{}", b.summary(), if b.varies { " (they change across the video)" } else { "" }));
            if let Some(m) = s.media.get_mut(&id) {
                m.bars = Some(b);
            }
            if scan.apply {
                apply_bars(s, id, b);
            } else if b.rect.is_some() {
                let more = if b.varies { " They change across the video: check the crop." } else { "" };
                s.toast(ToastKind::Info, "Black bars found", format!("{}: new clips of this video start without them.{more}", b.summary()));
            }
        }
    }
}

/// Crops the selected clip (of source `id`) to the picture inside the bars.
fn apply_bars(s: &mut State, id: u64, b: Bars) {
    let Some(clip) = s.sel_clip().filter(|c| c.source == id).map(|c| c.id) else { return };
    let Some(crop) = b.crop() else {
        s.toast(ToastKind::Info, "No black bars found", "The picture fills the frame.");
        return;
    };
    s.edit(|d| {
        if let Some(c) = d.clip_mut(clip) {
            c.filters.crop = Some(crop);
        }
    });
    // Free handles: the picture's own shape is not one of the buttons'.
    s.crop_aspect = None;
    if s.crop_edit {
        s.apply_preview_filters();
    } else {
        s.toggle_crop_edit();
    }
    if b.varies {
        s.toast_undo(ToastKind::Warn, "Bars removed, but they change", format!("Most of the video is {}; some parts differ. Check the crop on the preview.", b.summary()));
    } else {
        s.toast_undo(ToastKind::Ok, format!("Black bars removed ({})", b.summary()), "Adjust the handles on the preview if needed.");
    }
}

#[cfg(test)]
pub fn add_fresh_for_test(s: &mut State, id: u64, new: &[(f64, f64)]) -> Vec<u64> {
    add_fresh(s, id, new)
}

#[cfg(test)]
mod cache_tests {
    use super::*;
    use crate::preview::Live2;

    #[test]
    fn remembered_cuts_come_back_where_the_project_has_none_and_survive_undo() {
        let mut s = State::new(rune::NativeSurface::new(), Arc::new(Live2::new()));
        let id = s.doc.add_source(std::path::PathBuf::from("/nowhere/film.mkv"));
        s.doc.source_mut(id).unwrap().info = Some(hasami_core::probe::MediaInfo { duration: 100.0, has_video: true, ..Default::default() });
        s.media.insert(id, Default::default());
        s.cur = Some(id);
        // The project knows 0–20 s already; the cache knows 0–60 s.
        s.edit(|d| {
            let x = d.source_mut(id).unwrap();
            x.scenes = vec![5.0];
            x.scene_ranges = vec![(0.0, 20.0)];
        });
        let memory = SceneMemory { cuts: vec![7.0, 30.0, 50.0], ranges: vec![(0.0, 60.0)], soft: sceneclip::SoftCache { ranges: vec![(0.0, 60.0)], ..Default::default() }, scan: None };
        restore_scenes(&mut s, id, memory.clone());
        // Where the project already knew, its own cuts stay.
        assert_eq!(s.doc.source(id).unwrap().scenes, vec![5.0, 30.0, 50.0]);
        assert_eq!(s.doc.source(id).unwrap().scene_ranges, vec![(0.0, 60.0)]);
        assert_eq!(s.media[&id].soft.ranges, vec![(0.0, 60.0)]);
        // A second time changes nothing.
        restore_scenes(&mut s, id, memory.clone());
        assert_eq!(s.doc.source(id).unwrap().scenes, vec![5.0, 30.0, 50.0]);
        // A source with nothing known, restored: an undo past it keeps the cuts.
        let b = s.doc.add_source(std::path::PathBuf::from("/nowhere/other.mkv"));
        s.history.source_added(s.doc.source(b).unwrap());
        s.edit(|d| {
            d.add_clip(id, 1.0, 2.0);
        });
        restore_scenes(&mut s, b, memory);
        s.undo();
        assert_eq!(s.doc.source(b).unwrap().scenes, vec![7.0, 30.0, 50.0]);
    }
}
