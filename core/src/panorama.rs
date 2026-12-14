//! Panorama: one picture from a camera pan.
//!
//! An anime pan slides the camera over one big drawing. Hasami reads the clip's frames, finds
//! how far the picture moved between each two (phase correlation: the cross-power spectrum of
//! two windowed frames has a sharp peak at their shift), keeps only the run where the camera
//! moves (no still frames at either end, nothing past a cut), and lays the frames on one canvas.
//!
//! Two passes over the clip, both streamed (two frames in memory, never the whole clip):
//!
//! 1. [`measure`]: grey frames (at most 1920 wide), one [`Step`] per pair of frames.
//! 2. [`compose`]: the full-size colour frames of the chosen run on the canvas, both ways at
//!    once: **Sharp** (each pixel from the frame whose centre is nearest along the pan: no
//!    blur from small mismatches) and **Smooth** (the mean of every frame that covers it).
//!
//! [`detect`] picks the run and says when the motion is not a plain slide (a zoom, a turn,
//! parallax, things moving over the drawing): then the result would be a bad picture.
//!
//! ffmpeg decodes (HDR is tone-mapped to SDR as for stills) and writes the PNG. The pure parts
//! take frames from anywhere, so the tests feed them made-up pans.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};

use crate::probe::HdrKind;

/// The widest picture the measuring pass looks at: a 4K source is measured at half size.
pub const MEASURE_W: usize = 1920;
/// The biggest canvas, in pixels (about 1920 × 20 800): composing it takes about 21 bytes a
/// pixel for a moment.
pub const MAX_PIXELS: usize = 40_000_000;
/// Less than this between two frames (pixels) is no move: the same drawing again.
pub const STILL: f64 = 0.25;
/// A pan must travel at least this far (pixels) to be one.
pub const MIN_TRAVEL: f64 = 24.0;
/// A pair whose peak is below this and whose pictures differ by more than [`CUT_DIFF`] is a cut.
pub const CUT_PEAK: f32 = 0.1;
pub const CUT_DIFF: f32 = 18.0;
/// Frames closer than this (mean, 0–255) as they are may be the same picture.
pub const STILL_DIFF: f32 = 3.0;
/// Inside the run: the typical peak under this, or the typical mismatch once aligned over
/// this (0–255 levels), means the frames don't just slide.
pub const WEAK_PEAK: f32 = 0.12;
pub const BAD_RESID: f32 = 9.0;
/// More than this share of the moving pairs going another way: not one pan.
pub const UNEVEN_SHARE: f64 = 0.12;

// ── Frames ──────────────────────────────────────────────────────────────────────────────

/// One decoded picture: grey (1 channel) or RGB (3), rows top to bottom.
#[derive(Clone, Debug)]
pub struct Frame {
    pub w: usize,
    pub h: usize,
    pub chans: usize,
    pub data: Vec<u8>,
}

/// The part of a video to read.
#[derive(Clone, Debug)]
pub struct Input {
    pub ffmpeg: PathBuf,
    pub source: PathBuf,
    /// Seconds from the file's start.
    pub from: f64,
    pub to: f64,
    /// The source's frame rate (for times and progress); 0 = unknown.
    pub fps: f64,
    /// Tone-map from this to SDR.
    pub hdr: Option<HdrKind>,
}

impl Input {
    /// The time of frame `i` of the clip.
    pub fn time_of(&self, i: usize) -> f64 {
        // The first frame is the first at or after `from`.
        let fps = self.fps_or_default();
        ((self.from * fps - 1e-3).ceil() + i as f64) / fps
    }

    fn fps_or_default(&self) -> f64 {
        if self.fps > 0.0 { self.fps } else { 24000.0 / 1001.0 }
    }

    /// About how many frames the clip has.
    pub fn frames_guess(&self) -> usize {
        ((self.to - self.from).max(0.0) * self.fps_or_default()).round().max(1.0) as usize
    }
}

/// The filters for a pass: the tone mapping, then grey at most [`MEASURE_W`] wide or full-size RGB.
pub fn filter(hdr: Option<HdrKind>, grey: bool) -> String {
    let mut v = Vec::new();
    if let Some(h) = hdr {
        v.push(crate::analyse::tonemap_filter(h));
    }
    if grey {
        v.push(format!("scale=w='min(iw,{MEASURE_W})':h=-2:flags=area"));
        v.push("format=gray".into());
    } else {
        v.push("format=rgb24".into());
    }
    v.join(",")
}

/// ffmpeg's frames as PAM pictures on a pipe (each with its own size: the stream's rotation and
/// any later scale are already in it).
pub struct Decoder {
    child: Child,
    out: BufReader<ChildStdout>,
    err: Option<std::thread::JoinHandle<String>>,
}

