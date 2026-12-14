//! "Clip this scene" (`G`): the scene the playhead is in, found by scanning only around it, and
//! a clip whose length follows the content.
//!
//! - **Local scan.** The same `scdet` pass as the full scan (320 px, `fast_bilinear`, the card
//!   beside the CPU), but only over a window around the playhead: [`LOCAL_FIRST`] seconds on
//!   each side (15, then 45, 135, 405…: [`LOCAL_GROW`] times wider on a side that has no cut yet, until both sides
//!   have one or reach the ends of the source. What was read is remembered (the hard cuts and
//!   the stretches they are complete for, [`missing`]), so the next `G` and the full scan reuse
//!   it.
//! - **Soft edges.** The same decode also gives every frame's `scdet` score: changes below the
//!   cut threshold (a whip pan, a flash, a big move) are soft edges. An audio pass over the
//!   same stretch gives the loudness every 0.1 s: pauses and dips are soft edges too.
//! - **Length.** A scene up to the "Scene clip max" is taken whole. A longer one is cut at the
//!   best pair of edges ([`pick_clip`]) that holds the playhead, stays inside the scene and
//!   lasts between the min and the max; with none, the max centred on the playhead.
//!
//! WebmGenerator makes one sub-clip per scene, cut to cut, from a full-resolution
//! `select='gt(scene,0.3)'` pass over the whole file, with no cap. This keeps its cut-to-cut
//! clips for short scenes and adds the local scan and the soft edges for long ones.

use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::analyse::{self, Chunk, FrameSig, ScanOpts, SCENE_THRESHOLD};
use crate::jobs::{RunEnd, run_child};

/// The first window, each side of the playhead (seconds). Small on purpose: decoding is the
/// whole cost (a 4K second is ~0.1 s of work), most shots are short, and a side with no cut
/// yet grows fast.
pub const LOCAL_FIRST: f64 = 15.0;
/// How much wider each next window is, on a side that has no cut yet.
pub const LOCAL_GROW: f64 = 3.0;
/// "Clip this scene" looks no further than this from the playhead, each side (seconds). A scene
/// with no cut in 5 minutes is one long shot: the clip is made without it.
pub const LOCAL_CAP: f64 = 300.0;
/// A read stretch is cut into chunks of about this length, so the CPU and the card share it.
pub const LOCAL_CHUNK: f64 = 15.0;
/// A frame whose `scdet` score is at least this (and below the cut threshold) is a soft change.
pub const SOFT_SCORE: f32 = 3.0;
/// The loudness curve's step (seconds).
pub const AUDIO_STEP: f64 = 0.1;
/// "Scene clip max" and "min" defaults (seconds).
pub const DEFAULT_MAX: f64 = 60.0;
pub const DEFAULT_MIN: f64 = 10.0;
/// How far each side of a cut the shots are compared (seconds).
pub const SCENE_LOOK: f64 = 6.0;
/// A cut at least this strong (0–1) ends a scene.
pub const SCENE_BREAK: f32 = 0.5;
/// The playhead stays at least this far inside a soft-cut clip.
const KEEP_IN: f64 = 0.5;
/// Two ranges this close count as touching.
const JOIN: f64 = 0.05;

// ───────── ranges ─────────

/// Adds `r` to `ranges` (sorted, not overlapping), joining what overlaps or touches.
pub fn add_range(ranges: &mut Vec<(f64, f64)>, r: (f64, f64)) {
    if r.1 <= r.0 {
        return;
    }
    ranges.push(r);
    ranges.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<(f64, f64)> = Vec::with_capacity(ranges.len());
    for r in ranges.drain(..) {
        match out.last_mut() {
            Some(l) if r.0 <= l.1 + JOIN => l.1 = l.1.max(r.1),
            _ => out.push(r),
        }
    }
    *ranges = out;
}

/// The range of `ranges` that holds `t`.
pub fn span_at(ranges: &[(f64, f64)], t: f64) -> Option<(f64, f64)> {
    ranges.iter().copied().find(|r| r.0 - 1e-6 <= t && t <= r.1 + 1e-6)
}

/// The parts of `want` that no range covers (pieces shorter than 0.05 s left out).
pub fn missing(ranges: &[(f64, f64)], want: (f64, f64)) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    let mut at = want.0;
    for r in ranges {
        if r.1 <= at {
            continue;
        }
        if r.0 >= want.1 {
            break;
        }
        if r.0 > at {
            out.push((at, r.0.min(want.1)));
        }
        at = at.max(r.1);
        if at >= want.1 {
            break;
        }
    }
    if at < want.1 {
        out.push((at, want.1));
    }
    out.retain(|(a, b)| b - a >= JOIN);
    out
}

// ───────── where the scene is ─────────

/// The hard cuts known so far and the stretches they are complete for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Known {
    /// Cut times (sorted).
    pub cuts: Vec<f64>,
    /// Where every cut is known (sorted, joined).
    pub ranges: Vec<(f64, f64)>,
    /// Soft edges, and where they are known.
    pub soft: SoftCache,
}

/// The scene around `t`, when the cuts settle it: the last cut at or before `t` and the first
/// after it, inside the scanned stretch that holds `t`; the start or end of the source where
/// that stretch reaches it. `None` while a side is still open.
pub fn scene_known(cuts: &[f64], ranges: &[(f64, f64)], t: f64, dur: f64) -> Option<(f64, f64)> {
    let (lo, hi) = span_at(ranges, t)?;
    let a = match cuts.iter().copied().filter(|c| *c <= t + 1e-6 && *c >= lo - 1e-6 && *c > 1e-3).fold(None, |m: Option<f64>, c| Some(m.map_or(c, |m| m.max(c)))) {
        Some(c) => c,
        None if lo <= JOIN => 0.0,
        None => return None,
    };
    let b = match cuts.iter().copied().filter(|c| *c > t + 1e-6 && *c <= hi + 1e-6 && *c < dur - 1e-3).fold(None, |m: Option<f64>, c| Some(m.map_or(c, |m| m.min(c)))) {
        Some(c) => c,
        None if hi >= dur - JOIN => dur,
        None => return None,
    };
    Some((a, b.max(a)))
}

/// The stretches to read next to settle the scene around `t`: on each side that has no cut
/// yet, out to [`LOCAL_FIRST`] × [`LOCAL_GROW`]ⁿ seconds for the smallest `n` that reaches
/// something not read yet, minus what was read. Empty when the scene is known (or the whole
/// source was read).
pub fn next_reads(cuts: &[f64], ranges: &[(f64, f64)], t: f64, dur: f64) -> Vec<(f64, f64)> {
    next_reads_capped(cuts, ranges, t, dur, f64::INFINITY).map_or_else(Vec::new, |(_, gaps)| gaps)
}

/// [`next_reads`] with no window wider than `cap` each side of `t`: the reach that the reads
/// are for and the reads, or `None` when the scene is known, or nothing more may be read.
pub fn next_reads_capped(cuts: &[f64], ranges: &[(f64, f64)], t: f64, dur: f64, cap: f64) -> Option<(f64, Vec<(f64, f64)>)> {
    if scene_known(cuts, ranges, t, dur).is_some() || dur <= 0.0 {
        return None;
    }
    let (lo, hi) = span_at(ranges, t).unwrap_or((t, t));
    let left_open = !(lo <= JOIN || cuts.iter().any(|c| *c <= t + 1e-6 && *c >= lo - 1e-6 && *c > 1e-3));
    let right_open = !(hi >= dur - JOIN || cuts.iter().any(|c| *c > t + 1e-6 && *c <= hi + 1e-6 && *c < dur - 1e-3));
    let mut reach = LOCAL_FIRST.min(cap);
    loop {
        let a = if left_open { (t - reach).max(0.0) } else { t };
        let b = if right_open { (t + reach).min(dur) } else { t };
        let gaps = missing(ranges, (a, b));
        if !gaps.is_empty() {
            return Some((reach, gaps));
        }
        if (a <= 0.0 || !left_open) && (b >= dur || !right_open) || reach >= cap {
            return None;
        }
        reach = (reach * LOCAL_GROW).min(cap);
    }
}

/// The reaches a search goes through up to `cap`: 15, 45, 135, 300 s.
pub fn reach_plan(cap: f64) -> Vec<f64> {
    let mut v = vec![LOCAL_FIRST.min(cap)];
    while *v.last().unwrap() < cap {
        v.push((v.last().unwrap() * LOCAL_GROW).min(cap));
    }
    v
}

