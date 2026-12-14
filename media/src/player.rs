//! `Player`: one libmpv core with a software render context.
//!
//! Three threads touch it:
//! - the caller (the UI thread): commands, all asynchronous, never blocking;
//! - the **event thread**: `mpv_wait_event`, turns property changes into [`PlayerEvent`]s;
//! - the **render thread**: woken by mpv's update callback, renders the frame as BGRA at the
//!   preview's pixel size and hands it to the [`FrameSink`] (Rune's `NativeSurface` in the app).
//!
//! The render thread calls only `mpv_render_*` functions and never waits for the others, as
//! render.h's "Threading" section asks.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::mpv::{Event, Format, Handle, RenderContext, Value};

/// How the preview's mpv is set up.
#[derive(Clone, Debug)]
pub struct Options {
    /// Sound on. Off (`ao=null`) for headless runs, tests and benchmarks.
    pub audio: bool,
    /// `hwdec`: `no` (software decoding, the default: faster exact seeks and less memory in
    /// the stage 2 measurements) or `auto-copy` (decode on the GPU, copy back for the SW
    /// renderer). `HASAMI_HWDEC` overrides the default.
    pub hwdec: String,
    /// Extra `option=value` pairs, applied last (benchmarks, experiments).
    pub extra: Vec<(String, String)>,
}

impl Default for Options {
    fn default() -> Self {
        let hwdec = std::env::var("HASAMI_HWDEC").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "no".into());
        Options { audio: true, hwdec, extra: Vec::new() }
    }
}

impl Options {
    /// Silent and deterministic: for `--snap` scenes, tests and the benchmark.
    pub fn headless() -> Self {
        Options { audio: false, hwdec: "no".into(), extra: Vec::new() }
    }
}

/// A rendered frame: tightly packed BGRA, alpha 255.
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
    /// 1, 2, 3… per player.
    pub seq: u64,
    /// When mpv said a frame was due (the update callback).
    pub due: Instant,
    /// Time inside `mpv_render_context_render`.
    pub render: Duration,
    /// Time for the copy into the packed buffer (alpha fix included).
    pub copy: Duration,
}

/// Where frames go. Called on the render thread; must not block for long.
pub type FrameSink = Box<dyn Fn(VideoFrame) + Send + Sync>;

/// What the UI hears from the player (on the event thread).
#[derive(Clone, Debug, PartialEq)]
pub enum PlayerEvent {
    /// A file opened.
    Loaded,
    Duration(f64),
    /// `time-pos`: the time of the frame on screen.
    Time(f64),
    Pause(bool),
    /// At the end (with `keep-open`, the last frame stays).
    Eof(bool),
    Seeking(bool),
    Speed(f64),
    /// True while playing backwards (`play-direction=backward`).
    Backward(bool),
    /// Display size of the video (after aspect and rotation).
    VideoSize(u32, u32),
    /// The container's frame rate.
    Fps(f64),
    /// A seek finished and playback (or the paused frame) is ready.
    Restart,
    /// The file could not be opened or played.
    Error(String),
}

/// Called on the event thread for each [`PlayerEvent`].
pub type EventSink = Box<dyn Fn(PlayerEvent) + Send + Sync>;

/// How exact a seek is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seek {
    /// The nearest keyframe: fast, for dragging.
    Keyframe,
    /// The exact frame (`hr-seek`): for cutting and on release.
    Exact,
}

impl Seek {
    fn flag(self) -> &'static str {
        match self {
            Seek::Keyframe => "absolute+keyframes",
            Seek::Exact => "absolute+exact",
        }
    }
}

/// Running numbers about the render thread, for `HASAMI_STATS` and the benchmark.
#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub frames: u64,
    /// Sum and max of the render time, in seconds.
    pub render_sum: f64,
    pub render_max: f64,
    pub copy_sum: f64,
    /// Sum and max of due → handed to the sink (render + copy + sink).
    pub latency_sum: f64,
    pub latency_max: f64,
    /// Every render time (seconds), when [`Player::keep_samples`] is on.
    pub samples: Vec<f64>,
}

impl Stats {
    pub fn render_avg_ms(&self) -> f64 {
        if self.frames == 0 { 0.0 } else { self.render_sum / self.frames as f64 * 1e3 }
    }
    pub fn latency_avg_ms(&self) -> f64 {
        if self.frames == 0 { 0.0 } else { self.latency_sum / self.frames as f64 * 1e3 }
    }
    pub fn copy_avg_ms(&self) -> f64 {
        if self.frames == 0 { 0.0 } else { self.copy_sum / self.frames as f64 * 1e3 }
    }
}

