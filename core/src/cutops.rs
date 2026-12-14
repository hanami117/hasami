//! Cutting speed-ups: edits on clips that the timeline's right-click menu, the
//! palette and the keys share. Each works on a [`Project`] and is one undo step in the app.

use crate::project::{MIN_CLIP, Project};

/// Clips `ids` (of one source) become one clip from the earliest in to the latest out. The
/// first of them in time keeps its settings; the others go. Returns the kept clip's id; `None`
/// when fewer than two clips of one source were given.
pub fn merge(doc: &mut Project, ids: &[u64]) -> Option<u64> {
    let mut clips: Vec<(u64, u64, f64, f64)> = ids.iter().filter_map(|i| doc.clip(*i)).map(|c| (c.id, c.source, c.start, c.end)).collect();
    clips.sort_by(|a, b| a.2.total_cmp(&b.2));
    let (keep, source, _, _) = *clips.first()?;
    if clips.len() < 2 || clips.iter().any(|c| c.1 != source) {
        return None;
    }
    let (a, b) = (clips[0].2, clips.iter().map(|c| c.3).fold(f64::MIN, f64::max));
    let gone: Vec<u64> = clips[1..].iter().map(|c| c.0).collect();
    // The fade out belongs to the piece that ends last.
    let last = clips.iter().max_by(|x, y| x.3.total_cmp(&y.3)).map(|c| c.0)?;
    let fade_out = doc.clip(last).map_or(0.0, |c| c.filters.fade_out);
    doc.clips.retain(|c| !gone.contains(&c.id));
    let c = doc.clip_mut(keep)?;
    c.start = a;
    c.end = b;
    c.filters.fade_out = fade_out;
    Some(keep)
}

/// The clips of `source` that touch or overlap `id` (within `slack` seconds), `id` first:
/// what `M`erge takes when only one clip is selected.
pub fn touching(doc: &Project, id: u64, slack: f64) -> Vec<u64> {
    let Some(c) = doc.clip(id) else { return Vec::new() };
    let mut out = vec![id];
    let (mut a, mut b) = (c.start, c.end);
    // Grow both ways until nothing more touches the run.
    loop {
        let more: Vec<(u64, f64, f64)> = doc.clips.iter().filter(|o| o.source == c.source && !out.contains(&o.id) && o.start <= b + slack && o.end >= a - slack).map(|o| (o.id, o.start, o.end)).collect();
        if more.is_empty() {
            return out;
        }
        for (i, s, e) in more {
            out.push(i);
            a = a.min(s);
            b = b.max(e);
        }
    }
}

/// Multiplies a clip's length by `factor` around its centre, slid back inside `[0, dur]` when
/// it would leave the source (and cut to the source when longer). True when it changed.
pub fn scale_len(doc: &mut Project, id: u64, factor: f64) -> bool {
    let Some(c) = doc.clip(id) else { return false };
    let dur = doc.source(c.source).map_or(0.0, |s| s.duration());
    let len = (c.len() * factor).max(MIN_CLIP);
    let len = if dur > 0.0 { len.min(dur) } else { len };
    let mid = (c.start + c.end) / 2.0;
    let mut a = (mid - len / 2.0).max(0.0);
    if dur > 0.0 {
        a = a.min(dur - len);
    }
    let (a, b) = (a.max(0.0), a.max(0.0) + len);
    let Some(c) = doc.clip_mut(id) else { return false };
    let changed = (c.start - a).abs() > 1e-9 || (c.end - b).abs() > 1e-9;
    c.start = a;
    c.end = b;
    changed
}

/// The stretch between the marks around `t`: the last mark before it (or 0) and the first
/// after it (or `dur`). `marks` need not be sorted.
pub fn between_marks(marks: &[f64], t: f64, dur: f64) -> (f64, f64) {
    let a = marks.iter().copied().filter(|m| *m <= t + 1e-6).fold(0.0, f64::max);
    let b = marks.iter().copied().filter(|m| *m > t + 1e-6).fold(dur, f64::min);
    (a, b.max(a))
}

