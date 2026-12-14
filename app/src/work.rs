//! Background work per source, in two weights, so a library of hundreds of files stays fast:
//!
//! - **Light** (the Library's card): the ffprobe and one small poster picture. Only for the
//!   rows the Library shows (`want`), on a few worker threads; rows scrolled away before
//!   their turn are dropped from the queue.
//! - **Full** (the timeline): the probe again, the thumbnail strip and the waveform. Only for
//!   the shown source and the sources with clips (their clip rows show its pictures), one at
//!   a time.
//!
//! Results land in the state through `AppHandle::update` (thumbnails in batches, so the
//! timeline fills in without a view rebuild per picture). Headless runs do the same work at
//! once, so `--snap` scenes show real pictures.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use hasami_core::cache::Store;
use hasami_core::probe::MediaInfo;
use hasami_media::thumbs::{self, Strip};
use rune::{AppHandle, Pixels};

use crate::state::{SourceMedia, State};

/// The poster's size in pixels: the wide card's picture (104 × 58 points) at 2×.
pub const POSTER: (u32, u32) = (208, 116);
/// Light workers: probes are short, and the shown rows want their posters soon.
const LIGHT_WORKERS: usize = 3;

/// Where a source's light work is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Light {
    /// Not asked for (or dropped from the queue when its row scrolled away).
    #[default]
    No,
    Queued,
    Done,
}

struct Job {
    id: u64,
    path: PathBuf,
    /// Already known (from the project file): no probe.
    info: Option<MediaInfo>,
    alive: Arc<AtomicBool>,
}

/// The light queue: the shown rows' jobs, newest view first, and the workers that take them.
#[derive(Default)]
pub struct LightQueue {
    q: Arc<(Mutex<VecDeque<Job>>, Condvar)>,
    workers: usize,
}

/// One source decodes at a time: a folder dropped at once must not start twenty ffmpegs.
static HEAVY: Mutex<()> = Mutex::new(());

/// Cleared when the source leaves the library, so its worker stops.
pub struct Alive(pub Arc<AtomicBool>);

impl Default for Alive {
    fn default() -> Self {
        Alive(Arc::new(AtomicBool::new(true)))
    }
}