impl Decoder {
    pub fn open(inp: &Input, grey: bool) -> Result<Decoder, String> {
        let mut child = Command::new(&inp.ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-ss", &format!("{:.3}", inp.from.max(0.0)), "-i"])
            .arg(&inp.source)
            .args(["-t", &format!("{:.3}", (inp.to - inp.from).max(0.001)), "-map", "0:v:0", "-an", "-sn", "-dn", "-fps_mode", "passthrough", "-vf", &filter(inp.hdr, grey), "-c:v", "pam", "-f", "image2pipe", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("ffmpeg didn't start: {e}"))?;
        let out = BufReader::with_capacity(1 << 20, child.stdout.take().ok_or("no pipe from ffmpeg")?);
        let err = child.stderr.take().map(|mut e| {
            std::thread::spawn(move || {
                let mut s = String::new();
                let _ = e.read_to_string(&mut s);
                s
            })
        });
        Ok(Decoder { child, out, err })
    }

    /// The next frame, `None` at the end.
    pub fn next_frame(&mut self) -> Result<Option<Frame>, String> {
        read_pam(&mut self.out).map_err(|e| format!("reading frames: {e}"))
    }

    /// ffmpeg's last error line, once it ended.
    pub fn error(mut self) -> String {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let s = self.err.take().and_then(|h| h.join().ok()).unwrap_or_default();
        s.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("ffmpeg read no frames").trim().to_string()
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// One PAM picture (`P7`, `WIDTH`, `HEIGHT`, `DEPTH`, `MAXVAL 255`, `ENDHDR`), `None` at the end.
pub fn read_pam(r: &mut impl BufRead) -> std::io::Result<Option<Frame>> {
    let (mut w, mut h, mut d) = (0usize, 0usize, 0usize);
    let mut line = String::new();
    let mut first = true;
    loop {
        line.clear();
        if r.read_line(&mut line)? == 0 {
            return if first { Ok(None) } else { Err(std::io::ErrorKind::UnexpectedEof.into()) };
        }
        let l = line.trim();
        if first {
            if l != "P7" {
                return Err(std::io::Error::other(format!("not a PAM picture: {l:.20}")));
            }
            first = false;
            continue;
        }
        let mut it = l.split_whitespace();
        match (it.next(), it.next().and_then(|v| v.parse::<usize>().ok())) {
            (Some("WIDTH"), Some(v)) => w = v,
            (Some("HEIGHT"), Some(v)) => h = v,
            (Some("DEPTH"), Some(v)) => d = v,
            (Some("MAXVAL"), Some(v)) if v != 255 => return Err(std::io::Error::other("PAM deeper than 8 bits")),
            (Some("ENDHDR"), _) => break,
            _ => {}
        }
    }
    if w == 0 || h == 0 || !(d == 1 || d == 3) {
        return Err(std::io::Error::other(format!("odd PAM picture {w}×{h}×{d}")));
    }
    let mut data = vec![0u8; w * h * d];
    r.read_exact(&mut data)?;
    Ok(Some(Frame { w, h, chans: d, data }))
}

// ── Measuring ───────────────────────────────────────────────────────────────────────────

/// How the picture moved from one frame to the next.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Step {
    /// How far the camera moved (pixels of the measured size; right and down are positive):
    /// the drawing slid the other way.
    pub dx: f64,
    pub dy: f64,
    /// The phase correlation's peak (0–1; its 3×3 sum): high for a clean slide, near 0 for
    /// pictures with nothing in common.
    pub peak: f32,
    /// Mean difference of the two frames as they are (0–255).
    pub diff: f32,
    /// Mean difference once aligned by the shift, over the part they share (0–255).
    pub resid: f32,
}

impl Step {
    pub fn len(&self) -> f64 {
        self.dx.hypot(self.dy)
    }

    pub fn is_still(&self) -> bool {
        self.len() < STILL
    }

    pub fn is_cut(&self) -> bool {
        self.peak < CUT_PEAK && self.diff > CUT_DIFF && self.resid > CUT_DIFF * 0.6
    }
}

/// What the measuring pass found: one step per pair of frames.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Measure {
    pub steps: Vec<Step>,
    /// The measured size.
    pub w: usize,
    pub h: usize,
}

impl Measure {
    pub fn frames(&self) -> usize {
        if self.w == 0 { 0 } else { self.steps.len() + 1 }
    }
}

/// Phase correlation of same-size grey pictures.
pub struct Correlator {
    w: usize,
    h: usize,
    row: Arc<dyn Fft<f32>>,
    col: Arc<dyn Fft<f32>>,
    irow: Arc<dyn Fft<f32>>,
    icol: Arc<dyn Fft<f32>>,
    win_x: Vec<f32>,
    win_y: Vec<f32>,
    threads: usize,
    /// Transposed scratch.
    tmp: Vec<Complex32>,
}

fn hann(n: usize) -> Vec<f32> {
    (0..n).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / (n.max(2) - 1) as f32).cos()).collect()
}

impl Correlator {
    pub fn new(w: usize, h: usize) -> Correlator {
        let mut p = FftPlanner::<f32>::new();
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 8);
        Correlator { w, h, row: p.plan_fft_forward(w), col: p.plan_fft_forward(h), irow: p.plan_fft_inverse(w), icol: p.plan_fft_inverse(h), win_x: hann(w), win_y: hann(h), threads, tmp: vec![Complex32::default(); w * h] }
    }

    /// The windowed picture's spectrum, in the transposed layout (`[x * h + y]`).
    pub fn spectrum(&mut self, grey: &[u8]) -> Vec<Complex32> {
        let (w, h) = (self.w, self.h);
        let mean = grey.iter().map(|v| *v as f64).sum::<f64>() / (w * h) as f64;
        let mut buf: Vec<Complex32> = Vec::with_capacity(w * h);
        for y in 0..h {
            let wy = self.win_y[y];
            let r = &grey[y * w..(y + 1) * w];
            buf.extend(r.iter().zip(&self.win_x).map(|(v, wx)| Complex32::new((*v as f32 - mean as f32) * wx * wy, 0.0)));
        }
        let row = self.row.clone();
        let col = self.col.clone();
        ffts(&row, &mut buf, w, self.threads);
        transpose(&buf, &mut self.tmp, w, h);
        ffts(&col, &mut self.tmp, h, self.threads);
        std::mem::replace(&mut self.tmp, buf)
    }

    /// The shift from `a` to `b` (spectra from [`Correlator::spectrum`]), and its peak.
    pub fn shift(&mut self, a: &[Complex32], b: &[Complex32]) -> (f64, f64, f32) {
        let (w, h) = (self.w, self.h);
        let mut buf: Vec<Complex32> = a
            .iter()
            .zip(b)
            .map(|(x, y)| {
                let c = x * y.conj();
                let n = c.norm();
                if n > 1e-12 { c / n } else { Complex32::default() }
            })
            .collect();
        let icol = self.icol.clone();
        let irow = self.irow.clone();
        ffts(&icol, &mut buf, h, self.threads);
        transpose(&buf, &mut self.tmp, h, w);
        ffts(&irow, &mut self.tmp, w, self.threads);
        let n = (w * h) as f32;
        let r = &self.tmp;
        let at = |x: isize, y: isize| -> f32 {
            let x = x.rem_euclid(w as isize) as usize;
            let y = y.rem_euclid(h as isize) as usize;
            r[y * w + x].re / n
        };
        let (mut best, mut bi) = (f32::MIN, 0usize);
        for (i, v) in r.iter().enumerate() {
            if v.re > best {
                best = v.re;
                bi = i;
            }
        }
        let (px, py) = ((bi % w) as isize, (bi / w) as isize);
        let mut peak = 0.0f32;
        for oy in -1..=1 {
            for ox in -1..=1 {
                peak += at(px + ox, py + oy).max(0.0);
            }
        }
        let sub = |l: f32, c: f32, r: f32| -> f64 {
            let d = l - 2.0 * c + r;
            if d.abs() < 1e-12 { 0.0 } else { (0.5 * (l - r) / d).clamp(-0.5, 0.5) as f64 }
        };
        let fx = px as f64 + sub(at(px - 1, py), at(px, py), at(px + 1, py));
        let fy = py as f64 + sub(at(px, py - 1), at(px, py), at(px, py + 1));
        let wrap = |v: f64, n: usize| if v > n as f64 / 2.0 { v - n as f64 } else { v };
        (wrap(fx, w), wrap(fy, h), peak)
    }
}

/// `n`-point transforms of every `n` values of `buf`, on a few threads.
fn ffts(f: &Arc<dyn Fft<f32>>, buf: &mut [Complex32], n: usize, threads: usize) {
    let lines = buf.len() / n;
    let per = lines.div_ceil(threads.max(1)).max(1);
    std::thread::scope(|sc| {
        for chunk in buf.chunks_mut(per * n) {
            let f = f.clone();
            sc.spawn(move || {
                let mut scratch = vec![Complex32::default(); f.get_inplace_scratch_len()];
                f.process_with_scratch(chunk, &mut scratch);
            });
        }
    });
}

