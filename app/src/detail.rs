//! Timeline thumbnails at the zoom: when the strip (at most ~240 pictures per source) is too
//! sparse for the visible window, the pictures the window needs are made on a worker thread
//! (one ffmpeg seek each, nearest the middle first, the newest request wins) and kept in
//! memory, on a fixed grid of steps so small zoom changes find them again.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc;

use hasami_media::thumbs::{self, Strip};
use rune::{AppHandle, Pixels};

use crate::state::State;

/// The grid steps (seconds) detail pictures sit on.
pub const LEVELS: [f64; 12] = [0.04, 0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0];
/// Pictures kept per source (a 128 × 72 picture is 36 kB: ~22 MB at most).
const KEEP: usize = 600;
/// Pictures asked for at once (the visible ones and a little either side).
const MAX_ASK: usize = 48;

type Key = (u32, i64);

struct Ask {
    level: f64,
    idx: Vec<i64>,
}

#[derive(Default)]
pub struct Detail {
    tiles: HashMap<Key, Pixels>,
    order: VecDeque<Key>,
    pending: HashSet<Key>,
    worker: Option<mpsc::Sender<Ask>>,
}

fn key(level: f64, idx: i64) -> Key {
    ((level * 1000.0).round() as u32, idx)
}

impl Detail {
    pub fn get(&self, level: f64, idx: i64) -> Option<&Pixels> {
        self.tiles.get(&key(level, idx))
    }

    fn insert(&mut self, k: Key, p: Pixels) {
        self.pending.remove(&k);
        if self.tiles.insert(k, p).is_none() {
            self.order.push_back(k);
        }
        while self.order.len() > KEEP {
            if let Some(old) = self.order.pop_front() {
                self.tiles.remove(&old);
            }
        }
    }
}

/// The detail grid step for tiles `dt` seconds apart, or `None` when the strip is fine
/// enough. The step is the largest grid step that still gives every tile its own picture,
/// and never under a frame.
pub fn level_for(dt: f64, strip_step: f64, fps: f64) -> Option<f64> {
    let frame = if fps > 0.0 { 1.0 / fps } else { 0.04 };
    let level = LEVELS.iter().copied().rev().find(|l| *l <= dt).unwrap_or(LEVELS[0]).max(frame);
    (level < strip_step * 0.75).then_some(level)
}

/// The picture for a tile at time `t`: the detail one when it has landed, else the strip's.
pub fn tile_at(m: &crate::state::SourceMedia, level: Option<f64>, t: f64) -> Option<&Pixels> {
    if let Some(l) = level
        && let Some(p) = m.detail.get(l, (t / l).round() as i64)
    {
        return Some(p);
    }
    m.thumb_at(t)
}

