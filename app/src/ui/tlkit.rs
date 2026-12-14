//! The timeline pieces the sequence timeline and the grid editor share:
//! the clock (the visible window, the soundtrack's length and waveform, the proxy preview),
//! the ruler and playhead, scrubbing, zoom and pan, waveform bars, a clip's trim edges, the
//! transport under the preview, the preview's "being made" card, and the soundtrack lane at
//! its real length with its side-panel box.
//!
//! Each editor keeps a [`Clock`] and names itself by [`Kind`]; the pieces find the clock and
//! the editor's length through it, so a handler needs no more than the kind.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use hasami_core::project::DubMode;
use rune::{Color, Cursor, Drag, El, Phase, TextStyle, Tx, col, el, row, text};

use crate::icons;
use crate::kit::{self, t};
use crate::preview::{CAP_H, CAP_W};
use crate::proxy::{self, Kind, Preview};
use crate::soundtrack::Scope;
use crate::state::State;
use crate::theme::{self, PAL};

// ── State ───────────────────────────────────────────────────────────────────────────────

/// The soundtrack under the sequence or grid as a timeline draws it: its length and waveform.
#[derive(Clone, Debug, Default)]
pub struct Song {
    pub path: PathBuf,
    /// Seconds; `None` until read.
    pub len: Option<f64>,
    /// Peaks, 0–255, `WAVE_RATE` per second.
    pub wave: Arc<Vec<u8>>,
}

/// A drag on a shared piece of the timeline.
#[derive(Clone, Debug, PartialEq)]
pub enum LDrag {
    /// A clip's edge: its in and out when the drag began.
    Trim { id: u64, head: bool, start: f64, end: f64 },
    /// The soundtrack, from where its file started.
    Song { at: f64 },
    Fade { base: f64 },
    Volume { base: f64 },
    Scrub,
}

/// An editor's clock: what it shows of its timeline, the soundtrack, the preview.
pub struct Clock {
    /// The visible window, in the editor's seconds.
    pub view: (f64, f64),
    pub song: Option<Song>,
    /// The proxy and its player.
    pub pv: Preview,
    pub drag: Option<LDrag>,
}

impl Clock {
    pub fn new(kind: Kind) -> Self {
        Clock { view: (0.0, 10.0), song: None, pv: Preview::new(kind), drag: None }
    }
}

pub fn clock(s: &State, k: Kind) -> &Clock {
    match k {
        Kind::Sequence => &s.seq.tl,
        Kind::Grid => &s.grid_ed.tl,
    }
}

pub fn clock_mut(s: &mut State, k: Kind) -> &mut Clock {
    match k {
        Kind::Sequence => &mut s.seq.tl,
        Kind::Grid => &mut s.grid_ed.tl,
    }
}

/// One of two by kind (keys and handlers must be `'static`).
pub fn by<T>(k: Kind, sq: T, gr: T) -> T {
    match k {
        Kind::Sequence => sq,
        Kind::Grid => gr,
    }
}

/// The editor's length in output seconds.
pub fn total(s: &State, k: Kind) -> f64 {
    match k {
        Kind::Sequence => crate::ui::sequence::lay(s).total,
        Kind::Grid => crate::ui::grid_editor::clock_total(s),
    }
}

// ── Geometry ────────────────────────────────────────────────────────────────────────────

/// Inset of the lanes on both sides.
pub const PAD: f32 = 12.0;
pub const RULER: f32 = 22.0;
/// A clip's edge handles.
pub const EDGE: f32 = 8.0;
/// A press that moves less than this is a click.
pub const CLICK: f32 = 4.0;
/// The longest fade out the handle takes.
const MAX_FADE: f64 = 20.0;
pub const WAVE_RATE: f64 = hasami_media::thumbs::WAVE_RATE;

/// Seconds ↔ points of the lanes.
#[derive(Clone, Copy)]
pub struct Map {
    pub v0: f64,
    pub v1: f64,
    pub w: f32,
}

impl Map {
    /// The map handlers use: the window and the lanes' width at the last view.
    pub fn of(s: &State, k: Kind) -> Map {
        let c = clock(s, k);
        Map { v0: c.view.0, v1: c.view.1, w: c.pv.live.lanes_w().max(1.0) }
    }
    pub fn inner(&self) -> f32 {
        (self.w - 2.0 * PAD).max(1.0)
    }
    pub fn spp(&self) -> f64 {
        (self.v1 - self.v0) / self.inner() as f64
    }
    pub fn x(&self, t: f64) -> f32 {
        PAD + ((t - self.v0) / (self.v1 - self.v0).max(1e-9)) as f32 * self.inner()
    }
    pub fn t(&self, x: f32) -> f64 {
        self.v0 + (x - PAD) as f64 * self.spp()
    }
    /// `[a, b]` as `(x, w)` clipped a little beyond the lanes; `None` off screen.
    pub fn span(&self, a: f64, b: f64) -> Option<(f32, f32)> {
        let (xa, xb) = (self.x(a).max(-40.0), self.x(b).min(self.w + 40.0));
        (xb > -40.0 && xa < self.w + 40.0 && xb > xa).then_some((xa, xb - xa))
    }
}

/// The map of the view being built: the lanes' measured width, and the live playhead told
/// where the lanes are (`zone_h` points tall).
pub fn view_map(s: &State, k: Kind, lanes_w: f32, zone_h: f32, shown: bool) -> Map {
    let c = clock(s, k);
    let (v0, v1) = if c.view.1 > c.view.0 { c.view } else { (0.0, 10.0) };
    let m = Map { v0, v1, w: lanes_w };
    c.pv.live.set_timeline(v0, v1, PAD, m.inner(), 0.0, zone_h, shown);
    m
}