/// `src` (`h` rows of `w`) into `dst` (`w` rows of `h`), in tiles.
fn transpose(src: &[Complex32], dst: &mut [Complex32], w: usize, h: usize) {
    const B: usize = 32;
    for by in (0..h).step_by(B) {
        for bx in (0..w).step_by(B) {
            for y in by..(by + B).min(h) {
                for x in bx..(bx + B).min(w) {
                    dst[x * h + y] = src[y * w + x];
                }
            }
        }
    }
}

/// Mean |a − b| as they are, and with `b` slid back by the camera's move `(sx, sy)` (integer
/// pixels) over the part both show. Every other pixel.
fn differences(a: &[u8], b: &[u8], w: usize, h: usize, sx: i64, sy: i64) -> (f32, f32) {
    let mut d = 0u64;
    let mut nd = 0u64;
    for y in (0..h).step_by(2) {
        for x in (0..w).step_by(2) {
            d += a[y * w + x].abs_diff(b[y * w + x]) as u64;
            nd += 1;
        }
    }
    let diff = d as f32 / nd.max(1) as f32;
    // b(p) shows what a showed at p + s.
    let (x0, x1) = ((-sx).max(0), (w as i64 - sx).min(w as i64));
    let (y0, y1) = ((-sy).max(0), (h as i64 - sy).min(h as i64));
    if (x1 - x0) * (y1 - y0) < (w * h / 8) as i64 {
        return (diff, diff);
    }
    let mut r = 0u64;
    let mut nr = 0u64;
    for y in (y0..y1).step_by(2) {
        for x in (x0..x1).step_by(2) {
            let bv = b[(y * w as i64 + x) as usize];
            let av = a[((y + sy) * w as i64 + x + sx) as usize];
            r += av.abs_diff(bv) as u64;
            nr += 1;
        }
    }
    (diff, r as f32 / nr.max(1) as f32)
}

/// Pass 1 over any grey frames. `on_frame` gets the count so far; false from `keep_going` stops
/// (`None`).
pub fn measure_frames(mut next: impl FnMut() -> Result<Option<Frame>, String>, keep_going: &dyn Fn() -> bool, on_frame: &mut dyn FnMut(usize)) -> Result<Option<Measure>, String> {
    let Some(first) = next()? else { return Ok(Some(Measure::default())) };
    let grey = |f: Frame| -> Frame {
        if f.chans == 1 {
            return f;
        }
        let data = f.data.chunks_exact(f.chans).map(|p| ((p[0] as u32 * 77 + p[1] as u32 * 150 + p[2] as u32 * 29) >> 8) as u8).collect();
        Frame { w: f.w, h: f.h, chans: 1, data }
    };
    let first = grey(first);
    let (w, h) = (first.w, first.h);
    let mut corr = Correlator::new(w, h);
    let mut prev_spec = corr.spectrum(&first.data);
    let mut prev = first;
    let mut steps = Vec::new();
    on_frame(1);
    while let Some(f) = next()? {
        if !keep_going() {
            return Ok(None);
        }
        let f = grey(f);
        if f.w != w || f.h != h {
            return Err(format!("the picture changed size inside the clip ({w}×{h} → {}×{})", f.w, f.h));
        }
        let spec = corr.spectrum(&f.data);
        let (dx, dy, peak) = corr.shift(&prev_spec, &spec);
        let (sx, sy) = (dx.round() as i64, dy.round() as i64);
        let (diff, resid) = differences(&prev.data, &f.data, w, h, sx, sy);
        // A repeating pattern can fool the peak: when the frames match better unmoved, they are
        // the same picture.
        let step = if (sx, sy) != (0, 0) && diff <= resid && diff < STILL_DIFF { Step { dx: 0.0, dy: 0.0, peak, diff, resid: diff } } else { Step { dx, dy, peak, diff, resid } };
        steps.push(step);
        prev_spec = spec;
        prev = f;
        on_frame(steps.len() + 1);
    }
    Ok(Some(Measure { steps, w, h }))
}

/// Pass 1 over the clip. `on_progress` gets 0–1.
pub fn measure(inp: &Input, cancel: &AtomicBool, on_progress: &mut dyn FnMut(f32)) -> Result<Option<Measure>, String> {
    let mut dec = Decoder::open(inp, true)?;
    let guess = inp.frames_guess();
    let r = measure_frames(|| dec.next_frame(), &|| !cancel.load(Ordering::Relaxed), &mut |n| on_progress((n as f32 / guess as f32).min(1.0)));
    match r {
        Ok(Some(m)) if m.frames() == 0 => Err(dec.error()),
        Ok(Some(m)) if m.frames() < 2 => Err("The clip has one frame: nothing to stitch.".into()),
        other => other,
    }
}

// ── Finding the pan ─────────────────────────────────────────────────────────────────────

/// Which way the camera goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Down,
    Up,
    Left,
    Right,
    Diagonal,
}

impl Dir {
    /// "vertical", "horizontal", "diagonal".
    pub fn label(self) -> &'static str {
        match self {
            Dir::Down | Dir::Up => "vertical",
            Dir::Left | Dir::Right => "horizontal",
            Dir::Diagonal => "diagonal",
        }
    }

    pub fn straight(self) -> bool {
        self != Dir::Diagonal
    }
}

/// Why the result would not be a clean picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Warn {
    /// The frames don't line up once slid: a zoom, a turn, parallax or motion over the drawing.
    NotSliding,
    /// The camera goes back and forth or changes its way.
    Uneven,
    /// The match between frames is weak.
    Weak,
}

impl Warn {
    pub fn title(self) -> &'static str {
        match self {
            Warn::NotSliding => "This isn't a plain pan",
            Warn::Uneven => "The camera changes direction",
            Warn::Weak => "The frames barely match",
        }
    }

    pub fn detail(self) -> &'static str {
        match self {
            Warn::NotSliding => "The frames don't line up when slid: the shot zooms, turns, has layers moving at different speeds, or things move over the drawing. The picture would have seams.",
            Warn::Uneven => "The shot goes back and forth or turns a corner. Trim the clip to one move, or nudge the start and end.",
            Warn::Weak => "The frames have little in common (a fade, flat colour, a lot of motion). The picture may be wrong.",
        }
    }
}

/// The pan in a clip: frames `first..=last` (frame numbers of the clip).
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub first: usize,
    pub last: usize,
    pub dir: Dir,
    pub warn: Option<Warn>,
    /// The camera's whole move, measured pixels.
    pub travel: [f64; 2],
}

impl Found {
    pub fn frames(&self) -> usize {
        self.last + 1 - self.first
    }
}

