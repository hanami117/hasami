//! Analysis helpers: scene cuts (ffmpeg `scdet`), loud sections (from the waveform peaks) and
//! black bars (ffmpeg `cropdetect`). Results are suggestions: markers on the ruler, ranges the
//! user can turn into clips, a crop the user can still adjust.

use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::collections::VecDeque;
use std::sync::{Mutex, mpsc};
use std::time::Instant;

use crate::jobs::{RunEnd, run_child};
use crate::probe::HdrKind as Hdr;
use crate::project::Crop;

/// `scdet`'s threshold (0–100): the default 10 finds hard cuts without firing on motion. On
/// its own it also fires on effects and on drawings that change a lot (anime): a fast gag gave
/// 49 "cuts" in 50 s, most a few frames apart. [`refine_cuts`] makes those one cut.
pub const SCENE_THRESHOLD: f64 = 10.0;
/// Cuts closer than this (seconds) are one change: a burst of effect frames, a flash, a
/// shaky drawing. The shortest shot a cut list holds.
pub const MIN_SHOT: f64 = 0.4;
/// A burst of cuts whose picture after it is this close to the one before it (the
/// [`FrameSig`] distance) is a flash: no cut at all. Frames inside one shot sit near 0.01;
/// two shots of the same room, 0.15 and up.
pub const FLASH_SIM: f32 = 0.06;

/// A source longer than this is scanned in parallel chunks.
pub const CHUNK_MIN_LEN: f64 = 120.0;
/// How much of the neighbour each chunk reads, so its first frames have a frame before them.
pub const CHUNK_OVERLAP: f64 = 1.0;
/// The width the detector looks at.
const SCAN_WIDTH: u32 = 320;
/// The activity curve's resolution, in seconds.
pub const ACTIVITY_STEP: f64 = 0.25;
/// A scene shorter than this makes no clip of its own.
pub const SCENE_CLIP_MIN: f64 = 1.5;

/// How a scene scan runs. The result does not depend on it (the cuts agree to a frame).
///
/// Measured on a 4 min 4K file (RTX 4070 Super, 12 threads): ffmpeg's CPU decode already uses
/// every core, so more CPU chunks gain nothing (12.8 s one, 14.0 s four); the card alone
/// is slower on H.264 (28.5 s) and about even on HEVC (11.6 s); the card and the CPU together
/// take one share each from a queue of chunks and finish in 7.4 s (H.264) and 6.2 s (HEVC).
/// So the card only ever works beside the CPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScanOpts {
    /// Let the NVIDIA card (`-hwaccel cuda`, `scale_cuda`) take chunks too, on a source longer
    /// than [`CHUNK_MIN_LEN`]. A card run that fails is done again on the CPU.
    pub gpu: bool,
    /// CPU workers taking chunks of a long source; 0 = one (more only compete for the same
    /// cores).
    pub jobs: usize,
}

impl Default for ScanOpts {
    fn default() -> Self {
        // No CUDA on macOS: the CPU only there.
        ScanOpts { gpu: !cfg!(target_os = "macos"), jobs: 0 }
    }
}

impl ScanOpts {
    pub(crate) fn cpu_workers(self) -> usize {
        if self.jobs == 0 { 1 } else { self.jobs.min(8) }
    }

    /// How many chunks `len` seconds are cut into: one (the whole stretch) up to
    /// [`CHUNK_MIN_LEN`] or when nothing would work in parallel; else chunks of 30–90 s (a
    /// sixth of the stretch): small enough for the faster worker to take more of them, big
    /// enough that the frames each one decodes again from its keyframe stay a small part.
    pub fn chunks_for(self, len: f64) -> usize {
        let parallel = (self.gpu && !GPU_SCAN_BROKEN.load(Ordering::Relaxed)) || self.cpu_workers() > 1;
        if len <= CHUNK_MIN_LEN || !parallel {
            return 1;
        }
        let each = (len / 6.0).clamp(30.0, 90.0);
        (len / each).ceil() as usize
    }
}

/// Set once a card run failed and the CPU run of the same chunk worked: the card is left out
/// for the rest of the session.
static GPU_SCAN_BROKEN: AtomicBool = AtomicBool::new(false);

pub(crate) fn gpu_broken() -> bool {
    GPU_SCAN_BROKEN.load(Ordering::Relaxed)
}

/// How the card is used for one ffmpeg run, from the quickest to the most forgiving. A source
/// that one way can't do (10-bit HEVC with HDR10 or Dolby Vision, an odd picture size) is tried
/// the next way, and the way that worked is remembered for that source ([`try_chains`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CardChain {
    /// Decode and shrink on the card, and turn it into 8-bit NV12 there (the 8-bit path).
    Nv12,
    /// Decode and shrink on the card, keep its own format (`p010` for 10-bit), and make it
    /// 8-bit on the CPU, at the small size.
    Native,
    /// Decode on the card only; the whole picture is downloaded and the CPU shrinks it.
    DecodeOnly,
}

impl CardChain {
    const ALL: [CardChain; 3] = [CardChain::Nv12, CardChain::Native, CardChain::DecodeOnly];

    /// Always with `-hwaccel_output_format cuda`: without it ffmpeg quietly decodes on the CPU
    /// when the card refuses the stream, and a "card" run would be a slow CPU run.
    fn decode_args(self) -> &'static [&'static str] {
        &["-hwaccel", "cuda", "-hwaccel_output_format", "cuda"]
    }

    fn label(self) -> &'static str {
        match self {
            CardChain::Nv12 => "shrink to NV12 on the card",
            CardChain::Native => "shrink on the card, 8-bit on the CPU",
            CardChain::DecodeOnly => "decode on the card, shrink on the CPU",
        }
    }
}

/// Which sources are HDR, from their probe: the analysis tone-maps those to SDR before it looks
/// at them (`scdet` on dim, flat PQ frames sees no cuts). Set by whoever probes the file.
static HDR_SOURCES: Mutex<Vec<(std::path::PathBuf, Hdr)>> = Mutex::new(Vec::new());

/// Tells the analysis whether `source` is HDR (`None`: SDR).
pub fn set_hdr(source: &Path, hdr: Option<Hdr>) {
    if let Ok(mut m) = HDR_SOURCES.lock() {
        m.retain(|(p, _)| p != source);
        if let Some(h) = hdr {
            if m.len() >= 32 {
                m.remove(0);
            }
            m.push((source.to_path_buf(), h));
        }
    }
}

pub fn hdr_of(source: &Path) -> Option<Hdr> {
    HDR_SOURCES.lock().ok()?.iter().find(|(p, _)| p == source).map(|(_, h)| *h)
}

/// HDR → SDR at the small size, in software (zimg): linear light, BT.709 primaries, Hable, back
/// to BT.709 8-bit. The input is spelled out because Blu-ray remuxes are not always tagged.
pub fn tonemap_filter(hdr: Hdr) -> String {
    let tin = match hdr {
        Hdr::Pq => "smpte2084",
        Hdr::Hlg => "arib-std-b67",
    };
    format!("format=yuv420p10le,zscale=tin={tin}:pin=bt2020:min=bt2020nc:rin=tv:t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv,format=yuv420p")
}

/// The filters that shrink the picture to `width` and then run `tail`, for a way of using the card
/// and, for an HDR source, with the tone-mapping after the shrink. The card never tone-maps (no
/// `tonemap_cuda` in ffmpeg): it shrinks, and the CPU maps the small picture.
fn shrink_filter(chain: Option<CardChain>, width: u32, hdr: Option<Hdr>, tail: &str) -> String {
    let tone = hdr.map_or(String::new(), |h| format!("{},", tonemap_filter(h)));
    // `hwdownload` takes exactly the format the card holds the picture in: nv12 for 8-bit, p010le
    // for 10-bit (a list of formats, or a wrong one, is "Invalid output format … for hwframe
    // download"). HDR is 10-bit; an 8-bit source never gets past the first chain.
    match chain {
        // An HDR picture can't take the 8-bit shortcut: it would be cut to 8 bits still in PQ.
        Some(CardChain::Nv12) if hdr.is_none() => format!("scale_cuda={width}:-2:format=nv12,hwdownload,format=nv12,{tail}"),
        // No `format=` on the card: the 10-bit picture is shrunk as it is.
        Some(CardChain::Nv12 | CardChain::Native) if hdr.is_some() => format!("scale_cuda={width}:-2,hwdownload,format=p010le,{tone}{tail}"),
        Some(CardChain::Native) => format!("scale_cuda={width}:-2,hwdownload,format=p010le,format=yuv420p,{tail}"),
        Some(CardChain::DecodeOnly) if hdr.is_some() => format!("hwdownload,format=p010le,scale={width}:-2:flags=fast_bilinear,{tone}{tail}"),
        Some(CardChain::DecodeOnly) => format!("hwdownload,format=nv12,scale={width}:-2:flags=fast_bilinear,{tail}"),
        None => format!("scale={width}:-2:flags=fast_bilinear,{tone}{tail}"),
        Some(CardChain::Nv12) => unreachable!("covered by the first two arms"),
    }
}

/// The way that worked, per source, so the next chunk starts there.
static CHAIN_MEMORY: Mutex<Vec<(std::path::PathBuf, CardChain)>> = Mutex::new(Vec::new());

fn remembered(source: &Path) -> Option<CardChain> {
    CHAIN_MEMORY.lock().ok()?.iter().find(|(p, _)| p == source).map(|(_, c)| *c)
}

fn remember(source: &Path, chain: CardChain) {
    if let Ok(mut m) = CHAIN_MEMORY.lock() {
        match m.iter_mut().find(|(p, _)| p == source) {
            Some(e) => e.1 = chain,
            None => {
                if m.len() >= 16 {
                    m.remove(0);
                }
                m.push((source.to_path_buf(), chain));
            }
        }
    }
}

/// Runs `run` with the CPU (`gpu` false), or with each way of using the card in turn until one
/// works, starting at the one that worked for this source before. A way that fails is logged
/// with ffmpeg's own reason; when all fail the error lists them all (the caller then falls back
/// to the CPU).
fn try_chains<T>(source: &Path, gpu: bool, run: impl FnMut(Option<CardChain>) -> Result<Option<T>, String>) -> Result<Option<T>, String> {
    try_chains_for(source, gpu, false, run)
}

/// [`try_chains`]; `hdr` leaves out the 8-bit shortcut, which can't tone-map.
fn try_chains_for<T>(source: &Path, gpu: bool, hdr: bool, mut run: impl FnMut(Option<CardChain>) -> Result<Option<T>, String>) -> Result<Option<T>, String> {
    if !gpu {
        return run(None);
    }
    let all = &CardChain::ALL[usize::from(hdr)..];
    let first = remembered(source).and_then(|c| all.iter().position(|x| *x == c)).unwrap_or(0);
    let mut reasons = Vec::new();
    for chain in all[first..].iter().copied() {
        match run(Some(chain)) {
            Ok(v) => {
                remember(source, chain);
                return Ok(v);
            }
            Err(e) => {
                crate::log::info(format!("card chain ({}) failed: {e}", chain.label()));
                reasons.push((chain.label(), e));
            }
        }
    }
    // The same reason every time (no card, no driver): say it once.
    if let Some((_, e)) = reasons.first()
        && reasons.iter().all(|(_, x)| x == e)
    {
        return Err(format!("{e} (all {} ways of using the card failed)", reasons.len()));
    }
    Err(reasons.iter().map(|(w, e)| format!("{w}: {e}")).collect::<Vec<_>>().join("; "))
}

/// Runs `run(chain, hdr)` the way [`try_chains_for`] says, tone-mapping when the source is HDR.
/// When the tone-mapping itself fails (an ffmpeg without zimg) the run is done again without.
fn with_tonemap<T>(source: &Path, gpu: bool, mut run: impl FnMut(Option<CardChain>, Option<Hdr>) -> Result<Option<T>, String>) -> Result<Option<T>, String> {
    let Some(hdr) = hdr_of(source) else { return try_chains(source, gpu, |c| run(c, None)) };
    // With the tone-mapping failing on every way, the card is not the culprit: look at the CPU.
    let first = try_chains_for(source, gpu, true, |c| run(c, Some(hdr)));
    match first {
        Err(e) if gpu => Err(e),
        Err(e) => {
            crate::log::info(format!("tone-mapping failed ({e}); looking at the picture as it is"));
            run(None, None)
        }
        ok => ok,
    }
}