// ── Window: fit, zoom, pan, follow ──────────────────────────────────────────────────────

/// The soundtrack's rounds on the editor's clock (`Soundtrack::rounds`), once its length is
/// known.
pub fn song_rounds(s: &State, k: Kind, total: f64) -> Vec<(f64, f64)> {
    match (&s.doc.soundtrack, clock(s, k).song.as_ref().and_then(|g| g.len)) {
        (Some(st), Some(len)) => st.rounds(len, total),
        _ => vec![],
    }
}

/// The far end the timeline shows: the editor's length, or the soundtrack when it goes on
/// (and a grid cell's part past the end, "End on shortest").
pub fn extent(s: &State, k: Kind) -> f64 {
    let tot = total(s, k);
    let song_end = song_rounds(s, k, tot).first().map_or(0.0, |r| r.1);
    let own = match k {
        Kind::Sequence => tot,
        Kind::Grid => crate::ui::grid_editor::lay(s).lanes.iter().map(|l| l.len).fold(tot, f64::max),
    };
    own.max(song_end).max(1.0)
}

/// Everything in view.
pub fn fit(s: &mut State, k: Kind) {
    let e = extent(s, k);
    clock_mut(s, k).view = (0.0, e * 1.03);
}

pub fn zoom_at(s: &mut State, k: Kind, anchor: f64, factor: f64) {
    let max_w = extent(s, k) * 1.5;
    let (a, b) = clock(s, k).view;
    let w = ((b - a) * factor).clamp(0.4, max_w.max(0.4));
    let f = if b > a { (anchor - a) / (b - a) } else { 0.5 };
    let a = (anchor - w * f).max(0.0);
    clock_mut(s, k).view = (a, a + w);
}

/// Zooms around the window's middle.
pub fn zoom_mid(s: &mut State, k: Kind, factor: f64) {
    let (a, b) = clock(s, k).view;
    zoom_at(s, k, (a + b) / 2.0, factor);
}

pub fn pan(s: &mut State, k: Kind, dt: f64) {
    let e = extent(s, k);
    let (a, b) = clock(s, k).view;
    let w = b - a;
    let a = (a + dt).clamp(0.0, (e * 1.05 - w).max(0.0));
    clock_mut(s, k).view = (a, a + w);
}

/// Playback left the window: page it. True when the view moved.
pub fn follow(s: &mut State, k: Kind, t: f64) -> bool {
    let (a, b) = clock(s, k).view;
    if t >= a && t <= b {
        return false;
    }
    let w = b - a;
    let a = (t - w * 0.1).max(0.0);
    clock_mut(s, k).view = (a, a + w);
    true
}

// ── The soundtrack's length and waveform ────────────────────────────────────────────────

/// Every frame while the editor shows: reads the soundtrack's length and waveform when it
/// changed (once per file, on a thread). Cheap.
pub fn poll_song(s: &mut State, k: Kind) {
    let path = s.doc.soundtrack.as_ref().map(|st| st.path.clone());
    if path.as_ref() == clock(s, k).song.as_ref().map(|g| &g.path) {
        return;
    }
    let Some(path) = path else {
        clock_mut(s, k).song = None;
        return;
    };
    clock_mut(s, k).song = Some(Song { path: path.clone(), len: None, wave: Arc::new(Vec::new()) });
    let (Some(ffmpeg), Some(ffprobe)) = (s.tools.ffmpeg.clone(), s.tools.ffprobe.clone()) else { return };
    let read = move || {
        let len = hasami_core::cache::Store::user().probe(&ffprobe, &path).ok().map(|i| i.duration).filter(|d| *d > 0.0);
        let wave = hasami_media::thumbs::waveform(&ffmpeg, &path).unwrap_or_default();
        let len = len.or_else(|| (!wave.is_empty()).then(|| wave.len() as f64 / WAVE_RATE));
        (path, len, wave)
    };
    if rune::is_headless() {
        let (p, len, wave) = read();
        clock_mut(s, k).song = Some(Song { path: p, len, wave: Arc::new(wave) });
        return;
    }
    let Some(app) = s.handle.clone() else { return };
    let _ = std::thread::Builder::new().name(format!("hasami-{}-song", k.prefix())).spawn(move || {
        let (p, len, wave) = read();
        app.update(move |s: &mut State, tx| {
            tx.instant();
            let c = clock_mut(s, k);
            if c.song.as_ref().is_some_and(|g| g.path == p) {
                c.song = Some(Song { path: p, len, wave: Arc::new(wave) });
            }
        });
    });
}

/// The soundtrack slides to `at` on the editor's clock (inside a gesture): never all of it
/// before the start, never after the end.
pub fn song_live(s: &mut State, k: Kind, at: f64) {
    let tot = total(s, k);
    let len = clock(s, k).song.as_ref().and_then(|g| g.len).unwrap_or(tot.max(1.0));
    let at = at.clamp(-(len - 0.1).max(0.0), (tot - 0.1).max(0.0));
    crate::soundtrack::tweak_live(s, Scope::Whole, |st| st.set_at(at));
}

// ── Clips ───────────────────────────────────────────────────────────────────────────────

