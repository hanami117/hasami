//! Undo and redo by snapshots: projects are small (a few sources and clips), so each step
//! keeps the whole project. One step per user action (a whole drag is one step).
//!
//! Adding a source is not a step: it is put into every snapshot, so no undo or redo takes it
//! out of the library again. Removing one is a step like any other edit.

use crate::project::{Project, Source};

const LIMIT: usize = 200;

#[derive(Default)]
pub struct History {
    past: Vec<Project>,
    future: Vec<Project>,
    /// Counts every step, undo and redo: a toast's Undo button only works while it is unchanged.
    rev: u64,
}

impl History {
    /// Call with the project **before** changing it.
    pub fn checkpoint(&mut self, before: &Project) {
        if self.past.last() == Some(before) {
            return;
        }
        self.rev += 1;
        self.past.push(before.clone());
        if self.past.len() > LIMIT {
            self.past.remove(0);
        }
        self.future.clear();
    }

    /// `source` was just added to the library: it belongs to every state, past and future. A
    /// state that already has its file (it was removed and added again) keeps its own.
    pub fn source_added(&mut self, source: &Source) {
        for state in self.past.iter_mut().chain(&mut self.future) {
            if state.source_by_path(&source.path).is_none() {
                state.sources.push(source.clone());
            }
            state.next_id = state.next_id.max(source.id + 1);
        }
    }

    /// The scene cuts of the file `path` came back from the cache: states that know none for it
    /// get them, so no undo takes them away.
    pub fn cuts_restored(&mut self, path: &std::path::Path, cuts: &[f64], ranges: &[(f64, f64)]) {
        for state in self.past.iter_mut().chain(&mut self.future) {
            for s in state.sources.iter_mut().filter(|s| s.path == path && s.scenes.is_empty() && s.scene_ranges.is_empty()) {
                s.scenes = cuts.to_vec();
                s.scene_ranges = ranges.to_vec();
            }
        }
    }

    /// Drops the last checkpoint when the action it guarded changed nothing.
    pub fn discard_if_same(&mut self, now: &Project) {
        if self.past.last() == Some(now) {
            self.rev += 1;
            self.past.pop();
        }
    }

    /// Changes with every step, undo and redo (never goes back, not even on `clear`).
    pub fn rev(&self) -> u64 {
        self.rev
    }

    pub fn can_undo(&self) -> bool {
        !self.past.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.future.is_empty()
    }

    /// Steps back: `current` becomes the previous state. True if it did.
    pub fn undo(&mut self, current: &mut Project) -> bool {
        let Some(mut prev) = self.past.pop() else { return false };
        self.rev += 1;
        prev.keep_counters(current);
        prev.keep_facts(current);
        self.future.push(std::mem::replace(current, prev));
        true
    }

    pub fn redo(&mut self, current: &mut Project) -> bool {
        let Some(mut next) = self.future.pop() else { return false };
        self.rev += 1;
        next.keep_counters(current);
        next.keep_facts(current);
        self.past.push(std::mem::replace(current, next));
        true
    }

