//! Timeline thumbnails and waveform peaks, made by the ffmpeg CLI (argv vector, no shell) and
//! cached ([`hasami_core::cache`]). Everything here blocks: call it from a worker thread.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

use hasami_core::cache::{FileId, Store};
use hasami_core::probe::MediaInfo;

use crate::keyframes;

/// Thumbnail height in pixels (the timeline lane is ~52 pt tall; this covers a 1.4× scale).
pub const THUMB_H: u32 = 72;
/// Peaks per second in a waveform.
pub const WAVE_RATE: f64 = 100.0;
const SAMPLE_RATE: usize = 8000;

/// The thumbnail strip of one source: `count` frames, one every `step` seconds from 0.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Strip {
    pub step: f64,
    pub count: usize,
    pub w: u32,
    pub h: u32,
}

impl Strip {
    /// A strip for a video of `duration` seconds and `vw × vh` pixels: up to ~240 frames.
    pub fn for_video(duration: f64, vw: u32, vh: u32) -> Strip {
        let (vw, vh) = if vw == 0 || vh == 0 { (16, 9) } else { (vw, vh) };
        let w = ((THUMB_H as f64 * vw as f64 / vh as f64).round() as u32).clamp(16, 512) & !1;
        let raw = (duration / 240.0).max(0.25);
        let step = [0.25, 0.5, 1.0, 2.0, 2.5, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0].into_iter().find(|s| *s >= raw).unwrap_or(600.0);
        let count = ((duration / step).ceil() as usize).clamp(1, 400);
        Strip { step, count, w, h: THUMB_H }
    }

    pub fn frame_bytes(&self) -> usize {
        self.w as usize * self.h as usize * 4
    }

    /// The thumbnail that shows time `t`.
    pub fn index_at(&self, t: f64) -> usize {
        ((t / self.step).round().max(0.0) as usize).min(self.count.saturating_sub(1))
    }
}

/// Bump when thumbnails or peaks come out differently in a way the cache keys don't show
/// (the filters, tone mapping included, and the sizes are in them).
const VERSION: u32 = 1;

/// One cache entry: the cache, the file as it was when we started, and the settings.
struct Entry {
    store: Store,
    id: FileId,
    kind: &'static str,
    params: String,
}

impl Entry {
    fn new(store: Store, path: &Path, kind: &'static str, params: String) -> Option<Entry> {
        Some(Entry { store, id: FileId::of(path)?, kind, params })
    }

    fn get(&self) -> Option<Vec<u8>> {
        self.store.get(&self.id, self.kind, &self.params)
    }

    fn put(&self, bytes: &[u8]) {
        self.store.put(&self.id, self.kind, &self.params, bytes);
    }
}

fn strip_entry(store: Store, path: &Path, s: &Strip) -> Option<Entry> {
    let params = format!("v{VERSION} {}x{} n{} step{} {}", s.w, s.h, s.count, (s.step * 1000.0) as u64, thumb_filter(path, s.w, s.h));
    Entry::new(store, path, "strip", params)
}

/// A strip in the cache, whole or not: one flag per thumbnail, then the ones that are there.
fn pack_strip(frames: &[Option<Vec<u8>>]) -> Vec<u8> {
    let mut out: Vec<u8> = frames.iter().map(|f| u8::from(f.is_some())).collect();
    for f in frames.iter().flatten() {
        out.extend_from_slice(f);
    }
    out
}

fn unpack_strip(bytes: &[u8], strip: &Strip) -> Option<Vec<Option<Vec<u8>>>> {
    let (flags, rest) = bytes.split_at_checked(strip.count)?;
    if rest.len() != flags.iter().filter(|f| **f != 0).count() * strip.frame_bytes() {
        return None;
    }
    let mut frames = rest.chunks_exact(strip.frame_bytes());
    Some(flags.iter().map(|f| if *f != 0 { frames.next().map(<[u8]>::to_vec) } else { None }).collect())
}

fn load_strip(entry: Option<&Entry>, strip: &Strip) -> Vec<Option<Vec<u8>>> {
    entry.and_then(|e| unpack_strip(&e.get()?, strip)).unwrap_or_else(|| vec![None; strip.count])
}

/// The thumbnails of `path` the cache holds, and whether that is all of them. Reads nothing of
/// the file itself.
pub fn cached_strip(path: &Path, strip: &Strip) -> (Vec<(usize, Vec<u8>)>, bool) {
    let frames = load_strip(strip_entry(Store::user(), path, strip).as_ref(), strip);
    let whole = frames.iter().all(Option::is_some);
    (frames.into_iter().enumerate().filter_map(|(i, f)| Some((i, f?))).collect(), whole)
}

/// The filters from the picture to a thumbnail: shrunk, and tone-mapped when the source is HDR
/// (an HDR frame shown as it is looks black and grey).
fn thumb_filter(path: &Path, w: u32, h: u32) -> String {
    match hasami_core::analyse::hdr_of(path) {
        Some(hdr) => format!("scale={w}:{h}:flags=fast_bilinear,{},format=rgba", hasami_core::analyse::tonemap_filter(hdr)),
        None => format!("scale={w}:{h}:flags=fast_bilinear,format=rgba"),
    }
}

/// The order a long file's thumbnails are made in: every 8th first, then the ones between, so
/// the whole strip shows up early and fills in.
pub fn coarse_to_fine(count: usize) -> Vec<usize> {
    let mut out = Vec::with_capacity(count);
    for stride in [8, 4, 2, 1] {
        out.extend((0..count).filter(|i| i % stride == 0 && (stride == 8 || i % (stride * 2) != 0)));
    }
    out
}

/// Files longer than this (seconds) are thumbnailed from their keyframes.
const SEEK_MIN: f64 = 150.0;

