//! How the clips of one sequence come together: their order and which ones play (the
//! storyboard, [`Story`]), the transition at each join and its length, and how clips of
//! another size fill the picture ([`SizeMatch`]).
//!
//! The project keeps the choices ([`crate::project::Project::transition`], `crossfade`,
//! `seq_fit`, `story`); [`Joins`] is what the encoder needs for one export: one transition per
//! join, the asked length, the size match.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The picture at a join. `Cut` is a straight cut; the others are ffmpeg `xfade` styles, and
/// the sound crossfades (`acrossfade`) over the same seconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transition {
    Cut,
    #[default]
    Fade,
    FadeBlack,
    FadeWhite,
    Dissolve,
    WipeLeft,
    SlideLeft,
    CircleOpen,
    ZoomIn,
}

impl Transition {
    pub const ALL: [Transition; 9] = [
        Transition::Cut,
        Transition::Fade,
        Transition::FadeBlack,
        Transition::FadeWhite,
        Transition::Dissolve,
        Transition::WipeLeft,
        Transition::SlideLeft,
        Transition::CircleOpen,
        Transition::ZoomIn,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Transition::Cut => "Cut",
            Transition::Fade => "Fade",
            Transition::FadeBlack => "Through black",
            Transition::FadeWhite => "Through white",
            Transition::Dissolve => "Dissolve",
            Transition::WipeLeft => "Wipe",
            Transition::SlideLeft => "Slide",
            Transition::CircleOpen => "Circle",
            Transition::ZoomIn => "Zoom",
        }
    }

    /// One line for the picker's tooltip.
    pub fn help(self) -> &'static str {
        match self {
            Transition::Cut => "A straight cut: the next clip starts at once",
            Transition::Fade => "The pictures blend into each other",
            Transition::FadeBlack => "Fades to black, then up into the next clip",
            Transition::FadeWhite => "Fades to white, then into the next clip",
            Transition::Dissolve => "The next clip appears dot by dot",
            Transition::WipeLeft => "A line sweeps the next clip in from the right",
            Transition::SlideLeft => "The next clip pushes this one out to the left",
            Transition::CircleOpen => "The next clip opens from the centre in a circle",
            Transition::ZoomIn => "This clip zooms in and fades into the next",
        }
    }

    /// ffmpeg's `xfade` name; `None` for a cut.
    pub fn xfade(self) -> Option<&'static str> {
        Some(match self {
            Transition::Cut => return None,
            Transition::Fade => "fade",
            Transition::FadeBlack => "fadeblack",
            Transition::FadeWhite => "fadewhite",
            Transition::Dissolve => "dissolve",
            Transition::WipeLeft => "wipeleft",
            Transition::SlideLeft => "slideleft",
            Transition::CircleOpen => "circleopen",
            Transition::ZoomIn => "zoomin",
        })
    }
}

/// How a clip of another shape fills the sequence's picture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SizeMatch {
    /// The whole picture, black bars around it.
    #[default]
    Fit,
    /// Fills the picture; the edges that stick out are cut.
    Crop,
    /// The whole picture over a blurred, enlarged copy of itself.
    Blur,
}

impl SizeMatch {
    pub const ALL: [SizeMatch; 3] = [SizeMatch::Fit, SizeMatch::Crop, SizeMatch::Blur];

    pub fn label(self) -> &'static str {
        match self {
            SizeMatch::Fit => "Fit",
            SizeMatch::Crop => "Crop",
            SizeMatch::Blur => "Blur fill",
        }
    }

    pub fn help(self) -> &'static str {
        match self {
            SizeMatch::Fit => "The whole picture, with black bars",
            SizeMatch::Crop => "Fills the frame: the edges are cut",
            SizeMatch::Blur => "The whole picture over a blurred copy of itself",
        }
    }
}

/// The storyboard: the clips' order in the sequence, the ones left out, and joins with a
/// transition of their own. Empty = every clip, in the export order (source order, then time).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Story {
    /// Clip ids in the sequence's order. Clips that aren't listed (made later) follow, in the
    /// export order. Ids of deleted clips are skipped.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub order: Vec<u64>,
    /// Clips that stay out of the sequence. They stay clips: Separate files still exports them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub off: Vec<u64>,
    /// A join's own transition, keyed by the clip after the join (it moves with that clip).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub joins: BTreeMap<u64, Transition>,
}

impl Story {
    pub fn is_empty(&self) -> bool {
        self.order.is_empty() && self.off.is_empty() && self.joins.is_empty()
    }

