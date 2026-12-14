//! The export review: every clip of the project as a row before anything is
//! rendered, each with its preset, its size estimate and what would go wrong. The ticks say
//! which clips go; Export starts one part per preset. The page is `ui/review.rs`, the preset
//! menu `ui/preset_menu.rs`.

use std::collections::HashSet;

use hasami_core::encode;
use hasami_core::project::{Clip, Merge};
use hasami_core::targets::{Estimate, Target};

use crate::state::State;

/// How the rows are grouped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Group {
    #[default]
    Source,
    Preset,
    None,
}

/// How the rows are ordered (inside their group).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    /// The export order.
    #[default]
    Order,
    Name,
    Length,
    Size,
}

/// Where the preset menu opens.
#[derive(Clone, Debug, PartialEq)]
pub enum Anchor {
    /// At the pointer (a right-click), window points.
    Point([f32; 2]),
    /// Under the element with this key (a dropdown).
    Below(String),
}

/// The preset menu: a dropdown on a row, the inspector, the review's toolbar, or "Export
/// with…" on a right-click.
#[derive(Clone, Debug, PartialEq)]
pub struct PresetMenu {
    pub clips: Vec<u64>,
    pub at: Anchor,
    /// "Export with…": a pick exports the clips now with that preset, once. Otherwise a pick
    /// sets the clips' preset (one undo step).
    pub export_now: bool,
}

/// The review's choices, kept for the session (not in the project).
#[derive(Default)]
pub struct Review {
    pub open: bool,
    /// Clips left out of the export (unticked).
    pub out: HashSet<u64>,
    /// Rows picked with Ctrl / Shift (a preset for all of them at once).
    pub picked: Vec<u64>,
    /// Where a Shift+click run starts.
    anchor: Option<u64>,
    pub group: Group,
    pub sort: Sort,
    /// The row in the preview (Space, a click, the arrows).
    pub focus: Option<u64>,
    pub menu: Option<PresetMenu>,
}

/// What a row says about its clip.
#[derive(Clone, Debug)]
pub struct Info {
    pub id: u64,
    /// The preset it is made with (its own, or the default).
    pub preset: String,
    /// It has a preset of its own, other than the default.
    pub own: bool,
    /// Its own preset is gone (a custom target removed): the default makes it.
    pub gone: bool,
    pub target: Option<Target>,
    pub est: Option<Estimate>,
    /// Seconds in the output.
    pub len: f64,
    /// HDR footage: `Some(true)` kept as HDR, `Some(false)` made SDR.
    pub hdr: Option<bool>,
    /// It has a soundtrack its preset can't use (a GIF, a preset without sound).
    pub st_dropped: bool,
}

impl Info {
    pub fn bytes(&self) -> u64 {
        self.est.as_ref().map_or(0, |e| e.bytes)
    }

    /// The red line: too long or too big for its preset.
    pub fn warning(&self) -> Option<&str> {
        self.est.as_ref().and_then(|e| e.warn.as_deref())
    }
}

/// A row of the table: a group's header (its index in [`Table::groups`]) or a clip.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum Item {
    Head(usize),
    Clip(u64),
}

/// A group of rows: what they share, how many, how long, how big.
#[derive(Clone, Debug)]
pub struct GroupInfo {
    pub key: String,
    pub label: String,
    pub clips: usize,
    pub ticked: usize,
    pub len: f64,
    pub bytes: u64,
    pub warnings: usize,
}

/// The table as the view draws it.
pub struct Table {
    pub infos: Vec<Info>,
    pub groups: Vec<GroupInfo>,
    pub items: Vec<Item>,
}

impl Table {
    pub fn info(&self, id: u64) -> Option<&Info> {
        self.infos.iter().find(|i| i.id == id)
    }

    /// The clips in the order shown.
    pub fn order(&self) -> Vec<u64> {
        self.items.iter().filter_map(|i| if let Item::Clip(id) = i { Some(*id) } else { None }).collect()
    }
}