    pub fn clear(&mut self) {
        self.rev += 1;
        self.past.clear();
        self.future.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn undo_redo_walk() {
        let mut p = Project::default();
        let mut h = History::default();
        assert!(!h.undo(&mut p));
        let s = p.add_source(PathBuf::from("/tmp/a.mp4"));
        h.checkpoint(&p);
        p.crossfade = 1.0;
        h.checkpoint(&p);
        p.add_clip(s, 1.0, 2.0);
        assert_eq!(p.clips.len(), 1);
        assert!(h.undo(&mut p));
        assert_eq!((p.sources.len(), p.clips.len()), (1, 0));
        assert!(h.undo(&mut p));
        assert_eq!(p.crossfade, 0.0);
        assert!(h.redo(&mut p) && h.redo(&mut p));
        assert_eq!(p.clips.len(), 1);
        assert!(!h.redo(&mut p));
        // A new edit after an undo drops the redo branch.
        h.undo(&mut p);
        h.checkpoint(&p);
        p.add_clip(s, 3.0, 4.0);
        assert!(!h.can_redo());
    }

    #[test]
    fn undo_keeps_a_clips_number_and_never_hands_it_out_again() {
        let mut p = Project::default();
        let mut h = History::default();
        let s = p.add_source(PathBuf::from("/tmp/a.mp4"));
        h.checkpoint(&p);
        let a = p.add_clip(s, 1.0, 2.0).unwrap();
        h.checkpoint(&p);
        p.remove_clip(a);
        assert!(h.undo(&mut p));
        assert_eq!(p.clip(a).unwrap().number, 1);
        // Undo the making of it, then make another: a new number, and a new id.
        assert!(h.undo(&mut p));
        h.checkpoint(&p);
        let b = p.add_clip(s, 3.0, 4.0).unwrap();
        assert_eq!(p.clip(b).unwrap().number, 2);
        assert_ne!(a, b);
    }

    #[test]
    fn no_op_checkpoints_vanish() {
        let mut p = Project::default();
        let mut h = History::default();
        h.checkpoint(&p);
        h.discard_if_same(&p);
        assert!(!h.can_undo());
        h.checkpoint(&p);
        h.checkpoint(&p);
        p.crossfade = 1.0;
        h.checkpoint(&p);
        p.crossfade = 2.0;
        assert!(h.undo(&mut p) && h.undo(&mut p) && !h.undo(&mut p));
    }

    #[test]
    fn adding_a_source_is_not_a_step() {
        let mut p = Project::default();
        let mut h = History::default();
        let a = p.add_source(PathBuf::from("/tmp/a.mp4"));
        h.source_added(p.source(a).unwrap());
        assert!(!h.can_undo());
        h.checkpoint(&p);
        p.add_clip(a, 1.0, 2.0);
        let b = p.add_source(PathBuf::from("/tmp/b.mp4"));
        h.source_added(p.source(b).unwrap());
        p.source_mut(b).unwrap().title = Some("Downloaded".into());
        // The clip goes, the sources stay, with what is known about them.
        assert!(h.undo(&mut p) && !h.undo(&mut p));
        assert_eq!((p.sources.len(), p.clips.len()), (2, 0));
        assert_eq!(p.source(b).unwrap().title.as_deref(), Some("Downloaded"));
        // A source added while there is something to redo keeps the redo, and stays through it.
        let c = p.add_source(PathBuf::from("/tmp/c.mp4"));
        h.source_added(p.source(c).unwrap());
        assert!(h.redo(&mut p));
        assert_eq!((p.sources.len(), p.clips.len()), (3, 1));
    }

    #[test]
    fn removing_a_source_is_undone_with_its_clips() {
        let mut p = Project::default();
        let mut h = History::default();
        let a = p.add_source(PathBuf::from("/tmp/a.mp4"));
        p.add_clip(a, 1.0, 2.0);
        h.checkpoint(&p);
        p.remove_source(a);
        // Something else arrives, and the same file again.
        let b = p.add_source(PathBuf::from("/tmp/b.mp4"));
        h.source_added(p.source(b).unwrap());
        let again = p.add_source(PathBuf::from("/tmp/a.mp4"));
        h.source_added(p.source(again).unwrap());
        assert!(h.undo(&mut p));
        let paths: Vec<_> = p.sources.iter().map(|s| s.path.clone()).collect();
        assert_eq!(paths, [PathBuf::from("/tmp/a.mp4"), PathBuf::from("/tmp/b.mp4")]);
        assert_eq!((p.sources[0].id, p.clip_count(a)), (a, 1));
        assert!(h.redo(&mut p));
        assert!(p.source(a).is_none() && p.source(again).is_some() && p.clips.is_empty());
    }
}