/// The scene around `t` for `G`: the one the cuts settle ([`scene_known`], `false`) or, when
/// `cap` was read each side and a side still has no cut, the stretch read: its ends stand in
/// for the missing cuts (`true`: no cut was found). `None` while more may still be read.
pub fn scene_or_capped(cuts: &[f64], ranges: &[(f64, f64)], t: f64, dur: f64, cap: f64) -> Option<((f64, f64), bool)> {
    if let Some(s) = scene_known(cuts, ranges, t, dur) {
        return Some((s, false));
    }
    if next_reads_capped(cuts, ranges, t, dur, cap).is_some() {
        return None;
    }
    let (lo, hi) = span_at(ranges, t)?;
    let a = cuts.iter().copied().filter(|c| *c <= t + 1e-6 && *c >= lo - 1e-6 && *c > 1e-3).fold(None, |m: Option<f64>, c| Some(m.map_or(c, |m| m.max(c)))).unwrap_or(if lo <= JOIN { 0.0 } else { lo });
    let b = cuts.iter().copied().filter(|c| *c > t + 1e-6 && *c <= hi + 1e-6 && *c < dur - 1e-3).fold(None, |m: Option<f64>, c| Some(m.map_or(c, |m| m.min(c)))).unwrap_or(if hi >= dur - JOIN { dur } else { hi });
    Some(((a, b.max(a)), true))
}

// ───────── soft edges ─────────

/// What makes a soft edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeKind {
    /// A hard scene cut (or the start or end of the source).
    Cut,
    /// A change below the cut threshold: a fast move, a flash.
    Change,
    /// The sound goes quiet.
    Pause,
    /// The sound drops for a moment.
    Dip,
    /// Nothing: the clip just ends there.
    Free,
    /// A cut between two shots of one scene.
    Shot,
}

impl EdgeKind {
    pub fn label(self) -> &'static str {
        match self {
            EdgeKind::Cut => "the scene cut",
            EdgeKind::Change => "a camera move",
            EdgeKind::Pause => "a pause",
            EdgeKind::Dip => "a quiet moment",
            EdgeKind::Free => "",
            EdgeKind::Shot => "a shot change",
        }
    }
}

/// A place a clip may start or end inside a scene.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Soft {
    /// Where a clip starting here starts (at the end of a pause: little silence at the top).
    pub start: f64,
    /// Where a clip ending here ends.
    pub end: f64,
    /// 0–1: how good a place it is.
    pub strength: f32,
    pub kind: EdgeKind,
}

impl Soft {
    fn at(t: f64, strength: f32, kind: EdgeKind) -> Soft {
        Soft { start: t, end: t, strength, kind }
    }
}

/// Soft edges found so far and where they are known.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SoftCache {
    pub ranges: Vec<(f64, f64)>,
    pub edges: Vec<Soft>,
    /// Every frame's score and look (sorted): the shots and how alike they are.
    pub frames: Vec<FrameSig>,
    /// The sound's level, `(time, dBFS)` every [`AUDIO_STEP`] (sorted; −120 for silence).
    pub levels: Vec<(f64, f32)>,
}

impl SoftCache {
    pub fn add(&mut self, range: (f64, f64), edges: impl IntoIterator<Item = Soft>) {
        self.add_all(range, edges, std::iter::empty(), std::iter::empty());
    }

    /// Replaces what is known in `range` with these edges, frames and levels.
    pub fn add_all(&mut self, range: (f64, f64), edges: impl IntoIterator<Item = Soft>, frames: impl IntoIterator<Item = FrameSig>, levels: impl IntoIterator<Item = (f64, f32)>) {
        let inside = |t: f64| t >= range.0 && t < range.1;
        self.edges.retain(|e| !inside(e.start));
        self.edges.extend(edges.into_iter().filter(|e| inside(e.start)));
        self.edges.sort_by(|a, b| a.start.total_cmp(&b.start));
        self.frames.retain(|f| !inside(f.t));
        self.frames.extend(frames.into_iter().filter(|f| inside(f.t)));
        self.frames.sort_by(|a, b| a.t.total_cmp(&b.t));
        self.levels.retain(|l| !inside(l.0));
        self.levels.extend(levels.into_iter().filter(|l| inside(l.0)));
        self.levels.sort_by(|a, b| a.0.total_cmp(&b.0));
        add_range(&mut self.ranges, range);
    }
}

// ───────── scenes from shots ─────────

/// A cut between shots and how much it ends a scene.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShotCut {
    /// Where the change starts (a burst of cut frames is one change, `at..end`).
    pub at: f64,
    pub end: f64,
    /// 0–1: how much it ends a scene ([`SCENE_BREAK`] and up do).
    pub strength: f32,
    /// Whether the strength is final: [`SCENE_LOOK`] seconds each side were read (or the
    /// source ends there).
    pub settled: bool,
}

/// The power mean of levels (dBFS) in `a..b`; `None` with none there.
fn mean_level(levels: &[(f64, f32)], a: f64, b: f64) -> Option<f32> {
    let v: Vec<f32> = levels.iter().filter(|(t, _)| *t >= a && *t < b).map(|(_, l)| *l).collect();
    if v.is_empty() {
        return None;
    }
    let p = v.iter().map(|l| 10f64.powf(f64::from(*l) / 10.0)).sum::<f64>() / v.len() as f64;
    Some((10.0 * p.max(1e-12).log10()) as f32)
}

/// How much each cut ends a scene, from what is read in `span` (`frames` and `levels` sorted,
/// absolute times; `dur` the source's length). Three things count:
///
/// - **The picture:** no shot in the [`SCENE_LOOK`] seconds after the cut looks like any shot
///   in the seconds before it (a new place, new light). Shot/reverse-shot in one room keeps a
///   pair alike, so a dialogue stays together.
/// - **Silence at the cut:** the sound drops well under the stretch's loud level around it.
/// - **A change in loudness:** the three seconds after are much louder or quieter (music
///   starts or stops). Sound running on across a cut adds nothing.
///
/// Without sound, the picture alone.
pub fn cut_strengths(frames: &[FrameSig], levels: &[(f64, f32)], cuts: &[(f64, f64)], span: (f64, f64), dur: f64) -> Vec<ShotCut> {
    let clamp = |x: f32| x.clamp(0.0, 1.0);
    // The shots: between the cuts and the ends of the span.
    let n = cuts.len();
    let shot = |j: usize| -> (f64, f64) { (if j == 0 { span.0 } else { cuts[j - 1].1 }, if j == n { span.1 } else { cuts[j].0 }) };
    let looks: Vec<Option<[f32; analyse::SIG_LEN]>> = (0..=n)
        .map(|j| {
            let (a, b) = shot(j);
            analyse::mean_sig(frames, a + 0.04, b - 0.04).or_else(|| analyse::mean_sig(frames, a, b + 1e-3))
        })
        .collect();
    let mut sorted: Vec<f32> = levels.iter().filter(|(t, _)| *t >= span.0 && *t < span.1).map(|(_, l)| *l).collect();
    sorted.sort_by(f32::total_cmp);
    let loud = sorted.get(sorted.len().saturating_sub(1) * 9 / 10).copied();
    let sound = loud.is_some_and(|l| l > -60.0) && sorted.len() >= 10;
    (0..n)
        .map(|k| {
            let (c0, c1) = cuts[k];
            // Shots ending at or before this cut within the look, and starting at or after it.
            let before: Vec<_> = (0..=k).filter(|j| shot(*j).1 > c0 - SCENE_LOOK).filter_map(|j| looks[j]).collect();
            let after: Vec<_> = (k + 1..=n).filter(|j| shot(*j).0 < c1 + SCENE_LOOK).filter_map(|j| looks[j]).collect();
            let alike = before.iter().flat_map(|p| after.iter().map(move |q| analyse::sig_dist(p, q))).fold(f32::INFINITY, f32::min);
            let pic = if alike.is_finite() { clamp((alike - 0.15) / 0.35) } else { 0.0 };
            let strength = if sound {
                let loud = loud.unwrap_or(-20.0);
                let low = levels.iter().filter(|(t, _)| *t >= c0 - 0.3 && *t < c1 + 0.3).map(|(_, l)| *l).fold(f32::INFINITY, f32::min);
                let sil = if low.is_finite() { clamp((loud - low - 12.0) / 24.0) } else { 0.0 };
                let jump = match (mean_level(levels, c0 - 3.0, c0), mean_level(levels, c1, c1 + 3.0)) {
                    (Some(a), Some(b)) => clamp(((a - b).abs() - 3.0) / 9.0),
                    _ => 0.0,
                };
                (0.5 * pic + 0.4 * sil + 0.25 * jump).min(1.0)
            } else {
                pic
            };
            let settled = (c0 - SCENE_LOOK >= span.0 - JOIN || span.0 <= JOIN) && (c1 + SCENE_LOOK <= span.1 + JOIN || span.1 >= dur - JOIN);
            ShotCut { at: c0, end: c1, strength, settled }
        })
        .collect()
}