/// A clip's picture at output second `at` of it (its strip), else its source's poster.
pub fn clip_pic_at<'a>(s: &'a State, c: &hasami_core::project::Clip, at: f64) -> Option<&'a rune::Pixels> {
    let m = s.media.get(&c.source)?;
    let tm = (c.start + at.max(0.0) * c.speed.max(0.01)).min(c.end);
    m.thumb_at(tm).or_else(|| m.picture(s.doc.source(c.source).map_or(0.0, |x| x.duration())))
}

/// Scenes: a made-up song (no file) under the whole result: its length and a waveform shaped
/// like music.
pub fn fake_song(s: &mut State, k: Kind, len: f64, st: hasami_core::project::Soundtrack) {
    let n = (len * WAVE_RATE) as usize;
    let wave: Vec<u8> = (0..n)
        .map(|i| {
            let t = i as f64 / WAVE_RATE;
            let beat = ((t * 2.0 * std::f64::consts::PI * 2.0).sin().abs() * 0.6 + 0.3) * (0.75 + 0.25 * (t * 0.37).sin());
            (beat.clamp(0.0, 1.0) * 255.0) as u8
        })
        .collect();
    clock_mut(s, k).song = Some(Song { path: st.path.clone(), len: Some(len), wave: Arc::new(wave) });
    s.doc.soundtrack = Some(st);
    fit(s, k);
}

// ── Clips' edges──────────────────────────────────────────────────────────────────────

/// A clip's in or out moved by `d_out` output seconds from where the drag began (no undo
/// step of its own: inside a gesture).
pub fn trim_live(s: &mut State, id: u64, head: bool, start: f64, end: f64, d_out: f64) {
    let Some(c) = s.doc.clip(id) else { return };
    let src_dur = s.doc.source(c.source).map_or(0.0, |x| x.duration());
    let (a, b) = hasami_core::sequence::trim(start, end, c.speed, src_dur, head, d_out);
    if let Some(c) = s.doc.clip_mut(id) {
        c.start = a;
        c.end = b;
    }
}

/// A clip's trim handle on a block `w` × `h` points (its left edge when `head`). The whole
/// drag is one undo step; `pick` runs on press (the editor selects the clip).
pub fn edge(k: Kind, id: u64, head: bool, w: f32, h: f32, sel: bool, pick: fn(&mut State, u64)) -> El {
    let ex = if head { 0.0 } else { w - EDGE };
    el().key(format!("{}-edge-{}-{id}", k.prefix(), if head { "in" } else { "out" }))
        .role("slider")
        .label(if head { "Clip in point" } else { "Clip out point" })
        .help(if head { "Drag to trim the start" } else { "Drag to trim the end" })
        .absolute(ex, 0.0)
        .size(EDGE, h)
        .center()
        .cursor(Cursor::ResizeColumn)
        .fill(if sel { PAL.claw } else { Color::WHITE.alpha(0.0) })
        .hover(PAL.claw.alpha(0.8))
        .child(el().w(2.0).h((h * 0.3).clamp(8.0, 18.0)).radius(1.0).fill(Color::WHITE.alpha(if sel { 0.7 } else { 0.35 })))
        .on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| edge_drag(s, k, d, tx, id, head, pick))
}

fn edge_drag(s: &mut State, k: Kind, d: &mut Drag, tx: &mut Tx, id: u64, head: bool, pick: fn(&mut State, u64)) {
    tx.instant();
    let spp = clock(s, k).pv.live.spp();
    match d.phase {
        Phase::Down => {
            let Some(c) = s.doc.clip(id) else { return };
            let (start, end) = (c.start, c.end);
            pick(s, id);
            clock_mut(s, k).drag = Some(LDrag::Trim { id, head, start, end });
            s.gesture_begin();
        }
        Phase::Move => {
            if let Some(LDrag::Trim { start, end, .. }) = clock(s, k).drag.clone() {
                trim_live(s, id, head, start, end, d.dx as f64 * spp);
            }
        }
        Phase::Up => {
            if let Some(LDrag::Trim { start, end, .. }) = clock_mut(s, k).drag.take() {
                if d.cancelled() {
                    trim_live(s, id, head, start, end, 0.0);
                }
                s.gesture_end();
            }
        }
    }
}

// ── Ruler, playhead, scrubbing, the lanes' box ──────────────────────────────────────────

/// The major tick step (seconds) and how many minor ticks divide it.
pub fn ticks(spp: f64) -> (f64, u32) {
    const NICE: [f64; 14] = [0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1800.0];
    let major = NICE.into_iter().find(|n| n / spp >= 80.0).unwrap_or(3600.0);
    (major, if [0.2, 2.0, 120.0].contains(&major) { 4 } else if [15.0, 30.0, 1800.0].contains(&major) { 3 } else { 5 })
}

pub fn tick_label(tm: f64, major: f64) -> String {
    let total = tm.round() as u64;
    if major < 1.0 {
        let ds = (tm * 10.0).round() as u64;
        format!("{}:{:02}.{}", ds / 600, (ds / 10) % 60, ds % 10)
    } else {
        format!("{}:{:02}", total / 60, total % 60)
    }
}