/// One clip's row facts.
pub fn info(s: &State, c: &Clip) -> Info {
    let own_id = c.target.as_deref();
    let gone = own_id.is_some_and(|t| !s.x.targets.iter().any(|x| x.id == t));
    let preset = crate::export::preset_of(s, c).to_string();
    let target = crate::export::preset_target(s, &preset);
    let job = crate::export::clip_job(s, c);
    let est = match (&target, &job) {
        (Some(t), Some(j)) => Some(encode::estimate_clips(t, std::slice::from_ref(j), &Default::default())),
        _ => None,
    };
    let hdr = match (&target, &job) {
        (Some(t), Some(j)) if j.hdr.is_some() => Some(encode::kept_hdr(t, std::slice::from_ref(j)).is_some()),
        _ => None,
    };
    // One file (a sequence, a grid) is made with the default preset.
    let st_dropped = c.soundtrack.is_some()
        && if crate::export::one_file(s) { crate::export::effective(s).is_some_and(|t| crate::soundtrack::dropped_by(&t)) } else { target.as_ref().is_some_and(crate::soundtrack::dropped_by) };
    Info { id: c.id, own: preset != s.doc.target, preset, gone, target, est, len: c.out_len(), hdr, st_dropped }
}

/// Every clip's row, grouped and sorted as the toolbar says.
pub fn table(s: &State) -> Table {
    let infos: Vec<Info> = s.doc.clips.iter().map(|c| info(s, c)).collect();
    let rv = &s.rv;
    let key_of = |c: &Clip, i: &Info| -> (String, String) {
        match rv.group {
            Group::Source => (format!("s{}", c.source), s.doc.source(c.source).map(|x| x.name()).unwrap_or_default()),
            Group::Preset => (format!("p{}", i.preset), preset_name(s, &i.preset)),
            Group::None => (String::new(), String::new()),
        }
    };
    // Groups in the order of their first clip; clips sorted inside.
    let mut groups: Vec<(GroupInfo, Vec<usize>)> = Vec::new();
    for (k, (c, i)) in s.doc.clips.iter().zip(&infos).enumerate() {
        let (key, label) = key_of(c, i);
        let at = match groups.iter().position(|g| g.0.key == key) {
            Some(at) => at,
            None => {
                groups.push((GroupInfo { key, label, clips: 0, ticked: 0, len: 0.0, bytes: 0, warnings: 0 }, Vec::new()));
                groups.len() - 1
            }
        };
        let g = &mut groups[at];
        g.0.clips += 1;
        if !rv.out.contains(&c.id) {
            g.0.ticked += 1;
            g.0.len += i.len;
            g.0.bytes += i.bytes();
            g.0.warnings += usize::from(i.warning().is_some());
        }
        g.1.push(k);
    }
    let clips = &s.doc.clips;
    for (_, rows) in &mut groups {
        match rv.sort {
            Sort::Order => {}
            Sort::Name => rows.sort_by_cached_key(|&k| crate::kit::clip_name(&clips[k]).to_lowercase()),
            Sort::Length => rows.sort_by(|&a, &b| infos[b].len.total_cmp(&infos[a].len)),
            Sort::Size => rows.sort_by_key(|&k| std::cmp::Reverse(infos[k].bytes())),
        }
    }
    let show_heads = rv.group != Group::None;
    let mut items = Vec::with_capacity(infos.len() + groups.len());
    for (gi, (_, rows)) in groups.iter().enumerate() {
        if show_heads {
            items.push(Item::Head(gi));
        }
        items.extend(rows.iter().map(|&k| Item::Clip(clips[k].id)));
    }
    Table { infos, groups: groups.into_iter().map(|g| g.0).collect(), items }
}

/// A preset's name for people: "Discord", "4chan /gif/".
pub fn preset_name(s: &State, id: &str) -> String {
    s.x.targets.iter().find(|t| t.id == id).map_or_else(|| id.to_string(), |t| t.name.clone())
}