/// One end of a scene, `(time, strength)` (the source's ends are infinitely strong); `None`
/// while open.
pub type SceneEnd = Option<(f64, f32)>;

/// The scene around `t` from its shots' cuts (sorted): from the last cut at or before `t` at
/// least [`SCENE_BREAK`] strong to the first such cut after it (the source's ends count). A
/// scene shorter than `min` takes in its neighbour across the weaker of its two ends, until it
/// is long enough. A side is `None` (open) where the read stretch `span` ends before an end is
/// found, or a cut on the way is not [`ShotCut::settled`].
pub fn group_scene(cuts: &[ShotCut], span: (f64, f64), t: f64, dur: f64, min: f64) -> (SceneEnd, SceneEnd) {
    let left_from = |from: usize| -> Option<(f64, f32)> {
        // Cuts at index < from, going left.
        for c in cuts[..from].iter().rev() {
            if !c.settled {
                return None;
            }
            if c.strength >= SCENE_BREAK {
                return Some((c.at, c.strength));
            }
        }
        (span.0 <= JOIN).then_some((0.0, f32::INFINITY))
    };
    let right_from = |from: usize| -> Option<(f64, f32)> {
        for c in &cuts[from..] {
            if !c.settled {
                return None;
            }
            if c.strength >= SCENE_BREAK {
                return Some((c.at, c.strength));
            }
        }
        (span.1 >= dur - JOIN).then_some((dur, f32::INFINITY))
    };
    let first_after = cuts.partition_point(|c| c.at <= t + 1e-6);
    let mut left = left_from(first_after);
    let mut right = right_from(first_after);
    // Too short: take in the next shot on one side, the side whose new end is the stronger
    // for the end it crosses (a dialogue's next line before a gag's first frame), until long
    // enough.
    let next_left = |l: f64| -> Option<Option<(f64, f32)>> {
        let i = cuts.partition_point(|c| c.at < l - 1e-6);
        match cuts[..i].last() {
            Some(c) if !c.settled => Some(None),
            Some(c) => Some(Some((c.at, c.strength))),
            None if span.0 <= JOIN && l > JOIN => Some(Some((0.0, f32::INFINITY))),
            None if span.0 <= JOIN => None,
            None => Some(None),
        }
    };
    let next_right = |r: f64| -> Option<Option<(f64, f32)>> {
        let i = cuts.partition_point(|c| c.at <= r + 1e-6);
        match cuts.get(i) {
            Some(c) if !c.settled => Some(None),
            Some(c) => Some(Some((c.at, c.strength))),
            None if span.1 >= dur - JOIN && r < dur - JOIN => Some(Some((dur, f32::INFINITY))),
            None if span.1 >= dur - JOIN => None,
            None => Some(None),
        }
    };
    while let (Some(l), Some(r)) = (left, right) {
        if r.0 - l.0 >= min - 1e-6 {
            break;
        }
        // `None`: nothing more that side (the source's end); `Some(None)`: not read yet.
        let (nl, nr) = (next_left(l.0), next_right(r.0));
        let gain = |n: Option<Option<(f64, f32)>>, crossed: f32| match n {
            None => f32::NEG_INFINITY,
            Some(None) => -0.5,
            Some(Some((_, s))) => s.min(1.0) - crossed.min(1.0),
        };
        let (gl, gr) = (gain(nl, l.1), gain(nr, r.1));
        if gl == f32::NEG_INFINITY && gr == f32::NEG_INFINITY {
            break;
        }
        if gl >= gr {
            left = nl.flatten();
        } else {
            right = nr.flatten();
        }
    }
    (left, right)
}

/// What is known of the scene around `t`: the read stretch that holds it, its shot cuts and
/// the scene's ends found so far ([`group_scene`]).
#[derive(Clone, Debug, PartialEq)]
pub struct SceneState {
    pub span: (f64, f64),
    pub cuts: Vec<ShotCut>,
    pub left: Option<f64>,
    pub right: Option<f64>,
}

impl SceneState {
    /// The ends found, as cuts for [`next_reads_capped`].
    fn ends(&self) -> Vec<f64> {
        [self.left, self.right].into_iter().flatten().collect()
    }
}

/// [`group_scene`] on what `known` read around `t`; `None` when nothing around `t` was read.
pub fn scene_state(known: &Known, t: f64, dur: f64, min: f64) -> Option<SceneState> {
    let span = span_at(&known.soft.ranges, t)?;
    let lo = known.soft.frames.partition_point(|f| f.t < span.0);
    let hi = known.soft.frames.partition_point(|f| f.t < span.1);
    let frames = &known.soft.frames[lo..hi];
    let raw: Vec<f64> = frames.iter().skip(1).filter(|f| f64::from(f.score) >= SCENE_THRESHOLD).map(|f| f.t).collect();
    let refined = analyse::refine_cuts(&raw, frames);
    let cuts = cut_strengths(frames, &known.soft.levels, &refined, span, dur);
    let (l, r) = group_scene(&cuts, span, t, dur, min);
    Some(SceneState { span, cuts, left: l.map(|x| x.0), right: r.map(|x| x.0) })
}

/// The stretches to read next for `G` at `t` (none when the scene is settled, or [`LOCAL_CAP`]
/// was read each side).
pub fn scene_reads(known: &Known, t: f64, dur: f64, min: f64) -> Option<(f64, Vec<(f64, f64)>)> {
    let ends = scene_state(known, t, dur, min).map_or_else(Vec::new, |s| s.ends());
    next_reads_capped(&ends, &known.soft.ranges, t, dur, LOCAL_CAP)
}

/// The clip `G` makes at `t` from what `known` holds, or `None` while more must be read
/// ([`scene_reads`]). The scene is a group of shots ([`group_scene`]), at least `min` long.
/// `whole` (Shift+G) takes it all however long. Else a scene up to `max` is taken whole and a
/// longer one is cut at its best inner edges ([`pick_clip`]): weaker shot cuts, pauses, picture
/// changes. With no scene end found within [`LOCAL_CAP`] on a side, the read stretch stands in
/// for the scene.
pub fn decide(known: &Known, t: f64, dur: f64, min: f64, max: f64, whole: bool) -> Option<Pick> {
    if scene_reads(known, t, dur, min).is_some() {
        return None;
    }
    let st = scene_state(known, t, dur, min)?;
    let scene = (st.left.unwrap_or(st.span.0), st.right.unwrap_or(st.span.1));
    let capped = st.left.is_none() || st.right.is_none();
    if whole {
        if capped {
            return Some(no_cut_clip(scene, t, max));
        }
        return Some(Pick { range: scene, scene, why: Why::Uncapped });
    }
    let mut edges: Vec<Soft> = st.cuts.iter().filter(|c| c.at > scene.0 + 1e-3 && c.at < scene.1 - 1e-3).map(|c| Soft::at(c.at, 0.45 + 0.5 * c.strength.min(1.0), EdgeKind::Shot)).collect();
    // A change inside a shot is a poorer place than a cut between shots.
    edges.extend(known.soft.edges.iter().copied().filter(|e| e.start > scene.0 && e.start < scene.1).map(|e| if e.kind == EdgeKind::Change { Soft { strength: e.strength * 0.7, ..e } } else { e }));
    let p = pick_clip(scene, t, min, max, &edges);
    if capped && matches!(p.why, Why::Centred | Why::Whole) && p.len() > max + 1e-6 {
        return Some(no_cut_clip(scene, t, max));
    }
    Some(if capped && p.why == Why::Centred { Pick { why: Why::NoCut, ..p } } else { p })
}

