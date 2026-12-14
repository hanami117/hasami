//! Cutting speed-ups: `V` ranges, the timeline's right-click menu
//! actions, snapping the playhead, and the clip commands (merge, double / halve, expand to
//! marks, split into parts, fill gaps, copy and paste times, random source). The edits
//! themselves are in `hasami_core::cutops`; this is the app's side of them.

use hasami_core::cutops;

use super::*;

/// The state of the speed-ups, kept apart from the rest of [`State`].
#[derive(Default)]
pub struct CutUi {
    /// The timeline's right-click menu, when open.
    pub menu: Option<crate::ui::timeline_menu::TlMenu>,
    /// While the playhead is dragged: the magnet it sits on, and what that is.
    pub scrub_snap: Option<(f64, &'static str)>,
    /// The hover card's timecode, in hundredths: the text is only made again when it changes.
    pub hover_cs: Option<u64>,
    /// "Export this clip": the export takes only these clips (cleared once it has started).
    pub export_only: Option<Vec<u64>>,
    /// "Export with…": every clip of this export goes to this preset, once (its own preset
    /// stays as it was). Cleared once the export has started.
    pub export_with: Option<String>,
    /// Sources `R` (random source) has shown, so it prefers the others.
    pub seen: Vec<u64>,
    /// Alt+wheel on a trackpad: the points not yet worth a nudge.
    pub wheel_acc: f32,
}

impl State {
    /// `V`: the first press marks an in point here, the second closes the range into a clip
    /// (whichever way the playhead went). A quick I / O on one key, as in WebmGenerator.
    pub fn mark_range(&mut self) {
        let Some(cur) = self.cur else { return };
        let t = self.quantize(self.now());
        let Some(a) = self.pending_in else {
            self.select(None);
            self.pending_in = Some(t);
            return;
        };
        let (lo, hi) = if t >= a { (a, out_point(t, self.fps_now(), self.dur())) } else { (t, a) };
        if hi - lo < project::MIN_CLIP {
            self.toast(ToastKind::Info, "Move the playhead first", "Press V at the start, play or seek, then V at the end.");
            return;
        }
        self.pending_in = None;
        self.new_clip(cur, lo, hi);
    }

    /// The playhead being dragged to `t`: it sticks to a clip edge, a marker or a scene cut
    /// within reach unless `free` (Shift held) or snapping is off. Returns the time to show and
    /// whether the magnet changed (the guide line must be drawn again).
    pub fn snap_scrub(&mut self, t: f64, spp: f64, free: bool) -> (f64, bool) {
        let hit = if free { None } else { self.snap_time(t, 0, spp, f64::NAN) };
        let changed = hit.map(|h| h.0.to_bits()) != self.cut.scrub_snap.map(|h| h.0.to_bits());
        self.cut.scrub_snap = hit;
        (hit.map_or(t, |h| h.0), changed)
    }

    /// The markers and scene cuts of the current source, in time order.
    pub fn marks_here(&self) -> Vec<f64> {
        let Some(src) = self.cur_source() else { return Vec::new() };
        let mut m: Vec<f64> = src.markers.iter().chain(&src.scenes).copied().collect();
        m.sort_by(f64::total_cmp);
        m
    }

    /// `B` at another time than the playhead's: the playhead goes there first.
    pub fn clip_at_time(&mut self, t: f64) {
        self.seek_exact(t);
        self.add_clip_here();
    }

    /// A clip over the stretch between the marks (markers, scene cuts) around `t`.
    pub fn clip_between_marks(&mut self, t: f64) {
        let Some(cur) = self.cur else { return };
        let marks = self.marks_here();
        if marks.is_empty() {
            self.toast(ToastKind::Info, "No marks yet", "Add markers with M, or find scene cuts first.");
            return;
        }
        let (a, b) = cutops::between_marks(&marks, t, self.dur());
        self.new_clip(cur, a, b);
    }

    /// A clip over the empty stretch between clips around `t`.
    pub fn clip_gap_at(&mut self, t: f64) {
        let Some(cur) = self.cur else { return };
        if let Some((a, b)) = cutops::gap_at(&self.doc, cur, t, self.dur()) {
            self.new_clip(cur, a, b);
        }
    }

    /// A clip in every gap between the clips of the current source.
    pub fn fill_gaps(&mut self) {
        let Some(cur) = self.cur else { return };
        let mut made = Vec::new();
        self.edit(|d| made = cutops::fill_gaps(d, cur));
        if made.is_empty() {
            self.toast(ToastKind::Info, "No gaps to fill", "There is no space between two clips.");
        } else {
            self.show_clips(&made);
        }
    }