/// The footer's sums: ticked clips, presets among them, bytes, warnings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Totals {
    pub clips: usize,
    pub presets: Vec<(String, usize, u64)>,
    pub bytes: u64,
    pub warnings: usize,
}

pub fn totals(s: &State, t: &Table) -> Totals {
    let mut out = Totals::default();
    for i in t.infos.iter().filter(|i| !s.rv.out.contains(&i.id)) {
        out.clips += 1;
        out.bytes += i.bytes();
        out.warnings += usize::from(i.warning().is_some());
        match out.presets.iter_mut().find(|p| p.0 == i.preset) {
            Some(p) => {
                p.1 += 1;
                p.2 += i.bytes();
            }
            None => out.presets.push((i.preset.clone(), 1, i.bytes())),
        }
    }
    out
}

/// The ticked clips, in export order.
pub fn ticked(s: &State) -> Vec<u64> {
    s.doc.clips.iter().filter(|c| !s.rv.out.contains(&c.id)).map(|c| c.id).collect()
}

impl State {
    /// `Ctrl+E`, `Ctrl+Enter`, the top bar's Export: the review over the workspace.
    pub fn open_review(&mut self) {
        if self.doc.sources.is_empty() {
            return;
        }
        self.sheet = crate::state::Sheet::None;
        self.cut.menu = None;
        self.find_menu = false;
        self.rv.open = true;
        let ids: HashSet<u64> = self.doc.clips.iter().map(|c| c.id).collect();
        self.rv.out.retain(|id| ids.contains(id));
        self.rv.picked.retain(|id| ids.contains(id));
        // The row in the preview: the clip being edited, else the first.
        if self.rv.focus.is_none_or(|f| !ids.contains(&f)) {
            self.rv.focus = self.sel.filter(|c| ids.contains(c)).or(self.doc.clips.first().map(|c| c.id));
        }
        if let Some(id) = self.rv.focus {
            self.review_show(id);
        }
    }

    /// Back to the workspace (Esc, `Back to the video`).
    pub fn close_review(&mut self) {
        self.rv.open = false;
        self.rv.menu = None;
        if !self.paused {
            self.toggle_play();
        }
    }

    /// A row's tick: in the export or left out.
    pub fn review_tick(&mut self, id: u64) {
        // Ticking one of several picked rows ticks them all the same way.
        let ids: Vec<u64> = if self.rv.picked.len() > 1 && self.rv.picked.contains(&id) { self.rv.picked.clone() } else { vec![id] };
        let on = self.rv.out.contains(&id);
        for i in ids {
            if on {
                self.rv.out.remove(&i);
            } else {
                self.rv.out.insert(i);
            }
        }
    }

    /// All, None, Only this video.
    pub fn review_tick_all(&mut self, on: bool) {
        self.rv.out = if on { HashSet::new() } else { self.doc.clips.iter().map(|c| c.id).collect() };
    }

    pub fn review_tick_source(&mut self, source: u64) {
        self.rv.out = self.doc.clips.iter().filter(|c| c.source != source).map(|c| c.id).collect();
    }

    /// A click on a row: it shows in the preview. Ctrl adds it to the picked rows or takes it
    /// out; Shift picks the run from the last clicked row in the order shown.
    pub fn review_click(&mut self, id: u64, ctrl: bool, shift: bool, order: &[u64]) {
        if shift && let Some(a) = self.rv.anchor.or(self.rv.focus) {
            let (Some(i), Some(j)) = (order.iter().position(|x| *x == a), order.iter().position(|x| *x == id)) else { return };
            let (lo, hi) = (i.min(j), i.max(j));
            self.rv.picked = order[lo..=hi].to_vec();
        } else if ctrl {
            if self.rv.picked.is_empty()
                && let Some(f) = self.rv.focus.filter(|f| *f != id)
            {
                self.rv.picked.push(f);
            }
            match self.rv.picked.iter().position(|x| *x == id) {
                Some(i) => {
                    self.rv.picked.remove(i);
                }
                None => self.rv.picked.push(id),
            }
            self.rv.anchor = Some(id);
        } else {
            self.rv.picked.clear();
            self.rv.anchor = Some(id);
        }
        self.review_show(id);
    }