/// The ruler across the top of the lanes.
pub fn ruler(k: Kind, m: &Map, zone: El) -> El {
    let (major, div) = ticks(m.spp());
    let minor = major / div as f64;
    let mut z = zone.child(el().key(format!("{}-ruler", k.prefix())).role("slider").label("Playhead").absolute(0.0, 0.0).w(m.w).h(RULER).cursor(Cursor::Pointer));
    for i in (m.v0 / minor).floor() as i64..=(m.v1 / minor).ceil() as i64 {
        let tm = i as f64 * minor;
        let x = m.x(tm);
        if tm < -1e-9 || x < PAD - 0.5 || x > m.w - PAD + 0.5 {
            continue;
        }
        let big = i.rem_euclid(div as i64) == 0;
        let (th, c) = if big { (8.0, PAL.text_3) } else { (4.0, PAL.border_strong) };
        z = z.child(el().absolute(x, RULER - th).w(1.0).h(th).fill(c));
        if big && x < m.w - PAD - 30.0 {
            z = z.child(text(tick_label(tm, major)).font(theme::TIME_TINY).color(PAL.text_2).absolute(x + 4.0, 2.0));
        }
    }
    z
}

/// A drag on the ruler and the empty lanes moves the playhead. True on release when it was a
/// click below the ruler (the editor may let go of what is picked).
pub fn scrub_drag(s: &mut State, k: Kind, d: &mut Drag, tx: &mut Tx) -> bool {
    let m = Map::of(s, k);
    let tm = m.t(d.x).clamp(0.0, clock(s, k).pv.secs.max(total(s, k)));
    let live = clock(s, k).pv.live.clone();
    match d.phase {
        Phase::Down => {
            tx.instant();
            clock_mut(s, k).drag = Some(LDrag::Scrub);
            live.scrubbing.store(true, Ordering::Relaxed);
            proxy::seek(s, k, tm, false);
        }
        Phase::Move => {
            proxy::seek(s, k, tm, false);
            // The stills under the playhead change only with a view rebuild.
            if clock(s, k).pv.ready() { tx.live_only() } else { tx.instant() }
        }
        Phase::Up => {
            tx.instant();
            clock_mut(s, k).drag = None;
            proxy::seek(s, k, tm, true);
            live.releasing.store(true, Ordering::Relaxed);
            if !clock(s, k).pv.ready() {
                live.scrubbing.store(false, Ordering::Relaxed);
            }
            return d.dx.abs() < CLICK && d.dy.abs() < CLICK && d.y > RULER;
        }
    }
    false
}

/// The playhead's line and cap over `h` points of lanes (moved by `Live` values: no view
/// rebuild while playing).
pub fn playhead(s: &State, k: Kind, zone: El, h: f32) -> El {
    let live = &clock(s, k).pv.live;
    let p = k.prefix();
    zone.child(el().key(format!("{p}-playhead-line")).absolute(-100.0, 0.0).w(2.0).h(h).fill(PAL.text).shadow(0.0, 4.0, Color::BLACK.alpha(0.6)).live_rect(&live.line)).child(
        el().key(format!("{p}-playhead-cap"))
            .absolute(-100.0, 0.0)
            .w(CAP_W)
            .h(CAP_H)
            .radius(5.0)
            .center()
            .fill(PAL.text)
            .live_rect(&live.cap)
            .child(text("00:00.00").live_text(&live.cap_text).font(theme::TIME_TINY).color(PAL.bg)),
    )
}

/// The lanes' box, `h` tall: the wheel pans, Ctrl+wheel (a pinch on macOS) zooms.
pub fn lanes_box(k: Kind, h: f32) -> El {
    let mut lanes = el().key(by(k, "sq-lanes", "gr-lanes")).grow(1.0).min_w(0.0).h(h).on_wheel(move |s: &mut State, e: rune::WheelEvent, tx: &mut Tx| {
        tx.instant();
        let m = Map::of(s, k);
        let anchor = m.t(e.x);
        if e.mods.cmd || e.mods.ctrl {
            let step = if e.precise { (e.dy as f64 * -0.01).exp() } else if e.dy > 0.0 { 0.8 } else { 1.25 };
            zoom_at(s, k, anchor, 1.0 / step);
        } else {
            pan(s, k, -((e.dx + e.dy) as f64) * m.spp());
        }
        true
    });
    if cfg!(target_os = "macos") {
        lanes = lanes.on_magnify(move |s: &mut State, e: rune::MagnifyEvent, tx: &mut Tx| {
            tx.instant();
            let m = Map::of(s, k);
            zoom_at(s, k, m.t(e.x), 1.0 / (1.0 + e.delta as f64).max(0.2));
            true
        });
    }
    lanes
}

/// A track name with an optional line under it.
pub fn head(name: &str, sub: Option<El>, h: f32) -> El {
    let mut c = col().w_full().h(h).px(12.0).gap(2.0).justify_center().child(t(name, theme::LABEL, PAL.text_2));
    if let Some(sub) = sub {
        c = c.child(sub);
    }
    c
}

/// The zoom buttons of a timeline's toolbar.
pub fn zoom_buttons(k: Kind, r: El) -> El {
    r.child(kit::icon_btn(by(k, "sq-zoom-out", "gr-zoom-out"), &icons::ZOOM_OUT, "Zoom out (−)", PAL.text_2, by(k, |s: &mut State, _: &mut Tx| zoom_mid(s, Kind::Sequence, 1.4), |s: &mut State, _: &mut Tx| zoom_mid(s, Kind::Grid, 1.4))))
        .child(kit::icon_btn(by(k, "sq-zoom-in", "gr-zoom-in"), &icons::ZOOM_IN, "Zoom in (+, Ctrl+wheel)", PAL.text_2, by(k, |s: &mut State, _: &mut Tx| zoom_mid(s, Kind::Sequence, 0.7), |s: &mut State, _: &mut Tx| zoom_mid(s, Kind::Grid, 0.7))))
        .child(kit::icon_btn(by(k, "sq-fit", "gr-fit"), &icons::FULLSCREEN, "Fit to the width (\\)", PAL.text_2, by(k, |s: &mut State, _: &mut Tx| fit(s, Kind::Sequence), |s: &mut State, _: &mut Tx| fit(s, Kind::Grid))))
}