/// For a codec whose keyframes can't be copied out ([`keyframes`]): one seek and decode per
/// thumbnail rather than one pass over the whole file when the pass would take longer: a file of
/// more than 25 MB per thumbnail (a 60 GB film on an external disk is read end to end in ten
/// minutes, with the strip filling from the left all that time). A small file is quicker in one
/// pass (measured: 641 MB, 2 s against 27 s of seeking).
pub fn use_seeking(duration: f64, size_bytes: u64, count: usize) -> bool {
    duration > SEEK_MIN && size_bytes as f64 > count as f64 * 25e6
}

/// Makes (or reads from the cache) the thumbnails of `path` (probed as `info`).
/// `on_frame(index, rgba)` gets each one as it lands; return false from it to stop early (the
/// source was removed).
pub fn thumbnails(ffmpeg: &Path, path: &Path, strip: &Strip, info: &MediaInfo, on_frame: impl FnMut(usize, Vec<u8>) -> bool) -> Result<(), String> {
    thumbnails_staged(ffmpeg, path, strip, info, || {}, on_frame)
}

/// [`thumbnails`] that calls `between` once, when every 8th thumbnail is there (the timeline
/// shows pictures from end to end) and before the ones between are read. The reading waits
/// meanwhile, so it is the place for other first-open work on the same file, the waveform of
/// the view: on a slow disk the two would only slow each other down. Not called when the strip
/// is made in one pass, or comes whole from the cache.
pub fn thumbnails_staged(ffmpeg: &Path, path: &Path, strip: &Strip, info: &MediaInfo, between: impl FnOnce(), on_frame: impl FnMut(usize, Vec<u8>) -> bool) -> Result<(), String> {
    thumbnails_staged_in(Store::user(), ffmpeg, path, strip, info, between, on_frame)
}

#[cfg(test)]
fn thumbnails_in(store: Store, ffmpeg: &Path, path: &Path, strip: &Strip, info: &MediaInfo, on_frame: impl FnMut(usize, Vec<u8>) -> bool) -> Result<(), String> {
    thumbnails_staged_in(store, ffmpeg, path, strip, info, || {}, on_frame)
}

fn thumbnails_staged_in(store: Store, ffmpeg: &Path, path: &Path, strip: &Strip, info: &MediaInfo, between: impl FnOnce(), mut on_frame: impl FnMut(usize, Vec<u8>) -> bool) -> Result<(), String> {
    let entry = strip_entry(store, path, strip);
    let have = load_strip(entry.as_ref(), strip);
    if have.iter().all(Option::is_some) {
        for (i, f) in have.into_iter().flatten().enumerate() {
            if !on_frame(i, f) {
                break;
            }
        }
        return Ok(());
    }
    // The strip is what the user looks at first: nothing in the background reads this file now.
    let _urgent = hasami_core::iogate::urgent(path);
    let duration = info.duration;
    let keys = keyframes::stream_for(info);
    if duration > SEEK_MIN && (keys.is_some() || use_seeking(duration, path.metadata().map_or(0, |m| m.len()), strip.count)) {
        return thumbnails_by_seeking_staged(ffmpeg, path, strip, entry.as_ref(), have, Fetch::of(path, info), between, on_frame);
    }
    let one = strip.frame_bytes();
    let vf = format!("fps=fps=1/{}:start_time=0:round=near,{}", strip.step, thumb_filter(path, strip.w, strip.h));
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin"]);
    // Long files: decode keyframes only, or the strip takes as long as watching the film.
    if duration > SEEK_MIN {
        cmd.args(["-skip_frame", "nokey"]);
    }
    cmd.arg("-i").arg(path).args(["-map", "0:v:0", "-an", "-sn", "-dn", "-vf", &vf, "-frames:v", &strip.count.to_string(), "-f", "rawvideo", "-"]);
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| format!("ffmpeg: {e}"))?;
    let mut out = child.stdout.take().ok_or("ffmpeg: no pipe")?;
    let mut all: Vec<Option<Vec<u8>>> = Vec::with_capacity(strip.count);
    let mut buf = vec![0u8; one];
    while all.len() < strip.count && out.read_exact(&mut buf).is_ok() {
        all.push(Some(buf.clone()));
        if !on_frame(all.len() - 1, buf.clone()) {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(());
        }
    }
    let ok = child.wait().is_ok_and(|s| s.success());
    let Some(last) = all.last().cloned().flatten() else { return Err("no thumbnails (no video?)".into()) };
    // A short tail (the fps filter stops at the last frame): repeat the last picture.
    while all.len() < strip.count {
        all.push(Some(last.clone()));
        on_frame(all.len() - 1, last.clone());
    }
    // A run that failed half way is not worth keeping.
    if ok && let Some(e) = &entry {
        e.put(&pack_strip(&all));
    }
    Ok(())
}