/// Why an ffmpeg run failed, from the end of its stderr: its own first complaints, not the
/// generic "Conversion failed!" it ends with. Progress lines and the long format lists are left out.
pub(crate) fn failure_reason(tail: &str, code: Option<i32>) -> String {
    const GENERIC: [&str; 7] = ["Conversion failed", "Error reinitializing filters", "Task finished with error", "Terminating thread", "Could not open encoder before EOF", "Nothing was written", "Error while filtering"];
    let progress = |l: &str| l.split_once('=').is_some_and(|(k, v)| !k.is_empty() && k.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') && !v.contains(' '));
    let mut why: Vec<String> = Vec::new();
    for l in tail.lines() {
        let t = l.trim();
        // Strip the "[hevc @ 0x55…] " prefix: its address changes every run.
        let t = t.strip_prefix('[').and_then(|r| r.split_once("] ")).map_or(t, |(who, rest)| if who.contains(" @ ") { rest } else { t });
        let long_list = l.starts_with(' ') || t.starts_with("Pixel formats") || t.starts_with("Link '");
        if t.is_empty() || progress(t) || long_list || GENERIC.iter().any(|g| t.starts_with(g)) {
            continue;
        }
        let t: String = t.chars().take(160).collect();
        if !why.contains(&t) {
            why.push(t);
        }
        if why.len() == 2 {
            break;
        }
    }
    if why.is_empty() { format!("ffmpeg stopped (exit code {})", code.map_or("?".into(), |c| c.to_string())) } else { why.join(" / ") }
}

/// ffmpeg arguments that print `lavfi.scd.time=SECONDS` per scene cut and the frame difference
/// (`lavfi.scd.mafd`) of every frame on stdout, and `-progress` lines on stderr, for `len`
/// seconds from `start` (`None` = to the end). The picture is shrunk first: the detector
/// doesn't need more. Times printed are relative to `start`.
pub fn scene_args(source: &Path, threshold: f64, start: f64, len: Option<f64>, gpu: bool) -> Vec<String> {
    scene_args_on(source, threshold, start, len, gpu.then_some(CardChain::Nv12), None)
}

/// [`scene_args`] with the way the card is used spelled out (`None` = the CPU does it all).
pub fn scene_args_on(source: &Path, threshold: f64, start: f64, len: Option<f64>, chain: Option<CardChain>, hdr: Option<Hdr>) -> Vec<String> {
    let scdet = format!("signalstats,scdet=threshold={threshold},metadata=mode=print:file=-");
    let vf = shrink_filter(chain, SCAN_WIDTH, hdr, &scdet);
    let mut a: Vec<String> = ["-hide_banner", "-nostdin", "-loglevel", "error", "-nostats", "-progress", "pipe:2"].map(String::from).to_vec();
    if let Some(c) = chain {
        a.extend(c.decode_args().iter().map(|x| x.to_string()));
    }
    if start > 0.0 {
        a.extend(["-ss".to_string(), format!("{start:.3}")]);
    }
    if let Some(l) = len {
        a.extend(["-t".to_string(), format!("{l:.3}")]);
    }
    a.push("-i".into());
    a.push(source.to_string_lossy().into_owned());
    a.extend(["-map", "0:v:0", "-an", "-sn", "-dn", "-vf", &vf, "-f", "null", "-"].map(String::from));
    a
}

/// `lavfi.scd.time=7.25` → 7.25.
pub fn parse_scene_line(line: &str) -> Option<f64> {
    line.trim().strip_prefix("lavfi.scd.time=")?.trim().parse().ok().filter(|t: &f64| t.is_finite() && *t >= 0.0)
}

/// Reads the detector's lines: the cuts, and each frame's difference with the one before
/// (cut frames left out: they say a change, not how busy the scene is).
#[derive(Default)]
struct ScanLines {
    pts: f64,
    mafd: f64,
    cuts: Vec<f64>,
    frames: Vec<(f64, f32)>,
    /// Every frame's `(time, score)`, cut frames too (the soft edges of "Clip this scene").
    scores: Vec<(f64, f32)>,
    /// Every frame's colour signature (`signalstats`), for telling scenes apart.
    sigs: Vec<FrameSig>,
    stats: [f32; SIG_LEN],
    depth: f32,
}

/// The `signalstats` keys a [`FrameSig`] holds, in order.
const SIG_KEYS: [&str; SIG_LEN] = ["YAVG", "UAVG", "VAVG", "YLOW", "YHIGH", "ULOW", "UHIGH", "VLOW", "VHIGH", "SATAVG"];
pub const SIG_LEN: usize = 10;

/// One frame's look, cheaply: its `scdet` score and the averages and spread of its brightness
/// and colour (`signalstats`), each 0–1 whatever the bit depth.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameSig {
    pub t: f64,
    pub score: f32,
    pub sig: [f32; SIG_LEN],
}

/// How far apart two looks are (the sum of the differences).
pub fn sig_dist(a: &[f32; SIG_LEN], b: &[f32; SIG_LEN]) -> f32 {
    a.iter().zip(b).map(|(x, y)| (x - y).abs()).sum()
}

/// The mean look of the frames in `a..b` (`frames` sorted); `None` with no frame there.
pub fn mean_sig(frames: &[FrameSig], a: f64, b: f64) -> Option<[f32; SIG_LEN]> {
    let lo = frames.partition_point(|f| f.t < a);
    let hi = frames.partition_point(|f| f.t < b);
    if hi <= lo {
        return None;
    }
    let mut m = [0f32; SIG_LEN];
    for f in &frames[lo..hi] {
        for (x, v) in m.iter_mut().zip(&f.sig) {
            *x += v;
        }
    }
    let n = (hi - lo) as f32;
    Some(m.map(|x| x / n))
}

/// The cuts worth keeping from `scdet`'s raw ones (sorted): a burst of cuts closer than
/// [`MIN_SHOT`] to each other is one change, `(first, last)`; a burst whose picture comes back
/// (a flash, an effect over the same shot: [`FLASH_SIM`]) is none. `frames` (sorted, may be
/// empty) give the looks.
pub fn refine_cuts(raw: &[f64], frames: &[FrameSig]) -> Vec<(f64, f64)> {
    let mut bursts: Vec<(f64, f64, usize)> = Vec::new();
    for &c in raw {
        match bursts.last_mut() {
            Some(b) if c - b.1 < MIN_SHOT => {
                b.1 = c;
                b.2 += 1;
            }
            _ => bursts.push((c, c, 1)),
        }
    }
    bursts
        .into_iter()
        .filter(|&(a, b, n)| {
            if n < 2 {
                return true;
            }
            // The look just before the burst and just after it.
            match (mean_sig(frames, a - 0.3, a - 0.01), mean_sig(frames, b + 0.01, b + 0.3)) {
                (Some(p), Some(q)) => sig_dist(&p, &q) >= FLASH_SIM,
                _ => true,
            }
        })
        .map(|(a, b, _)| (a, b))
        .collect()
}

impl ScanLines {
    fn feed(&mut self, line: &str, threshold: f64) {
        let line = line.trim();
        if let Some(t) = parse_scene_line(line) {
            self.cuts.push(t);
        } else if let Some(rest) = line.strip_prefix("lavfi.signalstats.") {
            if let Some((k, v)) = rest.split_once('=')
                && let Ok(v) = v.trim().parse::<f32>()
            {
                if k == "YBITDEPTH" {
                    self.depth = v;
                } else if let Some(i) = SIG_KEYS.iter().position(|x| *x == k) {
                    self.stats[i] = v;
                }
            }
        } else if let Some(rest) = line.strip_prefix("frame:") {
            if let Some(t) = rest.split("pts_time:").nth(1).and_then(|v| v.trim().parse::<f64>().ok()) {
                self.pts = t;
            }
        } else if let Some(v) = line.strip_prefix("lavfi.scd.mafd=") {
            self.mafd = v.trim().parse().unwrap_or(0.0);
        } else if let Some(score) = line.strip_prefix("lavfi.scd.score=").and_then(|v| v.trim().parse::<f64>().ok()) {
            if score.is_finite() {
                self.scores.push((self.pts, score as f32));
                // The values are in the picture's own range (0–255, 0–1023…).
                let top = if self.depth >= 1.0 { 2f32.powf(self.depth) - 1.0 } else { 255.0 };
                self.sigs.push(FrameSig { t: self.pts, score: score as f32, sig: self.stats.map(|v| v / top) });
            }
            if score < threshold && self.mafd.is_finite() {
                self.frames.push((self.pts, self.mafd as f32));
            }
        }
    }
}

/// One stretch of the source scanned by one ffmpeg.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Chunk {
    /// The seconds this chunk answers for (cuts and frames outside are dropped).
    pub own: (f64, f64),
    /// The seconds it reads: `own` plus a little before it, so its first frame has a neighbour.
    pub read: (f64, f64),
}

/// Splits `start..end` into `n` chunks of equal length.
pub fn chunk_plan(start: f64, end: f64, n: usize) -> Vec<Chunk> {
    let n = n.max(1);
    let len = (end - start).max(0.0);
    (0..n)
        .map(|i| {
            let a = start + len * i as f64 / n as f64;
            let b = if i + 1 == n { end } else { start + len * (i + 1) as f64 / n as f64 };
            let from = if i == 0 { a } else { (a - CHUNK_OVERLAP).max(start) };
            Chunk { own: (a, b), read: (from, b) }
        })
        .collect()
}

/// How busy a source is over time: the mean frame difference in bins of [`ACTIVITY_STEP`]
/// seconds, from `start`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Activity {
    pub start: f64,
    pub bins: Vec<f32>,
}

impl Activity {
    fn from_frames(start: f64, end: f64, frames: &[(f64, f32)]) -> Activity {
        let n = (((end - start) / ACTIVITY_STEP).ceil() as usize).max(1);
        let (mut sum, mut count) = (vec![0f32; n], vec![0u32; n]);
        for (t, v) in frames {
            let i = ((t - start) / ACTIVITY_STEP).floor();
            if i >= 0.0 && (i as usize) < n {
                sum[i as usize] += v;
                count[i as usize] += 1;
            }
        }
        // Bins with no frame (a gap, or cut frames only) take their neighbour's value.
        let mut bins = vec![0f32; n];
        let mut last = None;
        for i in 0..n {
            if count[i] > 0 {
                bins[i] = sum[i] / count[i] as f32;
                last = Some(bins[i]);
            } else if let Some(l) = last {
                bins[i] = l;
            }
        }
        if let Some(first) = bins.iter().zip(&count).find(|(_, c)| **c > 0).map(|(b, _)| *b) {
            for (b, c) in bins.iter_mut().zip(&count) {
                if *c > 0 {
                    break;
                }
                *b = first;
            }
        }
        Activity { start, bins }
    }

    /// The mean activity over `a..b`.
    pub fn mean(&self, a: f64, b: f64) -> f32 {
        let lo = (((a - self.start) / ACTIVITY_STEP).floor().max(0.0) as usize).min(self.bins.len());
        let hi = (((b - self.start) / ACTIVITY_STEP).ceil().max(0.0) as usize).clamp(lo, self.bins.len());
        if hi == lo { 0.0 } else { self.bins[lo..hi].iter().sum::<f32>() / (hi - lo) as f32 }
    }

    /// The seconds covered.
    pub fn end(&self) -> f64 {
        self.start + self.bins.len() as f64 * ACTIVITY_STEP
    }
}

/// What a scene scan found in `range`.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneScan {
    /// The seconds scanned.
    pub range: (f64, f64),
    /// Cut times (absolute, sorted).
    pub cuts: Vec<f64>,
    pub activity: Activity,
}

/// What one chunk found (absolute times): cut times, `(time, frame difference)` of its
/// frames, and `(time, scdet score)` of every frame.
pub(crate) struct ChunkFrames {
    pub cuts: Vec<f64>,
    pub frames: Vec<(f64, f32)>,
    pub scores: Vec<(f64, f32)>,
    pub sigs: Vec<FrameSig>,
}

/// One ffmpeg over one chunk. `Ok(None)` when cancelled.
pub(crate) fn scan_chunk(ffmpeg: &Path, source: &Path, ch: Chunk, gpu: bool, cancel: &AtomicBool, on_progress: &mut dyn FnMut(f32)) -> Result<Option<ChunkFrames>, String> {
    with_tonemap(source, gpu, |chain, hdr| scan_chunk_on(ffmpeg, source, ch, chain, hdr, cancel, on_progress))
}

fn scan_chunk_on(ffmpeg: &Path, source: &Path, ch: Chunk, chain: Option<CardChain>, hdr: Option<Hdr>, cancel: &AtomicBool, on_progress: &mut dyn FnMut(f32)) -> Result<Option<ChunkFrames>, String> {
    let len = (ch.read.1 - ch.read.0).max(0.0);
    let mut cmd = Command::new(ffmpeg);
    cmd.args(scene_args_on(source, SCENE_THRESHOLD, ch.read.0, Some(len), chain, hdr));
    let mut lines = ScanLines::default();
    let res = run_child(cmd, cancel, |line, is_err| {
        if is_err {
            if let Some(us) = line.strip_prefix("out_time_us=").and_then(|v| v.trim().parse::<f64>().ok())
                && len > 0.0
            {
                on_progress((us / 1e6 / len).clamp(0.0, 1.0) as f32);
            }
        } else {
            lines.feed(line, SCENE_THRESHOLD);
        }
    });
    match res {
        Err(e) => Err(format!("ffmpeg: {e}")),
        Ok((RunEnd::Cancelled, _)) => Ok(None),
        Ok((RunEnd::Failed(code), tail)) => Err(failure_reason(&tail, code)),
        Ok((RunEnd::Ok, _)) => {
            // The times are relative to where this chunk started reading.
            let off = ch.read.0;
            let cuts = lines.cuts.into_iter().map(|t| t + off).collect();
            let frames = lines.frames.into_iter().map(|(t, v)| (t + off, v)).collect();
            let scores = lines.scores.into_iter().map(|(t, v)| (t + off, v)).collect();
            let sigs = lines.sigs.into_iter().map(|f| FrameSig { t: f.t + off, ..f }).collect();
            Ok(Some(ChunkFrames { cuts, frames, scores, sigs }))
        }
    }
}

/// Whether the card should take the next chunk of the queue: only when it would finish it no
/// later than the CPU workers finish everything else (the card is the slower worker on some
/// codecs, and a late chunk on it holds the whole scan up). The first chunk is taken to
/// measure it, unless it is one of the last few.
fn card_may_take(queue: &VecDeque<usize>, chunks: &[Chunk], rates: &Mutex<[Option<f64>; 2]>, cpu_workers: usize) -> bool {
    let Some(&next) = queue.front() else { return false };
    let [cpu, card] = rates.lock().map_or([None, None], |r| *r);
    let len = chunks[next].read.1 - chunks[next].read.0;
    match (cpu, card) {
        (Some(cpu), Some(card)) => {
            let others = (queue.len() - 1) as f64;
            card * len <= others * cpu * len / cpu_workers.max(1) as f64
        }
        _ => queue.len() >= 3,
    }
}

/// Works through `chunks` with the CPU workers and, when `use_gpu`, the card beside them: each
/// takes the next chunk of a shared queue (the card only when it would finish no later than
/// the CPU, see [`card_may_take`]). `scan(chunk, on_card, progress)` does one chunk. A card run
/// that fails is given back to the CPU and the card is left out for the session. The results
/// come back in chunk order; `Ok(None)` when cancelled. `on_progress` gets 0–1.
/// One chunk's work: the chunk, whether it runs on the card, and a progress callback.
type ChunkJob<'a, T> = &'a (dyn Fn(Chunk, bool, &mut dyn FnMut(f32)) -> Result<Option<T>, String> + Sync);