// ── Waveforms ───────────────────────────────────────────────────────────────────────────

/// Waveform bars into `lane` (`w` × `h` points): a bar every 3 points, the loudest peak under
/// it. `at(x)` is the waveform index at the lane's point `x`, `per_pt` indices per point.
#[allow(clippy::too_many_arguments)]
pub fn wave_bars(mut lane: El, wave: &[u8], w: f32, h: f32, at: impl Fn(f32) -> f64, per_pt: f64, color: Color, gain: f32) -> El {
    if wave.is_empty() {
        return lane;
    }
    let n = (w / 3.0).ceil() as usize;
    for b in 0..n.min(1000) {
        let x = b as f32 * 3.0;
        let f0 = at(x);
        let (i0, i1) = (f0.max(0.0) as usize, ((f0 + 3.0 * per_pt).max(0.0) as usize + 1).min(wave.len()));
        if i0 >= i1 {
            continue;
        }
        let peak = (wave[i0..i1].iter().copied().max().unwrap_or(0) as f32 / 255.0 * gain).min(1.0);
        let bh = (peak * (h - 4.0).max(1.0)).max(1.0);
        lane = lane.child(el().absolute(x, (h - bh) / 2.0).w(2.0).h(bh).fill(color));
    }
    lane
}

// ── The preview: transport and "being made" ─────────────────────────────────────────────

pub fn round_btn(key: &'static str, ic: &'static rune::Icon, help: &str, size: f32, primary: bool, f: fn(&mut State)) -> El {
    let b = el().key(key).role("button").label(help.to_string()).help(help.to_string()).size(size, size).radius(size / 2.0).center().cursor(Cursor::Pointer).on_press_tx(move |s: &mut State, tx: &mut Tx| {
        tx.instant();
        f(s)
    });
    if primary {
        b.fill(PAL.text).hover(Color::BLACK.alpha(0.06)).child(rune::icon(ic, size * 0.46).color(PAL.bg))
    } else {
        b.hover(PAL.hover).child(rune::icon(ic, size * 0.5).color(PAL.text))
    }
}

/// The status of the preview as a chip: being made, failed, ready.
fn status_chip(pv: &Preview) -> El {
    if pv.error.is_some() {
        kit::chip("Preview failed", PAL.warn, PAL.warn.alpha(0.12))
    } else if pv.progress.is_some() && pv.reading {
        kit::chip("Reading subtitles…", PAL.accent_hi, PAL.accent_soft)
    } else if let Some(f) = pv.progress {
        kit::chip(&format!("Rendering {:.0}%", f * 100.0), PAL.accent_hi, PAL.accent_soft)
    } else if pv.ready() {
        kit::chip("Preview ready", PAL.ok, PAL.ok.alpha(0.12))
    } else {
        el()
    }
}

/// The transport under the preview: the clock, frame steps, play, speed, status, mute.
pub fn transport(s: &State, k: Kind, total: f64, what: &str) -> El {
    let pv = &clock(s, k).pv;
    let playing = pv.playing() || (!pv.ready() && pv.play_when_ready);
    let speed = if pv.ready() && (pv.backward || (pv.speed - 1.0).abs() > 1e-6) { kit::chip(&format!("{}{}×", if pv.backward { "◀ " } else { "" }, kit::trim_float(pv.speed)), PAL.accent_hi, PAL.accent_soft) } else { el() };
    let play_help = if playing { "Pause (Space)".to_string() } else { format!("Play the {what} (Space)") };
    row()
        .key(by(k, "sq-transport", "gr-transport"))
        .w_full()
        .h(44.0)
        .px(8.0)
        .gap(8.0)
        .items_center()
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .gap(8.0)
                .items_center()
                .child(text("00:00.00").live_text(&pv.live.clock).font(theme::TIME_BIG).color(PAL.text))
                .child(t(format!("/ {}", hasami_core::timecode::format(total)), theme::TIME_SMALL, PAL.text_3).mt(4.0)),
        )
        .child(round_btn(by(k, "sq-frame-back", "gr-frame-back"), &icons::FRAME_BACK, "Previous frame (,)", 30.0, false, by(k, |s: &mut State| proxy::frame_step(s, Kind::Sequence, false), |s: &mut State| proxy::frame_step(s, Kind::Grid, false))))
        .child(round_btn(by(k, "sq-play", "gr-play"), if playing { &icons::PAUSE } else { &icons::PLAY }, &play_help, 38.0, true, by(k, |s: &mut State| proxy::toggle_play(s, Kind::Sequence), |s: &mut State| proxy::toggle_play(s, Kind::Grid))))
        .child(round_btn(by(k, "sq-frame-fwd", "gr-frame-fwd"), &icons::FRAME_FWD, "Next frame (.)", 30.0, false, by(k, |s: &mut State| proxy::frame_step(s, Kind::Sequence, true), |s: &mut State| proxy::frame_step(s, Kind::Grid, true))))
        .child(row().grow(1.0).min_w(0.0).gap(8.0).items_center().justify_end().child(speed).child(status_chip(pv)).child(kit::icon_btn(
            by(k, "sq-mute", "gr-mute"),
            if s.muted { &icons::MUTE } else { &icons::VOLUME },
            if s.muted { "Unmute the preview" } else { "Mute the preview" },
            if s.muted { PAL.warn } else { PAL.text_2 },
            |s, _| {
                s.toggle_mute();
                proxy::set_mute(s, Kind::Sequence);
                proxy::set_mute(s, Kind::Grid);
            },
        )))
}

