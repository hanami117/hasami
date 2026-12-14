//! Timeline editing beyond dragging: arrow-key nudges of a handle or a clip, selecting several
//! clips (Ctrl / Shift click, a rubber band, Ctrl+A) and the wheel.

use std::time::{Duration, Instant};

use crate::state::{Grab, State};

/// Nudges closer together than this are one undo step.
const NUDGE_RUN: Duration = Duration::from_millis(700);

impl State {
    /// The arrows move the armed handle or clip: one frame, or one second with Shift. False
    /// when nothing is armed (the arrows then step frames).
    pub fn nudge(&mut self, forward: bool, second: bool) -> bool {
        let (Some(id), Some(grab)) = (self.sel, self.armed) else { return false };
        let Some(c) = self.doc.clip(id).cloned() else {
            self.armed = None;
            return false;
        };
        let fps = self.fps_now();
        let step = if second || fps <= 0.0 { 1.0 } else { 1.0 / fps };
        let dt = if forward { step } else { -step };
        // A quick run of nudges (a held key) is one undo step.
        let run = self.nudged_at.is_some_and(|t| t.elapsed() < NUDGE_RUN);
        if !run {
            self.history.checkpoint(&self.doc.clone());
        }
        self.nudged_at = Some(Instant::now());
        match grab {
            Grab::Start => {
                self.doc.set_start(id, self.quantize(c.start + dt));
            }
            Grab::End => {
                self.doc.set_end(id, self.quantize(c.end + dt));
            }
            Grab::Body => {
                let group: Vec<(u64, f64, f64)> = self.selected().iter().filter_map(|i| self.doc.clip(*i)).map(|k| (k.id, k.start, k.end)).collect();
                if group.len() > 1 {
                    // The whole selection moves, the gaps kept.
                    let to = self.quantize(c.start + dt);
                    self.move_group(&group, to - c.start);
                } else {
                    self.doc.slide(id, self.quantize(c.start + dt));
                }
            }
        }
        self.history.discard_if_same(&self.doc);
        self.touch();
        self.sync_fields();
        self.apply_loop();
        let Some(k) = self.doc.clip(id) else { return true };
        let show = match grab {
            Grab::End => self.last_frame_of(id).unwrap_or(k.end),
            _ => k.start,
        };
        self.reveal(show, show);
        self.show_frame(show);
        true
    }

    /// Every selected clip: `sel` first, then the others.
    pub fn selected(&self) -> Vec<u64> {
        self.sel.into_iter().chain(self.also.iter().copied()).collect()
    }

    /// Ctrl+click: adds the clip to the selection, or takes it out.
    pub fn toggle_selected(&mut self, id: u64) {
        let mut all = self.selected();
        if let Some(i) = all.iter().position(|x| *x == id) {
            all.remove(i);
        } else {
            all.push(id);
        }
        self.set_selection(all);
    }

    /// Shift+click: every clip of the source from the selected one to this one, in time.
    pub fn select_range_to(&mut self, id: u64) {
        let (Some(cur), Some(anchor)) = (self.cur, self.sel.and_then(|s| self.doc.clip(s)).map(|c| c.start)) else {
            self.select(Some(id));
            return;
        };
        let Some(t) = self.doc.clip(id).map(|c| c.start) else { return };
        let (lo, hi) = (anchor.min(t), anchor.max(t));
        let mut ids: Vec<u64> = self.doc.clips_of(cur).iter().filter(|c| c.start >= lo - 1e-9 && c.start <= hi + 1e-9).map(|c| c.id).collect();
        // The clicked clip leads, so the inspector shows it.
        ids.retain(|x| *x != id);
        ids.insert(0, id);
        self.set_selection(ids);
    }

    /// Shift+click in the Library's clip list: every clip of the list (the export order, all
    /// sources) from the selected one to this one; the clicked one leads.
    pub fn select_list_range_to(&mut self, id: u64) {
        let at = |x: u64| self.doc.clips.iter().position(|c| c.id == x);
        let (Some(a), Some(b)) = (self.sel.and_then(at), at(id)) else {
            self.select(Some(id));
            return;
        };
        let (lo, hi) = (a.min(b), a.max(b));
        let mut ids: Vec<u64> = self.doc.clips[lo..=hi].iter().map(|c| c.id).filter(|x| *x != id).collect();
        ids.insert(0, id);
        self.set_selection(ids);
    }

    /// Selects exactly these clips; the first one is the inspector's.
    pub fn set_selection(&mut self, ids: Vec<u64>) {
        let mut it = ids.into_iter();
        let first = it.next();
        self.select(first);
        self.also = it.filter(|x| Some(*x) != first).collect();
        self.also.dedup();
        // Several selected: the arrows move them together.
        if !self.also.is_empty() {
            self.armed = Some(Grab::Body);
        }
    }

