//! The bridge from `hasami_media::Player` to Rune: frames go straight into a `NativeSurface`
//! from the render thread (latest wins, Rune redraws only when one arrives), the playhead and
//! the timecodes move through `Live` values from the event thread (no view rebuild while
//! playing), and the few discrete changes (pause, duration, size, errors) reach the state
//! through `AppHandle::update_if`, returning true only when something visible changed.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hasami_core::timecode;
use hasami_media::{FrameSink, Options, Player, PlayerEvent, VideoFrame};
use rune::native_surface::{ByteFrame, ColorInfo, Format};
use rune::{AppHandle, Live, LiveText, NativeSurface};

use crate::state::State;

/// The playhead's cap (the little timecode flag), in points.
pub const CAP_W: f32 = 58.0;
pub const CAP_H: f32 = 18.0;

struct F64(AtomicU64);

impl F64 {
    fn new(v: f64) -> F64 {
        F64(AtomicU64::new(v.to_bits()))
    }
    fn get(&self) -> f64 {
        f64::from_bits(self.0.load(Ordering::Relaxed))
    }
    fn set(&self, v: f64) {
        self.0.store(v.to_bits(), Ordering::Relaxed);
    }
}

/// Values that change every frame, shared with the player's threads.
pub struct Live2 {
    /// `01:23.45`, the big clock in the transport.
    pub clock: LiveText,
    /// `frame 2505`
    pub frame: LiveText,
    /// The playhead's line and cap in the timeline, `[x, y, w, h]` in the lanes' points.
    pub line: Live<[f32; 4]>,
    pub cap: Live<[f32; 4]>,
    /// The cap's text, `23.45`.
    pub cap_text: LiveText,
    /// Render stats line for the info overlay.
    pub stats: LiveText,
    /// The timeline's hover card (`[x, y, w, h]` in the timeline's points) and its timecode.
    pub hover: Live<[f32; 4]>,
    pub hover_text: LiveText,
    /// The thin line under the pointer through the lanes (`[x, y, w, h]` in the lanes' zone).
    pub skim: Live<[f32; 4]>,
    time: F64,
    duration: F64,
    fps: F64,
    /// The timeline's visible window, seconds.
    view0: F64,
    view1: F64,
    /// The lanes' geometry: the x of the window's start, its width, the playhead's top and height.
    geom: [AtomicU32; 4],
    /// While the user drags, the pointer owns the playhead, not mpv's clock.
    pub scrubbing: AtomicBool,
    /// Released: the pointer keeps the playhead until mpv lands there (its next restart).
    pub releasing: AtomicBool,
    pub playing: AtomicBool,
    /// Set when playback ran out of the visible window: the UI pages the timeline.
    pub page: AtomicBool,
}

impl Live2 {
    pub fn new() -> Self {
        Live2 {
            clock: LiveText::new("00:00.00"),
            frame: LiveText::new("frame 0"),
            line: Live::new([-100.0, 0.0, 2.0, 0.0]),
            cap: Live::new([-100.0, 0.0, CAP_W, CAP_H]),
            cap_text: LiveText::new("0.00"),
            stats: LiveText::new(""),
            hover: Live::new([-1000.0, 0.0, 0.0, 0.0]),
            hover_text: LiveText::new(""),
            skim: Live::new([-1000.0, 0.0, 1.0, 0.0]),
            time: F64::new(0.0),
            duration: F64::new(0.0),
            fps: F64::new(0.0),
            view0: F64::new(0.0),
            view1: F64::new(0.0),
            geom: [const { AtomicU32::new(0) }; 4],
            scrubbing: AtomicBool::new(false),
            releasing: AtomicBool::new(false),
            playing: AtomicBool::new(false),
            page: AtomicBool::new(false),
        }
    }

    pub fn time(&self) -> f64 {
        self.time.get()
    }

    pub fn set_duration(&self, d: f64) {
        self.duration.set(d.max(0.0));
        self.show(self.time());
    }

    pub fn set_fps(&self, f: f64) {
        self.fps.set(f.max(0.0));
    }

    /// The view tells where the timeline is: the window `[v0, v1]` seconds drawn from `x0`
    /// over `w` points, and the playhead's vertical span.
    #[allow(clippy::too_many_arguments)]
    pub fn set_timeline(&self, v0: f64, v1: f64, x0: f32, w: f32, top: f32, h: f32, shown: bool) {
        let (v0, v1) = if shown { (v0, v1) } else { (0.0, 0.0) };
        let g = [x0, w, top, h].map(f32::to_bits);
        let same = self.view0.get() == v0 && self.view1.get() == v1 && (0..4).all(|i| self.geom[i].load(Ordering::Relaxed) == g[i]);
        if same {
            return;
        }
        self.view0.set(v0);
        self.view1.set(v1);
        for (slot, v) in self.geom.iter().zip(g) {
            slot.store(v, Ordering::Relaxed);
        }
        self.show(self.time());
    }

    /// Seconds per point in the timeline.
    pub fn spp(&self) -> f64 {
        let w = f32::from_bits(self.geom[1].load(Ordering::Relaxed)).max(1.0);
        (self.view1.get() - self.view0.get()) / w as f64
    }

    /// The lanes' full width (the window's part plus the insets).
    pub fn lanes_w(&self) -> f32 {
        f32::from_bits(self.geom[1].load(Ordering::Relaxed)) + 2.0 * f32::from_bits(self.geom[0].load(Ordering::Relaxed))
    }

    /// mpv's clock moved (ignored while the pointer owns the playhead).
    pub fn on_time(&self, t: f64) {
        if self.scrubbing.load(Ordering::Relaxed) {
            return;
        }
        self.show(t);
    }

