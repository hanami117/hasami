//! Several sources in one project: picking sources in the rail (click, Ctrl, Shift, a drag
//! across the cards), removing and relinking them, opening a whole folder, and the order the
//! sources' clips export in.

use std::path::PathBuf;

use rune::Tx;

use crate::state::{State, ToastKind};

impl State {
    /// The sources the rail's actions apply to: the picked ones, else the current one.
    pub fn picked_sources(&self) -> Vec<u64> {
        if self.picked.is_empty() {
            return self.cur.into_iter().collect();
        }
        // In library order.
        self.doc.sources.iter().map(|s| s.id).filter(|id| self.picked.contains(id)).collect()
    }

    /// Drawn as picked in the rail.
    pub fn is_picked(&self, id: u64) -> bool {
        if self.picked.is_empty() { self.cur == Some(id) } else { self.picked.contains(&id) }
    }

    /// A press on a source card: alone it shows the source; Ctrl adds or takes it out of the
    /// picked set; Shift picks the run from the current source to it.
    pub fn pick_source(&mut self, id: u64, ctrl: bool, shift: bool) {
        if ctrl {
            if self.picked.is_empty() {
                self.picked.extend(self.cur);
            }
            if let Some(i) = self.picked.iter().position(|x| *x == id) {
                self.picked.remove(i);
            } else {
                self.picked.push(id);
            }
            if self.picked.len() == 1 {
                // One left: it is simply the shown source.
                let only = self.picked[0];
                self.picked.clear();
                self.set_current(only);
            }
            return;
        }
        if shift && let Some(anchor) = self.cur {
            self.pick_run(anchor, id);
            return;
        }
        self.picked.clear();
        self.set_current(id);
    }

    /// Picks every source from `a` to `b` in library order (both included).
    pub fn pick_run(&mut self, a: u64, b: u64) {
        let ids: Vec<u64> = self.doc.sources.iter().map(|s| s.id).collect();
        let (Some(i), Some(j)) = (ids.iter().position(|x| *x == a), ids.iter().position(|x| *x == b)) else { return };
        let (lo, hi) = (i.min(j), i.max(j));
        self.picked = ids[lo..=hi].to_vec();
        if self.picked.len() < 2 {
            self.picked.clear();
        }
    }

    pub fn pick_all_sources(&mut self) {
        self.picked = self.doc.sources.iter().map(|s| s.id).collect();
        if self.picked.len() < 2 {
            self.picked.clear();
        }
    }

    /// Removes sources and their clips: one undo step.
    pub fn remove_sources(&mut self, ids: &[u64]) {
        if ids.is_empty() {
            return;
        }
        let before = self.doc.clone();
        for id in ids {
            self.doc.remove_source(*id);
        }
        if self.doc == before {
            return;
        }
        self.history.checkpoint(&before);
        for id in ids {
            self.media.remove(id);
        }
        self.picked.retain(|p| !ids.contains(p));
        if self.picked.len() < 2 {
            self.picked.clear();
        }
        if self.sel.is_some_and(|c| self.doc.clip(c).is_none()) {
            self.sel = None;
        }
        let doc = &self.doc;
        self.also.retain(|c| doc.clip(*c).is_some());
        if self.cur.is_some_and(|c| ids.contains(&c)) {
            self.leave_current();
            if let Some(next) = self.doc.sources.first().map(|s| s.id) {
                self.set_current(next);
            }
        }
        self.touch();
        let n = ids.len();
        if n > 1 {
            self.toast_undo(ToastKind::Info, format!("Removed {n} sources"), "");
        }
    }

    /// The picked sources' remove button.
    pub fn remove_picked(&mut self) {
        let ids = self.picked_sources();
        self.remove_sources(&ids);
    }

    /// Moves a source (and its clips in the export order) up or down.
    pub fn move_source(&mut self, id: u64, up: bool) {
        self.edit(|d| {
            d.move_source(id, up);
        });
    }

    /// Asks for the new place of a missing source.
    pub fn relink_dialog(&mut self, id: u64, tx: &mut Tx) {
        let Some(src) = self.doc.source(id) else { return };
        let name = src.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let options = rune::FileDialogOptions { title: format!("Where is {name} now?"), file_name: Some(name), ..Default::default() }
            .filter("Videos", &crate::state::MEDIA_EXT)
            .filter("All files", &["*"]);
        tx.open_file(options, move |s: &mut State, result, tx| {
            tx.instant();
            match result {
                Ok(Some(path)) => s.relink(id, path),
                Ok(None) => {}
                Err(e) => s.error_toast("No file dialog", e.to_string()),
            }
        });
    }