pub(crate) fn run_queue<T: Send>(
    chunks: &[Chunk],
    use_gpu: bool,
    cpu_workers: usize,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(f32),
    scan: ChunkJob<T>,
) -> Result<Option<Vec<T>>, String> {
    let n = chunks.len();
    let weights: Vec<f64> = chunks.iter().map(|c| (c.read.1 - c.read.0).max(0.001)).collect();
    let total: f64 = weights.iter().sum();
    let cpu_workers = cpu_workers.clamp(1, n.max(1));
    let queue = Mutex::new((0..n).collect::<VecDeque<usize>>());
    // How long each side took per second of footage on its last chunk: [CPU, card].
    let rates: Mutex<[Option<f64>; 2]> = Mutex::new([None, None]);
    let results: Mutex<Vec<Option<T>>> = Mutex::new((0..n).map(|_| None).collect());
    let failed: Mutex<Option<String>> = Mutex::new(None);
    let gpu_failed = AtomicBool::new(false);
    let work = |card: bool, tx: mpsc::Sender<(usize, f32)>| {
        loop {
            if cancel.load(Ordering::SeqCst) || failed.lock().is_ok_and(|f| f.is_some()) {
                return;
            }
            let next = {
                let Ok(mut q) = queue.lock() else { return };
                if card && !card_may_take(&q, chunks, &rates, cpu_workers) { None } else { q.pop_front() }
            };
            let Some(i) = next else { return };
            let t2 = tx.clone();
            let began = Instant::now();
            let res = scan(chunks[i], card, &mut move |f| {
                let _ = t2.send((i, f));
            });
            match res {
                Ok(Some(out)) => {
                    if let Ok(mut r) = rates.lock() {
                        // Wall seconds per second of footage, as this worker saw it.
                        r[usize::from(card)] = Some(began.elapsed().as_secs_f64() / (chunks[i].read.1 - chunks[i].read.0).max(0.001));
                    }
                    if let Ok(mut r) = results.lock() {
                        r[i] = Some(out);
                    }
                }
                Ok(None) => return,
                Err(e) if card => {
                    // The card can't do this file: give the chunk back and stop using it.
                    crate::log::info(format!("analysis on the card failed ({e}); using the CPU"));
                    gpu_failed.store(true, Ordering::SeqCst);
                    if let Ok(mut q) = queue.lock() {
                        q.push_front(i);
                    }
                    return;
                }
                Err(e) => {
                    if let Ok(mut f) = failed.lock() {
                        f.get_or_insert(e);
                    }
                    return;
                }
            }
        }
    };
    std::thread::scope(|sc| {
        let (tx, rx) = mpsc::channel::<(usize, f32)>();
        let mut handles = Vec::new();
        for k in 0..cpu_workers + usize::from(use_gpu) {
            let (card, tx) = (use_gpu && k == 0, tx.clone());
            let work = &work;
            handles.push(sc.spawn(move || work(card, tx)));
        }
        drop(tx);
        let mut done = vec![0f64; n];
        for (i, f) in rx {
            done[i] = f64::from(f);
            on_progress(((0..n).map(|k| done[k] * weights[k]).sum::<f64>() / total).clamp(0.0, 1.0) as f32);
        }
        for h in handles {
            let _ = h.join();
        }
    });
    if gpu_failed.load(Ordering::SeqCst) {
        GPU_SCAN_BROKEN.store(true, Ordering::Relaxed);
    }
    if let Some(e) = failed.into_inner().ok().flatten() {
        return Err(e);
    }
    if cancel.load(Ordering::SeqCst) {
        return Ok(None);
    }
    let mut outs = results.into_inner().map_err(|_| "the analysis crashed".to_string())?;
    // A chunk is missing when the card gave up on it after the CPU workers had run out of work
    // and left (the card tries several ways first, which takes a moment): the CPU does it here.
    for i in 0..n {
        if outs[i].is_none() {
            match scan(chunks[i], false, &mut |_| {})? {
                Some(out) => outs[i] = Some(out),
                None => return Ok(None),
            }
        }
    }
    if n > 0 {
        on_progress(1.0);
    }
    outs.into_iter().map(|o| o.ok_or_else(|| "the analysis stopped early".to_string())).collect::<Result<Vec<T>, String>>().map(Some)
}

/// Scans `range` (seconds) of `source` for scene cuts and activity. A long stretch is cut into
/// chunks that the CPU and the card work through side by side (see [`ScanOpts`]);
/// `on_progress` gets 0–1 over all of them. `Ok(None)` when cancelled. Blocks: run it on a
/// worker thread.
pub fn scan_scenes(ffmpeg: &Path, source: &Path, range: (f64, f64), opts: ScanOpts, cancel: &AtomicBool, mut on_progress: impl FnMut(f32)) -> Result<Option<SceneScan>, String> {
    let (start, end) = (range.0.max(0.0), range.1.max(range.0.max(0.0)));
    let chunks = chunk_plan(start, end, opts.chunks_for(end - start));
    let n = chunks.len();
    // Who works: the CPU (one or more), and the card beside it when the stretch is long.
    let use_gpu = opts.gpu && n > 1 && !GPU_SCAN_BROKEN.load(Ordering::Relaxed);
    // A full scan is background work: it waits while the user's own reads of this file run.
    let scan = |ch: Chunk, card: bool, report: &mut dyn FnMut(f32)| if crate::iogate::wait_background(source, cancel) { scan_chunk(ffmpeg, source, ch, card, cancel, report) } else { Ok(None) };
    let Some(outs) = run_queue(&chunks, use_gpu, opts.cpu_workers(), cancel, &mut on_progress, &scan)? else { return Ok(None) };
    let mut cuts = Vec::new();
    let mut frames = Vec::new();
    let mut sigs = Vec::new();
    for (i, (ch, out)) in chunks.iter().zip(outs).enumerate() {
        let ChunkFrames { cuts: out_cuts, frames: out_frames, sigs: out_sigs, .. } = out;
        // Each chunk answers for its own seconds only: the overlap belongs to the neighbour.
        let last = i + 1 == n;
        let mine = |t: f64| t >= ch.own.0 - 1e-6 && (t < ch.own.1 - 1e-6 || last);
        cuts.extend(out_cuts.into_iter().filter(|t| mine(*t)));
        frames.extend(out_frames.into_iter().filter(|(t, _)| mine(*t)));
        sigs.extend(out_sigs.into_iter().filter(|f| mine(f.t)));
    }
    cuts.sort_by(f64::total_cmp);
    cuts.dedup_by(|a, b| (*a - *b).abs() < 1e-3);
    // A cut at the very start of the stretch is its first frame, not a cut.
    cuts.retain(|t| *t > start + 1e-3);
    sigs.sort_by(|a, b| a.t.total_cmp(&b.t));
    let cuts: Vec<f64> = refine_cuts(&cuts, &sigs).into_iter().map(|(a, _)| a).collect();
    Ok(Some(SceneScan { range: (start, end), cuts, activity: Activity::from_frames(start, end, &frames) }))
}

/// Finds the scene cuts of `source` (seconds, sorted). `on_progress` gets 0–1. `Ok(None)`
/// when cancelled. Blocks: run it on a worker thread.
pub fn scenes(ffmpeg: &Path, source: &Path, duration: f64, cancel: &AtomicBool, on_progress: impl FnMut(f32)) -> Result<Option<Vec<f64>>, String> {
    // Unknown length: read to the end of the file in one piece.
    let end = if duration > 0.0 { duration } else { 1e9 };
    let opts = if duration > 0.0 { ScanOpts::default() } else { ScanOpts { jobs: 1, ..ScanOpts::default() } };
    Ok(scan_scenes(ffmpeg, source, (0.0, end), opts, cancel, on_progress)?.map(|s| s.cuts))
}

/// The clips "Clips from scenes" makes inside `range`: every scene at least
/// [`SCENE_CLIP_MIN`] long gives one clip of at most `clip_len` seconds. A scene that fits
/// is taken whole; a longer one gets the `clip_len` stretch with the most going on in it
/// (the highest mean frame difference; the one nearest the scene's middle when it is even).
pub fn scene_clips(cuts: &[f64], range: (f64, f64), activity: Option<&Activity>, clip_len: f64) -> Vec<(f64, f64)> {
    let (a, b) = range;
    let mut edges: Vec<f64> = cuts.iter().copied().filter(|t| *t > a && *t < b).collect();
    edges.sort_by(f64::total_cmp);
    edges.insert(0, a);
    edges.push(b);
    let clip_len = clip_len.max(crate::project::MIN_CLIP);
    let mut out = Vec::new();
    for w in edges.windows(2) {
        let (s0, s1) = (w[0], w[1]);
        let len = s1 - s0;
        if len < SCENE_CLIP_MIN {
            continue;
        }
        if len <= clip_len + 1e-6 {
            out.push((s0, s1));
            continue;
        }
        let first = match activity {
            Some(act) => busiest_start(act, s0, s1, clip_len),
            None => s0 + (len - clip_len) / 2.0,
        };
        out.push((first, first + clip_len));
    }
    out
}

/// The scene around `t`: from the last cut at or before it to the first cut after it; the
/// start or the end of the source (`0`, `dur`) where there is no cut.
pub fn scene_around(cuts: &[f64], t: f64, dur: f64) -> (f64, f64) {
    let a = cuts.iter().copied().filter(|c| *c <= t && *c > 0.0).fold(0.0, f64::max);
    let b = cuts.iter().copied().filter(|c| *c > t && *c < dur).fold(dur, f64::min);
    (a, b.max(a))
}

/// "Clip this scene": the clip for the scene `t` is in. A scene of at most `clip_len` is taken
/// whole; a longer one gives `clip_len` seconds centred on `t`, slid to stay inside the scene,
/// so the clip never crosses a cut.
pub fn scene_clip_at(cuts: &[f64], t: f64, dur: f64, clip_len: f64) -> (f64, f64) {
    let (a, b) = scene_around(cuts, t, dur);
    let len = clip_len.max(crate::project::MIN_CLIP);
    if b - a <= len + 1e-6 {
        return (a, b);
    }
    let first = (t - len / 2.0).clamp(a, b - len);
    (first, first + len)
}

/// The start of the `len`-second stretch of `s0..s1` with the highest mean activity.
fn busiest_start(act: &Activity, s0: f64, s1: f64, len: f64) -> f64 {
    let mid = s0 + (s1 - s0 - len) / 2.0;
    let steps = (((s1 - s0 - len) / ACTIVITY_STEP).floor() as usize).max(1);
    let mut best = (f32::MIN, mid);
    for i in 0..=steps {
        let t = (s0 + i as f64 * ACTIVITY_STEP).min(s1 - len);
        let m = act.mean(t, t + len);
        // A clearly busier stretch wins; a tie goes to the one nearer the middle.
        let better = m > best.0 + 1e-4 || (m > best.0 - 1e-4 && (t - mid).abs() < (best.1 - mid).abs());
        if better {
            best = (m, t);
        }
    }
    best.1
}

/// The width the picture is shrunk to first, cheaply (`fast_bilinear`), before the proper
/// shrink to [`CENTRE_WIDTH`]: decoding a 4K frame and scaling it with the default filter was
/// most of the cost.
const CENTRE_PRE_WIDTH: u32 = 640;
/// The width `thumbnail` compares frames at.
const CENTRE_WIDTH: u32 = 160;

/// ffmpeg arguments that log the frame `thumbnail` picks from every `n` frames (a small
/// copy of the picture): WebmGenerator's "scene centres". The picks are on stderr as
/// `… frame id #N (pts_time=T) selected from a set of N images`. The picture is shrunk in two
/// steps (a quick one to 640 wide, then 160 as before), on the card with `gpu`.
pub fn centre_args(source: &Path, start: f64, len: Option<f64>, n: u32, gpu: bool) -> Vec<String> {
    centre_args_on(source, start, len, n, gpu.then_some(CardChain::Nv12), None)
}

/// [`centre_args`] with the way the card is used spelled out (`None` = the CPU does it all).
pub fn centre_args_on(source: &Path, start: f64, len: Option<f64>, n: u32, chain: Option<CardChain>, hdr: Option<Hdr>) -> Vec<String> {
    let thumb = format!("scale={CENTRE_WIDTH}:-2,thumbnail=n={n}");
    let vf = shrink_filter(chain, CENTRE_PRE_WIDTH, hdr, &thumb);
    let mut a: Vec<String> = ["-hide_banner", "-nostdin", "-loglevel", "info", "-nostats", "-progress", "pipe:1"].map(String::from).to_vec();
    if let Some(c) = chain {
        a.extend(c.decode_args().iter().map(|x| x.to_string()));
    }
    if start > 0.0 {
        a.extend(["-ss".to_string(), format!("{start:.4}")]);
    }
    if let Some(l) = len {
        a.extend(["-t".to_string(), format!("{l:.4}")]);
    }
    a.push("-i".into());
    a.push(source.to_string_lossy().into_owned());
    a.extend(["-map", "0:v:0", "-an", "-sn", "-dn", "-vf", &vf, "-f", "null", "-"].map(String::from));
    a
}

/// `[Parsed_thumbnail_1 @ 0x…] frame id #4 (pts_time=0.400000) selected from a set of 10
/// images` → 0.4.
pub fn parse_centre_line(line: &str) -> Option<f64> {
    if !line.contains("selected from a set of") {
        return None;
    }
    let rest = line.split("(pts_time=").nth(1)?;
    rest.split(')').next()?.trim().parse().ok().filter(|t: &f64| t.is_finite() && *t >= 0.0)
}

/// How many frames `thumbnail` looks at for one pick: three clip lengths, as WebmGenerator
/// does (so there is about one centre for every three clips of footage), at most 20 000
/// (it keeps them in memory).
pub fn centre_batch(fps: f64, clip_len: f64) -> u32 {
    let fps = if fps > 0.0 { fps } else { 30.0 };
    ((fps * clip_len * 3.0).round() as u32).clamp(2, 20_000)
}