/// The card over the preview while its file is being made (or failed), `w` wide.
pub fn render_card(s: &State, k: Kind, w: f32, detail: &str) -> El {
    let pv = &clock(s, k).pv;
    let (title, detail, warn) = match (&pv.error, pv.progress) {
        (Some(e), _) => ("The preview couldn't be made".to_string(), e.clone(), true),
        (None, Some(_)) if pv.reading => ("Reading subtitles…".to_string(), "Copied out of the video once; the preview renders right after.".to_string(), false),
        (None, Some(f)) => (format!("Rendering the preview… {:.0}%", f * 100.0), detail.to_string(), false),
        (None, None) => ("Preparing the preview…".to_string(), String::new(), false),
    };
    let mut card = col().key(by(k, "sq-render", "gr-render")).w(w).padding(14.0).gap(8.0).radius(12.0).fill(Color::BLACK.alpha(0.72)).border(1.0, PAL.border).child(t(title, theme::SECTION, if warn { PAL.warn } else { PAL.text }));
    if let Some(f) = pv.progress {
        card = card.child(kit::bar(f, 4.0, PAL.accent, PAL.track));
    }
    if !detail.is_empty() {
        card = card.child(text(detail).font(theme::CAPTION).color(PAL.text_3).wrap());
    }
    if pv.play_when_ready {
        card = card.child(t("Plays as soon as it is ready.", theme::CAPTION, PAL.accent_hi));
    }
    card
}

// ── The soundtrack ──────────────────────────────────────────────────────────────────────

/// How the soundtrack's length compares with the editor's, for the toolbar.
pub fn song_info(s: &State, k: Kind, total: f64) -> Option<El> {
    let len = clock(s, k).song.as_ref().and_then(|g| g.len)?;
    let st = s.doc.soundtrack.as_ref()?;
    let diff = st.at() + len - total;
    let (txt, c) = if st.repeat && diff < 0.0 {
        (format!("Song {} · loops", kit::len_short(len)), PAL.text_3)
    } else if diff < -0.05 {
        (format!("Song ends {} early", kit::len_short(-diff)), PAL.warn)
    } else if diff > 0.05 {
        (format!("Song {} · {} longer: cut at the end", kit::len_short(len), kit::len_short(diff)), PAL.text_3)
    } else {
        (format!("Song {} · ends with the video", kit::len_short(len)), PAL.text_3)
    };
    Some(row().gap(5.0).items_center().child(rune::icon(&icons::MUSIC, 12.0).color(c)).child(t(txt, theme::CAPTION, c)))
}

/// The soundtrack track's name line: Replace or Mix, loop.
pub fn song_sub(s: &State) -> Option<El> {
    s.doc.soundtrack.as_ref().map(|st| {
        let mut r = row().gap(5.0).items_center().child(t(if st.mode == DubMode::Replace { "Replace" } else { "Mix" }, theme::CAPTION, PAL.accent_hi));
        if st.repeat {
            r = r.child(rune::icon(&icons::LOOP, 11.0).color(PAL.accent_hi));
        }
        r
    })
}

/// The soundtrack in the side panel: how it mixes and loops, change, remove. `what` names the
/// editor's result ("sequence", "grid").
pub fn song_box(s: &State, k: Kind, what: &str) -> El {
    let mut c = col().w_full().gap(8.0).child(kit::overline("Soundtrack"));
    let Some(st) = &s.doc.soundtrack else {
        return c
            .child(t(format!("A song under the whole {what}, instead of the clips' sound or with it."), theme::CAPTION, PAL.text_3).wrap())
            .child(kit::ghost_btn(by(k, "sq-song-add", "gr-song-add"), Some(&icons::MUSIC), "Add soundtrack…", |s, tx| crate::soundtrack::pick(s, tx, Scope::Whole)));
    };
    let mi = if st.mode == DubMode::Replace { 0 } else { 1 };
    c = c
        .child(row().w_full().gap(6.0).items_center().child(rune::icon(&icons::MUSIC, 14.0).color(PAL.accent_hi)).child(t(st.name(), theme::LABEL, PAL.text).truncate().shrink().min_w(0.0)))
        .child(kit::segmented_with(by(k, "sq-song-mode", "gr-song-mode"), &["Replace", "Mix"], Some(mi), |s, i, _| {
            crate::soundtrack::tweak(s, Scope::Whole, |st| st.mode = if i == 0 { DubMode::Replace } else { DubMode::Mix });
        }).help("Replace drops the clips' own sound; Mix keeps both"));
    if st.mode == DubMode::Mix {
        c = c.child(row().w_full().gap(8.0).items_center().child(t("Clips", theme::CAPTION, PAL.text_3)).child(kit::slider(by(k, "sq-song-balance", "gr-song-balance"), "Balance", st.balance as f32, |s, f| crate::soundtrack::tweak_live(s, Scope::Whole, |st| st.balance = f as f64))).child(t("Song", theme::CAPTION, PAL.text_3)));
    }
    c.child(kit::switch_on(by(k, "sq-song-loop", "gr-song-loop"), "Loop when it ends", st.repeat, |s, _| crate::soundtrack::tweak(s, Scope::Whole, |st| st.repeat = !st.repeat))).child(
        row()
            .w_full()
            .gap(6.0)
            .child(kit::ghost_btn(by(k, "sq-song-change", "gr-song-change"), None, "Change…", |s, tx| crate::soundtrack::pick(s, tx, Scope::Whole)))
            .child(kit::ghost_btn(by(k, "sq-song-remove", "gr-song-remove"), Some(&icons::TRASH), "Remove", |s, _| crate::soundtrack::remove(s, Scope::Whole))),
    )
}