/// Soft changes in the picture: frames scoring at least [`SOFT_SCORE`] but under the cut
/// threshold, highest within half a second, and at least twice the typical score of the two
/// seconds around them (so steady motion doesn't make a row of them). `scores` are
/// `(time, scdet score)`, sorted.
pub fn picture_edges(scores: &[(f64, f32)]) -> Vec<Soft> {
    let thr = SCENE_THRESHOLD as f32;
    let mut out = Vec::new();
    for (i, &(t, v)) in scores.iter().enumerate() {
        if !(SOFT_SCORE..thr).contains(&v) {
            continue;
        }
        let before = |w: f64| scores[..i].iter().rev().take_while(move |(u, _)| t - u <= w);
        let after = |w: f64| scores[i + 1..].iter().take_while(move |(u, _)| u - t <= w);
        // The highest in half a second; of equal ones, the first.
        if before(0.5).any(|(_, u)| *u >= v) || after(0.5).any(|(_, u)| *u > v) {
            continue;
        }
        let near = |w: f64| before(w).chain(after(w));
        let mut around: Vec<f32> = near(2.0).map(|(_, u)| *u).collect();
        around.sort_by(f32::total_cmp);
        let typical = around.get(around.len() / 2).copied().unwrap_or(0.0);
        if v < typical * 2.0 {
            continue;
        }
        let strength = 0.35 + 0.45 * ((v - SOFT_SCORE) / (thr - SOFT_SCORE)).clamp(0.0, 1.0);
        out.push(Soft::at(t, strength, EdgeKind::Change));
    }
    out
}

/// Pauses and dips in the sound. `levels` are RMS levels in dBFS every [`AUDIO_STEP`] seconds
/// from `start` (`-inf` for silence). A pause is at least 0.3 s well under this stretch's loud
/// level (24 dB under its 90th percentile, or under −60 dBFS); a dip is a moment 12 dB under the
/// loudest of the second around it.
pub fn sound_edges(start: f64, levels: &[f32]) -> Vec<Soft> {
    let finite: Vec<f32> = levels.iter().copied().map(|l| if l.is_finite() { l } else { -120.0 }).collect();
    if finite.len() < 3 {
        return Vec::new();
    }
    let mut sorted = finite.clone();
    sorted.sort_by(f32::total_cmp);
    let loud = sorted[(sorted.len() - 1) * 9 / 10];
    if loud < -60.0 {
        // Silent all the way: nothing to go by.
        return Vec::new();
    }
    let quiet = (loud - 24.0).max(-60.0);
    let at = |i: usize| start + i as f64 * AUDIO_STEP;
    let mut out = Vec::new();
    let mut i = 0;
    while i < finite.len() {
        if finite[i] > quiet {
            i += 1;
            continue;
        }
        let j = (i..finite.len()).find(|k| finite[*k] > quiet).unwrap_or(finite.len());
        let (p0, p1) = (at(i), at(j));
        let len = p1 - p0;
        if len >= 0.3 - 1e-9 {
            let mid = (p0 + p1) / 2.0;
            // Keep at most a quarter second of the silence in the clip.
            let strength = 0.55 + 0.4 * (((len - 0.3) / 1.2) as f32).clamp(0.0, 1.0);
            out.push(Soft { start: mid.max(p1 - 0.25), end: mid.min(p0 + 0.25), strength, kind: EdgeKind::Pause });
        }
        i = j;
    }
    // Dips: a local low 12 dB under the loudest of the half second each side, not in a pause.
    let w = (0.5 / AUDIO_STEP).round() as usize;
    for k in 1..finite.len().saturating_sub(1) {
        let l = finite[k];
        if l <= quiet || l >= finite[k - 1] || l > finite[k + 1] {
            continue;
        }
        let around = finite[k.saturating_sub(w)..(k + w + 1).min(finite.len())].iter().copied().fold(f32::MIN, f32::max);
        if around - l >= 12.0 {
            out.push(Soft::at(at(k) + AUDIO_STEP / 2.0, 0.3, EdgeKind::Dip));
        }
    }
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    out
}

/// Made-up frames for tests: `fps` frames a second over `span`, each shot `(start, look)` a flat
/// look (every signature value `look`) with a hard cut (score 50) on its first frame.
#[doc(hidden)]
pub fn synthetic_frames(span: (f64, f64), fps: f64, shots: &[(f64, f32)]) -> Vec<FrameSig> {
    let n = ((span.1 - span.0) * fps).round() as usize;
    (0..n)
        .map(|i| {
            let t = span.0 + i as f64 / fps;
            let k = shots.iter().rposition(|(a, _)| *a <= t + 1e-9);
            let look = k.map_or(0.0, |k| shots[k].1);
            let cut = i > 0 && k.is_some_and(|k| (shots[k].0 - t).abs() < 0.5 / fps && k > 0);
            FrameSig { t, score: if cut { 50.0 } else { 0.5 }, sig: [look; analyse::SIG_LEN] }
        })
        .collect()
}

// ───────── picking the clip ─────────

/// Why the clip has the length it has.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Why {
    /// The scene fits: cut to cut.
    Whole,
    /// Shift+G: the whole scene whatever its length.
    Uncapped,
    /// A long scene, cut at these edges.
    Soft { start: EdgeKind, end: EdgeKind },
    /// A long scene and no good edge: the max, centred on the playhead.
    Centred,
    /// No scene cut within [`LOCAL_CAP`] on a side: the max, centred on the playhead, inside
    /// what was read.
    NoCut,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pick {
    pub range: (f64, f64),
    pub scene: (f64, f64),
    pub why: Why,
}

impl Pick {
    pub fn len(&self) -> f64 {
        self.range.1 - self.range.0
    }

    pub fn is_empty(&self) -> bool {
        self.len() <= 0.0
    }

    /// What the edges were, for a toast: "a pause", "the scene cut and a pause".
    pub fn edges_text(&self) -> String {
        match self.why {
            Why::Soft { start, end } => {
                let (a, b) = (start.label(), end.label());
                match (a.is_empty(), b.is_empty()) {
                    (false, false) if a == b => a.to_string(),
                    (false, false) => format!("{a} and {b}"),
                    (false, true) => a.to_string(),
                    (true, false) => b.to_string(),
                    (true, true) => String::new(),
                }
            }
            _ => String::new(),
        }
    }
}

/// The clip for playhead `t` in `scene`. A scene up to `max` is taken whole. A longer one is
/// cut at the best pair of edges: each side a hard cut (the scene's own ends), a soft edge or
/// nothing ([`EdgeKind::Free`], the max from the other side), at least one of them not free;
/// the clip holds `t` (half a second in), lasts `min`..`max` and stays in the scene. Pairs score
/// by their edges' strength, then a little for length and for `t` near the middle. With no
/// pair: `max` centred on `t`, slid inside the scene.
pub fn pick_clip(scene: (f64, f64), t: f64, min: f64, max: f64, edges: &[Soft]) -> Pick {
    let (a, b) = scene;
    let max = max.max(crate::project::MIN_CLIP);
    let min = min.clamp(crate::project::MIN_CLIP, max);
    if b - a <= max + 1e-6 {
        return Pick { range: (a, b), scene, why: Why::Whole };
    }
    let t = t.clamp(a, b);
    let keep = KEEP_IN.min(min / 2.0);
    // Edges a clip around t can use, the strongest first, at most 40 a side.
    let mut starts: Vec<(f64, f32, EdgeKind)> = vec![(a, 1.0, EdgeKind::Cut)];
    let mut ends: Vec<(f64, f32, EdgeKind)> = vec![(b, 1.0, EdgeKind::Cut)];
    let side = |v: &mut Vec<(f64, f32, EdgeKind)>, f: &dyn Fn(&Soft) -> Option<f64>| {
        let mut c: Vec<(f64, f32, EdgeKind)> = edges.iter().filter_map(|e| f(e).map(|x| (x, e.strength, e.kind))).collect();
        c.sort_by(|x, y| y.1.total_cmp(&x.1));
        c.truncate(40);
        v.extend(c);
    };
    side(&mut starts, &|e| Some(e.start).filter(|s| *s > a + 1e-3 && *s <= t - keep && *s >= t - max));
    side(&mut ends, &|e| Some(e.end).filter(|x| *x < b - 1e-3 && *x >= t + keep && *x <= t + max));
    let mut best: Option<(f64, (f64, f64), EdgeKind, EdgeKind)> = None;
    let mut consider = |s: f64, ss: f32, sk: EdgeKind, e: f64, es: f32, ek: EdgeKind| {
        let len = e - s;
        if sk == EdgeKind::Free && ek == EdgeKind::Free {
            return;
        }
        if len < min - 1e-6 || len > max + 1e-6 || s < a - 1e-6 || e > b + 1e-6 || s > t - keep + 1e-6 || e < t + keep - 1e-6 {
            return;
        }
        let off = (((s + e) / 2.0 - t).abs() / max) as f32;
        let score = f64::from(ss + es + 0.1 * (len / max) as f32 - 0.25 * off);
        if best.is_none_or(|b| score > b.0 + 1e-9) {
            best = Some((score, (s, e), sk, ek));
        }
    };
    for &(s, ss, sk) in &starts {
        for &(e, es, ek) in &ends {
            consider(s, ss, sk, e, es, ek);
        }
        consider(s, ss, sk, s + max, 0.0, EdgeKind::Free);
    }
    for &(e, es, ek) in &ends {
        consider(e - max, 0.0, EdgeKind::Free, e, es, ek);
    }
    match best {
        Some((_, range, sk, ek)) => Pick { range, scene, why: Why::Soft { start: sk, end: ek } },
        None => {
            let first = (t - max / 2.0).clamp(a, b - max);
            Pick { range: (first, first + max), scene, why: Why::Centred }
        }
    }
}