    /// Merges the selected clips into one; with one clip selected, the clips that touch or
    /// overlap it.
    pub fn merge_selected(&mut self) {
        let Some(id) = self.sel else { return };
        let mut ids = self.selected();
        if ids.len() < 2 {
            let fps = self.fps_now();
            ids = cutops::touching(&self.doc, id, if fps > 0.0 { 1.0 / fps } else { 0.04 });
        }
        if ids.len() < 2 {
            self.toast(ToastKind::Info, "Nothing to merge", "Select two clips or more (Ctrl+click), or put clips edge to edge.");
            return;
        }
        let mut kept = None;
        self.edit(|d| kept = cutops::merge(d, &ids));
        match kept {
            Some(k) => {
                self.also.clear();
                self.sel = None;
                self.select(Some(k));
            }
            None => {
                self.toast(ToastKind::Info, "Nothing to merge", "Clips of different videos can't be merged.");
            }
        }
    }

    /// Doubles (`factor` 2) or halves (0.5) the selected clips' length around their centres.
    pub fn scale_selected(&mut self, factor: f64) {
        let ids = self.selected();
        self.edit(|d| {
            for id in &ids {
                cutops::scale_len(d, *id, factor);
            }
        });
        self.sync_fields();
    }

    /// Grows the selected clip out to the marks next to it.
    pub fn expand_selected_to_marks(&mut self) {
        let Some(id) = self.sel else { return };
        let marks = self.marks_here();
        if !self.edit(|d| {
            cutops::expand_to_marks(d, id, &marks);
        }) {
            self.toast(ToastKind::Info, "Already as wide as it goes", "The clip runs from the start to the end.");
        }
        self.sync_fields();
    }

    /// Splits the selected clip into `n` equal parts.
    pub fn split_selected_parts(&mut self, n: usize) {
        let Some(id) = self.sel else { return };
        let mut parts = Vec::new();
        self.edit(|d| parts = cutops::split_equal(d, id, n));
        self.show_clips(&parts);
    }

    /// Splits the selected clip every Clip length seconds.
    pub fn split_selected_every(&mut self) {
        let Some(id) = self.sel else { return };
        let secs = self.x.settings.clip_len();
        let mut parts = Vec::new();
        self.edit(|d| parts = cutops::split_every(d, id, secs));
        if parts.len() < 2 {
            self.toast(ToastKind::Info, "Nothing to split", format!("The clip is not longer than the Clip length ({} s).", crate::kit::secs_plain(secs)));
            return;
        }
        self.show_clips(&parts);
    }

    /// Puts the selected clips' times on the clipboard, one `1:23.400-1:45.000` per line.
    pub fn copy_times(&mut self, tx: &mut Tx) {
        let mut clips: Vec<(f64, f64)> = self.selected().iter().filter_map(|i| self.doc.clip(*i)).map(|c| (c.start, c.end)).collect();
        clips.sort_by(|a, b| a.0.total_cmp(&b.0));
        if clips.is_empty() {
            return;
        }
        let text = clips.iter().map(|(a, b)| cutops::range_text(*a, *b)).collect::<Vec<_>>().join("\n");
        if !rune::is_headless() {
            tx.copy(text.clone());
        }
        self.toast(ToastKind::Ok, "Times copied", text.lines().next().unwrap_or_default().to_string() + if clips.len() > 1 { " …" } else { "" });
    }

    /// Pasted text that holds time ranges (`1:23-1:45`, one per line) makes clips of the
    /// current source. False when the text has none (it may be a link).
    pub fn paste_times(&mut self, text: &str) -> bool {
        let Some(cur) = self.cur.filter(|_| !self.shows_overview()) else { return false };
        let ranges = cutops::parse_ranges(text);
        if ranges.is_empty() || text.contains("://") {
            return false;
        }
        let dur = self.dur();
        let ranges: Vec<(f64, f64)> = ranges.into_iter().filter(|(a, _)| dur <= 0.0 || *a < dur).collect();
        if ranges.is_empty() {
            self.toast(ToastKind::Info, "Those times are past the end", format!("This video is {} long.", crate::kit::tc(dur)));
            return true;
        }
        let mut made = Vec::new();
        self.edit(|d| made = ranges.iter().filter_map(|(a, b)| d.add_clip(cur, *a, *b)).collect());
        self.show_clips(&made);
        if made.len() > 1 {
            self.toast(ToastKind::Ok, format!("Added {} clips", made.len()), "From the pasted times.");
        }
        true
    }