    /// The clip in the preview: its source opens behind the review, its range loops.
    pub fn review_show(&mut self, id: u64) {
        self.rv.focus = Some(id);
        let Some(c) = self.doc.clip(id) else { return };
        let (src, start, end) = (c.source, c.start, c.end);
        if self.cur != Some(src) {
            self.set_current(src);
        }
        if self.sel != Some(id) {
            self.select(Some(id));
        }
        self.loop_clip = true;
        self.apply_loop();
        let now = self.now();
        if now < start || now >= end {
            self.seek_exact(start);
        }
    }

    /// Up / Down: the next row in the order shown.
    pub fn review_step(&mut self, down: bool, order: &[u64]) {
        let i = self.rv.focus.and_then(|f| order.iter().position(|x| *x == f));
        let next = match (i, down) {
            (Some(i), true) => order.get(i + 1),
            (Some(i), false) => i.checked_sub(1).and_then(|i| order.get(i)),
            (None, _) => order.first(),
        };
        if let Some(&id) = next {
            self.rv.picked.clear();
            self.rv.anchor = Some(id);
            self.review_show(id);
        }
    }

    /// Double-click or Enter: back to the workspace with the clip selected for editing.
    pub fn review_edit(&mut self, id: u64) {
        self.close_review();
        self.overview = false;
        self.pane = crate::state::Pane::Clip;
        self.open_clip(id);
    }

    /// The clips a preset pick applies to: the picked rows when this one is among them.
    pub fn review_targets(&self, id: u64) -> Vec<u64> {
        if self.rv.picked.len() > 1 && self.rv.picked.contains(&id) { self.rv.picked.clone() } else { vec![id] }
    }

    /// Sets the preset of `ids` (`None`: the export's default), one undo step.
    pub fn set_preset(&mut self, ids: &[u64], preset: Option<String>) {
        self.edit(|d| {
            for c in d.clips.iter_mut().filter(|c| ids.contains(&c.id)) {
                c.target = preset.clone();
            }
        });
    }

    /// Export in the review: the ticked clips, each with its preset, in the chosen output.
    pub fn review_export(&mut self) {
        let ids = ticked(self);
        if ids.is_empty() {
            self.toast(crate::state::ToastKind::Info, "No clips ticked", "Tick the clips to export.");
            return;
        }
        self.export_these(ids, None);
        // Started (or asked about): the workspace comes back, the queue pill shows the run.
        if self.sheet != crate::state::Sheet::Ask && self.x.jobs.iter().any(|j| j.live()) {
            self.close_review();
        }
    }

    /// The preset menu over the review, the inspector or a right-click.
    pub fn open_preset_menu(&mut self, clips: Vec<u64>, at: Anchor, export_now: bool) {
        if clips.is_empty() {
            return;
        }
        self.cut.menu = None;
        self.rv.menu = Some(PresetMenu { clips, at, export_now });
    }

    /// A preset picked in the menu.
    pub fn pick_preset(&mut self, preset: Option<String>) {
        let Some(m) = self.rv.menu.take() else { return };
        if m.export_now {
            let id = preset.unwrap_or_else(|| self.doc.target.clone());
            self.export_these(m.clips, Some(id));
        } else {
            self.set_preset(&m.clips, preset);
        }
    }
}

pub mod scenes {
    use super::*;

    /// Clips of three sources, mixed presets: one too long for 4chan, one too big for Discord.
    pub fn review(s: &mut State) {
        crate::scenes::many_clips(s, 3, 4);
        let ids: Vec<u64> = s.doc.clips.iter().map(|c| c.id).collect();
        s.doc.clips[1].target = Some("discord-free".into());
        s.doc.clips[2].target = Some("gif-hq".into());
        // Over /gif/'s length limit, and too long for Discord's 10 MB at a decent quality.
        s.doc.clips[5].target = Some("4chan-gif".into());
        s.doc.clips[5].end = s.doc.clips[5].start + 320.0;
        s.doc.clips[6].target = Some("discord-free".into());
        s.doc.clips[6].end = s.doc.clips[6].start + 600.0;
        s.doc.clips[9].target = Some("webm-small".into());
        s.rv.out.insert(ids[10]);
        s.open_review();
        s.review_show(ids[1]);
    }