    /// Points a source at `path`, keeping its clips. Other missing sources whose file is in
    /// the same new folder are relinked too (a moved folder needs one answer).
    pub fn relink(&mut self, id: u64, path: PathBuf) {
        if self.doc.source(id).is_some_and(|s| s.path == path) {
            return;
        }
        let dir = path.parent().map(PathBuf::from);
        let before = self.doc.clone();
        if !self.doc.relink(id, path.clone()) {
            self.error_toast("That file is already in the library", crate::kit::home_short(&path));
            return;
        }
        let mut moved = vec![id];
        if let Some(dir) = dir {
            let missing: Vec<(u64, PathBuf)> = self.doc.sources.iter().filter(|s| s.id != id && !s.path.exists()).filter_map(|s| Some((s.id, dir.join(s.path.file_name()?)))).collect();
            for (other, p) in missing {
                if p.is_file() && self.doc.relink(other, p) {
                    moved.push(other);
                }
            }
        }
        self.history.checkpoint(&before);
        for m in &moved {
            crate::work::start(self, *m);
        }
        // Their rows are on screen already (the list's rows didn't change): probe them now.
        crate::work::want(self, &moved);
        if moved.contains(&self.cur.unwrap_or(0)) {
            self.reload_current();
        }
        self.touch();
        hasami_core::log::info(format!("relinked {} source(s) to {}", moved.len(), path.display()));
        let detail = if moved.len() > 1 { format!("{} and {} more from the same folder", crate::kit::home_short(&path), moved.len() - 1) } else { crate::kit::home_short(&path) };
        self.toast(ToastKind::Ok, "Found it", detail);
    }

    /// Ctrl+Shift+O: every video of a folder (one level) into the library.
    pub fn open_folder_dialog(&mut self, tx: &mut Tx) {
        let ask = crate::pick::Ask::folders("Open every video in these folders");
        crate::pick::open(self, tx, ask, |s, dirs| s.add_paths(&dirs));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::Live2;
    use hasami_core::probe::MediaInfo;
    use std::sync::Arc;

    fn state(n: usize) -> (State, Vec<u64>) {
        let mut s = State::new(rune::NativeSurface::new(), Arc::new(Live2::new()));
        let mut ids = vec![];
        for i in 0..n {
            let id = s.doc.add_source(PathBuf::from(format!("/nowhere/{i}.mp4")));
            s.doc.source_mut(id).unwrap().info = Some(MediaInfo { duration: 10.0, width: 640, height: 360, fps: 30.0, has_video: true, ..Default::default() });
            ids.push(id);
        }
        s.cur = Some(ids[0]);
        (s, ids)
    }

    #[test]
    fn picking_sources() {
        let (mut s, ids) = state(4);
        assert_eq!(s.picked_sources(), vec![ids[0]]);
        s.pick_source(ids[2], true, false);
        assert_eq!(s.picked_sources(), vec![ids[0], ids[2]]);
        assert!(s.is_picked(ids[2]) && !s.is_picked(ids[1]));
        // Ctrl on a picked one takes it out; the last one left is just the shown source.
        s.pick_source(ids[2], true, false);
        assert!(s.picked.is_empty());
        s.pick_source(ids[3], false, true);
        assert_eq!(s.picked_sources(), ids);
        s.pick_run(ids[2], ids[1]);
        assert_eq!(s.picked_sources(), vec![ids[1], ids[2]]);
        s.pick_all_sources();
        assert_eq!(s.picked.len(), 4);
    }

    #[test]
    fn removing_several_sources_is_one_undo() {
        let (mut s, ids) = state(3);
        for id in &ids {
            s.doc.add_clip(*id, 1.0, 2.0);
        }
        s.pick_run(ids[1], ids[2]);
        s.remove_picked();
        assert_eq!(s.doc.sources.len(), 1);
        assert_eq!(s.doc.clips.len(), 1);
        assert!(s.picked.is_empty());
        s.undo();
        assert_eq!(s.doc.sources.len(), 3);
        assert_eq!(s.doc.clips.len(), 3);
    }

    #[test]
    fn relinking_finds_the_rest_of_a_moved_folder() {
        let dir = std::env::temp_dir().join(format!("hasami-relink-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..3 {
            std::fs::write(dir.join(format!("{i}.mp4")), b"x").unwrap();
        }
        let (mut s, ids) = state(3);
        s.relink(ids[1], dir.join("1.mp4"));
        for (i, id) in ids.iter().enumerate() {
            assert_eq!(s.doc.source(*id).unwrap().path, dir.join(format!("{i}.mp4")));
        }
        s.undo();
        assert_eq!(s.doc.source(ids[2]).unwrap().path, PathBuf::from("/nowhere/2.mp4"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