    /// Ctrl+A: every clip of the source in the timeline.
    pub fn select_all(&mut self) {
        let Some(cur) = self.cur else { return };
        let ids: Vec<u64> = self.doc.clips_of(cur).iter().map(|c| c.id).collect();
        let keep = self.sel.filter(|s| ids.contains(s));
        let mut ordered: Vec<u64> = keep.into_iter().collect();
        ordered.extend(ids.into_iter().filter(|x| Some(*x) != keep));
        self.set_selection(ordered);
    }

    /// The rubber band ended over `[a, b]`: the clips it touches are selected (added to the
    /// selection with `add`).
    pub fn band_select(&mut self, a: f64, b: f64, add: bool) {
        let Some(cur) = self.cur else { return };
        let (lo, hi) = (a.min(b), a.max(b));
        let hit: Vec<u64> = self.doc.clips_of(cur).iter().filter(|c| c.end > lo && c.start < hi).map(|c| c.id).collect();
        let mut ids = if add { self.selected() } else { Vec::new() };
        for h in hit {
            if !ids.contains(&h) {
                ids.push(h);
            }
        }
        self.set_selection(ids);
    }

    /// A wheel or trackpad over the timeline: scroll through time, or zoom around the pointer
    /// with Ctrl. A notched mouse wheel glides; a trackpad moves at once (it is already smooth).
    pub fn wheel(&mut self, dx: f32, dy: f32, ctrl: bool, precise: bool, anchor: f64) {
        let spp = self.live.spp();
        if ctrl {
            let d = if dy.abs() >= dx.abs() { dy } else { dx };
            let factor = (1.0025f64).powf(-d as f64).clamp(0.4, 2.5);
            self.zoom_at(anchor, factor, !precise);
        } else {
            let d = if dx.abs() > dy.abs() { dx } else { dy };
            let k = if precise { 1.0 } else { 2.0 };
            self.pan(-(d as f64) * spp * k, !precise);
        }
    }