/// The clip when no cut was found within [`LOCAL_CAP`]: `max` long (or the whole stretch read when
/// that is shorter), centred on `t`, slid to stay inside `read`. `scene` is the stretch.
pub fn no_cut_clip(read: (f64, f64), t: f64, max: f64) -> Pick {
    let max = max.max(crate::project::MIN_CLIP);
    let len = max.min(read.1 - read.0);
    let first = (t - len / 2.0).clamp(read.0, (read.1 - len).max(read.0));
    Pick { range: (first, first + len), scene: read, why: Why::NoCut }
}

/// The soft stretch a long scene needs read for [`pick_clip`]: up to `max` each side of `t`,
/// inside the scene.
pub fn soft_need(scene: (f64, f64), t: f64, max: f64) -> (f64, f64) {
    ((t - max).max(scene.0), (t + max).min(scene.1))
}

// ───────── the local scan ─────────

/// ffmpeg arguments that print each 0.1 s of sound's RMS level (`lavfi.astats.Overall.RMS_level`)
/// on stdout, for `len` seconds from `start`. Times printed are relative to `start`.
pub fn audio_args(source: &Path, start: f64, len: f64) -> Vec<String> {
    let n = (8000.0 * AUDIO_STEP).round() as u32;
    let af = format!("aresample=8000,asetnsamples=n={n}:p=0,astats=metadata=1:reset=1:measure_perchannel=none,ametadata=mode=print:key=lavfi.astats.Overall.RMS_level:file=-");
    let mut a: Vec<String> = ["-hide_banner", "-nostdin", "-loglevel", "error", "-nostats"].map(String::from).to_vec();
    if start > 0.0 {
        a.extend(["-ss".to_string(), format!("{start:.3}")]);
    }
    a.extend(["-t".to_string(), format!("{len:.3}"), "-i".to_string(), source.to_string_lossy().into_owned()]);
    a.extend(["-map", "0:a:0", "-vn", "-sn", "-dn", "-af", &af, "-f", "null", "-"].map(String::from));
    a
}

/// The levels from [`audio_args`]' lines: `(time relative to the start, dBFS)`.
pub fn parse_audio(lines: &[String]) -> Vec<(f64, f32)> {
    let mut out = Vec::new();
    let mut pts = None;
    for l in lines {
        let l = l.trim();
        if let Some(rest) = l.strip_prefix("frame:") {
            pts = rest.split("pts_time:").nth(1).and_then(|v| v.split_whitespace().next()).and_then(|v| v.parse::<f64>().ok());
        } else if let Some(v) = l.strip_prefix("lavfi.astats.Overall.RMS_level=")
            && let Some(t) = pts.take()
        {
            let v = v.trim();
            let db = if v.starts_with("-inf") || v == "nan" { f32::NEG_INFINITY } else { v.parse::<f32>().unwrap_or(f32::NEG_INFINITY) };
            out.push((t, db));
        }
    }
    out
}

/// Levels on an even [`AUDIO_STEP`] grid from 0 to `len`, from `(time, dB)` samples (a missing
/// step takes the one before).
fn level_grid(samples: &[(f64, f32)], len: f64) -> Vec<f32> {
    let n = (len / AUDIO_STEP).round().max(0.0) as usize;
    let mut grid = vec![f32::NAN; n];
    for (t, v) in samples {
        let i = (t / AUDIO_STEP).round();
        if i >= 0.0 && (i as usize) < n {
            grid[i as usize] = *v;
        }
    }
    let mut last = f32::NEG_INFINITY;
    for g in &mut grid {
        if g.is_nan() {
            *g = last;
        } else {
            last = *g;
        }
    }
    grid
}

/// The sound levels of `range` (relative to its start, on the [`AUDIO_STEP`] grid); `Ok(None)`
/// when cancelled; empty when there is no sound.
fn read_levels(ffmpeg: &Path, source: &Path, range: (f64, f64), cancel: &AtomicBool) -> Result<Option<Vec<f32>>, String> {
    let len = range.1 - range.0;
    let mut cmd = Command::new(ffmpeg);
    cmd.args(audio_args(source, range.0, len));
    let mut lines = Vec::new();
    match run_child(cmd, cancel, |line, is_err| {
        if !is_err {
            lines.push(line.to_string());
        }
    }) {
        Err(e) => Err(format!("ffmpeg: {e}")),
        Ok((RunEnd::Cancelled, _)) => Ok(None),
        // No sound stream, or one ffmpeg can't read: no sound edges, not an error.
        Ok((RunEnd::Failed(_), _)) => Ok(Some(Vec::new())),
        Ok((RunEnd::Ok, _)) => Ok(Some(level_grid(&parse_audio(&lines), len))),
    }
}

/// What a local scan found, to merge into [`Known`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    /// Hard cuts in the stretches read.
    pub cuts: Vec<f64>,
    /// The stretches read (the hard cuts and the soft edges are complete there).
    pub ranges: Vec<(f64, f64)>,
    pub soft: Vec<Soft>,
    /// Every frame's score and look, and the sound's levels (absolute times, sorted).
    pub frames: Vec<FrameSig>,
    pub levels: Vec<(f64, f32)>,
    /// Seconds of the source read.
    pub read: f64,
}

impl Known {
    pub fn merge(&mut self, f: &Found) {
        for r in &f.ranges {
            // The cuts of a stretch read again replace the old ones there.
            self.cuts.retain(|c| !(*c >= r.0 && *c < r.1));
            add_range(&mut self.ranges, *r);
            self.soft.add_all(*r, f.soft.iter().copied(), f.frames.iter().copied(), f.levels.iter().copied());
        }
        self.cuts.extend(f.cuts.iter().copied());
        self.cuts.sort_by(f64::total_cmp);
        self.cuts.dedup_by(|a, b| (*a - *b).abs() < 1e-3);
    }
}

/// Reads `stretches` of `source`: hard cuts, soft picture changes and, with `audio`, the sound's
/// pauses. Each stretch is read from a second earlier so a cut on its first frame is seen.
/// `on_progress` gets 0–1. `Ok(None)` when cancelled.
pub fn scan_stretches(ffmpeg: &Path, source: &Path, stretches: &[(f64, f64)], audio: bool, opts: ScanOpts, cancel: &AtomicBool, on_progress: &mut dyn FnMut(f32)) -> Result<Option<Found>, String> {
    let mut chunks: Vec<Chunk> = Vec::new();
    for &(a, b) in stretches {
        let n = (((b - a) / LOCAL_CHUNK).ceil() as usize).max(1);
        for k in 0..n {
            let own = (a + (b - a) * k as f64 / n as f64, if k + 1 == n { b } else { a + (b - a) * (k + 1) as f64 / n as f64 });
            chunks.push(Chunk { own, read: ((own.0 - analyse::CHUNK_OVERLAP).max(0.0), own.1) });
        }
    }
    let use_gpu = opts.gpu && chunks.len() > 1 && !analyse::gpu_broken();
    let scan = |ch: Chunk, card: bool, report: &mut dyn FnMut(f32)| analyse::scan_chunk(ffmpeg, source, ch, card, cancel, report);
    let (video, sound) = std::thread::scope(|sc| {
        type Sound = (Vec<Soft>, Vec<(f64, f32)>);
        let sound = sc.spawn(|| -> Result<Option<Sound>, String> {
            let (mut out, mut all) = (Vec::new(), Vec::new());
            if !audio {
                return Ok(Some((out, all)));
            }
            for &r in stretches {
                let Some(levels) = read_levels(ffmpeg, source, r, cancel)? else { return Ok(None) };
                out.extend(sound_edges(r.0, &levels));
                all.extend(levels.iter().enumerate().map(|(i, l)| (r.0 + i as f64 * AUDIO_STEP, if l.is_finite() { *l } else { -120.0 })));
            }
            Ok(Some((out, all)))
        });
        let video = analyse::run_queue(&chunks, use_gpu, opts.cpu_workers(), cancel, on_progress, &scan);
        (video, sound.join().unwrap_or_else(|_| Err("the sound scan crashed".into())))
    });
    let Some(outs) = video? else { return Ok(None) };
    let Some((sound, levels)) = sound? else { return Ok(None) };
    if cancel.load(Ordering::SeqCst) {
        return Ok(None);
    }
    let mut found = Found::default();
    let mut scores = Vec::new();
    let mut raw = Vec::new();
    for (ch, out) in chunks.iter().zip(outs) {
        let mine = |t: f64| t >= ch.own.0 - 1e-6 && t < ch.own.1 - 1e-6;
        // A cut on the very first frame read is no cut: there was no frame before it.
        raw.extend(out.cuts.into_iter().filter(|t| mine(*t) && *t > ch.read.0 + 1e-3));
        scores.extend(out.scores.into_iter().filter(|(t, _)| mine(*t) && *t > ch.read.0 + 1e-3));
        // The first frame read scores 0 (nothing before it): keep it out of the shots' cuts too.
        found.frames.extend(out.sigs.into_iter().filter(|f| mine(f.t)).map(|f| if f.t > ch.read.0 + 1e-3 { f } else { FrameSig { score: 0.0, ..f } }));
    }
    scores.sort_by(|a, b| a.0.total_cmp(&b.0));
    raw.sort_by(f64::total_cmp);
    found.frames.sort_by(|a, b| a.t.total_cmp(&b.t));
    found.cuts = analyse::refine_cuts(&raw, &found.frames).into_iter().map(|(a, _)| a).collect();
    found.levels = levels;
    found.soft = picture_edges(&scores);
    found.soft.extend(sound);
    found.soft.sort_by(|a, b| a.start.total_cmp(&b.start));
    for r in stretches {
        add_range(&mut found.ranges, *r);
        found.read += r.1 - r.0;
    }
    Ok(Some(found))
}

