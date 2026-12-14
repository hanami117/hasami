//! One workspace: the Sources column on the left, the open source
//! in the centre, the inspector on the right, and the Library overview (a grid of every
//! source) over them on demand or while no source is open. No Library / Cut steps.

use hasami_core::project::View;

use super::{Pane, State};

/// Under this window width the Sources column folds to its strip by itself.
pub const COLUMN_AUTO_W: f32 = 1240.0;

impl State {
    /// The overview shows instead of the workspace: asked for, or no source to open (links
    /// only). The first screen (nothing at all) is its empty state.
    pub fn shows_overview(&self) -> bool {
        self.overview || self.cur_source().is_none()
    }

    /// `Ctrl+L` or the column's grid button: the overview of every source.
    pub fn open_overview(&mut self) {
        if !self.doc.sources.is_empty() || crate::download::has_cards(self) {
            self.overview = true;
        }
    }

    /// Esc or a picked source: back to the workspace (when a source is open).
    pub fn close_overview(&mut self) {
        self.overview = false;
    }

    pub fn toggle_overview(&mut self) {
        if self.overview { self.close_overview() } else { self.open_overview() }
    }

    /// One click on a source (column or overview): it opens in the centre.
    pub fn open_source(&mut self, id: u64) {
        self.overview = false;
        self.set_current(id);
    }

    /// The column is open at this window width: the user's choice, folded by itself on a
    /// narrow window unless opened there (`column_peek`).
    pub fn column_open(&self, root_w: f32) -> bool {
        if root_w < COLUMN_AUTO_W { self.column_peek } else { !self.x.settings.sources_collapsed }
    }

    /// `Ctrl+B` or the column's fold button. On a wide window the choice is remembered; on a
    /// narrow one it lasts until the window is wide again.
    pub fn toggle_column(&mut self) {
        let w = self.root_w.get();
        if w < crate::ui::COMPACT_W {
            // The stacked layout has no column: its pane switch is the same idea.
            self.pane = if self.pane == Pane::Sources { Pane::Clip } else { Pane::Sources };
        } else if w < COLUMN_AUTO_W {
            self.column_peek = !self.column_peek;
        } else {
            self.x.settings.sources_collapsed = !self.x.settings.sources_collapsed;
            self.save_settings();
        }
    }

    /// The Sources column shows this source's clips: the open one's always, the others' when
    /// unfolded, or every source's with "All clips".
    pub fn shows_clips_of(&self, id: u64) -> bool {
        self.x.settings.all_clips || self.cur == Some(id) || self.unfolded.contains(&id)
    }

    /// A source's chevron in the column: its clips shown or folded.
    pub fn toggle_unfolded(&mut self, id: u64) {
        match self.unfolded.iter().position(|x| *x == id) {
            Some(i) => {
                self.unfolded.remove(i);
            }
            None => self.unfolded.push(id),
        }
    }

    /// The column header's "All clips": every source's clips, or the open one's only
    /// (remembered).
    pub fn toggle_all_clips(&mut self) {
        self.x.settings.all_clips = !self.x.settings.all_clips;
        if !self.x.settings.all_clips {
            self.unfolded.clear();
        }
        self.save_settings();
    }

    /// The links and sources must be in sight (a link pasted): the stacked layout shows its
    /// Sources pane. The wide layout always has them (the folded strip counts the links).
    pub fn reveal_sources(&mut self) {
        self.pane = Pane::Sources;
    }

    /// What the window shows now, for the autosave and the project file.
    pub fn view_now(&self) -> View {
        View { shown: self.cur, clip: self.sel, picked: self.picked.clone(), scroll: self.column_scroll.get().max(0.0).round(), overview: self.overview }
    }

    /// Puts the window back as a project or session left it: the open source, the selected
    /// clip, the picked sources, the column's scroll. Ids that are gone are skipped.
    pub fn restore_view(&mut self, v: &View) {
        if let Some(id) = v.shown.filter(|id| self.doc.source(*id).is_some()) {
            self.set_current(id);
        }
        if let Some(c) = v.clip.and_then(|c| self.doc.clip(c)).filter(|c| Some(c.source) == self.cur).map(|c| c.id) {
            self.select(Some(c));
        }
        self.picked = v.picked.iter().copied().filter(|id| self.doc.source(*id).is_some()).collect();
        self.overview = v.overview && !self.doc.sources.is_empty();
        self.scroll_goal = (v.scroll > 0.0).then_some(v.scroll);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::Live2;
    use std::path::PathBuf;
    use std::sync::Arc;

    fn state() -> State {
        State::new(rune::NativeSurface::new(), Arc::new(Live2::new()))
    }

    #[test]
    fn the_overview_shows_when_asked_or_nothing_is_open() {
        let mut s = state();
        assert!(s.shows_overview(), "nothing open");
        let a = s.doc.add_source(PathBuf::from("/nowhere/a.mp4"));
        let b = s.doc.add_source(PathBuf::from("/nowhere/b.mp4"));
        s.set_current(a);
        assert!(!s.shows_overview());
        s.open_overview();
        assert!(s.shows_overview());
        // Picking a source opens it and leaves the overview.
        s.open_source(b);
        assert_eq!((s.cur, s.shows_overview()), (Some(b), false));
    }

    #[test]
    fn the_column_folds_on_narrow_windows_and_remembers_on_wide_ones() {
        let mut s = state();
        assert!(s.column_open(1360.0));
        assert!(!s.column_open(1180.0), "folded by itself under the auto width");
        s.root_w.set(1180.0);
        s.toggle_column();
        assert!(s.column_open(1180.0) && !s.x.settings.sources_collapsed, "a peek, not a setting");
        s.root_w.set(1360.0);
        s.toggle_column();
        assert!(!s.column_open(1360.0) && s.x.settings.sources_collapsed);
        // The stacked layout flips its pane instead.
        s.root_w.set(1000.0);
        let before = s.pane;
        s.toggle_column();
        assert_ne!(s.pane, before);
    }

    #[test]
    fn the_view_comes_back_without_ids_that_are_gone() {
        let mut s = state();
        let a = s.doc.add_source(PathBuf::from("/nowhere/a.mp4"));
        let b = s.doc.add_source(PathBuf::from("/nowhere/b.mp4"));
        let c = s.doc.add_clip(b, 1.0, 2.0).unwrap();
        s.set_current(a);
        let v = View { shown: Some(b), clip: Some(c), picked: vec![a, 999], scroll: 120.0, overview: false };
        s.restore_view(&v);
        assert_eq!((s.cur, s.sel, s.picked.clone(), s.scroll_goal), (Some(b), Some(c), vec![a], Some(120.0)));
        s.column_scroll.set(120.0);
        assert_eq!(s.view_now(), View { picked: vec![a], ..v });
    }
}