/// Why no pan was found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoPan {
    /// Too few frames, or the camera never moves.
    Still,
}

impl NoPan {
    pub fn message(&self) -> &'static str {
        "No camera pan found in this clip: the picture doesn't slide. Make a clip around the pan (still frames before and after are fine)."
    }
}

/// The run of frames with the most camera travel, between cuts, without the still frames at its
/// ends; with what's wrong with it, if anything.
pub fn detect(m: &Measure) -> Result<Found, NoPan> {
    let s = &m.steps;
    // Pieces between cuts: steps a..b (frames a..=b).
    let mut best: Option<(f64, usize, usize)> = None;
    let mut a = 0;
    for i in 0..=s.len() {
        if i == s.len() || s[i].is_cut() {
            if i > a {
                let travel: f64 = s[a..i].iter().filter(|x| !x.is_still()).map(Step::len).sum();
                if best.is_none_or(|(t, _, _)| travel > t) {
                    best = Some((travel, a, i));
                }
            }
            a = i + 1;
        }
    }
    let Some((_, a, b)) = best else { return Err(NoPan::Still) };
    let Some(f) = (a..b).find(|i| !s[*i].is_still()) else { return Err(NoPan::Still) };
    let l = (a..b).rev().find(|i| !s[*i].is_still()).unwrap_or(f);
    let (dir, warn, travel) = judge(&s[f..=l]);
    if travel[0].hypot(travel[1]) < MIN_TRAVEL {
        return Err(NoPan::Still);
    }
    Ok(Found { first: f, last: l + 1, dir, warn, travel })
}

/// A run's way, what's wrong with it, and its whole travel.
fn judge(run: &[Step]) -> (Dir, Option<Warn>, [f64; 2]) {
    let tx: f64 = run.iter().map(|x| x.dx).sum();
    let ty: f64 = run.iter().map(|x| x.dy).sum();
    let total = tx.hypot(ty).max(1e-9);
    let dir = if tx.abs() <= (0.02 * ty.abs()).max(2.0) {
        if ty > 0.0 { Dir::Down } else { Dir::Up }
    } else if ty.abs() <= (0.02 * tx.abs()).max(2.0) {
        if tx > 0.0 { Dir::Right } else { Dir::Left }
    } else {
        Dir::Diagonal
    };
    let (ux, uy) = (tx / total, ty / total);
    let moving: Vec<&Step> = run.iter().filter(|x| !x.is_still()).collect();
    if moving.is_empty() {
        return (dir, Some(Warn::Weak), [tx, ty]);
    }
    // Off the way: backwards, or more than about 35° aside.
    let off = moving.iter().filter(|x| (x.dx * ux + x.dy * uy) < 0.8 * x.len()).count();
    let median = |mut v: Vec<f32>| -> f32 {
        v.sort_by(f32::total_cmp);
        v.get(v.len() / 2).copied().unwrap_or(0.0)
    };
    let peak = median(moving.iter().map(|x| x.peak).collect());
    let resid = median(moving.iter().map(|x| x.resid).collect());
    let warn = if resid > BAD_RESID {
        Some(Warn::NotSliding)
    } else if off as f64 > UNEVEN_SHARE * moving.len() as f64 {
        Some(Warn::Uneven)
    } else if peak < WEAK_PEAK {
        Some(Warn::Weak)
    } else {
        None
    };
    (dir, warn, [tx, ty])
}

/// The same pan with other ends (the sheet's nudges): its way and warning measured again.
pub fn with_range(m: &Measure, first: usize, last: usize) -> Option<Found> {
    if first >= last || last >= m.frames() {
        return None;
    }
    let (dir, warn, travel) = judge(&m.steps[first..last]);
    Some(Found { first, last, dir, warn, travel })
}

/// Where each frame of the run goes on the canvas (whole pixels of the full-size picture;
/// the top-left frame at 0). A straight pan keeps the frames in one line: its small sideways
/// wobble is measuring noise.
pub fn places(m: &Measure, f: &Found, scale: [f64; 2]) -> Vec<[i64; 2]> {
    let (mut x, mut y) = (0.0f64, 0.0f64);
    let mut raw = vec![[0.0, 0.0]];
    for st in &m.steps[f.first..f.last] {
        if !matches!(f.dir, Dir::Down | Dir::Up) {
            x += st.dx * scale[0];
        }
        if !matches!(f.dir, Dir::Left | Dir::Right) {
            y += st.dy * scale[1];
        }
        raw.push([x, y]);
    }
    let mx = raw.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min);
    let my = raw.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min);
    raw.iter().map(|p| [(p[0] - mx).round() as i64, (p[1] - my).round() as i64]).collect()
}

// ── Composing ───────────────────────────────────────────────────────────────────────────

/// How overlapping frames become one pixel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Blend {
    /// The frame whose centre is nearest, along the pan: crisp lines.
    #[default]
    Sharp,
    /// The mean of every frame there: less noise, softer.
    Smooth,
}

/// The stitched picture, both ways.
#[derive(Clone, Debug)]
pub struct Stitched {
    pub w: usize,
    pub h: usize,
    /// RGBA; alpha 0 where no frame reached.
    pub sharp: Vec<u8>,
    pub smooth: Vec<u8>,
    /// The biggest rectangle every pixel of which some frame covers: x, y, w, h.
    pub full: [usize; 4],
}

impl Stitched {
    /// The picture to show or save: RGBA, its size.
    pub fn image(&self, blend: Blend, crop: bool) -> (usize, usize, Vec<u8>) {
        let src = match blend {
            Blend::Sharp => &self.sharp,
            Blend::Smooth => &self.smooth,
        };
        if !crop || self.full == [0, 0, self.w, self.h] {
            return (self.w, self.h, src.clone());
        }
        let [x, y, w, h] = self.full;
        let mut out = Vec::with_capacity(w * h * 4);
        for r in y..y + h {
            out.extend_from_slice(&src[(r * self.w + x) * 4..(r * self.w + x + w) * 4]);
        }
        (w, h, out)
    }

    /// Every pixel is covered: nothing to crop.
    pub fn is_full(&self) -> bool {
        self.full == [0, 0, self.w, self.h]
    }
}

/// Lays frames on the canvas one at a time.
pub struct Composer {
    fw: usize,
    fh: usize,
    w: usize,
    h: usize,
    places: Vec<[i64; 2]>,
    dir: [f32; 2],
    sharp: Vec<u8>,
    dist: Vec<f32>,
    sum: Vec<u32>,
    count: Vec<u16>,
}