    /// Puts the playhead, the timecodes and the frame number at `t`.
    pub fn show(&self, t: f64) {
        self.time.set(t);
        let (v0, v1) = (self.view0.get(), self.view1.get());
        let [x0, w, top, h] = [0, 1, 2, 3].map(|i| f32::from_bits(self.geom[i].load(Ordering::Relaxed)));
        let x = if v1 > v0 && t >= v0 - 1e-6 && t <= v1 + 1e-6 { x0 + ((t - v0) / (v1 - v0)) as f32 * w } else { -1000.0 };
        self.line.set([x - 1.0, top + CAP_H - 2.0, 2.0, (h - CAP_H + 2.0).max(0.0)]);
        self.cap.set([x - CAP_W / 2.0, top, CAP_W, CAP_H]);
        let tc = timecode::format(t);
        // The flag is narrow: past an hour it drops the hundredths (`1:01:40`).
        let cap = if t >= 3600.0 { tc.split('.').next().unwrap_or(&tc) } else { tc.strip_prefix("00:").unwrap_or(&tc) };
        self.cap_text.set(cap.to_string());
        self.clock.set(tc);
        self.frame.set(format!("frame {}", timecode::frame_at(t, self.fps.get())));
        if v1 > v0 && (t > v1 || t < v0) && self.playing.load(Ordering::Relaxed) {
            self.page.store(true, Ordering::Relaxed);
        }
    }
}

/// Per-second render numbers, for the info overlay and `HASAMI_STATS=1` on stderr.
struct Meter {
    since: Instant,
    frames: u32,
    render: f64,
    latency: f64,
    latency_max: f64,
}

/// The frame sink: BGRA bytes straight into the surface (latest wins), from the render thread.
pub fn frame_sink(surface: NativeSurface, live: Arc<Live2>) -> FrameSink {
    let print = std::env::var_os("HASAMI_STATS").is_some_and(|v| !v.is_empty());
    let meter = Mutex::new(Meter { since: Instant::now(), frames: 0, render: 0.0, latency: 0.0, latency_max: 0.0 });
    Box::new(move |f: VideoFrame| {
        let (w, h, seq, due, render) = (f.width, f.height, f.seq, f.due, f.render);
        let frame = ByteFrame { width: w, height: h, format: Format::Bgra, color: ColorInfo::default(), planes: [f.bgra, Vec::new()] };
        if let Err(e) = surface.push_bytes(frame, seq) {
            // Once is enough: a surface that refuses frames refuses every one.
            static TOLD: std::sync::Once = std::sync::Once::new();
            TOLD.call_once(|| hasami_core::log::error(format!("preview frame dropped: {e}")));
        }
        let mut m = meter.lock().unwrap_or_else(|e| e.into_inner());
        let lat = due.elapsed().as_secs_f64();
        m.frames += 1;
        m.render += render.as_secs_f64();
        m.latency += lat;
        m.latency_max = m.latency_max.max(lat);
        let el = m.since.elapsed();
        if el >= Duration::from_secs(1) {
            let n = m.frames.max(1) as f64;
            let line = format!(
                "{w}×{h} · {:.1} fps · render {:.2} ms · due→surface {:.2} ms (max {:.2})",
                m.frames as f64 / el.as_secs_f64(),
                m.render / n * 1e3,
                m.latency / n * 1e3,
                m.latency_max * 1e3
            );
            if print {
                eprintln!("hasami stats: {line}");
            }
            live.stats.set(line);
            *m = Meter { since: Instant::now(), frames: 0, render: 0.0, latency: 0.0, latency_max: 0.0 };
        }
    })
}

/// The event sink: the clock through `Live`, the rest through `update_if`.
pub fn event_sink(live: Arc<Live2>, handle: Option<AppHandle<State>>) -> hasami_media::EventSink {
    Box::new(move |ev: PlayerEvent| {
        match &ev {
            PlayerEvent::Time(t) => {
                live.on_time(*t);
                // Playback left the visible window: page the timeline (one commit, rarely).
                if live.page.swap(false, Ordering::Relaxed)
                    && let Some(h) = &handle
                {
                    let t = *t;
                    h.update_if(move |s: &mut State, tx| {
                        tx.instant();
                        s.follow(t)
                    });
                }
                return;
            }
            PlayerEvent::Duration(d) => live.set_duration(*d),
            PlayerEvent::Fps(f) => live.set_fps(*f),
            PlayerEvent::Pause(p) => live.playing.store(!*p, Ordering::Relaxed),
            PlayerEvent::Restart if live.releasing.swap(false, Ordering::Relaxed) => {
                live.scrubbing.store(false, Ordering::Relaxed);
            }
            _ => {}
        }
        if let Some(h) = &handle {
            h.update_if(move |s: &mut State, tx| {
                tx.instant();
                s.apply(ev)
            });
        }
    })
}

/// Starts the preview player for the live window (sound on; `HASAMI_HWDEC` picks the decoder).
pub fn start_live(surface: &NativeSurface, live: &Arc<Live2>, handle: AppHandle<State>, hwdec: bool) -> Result<Player, String> {
    let mut opts = Options::default();
    // The setting turns GPU decoding on; `HASAMI_HWDEC` (already in the default) still wins.
    if hwdec && std::env::var_os("HASAMI_HWDEC").is_none() {
        opts.hwdec = "auto-copy".into();
    }
    Player::new(opts, frame_sink(surface.clone(), live.clone()), event_sink(live.clone(), Some(handle)))
}

/// A silent player for headless scenes (no handle: the state reads what it needs itself).
pub fn start_headless(surface: &NativeSurface, live: &Arc<Live2>) -> Result<Player, String> {
    Player::new(Options::headless(), frame_sink(surface.clone(), live.clone()), event_sink(live.clone(), None))
}