    /// `R`: another source picked at random, one not shown by `R` yet when there is one.
    pub fn random_source(&mut self) {
        let ids: Vec<u64> = self.doc.sources.iter().map(|s| s.id).filter(|i| Some(*i) != self.cur).collect();
        if ids.is_empty() {
            return;
        }
        let fresh: Vec<u64> = ids.iter().copied().filter(|i| !self.cut.seen.contains(i)).collect();
        let pool = if fresh.is_empty() {
            self.cut.seen.clear();
            &ids
        } else {
            &fresh
        };
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos() as usize);
        let pick = pool[nanos.wrapping_mul(2_654_435_761) % pool.len()];
        if let Some(c) = self.cur.filter(|c| !self.cut.seen.contains(c)) {
            self.cut.seen.push(c);
        }
        self.cut.seen.push(pick);
        self.overview = false;
        self.select(None);
        self.set_current(pick);
    }

    /// Saves the frame at the playhead as a PNG in the export folder and puts it on the
    /// clipboard (picture and file). ffmpeg reads it from the source on a thread: the source's
    /// own picture, at its full size, before turns and crops.
    pub fn save_frame(&mut self) {
        let (Some(src), Some(ffmpeg)) = (self.cur_source().map(|x| x.path.clone()), self.tools.ffmpeg.clone()) else {
            self.toast(ToastKind::Info, "No frame to save", "Open a video first (ffmpeg is needed too).");
            return;
        };
        let t = self.quantize(self.now());
        let dir = self.x.settings.out_dir();
        let stem = src.file_stem().map_or_else(|| "frame".to_string(), |n| n.to_string_lossy().into_owned());
        let base = format!("{stem} {}", crate::kit::tc(t).replace(':', "."));
        let out = (1..1000).map(|n| dir.join(if n == 1 { format!("{base}.png") } else { format!("{base} {n}.png") })).find(|p| !p.exists()).unwrap_or_else(|| dir.join(format!("{base}.png")));
        let Some(handle) = self.handle.clone() else { return };
        std::thread::spawn(move || {
            let made = std::fs::create_dir_all(&dir).map_err(|e| e.to_string()).and_then(|_| {
                let st = std::process::Command::new(&ffmpeg)
                    .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-ss", &format!("{t:.3}"), "-i"])
                    .arg(&src)
                    .args(["-frames:v", "1", "-an", "-sn", "-y"])
                    .arg(&out)
                    .stdin(std::process::Stdio::null())
                    .output()
                    .map_err(|e| e.to_string())?;
                if st.status.success() && out.is_file() { Ok(()) } else { Err(String::from_utf8_lossy(&st.stderr).lines().last().unwrap_or("ffmpeg failed").to_string()) }
            });
            handle.update(move |s: &mut State, tx| {
                tx.instant();
                match made {
                    Ok(()) => {
                        if !rune::is_headless() {
                            let mut c = rune::ClipboardContent::new(out.to_string_lossy().into_owned()).with_files([out.clone()]);
                            if let Some(img) = std::fs::read(&out).ok().and_then(rune::ClipboardImage::from_png) {
                                c = c.with_image(img);
                            }
                            tx.copy_rich(c);
                        }
                        hasami_core::log::info(format!("frame saved: {}", out.display()));
                        let name = out.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        s.toast_file("Frame saved", format!("{name} · copied to the clipboard"), out);
                    }
                    Err(e) => {
                        s.error_toast("The frame couldn't be saved".to_string(), e);
                    }
                }
            });
        });
    }

    /// Alt+wheel over a clip: slides it a frame per notch (Shift: a second), later for the
    /// wheel up or right. A trackpad's small steps add up first. True when it moved.
    pub fn wheel_nudge(&mut self, clip: u64, amount: f32, precise: bool, second: bool) -> bool {
        const STEP: f32 = 24.0;
        let steps = if precise {
            self.cut.wheel_acc += amount;
            let n = (self.cut.wheel_acc / STEP).trunc();
            self.cut.wheel_acc -= n * STEP;
            n as i32
        } else {
            amount.signum() as i32
        };
        if steps == 0 {
            return false;
        }
        if !self.selected().contains(&clip) {
            self.select(Some(clip));
        }
        self.armed = Some(Grab::Body);
        let mut moved = false;
        for _ in 0..steps.unsigned_abs().min(20) {
            moved |= self.nudge(steps > 0, second);
        }
        moved
    }