    /// Every clip of `export` (ids in the export order) in the sequence's order.
    pub fn arrange(&self, export: &[u64]) -> Vec<u64> {
        let mut v: Vec<u64> = self.order.iter().copied().filter(|id| export.contains(id)).collect();
        v.dedup();
        for id in export {
            if !v.contains(id) {
                v.push(*id);
            }
        }
        v
    }

    /// The clips that play, in order.
    pub fn playing(&self, export: &[u64]) -> Vec<u64> {
        self.arrange(export).into_iter().filter(|id| !self.off.contains(id)).collect()
    }

    pub fn is_off(&self, id: u64) -> bool {
        self.off.contains(&id)
    }

    /// Moves clip `id` to place `to` among all clips (`export` in the export order). False when
    /// nothing moves.
    pub fn place(&mut self, export: &[u64], id: u64, to: usize) -> bool {
        let mut v = self.arrange(export);
        let Some(from) = v.iter().position(|x| *x == id) else { return false };
        let to = to.min(v.len() - 1);
        if from == to {
            return false;
        }
        let x = v.remove(from);
        v.insert(to, x);
        self.order = v;
        self.tidy(export);
        true
    }

    /// Moves clip `id` one place earlier (`-1`) or later (`1`), skipping clips that are left
    /// out, so each press changes what plays. False at an end.
    pub fn nudge(&mut self, export: &[u64], id: u64, dir: i32) -> bool {
        let v = self.arrange(export);
        let Some(from) = v.iter().position(|x| *x == id) else { return false };
        let mut to = from as i64;
        loop {
            to += dir.signum() as i64;
            if to < 0 || to >= v.len() as i64 {
                return false;
            }
            // Past one clip that plays (or straight to the next place when this one is out).
            if !self.is_off(v[to as usize]) || self.is_off(id) {
                break;
            }
        }
        self.place(export, id, to as usize)
    }

    /// Puts clip `id` in or out of the sequence.
    pub fn toggle(&mut self, id: u64) {
        match self.off.iter().position(|x| *x == id) {
            Some(i) => {
                self.off.remove(i);
            }
            None => self.off.push(id),
        }
    }

    /// Forgets ids of clips that are gone, and an order that is the export order anyway.
    pub fn tidy(&mut self, export: &[u64]) {
        self.order.retain(|id| export.contains(id));
        if self.order == export {
            self.order.clear();
        }
        self.off.retain(|id| export.contains(id));
        self.joins.retain(|id, _| export.contains(id));
    }
}

/// What the encoder needs to join one sequence: the transition at each join, the seconds
/// asked for, and the size match. `Joins::default()` is straight cuts with black bars (as a
/// crossfade of 0 always was).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Joins {
    /// The sequence's transition.
    pub style: Transition,
    /// Seconds asked for every transition (each is clamped to its clips: [`Joins::secs`]).
    pub secs: f64,
    /// A join's own transition (`each[i]` joins clip `i` and `i + 1`); `None` = `style`.
    pub each: Vec<Option<Transition>>,
    pub fit: SizeMatch,
}

impl Joins {
    /// Straight cuts.
    pub fn cut() -> Joins {
        Joins::default()
    }

    /// A fade of `secs` at every join (what a crossfade was before transitions).
    pub fn fade(secs: f64) -> Joins {
        Joins { secs, ..Joins::default() }
    }

    pub fn with(style: Transition, secs: f64) -> Joins {
        Joins { style, secs, ..Joins::default() }
    }

    /// The transition at join `i`, as asked (before the length check).
    pub fn at(&self, i: usize) -> Transition {
        self.each.get(i).copied().flatten().unwrap_or(self.style)
    }

    /// The seconds of each join between clips of these output lengths: 0 for a cut (or a
    /// transition asked at 0 s), else the asked length, at most half of the shorter clip on
    /// either side (so a clip is never eaten by both of its joins).
    pub fn secs(&self, lens: &[f64]) -> Vec<f64> {
        (1..lens.len())
            .map(|i| {
                if self.at(i - 1) == Transition::Cut || self.secs <= 0.0 {
                    return 0.0;
                }
                let room = lens[i - 1].min(lens[i]) / 2.0;
                // Below a frame or so a transition can't be seen: a cut.
                let d = self.secs.min(room).max(0.0);
                if d < 0.04 { 0.0 } else { d }
            })
            .collect()
    }

    /// The transition really made at each join: `Cut` where the length came out 0.
    pub fn made(&self, lens: &[f64]) -> Vec<Transition> {
        self.secs(lens).iter().enumerate().map(|(i, d)| if *d > 0.0 { self.at(i) } else { Transition::Cut }).collect()
    }