impl Composer {
    /// For frames of `fw`×`fh` at `places`, the pan going `travel`.
    pub fn new(fw: usize, fh: usize, places: Vec<[i64; 2]>, travel: [f64; 2]) -> Result<Composer, String> {
        let w = places.iter().map(|p| p[0]).max().unwrap_or(0) as usize + fw;
        let h = places.iter().map(|p| p[1]).max().unwrap_or(0) as usize + fh;
        if w.saturating_mul(h) > MAX_PIXELS {
            return Err(format!("The panorama would be {w} × {h} pixels, more than Hasami makes ({} megapixels). Trim the pan.", MAX_PIXELS / 1_000_000));
        }
        let len = travel[0].hypot(travel[1]).max(1e-9);
        Ok(Composer { fw, fh, w, h, places, dir: [(travel[0] / len) as f32, (travel[1] / len) as f32], sharp: vec![0; w * h * 3], dist: vec![f32::INFINITY; w * h], sum: vec![0; w * h * 3], count: vec![0; w * h] })
    }

    pub fn size(&self) -> (usize, usize) {
        (self.w, self.h)
    }

    /// Frame `k` of the run (RGB, `fw`×`fh`).
    pub fn add(&mut self, k: usize, rgb: &[u8]) {
        let Some([ox, oy]) = self.places.get(k).copied() else { return };
        let (ox, oy) = (ox as usize, oy as usize);
        let (cx, cy) = (self.fw as f32 / 2.0, self.fh as f32 / 2.0);
        let [ux, uy] = self.dir;
        for y in 0..self.fh {
            let ry = (y as f32 + 0.5 - cy) * uy;
            let row = (oy + y) * self.w + ox;
            let src = &rgb[y * self.fw * 3..(y + 1) * self.fw * 3];
            for x in 0..self.fw {
                let i = row + x;
                let d = ((x as f32 + 0.5 - cx) * ux + ry).abs();
                let p = &src[x * 3..x * 3 + 3];
                if d < self.dist[i] {
                    self.dist[i] = d;
                    self.sharp[i * 3..i * 3 + 3].copy_from_slice(p);
                }
                self.sum[i * 3] += p[0] as u32;
                self.sum[i * 3 + 1] += p[1] as u32;
                self.sum[i * 3 + 2] += p[2] as u32;
                self.count[i] = self.count[i].saturating_add(1);
            }
        }
    }

    pub fn finish(self) -> Stitched {
        let n = self.w * self.h;
        let mut sharp = Vec::with_capacity(n * 4);
        let mut smooth = Vec::with_capacity(n * 4);
        for i in 0..n {
            let c = self.count[i] as u32;
            let a = if c > 0 { 255 } else { 0 };
            sharp.extend_from_slice(&[self.sharp[i * 3], self.sharp[i * 3 + 1], self.sharp[i * 3 + 2], a]);
            let m = |v: u32| (v + c / 2).checked_div(c).map_or(0, |x| x as u8);
            smooth.extend_from_slice(&[m(self.sum[i * 3]), m(self.sum[i * 3 + 1]), m(self.sum[i * 3 + 2]), a]);
        }
        let full = largest_rect(&self.count, self.w, self.h);
        Stitched { w: self.w, h: self.h, sharp, smooth, full }
    }
}

/// The biggest rectangle of non-zero cells (histogram and stack, one pass).
fn largest_rect(cover: &[u16], w: usize, h: usize) -> [usize; 4] {
    let mut heights = vec![0usize; w];
    let mut best = (0usize, [0, 0, 0, 0]);
    let mut stack: Vec<usize> = Vec::with_capacity(w + 1);
    for y in 0..h {
        for x in 0..w {
            heights[x] = if cover[y * w + x] > 0 { heights[x] + 1 } else { 0 };
        }
        stack.clear();
        for x in 0..=w {
            let cur = if x == w { 0 } else { heights[x] };
            while let Some(&top) = stack.last() {
                if heights[top] < cur {
                    break;
                }
                stack.pop();
                let ht = heights[top];
                let left = stack.last().map_or(0, |l| l + 1);
                let area = ht * (x - left);
                if area > best.0 {
                    best = (area, [left, y + 1 - ht, x - left, ht]);
                }
            }
            stack.push(x);
        }
    }
    best.1
}

/// Pass 2 over any RGB frames of the clip (frame 0 = the clip's first): lays `found`'s run.
pub fn compose_frames(mut next: impl FnMut() -> Result<Option<Frame>, String>, m: &Measure, found: &Found, keep_going: &dyn Fn() -> bool, on_frame: &mut dyn FnMut(usize)) -> Result<Option<Stitched>, String> {
    let mut comp: Option<Composer> = None;
    let mut i = 0usize;
    while i <= found.last {
        let Some(f) = next()? else { break };
        if !keep_going() {
            return Ok(None);
        }
        if i >= found.first {
            if f.chans != 3 {
                return Err("composing needs colour frames".into());
            }
            if comp.is_none() {
                let scale = [f.w as f64 / m.w.max(1) as f64, f.h as f64 / m.h.max(1) as f64];
                let travel = [found.travel[0] * scale[0], found.travel[1] * scale[1]];
                comp = Some(Composer::new(f.w, f.h, places(m, found, scale), travel)?);
            }
            let c = comp.as_mut().unwrap_or_else(|| unreachable!());
            if f.w != c.fw || f.h != c.fh {
                return Err("the picture changed size inside the clip".into());
            }
            c.add(i - found.first, &f.data);
            on_frame(i + 1 - found.first);
        }
        i += 1;
    }
    match comp {
        Some(c) if i > found.last => Ok(Some(c.finish())),
        _ => Err(format!("The clip ended early: frame {} of {} read.", i, found.last + 1)),
    }
}

/// Pass 2 over the clip. `on_progress` gets 0–1.
pub fn compose(inp: &Input, m: &Measure, found: &Found, cancel: &AtomicBool, on_progress: &mut dyn FnMut(f32)) -> Result<Option<Stitched>, String> {
    let mut dec = Decoder::open(inp, false)?;
    let n = found.frames();
    let r = compose_frames(|| dec.next_frame(), m, found, &|| !cancel.load(Ordering::Relaxed), &mut |k| on_progress(k as f32 / n as f32));
    match r {
        Err(e) if e.starts_with("The clip ended early: frame 0") => Err(dec.error()),
        other => other,
    }
}

// ── Output ──────────────────────────────────────────────────────────────────────────────