#[derive(Default)]
struct Wake {
    dirty: bool,
    force: bool,
    quit: bool,
    due: Option<Instant>,
}

#[derive(Default)]
struct Progress {
    frames: u64,
    restarts: u64,
    loaded: u64,
    error: Option<String>,
}

struct Shared {
    wake: Mutex<Wake>,
    wake_cv: Condvar,
    /// Video display size, from the event thread.
    video_w: AtomicU32,
    video_h: AtomicU32,
    /// The box the frame must fit, in pixels (0 = the video's own size).
    box_w: AtomicU32,
    box_h: AtomicU32,
    progress: Mutex<Progress>,
    progress_cv: Condvar,
    stats: Mutex<Stats>,
    keep_samples: AtomicBool,
    seq: AtomicU64,
}

impl Shared {
    fn kick(&self, force: bool) {
        let mut w = self.wake.lock().unwrap_or_else(|e| e.into_inner());
        w.dirty = true;
        w.force |= force;
        w.due.get_or_insert_with(Instant::now);
        self.wake_cv.notify_one();
    }

    fn note(&self, f: impl FnOnce(&mut Progress)) {
        f(&mut self.progress.lock().unwrap_or_else(|e| e.into_inner()));
        self.progress_cv.notify_all();
    }
}

/// The libmpv preview player. Dropping it stops its threads and frees mpv.
pub struct Player {
    handle: Arc<Handle>,
    shared: Arc<Shared>,
    render: Option<JoinHandle<()>>,
    events: Option<JoinHandle<()>>,
    quit: Arc<AtomicBool>,
}

// Property ids for `observe`.
const P_TIME: u64 = 1;
const P_DURATION: u64 = 2;
const P_PAUSE: u64 = 3;
const P_EOF: u64 = 4;
const P_SEEKING: u64 = 5;
const P_DW: u64 = 6;
const P_DH: u64 = 7;
const P_FPS: u64 = 8;
const P_SPEED: u64 = 9;
const P_DIRECTION: u64 = 10;

/// Options that only exist when libmpv has its Lua scripts (ytdl_hook, the OSC).
const SCRIPT_OPTIONS: [&str; 3] = ["load-scripts", "ytdl", "osc"];