/// How `range` is cut for [`representative_centres`]. `thumbnail` picks one frame per `n`
/// frames counted from where the input starts, so a chunk must start exactly on a window
/// boundary (half a frame early, so the boundary frame is the first one it keeps) and hold whole
/// windows, or its picks would differ from one long run. Windows are counted in frames at the
/// stream's rate, so a source with a changing rate may pick slightly differently when split.
/// One chunk (the whole range) up to [`CHUNK_MIN_LEN`], when the rate is unknown, or when
/// there is only one window.
pub fn centre_plan(range: (f64, f64), fps: f64, clip_len: f64, opts: ScanOpts) -> Vec<Chunk> {
    let (start, end) = (range.0.max(0.0), range.1.max(range.0.max(0.0)));
    let whole = vec![Chunk { own: (start, end), read: (start, end) }];
    let len = end - start;
    if fps <= 0.0 || len <= 0.0 || end >= 1e8 || opts.chunks_for(len) == 1 {
        return whole;
    }
    let n = f64::from(centre_batch(fps, clip_len));
    let window = n / fps;
    // The first frame the run keeps, and how many windows the range holds from it.
    let first = (start * fps - 1e-6).ceil() / fps;
    let windows = (((end - first) * fps - 1e-6) / n).ceil().max(1.0) as usize;
    // Chunks of 30–90 s (a sixth of the stretch), in whole windows.
    let per = (((len / 6.0).clamp(30.0, 90.0) / window).round() as usize).max(1);
    let chunks = windows.div_ceil(per);
    if chunks < 2 {
        return whole;
    }
    let edge = |w: usize| first + w as f64 * window - 0.5 / fps;
    (0..chunks)
        .map(|k| {
            let (w0, w1) = (k * per, ((k + 1) * per).min(windows));
            let from = if k == 0 { start } else { edge(w0) };
            let to = if k + 1 == chunks { end } else { edge(w1) };
            Chunk { own: (from, to), read: (from, to) }
        })
        .collect()
}

/// One ffmpeg over one chunk: the times (absolute) of the frames `thumbnail` picked.
fn centre_chunk(ffmpeg: &Path, source: &Path, ch: Chunk, n: u32, gpu: bool, cancel: &AtomicBool, on_progress: &mut dyn FnMut(f32)) -> Result<Option<Vec<f64>>, String> {
    with_tonemap(source, gpu, |chain, hdr| centre_chunk_on(ffmpeg, source, ch, n, chain, hdr, cancel, on_progress))
}

#[allow(clippy::too_many_arguments)]
fn centre_chunk_on(ffmpeg: &Path, source: &Path, ch: Chunk, n: u32, chain: Option<CardChain>, hdr: Option<Hdr>, cancel: &AtomicBool, on_progress: &mut dyn FnMut(f32)) -> Result<Option<Vec<f64>>, String> {
    let (start, len) = (ch.read.0, (ch.read.1 - ch.read.0).max(0.0));
    let mut cmd = Command::new(ffmpeg);
    cmd.args(centre_args_on(source, start, (len > 0.0 && len < 1e8).then_some(len), n, chain, hdr));
    let mut centres = Vec::new();
    let res = run_child(cmd, cancel, |line, is_err| {
        if is_err {
            if let Some(t) = parse_centre_line(line) {
                centres.push(t + start);
            }
        } else if let Some(us) = line.strip_prefix("out_time_us=").and_then(|v| v.trim().parse::<f64>().ok())
            && len > 0.0
        {
            on_progress((us / 1e6 / len).clamp(0.0, 1.0) as f32);
        }
    });
    match res {
        Err(e) => Err(format!("ffmpeg: {e}")),
        Ok((RunEnd::Cancelled, _)) => Ok(None),
        Ok((RunEnd::Failed(code), tail)) => Err(failure_reason(&tail, code)),
        Ok((RunEnd::Ok, _)) => Ok(Some(centres)),
    }
}

/// WebmGenerator's "representative scene centres": the frame `thumbnail` finds most typical in
/// each stretch of three clip lengths, over `range`. Returns their times (absolute, sorted).
/// A long range is cut into whole windows ([`centre_plan`]) that the CPU and the card work
/// through side by side, as a scene scan does (see [`ScanOpts`]). `on_progress` gets 0–1.
/// `Ok(None)` when cancelled. Blocks: run it on a worker thread.
#[allow(clippy::too_many_arguments)]
pub fn representative_centres(ffmpeg: &Path, source: &Path, range: (f64, f64), fps: f64, clip_len: f64, opts: ScanOpts, cancel: &AtomicBool, mut on_progress: impl FnMut(f32)) -> Result<Option<Vec<f64>>, String> {
    let chunks = centre_plan(range, fps, clip_len, opts);
    let use_gpu = opts.gpu && chunks.len() > 1 && !GPU_SCAN_BROKEN.load(Ordering::Relaxed);
    let n = centre_batch(fps, clip_len);
    let scan = |ch: Chunk, card: bool, report: &mut dyn FnMut(f32)| if crate::iogate::wait_background(source, cancel) { centre_chunk(ffmpeg, source, ch, n, card, cancel, report) } else { Ok(None) };
    let Some(outs) = run_queue(&chunks, use_gpu, opts.cpu_workers(), cancel, &mut on_progress, &scan)? else { return Ok(None) };
    let mut centres: Vec<f64> = outs.into_iter().flatten().collect();
    centres.sort_by(f64::total_cmp);
    centres.dedup_by(|a, b| (*a - *b).abs() < 1e-3);
    Ok(Some(centres))
}

/// The clips around scene centres: each `clip_len` long and centred on its centre, slid
/// inside `range` (shrunk only when the range is shorter). Clips never overlap: when two
/// centres are closer than `clip_len` the clips are moved apart as little as possible so they sit
/// side by side (both centres stay inside their clip when they can); when they can't all fit in
/// the range, the clips from the closest centres are dropped, one at a time, until they do.
pub fn centre_clips(centres: &[f64], range: (f64, f64), clip_len: f64) -> Vec<(f64, f64)> {
    let (lo, hi) = (range.0, range.1.max(range.0));
    let mut cs: Vec<f64> = centres.iter().copied().filter(|c| *c >= lo && *c <= hi).collect();
    cs.sort_by(f64::total_cmp);
    if cs.is_empty() {
        return Vec::new();
    }
    let len = clip_len.max(crate::project::MIN_CLIP);
    // A range that can't hold one clip: the whole range, once.
    if hi - lo <= len {
        return vec![(lo, hi)];
    }
    // As many clips as fit, dropping the centre that sits closest to a neighbour.
    let room = ((hi - lo) / len + 1e-9).floor() as usize;
    while cs.len() > room {
        let at = (1..cs.len()).min_by(|x, y| (cs[*x] - cs[x - 1]).total_cmp(&(cs[*y] - cs[y - 1]))).unwrap_or(1);
        cs.remove(at);
    }
    let starts = pack_clips(&cs.iter().map(|c| (c - len / 2.0).clamp(lo, hi - len)).collect::<Vec<_>>(), len, lo, hi);
    starts.into_iter().map(|a| (a, a + len)).collect()
}

/// Places clips of `len` seconds as near their `wanted` starts (ascending) as possible with none
/// overlapping, inside `lo..hi`: the least-squares fit under the order constraint (pool adjacent
/// violators on the starts with `i * len` taken off), then pushed inside the range.
fn pack_clips(wanted: &[f64], len: f64, lo: f64, hi: f64) -> Vec<f64> {
    // Blocks of (sum, count) whose means must rise from block to block.
    let mut blocks: Vec<(f64, usize)> = Vec::new();
    for (i, w) in wanted.iter().enumerate() {
        blocks.push((w - i as f64 * len, 1));
        while blocks.len() > 1 {
            let (b, a) = (blocks[blocks.len() - 1], blocks[blocks.len() - 2]);
            if a.0 / a.1 as f64 <= b.0 / b.1 as f64 {
                break;
            }
            blocks.truncate(blocks.len() - 2);
            blocks.push((a.0 + b.0, a.1 + b.1));
        }
    }
    let top = hi - wanted.len() as f64 * len;
    let mut out = Vec::with_capacity(wanted.len());
    for (sum, n) in blocks {
        for _ in 0..n {
            let y = (sum / n as f64).clamp(lo, top.max(lo));
            out.push(y + out.len() as f64 * len);
        }
    }
    out
}

/// Two clips of one source count as the same when both ends are this close (seconds).
pub const SAME_CLIP: f64 = 0.1;

/// Sorts `ranges` and joins the ones that overlap or touch.
pub fn merge_ranges(mut ranges: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
    ranges.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<(f64, f64)> = Vec::new();
    for r in ranges {
        match out.last_mut() {
            Some(l) if r.0 <= l.1 => l.1 = l.1.max(r.1),
            _ => out.push(r),
        }
    }
    out
}

/// The part of `new` that is really new: drops what both-ends matches (within [`SAME_CLIP`])
/// a clip in `existing` or an earlier entry of `new`.
pub fn fresh_ranges(existing: &[(f64, f64)], new: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let same = |a: &(f64, f64), b: &(f64, f64)| (a.0 - b.0).abs() <= SAME_CLIP && (a.1 - b.1).abs() <= SAME_CLIP;
    let mut out: Vec<(f64, f64)> = Vec::new();
    for r in new {
        if !existing.iter().chain(out.iter()).any(|e| same(e, r)) {
            out.push(*r);
        }
    }
    out
}

/// A range shorter than three clip lengths can't hold more than one clip: no scene centres.
pub fn holds_centres(range: (f64, f64), clip_len: f64) -> bool {
    range.1 - range.0 >= 3.0 * clip_len - 1e-6
}

/// The loud stretches of a waveform: `(start, end)` in seconds, loudest first.
///
/// `peaks` are 0–255 at `rate` per second. A stretch is loud when its smoothed level stays
/// above a threshold set between the quiet floor and the top of this file, so it adapts to
/// each recording. Stretches closer than `join` seconds merge; shorter than `min_len` drop.
pub fn loud_sections(peaks: &[u8], rate: f64, min_len: f64, join: f64) -> Vec<(f64, f64)> {
    if peaks.is_empty() || rate <= 0.0 {
        return Vec::new();
    }
    // Smooth over half a second (a moving maximum would glue everything; a mean is enough).
    let win = ((rate * 0.5) as usize).max(1);
    let mut level = Vec::with_capacity(peaks.len());
    let mut sum = 0u32;
    for (i, p) in peaks.iter().enumerate() {
        sum += u32::from(*p);
        if i >= win {
            sum -= u32::from(peaks[i - win]);
        }
        level.push(sum as f32 / win.min(i + 1) as f32);
    }
    let mut sorted = level.clone();
    sorted.sort_by(f32::total_cmp);
    let pick = |q: f64| sorted[((sorted.len() - 1) as f64 * q) as usize];
    let (floor, top) = (pick(0.2), pick(0.98));
    if top - floor < 12.0 {
        // Evenly loud (or silent) all the way: nothing stands out.
        return Vec::new();
    }
    let threshold = floor + (top - floor) * 0.6;
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut start = None;
    for (i, l) in level.iter().enumerate() {
        match (start, *l >= threshold) {
            (None, true) => start = Some(i),
            (Some(a), false) => {
                runs.push((a, i));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(a) = start {
        runs.push((a, level.len()));
    }
    // The mean lags by half its window: shift the runs back so they start with the sound.
    let lag = win / 2;
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (a, b) in runs {
        let (a, b) = (a.saturating_sub(lag), b.saturating_sub(lag).max(a.saturating_sub(lag) + 1));
        match merged.last_mut() {
            Some(last) if (a as f64 - last.1 as f64) / rate <= join => last.1 = b,
            _ => merged.push((a, b)),
        }
    }
    let mean = |a: usize, b: usize| level[a..b.min(level.len())].iter().sum::<f32>() / (b - a).max(1) as f32;
    let mut out: Vec<(f32, f64, f64)> = merged
        .into_iter()
        .filter(|(a, b)| (*b - *a) as f64 / rate >= min_len)
        .map(|(a, b)| (mean(a + lag.min(b - a - 1), b + lag), a as f64 / rate, b as f64 / rate))
        .collect();
    out.sort_by(|x, y| y.0.total_cmp(&x.0));
    out.into_iter().map(|(_, a, b)| (a, b)).collect()
}

// ───────── black bars ─────────

/// How many moments of the video are looked at for black bars.
pub const BAR_SAMPLES: usize = 20;

/// Where the black bars are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarKind {
    /// Above and below (a wide film in a 16:9 frame).
    Letterbox,
    /// Left and right (4:3 or a phone video in a wide frame).
    Pillarbox,
    /// All four sides.
    Windowbox,
}

impl BarKind {
    pub fn label(self) -> &'static str {
        match self {
            BarKind::Letterbox => "letterbox",
            BarKind::Pillarbox => "pillarbox",
            BarKind::Windowbox => "windowbox",
        }
    }
}

/// A picture area in pixels of the source frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rect {
    pub w: u32,
    pub h: u32,
    pub x: u32,
    pub y: u32,
}

/// What the bar search found.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bars {
    /// The picture without its bars, in pixels; `None` when there are none.
    pub rect: Option<Rect>,
    pub kind: Option<BarKind>,
    /// The frame size the rectangle is in.
    pub frame: (u32, u32),
    /// Another picture area shows up often too: the bars change across the video.
    pub varies: bool,
    /// Samples that had a picture (black frames are left out).
    pub samples: usize,
}

impl Bars {
    /// The crop that removes the bars, as fractions of the frame (`None` when there are none).
    pub fn crop(&self) -> Option<Crop> {
        let r = self.rect?;
        let (fw, fh) = (self.frame.0.max(1) as f64, self.frame.1.max(1) as f64);
        Some(Crop { x: r.x as f64 / fw, y: r.y as f64 / fh, w: r.w as f64 / fw, h: r.h as f64 / fh })
    }

    /// "letterbox · 1280×536", or "no black bars".
    pub fn summary(&self) -> String {
        match (self.rect, self.kind) {
            (Some(r), Some(k)) => format!("{} · {}×{}", k.label(), r.w, r.h),
            _ => "no black bars".into(),
        }
    }
}