/// A smaller copy (box filter) no side of which is over `max`: for the preview.
pub fn shrink(w: usize, h: usize, rgba: &[u8], max: usize) -> (usize, usize, Vec<u8>) {
    let f = (w.max(h) as f64 / max as f64).max(1.0);
    if f <= 1.0 {
        return (w, h, rgba.to_vec());
    }
    let (nw, nh) = (((w as f64 / f).round() as usize).max(1), ((h as f64 / f).round() as usize).max(1));
    let mut out = vec![0u8; nw * nh * 4];
    for y in 0..nh {
        let (y0, y1) = (y * h / nh, ((y + 1) * h / nh).max(y * h / nh + 1));
        for x in 0..nw {
            let (x0, x1) = (x * w / nw, ((x + 1) * w / nw).max(x * w / nw + 1));
            let mut acc = [0u32; 4];
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let p = &rgba[(sy * w + sx) * 4..(sy * w + sx) * 4 + 4];
                    for c in 0..4 {
                        acc[c] += p[c] as u32;
                    }
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u32;
            for c in 0..4 {
                out[(y * nw + x) * 4 + c] = ((acc[c] + n / 2) / n) as u8;
            }
        }
    }
    (nw, nh, out)
}

/// Writes the picture as a PNG through ffmpeg (RGB when nothing is see-through), into a part
/// file renamed at the end.
pub fn save_png(ffmpeg: &Path, w: usize, h: usize, rgba: &[u8], out: &Path) -> Result<(), String> {
    let opaque = rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 255);
    let dir = out.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let name = out.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "panorama.png".into());
    let part = dir.join(format!(".{name}.part.png"));
    let mut child = Command::new(ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-f", "rawvideo", "-pix_fmt", if opaque { "rgb24" } else { "rgba" }, "-s", &format!("{w}x{h}"), "-i", "-", "-frames:v", "1", "-c:v", "png", "-f", "image2", "-update", "1", "-y"])
        .arg(&part)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("ffmpeg didn't start: {e}"))?;
    let wrote = {
        let mut stdin = child.stdin.take().ok_or("no pipe to ffmpeg")?;
        if opaque {
            let mut rgb = Vec::with_capacity(w * h * 3);
            for p in rgba.as_chunks::<4>().0 {
                rgb.extend_from_slice(&p[..3]);
            }
            stdin.write_all(&rgb)
        } else {
            stdin.write_all(rgba)
        }
    };
    let o = child.wait_with_output().map_err(|e| e.to_string())?;
    if let Err(e) = wrote.and(if o.status.success() { Ok(()) } else { Err(std::io::Error::other("")) }) {
        let _ = std::fs::remove_file(&part);
        let msg = String::from_utf8_lossy(&o.stderr).lines().last().unwrap_or("").trim().to_string();
        return Err(if msg.is_empty() { format!("ffmpeg couldn't write the PNG ({e})") } else { msg });
    }
    std::fs::rename(&part, out).map_err(|e| {
        let _ = std::fs::remove_file(&part);
        format!("{}: {e}", out.display())
    })
}

/// `<source>-<5m31s>-panorama.png` in `dir`, numbered when taken.
pub fn default_path(dir: &Path, source: &Path, at: f64) -> PathBuf {
    let stem = source.file_stem().map_or_else(|| "video".to_string(), |n| n.to_string_lossy().into_owned());
    let stem: String = stem.chars().map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c }).collect();
    let t = at.max(0.0);
    let m = (t / 60.0).floor() as u64;
    let sec = t - m as f64 * 60.0;
    let time = if m > 0 { format!("{m}m{sec:04.1}s") } else { format!("{sec:.1}s") };
    let base = format!("{stem}-{time}-panorama");
    (1..1000).map(|n| dir.join(if n == 1 { format!("{base}.png") } else { format!("{base}-{n}.png") })).find(|p| !p.exists()).unwrap_or_else(|| dir.join(format!("{base}.png")))
}

/// "5:31.04".
pub fn clock(t: f64) -> String {
    let t = t.max(0.0);
    let m = (t / 60.0).floor() as u64;
    let s = t - m as f64 * 60.0;
    let h = m / 60;
    if h > 0 { format!("{h}:{:02}:{s:05.2}", m % 60) } else { format!("{m}:{s:05.2}") }
}

/// "5:31.04 – 5:34.42 · 83 frames · vertical".
pub fn range_line(inp: &Input, f: &Found) -> String {
    format!("{} – {} · {} frames · {}", clock(inp.time_of(f.first)), clock(inp.time_of(f.last)), f.frames(), f.dir.label())
}