/// The soundtrack under the whole result at its real length, `h` tall at `y`: its waveform,
/// where it starts, its fade out and volume (both draggable), its loops, and what is cut off
/// or silent. Empty: an "Add soundtrack…" box.
#[allow(clippy::too_many_arguments)]
pub fn song_lane(s: &State, k: Kind, m: &Map, mut zone: El, y: f32, h: f32, total: f64, what: &str) -> El {
    let p = k.prefix();
    let Some(st) = &s.doc.soundtrack else {
        let w = m.x(total.max(0.5)) - PAD;
        return zone.child(
            row()
                .key(format!("{p}-song-empty"))
                .role("button")
                .label("Add a soundtrack")
                .help(format!("A song under the whole {what}"))
                .absolute(PAD, y)
                .size(w.clamp(160.0, m.inner()), h)
                .radius(6.0)
                .border(1.0, PAL.border_strong)
                .border_dash(5.0, 4.0)
                .center()
                .gap(8.0)
                .cursor(Cursor::Pointer)
                .hover(PAL.hover)
                .on_press_tx(|s: &mut State, tx: &mut Tx| crate::soundtrack::pick(s, tx, Scope::Whole))
                .child(rune::icon(&icons::MUSIC, 14.0).color(PAL.text_3))
                .child(t("Add soundtrack…", theme::LABEL, PAL.text_2)),
        );
    };
    let song = clock(s, k).song.as_ref();
    let Some(len) = song.and_then(|g| g.len) else {
        let w = m.x(total) - PAD;
        return zone.child(row().key(format!("{p}-song-reading")).absolute(PAD, y).size(w.max(120.0), h).radius(6.0).fill(PAL.field).px(10.0).items_center().child(t(format!("{} · reading…", st.name()), theme::CAPTION, PAL.text_3)));
    };
    let wave: &[u8] = song.map_or(&[], |g| g.wave.as_slice());
    let at = st.at();
    let vol_y = |v: f64| 4.0 + (1.0 - (v / 2.0).clamp(0.0, 1.0) as f32) * (h - 8.0);
    let rounds = st.rounds(len, total);
    for (r, (a, b)) in rounds.iter().enumerate() {
        // The first round is drawn from the file's start (before 0 is off the lanes).
        let (fa, fb) = if r == 0 { (at, at + len) } else { (*a, *b) };
        let Some((x, w)) = m.span(fa.max(0.0), fb) else { continue };
        let x_file0 = m.x(fa);
        let ghost = r > 0;
        let mut blk = el()
            .key(format!("{p}-song-{r}"))
            .absolute(x, y)
            .size(w, h)
            .radius(6.0)
            .clip_rounded(6.0)
            .fill(if ghost { PAL.accent_soft.alpha(0.5) } else { PAL.accent_soft })
            .border(1.0, if ghost { PAL.accent.alpha(0.4) } else { PAL.accent.alpha(0.8) });
        if ghost {
            blk = blk.border_dash(4.0, 3.0);
        }
        let per_pt = m.spp() * WAVE_RATE;
        let bars = PAL.accent_hi.alpha(if ghost { 0.35 } else { 0.75 });
        blk = wave_bars(blk, wave, w, h - 6.0, |bx| (x + bx - x_file0) as f64 * per_pt, per_pt, bars, st.volume.clamp(0.0, 2.0) as f32);
        // What plays past the end is cut: dimmed.
        let xe = m.x(total);
        if xe < x + w {
            let cut_x = (xe - x).max(0.0);
            blk = blk.child(el().absolute(cut_x, 0.0).size(w - cut_x, h).fill(Color::BLACK.alpha(0.55)));
            if r == 0 && w - cut_x > 120.0 {
                blk = blk.child(t(format!("+{} not used", kit::len_short(fb - total)), TextStyle::new(10.0, 500.0), PAL.text_3).absolute(cut_x + 8.0, h - 16.0));
            }
        }
        if r == 0 {
            let mut name = st.name();
            if st.offset > 0.0 {
                name = format!("{name} · from {}", kit::tc_short(st.offset));
            }
            if w > 60.0 {
                blk = blk.child(row().absolute(((m.x(0.0) - x).max(0.0)) + 5.0, 4.0).h(16.0).px(5.0).gap(4.0).items_center().radius(4.0).fill(Color::BLACK.alpha(0.6)).child(rune::icon(&icons::MUSIC, 10.0).color(PAL.accent_hi)).child(t(name, TextStyle::new(10.0, 600.0), PAL.text).truncate()));
            }
            blk = blk.key(format!("{p}-song")).role("slider").label("Soundtrack").help("Drag to move the song · drag the line for its volume").cursor(Cursor::Grab).on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| {
                tx.instant();
                let spp = clock(s, k).pv.live.spp();
                match d.phase {
                    Phase::Down => {
                        let at = s.doc.soundtrack.as_ref().map_or(0.0, |st| st.at());
                        clock_mut(s, k).drag = Some(LDrag::Song { at });
                        s.gesture_begin();
                    }
                    Phase::Move => {
                        if let Some(LDrag::Song { at }) = clock(s, k).drag.clone() {
                            song_live(s, k, at + d.dx as f64 * spp);
                        }
                    }
                    Phase::Up => {
                        if let Some(LDrag::Song { at }) = clock_mut(s, k).drag.take() {
                            if d.cancelled() {
                                song_live(s, k, at);
                            }
                            s.gesture_end();
                        }
                    }
                }
            });
        } else if w > 40.0 {
            blk = blk.child(row().absolute(5.0, 4.0).gap(4.0).items_center().child(rune::icon(&icons::LOOP, 10.0).color(PAL.accent_hi)).child(t("loop", TextStyle::new(10.0, 500.0), PAL.accent_hi)));
        }
        zone = zone.child(blk);
    }
    // Silence after a short song that doesn't loop.
    let song_end = rounds.last().map_or(0.0, |r| r.1);
    if !st.repeat
        && song_end < total - 0.05
        && let Some((x, w)) = m.span(song_end.max(0.0), total)
    {
        zone = zone.child(
            row().key(format!("{p}-song-silence")).absolute(x, y).size(w, h).radius(6.0).border(1.0, PAL.warn.alpha(0.6)).border_dash(4.0, 3.0).fill(PAL.warn.alpha(0.06)).px(6.0).items_center().child(if w > 70.0 {
                t(format!("Silence · {}", kit::len_short(total - song_end)), TextStyle::new(10.0, 500.0), PAL.warn).truncate()
            } else {
                el()
            }),
        );
    }
    // The volume line across the heard part.
    let heard_a = at.max(0.0);
    let heard_b = if st.repeat { total } else { song_end.min(total) };
    if let Some((x, w)) = m.span(heard_a, heard_b) {
        let ly = y + vol_y(st.volume);
        zone = zone.child(
            el().key(format!("{p}-song-volume"))
                .role("slider")
                .label("Soundtrack volume")
                .help(format!("Volume {:.0}% · drag up or down", st.volume * 100.0))
                .absolute(x, ly - 4.0)
                .size(w, 8.0)
                .cursor(Cursor::ResizeRow)
                .items_center()
                .child(el().w_full().h(1.5).fill(Color::WHITE.alpha(0.75)))
                .on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| {
                    tx.instant();
                    match d.phase {
                        Phase::Down => {
                            let base = s.doc.soundtrack.as_ref().map_or(1.0, |st| st.volume);
                            clock_mut(s, k).drag = Some(LDrag::Volume { base });
                            s.gesture_begin();
                        }
                        Phase::Move => {
                            if let Some(LDrag::Volume { base }) = clock(s, k).drag.clone() {
                                let v = (base - d.dy as f64 / (h - 8.0) as f64 * 2.0).clamp(0.0, 2.0);
                                let v = (v * 100.0).round() / 100.0;
                                crate::soundtrack::tweak_live(s, Scope::Whole, |st| st.volume = v);
                            }
                        }
                        Phase::Up => {
                            if let Some(LDrag::Volume { base }) = clock_mut(s, k).drag.take() {
                                if d.cancelled() {
                                    crate::soundtrack::tweak_live(s, Scope::Whole, |st| st.volume = base);
                                }
                                s.gesture_end();
                            }
                        }
                    }
                }),
        );
        zone = zone.child(t(format!("{:.0}%", st.volume * 100.0), TextStyle::new(9.5, 600.0).features("'tnum' 1"), PAL.text).absolute((x + w - 34.0).max(x + 4.0), (ly - 14.0).max(y + 1.0)));
    }
    // The fade out at the end, with its handle.
    let fade = st.fade_out.clamp(0.0, total);
    if let Some((x, w)) = m.span(total - fade, total) {
        zone = zone.child(el().key(format!("{p}-song-fade")).absolute(x, y).size(w, h).fill(Color::BLACK.alpha(0.25)).border(1.0, Color::WHITE.alpha(0.15)));
    }
    let hx = m.x(total - fade);
    if hx > -20.0 && hx < m.w + 20.0 {
        zone = zone.child(
            el().key(format!("{p}-song-fade-handle"))
                .role("slider")
                .label("Soundtrack fade out")
                .help(format!("Fade out {} · drag to change", kit::len_short(fade)))
                .absolute(hx - 7.0, y - 5.0)
                .size(14.0, 14.0)
                .radius(7.0)
                .fill(PAL.claw)
                .border(1.5, Color::WHITE.alpha(0.85))
                .cursor(Cursor::ResizeColumn)
                .on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| {
                    tx.instant();
                    let spp = clock(s, k).pv.live.spp();
                    match d.phase {
                        Phase::Down => {
                            let base = s.doc.soundtrack.as_ref().map_or(1.0, |st| st.fade_out);
                            clock_mut(s, k).drag = Some(LDrag::Fade { base });
                            s.gesture_begin();
                        }
                        Phase::Move => {
                            if let Some(LDrag::Fade { base }) = clock(s, k).drag.clone() {
                                let end = self::total(s, k);
                                let v = (base - d.dx as f64 * spp).clamp(0.0, MAX_FADE.min(end));
                                let v = (v * 10.0).round() / 10.0;
                                crate::soundtrack::tweak_live(s, Scope::Whole, |st| st.fade_out = v);
                            }
                        }
                        Phase::Up => {
                            if let Some(LDrag::Fade { base }) = clock_mut(s, k).drag.take() {
                                if d.cancelled() {
                                    crate::soundtrack::tweak_live(s, Scope::Whole, |st| st.fade_out = base);
                                }
                                s.gesture_end();
                            }
                        }
                    }
                }),
        );
    }
    zone
}