impl Drop for Alive {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

fn pixels(strip: &Strip, rgba: Vec<u8>) -> Pixels {
    let p = Pixels::new();
    p.set(strip.w, strip.h, rgba);
    p
}

/// Registers source `id` (new, relinked or restored): its media record, and the full work at
/// once when it is shown or has clips. Everything else waits for its row to show.
pub fn start(s: &mut State, id: u64) {
    let Some(src) = s.doc.source(id) else { return };
    let path = src.path.clone();
    let mut m = SourceMedia::default();
    if s.tools.ffmpeg.is_none() || s.tools.ffprobe.is_none() {
        m.error = Some("ffmpeg isn't installed.".into());
    } else if !path.exists() {
        m.error = Some("File missing".into());
    }
    s.media.insert(id, m);
    if s.cur == Some(id) || s.doc.clip_count(id) > 0 {
        full(s, id);
    }
}

/// The Library shows these sources: probe them and make their posters, if not done.
/// Returns true when something visible changed at once (headless runs work right here).
pub fn want(s: &mut State, ids: &[u64]) -> bool {
    let (Some(ffmpeg), Some(ffprobe)) = (s.tools.ffmpeg.clone(), s.tools.ffprobe.clone()) else { return false };
    let mut jobs = Vec::new();
    for id in ids {
        let Some(src) = s.doc.source(*id) else { continue };
        let Some(m) = s.media.get_mut(id) else { continue };
        if m.light != Light::No || m.error.is_some() || m.full {
            continue;
        }
        m.light = Light::Queued;
        jobs.push(Job { id: *id, path: src.path.clone(), info: src.info.clone(), alive: m.alive.0.clone() });
    }
    if rune::is_headless() {
        let n = jobs.len();
        for j in jobs {
            let (id, r) = (j.id, run_light(&ffmpeg, &ffprobe, &j));
            light_done(s, id, r);
        }
        return n > 0;
    }
    let Some(handle) = s.handle.clone() else { return false };
    let (lock, cv) = &*s.light.q;
    let dropped: Vec<u64> = {
        let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
        // Rows that scrolled away before their turn leave the queue; the new view goes first.
        let shown: Vec<u64> = ids.to_vec();
        let (keep, gone): (VecDeque<Job>, VecDeque<Job>) = q.drain(..).partition(|j| shown.contains(&j.id));
        *q = jobs.into_iter().chain(keep).collect();
        gone.into_iter().map(|j| j.id).collect()
    };
    for id in dropped {
        if let Some(m) = s.media.get_mut(&id).filter(|m| m.light == Light::Queued) {
            m.light = Light::No;
        }
    }
    cv.notify_all();
    while s.light.workers < LIGHT_WORKERS {
        s.light.workers += 1;
        spawn_light_worker(s.light.q.clone(), handle.clone(), ffmpeg.clone(), ffprobe.clone());
    }
    false
}

type LightResult = Result<(Option<MediaInfo>, Option<Pixels>), String>;

fn run_light(ffmpeg: &std::path::Path, ffprobe: &std::path::Path, j: &Job) -> LightResult {
    let info = match &j.info {
        Some(i) => i.clone(),
        None => Store::user().probe(ffprobe, &j.path)?,
    };
    // Before the picture: an HDR one is tone-mapped.
    hasami_core::analyse::set_hdr(&j.path, info.hdr.as_ref().map(|h| h.kind()));
    let poster = if info.has_video && j.alive.load(Ordering::Relaxed) {
        // A little way in, past a black first frame.
        let at = if info.duration > 2.0 { info.duration * 0.12 } else { 0.0 };
        thumbs::poster(ffmpeg, &j.path, at, POSTER.0, POSTER.1).ok().map(|rgba| {
            let p = Pixels::new();
            p.set(POSTER.0, POSTER.1, rgba);
            p
        })
    } else {
        None
    };
    Ok(((j.info.is_none()).then_some(info), poster))
}

fn spawn_light_worker(q: Arc<(Mutex<VecDeque<Job>>, Condvar)>, handle: AppHandle<State>, ffmpeg: PathBuf, ffprobe: PathBuf) {
    std::thread::spawn(move || {
        loop {
            let job = {
                let (lock, cv) = &*q;
                let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if let Some(j) = g.pop_front() {
                        break j;
                    }
                    g = cv.wait(g).unwrap_or_else(|e| e.into_inner());
                }
            };
            if !job.alive.load(Ordering::Relaxed) {
                continue;
            }
            let r = run_light(&ffmpeg, &ffprobe, &job);
            if let Err(e) = &r {
                hasami_core::log::error(format!("can't read {}: {e}", job.path.display()));
            }
            let id = job.id;
            handle.update(move |s: &mut State, tx| {
                tx.instant();
                light_done(s, id, r);
            });
        }
    });
}

fn light_done(s: &mut State, id: u64, r: LightResult) {
    let Some(m) = s.media.get_mut(&id) else { return };
    m.light = Light::Done;
    match r {
        Ok((info, poster)) => {
            if poster.is_some() {
                m.poster = poster;
            }
            if let Some(info) = info {
                s.source_info(id, info);
            }
        }
        Err(e) => m.error = Some(e),
    }
}