/// Sample times for `n` looks at `start..end`: the middles of `n` equal parts.
pub fn bar_times(start: f64, end: f64, n: usize) -> Vec<f64> {
    let len = (end - start).max(0.0);
    // Short videos: one look per half second is plenty.
    let n = n.min(((len * 2.0).floor() as usize).max(1));
    (0..n).map(|i| start + len * (i as f64 + 0.5) / n as f64).collect()
}

/// ffmpeg arguments that print `cropdetect` lines for three frames at `at` seconds.
pub fn bar_args(source: &Path, at: f64) -> Vec<String> {
    let mut a: Vec<String> = ["-hide_banner", "-nostdin", "-loglevel", "info", "-nostats", "-ss"].map(String::from).to_vec();
    a.push(format!("{at:.3}"));
    a.push("-i".into());
    a.push(source.to_string_lossy().into_owned());
    // The frame as the probe reports it (turned, square pixels), so the rectangle is in the
    // same frame as a clip's crop. limit 24 of 255: dark grey still counts as black
    // (limited-range black is 16). `format=yuv420p` first: on a 10-bit picture cropdetect reads
    // the limit in 10-bit steps (24 of 1023, under the 64 that black is), so no bar was ever
    // black enough on HDR or 10-bit films. In 8 bits PQ black is 16 as well; a no-op for 8-bit.
    let vf = "scale=trunc(iw*sar/2)*2:ih,setsar=1,format=yuv420p,cropdetect=limit=24:round=2:skip=0:reset=1";
    a.extend(["-map", "0:v:0", "-an", "-sn", "-dn", "-frames:v", "3", "-vf", vf, "-f", "null", "-"].map(String::from));
    a
}

/// `[Parsed_cropdetect_0 @ 0x…] x1:0 … crop=1280:536:0:92` → the rectangle. Black frames give
/// negative sizes: `None`.
pub fn parse_crop_line(line: &str) -> Option<Rect> {
    let rest = &line[line.rfind("crop=")? + 5..];
    let mut it = rest.split_whitespace().next()?.split(':').map(|v| v.parse::<i64>().ok());
    let (w, h, x, y) = (it.next()??, it.next()??, it.next()??, it.next()??);
    (w > 0 && h > 0 && x >= 0 && y >= 0).then_some(Rect { w: w as u32, h: h as u32, x: x as u32, y: y as u32 })
}

/// The bars from the rectangles seen at each sample: the most common one (rectangles a few
/// pixels apart count as one), widened to the frame when a bar is thinner than 1 %. Samples
/// that are nearly all black (a fade, a title card) are left out.
pub fn pick_bars(seen: &[Rect], fw: u32, fh: u32) -> Bars {
    let none = Bars { rect: None, kind: None, frame: (fw, fh), varies: false, samples: 0 };
    if fw == 0 || fh == 0 {
        return none;
    }
    let big: Vec<Rect> = seen.iter().copied().filter(|r| r.x + r.w <= fw && r.y + r.h <= fh && (r.w as u64 * r.h as u64) * 5 >= fw as u64 * fh as u64).collect();
    if big.is_empty() {
        return none;
    }
    let near = |a: &Rect, b: &Rect| a.x.abs_diff(b.x) <= 4 && a.y.abs_diff(b.y) <= 4 && (a.x + a.w).abs_diff(b.x + b.w) <= 4 && (a.y + a.h).abs_diff(b.y + b.h) <= 4;
    // Groups of near rectangles, each named by its most common member.
    let mut groups: Vec<(Rect, usize)> = Vec::new();
    for r in &big {
        let votes = big.iter().filter(|o| near(r, o)).count();
        if !groups.iter().any(|(g, _)| near(g, r)) {
            groups.push((*r, votes));
        } else if let Some(g) = groups.iter_mut().find(|(g, n)| near(g, r) && votes > *n) {
            *g = (*r, votes);
        }
    }
    groups.sort_by(|a, b| b.1.cmp(&a.1).then((b.0.w * b.0.h).cmp(&(a.0.w * a.0.h))));
    let mut r = groups[0].0;
    // Another area in at least a fifth of the looks (and two of them): the bars move.
    let varies = groups.iter().skip(1).any(|(_, m)| *m >= 2 && *m * 5 >= big.len());
    // Bars thinner than 1 % are noise at the edge (or none at all).
    let (tx, ty) = ((fw / 100).max(2), (fh / 100).max(2));
    if r.x <= tx && fw - (r.x + r.w) <= tx {
        r.x = 0;
        r.w = fw;
    }
    if r.y <= ty && fh - (r.y + r.h) <= ty {
        r.y = 0;
        r.h = fh;
    }
    let kind = match (r.w < fw, r.h < fh) {
        (false, false) => None,
        (false, true) => Some(BarKind::Letterbox),
        (true, false) => Some(BarKind::Pillarbox),
        (true, true) => Some(BarKind::Windowbox),
    };
    Bars { rect: kind.map(|_| r), kind, frame: (fw, fh), varies, samples: big.len() }
}