    /// Exports one clip now, with its preset, without the review.
    pub fn export_clip(&mut self, id: u64) {
        self.export_these(vec![id], None);
    }

    /// Exports these clips now (as separate files, or as the export's sequence or grid), each
    /// with its preset or, given `with`, all with that one ("Export with…").
    pub fn export_these(&mut self, ids: Vec<u64>, with: Option<String>) {
        self.cut.export_only = Some(ids);
        self.cut.export_with = with;
        crate::export::start(self);
        self.cut.export_only = None;
        self.cut.export_with = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_with(dur: f64) -> (State, u64) {
        let mut s = State::new(NativeSurface::new(), Arc::new(Live2::new()));
        let src = s.doc.add_source(PathBuf::from("/tmp/a.mp4"));
        s.doc.source_mut(src).unwrap().info = Some(hasami_core::probe::MediaInfo { duration: dur, fps: 25.0, ..Default::default() });
        s.cur = Some(src);
        (s, src)
    }

    #[test]
    fn v_marks_a_range_both_ways() {
        let (mut s, src) = state_with(100.0);
        s.live.show(10.0);
        s.mark_range();
        assert!(s.pending_in.is_some());
        s.live.show(14.0);
        s.mark_range();
        assert_eq!(s.pending_in, None);
        let c = s.doc.clips_of(src)[0].clone();
        assert_eq!((c.start, c.end), (10.0, 14.0));
        // Backwards works too.
        s.live.show(30.0);
        s.mark_range();
        s.live.show(20.0);
        s.mark_range();
        assert_eq!(s.doc.clips_of(src).len(), 2);
        assert_eq!(s.sel_clip().map(|c| (c.start, c.end)), Some((20.0, 30.0)));
    }

    #[test]
    fn pasted_times_make_clips_and_links_dont() {
        let (mut s, src) = state_with(100.0);
        assert!(s.paste_times("0:10-0:15\n20 - 30"));
        assert_eq!(s.doc.clips_of(src).len(), 2);
        assert!(!s.paste_times("https://example.com/watch?v=1-2"));
        assert!(!s.paste_times("hello"));
    }

    #[test]
    fn merge_takes_the_touching_clips_when_one_is_selected() {
        let (mut s, src) = state_with(100.0);
        let a = s.doc.add_clip(src, 10.0, 20.0).unwrap();
        s.doc.add_clip(src, 20.0, 30.0).unwrap();
        s.doc.add_clip(src, 50.0, 60.0).unwrap();
        s.select(Some(a));
        s.merge_selected();
        assert_eq!(s.doc.clips_of(src).iter().map(|c| (c.start, c.end)).collect::<Vec<_>>(), vec![(10.0, 30.0), (50.0, 60.0)]);
        // One undo step brings both back.
        s.undo();
        assert_eq!(s.doc.clips_of(src).len(), 3);
    }

    #[test]
    fn alt_wheel_nudges_the_clip_under_the_pointer() {
        let (mut s, src) = state_with(100.0);
        let a = s.doc.add_clip(src, 10.0, 20.0).unwrap();
        assert!(s.wheel_nudge(a, 1.0, false, false));
        assert_eq!(s.sel, Some(a));
        assert!((s.doc.clip(a).unwrap().start - 10.04).abs() < 1e-9);
        // A trackpad: small steps add up.
        assert!(!s.wheel_nudge(a, -10.0, true, false));
        assert!(s.wheel_nudge(a, -20.0, true, true));
        assert!((s.doc.clip(a).unwrap().start - 9.04).abs() < 1e-9);
    }

    #[test]
    fn the_scrub_sticks_to_clip_edges_unless_free() {
        let (mut s, src) = state_with(100.0);
        s.doc.add_clip(src, 10.0, 20.0).unwrap();
        let spp = 0.1; // 8 points of reach = 0.8 s
        assert_eq!(s.snap_scrub(10.5, spp, false), (10.0, true));
        assert_eq!(s.snap_scrub(10.4, spp, false), (10.0, false));
        assert_eq!(s.snap_scrub(10.5, spp, true), (10.5, true));
        assert_eq!(s.snap_scrub(15.0, spp, false), (15.0, false));
    }
}