/// Before a frame: asks for the detail pictures the visible window lacks. `tile_w` is the
/// width of one tile in points.
pub fn want(s: &mut State, tile_w: f32) {
    // `HASAMI_NO_DETAIL=1`: none (to measure the timeline's own frame time headless, where
    // they are made inside the frame).
    static OFF: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var_os("HASAMI_NO_DETAIL").is_some_and(|v| !v.is_empty()));
    if *OFF {
        return;
    }
    let Some(id) = s.cur else { return };
    let (v0, v1) = s.view;
    let lanes = s.live.lanes_w() - 2.0 * crate::ui::timeline::PAD;
    if lanes <= 10.0 || v1 <= v0 {
        return;
    }
    let fps = s.fps_now();
    let ffmpeg = s.tools.ffmpeg.clone();
    let path = s.doc.source(id).map(|x| x.path.clone());
    let handle = s.handle.clone();
    let Some(m) = s.media.get_mut(&id) else { return };
    let Some(strip) = m.strip else { return };
    let dt = tile_w as f64 * (v1 - v0) / lanes as f64;
    let Some(level) = level_for(dt, strip.step, fps) else { return };
    // The visible tiles (and one either side), middle first.
    let (first, last) = ((v0 / dt).floor() as i64 - 1, (v1 / dt).ceil() as i64 + 1);
    let mid = (v0 + v1) / 2.0;
    let mut idx: Vec<i64> = (first..=last).map(|k| (((k as f64 + 0.5) * dt) / level).round() as i64).filter(|i| *i >= 0).collect();
    idx.sort_by(|a, b| ((*a as f64 * level) - mid).abs().total_cmp(&((*b as f64 * level) - mid).abs()));
    idx.dedup();
    idx.retain(|i| !m.detail.tiles.contains_key(&key(level, *i)) && !m.detail.pending.contains(&key(level, *i)));
    idx.truncate(MAX_ASK);
    if idx.is_empty() {
        return;
    }
    let (Some(ffmpeg), Some(path)) = (ffmpeg, path) else { return };
    if rune::is_headless() || handle.is_none() {
        // No window: make them now, so a snapshot shows them.
        for i in idx {
            if let Ok(rgba) = thumbs::still(&ffmpeg, &path.to_string_lossy(), i as f64 * level, strip.w, strip.h) {
                m.detail.insert(key(level, i), pixels(&strip, rgba));
            }
        }
        return;
    }
    // A newer ask replaces what was waiting.
    m.detail.pending = idx.iter().map(|i| key(level, *i)).collect();
    if m.detail.worker.is_none() {
        m.detail.worker = Some(spawn(id, ffmpeg, path, strip, handle.unwrap_or_else(|| unreachable!())));
    }
    if let Some(w) = &m.detail.worker
        && w.send(Ask { level, idx }).is_err()
    {
        m.detail.worker = None;
    }
}

fn pixels(strip: &Strip, rgba: Vec<u8>) -> Pixels {
    let p = Pixels::new();
    p.set(strip.w, strip.h, rgba);
    p
}

/// The worker of one source: lives until its `SourceMedia` (and so the sender) goes.
fn spawn(id: u64, ffmpeg: PathBuf, path: PathBuf, strip: Strip, handle: AppHandle<State>) -> mpsc::Sender<Ask> {
    let (tx, rx) = mpsc::channel::<Ask>();
    std::thread::spawn(move || {
        let src = path.to_string_lossy().into_owned();
        let newest = |mut a: Ask| {
            while let Ok(n) = rx.try_recv() {
                a = n;
            }
            a
        };
        let mut next: Option<Ask> = None;
        loop {
            let ask = match next.take() {
                Some(a) => a,
                None => match rx.recv() {
                    Ok(a) => newest(a),
                    Err(_) => break,
                },
            };
            for &i in &ask.idx {
                // A newer ask (the view moved on) replaces this one at once.
                if let Ok(n) = rx.try_recv() {
                    next = Some(newest(n));
                    break;
                }
                let Ok(rgba) = thumbs::still(&ffmpeg, &src, i as f64 * ask.level, strip.w, strip.h) else { continue };
                let p = pixels(&strip, rgba);
                let k = key(ask.level, i);
                handle.update_if(move |s: &mut State, tx| {
                    tx.instant();
                    match s.media.get_mut(&id) {
                        Some(m) => {
                            m.detail.insert(k, p);
                            // Redraw only for the source on screen.
                            s.cur == Some(id)
                        }
                        None => false,
                    }
                });
            }
        }
    });
    tx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_follow_the_zoom() {
        // Tiles 2 s apart on a strip of 15 s steps: 2 s pictures.
        assert_eq!(level_for(2.0, 15.0, 30.0), Some(2.0));
        assert_eq!(level_for(3.3, 15.0, 30.0), Some(2.0));
        // The strip is fine enough: nothing to make.
        assert_eq!(level_for(20.0, 15.0, 30.0), None);
        assert_eq!(level_for(0.3, 0.25, 30.0), None);
        // Never under a frame.
        assert_eq!(level_for(0.01, 15.0, 24.0), Some(1.0 / 24.0));
    }
}