impl Player {
    /// Starts mpv (never reading the user's mpv config) with the SW render API.
    pub fn new(opts: Options, frames: FrameSink, events: EventSink) -> Result<Player, String> {
        let handle = Arc::new(Handle::create()?);
        // mpv has no audio output called "auto": a list with a trailing comma tries these, then any other.
        let ao = if opts.audio { "pipewire,pulse,alsa," } else { "null" };
        let base: &[(&str, &str)] = &[
            ("config", "no"),
            ("load-scripts", "no"),
            ("ytdl", "no"),
            ("terminal", "no"),
            ("input-default-bindings", "no"),
            ("input-vo-keyboard", "no"),
            ("osc", "no"),
            ("osd-level", "0"),
            ("vo", "libmpv"),
            ("ao", ao),
            ("hwdec", &opts.hwdec),
            // The software renderer does not turn the picture for a file's rotation (phone
            // videos), and mpv thinks it does. The app turns it with a `vf` instead.
            ("video-rotate", "no"),
            ("hr-seek", "yes"),
            ("hr-seek-framedrop", "no"),
            ("keep-open", "always"),
            ("idle", "yes"),
            ("video-sync", "audio"),
            ("video-timing-offset", "0"),
            ("audio-display", "no"),
            // A clip's speed keeps its pitch, as the export's atempo does; its volume goes to 200%.
            ("audio-pitch-correction", "yes"),
            ("volume-max", "200"),
            ("sub-auto", "no"),
            ("cache", "auto"),
            // Room to scrub backwards without going back to the disk.
            ("demuxer-max-back-bytes", "64MiB"),
            ("demuxer-max-bytes", "128MiB"),
        ];
        for (k, v) in base {
            match handle.set_option(k, v) {
                // Script options don't exist in a libmpv built without Lua (the one the AppImage and
                // the macOS app carry): with no scripts there is nothing for them to turn off.
                Err(e) if SCRIPT_OPTIONS.contains(k) && e.contains("not found") => {}
                r => r?,
            }
        }
        for (k, v) in &opts.extra {
            handle.set_option(k, v)?;
        }
        handle.initialize()?;
        if std::env::var_os("HASAMI_MPV_LOG").is_some() || hasami_core::log::enabled(hasami_core::log::Level::Debug) {
            handle.request_log("v")?;
        } else {
            handle.request_log("warn")?;
        }
        for (id, name, f) in [
            (P_TIME, "time-pos", Format::Double),
            (P_DURATION, "duration", Format::Double),
            (P_PAUSE, "pause", Format::Flag),
            (P_EOF, "eof-reached", Format::Flag),
            (P_SEEKING, "seeking", Format::Flag),
            (P_DW, "dwidth", Format::Int),
            (P_DH, "dheight", Format::Int),
            (P_FPS, "container-fps", Format::Double),
            (P_SPEED, "speed", Format::Double),
            (P_DIRECTION, "play-direction", Format::Str),
        ] {
            handle.observe(id, name, f)?;
        }

        let shared = Arc::new(Shared {
            wake: Mutex::new(Wake::default()),
            wake_cv: Condvar::new(),
            video_w: AtomicU32::new(0),
            video_h: AtomicU32::new(0),
            box_w: AtomicU32::new(0),
            box_h: AtomicU32::new(0),
            progress: Mutex::new(Progress::default()),
            progress_cv: Condvar::new(),
            stats: Mutex::new(Stats::default()),
            keep_samples: AtomicBool::new(false),
            seq: AtomicU64::new(0),
        });
        // The render context must exist before a file loads, or mpv picks another VO.
        let s2 = shared.clone();
        let ctx = RenderContext::software(handle.clone(), Box::new(move || s2.kick(false)))?;
        let quit = Arc::new(AtomicBool::new(false));

        let s3 = shared.clone();
        let render = std::thread::Builder::new()
            .name("hasami-render".into())
            .spawn(move || render_loop(ctx, s3, frames))
            .map_err(|e| e.to_string())?;
        let (h4, s4, q4) = (handle.clone(), shared.clone(), quit.clone());
        let events = std::thread::Builder::new()
            .name("hasami-mpv-events".into())
            .spawn(move || event_loop(h4, s4, q4, events))
            .map_err(|e| e.to_string())?;
        Ok(Player { handle, shared, render: Some(render), events: Some(events), quit })
    }

    /// Opens a file, optionally at `start` seconds, paused or playing.
    pub fn load(&self, path: &Path, start: Option<f64>, paused: bool) -> Result<(), String> {
        // Async requests run in order, so both are set before the file opens.
        self.handle.set_async("pause", if paused { "yes" } else { "no" })?;
        let start = start.map_or("none".to_string(), |t| format!("{t:.6}"));
        self.handle.set_async("start", &start)?;
        let p = path.to_string_lossy();
        self.handle.command_async(0, &["loadfile", &p, "replace"])
    }

    pub fn set_pause(&self, paused: bool) {
        let _ = self.handle.set_async("pause", if paused { "yes" } else { "no" });
    }

    pub fn toggle_pause(&self) {
        let _ = self.handle.command_async(0, &["cycle", "pause"]);
    }

    pub fn seek(&self, t: f64, mode: Seek) {
        let _ = self.handle.command_async(0, &["seek", &format!("{:.6}", t.max(0.0)), mode.flag()]);
    }

    /// One frame forward (pauses).
    pub fn frame_step(&self) {
        let _ = self.handle.command_async(0, &["frame-step"]);
    }

    /// One frame back (pauses; an exact seek inside mpv).
    pub fn frame_back_step(&self) {
        let _ = self.handle.command_async(0, &["frame-back-step"]);
    }

    pub fn set_speed(&self, speed: f64) {
        let _ = self.handle.set_async("speed", &format!("{speed}"));
    }

    /// Forward or backward playback (mpv's `play-direction`; backward is costly but works).
    pub fn set_backward(&self, backward: bool) {
        let _ = self.handle.set_async("play-direction", if backward { "backward" } else { "forward" });
    }

    /// Sets any mpv property, asynchronously (`ab-loop-a`, `volume`, `mute`, `vf`, `af`…).
    pub fn set_prop(&self, name: &str, value: &str) {
        let _ = self.handle.set_async(name, value);
    }

    /// Runs any mpv command, asynchronously.
    pub fn run(&self, args: &[&str]) {
        let _ = self.handle.command_async(0, args);
    }