/// The full work for source `id` (shown, or with clips): probe, waveform, thumbnail strip.
/// Once per source and session.
pub fn full(s: &mut State, id: u64) {
    let Some(src) = s.doc.source(id) else { return };
    let path = src.path.clone();
    let known = src.info.clone();
    let (view0, now) = (s.view, s.now());
    let Some(m) = s.media.get_mut(&id) else { return };
    if m.full || m.error.is_some() {
        return;
    }
    m.full = true;
    m.busy = true;
    let flag = m.alive.0.clone();
    let (Some(ffmpeg), Some(ffprobe)) = (s.tools.ffmpeg.clone(), s.tools.ffprobe.clone()) else {
        m.busy = false;
        return;
    };
    if rune::is_headless() {
        // Blocking is fine here: there is no window, and the snapshot wants the real pictures.
        let info = match known.map(Ok).unwrap_or_else(|| Store::user().probe(&ffprobe, &path)) {
            Ok(i) => i,
            Err(e) => {
                hasami_core::log::error(format!("can't read {}: {e}", path.display()));
                let m = s.media.get_mut(&id).unwrap();
                m.busy = false;
                m.error = Some(e);
                return;
            }
        };
        hasami_core::analyse::set_hdr(&path, info.hdr.as_ref().map(|h| h.kind()));
        s.source_probed(id, info.clone());
        if let Some(memory) = Store::user().scenes(&path) {
            crate::analysis::restore_scenes(s, id, memory);
        }
        let m = s.media.get_mut(&id).unwrap();
        if info.has_video {
            let strip = Strip::for_video(info.duration, info.width, info.height);
            m.strip = Some(strip);
            m.thumbs = vec![None; strip.count];
            let _ = thumbs::thumbnails(&ffmpeg, &path, &strip, &info, |i, rgba| {
                m.thumbs[i] = Some(pixels(&strip, rgba));
                true
            });
        }
        if info.has_audio {
            m.wave = Arc::new(thumbs::waveform(&ffmpeg, &path).unwrap_or_default());
            m.wave_known = vec![(0.0, m.wave.len() as f64 / thumbs::WAVE_RATE)];
        }
        m.wave_done = true;
        m.busy = false;
        return;
    }
    let Some(handle) = s.handle.clone() else { return };
    std::thread::spawn(move || {
        let fail = |e: String| {
            hasami_core::log::error(format!("can't read {}: {e}", path.display()));
            handle.update(move |s: &mut State, tx| {
                tx.instant();
                if let Some(m) = s.media.get_mut(&id) {
                    m.busy = false;
                    m.error = Some(e);
                }
            });
        };
        let info = match Store::user().probe(&ffprobe, &path) {
            Ok(i) => i,
            Err(e) => return fail(e),
        };
        // Before anything is queued: the thumbnails below need to know the picture is HDR.
        hasami_core::analyse::set_hdr(&path, info.hdr.as_ref().map(|h| h.kind()));
        // What is in view, or a few minutes around the playhead when the whole film is.
        let view = if view0.1 > view0.0 && view0.1 - view0.0 <= 600.0 { view0 } else { (now - 300.0, now + 300.0) };
        // What the cache holds shows at once, without waiting for the reads of other sources.
        let strip = info.has_video.then(|| Strip::for_video(info.duration, info.width, info.height));
        let (frames, strip_whole) = strip.map_or((Vec::new(), true), |st| thumbs::cached_strip(&path, &st));
        let wave = info.has_audio.then(|| thumbs::cached_wave(&path, info.duration));
        let wave_whole = wave.as_ref().is_none_or(|w| w.whole);
        let memory = Store::user().scenes(&path);
        {
            let info = info.clone();
            handle.update(move |s: &mut State, tx| {
                tx.instant();
                s.source_probed(id, info);
                if let Some(memory) = memory {
                    crate::analysis::restore_scenes(s, id, memory);
                }
                let Some(m) = s.media.get_mut(&id) else { return };
                if let Some(strip) = strip {
                    m.strip = Some(strip);
                    m.thumbs = vec![None; strip.count];
                    for (i, rgba) in frames {
                        m.thumbs[i] = Some(pixels(&strip, rgba));
                    }
                }
                if let Some(w) = wave {
                    for (start, peaks) in w.runs {
                        m.wave_add(w.total, start, &peaks);
                    }
                }
                if strip_whole && wave_whole {
                    m.wave_done = true;
                    m.busy = false;
                }
            });
        }
        if strip_whole && wave_whole {
            return;
        }
        let _one = HEAVY.lock().unwrap_or_else(|e| e.into_inner());
        if !flag.load(Ordering::Relaxed) {
            return;
        }
        // The sound after the picture, in pieces: the part around the playhead first, the rest
        // while nothing urgent reads the file (a 2 h FLAC from an external disk takes minutes).
        let wave_pass = |view_only: bool| {
            if wave_whole {
                return;
            }
            let total = (info.duration.max(0.0) * thumbs::WAVE_RATE).ceil() as usize;
            let cancel = AtomicBool::new(false);
            let h2 = handle.clone();
            let on_piece = |start: usize, peaks: &[u8]| {
                let peaks = peaks.to_vec();
                h2.update_if(move |s: &mut State, tx| {
                    tx.instant();
                    let Some(m) = s.media.get_mut(&id) else { return false };
                    m.wave_add(total, start, &peaks);
                    s.cur == Some(id)
                });
                flag.load(Ordering::Relaxed)
            };
            let res = if view_only { thumbs::waveform_view(&ffmpeg, &path, info.duration, view, &cancel, on_piece) } else { thumbs::waveform_pieces(&ffmpeg, &path, info.duration, view, &cancel, on_piece) };
            if let Err(e) = res {
                hasami_core::log::info(format!("waveform: {e}"));
            }
        };
        if let Some(strip) = strip.filter(|_| !strip_whole) {
            let mut batch: Vec<(usize, Pixels)> = Vec::new();
            let mut last = Instant::now();
            let flush = |batch: &mut Vec<(usize, Pixels)>| {
                let b = std::mem::take(batch);
                if b.is_empty() {
                    return;
                }
                handle.update(move |s: &mut State, tx| {
                    tx.instant();
                    if let Some(m) = s.media.get_mut(&id) {
                        for (i, p) in b {
                            if let Some(slot) = m.thumbs.get_mut(i) {
                                *slot = Some(p);
                            }
                        }
                    }
                });
            };
            // On a long file the strip is first read coarse; the waveform of the view comes
            // before the pictures in between, so the two don't fight over a slow disk.
            let _ = thumbs::thumbnails_staged(&ffmpeg, &path, &strip, &info, || wave_pass(true), |i, rgba| {
                batch.push((i, pixels(&strip, rgba)));
                if batch.len() >= 24 || last.elapsed() > Duration::from_millis(150) {
                    flush(&mut batch);
                    last = Instant::now();
                }
                flag.load(Ordering::Relaxed)
            });
            flush(&mut batch);
        }
        wave_pass(false);
        handle.update(move |s: &mut State, tx| {
            tx.instant();
            if let Some(m) = s.media.get_mut(&id) {
                m.wave_done = true;
                m.busy = false;
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::Live2;

    #[test]
    fn only_the_shown_source_and_sources_with_clips_get_the_full_work() {
        let dir = std::env::temp_dir().join(format!("hasami-work-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = State::new(rune::NativeSurface::new(), Arc::new(Live2::new()));
        s.tools.ffmpeg = Some("/nonexistent/ffmpeg".into());
        s.tools.ffprobe = Some("/nonexistent/ffprobe".into());
        let paths: Vec<PathBuf> = (0..4).map(|i| dir.join(format!("{i}.mp4"))).collect();
        for p in &paths {
            std::fs::write(p, b"x").unwrap();
        }
        // Many files at once: the first is shown and gets the full work, the rest wait for
        // their rows.
        s.add_paths(&paths);
        let ids: Vec<u64> = s.doc.sources.iter().map(|x| x.id).collect();
        let full: Vec<bool> = ids.iter().map(|id| s.media[id].full).collect();
        assert_eq!(full, [true, false, false, false]);
        assert!(ids.iter().all(|id| s.media[id].light == Light::No));
        // A source with clips (a restored project) gets it too.
        s.doc.add_clip(ids[2], 0.0, 1.0);
        start(&mut s, ids[2]);
        assert!(s.media[&ids[2]].full);
        // Showing another one starts its full work.
        s.set_current(ids[3]);
        assert!(s.media[&ids[3]].full && !s.media[&ids[1]].full);
        // A missing file: an error, no work.
        let gone = s.doc.add_source(dir.join("gone.mp4"));
        start(&mut s, gone);
        assert_eq!((s.media[&gone].error.as_deref(), s.media[&gone].full), (Some("File missing"), false));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