/// Grows a clip out to the marks next to it: its in to the last mark before the in (or the
/// start), its out to the first mark after the out (or the end). An edge already on a mark
/// goes on to the next one, so pressing again keeps growing. True when it changed.
pub fn expand_to_marks(doc: &mut Project, id: u64, marks: &[f64]) -> bool {
    const ON: f64 = 0.02;
    let Some(c) = doc.clip(id) else { return false };
    let dur = doc.source(c.source).map_or(c.end, |s| s.duration()).max(c.end);
    let a = marks.iter().copied().filter(|m| *m < c.start - ON).fold(0.0, f64::max);
    let b = marks.iter().copied().filter(|m| *m > c.end + ON).fold(dur, f64::min);
    let Some(c) = doc.clip_mut(id) else { return false };
    let changed = (c.start - a).abs() > 1e-9 || (c.end - b).abs() > 1e-9;
    c.start = a;
    c.end = b;
    changed
}

/// The gap between clips of `source` around `t`: from the end of the clip before (or 0) to
/// the start of the clip after (or `dur`). `None` when `t` is inside a clip or the gap is too
/// short to clip.
pub fn gap_at(doc: &Project, source: u64, t: f64, dur: f64) -> Option<(f64, f64)> {
    let clips = doc.clips_of(source);
    if clips.iter().any(|c| t >= c.start && t < c.end) {
        return None;
    }
    let a = clips.iter().filter(|c| c.end <= t).map(|c| c.end).fold(0.0, f64::max);
    let b = clips.iter().filter(|c| c.start > t).map(|c| c.start).fold(dur, f64::min);
    (b - a >= MIN_CLIP).then_some((a, b))
}

/// A clip in every gap between two clips of `source` (not before the first or after the
/// last). Returns the new clips.
pub fn fill_gaps(doc: &mut Project, source: u64) -> Vec<u64> {
    let clips = doc.clips_of(source);
    let mut gaps = Vec::new();
    let mut reach = f64::MIN;
    for c in &clips {
        if reach > f64::MIN && c.start - reach >= MIN_CLIP {
            gaps.push((reach, c.start));
        }
        reach = reach.max(c.end);
    }
    gaps.into_iter().filter_map(|(a, b)| doc.add_clip(source, a, b)).collect()
}

/// Splits a clip into `n` equal pieces (as long as each stays at least [`MIN_CLIP`]). Returns
/// the pieces in order.
pub fn split_equal(doc: &mut Project, id: u64, n: usize) -> Vec<u64> {
    let Some(c) = doc.clip(id) else { return Vec::new() };
    let n = n.clamp(1, ((c.len() / MIN_CLIP).floor() as usize).max(1));
    let step = c.len() / n as f64;
    let cuts: Vec<f64> = (1..n).map(|k| c.start + step * k as f64).collect();
    doc.split_at_all(id, &cuts)
}

/// Splits a clip every `secs` seconds from its in point (the last piece takes what is left,
/// joined to the one before when shorter than [`MIN_CLIP`]). Returns the pieces in order.
pub fn split_every(doc: &mut Project, id: u64, secs: f64) -> Vec<u64> {
    let Some(c) = doc.clip(id) else { return Vec::new() };
    if !(secs.is_finite() && secs >= MIN_CLIP) {
        return vec![id];
    }
    let n = ((c.len() - MIN_CLIP) / secs).floor().max(0.0) as usize;
    let cuts: Vec<f64> = (1..=n).map(|k| c.start + secs * k as f64).filter(|t| *t < c.end - MIN_CLIP).collect();
    doc.split_at_all(id, &cuts)
}

/// Clip times as text for the clipboard: `1:23.40-1:45.00` (hours when needed).
pub fn range_text(a: f64, b: f64) -> String {
    format!("{}-{}", time_text(a), time_text(b))
}

