//! Make panorama: the page's state and its work on threads.
//!
//! "Make panorama…" on a clip opens the page and starts the measuring pass
//! (`hasami_core::panorama`). When it finds a clean pan, the stitching pass follows at once;
//! when the motion is not a plain slide, the page shows why and waits for "Stitch anyway".
//! Nudging an end stitches again (the measure stays). Sharp / Smooth and the crop only choose
//! between pictures already made: the preview is shrunk on a thread and lands through
//! [`rune::Pixels`]. Nothing here blocks the window; Esc or Back cancels what runs.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use hasami_core::panorama::{self as pano, Blend, Found, Input, Measure, Stitched};
use rune::{Pixels, Tx};

use crate::state::{State, ToastKind};

/// The longest side of the preview picture (a GPU texture).
pub const PREVIEW_MAX: usize = 8192;

/// What the page is doing.
#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    /// Reading and measuring the clip's frames: 0–1.
    Measuring(f32),
    /// Laying the frames: 0–1.
    Stitching(f32),
    /// The picture is there.
    Ready,
    /// The pan found doesn't just slide: shown with "Stitch anyway".
    Doubtful,
    /// Nothing to stitch, or an error: the message.
    Failed(String),
}

/// How the preview fits the page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Zoom {
    /// All of it.
    #[default]
    Fit,
    /// Its short side fills the view; it scrolls along the pan.
    Fill,
    /// One preview pixel a point.
    Actual,
}

pub struct Pano {
    pub clip: u64,
    pub source: PathBuf,
    pub inp: Input,
    pub phase: Phase,
    pub measure: Option<Arc<Measure>>,
    /// What detection found (the nudges go back to it).
    pub auto: Option<Found>,
    /// The run being stitched or shown.
    pub found: Option<Found>,
    pub stitched: Option<Arc<Stitched>>,
    pub blend: Blend,
    /// Crop to the part every frame covers (diagonal pans).
    pub crop: bool,
    pub zoom: Zoom,
    /// The preview and its size in pixels.
    pub pic: Pixels,
    pub pic_size: Option<(usize, usize)>,
    /// The size of the picture as it will be saved.
    pub out_size: Option<(usize, usize)>,
    /// The clip has a crop or a turn the panorama leaves out.
    pub geometry_note: bool,
    pub saving: bool,
    pub saved: Option<PathBuf>,
    cancel: Arc<AtomicBool>,
    /// Bumped by every new run: older answers are dropped.
    job: u64,
}

impl Pano {
    pub fn busy(&self) -> bool {
        matches!(self.phase, Phase::Measuring(_) | Phase::Stitching(_))
    }

    /// "5:31.04 – 5:34.42 · 83 frames · vertical".
    pub fn range_line(&self) -> Option<String> {
        self.found.as_ref().map(|f| pano::range_line(&self.inp, f))
    }

    fn stop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.job += 1;
    }
}