    /// The pixel box the preview occupies. Frames are rendered to fit it (keeping the aspect,
    /// never above the video's own size). A change re-renders the current frame.
    pub fn set_box(&self, w: u32, h: u32) {
        let old = (self.shared.box_w.swap(w, Ordering::Relaxed), self.shared.box_h.swap(h, Ordering::Relaxed));
        if old != (w, h) {
            self.shared.kick(true);
        }
    }

    /// Reads a property now (blocks briefly on the mpv core: tests and benchmarks only).
    pub fn get_f64(&self, name: &str) -> Option<f64> {
        self.handle.get_f64(name)
    }

    pub fn get_i64(&self, name: &str) -> Option<i64> {
        self.handle.get_i64(name)
    }

    /// A blocking command (tests and benchmarks only).
    pub fn command(&self, args: &[&str]) -> Result<(), String> {
        self.handle.command(args)
    }

    /// Sets a property and waits (tests and benchmarks only).
    pub fn set(&self, name: &str, value: &str) -> Result<(), String> {
        self.handle.set(name, value)
    }

    pub fn stats(&self) -> Stats {
        self.shared.stats.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn reset_stats(&self) {
        *self.shared.stats.lock().unwrap_or_else(|e| e.into_inner()) = Stats::default();
    }

    /// Keep every render time in [`Stats::samples`] (benchmarks).
    pub fn keep_samples(&self, on: bool) {
        self.shared.keep_samples.store(on, Ordering::Relaxed);
    }

    /// Frames rendered, seek restarts and files loaded so far.
    pub fn counters(&self) -> (u64, u64, u64) {
        let p = self.shared.progress.lock().unwrap_or_else(|e| e.into_inner());
        (p.frames, p.restarts, p.loaded)
    }

    /// Blocks until `ready(frames, restarts, loaded)` holds, an error arrives or `timeout`
    /// passes. For headless scenes, tests and benchmarks; never on a live UI thread.
    pub fn wait_until(&self, timeout: Duration, ready: impl Fn(u64, u64, u64) -> bool) -> Result<(), String> {
        let end = Instant::now() + timeout;
        let mut p = self.shared.progress.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(e) = p.error.take() {
                return Err(e);
            }
            if ready(p.frames, p.restarts, p.loaded) {
                return Ok(());
            }
            let now = Instant::now();
            if now >= end {
                return Err("timed out waiting for mpv".into());
            }
            p = self.shared.progress_cv.wait_timeout(p, end - now).unwrap().0;
        }
    }

    /// Exact seek, then wait for its frame (headless only).
    pub fn seek_and_wait(&self, t: f64, timeout: Duration) -> Result<(), String> {
        let (f0, r0, _) = self.counters();
        self.handle.command(&["seek", &format!("{:.6}", t.max(0.0)), "absolute+exact"])?;
        if !self.has_picture() {
            // Sound only: no frame will come.
            return self.wait_until(timeout, |_, r, _| r > r0);
        }
        self.wait_until(timeout, |f, r, _| r > r0 && f > f0)?;
        self.redraw_and_wait(timeout)
    }

    /// Renders the frame mpv holds now and waits for it. A frame counted before the seek's
    /// restart event can still be the old picture (a redraw); this one can't.
    pub fn redraw_and_wait(&self, timeout: Duration) -> Result<(), String> {
        if !self.has_picture() {
            return Ok(());
        }
        let (f0, _, _) = self.counters();
        self.shared.kick(true);
        self.wait_until(timeout, |f, _, _| f > f0)
    }

    /// mpv has a picture to render (false for sound-only files and before one opens).
    pub fn has_picture(&self) -> bool {
        self.shared.video_w.load(Ordering::Relaxed) > 0 && self.shared.video_h.load(Ordering::Relaxed) > 0
    }

    /// Opens a file without video (sound only) and waits until it is ready (headless only).
    pub fn load_and_wait_no_video(&self, path: &Path, timeout: Duration) -> Result<(), String> {
        let (_, r0, l0) = self.counters();
        self.load(path, Some(0.0), true)?;
        self.wait_until(timeout, |_, r, l| l > l0 && r > r0)
    }

    /// Opens `path` paused at `start` and waits for its first frame (headless only).
    pub fn load_and_wait(&self, path: &Path, start: Option<f64>, timeout: Duration) -> Result<(), String> {
        let (f0, r0, l0) = self.counters();
        self.load(path, start, true)?;
        self.wait_until(timeout, |f, r, l| l > l0 && r > r0 && f > f0)?;
        self.redraw_and_wait(timeout)
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.quit.store(true, Ordering::SeqCst);
        {
            let mut w = self.shared.wake.lock().unwrap_or_else(|e| e.into_inner());
            w.quit = true;
            self.shared.wake_cv.notify_one();
        }
        // The render context goes first (render.h: free it before the core).
        if let Some(t) = self.render.take() {
            let _ = t.join();
        }
        self.handle.wakeup();
        if let Some(t) = self.events.take() {
            let _ = t.join();
        }
    }
}