    pub fn by_preset(s: &mut State) {
        review(s);
        s.rv.group = Group::Preset;
        s.rv.sort = Sort::Size;
    }

    /// Several rows picked, the preset menu open on them.
    pub fn picked(s: &mut State) {
        review(s);
        let ids: Vec<u64> = s.doc.clips.iter().map(|c| c.id).collect();
        s.rv.picked = vec![ids[3], ids[4], ids[5]];
        s.rv.focus = Some(ids[5]);
        s.rv.menu = Some(PresetMenu { clips: s.rv.picked.clone(), at: Anchor::Below(format!("rv-preset-{}", ids[5])), export_now: false });
    }

    /// One sequence: the presets wait, the default makes the file.
    pub fn sequence(s: &mut State) {
        review(s);
        s.doc.merge = Merge::Sequence;
    }

    /// A real export from the review: clips of three generated files on three presets (Web,
    /// GIF, WebM 3 MB), one left out, Export pressed. The files go to the output folder
    /// (`XDG_VIDEOS_DIR` moves it); their names and sizes go to stdout.
    pub fn e2e(s: &mut State) {
        let _ = crate::scenes::multi(s);
        let ids: Vec<u64> = s.doc.clips.iter().map(|c| c.id).collect();
        let presets = [None, Some("gif-hq"), Some("webm-small"), Some("gif-hq"), None, Some("webm-small")];
        for (id, p) in ids.iter().zip(presets) {
            if let Some(c) = s.doc.clip_mut(*id) {
                c.target = p.map(String::from);
            }
        }
        s.open_review();
        if let Some(last) = ids.last() {
            s.review_tick(*last);
        }
        s.review_export();
        for t in &mut s.toasts {
            t.until = None;
        }
    }