impl Drop for Pano {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// Opens the page for `clip` and starts measuring.
pub fn open(s: &mut State, clip: u64) {
    let Some(c) = s.doc.clip(clip).cloned() else { return };
    let Some(src) = s.doc.source(c.source) else { return };
    let Some(ffmpeg) = s.tools.ffmpeg.clone() else {
        s.toast(ToastKind::Info, "ffmpeg is needed", "Install ffmpeg to make panoramas.");
        return;
    };
    let info = src.info.clone().unwrap_or_default();
    let inp = Input { ffmpeg, source: src.path.clone(), from: c.start, to: c.end, fps: info.fps, hdr: info.hdr.as_ref().map(|h| h.kind()) };
    let f = &c.filters;
    let geometry_note = f.crop.is_some() || f.rotate != 0 || f.hflip || f.vflip;
    s.cut.menu = None;
    s.sheet = crate::state::Sheet::None;
    s.pano = Some(Box::new(Pano {
        clip,
        source: src.path.clone(),
        inp,
        phase: Phase::Measuring(0.0),
        measure: None,
        auto: None,
        found: None,
        stitched: None,
        blend: Blend::Sharp,
        crop: true,
        zoom: Zoom::Fit,
        pic: Pixels::new(),
        pic_size: None,
        out_size: None,
        geometry_note,
        saving: false,
        saved: None,
        cancel: Arc::new(AtomicBool::new(false)),
        job: 0,
    }));
    measure(s);
}

/// The selected clip's panorama (menus, palette).
pub fn open_selected(s: &mut State) {
    match s.sel {
        Some(id) => open(s, id),
        None => {
            s.toast(ToastKind::Info, "Select a clip first", "Make a clip around the camera pan, then Make panorama.");
        }
    }
}

/// Back to the editor; what runs stops.
pub fn close(s: &mut State) {
    s.pano = None;
}

fn measure(s: &mut State) {
    let (Some(p), Some(handle)) = (s.pano.as_mut(), s.handle.clone()) else { return };
    p.stop();
    p.phase = Phase::Measuring(0.0);
    let (inp, cancel, job) = (p.inp.clone(), p.cancel.clone(), p.job);
    std::thread::spawn(move || {
        let h2 = handle.clone();
        let mut last = 0.0f32;
        let r = pano::measure(&inp, &cancel, &mut |f| {
            if f - last >= 0.01 {
                last = f;
                h2.update_if(move |s: &mut State, _| match s.pano.as_mut() {
                    Some(p) if p.job == job => {
                        p.phase = Phase::Measuring(f);
                        true
                    }
                    _ => false,
                });
            }
        });
        handle.update_if(move |s: &mut State, tx| {
            let Some(p) = s.pano.as_mut().filter(|p| p.job == job) else { return false };
            tx.instant();
            let mut go = false;
            match r {
                Ok(None) => return false,
                Err(e) => {
                    hasami_core::log::warn(format!("panorama: {e}"));
                    p.phase = Phase::Failed(e);
                }
                Ok(Some(m)) => {
                    let m = Arc::new(m);
                    p.measure = Some(m.clone());
                    match pano::detect(&m) {
                        Err(e) => p.phase = Phase::Failed(e.message().to_string()),
                        Ok(f) => {
                            hasami_core::log::info(format!("panorama: {} ({:?})", pano::range_line(&p.inp, &f), f.warn));
                            let doubtful = f.warn.is_some();
                            p.auto = Some(f.clone());
                            p.found = Some(f);
                            if doubtful {
                                p.phase = Phase::Doubtful;
                            } else {
                                go = true;
                            }
                        }
                    }
                }
            }
            if go {
                stitch(s);
            }
            true
        });
    });
}

/// Stitches the current run (again).
pub fn stitch(s: &mut State) {
    let (Some(p), Some(handle)) = (s.pano.as_mut(), s.handle.clone()) else { return };
    let (Some(m), Some(f)) = (p.measure.clone(), p.found.clone()) else { return };
    p.stop();
    p.phase = Phase::Stitching(0.0);
    p.saved = None;
    let (inp, cancel, job) = (p.inp.clone(), p.cancel.clone(), p.job);
    std::thread::spawn(move || {
        let h2 = handle.clone();
        let mut last = 0.0f32;
        let r = pano::compose(&inp, &m, &f, &cancel, &mut |x| {
            if x - last >= 0.02 {
                last = x;
                h2.update_if(move |s: &mut State, _| match s.pano.as_mut() {
                    Some(p) if p.job == job => {
                        p.phase = Phase::Stitching(x);
                        true
                    }
                    _ => false,
                });
            }
        });
        handle.update_if(move |s: &mut State, tx| {
            let Some(p) = s.pano.as_mut().filter(|p| p.job == job) else { return false };
            tx.instant();
            match r {
                Ok(None) => return false,
                Err(e) => {
                    hasami_core::log::warn(format!("panorama: {e}"));
                    p.phase = Phase::Failed(e);
                }
                Ok(Some(st)) => {
                    p.stitched = Some(Arc::new(st));
                    p.phase = Phase::Ready;
                    refresh(s);
                }
            }
            true
        });
    });
}

/// Makes the preview of the picture as chosen (blend, crop), on a thread.
pub fn refresh(s: &mut State) {
    let Some(p) = s.pano.as_mut() else { return };
    let Some(st) = p.stitched.clone() else { return };
    let (blend, crop, pic, job) = (p.blend, p.crop, p.pic.clone(), p.job);
    let full = st.full;
    p.out_size = Some(if crop { (full[2], full[3]) } else { (st.w, st.h) });
    let work = move || {
        let (w, h, px) = st.image(blend, crop);
        let (pw, ph, small) = pano::shrink(w, h, &px, PREVIEW_MAX);
        pic.set(pw as u32, ph as u32, small);
        (pw, ph)
    };
    match s.handle.clone() {
        // Scenes: no thread, the picture now.
        None => {
            let size = work();
            if let Some(p) = s.pano.as_mut() {
                p.pic_size = Some(size);
            }
        }
        Some(handle) => {
            std::thread::spawn(move || {
                let size = work();
                handle.update_if(move |s: &mut State, tx| match s.pano.as_mut() {
                    Some(p) if p.job == job && p.blend == blend && p.crop == crop => {
                        tx.instant();
                        p.pic_size = Some(size);
                        true
                    }
                    _ => false,
                });
            });
        }
    }
}

pub fn set_blend(s: &mut State, b: Blend) {
    if let Some(p) = s.pano.as_mut()
        && p.blend != b
    {
        p.blend = b;
        p.saved = None;
        refresh(s);
    }
}

pub fn set_crop(s: &mut State, on: bool) {
    if let Some(p) = s.pano.as_mut()
        && p.crop != on
    {
        p.crop = on;
        p.saved = None;
        refresh(s);
    }
}

/// Moves the first (`end` false) or last frame by `by` frames, and stitches again.
pub fn nudge(s: &mut State, end: bool, by: i64) {
    let Some(p) = s.pano.as_mut() else { return };
    let (Some(m), Some(f)) = (p.measure.clone(), p.found.clone()) else { return };
    let n = m.frames() as i64;
    let (mut a, mut b) = (f.first as i64, f.last as i64);
    if end {
        b = (b + by).clamp(a + 1, n - 1);
    } else {
        a = (a + by).clamp(0, b - 1);
    }
    if (a, b) == (f.first as i64, f.last as i64) {
        return;
    }
    if let Some(nf) = pano::with_range(&m, a as usize, b as usize) {
        p.found = Some(nf);
        stitch(s);
    }
}

/// Back to what detection found.
pub fn reset_range(s: &mut State) {
    let Some(p) = s.pano.as_mut() else { return };
    if p.auto.is_some() && p.auto != p.found {
        p.found = p.auto.clone();
        stitch(s);
    }
}

/// The ends differ from what detection found.
pub fn nudged(p: &Pano) -> bool {
    p.auto.is_some() && p.auto != p.found
}

/// "Save PNG…": the dialog in the panorama folder, then the file.
pub fn save(s: &mut State, tx: &mut Tx) {
    let Some(p) = s.pano.as_ref().filter(|p| p.phase == Phase::Ready && !p.saving) else { return };
    let dir = s.x.settings.pano_dir();
    let at = p.found.as_ref().map_or(p.inp.from, |f| p.inp.time_of(f.first));
    let path = pano::default_path(&dir, &p.source, at);
    if rune::is_headless() {
        save_to(s, path);
        return;
    }
    let _ = std::fs::create_dir_all(&dir);
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
    let options = rune::FileDialogOptions { title: "Save the panorama".into(), directory: Some(dir), file_name: name, ..Default::default() }.filter("PNG picture", &["png"]);
    tx.save_file(options, |s: &mut State, result, tx| {
        tx.instant();
        match result {
            Ok(Some(path)) => {
                let path = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) { path } else { path.with_extension("png") };
                // A folder chosen once is the next default.
                if let Some(parent) = path.parent()
                    && parent != s.x.settings.pano_dir()
                {
                    s.x.settings.pano_dir = Some(parent.to_path_buf());
                    s.save_settings();
                }
                save_to(s, path);
            }
            Ok(None) => {}
            Err(e) => s.error_toast("No file dialog", e.to_string()),
        }
    });
}