/// One thumbnail: the keyframe before `t`, with no decoding up to the exact time. (`passthrough`
/// matters: left to itself ffmpeg drops every picture before `t`, so it decodes all the way.)
fn thumbnail_at(ffmpeg: &Path, path: &Path, t: f64, strip: &Strip) -> Option<Vec<u8>> {
    let vf = thumb_filter(path, strip.w, strip.h);
    let out = Command::new(ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-noaccurate_seek", "-ss", &format!("{t:.3}"), "-i"])
        .arg(path)
        .args(["-map", "0:v:0", "-an", "-sn", "-dn", "-frames:v", "1", "-vf", &vf, "-fps_mode", "passthrough", "-f", "rawvideo", "-"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    (out.stdout.len() == strip.frame_bytes()).then_some(out.stdout)
}

/// How the pictures of a long file are fetched.
#[derive(Clone, Copy)]
struct Fetch {
    /// Copy keyframes and decode them together; `None`: seek and decode one at a time.
    keys: Option<keyframes::Stream>,
    /// Reads at once.
    workers: usize,
    /// Filters in front of the thumbnail's, for a copied keyframe: a bare stream carries no
    /// word from the container about its colours, and tone mapping can't do without them.
    tags: &'static str,
}

impl Fetch {
    fn of(path: &Path, info: &MediaInfo) -> Fetch {
        let keys = keyframes::stream_for(info);
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
        let workers = match (keys.is_some(), hasami_core::disk::rotational(path)) {
            // Measured on a USB disk: two copies at once halve the time, more add nothing.
            (true, Some(true)) => 2,
            (true, Some(false)) => (cores / 2).clamp(2, 6),
            _ => 3,
        };
        let tags = match info.hdr.as_ref().map(|h| h.kind()) {
            Some(hasami_core::probe::HdrKind::Pq) => "setparams=color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc:range=tv,",
            Some(hasami_core::probe::HdrKind::Hlg) => "setparams=color_primaries=bt2020:color_trc=arib-std-b67:colorspace=bt2020nc:range=tv,",
            None => "",
        };
        Fetch { keys, workers, tags }
    }
}

/// Keyframes decoded together at most.
const BATCH: usize = 32;
/// After this many copied keyframes that don't decode, the file is read the plain way.
const BAD_KEYS: usize = 4;

enum Got {
    Key(Vec<u8>),
    Picture(Vec<u8>),
}

/// The pictures of the strip places in `order`, as they come: `deliver(index, rgba)` returns
/// false to stop. A place that gives nothing (past the end) is left out.
fn fetch(ffmpeg: &Path, path: &Path, strip: &Strip, order: &[usize], how: Fetch, mut deliver: impl FnMut(usize, Vec<u8>) -> bool) {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let next = AtomicUsize::new(0);
    let (stop, plain) = (AtomicBool::new(false), AtomicBool::new(false));
    let vf = thumb_filter(path, strip.w, strip.h);
    let key_vf = format!("{}{vf}", how.tags);
    let at = |i: usize| i as f64 * strip.step;
    let (tx, rx) = std::sync::mpsc::sync_channel::<(usize, Got)>(BATCH);
    std::thread::scope(|sc| {
        for _ in 0..how.workers {
            let tx = tx.clone();
            let (next, stop, plain, at, key_vf) = (&next, &stop, &plain, &at, &key_vf);
            sc.spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let Some(&i) = order.get(next.fetch_add(1, Ordering::Relaxed)) else { break };
                    let key = how.keys.filter(|_| !plain.load(Ordering::Relaxed)).and_then(|s| {
                        let k = keyframes::copy(ffmpeg, path, at(i), s)?;
                        if keyframes::joins(s, &k) {
                            return Some(Got::Key(k));
                        }
                        keyframes::decode(ffmpeg, s, key_vf, strip.frame_bytes(), &[&k]).pop().flatten().map(Got::Picture)
                    });
                    let Some(got) = key.or_else(|| thumbnail_at(ffmpeg, path, at(i), strip).map(Got::Picture)) else { continue };
                    if tx.send((i, got)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        let mut bad = 0;
        // Whatever has arrived is decoded together, while the reading goes on.
        'all: while let Ok(first) = rx.recv() {
            let mut batch = vec![first];
            batch.extend(rx.try_iter().take(BATCH - 1));
            let keys: Vec<&[u8]> = batch.iter().filter_map(|(_, g)| if let Got::Key(k) = g { Some(k.as_slice()) } else { None }).collect();
            let mut decoded = how.keys.map_or_else(Vec::new, |s| keyframes::decode(ffmpeg, s, &key_vf, strip.frame_bytes(), &keys)).into_iter();
            for (i, got) in &batch {
                let rgba = match got {
                    Got::Picture(p) => Some(p.clone()),
                    Got::Key(_) => decoded.next().flatten().or_else(|| {
                        bad += 1;
                        if bad == BAD_KEYS {
                            hasami_core::log::info("copied keyframes don't decode here: seeking instead");
                            plain.store(true, Ordering::Relaxed);
                        }
                        thumbnail_at(ffmpeg, path, at(*i), strip)
                    }),
                };
                if let Some(p) = rgba
                    && !deliver(*i, p)
                {
                    stop.store(true, Ordering::Relaxed);
                    break 'all;
                }
            }
        }
        // Readers waiting for room give up.
        drop(rx);
    });
}

/// A long strip is written to the cache every this many new thumbnails, so closing Hasami half
/// way through a film keeps what was read.
const SAVE_EVERY: usize = 40;

/// The thumbnails of a long file, one place at a time in the file, coarse to fine; those in
/// `have` (from the cache) come first and are not read again. A place that gives nothing (past
/// the end) repeats the picture before it.
#[cfg(test)]
fn thumbnails_by_seeking(ffmpeg: &Path, path: &Path, strip: &Strip, entry: Option<&Entry>, frames: Vec<Option<Vec<u8>>>, how: Fetch, on_frame: impl FnMut(usize, Vec<u8>) -> bool) -> Result<(), String> {
    thumbnails_by_seeking_staged(ffmpeg, path, strip, entry, frames, how, || {}, on_frame)
}

#[allow(clippy::too_many_arguments)]
fn thumbnails_by_seeking_staged(ffmpeg: &Path, path: &Path, strip: &Strip, entry: Option<&Entry>, mut frames: Vec<Option<Vec<u8>>>, how: Fetch, between: impl FnOnce(), mut on_frame: impl FnMut(usize, Vec<u8>) -> bool) -> Result<(), String> {
    for (i, f) in frames.iter().enumerate() {
        if let Some(f) = f
            && !on_frame(i, f.clone())
        {
            return Ok(());
        }
    }
    let order: Vec<usize> = coarse_to_fine(strip.count).into_iter().filter(|i| frames[*i].is_none()).collect();
    let (mut stopped, mut new) = (false, 0usize);
    // The coarse pass is the places `coarse_to_fine` puts first (every 8th).
    let mut coarse_left = order.iter().take_while(|i| **i % 8 == 0).count();
    let mut between = Some(between);
    if coarse_left == 0
        && let Some(f) = between.take()
    {
        f();
    }
    fetch(ffmpeg, path, strip, &order, how, |i, rgba| {
        frames[i] = Some(rgba.clone());
        stopped = !on_frame(i, rgba);
        if i % 8 == 0 && coarse_left > 0 {
            coarse_left -= 1;
            if coarse_left == 0 && !stopped {
                // Saved first: the stage in between may be long, and the app closed during it.
                if let Some(e) = entry {
                    e.put(&pack_strip(&frames));
                }
                if let Some(f) = between.take() {
                    f();
                }
            }
        }
        new += 1;
        if new >= SAVE_EVERY || stopped {
            new = 0;
            if let Some(e) = entry {
                e.put(&pack_strip(&frames));
            }
        }
        !stopped
    });
    if stopped {
        return Ok(());
    }
    let missing = frames.iter().filter(|f| f.is_none()).count();
    if missing == frames.len() {
        return Err("no thumbnails (no video?)".into());
    }
    // A few gaps are the end of the file: filled and kept as they are. Many (a disk that went
    // away) are read again next time.
    let keep_gaps = missing > (strip.count / 20).max(2);
    if keep_gaps && let Some(e) = entry {
        e.put(&pack_strip(&frames));
    }
    // Gaps take the picture before (or, at the start, the first one there is).
    let mut last = frames.iter().flatten().next().cloned();
    for (i, f) in frames.iter_mut().enumerate() {
        match f {
            Some(p) => last = Some(p.clone()),
            None => {
                *f = last.clone();
                if let Some(p) = f.clone() {
                    on_frame(i, p);
                }
            }
        }
    }
    if !keep_gaps && let Some(e) = entry {
        e.put(&pack_strip(&frames));
    }
    Ok(())
}

/// Seconds of sound one waveform piece covers. A video's sound can't be read without reading
/// its picture too (they are woven together in the file: 20 s of a 4K remux is 230 MB), so the
/// first piece is what the user waits for, and it is kept short: 60 s is about 700 MB there, not
/// the 2 GB of 180 s.
const WAVE_PIECE: f64 = 60.0;

/// The peaks of `bytes` of 16-bit mono samples, [`WAVE_RATE`] per second.
fn peaks_of(samples: &[u8], out: &mut Vec<u8>) {
    let per = (SAMPLE_RATE as f64 / WAVE_RATE) as usize;
    for bucket in samples[..samples.len() / (per * 2) * (per * 2)].chunks_exact(per * 2) {
        let peak = bucket.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b).unsigned_abs()).max().unwrap_or(0);
        // A square root lifts quiet passages so speech reads as speech, not as a flat line.
        out.push(((peak as f32 / 32768.0).sqrt() * 255.0).min(255.0) as u8);
    }
}

/// The audio of `[from, from + len)` of `path` as peaks; `None` when ffmpeg failed.
fn wave_piece(ffmpeg: &Path, path: &Path, from: f64, len: Option<f64>) -> Option<Vec<u8>> {
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin"]);
    if from > 0.0 {
        cmd.args(["-ss", &format!("{from:.3}")]);
    }
    if let Some(l) = len {
        cmd.args(["-t", &format!("{l:.3}")]);
    }
    cmd.arg("-i").arg(path).args(["-map", "0:a:0?", "-vn", "-sn", "-dn", "-ac", "1", "-ar", &SAMPLE_RATE.to_string(), "-f", "s16le", "-"]);
    let out = cmd.stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    out.status.success().then(|| {
        let mut peaks = Vec::with_capacity(out.stdout.len() / 160);
        peaks_of(&out.stdout, &mut peaks);
        peaks
    })
}

/// The order the pieces of a `duration`-second file are read in: the ones that hold the visible
/// range (`view`) first, middle outward, then the rest from the start. Pieces are
/// [`WAVE_PIECE`] seconds; the bool says whether the piece is in view.
pub fn wave_order(duration: f64, view: (f64, f64)) -> Vec<(usize, bool)> {
    let n = (duration / WAVE_PIECE).ceil().max(1.0) as usize;
    let seen = |k: usize| (k as f64 + 1.0) * WAVE_PIECE > view.0 && (k as f64) * WAVE_PIECE < view.1;
    let mid = (view.0 + view.1) / 2.0;
    let mut vis: Vec<usize> = (0..n).filter(|k| seen(*k)).collect();
    vis.sort_by(|a, b| (((*a as f64 + 0.5) * WAVE_PIECE) - mid).abs().total_cmp(&(((*b as f64 + 0.5) * WAVE_PIECE) - mid).abs()));
    // A view of the whole file is not "visible work": only the first few pieces are urgent.
    vis.truncate(3);
    let mut order: Vec<(usize, bool)> = vis.iter().map(|k| (*k, true)).collect();
    order.extend((0..n).filter(|k| !vis.contains(k)).map(|k| (k, false)));
    order
}

fn wave_entry(store: Store, path: &Path, whole: bool) -> Option<Entry> {
    let layout = if whole { "whole".to_string() } else { format!("pieces{WAVE_PIECE}") };
    Entry::new(store, path, "wave", format!("v{VERSION} rate{WAVE_RATE} sr{SAMPLE_RATE} {layout}"))
}

/// A waveform read in pieces, whole or not: which pieces are there, and the peaks of the file.
struct Pieces {
    got: Vec<bool>,
    peaks: Vec<u8>,
}

impl Pieces {
    fn empty(duration: f64) -> Pieces {
        Pieces { got: vec![false; (duration / WAVE_PIECE).ceil().max(1.0) as usize], peaks: vec![0u8; (duration * WAVE_RATE).ceil() as usize] }
    }

    fn load(entry: Option<&Entry>, duration: f64) -> Pieces {
        let mut p = Pieces::empty(duration);
        if let Some(b) = entry.and_then(Entry::get)
            && b.len() == p.got.len() + p.peaks.len()
        {
            let (flags, peaks) = b.split_at(p.got.len());
            p.got = flags.iter().map(|f| *f != 0).collect();
            p.peaks = peaks.to_vec();
        }
        p
    }

    fn pack(&self) -> Vec<u8> {
        self.got.iter().map(|g| u8::from(*g)).chain(self.peaks.iter().copied()).collect()
    }

    /// The runs of peaks that are there: `(first peak, peaks)`.
    fn runs(&self) -> Vec<(usize, &[u8])> {
        let per = (WAVE_PIECE * WAVE_RATE) as usize;
        let mut out = Vec::new();
        let mut k = 0;
        while k < self.got.len() {
            if !self.got[k] {
                k += 1;
                continue;
            }
            let first = k;
            while k < self.got.len() && self.got[k] {
                k += 1;
            }
            let (a, b) = ((first * per).min(self.peaks.len()), (k * per).min(self.peaks.len()));
            out.push((a, &self.peaks[a..b]));
        }
        out
    }
}

/// A waveform from the cache: the peaks the whole file has, the stretches that are there as
/// `(first peak, peaks)`, and whether that is all of it.
pub struct CachedWave {
    pub total: usize,
    pub runs: Vec<(usize, Vec<u8>)>,
    pub whole: bool,
}

/// What the cache holds of the waveform of `path`. Reads nothing of the file itself.
pub fn cached_wave(path: &Path, duration: f64) -> CachedWave {
    cached_wave_in(Store::user(), path, duration)
}

fn cached_wave_in(store: Store, path: &Path, duration: f64) -> CachedWave {
    if let Some(w) = wave_entry(store.clone(), path, true).and_then(|e| e.get()) {
        return CachedWave { total: w.len(), runs: vec![(0, w)], whole: true };
    }
    if duration <= 0.0 {
        return CachedWave { total: 0, runs: Vec::new(), whole: false };
    }
    let p = Pieces::load(wave_entry(store, path, false).as_ref(), duration);
    CachedWave { total: p.peaks.len(), runs: p.runs().into_iter().map(|(a, r)| (a, r.to_vec())).collect(), whole: p.got.iter().all(|g| *g) }
}

/// Audio peaks of `path`, 0–255, [`WAVE_RATE`] per second (cached). Empty when it has no audio.
/// Everything at once, in one pass: for a file of unknown length.
pub fn waveform(ffmpeg: &Path, path: &Path) -> Result<Vec<u8>, String> {
    waveform_in(Store::user(), ffmpeg, path)
}

fn waveform_in(store: Store, ffmpeg: &Path, path: &Path) -> Result<Vec<u8>, String> {
    let entry = wave_entry(store, path, true);
    if let Some(w) = entry.as_ref().and_then(Entry::get) {
        return Ok(w);
    }
    let peaks = wave_piece(ffmpeg, path, 0.0, None).ok_or("ffmpeg: no audio")?;
    if let Some(e) = &entry {
        e.put(&peaks);
    }
    Ok(peaks)
}

/// The waveform of a `duration`-second file in pieces, as they are read: `on_piece(start peak,
/// peaks)` gets each (return false to stop). What the cache holds comes first. The missing
/// pieces in `view` come next and count as urgent work on the file; the others wait while
/// anything urgent reads it ([`hasami_core::iogate`]) and stop when `cancel` is set. Cached as
/// it grows. Returns the number of peaks the whole file has.
pub fn waveform_pieces(ffmpeg: &Path, path: &Path, duration: f64, view: (f64, f64), cancel: &std::sync::atomic::AtomicBool, on_piece: impl FnMut(usize, &[u8]) -> bool) -> Result<usize, String> {
    waveform_pieces_in(Store::user(), ffmpeg, path, duration, view, false, cancel, on_piece)
}

/// Only the part of [`waveform_pieces`] that is urgent: the pieces in `view`, and what the cache
/// holds. For the first open, while the rest of the file is not yet read.
pub fn waveform_view(ffmpeg: &Path, path: &Path, duration: f64, view: (f64, f64), cancel: &std::sync::atomic::AtomicBool, on_piece: impl FnMut(usize, &[u8]) -> bool) -> Result<usize, String> {
    waveform_pieces_in(Store::user(), ffmpeg, path, duration, view, true, cancel, on_piece)
}

#[allow(clippy::too_many_arguments)]
fn waveform_pieces_in(store: Store, ffmpeg: &Path, path: &Path, duration: f64, view: (f64, f64), view_only: bool, cancel: &std::sync::atomic::AtomicBool, mut on_piece: impl FnMut(usize, &[u8]) -> bool) -> Result<usize, String> {
    if let Some(w) = wave_entry(store.clone(), path, true).and_then(|e| e.get()) {
        on_piece(0, &w);
        return Ok(w.len());
    }
    if duration <= 0.0 {
        let w = waveform_in(store, ffmpeg, path)?;
        on_piece(0, &w);
        return Ok(w.len());
    }
    let entry = wave_entry(store, path, false);
    let mut all = Pieces::load(entry.as_ref(), duration);
    let per_piece = (WAVE_PIECE * WAVE_RATE) as usize;
    let total = all.peaks.len();
    for (start, run) in all.runs() {
        if !on_piece(start, run) {
            return Ok(total);
        }
    }
    for (k, in_view) in wave_order(duration, view) {
        if view_only && !in_view {
            break;
        }
        if all.got[k] {
            continue;
        }
        let _urgent = in_view.then(|| hasami_core::iogate::urgent(path));
        if !in_view && !hasami_core::iogate::wait_background(path, cancel) {
            return Ok(total);
        }
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Ok(total);
        }
        let from = k as f64 * WAVE_PIECE;
        let len = WAVE_PIECE.min(duration - from);
        // No audio, or a stretch ffmpeg can't read: the piece stays silent, and is tried again
        // next time.
        let Some(mut peaks) = wave_piece(ffmpeg, path, from, Some(len)) else { continue };
        peaks.truncate(per_piece.min(total.saturating_sub(k * per_piece)));
        let start = k * per_piece;
        all.peaks[start..start + peaks.len()].copy_from_slice(&peaks);
        all.got[k] = true;
        if let Some(e) = &entry {
            e.put(&all.pack());
        }
        if !on_piece(start, &peaks) {
            return Ok(total);
        }
    }
    Ok(total)
}

/// The Library's picture of a video: [`still`], cached.
pub fn poster(ffmpeg: &Path, path: &Path, at: f64, w: u32, h: u32) -> Result<Vec<u8>, String> {
    let entry = Entry::new(Store::user(), path, "poster", format!("v{VERSION} {w}x{h} at{} {}", (at * 1000.0) as u64, thumb_filter(path, w, h)));
    if let Some(b) = entry.as_ref().and_then(Entry::get).filter(|b| b.len() == (w * h * 4) as usize) {
        return Ok(b);
    }
    let rgba = still(ffmpeg, &path.to_string_lossy(), at, w, h)?;
    if let Some(e) = &entry {
        e.put(&rgba);
    }
    Ok(rgba)
}

/// One picture from a file or an http(s) URL (a download's thumbnail), scaled and cropped to
/// fill exactly `w × h`, as RGBA.
pub fn still(ffmpeg: &Path, input: &str, at: f64, w: u32, h: u32) -> Result<Vec<u8>, String> {
    // HDR sources (known by path) are tone-mapped: shown as they are they look black and grey.
    let tone = hasami_core::analyse::hdr_of(Path::new(input)).map_or(String::new(), |h| format!("{},", hasami_core::analyse::tonemap_filter(h)));
    let vf = format!("scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h},{tone}format=rgba");
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin"]);
    if at > 0.0 {
        cmd.args(["-ss", &format!("{at:.3}")]);
    }
    let out = cmd.args(["-i", input, "-vf", &vf, "-frames:v", "1", "-f", "rawvideo", "-"]).stdin(Stdio::null()).output().map_err(|e| format!("ffmpeg: {e}"))?;
    if !out.status.success() || out.stdout.len() != (w * h * 4) as usize {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(out.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_sizes() {
        let s = Strip::for_video(60.0, 1920, 1080);
        assert_eq!((s.w, s.h, s.step, s.count), (128, 72, 0.25, 240));
        let s = Strip::for_video(3600.0, 1920, 1080);
        assert_eq!((s.step, s.count), (15.0, 240));
        let s = Strip::for_video(10.0, 1080, 1920);
        assert_eq!((s.w, s.count), (40, 40));
        assert_eq!(s.index_at(9.99), 39);
        assert_eq!(s.index_at(0.3), 1);
        let s = Strip::for_video(0.0, 0, 0);
        assert_eq!(s.count, 1);
    }

    #[test]
    fn long_files_get_the_whole_strip_early_and_the_visible_waveform_first() {
        let o = coarse_to_fine(20);
        assert_eq!(&o[..3], &[0, 8, 16]);
        assert_eq!(&o[3..6], &[4, 12, 2]);
        let mut sorted = o.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..20).collect::<Vec<_>>());
        assert!(coarse_to_fine(0).is_empty() && coarse_to_fine(1) == vec![0]);
        // 2 h: 120 pieces of 60 s. The view 3600–3700 s holds pieces 60 and 61; they go first,
        // urgent, the nearer to the middle first.
        let w = wave_order(7200.0, (3600.0, 3700.0));
        assert_eq!(w.len(), 120);
        assert_eq!((w[0], w[1]), ((60, true), (61, true)));
        assert_eq!((w[2], w[3]), ((0, false), (1, false)));
        assert!(w[2..].iter().all(|(_, urgent)| !urgent));
        // The whole file in view: only three pieces are urgent, around the middle.
        let w = wave_order(7200.0, (0.0, 7200.0));
        assert_eq!(w.iter().filter(|(_, u)| *u).count(), 3);
        // A short file is one piece.
        assert_eq!(wave_order(30.0, (0.0, 30.0)), vec![(0, true)]);
    }

    fn ff(args: &[String]) -> bool {
        Command::new("ffmpeg").args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"]).args(args).stdin(Stdio::null()).status().is_ok_and(|s| s.success())
    }

    /// One scratch cache for the tests below (each uses files of its own, so they don't meet).
    fn scratch_cache() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let cache = std::env::temp_dir().join(format!("hasami-thumbs-cache-{}", std::process::id()));
            // SAFETY: set once, before any test of this module reads it.
            unsafe { std::env::set_var("XDG_CACHE_HOME", &cache) };
        });
    }

    fn strs(a: &[&str]) -> Vec<String> {
        a.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn waveform_in_pieces_equals_one_pass_and_the_visible_piece_comes_first() {
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("hasami-wavep-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("tone.mka");
        // 500 s: nine pieces; the tone's loudness changes every 7 s.
        let src = "aevalsrc=0.8*sin(2*PI*440*t)*(0.1+0.9*lt(mod(t\\,14)\\,7)):s=16000:d=500";
        assert!(ff(&strs(&["-f", "lavfi", "-i", src, "-c:a", "flac", file.to_str().unwrap()])));
        scratch_cache();
        let one = waveform(Path::new("ffmpeg"), &file).unwrap();
        // The same sound under another name has its own cache entry, so it is read in pieces.
        let file2 = dir.join("tone2.mka");
        std::fs::copy(&file, &file2).unwrap();
        let file = file2;
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let mut order = Vec::new();
        let mut whole = vec![0u8; one.len()];
        let n = waveform_pieces(Path::new("ffmpeg"), &file, 500.0, (400.0, 450.0), &cancel, |start, p| {
            order.push(start);
            whole[start..start + p.len()].copy_from_slice(p);
            true
        })
        .unwrap();
        // The two pieces with 400–450 s (from 360 s and 420 s) first, the nearer to the middle
        // of the view before the other, then the rest from the start.
        assert_eq!(order, vec![42_000, 36_000, 0, 6_000, 12_000, 18_000, 24_000, 30_000, 48_000]);
        assert_eq!(n, one.len());
        let diff = whole.iter().zip(&one).filter(|(a, b)| a.abs_diff(**b) > 8).count();
        assert!(diff < whole.len() / 200, "{diff} of {} peaks differ", whole.len());
        // Complete, so cached: the next call is one piece.
        let mut calls = 0;
        waveform_pieces(Path::new("ffmpeg"), &file, 500.0, (0.0, 10.0), &cancel, |_, _| {
            calls += 1;
            true
        })
        .unwrap();
        assert_eq!(calls, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_seen_before_shows_without_being_read() {
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            return;
        }
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("hasami-again-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("film.mkv");
        assert!(ff(&strs(&["-f", "lavfi", "-i", "testsrc=size=160x90:rate=10:duration=400", "-f", "lavfi", "-i", "sine=f=440:r=8000:d=400", "-shortest", "-c:v", "libx264", "-preset", "ultrafast", "-g", "50", "-pix_fmt", "yuv420p", "-c:a", "flac", file.to_str().unwrap()])));
        let store = Store::at(dir.join("cache"), 200 << 20);
        let strip = Strip::for_video(400.0, 160, 90);
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let ffmpeg = Path::new("ffmpeg");
        // Stopped half way through, on the seeking path: what was made is kept.
        let mut n = 0;
        let entry = strip_entry(store.clone(), &file, &strip).unwrap();
        let info = MediaInfo { duration: 400.0, vcodec: "h264".into(), ..Default::default() };
        let how = Fetch::of(&file, &info);
        thumbnails_by_seeking(ffmpeg, &file, &strip, Some(&entry), vec![None; strip.count], how, |_, _| {
            n += 1;
            n < 50
        })
        .unwrap();
        let kept = load_strip(Some(&entry), &strip).iter().flatten().count();
        assert!(kept >= 50 && kept < strip.count, "{kept}");
        // And the first waveform piece only.
        waveform_pieces_in(store.clone(), ffmpeg, &file, 400.0, (0.0, 10.0), false, &cancel, |_, _| false).unwrap();
        let w = cached_wave_in(store.clone(), &file, 400.0);
        assert!(!w.whole && w.runs.len() == 1 && w.runs[0].1.len() == 6_000, "{:?}", w.runs.len());
        // The rest is made.
        let mut got = vec![false; strip.count];
        thumbnails_in(store.clone(), ffmpeg, &file, &strip, &info, |i, _| {
            got[i] = true;
            true
        })
        .unwrap();
        assert!(got.iter().all(|g| *g));
        waveform_pieces_in(store.clone(), ffmpeg, &file, 400.0, (0.0, 10.0), false, &cancel, |_, _| true).unwrap();
        // Again, with a file nobody may read and no ffmpeg: everything comes from the cache.
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        let gone = Path::new("/nonexistent/ffmpeg");
        let mut again = 0;
        thumbnails_in(store.clone(), gone, &file, &strip, &info, |_, _| {
            again += 1;
            true
        })
        .unwrap();
        assert_eq!(again, strip.count);
        let mut peaks = 0;
        let total = waveform_pieces_in(store.clone(), gone, &file, 400.0, (0.0, 10.0), false, &cancel, |_, p| {
            peaks += p.len();
            true
        })
        .unwrap();
        assert_eq!((peaks, total), (40_000, 40_000));
        assert!(cached_wave_in(store.clone(), &file, 400.0).whole);
        // The file changed: nothing cached for it.
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::File::options().write(true).open(&file).unwrap().set_modified(std::time::SystemTime::UNIX_EPOCH).unwrap();
        assert!(thumbnails_in(store.clone(), gone, &file, &strip, &info, |_, _| true).is_err());
        assert!(cached_wave_in(store, &file, 400.0).runs.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn long_files_are_seeked_and_hdr_thumbnails_are_tone_mapped() {
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("hasami-thumbl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        scratch_cache();
        // 200 s (the seeking path), one shot, keyframe every 5 s.
        let file = dir.join("long.mp4");
        assert!(ff(&strs(&["-f", "lavfi", "-i", "testsrc=size=160x90:rate=10:duration=200", "-c:v", "libx264", "-preset", "ultrafast", "-g", "50", "-pix_fmt", "yuv420p", file.to_str().unwrap()])));
        let strip = Strip::for_video(200.0, 160, 90);
        let mut seen = Vec::new();
        assert!(!use_seeking(200.0, 5_000_000, strip.count), "a small file is read in one pass");
        assert!(use_seeking(7200.0, 60_000_000_000, 240) && !use_seeking(100.0, 60_000_000_000, 240));
        let nothing = vec![None; strip.count];
        let plain = Fetch { keys: None, workers: 3, tags: "" };
        thumbnails_by_seeking(Path::new("ffmpeg"), &file, &strip, None, nothing, plain, |i, rgba| {
            assert_eq!(rgba.len(), strip.frame_bytes());
            seen.push(i);
            true
        })
        .unwrap();
        assert_eq!(seen.len(), strip.count);
        // Three at a time, so the order of the first three varies: all are on the coarse grid.
        assert!(seen[..3].iter().all(|i| i % 8 == 0), "coarse first: {seen:?}");
        // PQ HDR (SDR pictures graded to PQ): dim as it is, back to SDR brightness when mapped.
        let pq = dir.join("pq.mkv");
        let fc = "testsrc2=size=320x180:rate=10:duration=4,format=yuv420p,zscale=tin=bt709:pin=bt709:min=bt709:rin=tv:t=smpte2084:p=bt2020:m=bt2020nc:npl=100,format=yuv420p10le";
        if !ff(&strs(&["-f", "lavfi", "-i", fc, "-c:v", "libx265", "-preset", "ultrafast", "-pix_fmt", "yuv420p10le", "-color_primaries", "bt2020", "-color_trc", "smpte2084", "-colorspace", "bt2020nc", "-x265-params", "log-level=error", pq.to_str().unwrap()])) {
            return;
        }
        // Contrast (the spread of the grey levels): PQ pictures shown as they are look flat.
        let spread = |path: &Path| {
            let strip = Strip::for_video(4.0, 320, 180);
            let mut v: Vec<f64> = Vec::new();
            let info = MediaInfo { duration: 4.0, ..Default::default() };
            thumbnails(Path::new("ffmpeg"), path, &strip, &info, |_, rgba| {
                v.extend(rgba.as_chunks::<4>().0.iter().map(|p| (p[0] as f64 + p[1] as f64 + p[2] as f64) / 3.0));
                true
            })
            .unwrap();
            let m = v.iter().sum::<f64>() / v.len() as f64;
            (v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / v.len() as f64).sqrt()
        };
        hasami_core::analyse::set_hdr(&pq, None);
        let flat = spread(&pq);
        let pq2 = dir.join("pq2.mkv");
        std::fs::copy(&pq, &pq2).unwrap();
        hasami_core::analyse::set_hdr(&pq2, Some(hasami_core::probe::HdrKind::Pq));
        let mapped = spread(&pq2);
        hasami_core::analyse::set_hdr(&pq2, None);
        assert!(mapped > flat * 1.2, "grey spread {flat:.1} as it is, {mapped:.1} tone-mapped");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn copied_keyframes_give_the_same_pictures_as_seeking() {
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("hasami-keys-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ffmpeg = Path::new("ffmpeg");
        // A moving pattern with a keyframe every 2 s, B-frames and an open GOP where the codec
        // has them. Encoders this ffmpeg lacks are left out.
        let kinds: [(&str, &str, &[&str]); 5] = [
            ("h264", "a.mkv", &["-c:v", "libx264", "-preset", "veryfast", "-g", "20", "-bf", "3"]),
            ("h264", "b.mp4", &["-c:v", "libx264", "-preset", "veryfast", "-g", "20", "-bf", "3", "-x264-params", "open-gop=1"]),
            ("hevc", "c.mkv", &["-c:v", "libx265", "-preset", "ultrafast", "-x265-params", "log-level=error:keyint=20:min-keyint=20:open-gop=1"]),
            ("vp9", "d.webm", &["-c:v", "libvpx-vp9", "-deadline", "realtime", "-cpu-used", "8", "-g", "20"]),
            ("av1", "e.mkv", &["-c:v", "libsvtav1", "-preset", "12", "-g", "20", "-svtav1-params", "log-level=0"]),
        ];
        let mut tried = 0;
        for (codec, name, enc) in kinds {
            let file = dir.join(name);
            let mut args = strs(&["-f", "lavfi", "-i", "testsrc2=size=320x180:rate=10:duration=40", "-pix_fmt", "yuv420p"]);
            args.extend(strs(enc));
            args.push(file.to_string_lossy().into_owned());
            if !ff(&args) {
                continue;
            }
            tried += 1;
            let strip = Strip::for_video(40.0, 320, 180);
            let info = MediaInfo { duration: 40.0, vcodec: codec.into(), ..Default::default() };
            let stream = keyframes::stream_for(&info).unwrap();
            let places: Vec<usize> = vec![0, 13, 41, 77, 120, 155];
            let keys: Vec<Vec<u8>> = places.iter().map(|i| keyframes::copy(ffmpeg, &file, *i as f64 * strip.step, stream).unwrap_or_else(|| panic!("{name}: no keyframe at {i}"))).collect();
            let borrowed: Vec<&[u8]> = keys.iter().map(Vec::as_slice).collect();
            // Joined where the strip builder would join them, one by one otherwise.
            let vf = thumb_filter(&file, strip.w, strip.h);
            let got: Vec<Option<Vec<u8>>> = if borrowed.iter().all(|k| keyframes::joins(stream, k)) {
                // Together, in one go: not by way of the one-at-a-time fallback.
                keyframes::decode_joined(ffmpeg, stream, &vf, strip.frame_bytes(), &borrowed).unwrap_or_else(|| panic!("{name}: keyframes that join gave the wrong number of pictures")).into_iter().map(Some).collect()
            } else {
                borrowed.iter().map(|k| keyframes::decode(ffmpeg, stream, &vf, strip.frame_bytes(), &[k]).pop().flatten()).collect()
            };
            let mut pictures = Vec::new();
            for (i, p) in places.iter().zip(got) {
                let p = p.unwrap_or_else(|| panic!("{name}: keyframe {i} not decoded"));
                let want = thumbnail_at(ffmpeg, &file, *i as f64 * strip.step, &strip).unwrap();
                let diff = crate::frames::mean_abs_diff(&p, &want);
                assert!(diff < 3.0, "{name} at {i}: {diff}");
                pictures.push(p);
            }
            assert!(crate::frames::mean_abs_diff(&pictures[0], &pictures[5]) > 3.0, "{name}: the places differ");
            // The whole strip through the builder: every place gets its own picture.
            let mut all = vec![Vec::new(); strip.count];
            // `between` comes once, after the coarse pass (every 8th place) and before the rest.
            let (seen, at_between, calls) = (std::cell::Cell::new(0usize), std::cell::Cell::new(0usize), std::cell::Cell::new(0usize));
            thumbnails_by_seeking_staged(
                ffmpeg,
                &file,
                &strip,
                None,
                vec![None; strip.count],
                Fetch { keys: Some(stream), workers: 4, tags: "" },
                || {
                    at_between.set(seen.get());
                    calls.set(calls.get() + 1);
                },
                |i, p| {
                    all[i] = p;
                    // Readers run ahead: a few later pictures may come before `between`.
                    seen.set(seen.get() + usize::from(i % 8 == 0));
                    true
                },
            )
            .unwrap();
            assert_eq!((calls.get(), at_between.get()), (1, strip.count.div_ceil(8)), "{name}");
            for i in (0..strip.count).step_by(7) {
                let want = thumbnail_at(ffmpeg, &file, i as f64 * strip.step, &strip).unwrap();
                let diff = crate::frames::mean_abs_diff(&all[i], &want);
                assert!(diff < 3.0, "{name} strip at {i}: {diff}");
            }
            // A read that can't be decoded doesn't shift the others.
            let mixed = keyframes::decode(ffmpeg, stream, &vf, strip.frame_bytes(), &[&keys[0], b"not a picture at all, not even close to one....", &keys[0]]);
            assert!(mixed[0].is_some() && mixed[1].is_none() && mixed[2].is_some(), "{name}");
        }
        assert!(tried > 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