/// Looks for black bars in `start..end` of `source` (frame `fw`×`fh`): `cropdetect` at
/// [`BAR_SAMPLES`] moments. `Ok(None)` when cancelled. Blocks for a second or two: run it on
/// a worker thread.
pub fn detect_bars(ffmpeg: &Path, source: &Path, start: f64, end: f64, (fw, fh): (u32, u32), cancel: &AtomicBool, mut on_progress: impl FnMut(f32)) -> Result<Option<Bars>, String> {
    let times = bar_times(start, end, BAR_SAMPLES);
    let mut seen = Vec::new();
    let mut failures = 0;
    let mut last_err = String::new();
    for (i, t) in times.iter().enumerate() {
        let mut cmd = Command::new(ffmpeg);
        cmd.args(bar_args(source, *t));
        let mut here = None;
        match run_child(cmd, cancel, |line, is_err| {
            if is_err && let Some(r) = parse_crop_line(line) {
                // The last of the three frames: cropdetect has settled.
                here = Some(r);
            }
        }) {
            Err(e) => return Err(format!("ffmpeg: {e}")),
            Ok((RunEnd::Cancelled, _)) => return Ok(None),
            Ok((RunEnd::Failed(_), tail)) => {
                failures += 1;
                last_err = tail.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
            }
            Ok((RunEnd::Ok, _)) => seen.extend(here),
        }
        on_progress((i + 1) as f32 / times.len() as f32);
    }
    if failures == times.len() {
        return Err(if last_err.is_empty() { "ffmpeg could not read the video".into() } else { last_err });
    }
    let mut bars = pick_bars(&seen, fw, fh);
    bars.samples = seen.len();
    Ok(Some(bars))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicates_ranges_and_short_ranges() {
        let have = [(10.0, 40.0)];
        assert!(fresh_ranges(&have, &[(10.05, 39.95)]).is_empty());
        assert_eq!(fresh_ranges(&have, &[(10.0, 41.0), (50.0, 60.0), (50.05, 60.05)]), vec![(10.0, 41.0), (50.0, 60.0)]);
        assert_eq!(merge_ranges(vec![(30.0, 40.0), (0.0, 10.0), (5.0, 12.0), (12.0, 15.0)]), vec![(0.0, 15.0), (30.0, 40.0)]);
        assert!(!holds_centres((0.0, 30.0), 30.0));
        assert!(!holds_centres((0.0, 89.0), 30.0));
        assert!(holds_centres((10.0, 100.0), 30.0));
    }

    #[test]
    fn scene_lines() {
        assert_eq!(parse_scene_line("lavfi.scd.time=7"), Some(7.0));
        assert_eq!(parse_scene_line("  lavfi.scd.time=12.345678\n"), Some(12.345678));
        assert_eq!(parse_scene_line("frame:210  pts:107520  pts_time:7"), None);
        assert_eq!(parse_scene_line("lavfi.scd.time=nan"), None);
        assert_eq!(parse_scene_line("lavfi.scd.score=40.1"), None);
        let a = scene_args(Path::new("/v/in.mkv"), 10.0, 0.0, None, false);
        assert!(a.windows(2).any(|w| w[0] == "-i" && w[1] == "/v/in.mkv"));
        assert!(a.iter().any(|x| x == "scale=320:-2:flags=fast_bilinear,signalstats,scdet=threshold=10,metadata=mode=print:file=-"), "{a:?}");
        assert!(a.windows(2).any(|w| w[0] == "-progress" && w[1] == "pipe:2"));
        assert!(!a.iter().any(|x| x == "-ss" || x == "-t" || x == "-hwaccel"));
        // A stretch, on the card: input options before -i, the shrink on the card.
        let g = scene_args(Path::new("/v/in.mkv"), 10.0, 62.5, Some(30.0), true);
        let at = |k: &str| g.iter().position(|x| x == k).unwrap();
        assert!(at("-hwaccel") < at("-ss") && at("-ss") < at("-i") && at("-t") < at("-i"), "{g:?}");
        assert!(g.windows(2).any(|w| w[0] == "-ss" && w[1] == "62.500") && g.windows(2).any(|w| w[0] == "-t" && w[1] == "30.000"));
        assert!(g.iter().any(|x| x.starts_with("scale_cuda=320:-2:format=nv12,hwdownload,format=nv12,signalstats,scdet=")), "{g:?}");
    }

    #[test]
    fn card_chains_for_8_and_10_bit() {
        let src = Path::new("/v/in.mkv");
        let vf = |a: &[String]| a[a.iter().position(|x| x == "-vf").unwrap() + 1].clone();
        let has = |a: &[String], k: &str, v: &str| a.windows(2).any(|w| w[0] == k && w[1] == v);
        // The 8-bit path is the one it always was.
        assert_eq!(scene_args_on(src, 10.0, 5.0, Some(9.0), Some(CardChain::Nv12), None), scene_args(src, 10.0, 5.0, Some(9.0), true));
        assert_eq!(centre_args_on(src, 5.0, Some(9.0), 900, Some(CardChain::Nv12), None), centre_args(src, 5.0, Some(9.0), 900, true));
        assert_eq!(scene_args_on(src, 10.0, 5.0, Some(9.0), None, None), scene_args(src, 10.0, 5.0, Some(9.0), false));
        // 10-bit: the card shrinks without changing the format, the CPU makes it 8-bit at 320 wide.
        let n = scene_args_on(src, 10.0, 0.0, None, Some(CardChain::Native), None);
        assert!(has(&n, "-hwaccel_output_format", "cuda"));
        assert_eq!(vf(&n), "scale_cuda=320:-2,hwdownload,format=p010le,format=yuv420p,signalstats,scdet=threshold=10,metadata=mode=print:file=-");
        let c = centre_args_on(src, 0.0, None, 900, Some(CardChain::Native), None);
        assert_eq!(vf(&c), "scale_cuda=640:-2,hwdownload,format=p010le,format=yuv420p,scale=160:-2,thumbnail=n=900");
        // Last card resort: hardware decode only, no CUDA filter; the CPU shrinks the download.
        // Still `-hwaccel_output_format cuda`, so a card that refuses the stream is an error.
        let d = scene_args_on(src, 10.0, 0.0, None, Some(CardChain::DecodeOnly), None);
        assert!(has(&d, "-hwaccel_output_format", "cuda"), "{d:?}");
        assert_eq!(vf(&d), "hwdownload,format=nv12,scale=320:-2:flags=fast_bilinear,signalstats,scdet=threshold=10,metadata=mode=print:file=-");
        // Odd sizes: `-2` keeps the height even in every chain.
        assert!(CardChain::ALL.iter().all(|c| vf(&scene_args_on(src, 10.0, 0.0, None, Some(*c), None)).contains("320:-2")));
    }

    #[test]
    fn chains_are_tried_in_turn_and_the_working_one_is_remembered() {
        let src = Path::new("/v/ten-bit-test-source.mkv");
        let mut seen = Vec::new();
        let r: Result<Option<u8>, String> = try_chains(src, true, |c| {
            seen.push(c);
            if c == Some(CardChain::Native) { Ok(Some(7)) } else { Err(format!("no {c:?}")) }
        });
        assert_eq!(r, Ok(Some(7)));
        assert_eq!(seen, vec![Some(CardChain::Nv12), Some(CardChain::Native)]);
        // The next chunk of that source starts where it worked.
        let mut seen = Vec::new();
        let _: Result<Option<u8>, String> = try_chains(src, true, |c| {
            seen.push(c);
            Ok(None)
        });
        assert_eq!(seen, vec![Some(CardChain::Native)]);
        // All fail: every reason is in the error. The CPU is never retried here.
        let r: Result<Option<u8>, String> = try_chains(Path::new("/v/other.mkv"), true, |_| Err("boom".into()));
        assert_eq!(r.unwrap_err(), "boom (all 3 ways of using the card failed)");
        let r: Result<Option<u8>, String> = try_chains(Path::new("/v/other2.mkv"), true, |c| Err(format!("{c:?}")));
        assert!(r.unwrap_err().contains("Native"));
        let mut cpu = 0;
        let _: Result<Option<u8>, String> = try_chains(Path::new("/v/other.mkv"), false, |c| {
            assert!(c.is_none());
            cpu += 1;
            Ok(None)
        });
        assert_eq!(cpu, 1);
    }

    #[test]
    fn failures_name_the_real_reason() {
        let tail = "frame=1\nout_time_us=0\nprogress=end\n[hevc @ 0x5616076580c0] decoder->cvdl->cuvidGetDecoderCaps(&caps) failed -> CUDA_ERROR_NO_DEVICE: no CUDA-capable device is detected\n[hevc @ 0x5616076580c0] Failed setup for format cuda: hwaccel initialisation returned error.\nImpossible to convert between the formats supported by the filter 'graph -1 input from stream 0:0' and the filter 'auto_scale_0'\nLink 'graph -1 input from stream 0:0.default' -> 'auto_scale_0.default':\n  Pixel formats:\n    src: yuv420p10le\n    dst: yuv420p10le\n[vf#0:0 @ 0x561606a41600] Error reinitializing filters!\n[vf#0:0 @ 0x561606a41600] Task finished with error: Function not implemented\nConversion failed!";
        let why = failure_reason(tail, Some(218));
        assert_eq!(why, "decoder->cvdl->cuvidGetDecoderCaps(&caps) failed -> CUDA_ERROR_NO_DEVICE: no CUDA-capable device is detected / Failed setup for format cuda: hwaccel initialisation returned error.");
        assert_eq!(failure_reason("Conversion failed!\nprogress=end", Some(1)), "ffmpeg stopped (exit code 1)");
        assert_eq!(failure_reason("", None), "ffmpeg stopped (exit code ?)");
        // A message with an equals sign in it is still a message.
        assert_eq!(failure_reason("Impossible to convert between the formats (nv12 -> p010le) w=3 h=4", Some(1)), "Impossible to convert between the formats (nv12 -> p010le) w=3 h=4");
    }

    #[test]
    fn bursts_are_one_cut_and_flashes_none() {
        let f = |t: f64, look: f32| FrameSig { t, score: 0.0, sig: [look; SIG_LEN] };
        // 25 fps: look 0.1 to 5 s, a white flash 5.00–5.08, back to 0.1; a burst of effect
        // frames 8.0–8.9 into look 0.6; a clean cut at 12.
        let frames: Vec<FrameSig> = (0..400)
            .map(|i| {
                let t = i as f64 / 25.0;
                f(t, if (5.0..5.08).contains(&t) { 1.0 } else if t < 8.0 { 0.1 } else if t < 8.9 { 0.4 + (i % 3) as f32 * 0.2 } else if t < 12.0 { 0.6 } else { 0.3 })
            })
            .collect();
        let raw = [5.0, 5.08, 8.0, 8.12, 8.4, 8.6, 8.88, 12.0];
        assert_eq!(refine_cuts(&raw, &frames), vec![(8.0, 8.88), (12.0, 12.0)]);
        // Without looks, a burst is still one cut (and a flash can't be told).
        assert_eq!(refine_cuts(&raw, &[]), vec![(5.0, 5.08), (8.0, 8.88), (12.0, 12.0)]);
        // Shots of at least MIN_SHOT stay apart.
        assert_eq!(refine_cuts(&[1.0, 1.5, 2.0], &[]), vec![(1.0, 1.0), (1.5, 1.5), (2.0, 2.0)]);
    }

    #[test]
    fn signalstats_lines_give_looks_in_0_to_1() {
        let mut l = ScanLines::default();
        for line in ["frame:0    pts:0       pts_time:0", "lavfi.signalstats.YAVG=511.5", "lavfi.signalstats.UAVG=1023", "lavfi.signalstats.YBITDEPTH=10", "lavfi.scd.mafd=0.000", "lavfi.scd.score=0.000", "frame:1    pts:1    pts_time:0.04", "lavfi.signalstats.YAVG=0", "lavfi.signalstats.YBITDEPTH=8", "lavfi.scd.score=40.0"] {
            l.feed(line, 10.0);
        }
        assert_eq!(l.sigs.len(), 2);
        assert!((l.sigs[0].sig[0] - 0.5).abs() < 1e-3 && (l.sigs[0].sig[1] - 1.0).abs() < 1e-6, "{:?}", l.sigs[0]);
        assert_eq!((l.sigs[1].t, l.sigs[1].score, l.sigs[1].sig[0]), (0.04, 40.0, 0.0));
    }

    #[test]
    fn scan_lines_give_cuts_and_activity() {
        let mut l = ScanLines::default();
        for line in [
            "frame:0    pts:0       pts_time:0",
            "lavfi.scd.mafd=0.000",
            "lavfi.scd.score=0.000",
            "frame:1    pts:1024    pts_time:0.1",
            "lavfi.scd.mafd=2.5",
            "lavfi.scd.score=2.5",
            "frame:2    pts:2048    pts_time:0.2",
            "lavfi.scd.mafd=60.0",
            "lavfi.scd.score=58.0",
            "lavfi.scd.time=0.2",
        ] {
            l.feed(line, 10.0);
        }
        assert_eq!(l.cuts, vec![0.2]);
        // The cut frame (score 58) is not "activity".
        assert_eq!(l.frames, vec![(0.0, 0.0), (0.1, 2.5)]);
    }

    #[test]
    fn chunks_cover_the_stretch_with_an_overlap() {
        let c = chunk_plan(10.0, 310.0, 3);
        assert_eq!(c.iter().map(|c| c.own).collect::<Vec<_>>(), vec![(10.0, 110.0), (110.0, 210.0), (210.0, 310.0)]);
        // The first reads from its own start; the others a second earlier.
        assert_eq!(c[0].read, (10.0, 110.0));
        assert_eq!(c[1].read, (109.0, 210.0));
        assert_eq!(c[2].read, (209.0, 310.0));
        assert_eq!(chunk_plan(0.0, 50.0, 1).len(), 1);
        // How many chunks: one up to two minutes, or when nothing works beside the CPU; else
        // 30–90 s each.
        let cpu_only = ScanOpts { gpu: false, jobs: 0 };
        assert_eq!(cpu_only.chunks_for(3600.0), 1);
        let both = ScanOpts { gpu: true, jobs: 0 };
        assert_eq!(both.chunks_for(120.0), 1);
        if !GPU_SCAN_BROKEN.load(Ordering::Relaxed) {
            assert_eq!(both.chunks_for(240.0), 6);
            assert_eq!(both.chunks_for(3600.0), 40);
        }
        assert_eq!(ScanOpts { gpu: false, jobs: 4 }.chunks_for(240.0), 6);
        assert_eq!(ScanOpts { gpu: false, jobs: 1 }.chunks_for(240.0), 1);
    }

    #[test]
    fn scenes_become_clips_of_at_most_the_clip_length() {
        let cuts = [10.0, 11.0, 50.0];
        // 0–10 (10 s), 10–11 (1 s: too short), 11–50 (39 s), 50–100 (50 s). Clip length 30.
        let c = scene_clips(&cuts, (0.0, 100.0), None, 30.0);
        assert_eq!(c, vec![(0.0, 10.0), (15.5, 45.5), (60.0, 90.0)]);
        // A bigger clip length takes every scene whole.
        let c = scene_clips(&cuts, (0.0, 100.0), None, 60.0);
        assert_eq!(c, vec![(0.0, 10.0), (11.0, 50.0), (50.0, 100.0)]);
        // Scenes of exactly the limit and the shortest one that counts.
        assert_eq!(scene_clips(&[1.5], (0.0, 4.0), None, 30.0), vec![(0.0, 1.5), (1.5, 4.0)]);
        assert_eq!(scene_clips(&[1.4], (0.0, 3.0), None, 30.0), vec![(1.4, 3.0)]);
        // Only inside the range; its ends are scene edges too.
        assert_eq!(scene_clips(&cuts, (5.0, 60.0), None, 100.0), vec![(5.0, 10.0), (11.0, 50.0), (50.0, 60.0)]);
    }

    #[test]
    fn clip_this_scene_stays_inside_the_scene() {
        let cuts = [10.0, 50.0, 60.0];
        // A scene that fits is taken whole: cut to cut, and the source ends when there is no cut.
        assert_eq!(scene_clip_at(&cuts, 55.0, 100.0, 30.0), (50.0, 60.0));
        assert_eq!(scene_clip_at(&cuts, 3.0, 100.0, 30.0), (0.0, 10.0));
        assert_eq!(scene_clip_at(&cuts, 99.0, 100.0, 30.0), (70.0, 100.0));
        assert_eq!(scene_clip_at(&[], 40.0, 20.0, 30.0), (0.0, 20.0));
        // On a cut the scene is the one that starts there.
        assert_eq!(scene_clip_at(&cuts, 50.0, 100.0, 30.0), (50.0, 60.0));
        // Longer than the clip length: centred on the playhead…
        assert_eq!(scene_clip_at(&cuts, 80.0, 100.0, 20.0), (70.0, 90.0));
        // …but slid back inside the scene near its edges, never across a cut.
        assert_eq!(scene_clip_at(&cuts, 62.0, 100.0, 20.0), (60.0, 80.0));
        assert_eq!(scene_clip_at(&cuts, 98.0, 100.0, 20.0), (80.0, 100.0));
        assert_eq!(scene_clip_at(&[], 5.0, 100.0, 30.0), (0.0, 30.0));
        // Exactly the clip length is whole.
        assert_eq!(scene_clip_at(&[30.0], 10.0, 100.0, 30.0), (0.0, 30.0));
    }

    #[test]
    fn a_long_scene_gets_its_busiest_stretch() {
        // One 100 s scene; quiet (1) except 60–80 s (8). A 20 s clip lands exactly on it.
        let mut bins = vec![1f32; 400];
        bins[240..320].fill(8.0);
        let act = Activity { start: 0.0, bins };
        assert_eq!(scene_clips(&[], (0.0, 100.0), Some(&act), 20.0), vec![(60.0, 80.0)]);
        // A 30 s clip takes the whole busy part and 10 s of quiet: anywhere that holds it.
        let (a, b) = scene_clips(&[], (0.0, 100.0), Some(&act), 30.0)[0];
        assert!((b - a - 30.0).abs() < 1e-9 && a <= 60.0 && b >= 80.0, "{a} {b}");
        // Even activity: the middle of the scene.
        let flat = Activity { start: 0.0, bins: vec![3.0; 400] };
        assert_eq!(scene_clips(&[], (0.0, 100.0), Some(&flat), 20.0), vec![(40.0, 60.0)]);
        // Never outside the scene.
        let act = Activity { start: 0.0, bins: (0..400).map(|i| i as f32).collect() };
        assert_eq!(scene_clips(&[], (0.0, 100.0), Some(&act), 20.0), vec![(80.0, 100.0)]);
    }

    #[test]
    fn activity_bins_average_and_fill_gaps() {
        let frames = [(0.0, 2.0f32), (0.1, 4.0), (0.6, 10.0)];
        let a = Activity::from_frames(0.0, 1.0, &frames);
        assert_eq!(a.bins, vec![3.0, 3.0, 10.0, 10.0]);
        assert_eq!(a.mean(0.0, 0.5), 3.0);
        assert_eq!(a.mean(0.0, 1.0), 6.5);
        assert_eq!(a.end(), 1.0);
        // The empty start takes the first value that exists.
        let b = Activity::from_frames(0.0, 1.0, &[(0.6, 5.0)]);
        assert_eq!(b.bins, vec![5.0, 5.0, 5.0, 5.0]);
    }

    #[test]
    fn centres_are_read_and_become_clips() {
        let l = "[Parsed_thumbnail_1 @ 0x7fcc78010b80] frame id #4 (pts_time=0.400000) selected from a set of 10 images";
        assert_eq!(parse_centre_line(l), Some(0.4));
        assert_eq!(parse_centre_line("frame=  10 fps=0.0 q=-0.0 size=N/A"), None);
        assert_eq!(centre_batch(30.0, 30.0), 2700);
        assert_eq!(centre_batch(0.0, 10.0), 900);
        assert_eq!(centre_batch(240.0, 3600.0), 20_000);
        let a = centre_args(Path::new("/v/in.mkv"), 5.0, Some(60.0), 900, false);
        assert!(a.iter().any(|x| x == "scale=640:-2:flags=fast_bilinear,scale=160:-2,thumbnail=n=900"), "{a:?}");
        assert!(a.windows(2).any(|w| w[0] == "-loglevel" && w[1] == "info"));
        assert!(!a.iter().any(|x| x == "-hwaccel"));
        // On the card: decoded and shrunk there, then the same small picture.
        let g = centre_args(Path::new("/v/in.mkv"), 0.0, None, 900, true);
        assert!(g.iter().any(|x| x == "scale_cuda=640:-2:format=nv12,hwdownload,format=nv12,scale=160:-2,thumbnail=n=900"), "{g:?}");
        assert!(g.windows(2).any(|w| w[0] == "-hwaccel" && w[1] == "cuda"));
        // Clips of 30 s centred on each, slid inside the range 0–100.
        let c = centre_clips(&[10.0, 50.0, 98.0, 150.0], (0.0, 100.0), 30.0);
        assert_eq!(c, vec![(0.0, 30.0), (35.0, 65.0), (70.0, 100.0)]);
        // A range that starts later keeps the clip inside it.
        assert_eq!(centre_clips(&[52.0], (50.0, 120.0), 30.0), vec![(50.0, 80.0)]);
        assert_eq!(centre_clips(&[60.0], (50.0, 70.0), 30.0), vec![(50.0, 70.0)]);
    }

    #[test]
    fn centre_clips_never_overlap() {
        let no_overlap = |c: &[(f64, f64)]| c.windows(2).all(|w| w[0].1 <= w[1].0 + 1e-9);
        // Two centres 20 s apart, 30 s clips: side by side, centred on the pair's middle.
        let c = centre_clips(&[80.0, 100.0], (0.0, 300.0), 30.0);
        assert_eq!(c, vec![(60.0, 90.0), (90.0, 120.0)]);
        // Far apart: untouched.
        assert_eq!(centre_clips(&[50.0, 200.0], (0.0, 300.0), 30.0), vec![(35.0, 65.0), (185.0, 215.0)]);
        // Three in a row, the first against the start of the range: pushed along it.
        let c = centre_clips(&[10.0, 20.0, 30.0], (0.0, 300.0), 30.0);
        assert_eq!(c, vec![(0.0, 30.0), (30.0, 60.0), (60.0, 90.0)]);
        // Against the end.
        let c = centre_clips(&[280.0, 290.0], (0.0, 300.0), 30.0);
        assert_eq!(c, vec![(240.0, 270.0), (270.0, 300.0)]);
        // A crowd that can't fit (4 clips of 30 s in 100 s): the closest ones go.
        let c = centre_clips(&[10.0, 12.0, 50.0, 90.0], (0.0, 100.0), 30.0);
        assert_eq!(c.len(), 3);
        assert!(no_overlap(&c) && c.iter().all(|(a, b)| *a >= 0.0 && *b <= 100.0), "{c:?}");
        // Unsorted input, and a range that starts later.
        let c = centre_clips(&[120.0, 100.0, 110.0], (90.0, 200.0), 30.0);
        assert!(no_overlap(&c) && c.len() == 3 && c.iter().all(|(a, b)| *a >= 90.0 && *b <= 200.0 && (b - a - 30.0).abs() < 1e-9), "{c:?}");
        // Whatever the centres, the clips are in order, inside the range and apart.
        for k in 0..40 {
            let centres: Vec<f64> = (0..6).map(|i| ((k * 37 + i * 53) % 200) as f64 + 5.0).collect();
            let c = centre_clips(&centres, (0.0, 210.0), 30.0);
            assert!(no_overlap(&c) && c.iter().all(|(a, b)| *a >= -1e-9 && *b <= 210.0 + 1e-9), "{centres:?} -> {c:?}");
        }
    }

    #[test]
    fn centre_chunks_hold_whole_windows_and_start_on_their_boundary() {
        // The card and the CPU, as on Linux (the default on a Mac has no card).
        let both = ScanOpts { gpu: true, jobs: 0 };
        let cpu = ScanOpts { gpu: false, jobs: 1 };
        // Short, or nothing to run beside: one chunk, the range as it was.
        assert_eq!(centre_plan((0.0, 100.0), 30.0, 10.0, both).len(), 1);
        assert_eq!(centre_plan((0.0, 3600.0), 30.0, 10.0, cpu).len(), 1);
        assert_eq!(centre_plan((0.0, 3600.0), 0.0, 10.0, both).len(), 1);
        assert_eq!(centre_plan((0.0, 1e9), 30.0, 10.0, both).len(), 1);
        // 1 h at 25 fps, 30 s clips: windows of 90 s, one per chunk, 40 chunks.
        let c = centre_plan((0.0, 3600.0), 25.0, 30.0, both);
        assert_eq!(c.len(), 40);
        assert_eq!(c[0].read, (0.0, 90.0 - 0.02));
        assert_eq!(c[1].read.0, 90.0 - 0.02);
        assert_eq!(c[39].read, (3510.0 - 0.02, 3600.0));
        // Each chunk starts where the last ended: no frame is read twice or dropped.
        assert!(c.windows(2).all(|w| w[0].read.1 == w[1].read.0));
        // 10 s clips: windows of 30 s, three to a chunk (90 s).
        let c = centre_plan((0.0, 3600.0), 24.0, 10.0, both);
        assert_eq!(c.len(), 40);
        assert!((c[0].read.1 - (90.0 - 0.5 / 24.0)).abs() < 1e-9, "{:?}", c[0]);
        // A range that starts between frames counts its windows from its first frame.
        let c = centre_plan((10.01, 400.0), 25.0, 30.0, both);
        assert_eq!(c[0].read.0, 10.01);
        assert!((c[1].read.0 - (10.04 + 90.0 - 0.02)).abs() < 1e-9, "{:?}", c[1]);
        assert_eq!(c.last().unwrap().read.1, 400.0);
        // Only one window: it can't be split.
        assert_eq!(centre_plan((0.0, 150.0), 25.0, 60.0, both).len(), 1);
    }

    /// The chunked, quicker centres are the frames the one-piece run with the plain filter
    /// picks. Needs ffmpeg.
    #[test]
    fn chunked_centres_equal_one_run() {
        let Some(ffmpeg) = crate::tools::which("ffmpeg") else { return };
        let dir = std::env::temp_dir().join(format!("hasami-centres-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("long.mp4");
        // 140 s at 25 fps: a Mandelbrot zoom shifts the picture all the time.
        let ok = Command::new(&ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "mandelbrot=size=320x180:rate=25", "-t", "140", "-c:v", "libx264", "-preset", "ultrafast", "-g", "50", "-pix_fmt", "yuv420p"])
            .arg(&file)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let cancel = AtomicBool::new(false);
        // What the old code did: one ffmpeg, the plain 160 px shrink.
        let old = |range: (f64, f64), clip: f64| {
            let n = centre_batch(25.0, clip);
            let mut a: Vec<String> = ["-hide_banner", "-nostdin", "-loglevel", "info", "-nostats", "-ss"].map(String::from).to_vec();
            a.extend([format!("{:.3}", range.0), "-t".into(), format!("{:.3}", range.1 - range.0), "-i".into(), file.to_string_lossy().into_owned()]);
            a.extend(["-map", "0:v:0", "-an", "-vf", &format!("scale=160:-2,thumbnail=n={n}"), "-f", "null", "-"].map(String::from));
            let out = Command::new(&ffmpeg).args(a).output().unwrap();
            let mut v: Vec<f64> = String::from_utf8_lossy(&out.stderr).lines().filter_map(parse_centre_line).map(|t| t + range.0).collect();
            v.sort_by(f64::total_cmp);
            v
        };
        let cpu2 = ScanOpts { gpu: false, jobs: 2 };
        for (range, clip) in [((0.0, 140.0), 10.0), ((7.3, 135.7), 10.0)] {
            let got = representative_centres(&ffmpeg, &file, range, 25.0, clip, cpu2, &cancel, |_| {}).unwrap().unwrap();
            let want = old(range, clip);
            assert!(got.len() >= 3 && centre_plan(range, 25.0, clip, cpu2).len() > 1, "{range:?}: {} picks, plan {:?}", got.len(), centre_plan(range, 25.0, clip, cpu2));
            assert_eq!(got.len(), want.len(), "{range:?} clip {clip}: {got:?} vs {want:?}");
            // The quicker shrink changes a frame's histogram a little, so a pick can land on a
            // neighbouring frame (about a second away at most on smooth footage); never in another window.
            // On a Mac (Homebrew's ffmpeg 9, Apple silicon) the shrink differs more and a pick can
            // move further, still inside its window.
            let win = clip * 3.0;
            let near = if cfg!(target_os = "macos") { win } else { 2.0 };
            assert!(got.iter().zip(&want).all(|(a, b)| (a - b).abs() <= near), "{range:?} clip {clip}: {got:?} vs {want:?}");
            assert!(got.iter().zip(&want).all(|(a, b)| ((*a - range.0) / win).floor() == ((*b - range.0) / win).floor()));
        }
        // The one-piece run with the new filter agrees with the chunked one exactly.
        let one = ScanOpts { gpu: false, jobs: 1 };
        for (range, clip) in [((0.0, 140.0), 10.0), ((7.3, 135.7), 10.0)] {
            let a = representative_centres(&ffmpeg, &file, range, 25.0, clip, one, &cancel, |_| {}).unwrap().unwrap();
            let b = representative_centres(&ffmpeg, &file, range, 25.0, clip, cpu2, &cancel, |_| {}).unwrap().unwrap();
            assert_eq!(a.len(), b.len());
            assert!(a.iter().zip(&b).all(|(x, y)| (x - y).abs() < 1e-3), "{range:?}: {a:?} vs {b:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Timing of the centres on a real file: `HASAMI_BENCH_FILE=… cargo test --release -p
    /// hasami-core bench_centres -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn bench_centres() {
        let (Some(ffmpeg), Ok(file)) = (crate::tools::which("ffmpeg"), std::env::var("HASAMI_BENCH_FILE")) else { return };
        let file = std::path::PathBuf::from(file);
        let info = crate::probe::probe(&crate::tools::which("ffprobe").unwrap(), &file).unwrap();
        let (dur, fps) = (info.duration, info.fps);
        let clip: f64 = std::env::var("HASAMI_BENCH_CLIP").ok().and_then(|v| v.parse().ok()).unwrap_or(30.0);
        let cancel = AtomicBool::new(false);
        println!("{} s at {fps} fps, clip length {clip} s", dur.round());
        let t0 = Instant::now();
        let n = centre_batch(fps, clip);
        let mut a: Vec<String> = ["-hide_banner", "-nostdin", "-loglevel", "info", "-nostats", "-i"].map(String::from).to_vec();
        a.push(file.to_string_lossy().into_owned());
        a.extend(["-map", "0:v:0", "-an", "-vf", &format!("scale=160:-2,thumbnail=n={n}"), "-f", "null", "-"].map(String::from));
        let out = Command::new(&ffmpeg).args(a).output().unwrap();
        let mut old: Vec<f64> = String::from_utf8_lossy(&out.stderr).lines().filter_map(parse_centre_line).collect();
        old.sort_by(f64::total_cmp);
        println!("before (one run, plain shrink): {:.1} s, {} picks", t0.elapsed().as_secs_f64(), old.len());
        for (name, opts) in [
            ("fast_bilinear first, one run", ScanOpts { gpu: false, jobs: 1 }),
            ("CPU, 2 chunks at once", ScanOpts { gpu: false, jobs: 2 }),
            ("CPU, 4 chunks at once", ScanOpts { gpu: false, jobs: 4 }),
            ("CPU + card (default)", ScanOpts::default()),
        ] {
            let t0 = Instant::now();
            let got = representative_centres(&ffmpeg, &file, (0.0, dur), fps, clip, opts, &cancel, |_| {}).unwrap().unwrap();
            let secs = t0.elapsed().as_secs_f64();
            let diffs: Vec<f64> = got.iter().zip(&old).map(|(a, b)| (a - b).abs()).collect();
            let same = diffs.iter().filter(|d| **d < 1e-3).count();
            let worst = diffs.iter().copied().fold(0.0, f64::max);
            println!("{name}: {secs:.1} s, {} picks, {same} identical to before, largest shift {worst:.2} s, chunks {}", got.len(), centre_plan((0.0, dur), fps, clip, opts).len());
        }
        // The card alone on the first window, against the CPU on the same one.
        let window = Chunk { own: (0.0, n as f64 / fps), read: (0.0, n as f64 / fps) };
        for gpu in [false, true] {
            let t0 = Instant::now();
            let r = centre_chunk(&ffmpeg, &file, window, n, gpu, &cancel, &mut |_| {});
            println!("first window on the {}: {:.1} s, {:?}", if gpu { "card" } else { "CPU" }, t0.elapsed().as_secs_f64(), r.map(|o| o.map(|v| v.iter().map(|t| (t * 100.0).round() / 100.0).collect::<Vec<_>>())));
        }
    }

    /// Times the scene scan, the local scan (the G key) and the centres on one file, and shows
    /// what the card chains say on this machine: `HASAMI_BENCH_FILE=/tmp/x.mkv cargo test -p
    /// hasami-core --release bench_scans -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn bench_scans() {
        let (Some(ffmpeg), Ok(file)) = (crate::tools::which("ffmpeg"), std::env::var("HASAMI_BENCH_FILE")) else { return };
        let file = std::path::PathBuf::from(file);
        let info = crate::probe::probe(&crate::tools::which("ffprobe").unwrap(), &file).unwrap();
        let (dur, fps) = (info.duration, info.fps);
        if std::env::var("HASAMI_BENCH_HDR").is_ok() {
            set_hdr(&file, Some(Hdr::Pq));
        }
        let cancel = AtomicBool::new(false);
        for gpu in [false, true] {
            let opts = ScanOpts { gpu, jobs: 0 };
            let name = if gpu { "card allowed" } else { "CPU only" };
            let t0 = Instant::now();
            let r = scan_scenes(&ffmpeg, &file, (0.0, dur), opts, &cancel, |_| {}).unwrap().unwrap();
            println!("{name}: scene scan {:.1} s, {} cuts", t0.elapsed().as_secs_f64(), r.cuts.len());
            let t0 = Instant::now();
            let f = crate::sceneclip::scan_stretches(&ffmpeg, &file, &[(0.0, dur.min(20.0))], false, opts, &cancel, &mut |_| {}).unwrap().unwrap();
            println!("{name}: local scan (G) {:.1} s, {} cuts", t0.elapsed().as_secs_f64(), f.cuts.len());
            let t0 = Instant::now();
            let c = representative_centres(&ffmpeg, &file, (0.0, dur), fps, 10.0, opts, &cancel, |_| {}).unwrap().unwrap();
            println!("{name}: centres {:.1} s, {} picks", t0.elapsed().as_secs_f64(), c.len());
        }
        let win = Chunk { own: (0.0, 5.0), read: (0.0, 5.0) };
        let t0 = Instant::now();
        let r = scan_chunk(&ffmpeg, &file, win, true, &cancel, &mut |_| {});
        println!("one chunk on the card: {:.1} s, {:?}", t0.elapsed().as_secs_f64(), r.map(|o| o.map(|f| f.cuts.len())));
    }

    /// Times each way of using the card against the CPU, on one whole file, for the scene scan
    /// and the centres. `HASAMI_BENCH_FILE=/tmp/x.mkv HASAMI_BENCH_HDR=1 cargo test -p
    /// hasami-core --release bench_chains -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn bench_chains() {
        let (Some(ffmpeg), Ok(file)) = (crate::tools::which("ffmpeg"), std::env::var("HASAMI_BENCH_FILE")) else { return };
        let file = std::path::PathBuf::from(file);
        let hdr = std::env::var("HASAMI_BENCH_HDR").is_ok().then_some(Hdr::Pq);
        let run = |name: &str, args: Vec<String>| {
            let t0 = Instant::now();
            let out = Command::new(&ffmpeg).args(args).output().unwrap();
            let why = if out.status.success() { String::new() } else { failure_reason(&String::from_utf8_lossy(&out.stderr), out.status.code()) };
            println!("{name}: {:.1} s {}", t0.elapsed().as_secs_f64(), if out.status.success() { "ok".to_string() } else { format!("FAILED: {why}") });
        };
        let chains: [(&str, Option<CardChain>); 4] = [("CPU", None), ("card: shrink to NV12", Some(CardChain::Nv12)), ("card: shrink, 8-bit on CPU", Some(CardChain::Native)), ("card: decode only", Some(CardChain::DecodeOnly))];
        for (name, chain) in chains {
            run(&format!("scene scan, {name}"), scene_args_on(&file, SCENE_THRESHOLD, 0.0, None, chain, hdr));
        }
        for (name, chain) in chains {
            run(&format!("centres, {name}"), centre_args_on(&file, 0.0, None, 900, chain, hdr));
        }
    }

    #[test]
    fn loud_parts_stand_out() {
        // 60 s at 100/s: quiet, loud 10–14 s, quiet, very loud 30–33 s, a 0.2 s click at 50 s.
        let mut p = vec![20u8; 6000];
        p[1000..1400].fill(200);
        p[3000..3300].fill(250);
        p[5000..5020].fill(255);
        let l = loud_sections(&p, 100.0, 1.0, 0.5);
        assert_eq!(l.len(), 2, "{l:?}");
        assert!((l[0].0 - 30.0).abs() < 0.4 && (l[0].1 - 33.0).abs() < 0.4, "{l:?}");
        assert!((l[1].0 - 10.0).abs() < 0.4 && (l[1].1 - 14.0).abs() < 0.4, "{l:?}");
        // Two bursts 0.3 s apart are one section.
        let mut p = vec![10u8; 3000];
        p[500..700].fill(220);
        p[730..900].fill(220);
        assert_eq!(loud_sections(&p, 100.0, 1.0, 0.5).len(), 1);
        // Flat audio has no loud part; nor has none.
        assert!(loud_sections(&vec![180u8; 3000], 100.0, 1.0, 0.5).is_empty());
        assert!(loud_sections(&[], 100.0, 1.0, 0.5).is_empty());
    }

    fn rect(w: u32, h: u32, x: u32, y: u32) -> Rect {
        Rect { w, h, x, y }
    }

    #[test]
    fn crop_lines() {
        let l = "[Parsed_cropdetect_0 @ 0x55d0] x1:0 x2:1279 y1:92 y2:627 w:1280 h:536 x:0 y:92 pts:3 t:0.1 limit:0.094 crop=1280:536:0:92";
        assert_eq!(parse_crop_line(l), Some(rect(1280, 536, 0, 92)));
        assert_eq!(parse_crop_line("[Parsed_cropdetect_0 @ 0x1] crop=-304:-224:314:234"), None);
        assert_eq!(parse_crop_line("frame=3 fps=0.0"), None);
        let a = bar_args(Path::new("/v/in.mkv"), 6.5);
        assert!(a.windows(2).any(|w| w[0] == "-ss" && w[1] == "6.500"));
        assert!(a.iter().any(|x| x.contains(",cropdetect=")));
        assert!(a.iter().any(|x| x.contains("format=yuv420p,cropdetect=")), "10-bit pictures are made 8-bit first");
        assert_eq!(bar_times(0.0, 100.0, 20).len(), 20);
        assert_eq!(bar_times(0.0, 100.0, 20)[0], 2.5);
        assert_eq!(bar_times(10.0, 12.0, 20).len(), 4);
        assert_eq!(bar_times(0.0, 0.1, 20).len(), 1);
    }

    #[test]
    fn bars_from_samples() {
        // Letterbox: most looks agree, one is a little off, two are black (dropped earlier) and
        // one is a dark scene that cropdetect read as smaller.
        let mut seen = vec![rect(1280, 536, 0, 92); 15];
        seen.push(rect(1280, 532, 0, 94));
        seen.push(rect(600, 300, 340, 200));
        let b = pick_bars(&seen, 1280, 720);
        assert_eq!((b.kind, b.rect, b.varies), (Some(BarKind::Letterbox), Some(rect(1280, 536, 0, 92)), false));
        let c = b.crop().unwrap();
        assert!((c.y - 92.0 / 720.0).abs() < 1e-9 && (c.h - 536.0 / 720.0).abs() < 1e-9 && c.x == 0.0 && c.w == 1.0);
        assert_eq!(b.summary(), "letterbox · 1280×536");
        // Pillarbox, and a 1-pixel edge that is noise.
        let b = pick_bars(&[rect(960, 718, 160, 2); 5], 1280, 720);
        assert_eq!((b.kind, b.rect), (Some(BarKind::Pillarbox), Some(rect(960, 720, 160, 0))));
        // Windowbox.
        assert_eq!(pick_bars(&[rect(960, 536, 160, 92); 5], 1280, 720).kind, Some(BarKind::Windowbox));
        // No bars.
        let b = pick_bars(&[rect(1280, 720, 0, 0); 8], 1280, 720);
        assert_eq!((b.kind, b.rect, b.crop()), (None, None, None));
        assert!(pick_bars(&[], 1280, 720).rect.is_none());
        // Half the film is 2.39:1 and half 16:9 in a 16:9 frame: the bars change.
        let mut seen = vec![rect(1280, 536, 0, 92); 10];
        seen.extend(vec![rect(1280, 720, 0, 0); 8]);
        let b = pick_bars(&seen, 1280, 720);
        assert!(b.varies && b.kind == Some(BarKind::Letterbox));
    }

    #[test]
    fn bars_in_generated_videos() {
        let Some(ffmpeg) = crate::tools::which("ffmpeg") else { return };
        let dir = std::env::temp_dir().join(format!("hasami-bars-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let make = |name: &str, vf: &str| {
            let p = dir.join(name);
            let src = format!("testsrc2=s=640x360:r=25:d=4,{vf},setsar=1");
            let ok = Command::new(&ffmpeg).args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", &src, "-c:v", "libx264", "-preset", "ultrafast"]).arg(&p).status().unwrap().success();
            assert!(ok);
            p
        };
        let cancel = AtomicBool::new(false);
        let find = |p: &Path| detect_bars(&ffmpeg, p, 0.0, 4.0, (800, 450), &cancel, |_| {}).unwrap().unwrap();
        // 640×360 in an 800×450 frame: bars on every side.
        let b = find(&make("window.mp4", "pad=800:450:80:44:black"));
        assert_eq!((b.kind, b.rect), (Some(BarKind::Windowbox), Some(Rect { w: 640, h: 360, x: 80, y: 44 })));
        let b = find(&make("letter.mp4", "scale=800:360,pad=800:450:0:44:black"));
        assert_eq!((b.kind, b.rect, b.varies), (Some(BarKind::Letterbox), Some(Rect { w: 800, h: 360, x: 0, y: 44 }), false));
        let b = find(&make("full.mp4", "scale=800:450"));
        assert_eq!(b.rect, None);
        // A missing file is an error, not "no bars".
        assert!(detect_bars(&ffmpeg, &dir.join("nope.mp4"), 0.0, 4.0, (800, 450), &cancel, |_| {}).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hdr_chains_tone_map_at_the_small_size() {
        let src = Path::new("/v/in.mkv");
        let vf = |a: &[String]| a[a.iter().position(|x| x == "-vf").unwrap() + 1].clone();
        let tm = tonemap_filter(Hdr::Pq);
        assert!(tm.contains("tin=smpte2084") && tonemap_filter(Hdr::Hlg).contains("tin=arib-std-b67"));
        // CPU: shrink first, then map the small picture, then the detector.
        let c = scene_args_on(src, 10.0, 0.0, None, None, Some(Hdr::Pq));
        assert_eq!(vf(&c), format!("scale=320:-2:flags=fast_bilinear,{tm},signalstats,scdet=threshold=10,metadata=mode=print:file=-"));
        // Card: no 8-bit shortcut (it would keep PQ); the card shrinks in p010, the CPU maps.
        for chain in [CardChain::Nv12, CardChain::Native] {
            let g = scene_args_on(src, 10.0, 0.0, None, Some(chain), Some(Hdr::Pq));
            assert_eq!(vf(&g), format!("scale_cuda=320:-2,hwdownload,format=p010le,{tm},signalstats,scdet=threshold=10,metadata=mode=print:file=-"));
        }
        let d = centre_args_on(src, 0.0, None, 900, Some(CardChain::DecodeOnly), Some(Hdr::Hlg));
        assert!(vf(&d).starts_with("hwdownload,format=p010le,scale=640:-2:flags=fast_bilinear,format=yuv420p10le,zscale="), "{}", vf(&d));
        // SDR is unchanged.
        assert!(!vf(&scene_args_on(src, 10.0, 0.0, None, Some(CardChain::Nv12), None)).contains("zscale"));
        // The HDR ladder starts at the second chain.
        let mut seen = Vec::new();
        let _: Result<Option<u8>, String> = try_chains_for(Path::new("/v/hdr-ladder.mkv"), true, true, |c| {
            seen.push(c);
            Err("x".into())
        });
        assert_eq!(seen, vec![Some(CardChain::Native), Some(CardChain::DecodeOnly)]);
    }

    /// 15 s of PQ HDR10 (BT.2020, 10-bit) with hard cuts at 3, 6, 9 and 12 s: SDR pictures graded
    /// to PQ, so their frames are dim and low in contrast, as film in HDR is.
    #[test]
    fn hdr_cuts_are_found_after_tone_mapping() {
        let Some(ffmpeg) = crate::tools::which("ffmpeg") else { return };
        let has = |f: &str| Command::new(&ffmpeg).args(["-hide_banner", "-filters"]).output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains(f));
        if !(has(" zscale ") && has(" tonemap ")) {
            return;
        }
        let dir = std::env::temp_dir().join(format!("hasami-hdr-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("pq.mkv");
        let mut args: Vec<String> = ["-hide_banner", "-loglevel", "error", "-y"].map(String::from).to_vec();
        for s in ["testsrc2", "mandelbrot", "rgbtestsrc", "smptehdbars", "gradients"] {
            args.extend(["-t".into(), "3".into(), "-f".into(), "lavfi".into(), "-i".into(), format!("{s}=size=640x360:rate=24")]);
        }
        let fc = "[0:v][1:v][2:v][3:v][4:v]concat=n=5:v=1:a=0,format=yuv420p,setsar=1,zscale=tin=bt709:pin=bt709:min=bt709:rin=tv:t=smpte2084:p=bt2020:m=bt2020nc:npl=100,format=yuv420p10le[o]";
        args.extend(["-filter_complex", fc, "-map", "[o]", "-c:v", "libx265", "-preset", "ultrafast", "-crf", "18", "-pix_fmt", "yuv420p10le", "-color_primaries", "bt2020", "-color_trc", "smpte2084", "-colorspace", "bt2020nc", "-x265-params", "log-level=error:hdr10=1:repeat-headers=1"].map(String::from));
        args.push(file.to_string_lossy().into_owned());
        if !Command::new(&ffmpeg).args(&args).status().is_ok_and(|s| s.success()) {
            return;
        }
        let cancel = AtomicBool::new(false);
        let win = Chunk { own: (0.0, 15.0), read: (0.0, 15.0) };
        // Strength of the cut nearest each real cut: the best score within 0.2 s.
        let strength = |out: &ChunkFrames| -> Vec<f32> { [3.0, 6.0, 9.0, 12.0].iter().map(|c| out.scores.iter().filter(|(t, _)| (t - c).abs() < 0.2).map(|(_, v)| *v).fold(0.0, f32::max)).collect() };
        set_hdr(&file, None);
        let plain = scan_chunk(&ffmpeg, &file, win, false, &cancel, &mut |_| {}).unwrap().unwrap();
        set_hdr(&file, Some(Hdr::Pq));
        let mapped = scan_chunk(&ffmpeg, &file, win, false, &cancel, &mut |_| {}).unwrap().unwrap();
        set_hdr(&file, None);
        let _ = std::fs::remove_dir_all(&dir);
        let (a, b) = (strength(&plain), strength(&mapped));
        println!("cut scores without tone-mapping {a:?}, cuts {:?}; with {b:?}, cuts {:?}", plain.cuts, mapped.cuts);
        let close = |got: &[f64]| [3.0, 6.0, 9.0, 12.0].iter().filter(|c| got.iter().any(|g| (g - **c).abs() < 0.1)).count();
        assert_eq!(close(&mapped.cuts), 4, "{:?}", mapped.cuts);
        assert!(close(&plain.cuts) < 4, "the dim PQ frames should hide a cut: {:?}", plain.cuts);
        // Every cut scores higher once the picture is mapped.
        assert!(a.iter().zip(&b).all(|(p, m)| m >= p), "{a:?} {b:?}");
    }

    /// A 2.35:1 picture in a 16:9 frame, 10-bit: as PQ HDR10 (black is code 64) and as plain
    /// 10-bit SDR. cropdetect with limit 24 saw neither as black.
    #[test]
    fn bars_in_10_bit_and_hdr_videos() {
        let Some(ffmpeg) = crate::tools::which("ffmpeg") else { return };
        let zscale = Command::new(&ffmpeg).args(["-hide_banner", "-filters"]).output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains(" zscale "));
        let dir = std::env::temp_dir().join(format!("hasami-bars10-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (w, h, ch, py) = (1280u32, 720u32, 544u32, 88u32);
        let make = |name: &str, pq: bool| {
            let p = dir.join(name);
            let src = format!("testsrc2=size={w}x{ch}:rate=24:duration=4");
            let grade = if pq { ",zscale=tin=bt709:pin=bt709:min=bt709:rin=tv:t=smpte2084:p=bt2020:m=bt2020nc:npl=100" } else { "" };
            let vf = format!("format=yuv420p,pad={w}:{h}:0:{py}:black,setsar=1{grade},format=yuv420p10le");
            let mut a: Vec<&str> = vec!["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", &src, "-vf", &vf, "-c:v", "libx265", "-preset", "ultrafast", "-crf", "18", "-pix_fmt", "yuv420p10le"];
            if pq {
                a.extend(["-color_primaries", "bt2020", "-color_trc", "smpte2084", "-colorspace", "bt2020nc"]);
            }
            a.extend(["-x265-params", "log-level=error"]);
            Command::new(&ffmpeg).args(a).arg(&p).status().unwrap().success().then_some(p)
        };
        let cancel = AtomicBool::new(false);
        let find = |p: &Path| detect_bars(&ffmpeg, p, 0.0, 4.0, (w, h), &cancel, |_| {}).unwrap().unwrap();
        let want = Some(Rect { w, h: ch, x: 0, y: py });
        if let Some(p) = make("sdr10.mkv", false) {
            let b = find(&p);
            assert_eq!((b.kind, b.rect), (Some(BarKind::Letterbox), want), "10-bit SDR");
        }
        if zscale && let Some(p) = make("pq.mkv", true) {
            let b = find(&p);
            assert_eq!((b.kind, b.rect), (Some(BarKind::Letterbox), want), "PQ HDR10");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