/// Settings: the panorama folder.
pub fn pick_folder(tx: &mut Tx) {
    let options = rune::FileDialogOptions { title: "Where panoramas go".into(), ..Default::default() };
    tx.open_folder(options, |s: &mut State, result, tx| {
        tx.instant();
        match result {
            Ok(Some(dir)) => {
                s.x.settings.pano_dir = Some(dir);
                s.save_settings();
            }
            Ok(None) => {}
            Err(e) => s.error_toast("No folder dialog", e.to_string()),
        }
    });
}

/// Writes the picture as chosen to `path`, on a thread.
pub fn save_to(s: &mut State, path: PathBuf) {
    let Some(ffmpeg) = s.tools.ffmpeg.clone() else { return };
    let Some(p) = s.pano.as_mut() else { return };
    let Some(st) = p.stitched.clone() else { return };
    let (blend, crop) = (p.blend, p.crop);
    p.saving = true;
    let work = move || {
        let (w, h, px) = st.image(blend, crop);
        pano::save_png(&ffmpeg, w, h, &px, &path).map(|_| (path, w, h))
    };
    let done = |s: &mut State, r: Result<(PathBuf, usize, usize), String>| {
        if let Some(p) = s.pano.as_mut() {
            p.saving = false;
            p.saved = r.as_ref().ok().map(|(path, _, _)| path.clone());
        }
        match r {
            Ok((path, w, h)) => {
                hasami_core::log::info(format!("panorama saved: {}", path.display()));
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                s.toast_file("Panorama saved", format!("{name} · {w} × {h}"), path);
            }
            Err(e) => s.error_toast("The panorama couldn't be saved", e),
        }
    };
    match s.handle.clone() {
        None => {
            let r = work();
            done(s, r);
        }
        Some(handle) => {
            std::thread::spawn(move || {
                let r = work();
                handle.update(move |s: &mut State, tx| {
                    tx.instant();
                    done(s, r);
                });
            });
        }
    }
}