/// The time to seek to (exactly) for frame `n` of a stream at `fps`. mpv's exact seek shows the
/// first frame whose time is at or after the target, so aim half a frame early: timestamps that
/// are not exact multiples of 1/fps still land on frame `n`.
pub fn frame_seek_time(n: u64, fps: f64) -> f64 {
    if n == 0 || fps.is_nan() || fps <= 0.0 { 0.0 } else { (n as f64 - 0.5) / fps }
}

/// The largest even size with the video's aspect that fits `bw × bh` and the video itself.
pub fn fit_size(vw: u32, vh: u32, bw: u32, bh: u32) -> (u32, u32) {
    if vw == 0 || vh == 0 {
        return (0, 0);
    }
    let (bw, bh) = if bw == 0 || bh == 0 { (vw, vh) } else { (bw.min(vw), bh.min(vh)) };
    let s = (bw as f64 / vw as f64).min(bh as f64 / vh as f64);
    let even = |x: f64| ((x.round() as u32) & !1).max(2);
    (even(vw as f64 * s), even(vh as f64 * s))
}

/// An over-allocated buffer whose working area starts at a 64-byte boundary, as mpv's SW
/// renderer prefers (unaligned targets make it copy the whole frame).
struct Aligned {
    buf: Vec<u8>,
}

impl Aligned {
    fn area(&mut self, len: usize) -> &mut [u8] {
        if self.buf.len() < len + 64 {
            self.buf = vec![0; len + 64];
        }
        let off = self.buf.as_ptr().align_offset(64);
        &mut self.buf[off..off + len]
    }
}

fn render_loop(ctx: RenderContext, shared: Arc<Shared>, sink: FrameSink) {
    let mut scratch = Aligned { buf: Vec::new() };
    loop {
        let (force, due) = {
            let mut w = shared.wake.lock().unwrap_or_else(|e| e.into_inner());
            while !w.dirty && !w.quit {
                w = shared.wake_cv.wait(w).unwrap();
            }
            if w.quit {
                break;
            }
            w.dirty = false;
            (std::mem::take(&mut w.force), w.due.take().unwrap_or_else(Instant::now))
        };
        let frame = ctx.update();
        if !frame && !force {
            continue;
        }
        let (vw, vh) = (shared.video_w.load(Ordering::Relaxed), shared.video_h.load(Ordering::Relaxed));
        let (bw, bh) = (shared.box_w.load(Ordering::Relaxed), shared.box_h.load(Ordering::Relaxed));
        let (w, h) = fit_size(vw, vh, bw, bh);
        if w == 0 {
            // No video yet (or audio only): let mpv consume the frame on a tiny target.
            if frame {
                let area = scratch.area(16 * 16 * 4);
                let _ = ctx.render_bgr0(16, 16, 64, area);
            }
            continue;
        }
        let row = w as usize * 4;
        let stride = row.next_multiple_of(64);
        let area = scratch.area(stride * h as usize);
        let t0 = Instant::now();
        if let Err(e) = ctx.render_bgr0(w, h, stride, area) {
            shared.note(|p| p.error = Some(e));
            continue;
        }
        let t1 = Instant::now();
        let bgra = pack_bgra(area, w as usize, h as usize, stride);
        let t2 = Instant::now();
        let seq = shared.seq.fetch_add(1, Ordering::Relaxed) + 1;
        sink(VideoFrame { width: w, height: h, bgra, seq, due, render: t1 - t0, copy: t2 - t1 });
        let done = Instant::now();
        {
            let mut s = shared.stats.lock().unwrap_or_else(|e| e.into_inner());
            let (r, l) = ((t1 - t0).as_secs_f64(), (done - due).as_secs_f64());
            s.frames += 1;
            s.render_sum += r;
            s.render_max = s.render_max.max(r);
            s.copy_sum += (t2 - t1).as_secs_f64();
            s.latency_sum += l;
            s.latency_max = s.latency_max.max(l);
            if shared.keep_samples.load(Ordering::Relaxed) {
                s.samples.push(r);
            }
        }
        shared.note(|p| p.frames += 1);
    }
    drop(ctx);
}