/// Reads around `t` until the scene there is settled ([`scene_reads`]: an end each side, at
/// least `min` apart, or [`LOCAL_CAP`] read each side), reading only what `known` lacks.
/// Returns what it read, to merge into `known`. `Ok(None)` when cancelled. Blocks: run it on a
/// worker thread.
#[allow(clippy::too_many_arguments)]
pub fn find_scene(ffmpeg: &Path, source: &Path, t: f64, dur: f64, min: f64, audio: bool, known: &Known, opts: ScanOpts, cancel: &AtomicBool, on_progress: &mut dyn FnMut(f32)) -> Result<Option<Found>, String> {
    find_scene_with(ffmpeg, source, t, dur, min, audio, known, opts, cancel, &mut |_| {}, on_progress)
}

/// [`find_scene`] that also says which stretch around `t` is being read (`on_window`, growing as
/// the search widens). `on_progress` is one 0–1 for the whole search, never going back: the
/// planned windows ([`reach_plan`]) count equally; the search may end sooner than planned.
#[allow(clippy::too_many_arguments)]
pub fn find_scene_with(ffmpeg: &Path, source: &Path, t: f64, dur: f64, min: f64, audio: bool, known: &Known, opts: ScanOpts, cancel: &AtomicBool, on_window: &mut dyn FnMut((f64, f64)), on_progress: &mut dyn FnMut(f32)) -> Result<Option<Found>, String> {
    // The user is waiting: nothing else reads this file meanwhile (crate::iogate).
    let _urgent = crate::iogate::urgent(source);
    let mut k = known.clone();
    let mut all = Found::default();
    let plan = reach_plan(LOCAL_CAP);
    let stages = plan.len() as f32;
    let mut shown = 0.0f32;
    let mut report = |stage: usize, frac: f32, on: &mut dyn FnMut(f32)| {
        shown = shown.max(((stage as f32 + frac) / stages).clamp(0.0, 1.0));
        on(shown);
    };
    report(0, 0.0, on_progress);
    while let Some((reach, reads)) = scene_reads(&k, t, dur, min) {
        let stage = plan.iter().position(|p| *p >= reach - 1e-6).unwrap_or(plan.len() - 1);
        let (lo, hi) = span_at(&k.soft.ranges, t).unwrap_or((t, t));
        on_window(reads.iter().fold((lo, hi), |(a, b), r| (a.min(r.0), b.max(r.1))));
        let Some(f) = scan_stretches(ffmpeg, source, &reads, audio, opts, cancel, &mut |fr| report(stage, fr, on_progress))? else { return Ok(None) };
        k.merge(&f);
        all.cuts.extend(f.cuts.iter().copied());
        for r in &f.ranges {
            add_range(&mut all.ranges, *r);
        }
        all.soft.extend(f.soft.iter().copied());
        all.frames.extend(f.frames.iter().copied());
        all.levels.extend(f.levels.iter().copied());
        all.read += f.read;
        report(stage + 1, 0.0, on_progress);
    }
    report(plan.len(), 0.0, on_progress);
    all.cuts.sort_by(f64::total_cmp);
    all.cuts.dedup_by(|a, b| (*a - *b).abs() < 1e-3);
    all.soft.sort_by(|a, b| a.start.total_cmp(&b.start));
    all.frames.sort_by(|a, b| a.t.total_cmp(&b.t));
    all.levels.sort_by(|a, b| a.0.total_cmp(&b.0));
    Ok(Some(all))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_search_stops_at_the_cap() {
        let dur = 3600.0;
        assert_eq!(reach_plan(300.0), vec![15.0, 45.0, 135.0, 300.0]);
        assert_eq!(reach_plan(10.0), vec![10.0]);
        // Reads grow to the cap and no further.
        assert_eq!(next_reads_capped(&[], &[(700.0, 1300.0)], 1000.0, dur, 300.0), None);
        assert_eq!(next_reads_capped(&[], &[(865.0, 1135.0)], 1000.0, dur, 300.0), Some((300.0, vec![(700.0, 865.0), (1135.0, 1300.0)])));
        assert_eq!(next_reads_capped(&[], &[], 1000.0, dur, 300.0), Some((15.0, vec![(985.0, 1015.0)])));
        // No cut either side after the whole window: a stand-in scene, flagged.
        let r = [(700.0, 1300.0)];
        assert_eq!(scene_or_capped(&[], &r, 1000.0, dur, 300.0), Some(((700.0, 1300.0), true)));
        // A cut on the left only: that cut is the start, the end of the read the other side.
        assert_eq!(scene_or_capped(&[900.0], &r, 1000.0, dur, 300.0), Some(((900.0, 1300.0), true)));
        // Cuts both sides: the real scene.
        assert_eq!(scene_or_capped(&[900.0, 1100.0], &r, 1000.0, dur, 300.0), Some(((900.0, 1100.0), false)));
        // Still reading: unknown.
        assert_eq!(scene_or_capped(&[], &[(985.0, 1015.0)], 1000.0, dur, 300.0), None);
        // Near the start of the source: 0 is a real edge, only the right side is capped.
        assert_eq!(scene_or_capped(&[], &[(0.0, 600.0)], 100.0, dur, 300.0), Some(((0.0, 600.0), true)));
        // The clip: max long, centred, slid inside what was read.
        let p = no_cut_clip((700.0, 1300.0), 1000.0, 60.0);
        assert_eq!((p.range, p.why), ((970.0, 1030.0), Why::NoCut));
        assert_eq!(no_cut_clip((700.0, 1300.0), 705.0, 60.0).range, (700.0, 760.0));
        assert_eq!(no_cut_clip((700.0, 1300.0), 1299.0, 60.0).range, (1240.0, 1300.0));
        assert_eq!(no_cut_clip((0.0, 40.0), 20.0, 60.0).range, (0.0, 40.0));
    }

    #[test]
    fn ranges_join_and_leave_gaps() {
        let mut r = Vec::new();
        add_range(&mut r, (10.0, 20.0));
        add_range(&mut r, (30.0, 40.0));
        add_range(&mut r, (20.02, 25.0));
        assert_eq!(r, vec![(10.0, 25.0), (30.0, 40.0)]);
        assert_eq!(missing(&r, (0.0, 50.0)), vec![(0.0, 10.0), (25.0, 30.0), (40.0, 50.0)]);
        assert_eq!(missing(&r, (12.0, 24.0)), Vec::<(f64, f64)>::new());
        assert_eq!(missing(&r, (12.0, 35.0)), vec![(25.0, 30.0)]);
        assert_eq!(span_at(&r, 33.0), Some((30.0, 40.0)));
        assert_eq!(span_at(&r, 27.0), None);
        add_range(&mut r, (0.0, 100.0));
        assert_eq!(r, vec![(0.0, 100.0)]);
    }

    #[test]
    fn the_scene_is_known_only_with_a_cut_or_an_end_each_side() {
        let dur = 3600.0;
        // Nothing read: unknown.
        assert_eq!(scene_known(&[], &[], 100.0, dur), None);
        // Read 40–160 with cuts at 90 and 130.
        let r = [(40.0, 160.0)];
        assert_eq!(scene_known(&[90.0, 130.0], &r, 100.0, dur), Some((90.0, 130.0)));
        // Only a cut on the left: open.
        assert_eq!(scene_known(&[90.0], &r, 100.0, dur), None);
        // The read reaches the end of the source: that is the right edge.
        assert_eq!(scene_known(&[90.0], &[(40.0, dur)], 100.0, dur), Some((90.0, dur)));
        assert_eq!(scene_known(&[], &[(0.0, 200.0)], 100.0, 200.0), Some((0.0, 200.0)));
        // A cut outside the read stretch doesn't count.
        assert_eq!(scene_known(&[30.0, 130.0], &r, 100.0, dur), None);
        // A cut exactly at the playhead starts the scene.
        assert_eq!(scene_known(&[100.0, 130.0], &r, 100.0, dur), Some((100.0, 130.0)));
    }

    #[test]
    fn the_window_grows_only_on_the_open_side() {
        let dur = 3600.0;
        // First G at 1000 s: 15 s each side.
        assert_eq!(next_reads(&[], &[], 1000.0, dur), vec![(985.0, 1015.0)]);
        // A cut found left (990) but none right: the right side grows to 45 s.
        let r = vec![(985.0, 1015.0)];
        assert_eq!(next_reads(&[990.0], &r, 1000.0, dur), vec![(1015.0, 1045.0)]);
        // Then to 135 s.
        let r = vec![(985.0, 1045.0)];
        assert_eq!(next_reads(&[990.0], &r, 1000.0, dur), vec![(1045.0, 1135.0)]);
        // Nothing right either: both grow, around what was read.
        assert_eq!(next_reads(&[], &[(985.0, 1015.0)], 1000.0, dur), vec![(955.0, 985.0), (1015.0, 1045.0)]);
        // Near the start: clamped to 0, and the start is an edge.
        assert_eq!(next_reads(&[], &[], 5.0, dur), vec![(0.0, 20.0)]);
        assert_eq!(next_reads(&[], &[(0.0, 20.0)], 5.0, dur), vec![(20.0, 50.0)]);
        // Both sides settled: nothing to read.
        assert!(next_reads(&[990.0, 1010.0], &[(985.0, 1015.0)], 1000.0, dur).is_empty());
        // The whole source read without a cut: nothing more.
        assert!(next_reads(&[], &[(0.0, 300.0)], 100.0, 300.0).is_empty());
        // A full scan's range counts as read.
        assert!(next_reads(&[500.0, 1500.0], &[(0.0, dur)], 1000.0, dur).is_empty());
    }

    #[test]
    fn the_expansion_settles_on_a_long_scene() {
        // A simulated source: cuts at 100 and 2000; G at 1000. Each round reads what next_reads
        // asks for; it settles in a few rounds and reads far less than the hour.
        let truth = [100.0, 2000.0];
        let dur = 3600.0;
        let mut k = Known::default();
        let mut rounds = 0;
        loop {
            let reads = next_reads(&k.cuts, &k.ranges, 1000.0, dur);
            if reads.is_empty() {
                break;
            }
            rounds += 1;
            let f = Found { cuts: truth.iter().copied().filter(|c| reads.iter().any(|r| *c >= r.0 && *c < r.1)).collect(), ranges: reads.clone(), soft: Vec::new(), read: reads.iter().map(|r| r.1 - r.0).sum(), ..Found::default() };
            k.merge(&f);
        }
        assert_eq!(scene_known(&k.cuts, &k.ranges, 1000.0, dur), Some((100.0, 2000.0)));
        assert!(rounds <= 6, "{rounds}");
        let read: f64 = k.ranges.iter().map(|r| r.1 - r.0).sum();
        assert!(read < 3600.0 * 0.75, "{read}");
    }

    #[test]
    fn a_short_scene_is_taken_whole() {
        let p = pick_clip((10.0, 52.0), 30.0, 3.0, 60.0, &[]);
        assert_eq!((p.range, p.why), ((10.0, 52.0), Why::Whole));
        // Exactly the max still fits.
        assert_eq!(pick_clip((0.0, 60.0), 30.0, 3.0, 60.0, &[]).why, Why::Whole);
    }

    #[test]
    fn a_long_scene_without_edges_gets_the_max_centred() {
        let p = pick_clip((0.0, 250.0), 100.0, 3.0, 60.0, &[]);
        assert_eq!((p.range, p.why), ((70.0, 130.0), Why::Centred));
    }

    #[test]
    fn a_long_scene_is_cut_at_pauses() {
        // Scene 0–250 (4:10), playhead 100, pauses ending at 82 and starting at 119.
        let edges = [
            Soft { start: 82.0, end: 81.5, strength: 0.8, kind: EdgeKind::Pause },
            Soft { start: 119.6, end: 119.0, strength: 0.8, kind: EdgeKind::Pause },
            Soft::at(140.0, 0.4, EdgeKind::Change),
        ];
        let p = pick_clip((0.0, 250.0), 100.0, 3.0, 60.0, &edges);
        assert_eq!(p.range, (82.0, 119.0));
        assert_eq!(p.why, Why::Soft { start: EdgeKind::Pause, end: EdgeKind::Pause });
        assert_eq!(p.edges_text(), "a pause");
        assert!(p.len() >= 3.0 && p.len() <= 60.0);
    }

    #[test]
    fn soft_picks_stay_inside_min_max_scene_and_hold_the_playhead() {
        // Edges too close to the playhead, too far, and before the scene.
        let edges = [Soft::at(99.8, 0.9, EdgeKind::Change), Soft::at(30.0, 0.9, EdgeKind::Pause), Soft::at(101.0, 0.9, EdgeKind::Pause), Soft::at(175.0, 0.9, EdgeKind::Pause)];
        for (t, min, max) in [(100.0, 3.0, 60.0), (100.0, 10.0, 20.0), (50.0, 3.0, 30.0)] {
            let p = pick_clip((40.0, 300.0), t, min, max, &edges);
            let (a, b) = p.range;
            assert!(a >= 40.0 && b <= 300.0, "{p:?}");
            assert!(a <= t - 0.5 + 1e-9 && b >= t + 0.5 - 1e-9, "{p:?}");
            assert!(b - a >= min - 1e-9 && b - a <= max + 1e-9, "{p:?}");
        }
        // Near the scene's start, the scene cut is the best start: one soft end is enough.
        let p = pick_clip((40.0, 300.0), 50.0, 3.0, 60.0, &[Soft::at(77.0, 0.8, EdgeKind::Pause)]);
        assert_eq!(p.range, (40.0, 77.0));
        assert_eq!(p.edges_text(), "the scene cut and a pause");
        // One soft edge and nothing else near: that edge plus the max (a free end).
        let p = pick_clip((0.0, 1000.0), 500.0, 3.0, 60.0, &[Soft::at(480.0, 0.7, EdgeKind::Change)]);
        assert_eq!(p.range, (480.0, 540.0));
        assert_eq!(p.why, Why::Soft { start: EdgeKind::Change, end: EdgeKind::Free });
    }

    #[test]
    fn picture_changes_stand_out_from_steady_motion() {
        // 25 fps, steady score 1 with a 6 at 4 s; steady 4 (a pan) with a 5 at 8 s.
        let mut s: Vec<(f64, f32)> = (0..250).map(|i| (i as f64 / 25.0, if i >= 175 { 4.0 } else { 1.0 })).collect();
        s[100].1 = 6.0;
        s[200].1 = 5.0;
        // A hard cut's score is not soft.
        s[50].1 = 40.0;
        let e = picture_edges(&s);
        assert_eq!(e.len(), 1, "{e:?}");
        assert_eq!(e[0].start, 4.0);
        assert!(e[0].strength > 0.35 && e[0].strength < 0.8);
    }

    #[test]
    fn pauses_and_dips_in_the_sound() {
        // 10 s at -20 dB, silence 3.0–4.0, a dip to -35 at 6.0, quiet -50 for 0.2 s at 8.0.
        let mut l = vec![-20.0f32; 100];
        for v in &mut l[30..40] {
            *v = f32::NEG_INFINITY;
        }
        l[60] = -35.0;
        l[80] = -50.0;
        l[81] = -50.0;
        let e = sound_edges(100.0, &l);
        let pause = e.iter().find(|e| e.kind == EdgeKind::Pause).unwrap();
        // The pause is 103.0–104.0: a clip starts 0.25 s before the sound, ends 0.25 s after it stops.
        assert!((pause.start - 103.75).abs() < 1e-6 && (pause.end - 103.25).abs() < 1e-6, "{pause:?}");
        assert_eq!(e.iter().filter(|e| e.kind == EdgeKind::Pause).count(), 1, "{e:?}");
        assert!(e.iter().any(|e| e.kind == EdgeKind::Dip && (e.start - 106.05).abs() < 1e-6), "{e:?}");
        // All silent, or all even: nothing.
        assert!(sound_edges(0.0, &[f32::NEG_INFINITY; 50]).is_empty());
        assert!(sound_edges(0.0, &[-20.0; 50]).iter().all(|e| e.kind != EdgeKind::Pause));
    }

    #[test]
    fn audio_lines_and_args() {
        let lines: Vec<String> = ["frame:0    pts:0       pts_time:0", "lavfi.astats.Overall.RMS_level=-20.5", "frame:1    pts:800     pts_time:0.1", "lavfi.astats.Overall.RMS_level=-inf"].map(String::from).to_vec();
        let p = parse_audio(&lines);
        assert_eq!(p[0], (0.0, -20.5));
        assert!(p[1].0 == 0.1 && p[1].1 == f32::NEG_INFINITY);
        assert_eq!(level_grid(&p, 0.3), vec![-20.5, f32::NEG_INFINITY, f32::NEG_INFINITY]);
        let a = audio_args(Path::new("/v/in.mkv"), 12.0, 30.0);
        let at = |k: &str| a.iter().position(|x| x == k).unwrap();
        assert!(at("-ss") < at("-i") && at("-t") < at("-i"));
        assert!(a.windows(2).any(|w| w[0] == "-map" && w[1] == "0:a:0"));
    }

    #[test]
    fn merging_a_read_replaces_its_cuts() {
        let mut k = Known { cuts: vec![10.0, 50.0], ranges: vec![(0.0, 60.0)], soft: SoftCache::default() };
        k.merge(&Found { cuts: vec![45.0, 70.0], ranges: vec![(40.0, 80.0)], soft: vec![Soft::at(75.0, 0.5, EdgeKind::Pause)], read: 40.0, ..Found::default() });
        assert_eq!(k.cuts, vec![10.0, 45.0, 70.0]);
        assert_eq!(k.ranges, vec![(0.0, 80.0)]);
        assert_eq!(k.soft.ranges, vec![(40.0, 80.0)]);
        assert_eq!(k.soft.edges.len(), 1);
    }

    fn cut(at: f64, strength: f32) -> ShotCut {
        ShotCut { at, end: at, strength, settled: true }
    }

    #[test]
    fn shots_group_into_scenes_at_strong_cuts() {
        // 0–100 read. Many weak cuts (a dialogue's shots), strong ones at 20 and 50.
        let mut cuts: Vec<ShotCut> = [3.0, 6.5, 9.0, 12.0, 15.0, 18.0, 23.0, 27.0, 31.0, 35.0, 40.0, 44.0, 47.0, 55.0, 70.0].iter().map(|t| cut(*t, 0.1)).collect();
        cuts.push(cut(20.0, 0.8));
        cuts.push(cut(50.0, 0.7));
        cuts.sort_by(|a, b| a.at.total_cmp(&b.at));
        let span = (0.0, 100.0);
        let g = |t: f64, min: f64| group_scene(&cuts, span, t, 100.0, min);
        let ends = |x: (SceneEnd, SceneEnd)| (x.0.map(|v| v.0), x.1.map(|v| v.0));
        assert_eq!(ends(g(10.0, 10.0)), (Some(0.0), Some(20.0)));
        assert_eq!(ends(g(33.0, 10.0)), (Some(20.0), Some(50.0)));
        // After 50 no strong cut: to the end of the source.
        assert_eq!(ends(g(60.0, 10.0)), (Some(50.0), Some(100.0)));
        // A scene shorter than min takes in the next shot on the side whose new end is the
        // stronger for the end it crosses: 50 (0.7) is weaker than 20 (0.8), so the right.
        assert_eq!(ends(g(33.0, 35.0)), (Some(20.0), Some(55.0)));
        // Past 55 the crossed end is as weak as the next: the right again.
        assert_eq!(ends(g(33.0, 40.0)), (Some(20.0), Some(70.0)));
        // Read only to 80 of a longer source: the right side is open.
        assert_eq!(ends(group_scene(&cuts, (0.0, 80.0), 60.0, 300.0, 10.0)), (Some(50.0), None));
        // An unsettled cut on the way keeps a side open.
        let mut c2 = cuts.clone();
        c2.iter_mut().find(|c| c.at == 15.0).unwrap().settled = false;
        assert_eq!(ends(group_scene(&c2, span, 17.0, 100.0, 10.0)), (None, Some(20.0)));
    }

    #[test]
    fn cut_strength_from_looks_and_silence() {
        // 40 s at 10 fps: looks A B A B (a dialogue) to 20 s, then C D C D (somewhere else).
        let shots: Vec<(f64, f32)> = (0..20).map(|i| (i as f64 * 2.0, [0.1, 0.12, 0.6, 0.62][(i / 10) * 2 + i % 2])).collect();
        let frames = synthetic_frames((0.0, 40.0), 10.0, &shots);
        let raw: Vec<f64> = frames.iter().filter(|f| f.score >= 10.0).map(|f| f.t).collect();
        let cuts = analyse::refine_cuts(&raw, &frames);
        assert_eq!(cuts.len(), 19);
        // Steady sound, silent 19.7–20.3.
        let levels: Vec<(f64, f32)> = (0..400).map(|i| { let t = i as f64 * 0.1; (t, if (19.7..20.3).contains(&t) { -120.0 } else { -20.0 }) }).collect();
        let s = cut_strengths(&frames, &levels, &cuts, (0.0, 40.0), 40.0);
        let at = |t: f64| s.iter().find(|c| (c.at - t).abs() < 0.05).unwrap();
        assert!(at(20.0).strength >= SCENE_BREAK, "{:?}", at(20.0));
        for c in s.iter().filter(|c| (c.at - 20.0).abs() > 1.0) {
            assert!(c.strength < 0.2, "{c:?}");
        }
        // Without sound the look alone: still a break, the rest still not.
        let s = cut_strengths(&frames, &[], &cuts, (0.0, 40.0), 40.0);
        assert!(s.iter().filter(|c| c.strength >= SCENE_BREAK).map(|c| c.at.round()).eq([20.0]), "{s:?}");
        // Cuts near the ends of what was read are not settled (the source goes on).
        let s = cut_strengths(&frames, &levels, &cuts, (0.0, 40.0), 100.0);
        assert!(!s.last().unwrap().settled && s.iter().any(|c| c.settled));
    }

    #[test]
    fn decide_picks_the_grouped_scene() {
        // 0–120 read, no sound: looks 0.1 (0–30, shots every 3 s alternating 0.1/0.12), 0.7
        // (30–120, one long shot). Min 10, max 60.
        let mut shots: Vec<(f64, f32)> = (0..10).map(|i| (i as f64 * 3.0, if i % 2 == 0 { 0.1 } else { 0.12 })).collect();
        shots.push((30.0, 0.7));
        let mut k = Known::default();
        k.soft.ranges = vec![(0.0, 120.0)];
        k.soft.frames = synthetic_frames((0.0, 120.0), 5.0, &shots);
        let p = decide(&k, 10.0, 120.0, 10.0, 60.0, false).unwrap();
        assert_eq!((p.range, p.why), ((0.0, 30.0), Why::Whole));
        // The long shot: the max, ending at the end of the source; Shift+G all of it.
        let p = decide(&k, 80.0, 120.0, 10.0, 60.0, false).unwrap();
        assert_eq!((p.range, p.why), ((60.0, 120.0), Why::Soft { start: EdgeKind::Free, end: EdgeKind::Cut }));
        assert_eq!(decide(&k, 80.0, 120.0, 10.0, 60.0, true).unwrap().range, (30.0, 120.0));
        // In a longer source the right side is still open: read more first.
        assert!(decide(&k, 80.0, 600.0, 10.0, 60.0, false).is_none());
        assert!(scene_reads(&k, 80.0, 600.0, 10.0).is_some());
    }
}