/// Esc and the page's keys. True when handled.
pub fn on_key(s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx) -> bool {
    use rune::Key;
    let cmd = ev.mods.cmd;
    match &ev.key {
        Key::Escape => close(s),
        Key::Command('s') => save(s, tx),
        Key::Text(k) if !cmd && k.eq_ignore_ascii_case("f") => {
            if let Some(p) = s.pano.as_mut() {
                p.zoom = match p.zoom {
                    Zoom::Fit => Zoom::Fill,
                    Zoom::Fill => Zoom::Actual,
                    Zoom::Actual => Zoom::Fit,
                };
            }
        }
        Key::Text(k) if !cmd && k == "1" => set_blend(s, Blend::Sharp),
        Key::Text(k) if !cmd && k == "2" => set_blend(s, Blend::Smooth),
        _ => return false,
    }
    true
}

/// A page in a given state, for the headless scenes (no threads, no ffmpeg).
pub fn for_scene(s: &mut State, clip: u64, phase: Phase, found: Option<Found>, stitched: Option<Stitched>) {
    let Some(c) = s.doc.clip(clip).cloned() else { return };
    let path = s.doc.source(c.source).map(|x| x.path.clone()).unwrap_or_default();
    let inp = Input { ffmpeg: "ffmpeg".into(), source: path.clone(), from: c.start, to: c.end, fps: 24000.0 / 1001.0, hdr: None };
    s.pano = Some(Box::new(Pano {
        clip,
        source: path,
        inp,
        phase,
        measure: None,
        auto: found.clone(),
        found,
        stitched: stitched.map(Arc::new),
        blend: Blend::Sharp,
        crop: true,
        zoom: Zoom::Fit,
        pic: Pixels::new(),
        pic_size: None,
        out_size: None,
        geometry_note: false,
        saving: false,
        saved: None,
        cancel: Arc::new(AtomicBool::new(false)),
        job: 0,
    }));
    refresh(s);
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::NativeSurface;

    #[test]
    fn opens_on_a_clip_and_closes() {
        let mut s = State::new(NativeSurface::new(), Arc::new(crate::preview::Live2::new()));
        let src = s.doc.add_source(PathBuf::from("/tmp/a.mkv"));
        s.doc.source_mut(src).unwrap().info = Some(hasami_core::probe::MediaInfo { duration: 60.0, fps: 24.0, ..Default::default() });
        let c = s.doc.add_clip(src, 10.0, 14.0).unwrap();
        s.tools.ffmpeg = Some(PathBuf::from("/usr/bin/ffmpeg"));
        open(&mut s, c);
        let p = s.pano.as_ref().unwrap();
        assert_eq!((p.inp.from, p.inp.to, p.inp.fps), (10.0, 14.0, 24.0));
        assert_eq!(p.phase, Phase::Measuring(0.0));
        assert!(!p.geometry_note);
        close(&mut s);
        assert!(s.pano.is_none());
    }
}