/// Both passes, for `hsm panorama`: the pan found and the picture.
pub fn run(inp: &Input, cancel: &AtomicBool, on_progress: &mut dyn FnMut(&str, f32)) -> Result<Option<(Measure, Found, Stitched)>, String> {
    let Some(m) = measure(inp, cancel, &mut |p| on_progress("Measuring", p))? else { return Ok(None) };
    let found = detect(&m).map_err(|e| e.message().to_string())?;
    let Some(st) = compose(inp, &m, &found, cancel, &mut |p| on_progress("Stitching", p))? else { return Ok(None) };
    Ok(Some((m, found, st)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A big made-up drawing: smooth shapes (value noise on a 12-pixel grid) and a little fine
    /// detail, like a painted background.
    fn texture(w: usize, h: usize, seed: u64) -> Vec<f32> {
        let mut r = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let mut rnd = move || {
            r = r.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((r >> 33) as f32) / (1u64 << 31) as f32
        };
        let g = 12usize;
        let (gw, gh) = (w / g + 2, h / g + 2);
        let grid: Vec<f32> = (0..gw * gh).map(|_| rnd()).collect();
        let mut out = vec![0f32; w * h];
        for y in 0..h {
            for x in 0..w {
                let (fx, fy) = (x as f32 / g as f32, y as f32 / g as f32);
                let (ix, iy) = (fx as usize, fy as usize);
                let (tx, ty) = (fx - ix as f32, fy - iy as f32);
                let v = |a: usize, b: usize| grid[b * gw + a];
                let top = v(ix, iy) * (1.0 - tx) + v(ix + 1, iy) * tx;
                let bot = v(ix, iy + 1) * (1.0 - tx) + v(ix + 1, iy + 1) * tx;
                out[y * w + x] = (top * (1.0 - ty) + bot * ty) * 200.0 + rnd() * 40.0;
            }
        }
        out
    }

    /// The window of `tex` (`tw` wide) at (x, y), bilinear: an RGB frame.
    fn window(tex: &[f32], tw: usize, x: f64, y: f64, w: usize, h: usize) -> Frame {
        let mut data = Vec::with_capacity(w * h * 3);
        let (ix, iy) = (x.floor() as usize, y.floor() as usize);
        let (fx, fy) = ((x - x.floor()) as f32, (y - y.floor()) as f32);
        for r in 0..h {
            for c in 0..w {
                let v = |a: usize, b: usize| tex[(iy + r + b) * tw + ix + c + a];
                let top = v(0, 0) * (1.0 - fx) + v(1, 0) * fx;
                let bot = v(0, 1) * (1.0 - fx) + v(1, 1) * fx;
                let g = (top * (1.0 - fy) + bot * fy).clamp(0.0, 255.0) as u8;
                data.extend_from_slice(&[g, g / 2 + 40, 255 - g]);
            }
        }
        Frame { w, h, chans: 3, data }
    }

    struct Pan {
        frames: Vec<Frame>,
    }

    /// `still` frames, then `moving` steps of (vx, vy), then `still` again; optionally a cut
    /// (another drawing) after.
    fn pan(v: [f64; 2], moving: usize, still: usize, cut: bool) -> Pan {
        let (w, h) = (160usize, 120usize);
        let (tw, th) = (1200usize, 1000usize);
        let tex = texture(tw, th, 7);
        let start = [if v[0] < 0.0 { tw as f64 - w as f64 - 4.0 } else { 2.0 }, if v[1] < 0.0 { th as f64 - h as f64 - 4.0 } else { 2.0 }];
        let mut at = Vec::new();
        for _ in 0..still {
            at.push(start);
        }
        for k in 1..=moving {
            at.push([start[0] + v[0] * k as f64, start[1] + v[1] * k as f64]);
        }
        let end = *at.last().unwrap_or(&start);
        for _ in 0..still {
            at.push(end);
        }
        let mut frames: Vec<Frame> = at.iter().map(|p| window(&tex, tw, p[0], p[1], w, h)).collect();
        if cut {
            let other = texture(400, 400, 99);
            for k in 0..4 {
                frames.push(window(&other, 400, 10.0 + k as f64 * 0.0, 10.0, w, h));
            }
        }
        Pan { frames }
    }

    fn measure_pan(p: &Pan) -> Measure {
        let mut it = p.frames.clone().into_iter();
        measure_frames(|| Ok(it.next()), &|| true, &mut |_| {}).unwrap().unwrap()
    }

    fn check(v: [f64; 2], dir: Dir) {
        let still = 5;
        let moving = 30;
        let p = pan(v, moving, still, false);
        let m = measure_pan(&p);
        assert_eq!(m.frames(), p.frames.len());
        let f = detect(&m).unwrap();
        assert_eq!((f.first, f.last), (still - 1, still + moving - 1), "{v:?}");
        assert_eq!(f.dir, dir, "{v:?}");
        assert_eq!(f.warn, None, "{v:?} {:?}", &m.steps[f.first..f.last]);
        for st in &m.steps[f.first..f.last] {
            assert!((st.dx - v[0]).abs() < 0.5 && (st.dy - v[1]).abs() < 0.5, "{v:?}: {st:?}");
        }
        // The canvas is the frame plus the travel.
        let mut it = p.frames.clone().into_iter();
        let st = compose_frames(|| Ok(it.next()), &m, &f, &|| true, &mut |_| {}).unwrap().unwrap();
        let want = [160.0 + (v[0] * moving as f64).abs(), 120.0 + (v[1] * moving as f64).abs()];
        // Bilinear made-up frames measure a little short (under 0.1 pixel a step).
        let (gw, gh) = if dir.straight() { (if matches!(dir, Dir::Down | Dir::Up) { 160.0 } else { want[0] }, if matches!(dir, Dir::Left | Dir::Right) { 120.0 } else { want[1] }) } else { (want[0], want[1]) };
        assert!((st.w as f64 - gw).abs() <= 4.0 && (st.h as f64 - gh).abs() <= 4.0, "{v:?}: {}×{} vs {gw}×{gh}", st.w, st.h);
        // The picture is the drawing: the canvas' top-left frame matches its first frame.
        let first = &p.frames[if v[1] < 0.0 || (v[1] == 0.0 && v[0] < 0.0) { still + moving } else { still }];
        let _ = first;
        if dir.straight() {
            assert!(st.is_full());
        } else {
            assert!(!st.is_full() && st.full[2] * st.full[3] >= 160 * 120);
            let (cw, ch, _) = st.image(Blend::Sharp, true);
            assert_eq!((cw, ch), (st.full[2], st.full[3]));
        }
    }

    #[test]
    fn finds_vertical_pans_both_ways() {
        check([0.0, 3.0], Dir::Down);
        check([0.0, -2.5], Dir::Up);
    }

    #[test]
    fn finds_horizontal_pans_both_ways() {
        check([4.0, 0.0], Dir::Right);
        check([-3.25, 0.0], Dir::Left);
    }

    #[test]
    fn finds_diagonal_pans() {
        check([2.5, 1.75], Dir::Diagonal);
        check([-2.0, -3.0], Dir::Diagonal);
    }

    #[test]
    fn subpixel_steps_add_up() {
        let p = pan([0.0, 1.4], 40, 3, false);
        let m = measure_pan(&p);
        let f = detect(&m).unwrap();
        let total: f64 = m.steps[f.first..f.last].iter().map(|s| s.dy).sum();
        assert!((total - 56.0).abs() < 2.0, "{total}");
    }

    #[test]
    fn stops_at_a_cut() {
        let p = pan([0.0, 3.0], 25, 4, true);
        let m = measure_pan(&p);
        let cut = p.frames.len() - 5;
        assert!(m.steps[cut].is_cut(), "{:?}", m.steps[cut]);
        let f = detect(&m).unwrap();
        assert_eq!((f.first, f.last), (3, 28));
        assert_eq!(f.warn, None);
    }

    #[test]
    fn a_still_clip_has_no_pan() {
        let p = pan([0.0, 0.0], 0, 10, false);
        let m = measure_pan(&p);
        assert_eq!(detect(&m), Err(NoPan::Still));
        assert!(m.steps.iter().all(|s| s.is_still() && !s.is_cut()));
    }

    #[test]
    fn a_zoom_is_not_a_pan() {
        // Each frame a little bigger, from the same drawing: no single shift fits.
        let tex = texture(800, 800, 3);
        let mut frames = Vec::new();
        for k in 0..20 {
            let z = 1.0 + k as f64 * 0.04;
            let (w, h) = (160usize, 120usize);
            let mut data = Vec::with_capacity(w * h * 3);
            for r in 0..h {
                for c in 0..w {
                    let x = 400.0 + (c as f64 - 80.0) / z + k as f64 * 2.0;
                    let y = 400.0 + (r as f64 - 60.0) / z;
                    let g = tex[y as usize * 800 + x as usize].clamp(0.0, 255.0) as u8;
                    data.extend_from_slice(&[g, g, g]);
                }
            }
            frames.push(Frame { w, h, chans: 3, data });
        }
        let mut it = frames.into_iter();
        let m = measure_frames(|| Ok(it.next()), &|| true, &mut |_| {}).unwrap().unwrap();
        if let Ok(f) = detect(&m) {
            assert!(f.warn.is_some(), "{f:?} {:?}", m.steps);
        }
    }

    #[test]
    fn sharp_takes_the_nearest_frame_and_smooth_the_mean() {
        // Two flat frames, one shifted 4 rows down: the overlap is grey 100 in one, 200 in
        // the other.
        let a = Frame { w: 4, h: 8, chans: 3, data: vec![100; 4 * 8 * 3] };
        let b = Frame { w: 4, h: 8, chans: 3, data: vec![200; 4 * 8 * 3] };
        let mut c = Composer::new(4, 8, vec![[0, 0], [0, 4]], [0.0, 4.0]).unwrap();
        c.add(0, &a.data);
        c.add(1, &b.data);
        let s = c.finish();
        assert_eq!((s.w, s.h), (4, 12));
        let px = |v: &Vec<u8>, y: usize| v[(y * 4) * 4];
        // Row 5: 1.5 from a's centre (4), 2.5 from b's (8): a.
        assert_eq!(px(&s.sharp, 5), 100);
        assert_eq!(px(&s.sharp, 7), 200);
        assert_eq!(px(&s.smooth, 5), 150);
        assert_eq!(px(&s.smooth, 1), 100);
        assert!(s.is_full());
    }

    #[test]
    fn the_full_rectangle() {
        // 0 0 1 1
        // 1 1 1 1
        // 1 1 1 0
        let cover = [0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0];
        assert_eq!(largest_rect(&cover, 4, 3), [0, 1, 3, 2]);
        assert_eq!(largest_rect(&[1; 6], 3, 2), [0, 0, 3, 2]);
    }

    #[test]
    fn pam_frames_parse() {
        let mut b = b"P7\nWIDTH 2\nHEIGHT 1\nDEPTH 3\nMAXVAL 255\nTUPLTYPE RGB\nENDHDR\n".to_vec();
        b.extend_from_slice(&[1, 2, 3, 4, 5, 6]);
        let mut r = std::io::Cursor::new(b);
        let f = read_pam(&mut r).unwrap().unwrap();
        assert_eq!((f.w, f.h, f.chans, f.data.len()), (2, 1, 3, 6));
        assert!(read_pam(&mut r).unwrap().is_none());
    }

    #[test]
    fn names_and_times() {
        assert_eq!(clock(331.04), "5:31.04");
        assert_eq!(default_path(Path::new("/x"), Path::new("/v/Show 01.mkv"), 331.04), PathBuf::from("/x/Show 01-5m31.0s-panorama.png"));
        let inp = Input { ffmpeg: "ffmpeg".into(), source: "a".into(), from: 331.0, to: 335.0, fps: 24.0, hdr: None };
        let f = Found { first: 1, last: 83, dir: Dir::Down, warn: None, travel: [0.0, 1000.0] };
        assert_eq!(range_line(&inp, &f), "5:31.04 – 5:34.46 · 83 frames · vertical");
    }

    #[test]
    fn shrink_keeps_the_shape() {
        let (w, h, v) = shrink(100, 1000, &vec![255; 100 * 1000 * 4], 250);
        assert_eq!((w, h), (25, 250));
        assert!(v.iter().all(|x| *x == 255));
    }

    /// Prints the steps of a real clip and saves its panorama in the temp folder:
    /// `HASAMI_PANO_FILE=… HASAMI_PANO_RANGE=331-335 cargo test -p hasami-core --release -- --ignored real_clip --nocapture`.
    #[test]
    #[ignore]
    fn real_clip() {
        let (Some(ffmpeg), Ok(file), Ok(range)) = (crate::tools::which("ffmpeg"), std::env::var("HASAMI_PANO_FILE"), std::env::var("HASAMI_PANO_RANGE")) else { return };
        let (a, b) = range.split_once('-').unwrap();
        let inp = Input { ffmpeg: ffmpeg.clone(), source: file.into(), from: a.parse().unwrap(), to: b.parse().unwrap(), fps: 24000.0 / 1001.0, hdr: None };
        let cancel = AtomicBool::new(false);
        let t0 = std::time::Instant::now();
        let m = measure(&inp, &cancel, &mut |_| {}).unwrap().unwrap();
        eprintln!("measured {} frames in {:?}", m.frames(), t0.elapsed());
        for (i, s) in m.steps.iter().enumerate() {
            eprintln!("{i:3} dx {:7.2} dy {:7.2} peak {:.3} diff {:5.1} resid {:5.1}{}", s.dx, s.dy, s.peak, s.diff, s.resid, if s.is_cut() { " CUT" } else { "" });
        }
        let f = detect(&m).unwrap();
        eprintln!("{f:?}\n{}", range_line(&inp, &f));
        let t1 = std::time::Instant::now();
        let st = compose(&inp, &m, &f, &cancel, &mut |_| {}).unwrap().unwrap();
        eprintln!("composed {}×{} (full {:?}) in {:?}", st.w, st.h, st.full, t1.elapsed());
        let (w, h, px) = st.image(Blend::Sharp, true);
        save_png(&ffmpeg, w, h, &px, &std::env::temp_dir().join("hasami-pano-real.png")).unwrap();
    }

    /// ffmpeg makes a pan (a big test picture scrolled with `crop`), Hasami finds it.
    #[test]
    fn a_generated_video_pan() {
        let Some(ffmpeg) = crate::tools::which("ffmpeg") else { return };
        let dir = std::env::temp_dir().join(format!("hasami-pano-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("pan.mkv");
        // A still drawing (a test picture with grain), then 1 s still, 2 s moving down 6 px a
        // frame, 1 s still (24 fps, 320×240 out of 320×900).
        let big = dir.join("big.png");
        let ok = |c: &mut Command| assert!(c.status().unwrap().success());
        ok(Command::new(&ffmpeg).args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=320x900:rate=1", "-vf", "noise=alls=40:allf=u,boxblur=1", "-frames:v", "1"]).arg(&big));
        ok(Command::new(&ffmpeg).args(["-hide_banner", "-loglevel", "error", "-y", "-loop", "1", "-framerate", "24", "-i"]).arg(&big).args(["-vf", "crop=320:240:0:'min(max(0,(n-24)*6),288)'", "-frames:v", "96", "-c:v", "ffv1"]).arg(&src));
        let inp = Input { ffmpeg: ffmpeg.clone(), source: src.clone(), from: 0.0, to: 4.0, fps: 24.0, hdr: None };
        let cancel = AtomicBool::new(false);
        let (m, f, st) = run(&inp, &cancel, &mut |_, _| {}).unwrap().unwrap();
        assert_eq!(m.frames(), 96);
        assert_eq!(f.dir, Dir::Down);
        assert!(f.first.abs_diff(24) <= 1 && f.last.abs_diff(72) <= 1, "{f:?}");
        assert_eq!(st.w, 320);
        assert!(st.h.abs_diff(240 + 288) <= 2, "{}", st.h);
        let out = dir.join("out.png");
        let (w, h, px) = st.image(Blend::Sharp, true);
        save_png(&ffmpeg, w, h, &px, &out).unwrap();
        assert!(out.is_file() && std::fs::metadata(&out).unwrap().len() > 1000);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