/// `bgr0` rows with padding → tightly packed BGRA with alpha 255 (mpv leaves the fourth byte
/// undefined, and Rune's BGRA surface uses alpha).
pub fn pack_bgra(src: &[u8], w: usize, h: usize, stride: usize) -> Vec<u8> {
    let row = w * 4;
    let mut out = vec![0u8; row * h];
    for (dst, s) in out.chunks_exact_mut(row).zip(src.chunks(stride)) {
        dst.copy_from_slice(&s[..row]);
        for px in dst.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
    }
    out
}

fn event_loop(handle: Arc<Handle>, shared: Arc<Shared>, quit: Arc<AtomicBool>, sink: EventSink) {
    let verbose = std::env::var_os("HASAMI_MPV_LOG").is_some();
    while !quit.load(Ordering::SeqCst) {
        let ev = match handle.wait_event(-1.0) {
            Event::None => continue,
            Event::Shutdown => break,
            Event::Log { prefix, level, text } => {
                let line = format!("mpv[{prefix}] {level}: {}", text.trim_end());
                match level.as_str() {
                    "error" | "fatal" => hasami_core::log::error(&line),
                    "warn" => hasami_core::log::warn(&line),
                    _ => hasami_core::log::debug(&line),
                }
                if verbose && !hasami_core::log::enabled(hasami_core::log::Level::Debug) {
                    eprintln!("{line}");
                }
                continue;
            }
            Event::FileLoaded => {
                shared.note(|p| p.loaded += 1);
                PlayerEvent::Loaded
            }
            Event::PlaybackRestart => {
                shared.note(|p| p.restarts += 1);
                PlayerEvent::Restart
            }
            Event::EndFile { error: Some(e), .. } => {
                let msg = format!("mpv could not open it: {e}.");
                shared.note(|p| p.error = Some(msg.clone()));
                PlayerEvent::Error(msg)
            }
            Event::Property { id, value, .. } => match (id, value) {
                (P_TIME, Value::Double(t)) => PlayerEvent::Time(t),
                (P_DURATION, Value::Double(d)) => PlayerEvent::Duration(d),
                (P_PAUSE, Value::Flag(b)) => PlayerEvent::Pause(b),
                (P_EOF, Value::Flag(b)) => PlayerEvent::Eof(b),
                (P_EOF, Value::None) => PlayerEvent::Eof(false),
                (P_SEEKING, Value::Flag(b)) => PlayerEvent::Seeking(b),
                (P_FPS, Value::Double(f)) => PlayerEvent::Fps(f),
                (P_SPEED, Value::Double(s)) => PlayerEvent::Speed(s),
                (P_DIRECTION, Value::Str(d)) => PlayerEvent::Backward(d == "backward"),
                // Either side can change alone (a crop, another file); "unavailable" (no
                // video, an audio file after a video) is 0, so no stale size is rendered.
                (P_DW | P_DH, v) => {
                    let n = if let Value::Int(n) = v { n.clamp(0, u32::MAX as i64) as u32 } else { 0 };
                    let slot = if id == P_DW { &shared.video_w } else { &shared.video_h };
                    if slot.swap(n, Ordering::Relaxed) == n {
                        continue;
                    }
                    shared.kick(true);
                    PlayerEvent::VideoSize(shared.video_w.load(Ordering::Relaxed), shared.video_h.load(Ordering::Relaxed))
                }
                _ => continue,
            },
            _ => continue,
        };
        sink(ev);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_keeps_aspect_and_caps() {
        assert_eq!(fit_size(1920, 1080, 0, 0), (1920, 1080));
        assert_eq!(fit_size(1920, 1080, 1280, 1280), (1280, 720));
        assert_eq!(fit_size(1920, 1080, 4000, 4000), (1920, 1080));
        assert_eq!(fit_size(1080, 1920, 1000, 500), (280, 500));
        assert_eq!(fit_size(0, 1080, 100, 100), (0, 0));
        assert_eq!(fit_size(3, 3, 1, 1), (2, 2));
    }

    #[test]
    fn pack_sets_alpha_and_drops_padding() {
        let stride = 16;
        let mut src = vec![7u8; stride * 2];
        src[3] = 0;
        let out = pack_bgra(&src, 2, 2, stride);
        assert_eq!(out.len(), 16);
        assert!(out.chunks(4).all(|p| p == [7, 7, 7, 255]));
    }
}