fn time_text(secs: f64) -> String {
    let ms = (secs.max(0.0) * 1000.0).round() as u64;
    let (s, m) = ((ms / 1000) % 60, ms / 60_000);
    let frac = ms % 1000;
    if m >= 60 { format!("{}:{:02}:{s:02}.{frac:03}", m / 60, m % 60) } else { format!("{m}:{s:02}.{frac:03}") }
}

/// Reads time ranges from text: one per line, or separated by `,` or `;`. A range is two times
/// (`83.4`, `1:23.4`, `1:02:03`, an `s` allowed) joined by `-`, `–`, `—`, `to` or `..`, or a
/// start and a length (`1:20+15`). Empty and unreadable pieces are skipped; ranges come back
/// in the order given, each with its start before its end.
pub fn parse_ranges(text: &str) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    for piece in text.split(['\n', ',', ';']) {
        let p = piece.trim();
        if p.is_empty() {
            continue;
        }
        if let Some(r) = parse_one(p) {
            out.push(r);
        }
    }
    out
}

fn parse_one(p: &str) -> Option<(f64, f64)> {
    let time = |s: &str| crate::project::parse_time(s, 0.0).filter(|t| t.is_finite());
    if let Some((a, len)) = p.split_once('+') {
        let (a, len) = (time(a)?, time(len)?);
        return (len >= MIN_CLIP).then_some((a, a + len));
    }
    let norm = p.replace(['–', '—'], "-").replace("..", "-").replace(" to ", "-");
    let (a, b) = norm.split_once('-')?;
    let (a, b) = (time(a)?, time(b)?);
    let (a, b) = (a.min(b), a.max(b));
    (b - a >= MIN_CLIP).then_some((a, b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn doc(dur: f64) -> (Project, u64) {
        let mut d = Project::default();
        let src = d.add_source(PathBuf::from("/tmp/a.mp4"));
        d.source_mut(src).unwrap().info = Some(crate::probe::MediaInfo { duration: dur, ..Default::default() });
        (d, src)
    }

    fn span(d: &Project, id: u64) -> (f64, f64) {
        let c = d.clip(id).unwrap();
        ((c.start * 1000.0).round() / 1000.0, (c.end * 1000.0).round() / 1000.0)
    }

    #[test]
    fn merging_keeps_the_first_clip_and_spans_them_all() {
        let (mut d, src) = doc(100.0);
        let a = d.add_clip(src, 10.0, 20.0).unwrap();
        let b = d.add_clip(src, 15.0, 30.0).unwrap();
        let c = d.add_clip(src, 50.0, 60.0).unwrap();
        d.clip_mut(a).unwrap().label = "keep".into();
        assert_eq!(merge(&mut d, &[c, b, a]), Some(a));
        assert_eq!(span(&d, a), (10.0, 60.0));
        assert_eq!(d.clip(a).unwrap().label, "keep");
        assert_eq!(d.clips.len(), 1);
        // One clip alone: nothing to merge.
        assert_eq!(merge(&mut d, &[a]), None);
    }

    #[test]
    fn touching_finds_a_run_of_overlapping_or_adjacent_clips() {
        let (mut d, src) = doc(100.0);
        let a = d.add_clip(src, 10.0, 20.0).unwrap();
        let b = d.add_clip(src, 20.0, 30.0).unwrap();
        let c = d.add_clip(src, 29.0, 35.0).unwrap();
        let far = d.add_clip(src, 50.0, 60.0).unwrap();
        let mut run = touching(&d, b, 0.01);
        run.sort();
        assert_eq!(run, vec![a, b, c]);
        assert_eq!(touching(&d, far, 0.01), vec![far]);
    }

    #[test]
    fn double_and_halve_keep_the_centre_and_stay_inside() {
        let (mut d, src) = doc(100.0);
        let a = d.add_clip(src, 40.0, 50.0).unwrap();
        assert!(scale_len(&mut d, a, 2.0));
        assert_eq!(span(&d, a), (35.0, 55.0));
        assert!(scale_len(&mut d, a, 0.5));
        assert_eq!(span(&d, a), (40.0, 50.0));
        // Near the end it slides back in; longer than the source it is the source.
        let b = d.add_clip(src, 90.0, 100.0).unwrap();
        scale_len(&mut d, b, 2.0);
        assert_eq!(span(&d, b), (80.0, 100.0));
        scale_len(&mut d, b, 20.0);
        assert_eq!(span(&d, b), (0.0, 100.0));
    }

    #[test]
    fn expanding_to_marks_goes_one_mark_further_each_time() {
        let (mut d, src) = doc(100.0);
        let a = d.add_clip(src, 42.0, 48.0).unwrap();
        let marks = [10.0, 40.0, 50.0, 70.0];
        assert!(expand_to_marks(&mut d, a, &marks));
        assert_eq!(span(&d, a), (40.0, 50.0));
        assert!(expand_to_marks(&mut d, a, &marks));
        assert_eq!(span(&d, a), (10.0, 70.0));
        assert!(expand_to_marks(&mut d, a, &marks));
        assert_eq!(span(&d, a), (0.0, 100.0));
        assert!(!expand_to_marks(&mut d, a, &marks));
    }

    #[test]
    fn marks_and_gaps_around_a_time() {
        assert_eq!(between_marks(&[30.0, 10.0, 60.0], 35.0, 100.0), (30.0, 60.0));
        assert_eq!(between_marks(&[], 35.0, 100.0), (0.0, 100.0));
        let (mut d, src) = doc(100.0);
        d.add_clip(src, 10.0, 20.0);
        d.add_clip(src, 50.0, 60.0);
        assert_eq!(gap_at(&d, src, 30.0, 100.0), Some((20.0, 50.0)));
        assert_eq!(gap_at(&d, src, 5.0, 100.0), Some((0.0, 10.0)));
        assert_eq!(gap_at(&d, src, 15.0, 100.0), None);
        let made = fill_gaps(&mut d, src);
        assert_eq!(made.len(), 1);
        assert_eq!(span(&d, made[0]), (20.0, 50.0));
        assert!(fill_gaps(&mut d, src).is_empty(), "no gaps left");
    }

    #[test]
    fn splitting_into_parts_and_every_n_seconds() {
        let (mut d, src) = doc(100.0);
        let a = d.add_clip(src, 0.0, 30.0).unwrap();
        let parts = split_equal(&mut d, a, 3);
        assert_eq!(parts.iter().map(|p| span(&d, *p)).collect::<Vec<_>>(), vec![(0.0, 10.0), (10.0, 20.0), (20.0, 30.0)]);
        let b = d.add_clip(src, 40.0, 65.0).unwrap();
        let parts = split_every(&mut d, b, 10.0);
        assert_eq!(parts.iter().map(|p| span(&d, *p)).collect::<Vec<_>>(), vec![(40.0, 50.0), (50.0, 60.0), (60.0, 65.0)]);
        // Exactly divisible: no sliver at the end.
        let c = d.add_clip(src, 70.0, 90.0).unwrap();
        assert_eq!(split_every(&mut d, c, 10.0).len(), 2);
    }

    #[test]
    fn ranges_read_and_write() {
        assert_eq!(range_text(83.4, 105.0), "1:23.400-1:45.000");
        assert_eq!(range_text(3725.5, 3730.0), "1:02:05.500-1:02:10.000");
        assert_eq!(parse_ranges(&range_text(83.4, 105.0)), vec![(83.4, 105.0)]);
        assert_eq!(parse_ranges("1:00 - 1:30\n90 to 100; 2:00–2:10, 5..1, 3:00+15, junk, 7-7"), vec![(60.0, 90.0), (90.0, 100.0), (120.0, 130.0), (1.0, 5.0), (180.0, 195.0)]);
        assert!(parse_ranges("https://example.com/a-b").is_empty());
    }
}