    /// A trackpad pinch over the timeline (macOS): the window scales by `1 / (1 + delta)` at
    /// once (the gesture is already smooth), `anchor` seconds staying under the fingers. The
    /// zoom keeps the same limits as the wheel and the keys. False when nothing moved.
    pub fn pinch(&mut self, delta: f32, anchor: f64) -> bool {
        if !delta.is_finite() || delta == 0.0 {
            return false;
        }
        let before = self.view;
        // A wild delta (winit says it may be anything) can't flip or blow up the window.
        let factor = (1.0 / (1.0 + delta as f64).max(0.2)).clamp(0.4, 2.5);
        self.zoom_at(anchor, factor, false);
        self.view != before
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use hasami_core::probe::MediaInfo;

    use crate::preview::Live2;
    use crate::state::{Grab, State};

    /// A state with one 60 s 25 fps source and clips at 5–10, 20–25 and 40–45 s. Every XDG
    /// folder points at a scratch folder first: edits autosave.
    pub(crate) fn state() -> (State, Vec<u64>) {
        static ENV: std::sync::Once = std::sync::Once::new();
        ENV.call_once(|| {
            let root = std::env::temp_dir().join(format!("hasami-tl-test-{}", std::process::id()));
            for (var, sub) in [("XDG_CONFIG_HOME", "config"), ("XDG_DATA_HOME", "data"), ("XDG_CACHE_HOME", "cache"), ("XDG_STATE_HOME", "state")] {
                // SAFETY: once, before any test in this module reads the environment.
                unsafe { std::env::set_var(var, root.join(sub)) };
            }
            unsafe { std::env::set_var("HASAMI_TEST_INSTANCE", "1") };
        });
        let mut s = State::new(rune::NativeSurface::new(), Arc::new(Live2::new()));
        let src = s.doc.add_source(PathBuf::from("/nowhere/test.mp4"));
        s.doc.source_mut(src).unwrap().info = Some(MediaInfo { duration: 60.0, fps: 25.0, width: 1280, height: 720, has_video: true, ..Default::default() });
        s.cur = Some(src);
        s.view = (0.0, 60.0);
        s.live.set_timeline(0.0, 60.0, 14.0, 600.0, 0.0, 100.0, true);
        let ids = [(5.0, 10.0), (20.0, 25.0), (40.0, 45.0)].iter().map(|(a, b)| s.doc.add_clip(src, *a, *b).unwrap()).collect();
        (s, ids)
    }

    #[test]
    fn black_bars_crop_the_clip_and_undo() {
        use hasami_core::analyse::{BarKind, Bars, Rect};
        let (mut s, ids) = state();
        let src = s.cur.unwrap();
        let bars = Bars { rect: Some(Rect { w: 1280, h: 536, x: 0, y: 92 }), kind: Some(BarKind::Letterbox), frame: (1280, 720), varies: false, samples: 20 };
        s.media.entry(src).or_default().bars = Some(bars);
        s.select(Some(ids[1]));
        crate::analysis::remove_bars(&mut s);
        let crop = s.sel_clip().unwrap().filters.crop.unwrap();
        assert!((crop.y - 92.0 / 720.0).abs() < 1e-9 && (crop.h - 536.0 / 720.0).abs() < 1e-9);
        // The handles show to adjust it, free (no shape kept); one undo takes it back.
        assert!(s.crop_edit && s.crop_aspect.is_none());
        s.undo();
        assert_eq!(s.sel_clip().unwrap().filters.crop, None);
        // With "find on open" on, new clips start without the bars; off, they don't.
        s.x.settings.bars_on_open = true;
        s.seek_exact(30.0);
        s.clip_whole();
        assert_eq!(s.sel_clip().unwrap().filters.crop, Some(crop));
        // No bars: nothing changes.
        s.media.get_mut(&src).unwrap().bars = Some(Bars { rect: None, kind: None, ..bars });
        s.select(Some(ids[2]));
        crate::analysis::remove_bars(&mut s);
        assert_eq!(s.sel_clip().unwrap().filters.crop, None);
    }

    #[test]
    fn whole_video_is_one_clip_made_once() {
        let (mut s, ids) = state();
        s.select(Some(ids[0]));
        s.clip_whole();
        assert_eq!(s.doc.clips.len(), 4);
        let c = s.sel_clip().unwrap().clone();
        assert_eq!((c.start, c.end), (0.0, 60.0));
        // Again: the same clip is selected, not a second one made; one undo takes it back.
        s.select(Some(ids[1]));
        s.clip_whole();
        assert_eq!((s.doc.clips.len(), s.sel), (4, Some(c.id)));
        s.undo();
        assert_eq!(s.doc.clips.len(), 3);
        // A source that was not read has no length: no clip, a message instead.
        let other = s.doc.add_source(PathBuf::from("/nowhere/unread.mp4"));
        s.cur = Some(other);
        s.clip_whole();
        assert_eq!(s.doc.clips.len(), 3);
        assert_eq!(s.toasts.last().map(|t| t.title.as_str()), Some("No clip here"));
    }

    fn spans(s: &State) -> Vec<(f64, f64)> {
        s.doc.clips.iter().map(|c| (c.start, c.end)).collect()
    }

    #[test]
    fn dragging_one_of_several_selected_clips_moves_them_all() {
        let (mut s, ids) = state();
        s.select_all();
        // Press on the middle one: the selection stays; 3 s on, all move 3 s, gaps kept.
        s.drag_begin(ids[1], Grab::Body);
        assert_eq!(s.selected().len(), 3);
        s.drag_move(3.0, 0.1, true);
        assert_eq!(spans(&s), vec![(8.0, 13.0), (23.0, 28.0), (43.0, 48.0)]);
        // Far past the end: the last clip stops at the end of the source and the rest follow.
        s.drag_move(40.0, 0.1, true);
        assert_eq!(spans(&s), vec![(20.0, 25.0), (35.0, 40.0), (55.0, 60.0)]);
        // And past the start.
        s.drag_move(-40.0, 0.1, true);
        assert_eq!(spans(&s), vec![(0.0, 5.0), (15.0, 20.0), (35.0, 40.0)]);
        s.drag_move(10.0, 0.1, true);
        s.drag_end(false);
        assert_eq!(spans(&s), vec![(15.0, 20.0), (30.0, 35.0), (50.0, 55.0)]);
        // One gesture is one undo step.
        s.undo();
        assert_eq!(spans(&s), vec![(5.0, 10.0), (20.0, 25.0), (40.0, 45.0)]);
        // Escape puts them back.
        s.drag_begin(ids[0], Grab::Body);
        s.drag_move(5.0, 0.1, true);
        s.drag_end(true);
        assert_eq!(spans(&s), vec![(5.0, 10.0), (20.0, 25.0), (40.0, 45.0)]);
        // One clip dragged on its own, with others not selected: only it moves.
        s.select(Some(ids[0]));
        s.drag_begin(ids[0], Grab::Body);
        s.drag_move(2.0, 0.1, true);
        s.drag_end(false);
        assert_eq!(spans(&s), vec![(7.0, 12.0), (20.0, 25.0), (40.0, 45.0)]);
    }

    #[test]
    fn arrows_move_the_whole_selection() {
        let (mut s, ids) = state();
        s.select(Some(ids[0]));
        s.toggle_selected(ids[2]);
        assert_eq!(s.armed, Some(Grab::Body));
        assert!(s.nudge(true, true));
        assert_eq!(spans(&s), vec![(6.0, 11.0), (20.0, 25.0), (41.0, 46.0)]);
        assert!(s.nudge(false, true));
        assert!(s.nudge(false, true));
        assert_eq!(spans(&s), vec![(4.0, 9.0), (20.0, 25.0), (39.0, 44.0)]);
        // Stops when one meets the start.
        for _ in 0..10 {
            s.nudge(false, true);
        }
        assert_eq!(spans(&s)[0].0, 0.0);
        assert_eq!(spans(&s)[2], (35.0, 40.0));
    }

    #[test]
    fn the_library_list_takes_ctrl_and_shift_and_delete_removes_them_all() {
        let (mut s, ids) = state();
        s.select(Some(ids[0]));
        s.toggle_selected(ids[2]);
        assert_eq!(s.selected(), vec![ids[0], ids[2]]);
        s.select(Some(ids[0]));
        s.select_list_range_to(ids[2]);
        assert_eq!((s.sel, s.selected().len()), (Some(ids[2]), 3));
        // Delete takes every selected clip, in one undo step.
        s.select(Some(ids[0]));
        s.toggle_selected(ids[1]);
        s.delete_selected();
        assert_eq!(s.doc.clips.len(), 1);
        assert_eq!(s.sel, Some(ids[2]));
        s.undo();
        assert_eq!(s.doc.clips.len(), 3);
    }

    #[test]
    fn selecting_several_clips() {
        let (mut s, ids) = state();
        s.select(Some(ids[0]));
        s.toggle_selected(ids[2]);
        assert_eq!(s.selected(), vec![ids[0], ids[2]]);
        s.toggle_selected(ids[0]);
        assert_eq!(s.selected(), vec![ids[2]]);
        // Shift: everything between, the clicked one leads.
        s.select(Some(ids[0]));
        s.select_range_to(ids[2]);
        assert_eq!(s.sel, Some(ids[2]));
        assert_eq!(s.selected().len(), 3);
        // A rubber band over 8–22 s touches the first two.
        s.select(None);
        s.band_select(22.0, 8.0, false);
        assert_eq!(s.selected(), vec![ids[0], ids[1]]);
        s.band_select(41.0, 42.0, true);
        assert_eq!(s.selected().len(), 3);
        // A plain select drops the others.
        s.select(Some(ids[1]));
        assert!(s.also.is_empty());
        // Deleting several is one undo step.
        s.select_all();
        assert_eq!(s.selected().len(), 3);
        s.delete_selected();
        assert!(s.doc.clips.is_empty() && s.sel.is_none() && s.also.is_empty());
        s.undo();
        assert_eq!(s.doc.clips.len(), 3);
    }

    #[test]
    fn arrows_nudge_the_held_handle() {
        let (mut s, ids) = state();
        // Nothing held: the arrows step frames.
        s.select(Some(ids[1]));
        assert!(!s.nudge(true, false));
        s.armed = Some(Grab::Start);
        assert!(s.nudge(true, false));
        assert!(s.nudge(true, false));
        assert!((s.doc.clip(ids[1]).unwrap().start - 20.08).abs() < 1e-9);
        assert!(s.nudge(false, true));
        assert!((s.doc.clip(ids[1]).unwrap().start - 19.08).abs() < 1e-9);
        // A quick run of nudges is one undo step.
        s.undo();
        assert_eq!(s.doc.clip(ids[1]).unwrap().start, 20.0);
        // The out point and the whole clip.
        s.armed = Some(Grab::End);
        s.nudged_at = None;
        s.nudge(false, false);
        assert!((s.doc.clip(ids[1]).unwrap().end - 24.96).abs() < 1e-9);
        s.armed = Some(Grab::Body);
        s.nudge(true, true);
        let c = s.doc.clip(ids[1]).unwrap();
        assert!((c.start - 21.0).abs() < 1e-9 && (c.end - 25.96).abs() < 1e-9);
        // Selecting another clip lets go.
        s.select(Some(ids[0]));
        assert_eq!(s.armed, None);
    }

    #[test]
    fn magnets_say_what_they_are() {
        let (mut s, ids) = state();
        let src = s.cur.unwrap();
        s.doc.source_mut(src).unwrap().markers = vec![30.0];
        s.doc.source_mut(src).unwrap().scenes = vec![33.0];
        let spp = 0.1;
        assert_eq!(s.snap_time(30.3, ids[0], spp, 12.0), Some((30.0, "Marker")));
        assert_eq!(s.snap_time(32.5, ids[0], spp, 12.0), Some((33.0, "Scene cut")));
        assert_eq!(s.snap_time(12.4, ids[0], spp, 12.0), Some((12.0, "Playhead")));
        assert_eq!(s.snap_time(19.6, ids[0], spp, 12.0), Some((20.0, "Clip edge")));
        assert_eq!(s.snap_time(15.0, ids[0], spp, 12.0), None);
        s.snap = false;
        assert_eq!(s.snap_time(30.0, ids[0], spp, 12.0), None);
    }

    #[test]
    fn the_window_glides_and_zoom_keeps_the_anchor() {
        let (mut s, _) = state();
        s.zoom_at(15.0, 0.5, true);
        let goal = s.view_goal.unwrap();
        assert!((goal.1 - goal.0 - 30.0).abs() < 1e-9);
        let mut t = 0.0;
        let mut steps = 0;
        while s.view_goal.is_some() && steps < 200 {
            t += 1.0 / 120.0;
            s.step_view(t);
            steps += 1;
            // 15 s stays where it was drawn: a quarter of the way in.
            let (a, b) = s.view;
            assert!(((15.0 - a) / (b - a) - 0.25).abs() < 1e-6, "{:?}", s.view);
        }
        assert!(steps > 5 && steps < 120, "{steps}");
        assert!(s.view_goal.is_none());
        assert_eq!(s.view.0.to_bits(), goal.0.to_bits());
        assert_eq!(s.view.1.to_bits(), goal.1.to_bits());
        // Wheel notches add up: two pans glide twice as far.
        s.pan(2.0, true);
        s.pan(2.0, true);
        assert!((s.view_target().0 - (goal.0 + 4.0)).abs() < 1e-9);
        // A trackpad moves at once.
        s.wheel(0.0, -10.0, false, true, 0.0);
        assert!(s.view_goal.is_none());
    }

    /// Where `t` is drawn in the window, 0 = left edge, 1 = right edge.
    fn place(s: &State, t: f64) -> f64 {
        (t - s.view.0) / (s.view.1 - s.view.0)
    }

    #[test]
    fn a_pinch_zooms_around_the_fingers_within_the_limits() {
        let (mut s, _) = state();
        // A pinch out (spreading the fingers) zooms in at once, 15 s staying a quarter in.
        assert!(s.pinch(0.5, 15.0));
        assert!(s.view_goal.is_none());
        assert!((s.view.1 - s.view.0 - 40.0).abs() < 1e-9, "{:?}", s.view);
        assert!((place(&s, 15.0) - 0.25).abs() < 1e-9);
        // Many small steps, as a trackpad sends them, keep the same point still.
        for _ in 0..20 {
            s.pinch(0.05, 15.0);
            assert!((place(&s, 15.0) - 0.25).abs() < 1e-9, "{:?}", s.view);
        }
        // In as far as it goes: the wheel's limit, 12 frames at 25 fps.
        for _ in 0..200 {
            s.pinch(0.2, 15.0);
        }
        assert!((s.view.1 - s.view.0 - 12.0 / 25.0).abs() < 1e-9, "{:?}", s.view);
        assert!((place(&s, 15.0) - 0.25).abs() < 1e-9);
        assert!(!s.pinch(0.2, 15.0), "past the limit nothing moves");
        // Out as far as it goes: the whole source.
        for _ in 0..200 {
            s.pinch(-0.2, 15.0);
        }
        assert_eq!(s.view, (0.0, 60.0));
        assert!(!s.pinch(-0.2, 15.0));
        // Pinching in then out by the same amount comes back to the same window (f32 deltas).
        s.set_view(10.0, 30.0);
        s.pinch(0.25, 22.0);
        s.pinch(1.0 / 1.25 - 1.0, 22.0);
        assert!((s.view.0 - 10.0).abs() < 1e-5 && (s.view.1 - 30.0).abs() < 1e-5, "{:?}", s.view);
        // Nonsense deltas do nothing; a huge one is held to one step.
        assert!(!s.pinch(f32::NAN, 22.0));
        assert!(!s.pinch(0.0, 22.0));
        s.pinch(-5.0, 22.0);
        assert!((s.view.1 - s.view.0 - 50.0).abs() < 1e-5, "{:?}", s.view);
    }
}