    /// Output seconds of clips of these lengths joined: each transition overlaps two clips.
    pub fn total(&self, lens: &[f64]) -> f64 {
        lens.iter().sum::<f64>() - self.secs(lens).iter().sum::<f64>()
    }

    /// Every join is a cut.
    pub fn all_cuts(&self, lens: &[f64]) -> bool {
        self.secs(lens).iter().all(|d| *d <= 0.0)
    }
}

/// Where each clip starts on the sequence's clock (output seconds): each one where the one
/// before it ends, less the seconds of the join between them (`secs[i]` joins `i` and `i + 1`).
pub fn starts(lens: &[f64], secs: &[f64]) -> Vec<f64> {
    let mut at = 0.0;
    let mut out = Vec::with_capacity(lens.len());
    for (i, len) in lens.iter().enumerate() {
        if i > 0 {
            at -= secs.get(i - 1).copied().unwrap_or(0.0);
        }
        out.push(at);
        at += len;
    }
    out
}

/// The shortest clip a trim on the sequence timeline leaves, output seconds.
pub const MIN_TRIM: f64 = 0.1;

/// Trims a clip from the sequence timeline: its in point (`head`) or out point moves by
/// `d_out` output seconds (later is positive). Returns the new `(start, end)` in source
/// seconds: inside the source (`0..src_dur`, no end limit when the length is unknown), and
/// never shorter than [`MIN_TRIM`] output seconds.
pub fn trim(start: f64, end: f64, speed: f64, src_dur: f64, head: bool, d_out: f64) -> (f64, f64) {
    let speed = if speed > 0.0 { speed } else { 1.0 };
    let min = MIN_TRIM * speed;
    let d = d_out * speed;
    let limit = if src_dur > 0.0 { src_dur } else { f64::INFINITY };
    if head {
        let s = (start + d).clamp(0.0, (end - min).max(0.0));
        (s, end)
    } else {
        let e = (end + d).clamp((start + min).min(limit), limit.max(start + min));
        (start, e)
    }
}

/// Where a dragged clip lands among the clips that play: its centre's place among the other
/// clips' centres (`centres`: id and centre on the sequence's clock).
pub fn drop_index(centres: &[(u64, f64)], id: u64, centre: f64) -> usize {
    centres.iter().filter(|(c, _)| *c != id).filter(|(_, x)| *x < centre).count()
}