    /// 200 clips of 40 sources, for the frame budget.
    pub fn many(s: &mut State) {
        crate::scenes::many_clips(s, 40, 5);
        for (i, c) in s.doc.clips.iter_mut().enumerate() {
            c.target = match i % 4 {
                1 => Some("discord-free".into()),
                2 => Some("gif-hq".into()),
                _ => None,
            };
        }
        s.open_review();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::Live2;
    use std::path::PathBuf;
    use std::sync::Arc;

    fn state() -> (State, Vec<u64>) {
        let mut s = State::new(rune::NativeSurface::new(), Arc::new(Live2::new()));
        let a = s.doc.add_source(PathBuf::from("/nowhere/a.mp4"));
        let b = s.doc.add_source(PathBuf::from("/nowhere/b.mp4"));
        for id in [a, b] {
            s.doc.source_mut(id).unwrap().info = Some(hasami_core::probe::MediaInfo { duration: 600.0, fps: 30.0, width: 1920, height: 1080, has_audio: true, ..Default::default() });
        }
        let ids = vec![s.doc.add_clip(a, 0.0, 10.0).unwrap(), s.doc.add_clip(a, 20.0, 25.0).unwrap(), s.doc.add_clip(b, 0.0, 320.0).unwrap()];
        (s, ids)
    }

    #[test]
    fn rows_group_by_source_or_preset_and_sort_inside() {
        let (mut s, ids) = state();
        s.set_preset(&[ids[2]], Some("discord-free".into()));
        let t = table(&s);
        assert_eq!(t.items, [Item::Head(0), Item::Clip(ids[0]), Item::Clip(ids[1]), Item::Head(1), Item::Clip(ids[2])]);
        s.rv.group = Group::Preset;
        s.rv.sort = Sort::Length;
        s.set_preset(&[ids[0]], Some("discord-free".into()));
        let t = table(&s);
        // Discord first (clip 0 is first in the export), the longest first inside.
        assert_eq!(t.groups[0].label, "Discord");
        assert_eq!(t.items, [Item::Head(0), Item::Clip(ids[2]), Item::Clip(ids[0]), Item::Head(1), Item::Clip(ids[1])]);
        s.rv.group = Group::None;
        assert_eq!(table(&s).items.len(), 3);
    }

    #[test]
    fn a_preset_too_small_for_the_clip_warns_and_the_totals_count_ticked_clips() {
        let (mut s, ids) = state();
        s.set_preset(&[ids[2]], Some("4chan-gif".into()));
        let t = table(&s);
        // 320 s on a board that takes 300 s at most.
        assert!(t.info(ids[2]).unwrap().warning().is_some_and(|w| w.contains("limit")), "{:?}", t.info(ids[2]).unwrap().warning());
        assert!(t.info(ids[0]).unwrap().warning().is_none());
        let all = totals(&s, &t);
        assert_eq!((all.clips, all.presets.len(), all.warnings), (3, 2, 1));
        s.review_tick(ids[2]);
        let some = totals(&s, &table(&s));
        assert_eq!((some.clips, some.presets.len(), some.warnings), (2, 1, 0));
        assert!(some.bytes < all.bytes);
        assert_eq!(ticked(&s), [ids[0], ids[1]]);
    }

    #[test]
    fn picking_rows_and_a_preset_for_all_of_them_is_one_undo_step() {
        let (mut s, ids) = state();
        let order = ids.clone();
        s.review_click(ids[0], false, false, &order);
        s.review_click(ids[2], false, true, &order);
        assert_eq!(s.rv.picked, ids);
        s.review_click(ids[1], true, false, &order);
        assert_eq!(s.rv.picked, [ids[0], ids[2]]);
        assert_eq!(s.review_targets(ids[2]), [ids[0], ids[2]]);
        assert_eq!(s.review_targets(ids[1]), [ids[1]]);
        s.open_preset_menu(s.review_targets(ids[2]), Anchor::Point([0.0, 0.0]), false);
        s.pick_preset(Some("gif-hq".into()));
        assert_eq!(s.doc.clips.iter().map(|c| c.target.as_deref()).collect::<Vec<_>>(), [Some("gif-hq"), None, Some("gif-hq")]);
        s.undo();
        assert!(s.doc.clips.iter().all(|c| c.target.is_none()));
        // Ticking one picked row ticks them all.
        s.redo();
        s.review_tick(ids[0]);
        assert!(s.rv.out.contains(&ids[0]) && s.rv.out.contains(&ids[2]) && !s.rv.out.contains(&ids[1]));
    }

    #[test]
    fn each_preset_is_a_part_and_one_file_ignores_the_presets() {
        let (mut s, ids) = state();
        s.set_preset(&[ids[1]], Some("gif-hq".into()));
        let rs = crate::export::recipes(&s);
        assert_eq!(rs.iter().map(|r| (r.target.id.as_str(), r.ids())).collect::<Vec<_>>(), [("web", vec![ids[0], ids[2]]), ("gif-hq", vec![ids[1]])]);
        // "Export with…" sends them all to one preset, once.
        s.cut.export_with = Some("discord-free".into());
        assert_eq!(crate::export::recipes(&s).len(), 1);
        s.cut.export_with = None;
        s.doc.merge = Merge::Sequence;
        let rs = crate::export::recipes(&s);
        assert_eq!((rs.len(), rs[0].target.id.as_str(), rs[0].clips.len()), (1, "web", 3));
        // The default's estimate covers only the clips that follow it.
        s.doc.merge = Merge::Separate;
        assert_eq!(crate::export::own_presets(&s), (1, 1));
        s.set_preset(&[ids[1]], None);
        assert_eq!(crate::export::own_presets(&s), (0, 0));
    }
}