/// The place among *all* clips (left-out ones too, as [`Story::place`] takes it) for a clip
/// dropped at place `k` among the playing ones (`playing` without the dragged clip).
pub fn place_among_all(all: &[u64], playing: &[u64], id: u64, k: usize) -> usize {
    let others: Vec<u64> = all.iter().copied().filter(|x| *x != id).collect();
    let rest: Vec<u64> = playing.iter().copied().filter(|x| *x != id).collect();
    match rest.get(k) {
        // Before that playing clip.
        Some(next) => others.iter().position(|x| x == next).unwrap_or(others.len()),
        // After the last playing clip.
        None => rest.last().and_then(|last| others.iter().position(|x| x == last)).map_or(others.len(), |p| p + 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn story_defaults_to_export_order_and_follows_moves() {
        let export = [1, 2, 3, 4];
        let mut s = Story::default();
        assert_eq!(s.arrange(&export), vec![1, 2, 3, 4]);
        assert!(s.place(&export, 4, 0));
        assert_eq!(s.arrange(&export), vec![4, 1, 2, 3]);
        // A clip made later goes to the end; a deleted one drops out.
        assert_eq!(s.arrange(&[1, 2, 3, 4, 5]), vec![4, 1, 2, 3, 5]);
        assert_eq!(s.arrange(&[1, 3, 4]), vec![4, 1, 3]);
        // Moving back to the export order forgets the order.
        assert!(s.place(&export, 4, 3));
        assert!(s.order.is_empty());
        assert!(!s.place(&export, 4, 3));
    }

    #[test]
    fn story_leaves_clips_out_and_nudges_past_them() {
        let export = [1, 2, 3, 4];
        let mut s = Story::default();
        s.toggle(2);
        assert_eq!(s.playing(&export), vec![1, 3, 4]);
        // 3 moves before 1, past the left-out 2, in one press.
        assert!(s.nudge(&export, 3, -1));
        assert_eq!(s.playing(&export), vec![3, 1, 4]);
        assert!(!s.nudge(&export, 3, -1));
        assert!(s.nudge(&export, 4, -1));
        assert_eq!(s.playing(&export), vec![3, 4, 1]);
        s.toggle(2);
        assert_eq!(s.playing(&export).len(), 4);
        assert!(!s.nudge(&export, 99, 1));
    }

    #[test]
    fn joins_clamp_to_half_the_shorter_neighbour() {
        let j = Joins::with(Transition::WipeLeft, 2.0);
        assert_eq!(j.secs(&[10.0, 3.0, 10.0]), vec![1.5, 1.5]);
        assert_eq!(j.total(&[10.0, 3.0, 10.0]), 20.0);
        // One clip: no joins.
        assert!(j.secs(&[5.0]).is_empty());
        assert_eq!(j.total(&[5.0]), 5.0);
        // Cut and 0 s are straight cuts.
        assert_eq!(Joins::with(Transition::Cut, 1.0).secs(&[4.0, 4.0]), vec![0.0]);
        assert_eq!(Joins::with(Transition::Fade, 0.0).total(&[4.0, 4.0]), 8.0);
        // A join of its own.
        let mut j = Joins::with(Transition::Fade, 1.0);
        j.each = vec![None, Some(Transition::Cut), Some(Transition::ZoomIn)];
        assert_eq!(j.made(&[4.0, 4.0, 4.0, 4.0]), vec![Transition::Fade, Transition::Cut, Transition::ZoomIn]);
        assert_eq!(j.total(&[4.0, 4.0, 4.0, 4.0]), 14.0);
        // Too short to show: a cut.
        assert_eq!(Joins::fade(1.0).made(&[0.05, 4.0]), vec![Transition::Cut]);
    }

    #[test]
    fn old_and_empty_stories_round_trip() {
        let s: Story = serde_json::from_str("{}").unwrap();
        assert!(s.is_empty());
        let mut s = Story::default();
        s.joins.insert(7, Transition::CircleOpen);
        let back: Story = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
        assert_eq!(serde_json::to_string(&Story::default()).unwrap(), "{}");
    }

    #[test]
    fn clips_start_where_the_last_ends_less_the_join() {
        assert_eq!(starts(&[4.0, 3.0, 5.0], &[1.0, 0.5]), vec![0.0, 3.0, 5.5]);
        assert_eq!(starts(&[4.0, 3.0], &[0.0]), vec![0.0, 4.0]);
        assert!(starts(&[], &[]).is_empty());
    }

    #[test]
    fn trims_stay_inside_the_source_and_keep_a_minimum() {
        // In point 2 s later; out point 1 s earlier.
        assert_eq!(trim(10.0, 20.0, 1.0, 60.0, true, 2.0), (12.0, 20.0));
        assert_eq!(trim(10.0, 20.0, 1.0, 60.0, false, -1.0), (10.0, 19.0));
        // Never before the file's start or past its end.
        assert_eq!(trim(1.0, 20.0, 1.0, 60.0, true, -5.0), (0.0, 20.0));
        assert_eq!(trim(10.0, 58.0, 1.0, 60.0, false, 5.0), (10.0, 60.0));
        // Never shorter than the minimum.
        let (a, b) = trim(10.0, 20.0, 1.0, 60.0, true, 50.0);
        assert!((b - a - MIN_TRIM).abs() < 1e-9);
        let (a, b) = trim(10.0, 20.0, 1.0, 60.0, false, -50.0);
        assert!((b - a - MIN_TRIM).abs() < 1e-9);
        // Output seconds at 2× are twice the source seconds.
        assert_eq!(trim(10.0, 20.0, 2.0, 60.0, true, 1.0), (12.0, 20.0));
        // Unknown length: no end limit.
        assert_eq!(trim(10.0, 20.0, 1.0, 0.0, false, 5.0), (10.0, 25.0));
    }

    #[test]
    fn drops_land_between_the_playing_clips() {
        let centres = [(1, 2.0), (2, 6.0), (3, 10.0)];
        assert_eq!(drop_index(&centres, 1, 7.0), 1);
        assert_eq!(drop_index(&centres, 3, 0.5), 0);
        assert_eq!(drop_index(&centres, 1, 99.0), 2);
        // With 2 left out (all = 1 2 3 4, playing = 1 3 4): dragging 4 before 3.
        let all = [1, 2, 3, 4];
        let playing = [1, 3, 4];
        let k = drop_index(&[(1, 1.0), (3, 5.0), (4, 9.0)], 4, 4.0);
        assert_eq!(k, 1);
        let to = place_among_all(&all, &playing, 4, k);
        let mut s = Story::default();
        s.toggle(2);
        s.place(&all, 4, to);
        assert_eq!(s.playing(&all), vec![1, 4, 3]);
        // To the end, and to the front.
        assert_eq!(place_among_all(&all, &playing, 1, 2), 3);
        assert_eq!(place_among_all(&all, &playing, 4, 0), 0);
    }
}
