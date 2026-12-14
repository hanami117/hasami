//! The timeline: toolbar, minimap, ruler, thumbnail strip, waveform, clip ranges with claw
//! handles, the clips lane and the playhead. Only the visible window is built, at pixel
//! positions from the measured width; the playhead moves through `Live` values, so playback
//! never rebuilds this view.

use hasami_core::project::Clip;
use hasami_media::thumbs::WAVE_RATE;
use rune::{Color, Cursor, Cx, Drag, El, Phase, SurfaceFit, Tx, col, el, icon, row, spacer, text};

use crate::icons;
use crate::kit::{self, t};
use crate::preview::{CAP_H, CAP_W};
use crate::state::{Grab, SourceMedia, State};
use crate::theme::{self, PAL};

/// The lanes' inset on both sides: room for the claw handles at the ends of the source.
pub const PAD: f32 = 14.0;
const MINI: f32 = 18.0;
const GAP: f32 = 6.0;
const RULER: f32 = 24.0;
const THUMBS: f32 = 52.0;
const WAVE: f32 = 44.0;
const CLIPS: f32 = 30.0;
/// The zone under the minimap, in its own coordinates.
const Y_THUMBS: f32 = RULER + 2.0;
const Y_WAVE: f32 = Y_THUMBS + THUMBS + GAP;
const Y_CLIPS: f32 = Y_WAVE + WAVE + GAP;
const ZONE_H: f32 = Y_CLIPS + CLIPS;
const HANDLE: f32 = 12.0;
pub const PANEL_H: f32 = 44.0 + MINI + GAP + ZONE_H + 12.0;

/// Seconds ↔ points for the visible window.
#[derive(Clone, Copy)]
struct Map {
    v0: f64,
    v1: f64,
    /// The lanes' full width, [`PAD`] included.
    w: f32,
}

impl Map {
    fn inner(&self) -> f32 {
        (self.w - 2.0 * PAD).max(1.0)
    }
    fn spp(&self) -> f64 {
        (self.v1 - self.v0) / self.inner() as f64
    }
    fn x(&self, t: f64) -> f32 {
        PAD + ((t - self.v0) / (self.v1 - self.v0).max(1e-9)) as f32 * self.inner()
    }
    /// `[a, b]` clipped to a little beyond the lanes, as `(x, width)`; `None` when off screen.
    fn span(&self, a: f64, b: f64) -> Option<(f32, f32)> {
        let (xa, xb) = (self.x(a).max(-40.0), self.x(b).min(self.w + 40.0));
        (xb > -40.0 && xa < self.w + 40.0 && xb >= xa).then_some((xa, xb - xa))
    }
}

/// The time under a pointer at `x` of an element `w` wide that spans the lanes.
fn time_at(s: &State, x: f32, w: f32) -> f64 {
    let m = Map { v0: s.view.0, v1: s.view.1, w };
    (s.view.0 + (x - PAD) as f64 * m.spp()).clamp(0.0, s.dur().max(0.0))
}

fn tool_toggle(key: &'static str, ic: &'static rune::Icon, help: &str, on: bool, f: fn(&mut State, &mut Tx)) -> El {
    let b = el().key(key).role("button").label(help.to_string()).help(help.to_string()).size(30.0, 30.0).radius(8.0).center().cursor(Cursor::Pointer).on_press_tx(move |s: &mut State, tx: &mut Tx| {
        tx.instant();
        f(s, tx)
    });
    let b = if on { b.fill(PAL.accent_soft) } else { b.hover(PAL.hover) };
    b.child(icon(ic, 16.0).color(if on { PAL.accent_hi } else { PAL.text_2 }))
}

/// The Clip length: a small number of seconds beside the Clip button. Enter sets it (it is a
/// setting, also in Settings); new clips from `B` are this long, centred on the playhead.
fn clip_len_field(s: &State) -> El {
    let edit = &s.set.clip_len_bar;
    row()
        .key("clip-len")
        .gap(3.0)
        .items_center()
        .help("Length of a B clip, in seconds (Enter sets it)")
        .child(
            row()
                .key("clip-len-box")
                .role("textbox")
                .label("Clip length in seconds")
                .w(40.0)
                .h(26.0)
                .px(6.0)
                .items_center()
                .radius(7.0)
                .fill(PAL.field)
                .border(1.0, if edit.focused { PAL.focus } else { PAL.border })
                .cursor(Cursor::Text)
                .child(kit::input("clip-len-bar", edit, "30", theme::TIME_TINY, |s| &mut s.set.clip_len_bar, |s, _| {
                    let text = s.set.clip_len_bar.text.clone();
                    s.submit_clip_length(&text);
                })),
        )
        .child(t("s", theme::TIME_TINY, PAL.text_3))
}

fn toolbar(s: &State, w: f32) -> El {
    let compact = w < 620.0;
    // Below ~820 px the words leave no room for the zoom slider: − and + stay.
    let tight = w < 820.0;
    let has = s.cur.is_some();
    let zf = s.zoom_frac();
    const ZW: f32 = 60.0;
    let knob_x = zf * (ZW - 14.0);
    let zoom = row()
        .key("zoom")
        .gap(4.0)
        .items_center()
        .child(kit::icon_btn("zoom-out", &icons::ZOOM_OUT, "Zoom out (−)", PAL.text_3, |s, _| s.zoom_step(false)))
        .child(if tight {
            el()
        } else {
            el().key("zoom-slider")
                .role("slider")
                .label("Zoom")
                .w(ZW)
                .h(18.0)
                .center_y()
                .cursor(Cursor::Pointer)
                .on_drag(|s: &mut State, d: &mut Drag, tx: &mut Tx| {
                    tx.instant();
                    s.set_zoom_frac(((d.x - 7.0) / (d.w - 14.0)).clamp(0.0, 1.0));
                })
                .child(el().w_full().h(3.0).radius(2.0).fill(PAL.track))
                .child(el().absolute(0.0, 7.5).w(knob_x + 7.0).h(3.0).radius(2.0).fill(PAL.text_2))
                .child(el().absolute(knob_x, 2.0).size(14.0, 14.0).radius(7.0).fill(PAL.text).shadow(1.0, 3.0, Color::BLACK.alpha(0.5)))
        })
        .child(kit::icon_btn("zoom-in", &icons::ZOOM_IN, "Zoom in (+)", PAL.text_3, |s, _| s.zoom_step(true)));
    let armed = match s.armed.filter(|_| s.sel.is_some() && s.drag.is_none()) {
        Some(Grab::Start) => Some("the in point"),
        Some(Grab::End) => Some("the out point"),
        Some(Grab::Body) => Some("the clip"),
        None => None,
    };
    let hint = match (s.pending_in, s.sel_clip()) {
        (Some(a), _) => format!("In at {} · V or O closes the clip", kit::tc(a)),
        _ if !s.also.is_empty() => format!("{} selected · Del deletes", s.also.len() + 1),
        (None, Some(_)) if armed.is_some() => format!("← → nudge {}", armed.unwrap_or_default()),
        _ => String::new(),
    };
    let media = s.cur.and_then(|id| s.media.get(&id));
    // A running scene scan takes the hint's place: progress and a way to stop it.
    let status = match media.and_then(|m| m.scan.as_ref()) {
        Some(scan) => row()
            .key("scan")
            .h(26.0)
            .pl(10.0)
            .pr(4.0)
            .ml(8.0)
            .gap(8.0)
            .items_center()
            .radius(8.0)
            .fill(PAL.info.alpha(0.12))
            .child(t(format!("{} · {:.0}%", scan.label(), scan.frac * 100.0), theme::TIME_TINY, PAL.info))
            .child(el().w(60.0).child(kit::bar(scan.frac, 3.0, PAL.info, PAL.track)))
            .child(kit::icon_button("scan-stop", &icons::CLOSE, 20.0, PAL.text_2).help("Stop the scan").on_press_tx(|s: &mut State, tx: &mut Tx| {
                tx.instant();
                crate::analysis::cancel_scan(s)
            })),
        // The hint only when it fits whole: a cut "Pr…" says nothing. The buttons and the zoom
        // take about 640 px; a caption letter about 6.5.
        None => {
            let room = rune::memo::layout("tl-toolbar").map_or(0.0, |r| r[2]) - 700.0;
            if !hint.is_empty() && hint.chars().count() as f32 * 6.5 <= room { t(hint, theme::CAPTION, PAL.text_3).ml(8.0).truncate().shrink().min_w(0.0) } else { el() }
        }
    };
    let loud = media.is_some_and(|m| !m.loud.is_empty());
    row()
        .key("tl-toolbar")
        .w_full()
        .h(44.0)
        .px(12.0)
        .gap(6.0)
        .items_center()
        .opacity(if has { 1.0 } else { 0.5 })
        .child(tool_toggle("snap", &icons::MAGNET, "Snap handles to clips and marks (N)", s.snap, |s, _| s.snap = !s.snap))
        .child(tool_toggle("loop", &icons::LOOP, "Loop the selected clip (P)", s.loop_clip, |s, _| s.toggle_loop()))
        .child(kit::vdivider(18.0).mx(4.0))
        // Make clips, in words: B, its length, G.
        .child(kit::ghost_btn("add-clip", Some(&icons::PLUS), if compact { "" } else { "Clip" }, |s, _| s.add_clip_here()).help("Clip here, centred on the playhead (B)"))
        .child(clip_len_field(s))
        .child(kit::ghost_btn("clip-scene", Some(&icons::FILM), if compact { "" } else { "Scene" }, |s, _| crate::analysis::clip_this_scene(s)).help("Clip this scene (G) · whole scene: Shift+G"))
        .child(kit::vdivider(18.0).mx(4.0))
        // Edit the selected clip.
        .child(kit::ghost_btn("split", Some(&icons::BLADE), if compact { "" } else { "Split" }, |s, _| s.split_here()).help("Split the clip at the playhead (S)"))
        .child(if s.sel.is_some() { kit::icon_btn("del-clip", &icons::TRASH, "Delete the clip (Del)", PAL.text_2, |s, _| s.delete_selected()) } else { el() })
        .child(kit::vdivider(18.0).mx(4.0))
        .child(kit::icon_btn("marker", &icons::MARKER, "Add or remove a marker (M)", PAL.text_2, |s, _| crate::analysis::toggle_marker(s)))
        .child(find_button(s, compact, loud))
        .child(status)
        .child(spacer())
        .child(zoom)
        .child(kit::ghost_btn("fit", None, "Fit", |s, _| s.fit()).help("Show the whole source (\\)").ml(4.0))
}

/// "Find ▾": opens the menu of the analysis tools.
fn find_button(s: &State, compact: bool, found: bool) -> El {
    let on = s.find_menu || found;
    let mut b = row()
        .key("tl-find")
        .role("button")
        .label("Find")
        .help("Find scenes, loud parts, black bars")
        .h(30.0)
        .px(9.0)
        .gap(5.0)
        .items_center()
        .radius(8.0)
        .cursor(Cursor::Pointer)
        .on_press_tx(|s: &mut State, tx: &mut Tx| {
            tx.instant();
            s.find_menu = !s.find_menu;
        });
    b = if on { b.fill(PAL.accent_soft) } else { b.hover(PAL.hover) };
    let fg = if on { PAL.accent_hi } else { PAL.text_2 };
    b = b.child(icon(&icons::SEARCH, 15.0).color(fg));
    if !compact {
        b = b.child(t("Find", theme::LABEL, fg));
    }
    b.child(icon(&icons::CHEVRON_DOWN, 12.0).color(PAL.text_3))
}

type FindItem = (&'static str, &'static str, &'static rune::Icon, String, fn(&mut State));

/// The Find menu, under its button: one line per tool, each with what it does on the right.
/// A press anywhere else closes it.
pub fn find_menu(s: &State) -> El {
    let scenes = s.cur_source().is_some_and(|x| !x.scenes.is_empty());
    let loud = s.cur.and_then(|id| s.media.get(&id)).is_some_and(|m| !m.loud.is_empty());
    let inside = if s.sel.is_some() { "in the selected clips" } else { "whole video" };
    let mut items: Vec<FindItem> = vec![("find-scenes", "Scene cuts", &icons::FILM, inside.to_string(), |s| crate::analysis::detect_scenes(s, false))];
    items.push(("find-scene-clips", "Clips from scenes", &icons::FILM, "one per scene".into(), crate::analysis::clips_from_scenes));
    if scenes && s.sel.is_some() {
        items.push(("find-split", "Split clip at scenes", &icons::BLADE, "selected clip".into(), crate::analysis::split_at_scenes));
    }
    items.push(("find-centres", "One clip per part", &icons::TARGET, "scene centres".into(), crate::analysis::representative_centres));
    if loud {
        items.push(("find-loud-clips", "Clips from loud parts", &icons::WAVE, "found ones".into(), |s| crate::analysis::accept_loud(s, None)));
    } else {
        items.push(("find-loud", "Loud parts", &icons::WAVE, inside.to_string(), crate::analysis::find_loud));
    }
    items.push(("find-bars", "Black bars", &icons::CROP, "crop the clip".into(), crate::analysis::remove_bars));
    let mut list = col().key("find-menu").w(260.0).padding(5.0).gap(1.0).radius(10.0).fill(PAL.raised).border(1.0, PAL.border_strong).shadow(8.0, 24.0, Color::BLACK.alpha(0.5));
    for (key, label, ic, note, f) in items {
        list = list.child(
            row()
                .key(key)
                .role("menuitem")
                .label(label)
                .w_full()
                .h(30.0)
                .px(9.0)
                .gap(9.0)
                .items_center()
                .radius(6.0)
                .hover(PAL.hover)
                .cursor(Cursor::Pointer)
                .on_press_tx(move |s: &mut State, tx: &mut Tx| {
                    kit::act(s, tx, |s, _| {
                        s.find_menu = false;
                        f(s);
                    })
                })
                .child(icon(ic, 15.0).color(PAL.text_2))
                .child(t(label, theme::LABEL, PAL.text))
                .child(spacer())
                .child(t(note, theme::CAPTION, PAL.text_3)),
        );
    }
    // Under the button; above it when the window has no room below.
    let at = rune::memo::layout("tl-find").unwrap_or([400.0, 600.0, 80.0, 30.0]);
    let win_h = rune::memo::layout("root").map_or(860.0, |r| r[3]);
    let menu_h = 10.0 + 31.0 * 6.0;
    let y = if at[1] + at[3] + 4.0 + menu_h < win_h { at[1] + at[3] + 4.0 } else { (at[1] - 4.0 - menu_h).max(4.0) };
    let catcher = el().key("find-away").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).on_press_tx(|s: &mut State, tx: &mut Tx| {
        tx.instant();
        s.find_menu = false;
    });
    el().key("find-layer").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).child(catcher).child(list.absolute(at[0], y))
}

fn minimap(s: &State, media: Option<&SourceMedia>, clips: &[&Clip], w: f32) -> El {
    let dur = s.dur();
    let full = Map { v0: 0.0, v1: dur.max(1e-6), w };
    let mut lane = el()
        .key("minimap")
        .absolute(0.0, 0.0)
        .w_full()
        .h(MINI)
        .cursor(Cursor::Pointer)
        .on_drag(|s: &mut State, d: &mut Drag, tx: &mut Tx| {
            tx.instant();
            let dur = s.dur();
            let m = Map { v0: 0.0, v1: dur.max(1e-6), w: d.w };
            let t = ((d.x - PAD) as f64 * m.spp()).clamp(0.0, dur);
            let len = s.view.1 - s.view.0;
            s.set_view(t - len / 2.0, t + len / 2.0);
        });
    let mut strip = el().absolute(PAD, 0.0).w(full.inner()).h(MINI).radius(5.0).clip_rounded(5.0).fill(PAL.raised);
    if let Some(m) = media {
        let aspect = m.strip.map_or(16.0 / 9.0, |st| st.w as f32 / st.h as f32);
        let tw = (MINI * aspect).max(8.0);
        let n = (full.inner() / tw).ceil().max(1.0) as usize;
        for k in 0..n {
            let tm = (k as f64 + 0.5) / n as f64 * dur;
            if let Some(p) = m.thumb_at(tm) {
                strip = strip.child(el().absolute(k as f32 * tw, 0.0).size(tw + 0.5, MINI).pixels_fit(p, SurfaceFit::Fill).opacity(0.55));
            }
        }
    }
    lane = lane.child(strip);
    for c in clips {
        if let Some((x, cw)) = full.span(c.start, c.end) {
            let colr = if Some(c.id) == s.sel { PAL.accent } else { PAL.accent.alpha(0.7) };
            lane = lane.child(el().absolute(x, MINI - 3.0).w(cw.max(2.0)).h(3.0).fill(colr));
        }
    }
    let zoomed = s.view.1 - s.view.0 < dur - 1e-6;
    if zoomed && let Some((x, vw)) = full.span(s.view.0, s.view.1) {
        lane = lane
            .child(el().absolute(PAD, 0.0).w((x - PAD).max(0.0)).h(MINI).fill(Color::BLACK.alpha(0.5)))
            .child(el().absolute(x + vw, 0.0).w((w - PAD - x - vw).max(0.0)).h(MINI).fill(Color::BLACK.alpha(0.5)))
            .child(el().absolute(x, 0.0).w(vw.max(6.0)).h(MINI).radius(5.0).border(1.5, Color::WHITE.alpha(0.75)));
    }
    lane
}

/// The major tick step (seconds) and how many minor ticks divide it.
fn ticks(spp: f64) -> (f64, u32) {
    const NICE: [f64; 17] = [0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 900.0, 1800.0, 3600.0, 7200.0];
    let major = NICE.into_iter().find(|n| n / spp >= 84.0).unwrap_or(14400.0);
    let div = if [0.2, 2.0, 120.0, 7200.0].contains(&major) {
        4
    } else if [15.0, 30.0, 900.0, 1800.0].contains(&major) {
        3
    } else {
        5
    };
    (major, div)
}

fn tick_label(tm: f64, major: f64) -> String {
    let total = tm.round() as u64;
    let (h, m, sec) = (total / 3600, (total / 60) % 60, total % 60);
    if major < 1.0 {
        let ds = (tm * 10.0).round() as u64;
        format!("{}:{:02}.{}", ds / 600, (ds / 10) % 60, ds % 10)
    } else if h > 0 {
        format!("{h}:{m:02}:{sec:02}")
    } else {
        format!("{m}:{sec:02}")
    }
}

fn ruler(m: &Map, zone: El) -> El {
    let (major, div) = ticks(m.spp());
    let minor = major / div as f64;
    let first = (m.v0 / minor).floor() as i64;
    let last = (m.v1 / minor).ceil() as i64;
    let mut z = zone;
    for i in first..=last {
        let tm = i as f64 * minor;
        if tm < -1e-9 {
            continue;
        }
        let x = m.x(tm);
        if x < PAD - 0.5 || x > m.w - PAD + 0.5 {
            continue;
        }
        let is_major = i.rem_euclid(div as i64) == 0;
        let (th, c) = if is_major { (9.0, PAL.text_3) } else { (4.0, PAL.border_strong) };
        z = z.child(el().absolute(x, RULER - th).w(1.0).h(th).fill(c));
        if is_major && x < m.w - PAD - 30.0 {
            z = z.child(text(tick_label(tm, major)).font(theme::TIME_TINY).color(PAL.text_2).absolute(x + 5.0, 2.0));
        }
    }
    z
}

/// The width of one thumbnail tile, in points.
pub fn tile_w(m: Option<&SourceMedia>) -> f32 {
    let aspect = m.and_then(|m| m.strip).map_or(16.0 / 9.0, |st| st.w as f32 / st.h as f32);
    (THUMBS * aspect).max(12.0)
}

/// The thumbnail tiles: one every tile width, each with its own picture. When the strip is
/// too sparse for the zoom, pictures made for it (`detail`) take over as they land.
fn thumbs(s: &State, m: &Map, media: Option<&SourceMedia>, zone: El) -> El {
    let mut lane = el().key("thumbs").absolute(PAD, Y_THUMBS).w(m.inner()).h(THUMBS).radius(6.0).clip_rounded(6.0).fill(PAL.raised);
    if let Some(md) = media {
        let tw = tile_w(media);
        let dt = tw as f64 * m.spp();
        let level = md.strip.and_then(|st| crate::detail::level_for(dt, st.step, s.fps_now()));
        let first = (m.v0 / dt).floor() as i64;
        let last = (m.v1 / dt).ceil() as i64;
        for k in first..last {
            let x = m.x(k as f64 * dt) - PAD;
            if let Some(p) = crate::detail::tile_at(md, level, (k as f64 + 0.5) * dt) {
                lane = lane.child(el().absolute(x, 0.0).size(tw + 0.5, THUMBS).pixels_fit(p, SurfaceFit::Fill));
            }
            lane = lane.child(el().absolute(x, 0.0).w(1.0).h(THUMBS).fill(Color::BLACK.alpha(0.35)));
        }
    }
    zone.child(lane)
}

/// The waveform: one bar per group of peaks, the groups on a fixed grid (so bars don't
/// shimmer while scrolling). Zoomed in past the peaks' own resolution, each bar is one peak
/// and the bars widen: never the same peak drawn twice.
fn wave(s: &State, m: &Map, media: Option<&SourceMedia>, clips: &[&Clip], zone: El) -> El {
    let mut lane = el()
        .key("wave")
        .absolute(PAD, Y_WAVE)
        .w(m.inner())
        .h(WAVE)
        .radius(6.0)
        .clip_rounded(6.0)
        .fill(PAL.field)
        .child(el().absolute(0.0, WAVE / 2.0).w_full().h(1.0).fill(PAL.border));
    let peaks: &[u8] = media.map_or(&[], |md| md.wave.as_slice());
    if !peaks.is_empty() {
        const PITCH: f64 = 3.0;
        let per_pt = m.spp() * WAVE_RATE;
        let per = ((PITCH * per_pt).round() as usize).max(1);
        let bar_pt = (per as f64 / per_pt) as f32;
        let bw = (bar_pt * 0.66).clamp(1.0, 14.0);
        let j0 = ((m.v0 * WAVE_RATE) as usize / per).saturating_sub(1);
        let j1 = (m.v1 * WAVE_RATE / per as f64).ceil() as usize + 1;
        for j in j0..j1 {
            let a = j * per;
            if a >= peaks.len() {
                break;
            }
            let b = (a + per).min(peaks.len());
            let peak = peaks[a..b].iter().copied().max().unwrap_or(0) as f32 / 255.0;
            let tm = (a as f64 + per as f64 / 2.0) / WAVE_RATE;
            let x = m.x(a as f64 / WAVE_RATE) - PAD + (bar_pt - bw) / 2.0;
            if x < -bar_pt || x > m.inner() {
                continue;
            }
            // Pieces not read yet are empty, not flat.
            if !media.is_some_and(|md| md.wave_has(tm)) {
                continue;
            }
            let c = match clips.iter().find(|c| tm >= c.start && tm < c.end) {
                Some(c) if Some(c.id) == s.sel => PAL.accent,
                Some(c) if s.also.contains(&c.id) => PAL.accent.alpha(0.8),
                Some(_) => PAL.accent_hi.alpha(0.55),
                None => PAL.text_3.alpha(0.5),
            };
            let bh = (peak * (WAVE - 8.0)).max(2.0);
            lane = lane.child(el().absolute(x, (WAVE - bh) / 2.0).w(bw).h(bh).radius((bw / 2.0).min(1.0)).fill(c));
        }
    }
    if let Some(md) = media.filter(|md| md.busy && !md.wave_done) {
        let secs: f64 = md.wave_known.iter().map(|(a, b)| b - a).sum();
        let note = if secs > 0.0 && s.dur() > 0.0 { format!("Reading the audio… {:.0}%", (secs / s.dur() * 100.0).min(99.0)) } else { "Reading the audio…".to_string() };
        lane = lane.child(t(note, theme::CAPTION, PAL.text_3).absolute(10.0, WAVE / 2.0 - 16.0));
    }
    zone.child(lane)
}

/// Scene cuts (blue ticks on the ruler), the user's markers (claw flags through the lanes)
/// and the loud sections the analysis suggests (dashed boxes on the waveform; a click makes
/// one a clip).
fn marks(s: &State, m: &Map, media: Option<&SourceMedia>, mut zone: El) -> El {
    let Some(src) = s.cur_source() else { return zone };
    let on_screen = |x: f32| x >= PAD - 1.0 && x <= m.w - PAD + 1.0;
    // Dense scene marks would paint the ruler solid: thin them to one per 3 points.
    let mut last_x = f32::MIN;
    for t in &src.scenes {
        let x = m.x(*t);
        if !on_screen(x) || x - last_x < 3.0 {
            continue;
        }
        last_x = x;
        zone = zone
            .child(el().absolute(x - 0.5, RULER - 12.0).w(1.5).h(12.0).fill(PAL.info))
            .child(el().absolute(x - 3.0, RULER - 15.0).size(6.5, 6.5).radius(1.5).fill(PAL.info))
            .child(el().absolute(x - 0.5, Y_THUMBS).w(1.0).h(THUMBS).fill(PAL.info.alpha(0.55)));
    }
    for t in &src.markers {
        let x = m.x(*t);
        if !on_screen(x) {
            continue;
        }
        zone = zone
            .child(el().absolute(x - 0.75, RULER - 14.0).w(1.5).h(Y_WAVE + WAVE - RULER + 14.0).fill(PAL.claw.alpha(0.9)))
            .child(el().absolute(x - 4.5, RULER - 17.0).size(9.0, 9.0).corners([2.0, 2.0, 4.5, 4.5]).fill(PAL.claw).help(format!("Marker at {} (M removes it)", kit::tc(*t))));
    }
    // `G` searching: the stretch being read (it grows as the search widens) and a flag with a
    // little spinner where G was pressed, wherever the playhead is by now.
    if let Some(sc) = media.and_then(|md| md.scan.as_ref())
        && let Some(at) = sc.here()
    {
        if let Some((x, w)) = sc.window.and_then(|(a, b)| m.span(a, b)) {
            zone = zone.child(el().key("g-band").absolute(x, Y_THUMBS).w(w.max(3.0)).h(Y_WAVE + WAVE - Y_THUMBS).radius(6.0).fill(PAL.info.alpha(0.10)).border(1.0, PAL.info.alpha(0.55)));
        }
        let x = m.x(at);
        if on_screen(x) {
            let mut dots = row().gap(3.0).items_center();
            for i in 0..3 {
                dots = dots.child(el().key(format!("g-dot{i}")).size(4.0, 4.0).radius(2.0).fill(Color::WHITE).looping(rune::LoopSpec::opacity(0.9, i as f64 * 0.15, 0.25, 1.0)));
            }
            zone = zone
                .child(el().key("g-line").absolute(x - 0.75, RULER - 14.0).w(1.5).h(Y_WAVE + WAVE - RULER + 14.0).fill(PAL.info.alpha(0.9)))
                .child(row().key("g-flag").absolute(x - 15.0, 2.0).w(30.0).h(14.0).radius(7.0).fill(PAL.info).center().help("Looking for the scene here (Esc stops)").child(dots));
        }
    }
    for (i, (a, b)) in media.map_or(&[][..], |md| &md.loud).iter().enumerate() {
        let Some((x, w)) = m.span(*a, *b) else { continue };
        zone = zone.child(
            el().key(format!("loud-{i}"))
                .role("button")
                .label("Loud section")
                .help(format!("Loud: {} – {}. Click to make it a clip.", kit::tc(*a), kit::tc(*b)))
                .absolute(x, Y_WAVE)
                .w(w.max(6.0))
                .h(WAVE)
                .radius(6.0)
                .fill(PAL.warn.alpha(0.10))
                .border(1.0, PAL.warn.alpha(0.85))
                .border_dash(5.0, 4.0)
                .hover(PAL.warn.alpha(0.12))
                .cursor(Cursor::Pointer)
                .on_press_tx(move |s: &mut State, tx: &mut Tx| {
                    tx.instant();
                    crate::analysis::accept_loud(s, Some(i))
                }),
        );
    }
    zone
}

fn handle(clip: u64, grab: Grab, x: f32, active: bool, armed: bool) -> El {
    let left = grab == Grab::Start;
    let h = el()
        .key(if left { "handle-in" } else { "handle-out" })
        .role("slider")
        .label(if left { "Clip in point" } else { "Clip out point" })
        .help(if left { "Drag the in point · click, then ← → moves it a frame" } else { "Drag the out point · click, then ← → moves it a frame" })
        .absolute(x, Y_THUMBS)
        .w(HANDLE)
        .h(Y_WAVE + WAVE - Y_THUMBS)
        .corners(if left { [6.0, 0.0, 0.0, 6.0] } else { [0.0, 6.0, 6.0, 0.0] })
        .fill(if active || armed { PAL.accent_hi } else { PAL.claw })
        .shadow(0.0, 10.0, PAL.claw.alpha(0.45))
        .center()
        .cursor(Cursor::ResizeColumn)
        .on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| clip_drag(s, d, tx, clip, grab))
        .child(el().w(2.0).h(18.0).radius(1.0).fill(PAL.on_accent.alpha(0.6)));
    if armed { h.outline(1.5, 1.5, Color::WHITE.alpha(0.85)) } else { h }
}

/// One gesture on a handle or a clip: a whole drag is one undo step. On a clip, Ctrl+click
/// adds it to the selection (or takes it out), Shift+click selects the clips up to it, and a
/// double-click zooms to it.
fn clip_drag(s: &mut State, d: &mut Drag, tx: &mut Tx, clip: u64, grab: Grab) {
    tx.instant();
    s.hide_hover();
    let mods = tx.mods();
    match d.phase {
        Phase::Down => {
            if grab == Grab::Body {
                if mods.cmd || mods.ctrl {
                    d.data = 1.0;
                    s.toggle_selected(clip);
                } else if mods.shift {
                    d.data = 1.0;
                    s.select_range_to(clip);
                } else if s.selected().len() > 1 && s.selected().contains(&clip) {
                    // A press on one of several selected clips keeps them all: dragging moves
                    // the lot; a click without a drag then picks this one alone (on release).
                    s.armed = Some(Grab::Body);
                } else {
                    // A press selects and holds the clip for the arrows; the slide starts
                    // only once the pointer travels.
                    s.select(Some(clip));
                    s.armed = Some(Grab::Body);
                }
            } else {
                s.drag_begin(clip, grab);
            }
        }
        Phase::Move => {
            if d.data == 1.0 {
                return;
            }
            if s.drag.is_none() {
                if d.dx.abs() < 3.0 {
                    return;
                }
                s.drag_begin(clip, grab);
            }
            let spp = s.live.spp();
            // Shift (or Alt) holds the magnets off.
            s.drag_move(d.dx as f64 * spp, spp, mods.alt || mods.shift);
        }
        Phase::Up => {
            if s.drag.is_some() {
                s.drag_end(d.cancelled());
            } else if grab == Grab::Body && d.data != 1.0 {
                if d.clicks >= 2 {
                    s.fit_clip();
                } else {
                    s.open_clip(clip);
                    s.armed = Some(Grab::Body);
                }
            }
        }
    }
}

fn ranges(s: &State, m: &Map, clips: &[&Clip], mut zone: El) -> El {
    let h = Y_WAVE + WAVE - Y_THUMBS;
    // Dim the footage outside every clip, once there is a clip.
    if !clips.is_empty() {
        let mut from = m.v0;
        let mut gaps = Vec::new();
        for c in clips {
            if c.start > from {
                gaps.push((from, c.start.min(m.v1)));
            }
            from = from.max(c.end);
        }
        if from < m.v1 {
            gaps.push((from, m.v1));
        }
        for (a, b) in gaps {
            if let Some((x, w)) = m.span(a.max(m.v0), b.min(m.v1)) {
                zone = zone.child(el().absolute(x, Y_THUMBS).w(w).h(THUMBS).fill(Color::BLACK.alpha(0.42)));
            }
        }
    }
    for c in clips.iter().filter(|c| Some(c.id) != s.sel) {
        if let Some((x, w)) = m.span(c.start, c.end) {
            let also = s.also.contains(&c.id);
            zone = zone.child(el().absolute(x, Y_THUMBS).w(w.max(2.0)).h(h).radius(5.0).fill(if also { PAL.accent.alpha(0.07) } else { Color::TRANSPARENT }).border(if also { 1.5 } else { 1.0 }, if also { PAL.accent.alpha(0.7) } else { Color::WHITE.alpha(0.30) }));
        }
    }
    if let Some(a) = s.pending_in {
        let x = m.x(a);
        if x >= 0.0 && x <= m.w {
            zone = zone
                .child(el().key("pending-in").absolute(x - 1.0, Y_THUMBS - 4.0).w(2.0).h(h + 8.0).radius(1.0).fill(PAL.claw))
                .child(el().absolute(x + 1.0, Y_THUMBS - 4.0).h(14.0).px(4.0).center().corners([0.0, 4.0, 4.0, 0.0]).fill(PAL.claw).child(t("IN", rune::TextStyle::new(8.5, 600.0), PAL.on_accent)));
        }
    }
    if let Some(c) = clips.iter().find(|c| Some(c.id) == s.sel) {
        let (xa, xb) = (m.x(c.start), m.x(c.end));
        if let Some((x, w)) = m.span(c.start, c.end) {
            zone = zone
                .child(el().key("sel-range").absolute(x, Y_THUMBS).w(w).h(h).fill(PAL.accent.alpha(0.10)))
                .child(el().absolute(x, Y_THUMBS).w(w).h(2.0).fill(PAL.accent))
                .child(el().absolute(x, Y_THUMBS + h - 2.0).w(w).h(2.0).fill(PAL.accent));
        }
        let dragging = s.drag.as_ref().map(|d| d.grab);
        let armed = if s.drag.is_none() { s.armed } else { None };
        if xa > -HANDLE && xa < m.w + HANDLE {
            zone = zone.child(handle(c.id, Grab::Start, xa - HANDLE, dragging == Some(Grab::Start), armed == Some(Grab::Start)));
        }
        if xb > -HANDLE && xb < m.w + HANDLE {
            zone = zone.child(handle(c.id, Grab::End, xb, dragging == Some(Grab::End), armed == Some(Grab::End)));
        }
    }
    zone
}

fn pills(s: &State, m: &Map, clips: &[&Clip], mut zone: El) -> El {
    let exporting = s.x.exporting();
    for c in clips {
        let Some((x, w)) = m.span(c.start, c.end) else { continue };
        let sel = Some(c.id) == s.sel;
        let also = s.also.contains(&c.id);
        let (fill, fg, sub) = if sel {
            (PAL.accent, PAL.on_accent, PAL.on_accent.alpha(0.7))
        } else if also {
            (PAL.accent.mix(PAL.raised, 0.55), PAL.text, PAL.text_2)
        } else {
            (PAL.raised, PAL.text, PAL.text_3)
        };
        let id = c.id;
        let w = w.max(22.0);
        let mut pill = row()
            .key(format!("clip-{id}"))
            .role("button")
            .label(kit::clip_name(c))
            .absolute(x, Y_CLIPS)
            .w(w)
            .h(CLIPS)
            .px(if w < 40.0 { 3.0 } else { 8.0 })
            .gap(7.0)
            .items_center()
            .radius(7.0)
            .clip_rounded(7.0)
            .fill(fill)
            .cursor(Cursor::Grab)
            .on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| clip_drag(s, d, tx, id, Grab::Body));
        // The label gets the room first; the speed and the length only show when there is
        // plenty. The tooltip always has the whole story.
        let named = !c.label.is_empty();
        let label = kit::clip_name(c);
        // Roughly what the label needs at 12 pt, so the extras never squeeze it.
        let text_w = label.chars().count() as f32 * 6.4;
        // A name of the user's own keeps the number beside it; an unnamed clip says its number
        // itself (`#8 · 22:04`), or just `#8` when there is no room for the time.
        let full = named || w >= text_w + 16.0;
        if named || !full {
            pill = pill.child(
                el().h(16.0)
                    .min_w(16.0)
                    .px(2.0)
                    .radius(4.0)
                    .center()
                    .fill(if sel { PAL.on_accent.alpha(0.18) } else { Color::WHITE.alpha(0.08) })
                    .child(t(if named { c.number.to_string() } else { format!("#{}", c.number) }, theme::TIME_TINY, fg)),
            );
        }
        let speed = if (c.speed - 1.0).abs() > 1e-6 { format!(" · {}×", kit::trim_float(c.speed)) } else { String::new() };
        let busy = exporting.get(&id).copied();
        let note = match busy {
            Some(true) => " · exporting now",
            Some(false) => " · waiting to export",
            None => "",
        };
        pill = pill.help(format!("{label} · {} – {} · {}{speed}{note}\n{}", kit::tc(c.start), kit::tc(c.end), kit::len_short(c.out_len()), kit::keys("Drag to move · Alt+wheel nudges · double-click to zoom · Ctrl+click to add · right-click for more")));
        // Exporting: a line along the bottom, bright for the one being made.
        if let Some(now) = busy {
            let ink = if sel { Color::WHITE } else { PAL.info };
            pill = pill.child(el().key("busy").absolute(0.0, CLIPS - 3.0).w(w).h(3.0).fill(ink.alpha(if now { 0.95 } else { 0.4 })));
        }
        if full && w >= 58.0 {
            pill = pill.child(t(label.clone(), theme::LABEL, fg).truncate().shrink().min_w(0.0));
        }
        let need = text_w + 16.0 + if named { 23.0 } else { 0.0 };
        if w >= need + 52.0 {
            pill = pill.child(spacer());
            if !speed.is_empty() && w >= need + 86.0 {
                pill = pill.child(t(format!("{}×", kit::trim_float(c.speed)), theme::TIME_TINY, sub));
            }
            pill = pill.child(t(kit::len_short(c.out_len()), theme::TIME_TINY, sub));
        }
        pill = if sel { pill.shadow(2.0, 10.0, PAL.accent.alpha(0.3)) } else { pill.border(1.0, if also { PAL.accent.alpha(0.8) } else { PAL.border_strong }) };
        if sel && s.armed == Some(Grab::Body) && s.drag.is_none() {
            pill = pill.outline(1.5, 1.5, Color::WHITE.alpha(0.85));
        }
        zone = zone.child(pill);
    }
    zone
}

/// Snapping guides. While a clip or a handle is dragged (snapping on, Shift not held): a faint
/// line at every magnet in view (the playhead, clip edges, markers, scene cuts), so the
/// places it will stick to are known before it gets there. The magnet in use, for a clip drag
/// or the playhead, is a solid line with a tag saying what it is.
fn guides(s: &State, m: &Map, mut zone: El) -> El {
    let dragging = s.drag.as_ref();
    let active = dragging.and_then(|d| d.snapped).or(if s.scrub.is_some() { s.cut.scrub_snap } else { None });
    if let Some(d) = dragging.filter(|_| s.snap) {
        let skip = d.clip;
        let moving = |id: u64| id == skip || d.group.iter().any(|g| g.0 == id);
        let mut last = f32::MIN;
        let mut xs: Vec<f32> = Vec::new();
        if let Some(cur) = s.cur {
            for c in s.doc.clips.iter().filter(|c| c.source == cur && !moving(c.id)) {
                xs.push(m.x(c.start));
                xs.push(m.x(c.end));
            }
        }
        if let Some(src) = s.cur_source() {
            xs.extend(src.markers.iter().chain(&src.scenes).map(|t| m.x(*t)));
        }
        xs.push(m.x(d.playhead0));
        xs.retain(|x| *x >= PAD - 1.0 && *x <= m.w - PAD + 1.0);
        xs.sort_by(f32::total_cmp);
        for x in xs {
            // Dense marks would paint the lanes: one guide per 4 points.
            if x - last < 4.0 {
                continue;
            }
            last = x;
            zone = zone.child(el().absolute(x - 0.5, Y_THUMBS).w(1.0).h(ZONE_H - Y_THUMBS).fill(PAL.warn.alpha(0.3)));
        }
    }
    if let Some((tm, what)) = active {
        let x = m.x(tm);
        zone = zone.child(el().key("snap-line").absolute(x - 0.75, 0.0).w(1.5).h(ZONE_H).fill(PAL.warn).shadow(0.0, 6.0, PAL.warn.alpha(0.6)));
        // The drag card says what it is; for the playhead, a tag on the ruler.
        if dragging.is_none() {
            let tag_w = what.chars().count() as f32 * 6.2 + 24.0;
            // Beside the playhead's cap, not under it.
            let tx = if x + CAP_W / 2.0 + 4.0 + tag_w <= m.w { x + CAP_W / 2.0 + 4.0 } else { x - CAP_W / 2.0 - 4.0 - tag_w };
            zone = zone.child(
                row().key("snap-tag").absolute(tx, 2.0).h(16.0).px(5.0).gap(3.0).items_center().radius(4.0).fill(PAL.warn).child(icon(&icons::MAGNET, 10.0).color(PAL.bg)).child(t(what, rune::TextStyle::new(10.0, 600.0), PAL.bg)),
            );
        }
    }
    zone
}

/// The rubber band being dragged over the lanes.
fn band(s: &State, m: &Map, zone: El) -> El {
    let Some((a, b)) = s.band else { return zone };
    let (lo, hi) = (a.min(b).max(m.v0), a.max(b).min(m.v1));
    let (x, w) = (m.x(lo), (m.x(hi) - m.x(lo)).max(1.0));
    zone.child(el().key("band").absolute(x, Y_THUMBS).w(w).h(ZONE_H - Y_THUMBS).radius(4.0).fill(PAL.accent.alpha(0.12)).border(1.0, PAL.accent.alpha(0.8)))
}

/// The card over the timeline: a picture of the frame, its timecode and a line under it. It
/// sits above the lanes at `x` (the timeline's points), clear of the edges.
fn card(key: &'static str, pic: Option<&rune::Pixels>, pic_w: f32, title: El, sub: Option<El>) -> El {
    let mut c = col()
        .key(key)
        .padding(4.0)
        .gap(3.0)
        .radius(8.0)
        .fill(PAL.bg.alpha(0.94))
        .border(1.0, PAL.border_strong)
        .shadow(6.0, 18.0, Color::BLACK.alpha(0.55));
    let frame = el().w(pic_w).h(CARD_PIC).radius(5.0).fill(PAL.raised);
    c = c.child(match pic {
        Some(p) => frame.pixels_fit(p, SurfaceFit::Fill),
        None => frame,
    });
    c = c.child(row().w_full().h(16.0).px(2.0).gap(6.0).items_center().child(title));
    if let Some(sub) = sub {
        c = c.child(sub);
    }
    c
}

/// The picture height in the hover and drag cards.
const CARD_PIC: f32 = 60.0;

/// The card's picture width: the video's shape, but room for an hour-long timecode.
fn card_w(media: Option<&SourceMedia>) -> f32 {
    (tile_w(media) / THUMBS * CARD_PIC).clamp(84.0, 150.0)
}

/// Where a card's left goes for an edge at `x` (the lanes' points).
fn card_x(x: f32, w: f32, lanes_w: f32) -> f32 {
    (x - w / 2.0).clamp(4.0, (lanes_w - w - 4.0).max(4.0))
}

/// The card's top in the timeline: its bottom sits on the ruler's.
fn card_y(h: f32) -> f32 {
    (TOOLBAR + MINI + GAP + RULER - h).max(0.0)
}

const TOOLBAR: f32 = 44.0;

/// While a handle or a clip is dragged: the frame at the edge, its timecode and frame number,
/// and the clip's length.
fn drag_card(s: &State, m: &Map, media: Option<&SourceMedia>) -> Option<El> {
    let d = s.drag.as_ref()?;
    let c = s.doc.clip(d.clip)?;
    let (edge, what, t_frame) = match d.grab {
        Grab::Start => (c.start, "In", c.start),
        Grab::End => (c.end, "Out", s.last_frame_of(c.id).unwrap_or(c.end)),
        Grab::Body => (c.start, "Start", c.start),
    };
    let pw = card_w(media);
    let pic = media.and_then(|md| {
        let dt = tile_w(media) as f64 * m.spp();
        let level = md.strip.and_then(|st| crate::detail::level_for(dt, st.step, s.fps_now()));
        crate::detail::tile_at(md, level, t_frame)
    });
    let frame = hasami_core::timecode::frame_at(t_frame + 1e-6, s.fps_now());
    let title = row()
        .gap(5.0)
        .items_center()
        .child(t(what, rune::TextStyle::new(10.5, 600.0), PAL.claw.mix(PAL.text, 0.3)))
        .child(t(kit::tc(edge), theme::TIME_TINY, PAL.text))
        .child(t(format!("· f{frame}"), theme::TIME_TINY, PAL.text_3));
    let h = 4.0 + CARD_PIC + 3.0 + 16.0 + 3.0 + 14.0 + 4.0;
    let w = pw + 8.0;
    let x = card_x(m.x(edge), w.max(150.0), m.w);
    let sub = match d.snapped {
        Some((_, what)) => row().w_full().h(14.0).px(2.0).gap(4.0).items_center().child(icon(&icons::MAGNET, 10.0).color(PAL.warn)).child(t(format!("{what} · {:.2} s long", c.len()), theme::CAPTION, PAL.warn)),
        None => row().w_full().h(14.0).px(2.0).child(t(format!("{:.2} s long", c.len()), theme::CAPTION, PAL.text_3)),
    };
    Some(card("drag-card", pic, pw.max(142.0), title, Some(sub)).absolute(x, card_y(h)))
}

/// The hover card: the frame and timecode under the pointer (position and text are `Live`, so
/// moving the pointer only rebuilds the view when the picture changes).
fn hover_card(s: &State, m: &Map, media: Option<&SourceMedia>) -> Option<El> {
    let tm = s.hover?;
    if s.drag.is_some() || s.scrub.is_some() || s.band.is_some() {
        return None;
    }
    let pw = card_w(media);
    let pic = media.and_then(|md| {
        let dt = tile_w(media) as f64 * m.spp();
        let level = md.strip.and_then(|st| crate::detail::level_for(dt, st.step, s.fps_now()));
        crate::detail::tile_at(md, level, tm)
    });
    let title = text("00:00.00").live_text(&s.live.hover_text).font(theme::TIME_TINY).color(PAL.text);
    Some(card("hover-card", pic, pw, title, None).absolute(-1000.0, 0.0).live_rect(&s.live.hover))
}

impl State {
    /// The pointer moved over the lanes to `(x, y)` (the lanes' points, `w` wide). Moves the
    /// hover card; true when its picture changed (the view must rebuild).
    pub fn hover_at(&mut self, x: f32, y: f32, w: f32) -> bool {
        if self.cur.is_none() || y < 0.0 || self.drag.is_some() || self.scrub.is_some() || self.band.is_some() || self.cut.menu.is_some() {
            return self.hide_hover();
        }
        // Over the minimap: the whole source; below it, the visible window.
        let mini = y < MINI + GAP;
        let m = if mini { Map { v0: 0.0, v1: self.dur().max(1e-6), w } } else { Map { v0: self.view.0, v1: self.view.1, w } };
        let tm = if mini { ((x - PAD) as f64 * m.spp()).clamp(0.0, self.dur().max(0.0)) } else { time_at(self, x, w) };
        let media = self.cur.and_then(|c| self.media.get(&c));
        let pw = card_w(media);
        let (cw, ch) = (pw + 8.0, 4.0 + CARD_PIC + 3.0 + 16.0 + 4.0);
        // Over the minimap the card hangs below it (the panel clips anything above), clear of
        // the pointer.
        let cy = if mini { TOOLBAR + MINI + 4.0 } else { card_y(ch) };
        self.live.hover.set([card_x(x, cw, w), cy, cw, ch]);
        let skim_x = if mini { -1000.0 } else { m.x(tm) - 0.5 };
        self.live.skim.set([skim_x, 0.0, 1.0, ZONE_H]);
        let fps = self.fps_now();
        let on_frame = if fps > 0.0 { (tm * fps).floor() / fps } else { tm };
        // The timecode text is made only when it reads differently (not on every move).
        let cs = (on_frame.max(0.0) * 100.0).round() as u64;
        if self.cut.hover_cs != Some(cs) {
            self.cut.hover_cs = Some(cs);
            self.live.hover_text.set(kit::tc(on_frame));
        }
        // The picture changes tile by tile: rebuild only then. Over the minimap a tile spans
        // more time, so the picture follows the strip's own spacing at most.
        let dt = tile_w(media) as f64 * m.spp();
        let slot = ((tm / dt).floor() + 0.5) * dt;
        let changed = self.hover.is_none_or(|h| (h - slot).abs() > dt * 0.25);
        if changed {
            self.hover = Some(slot);
        }
        changed
    }

    /// Hides the hover card; true when it was shown.
    pub fn hide_hover(&mut self) -> bool {
        self.live.hover.set([-1000.0, 0.0, 0.0, 0.0]);
        self.live.skim.set([-1000.0, 0.0, 1.0, 0.0]);
        self.hover.take().is_some()
    }
}

fn playhead(s: &State, zone: El) -> El {
    zone.child(el().key("playhead-line").absolute(-100.0, 0.0).w(2.0).h(ZONE_H).fill(PAL.text).shadow(0.0, 4.0, Color::BLACK.alpha(0.6)).live_rect(&s.live.line)).child(
        el().key("playhead-cap")
            .absolute(-100.0, 0.0)
            .w(CAP_W)
            .h(CAP_H)
            .radius(5.0)
            .center()
            .fill(PAL.text)
            .shadow(1.0, 6.0, Color::BLACK.alpha(0.5))
            .live_rect(&s.live.cap)
            .child(text("00:00.00").live_text(&s.live.cap_text).font(theme::TIME_TINY).color(PAL.bg)),
    )
}

pub fn panel(s: &State, cx: &mut Cx<State>) -> El {
    let w = cx.layout_size("tl-lanes").map_or(820.0, |[w, _]| w);
    let (v0, v1) = if s.view.1 > s.view.0 { s.view } else { (0.0, 1.0) };
    let m = Map { v0, v1, w };
    let has = s.cur.is_some() && s.dur() > 0.0;
    s.live.set_timeline(v0, v1, PAD, m.inner(), 0.0, ZONE_H, has);
    let media = s.cur.and_then(|id| s.media.get(&id));
    let clips: Vec<&Clip> = s.cur.map(|id| s.doc.clips_of(id)).unwrap_or_default();

    let mut zone = el()
        .key("tl-scrub")
        .role("slider")
        .label("Timeline")
        .absolute(0.0, MINI + GAP)
        .w_full()
        .h(ZONE_H)
        .cursor(Cursor::Pointer)
        .on_drag(|s: &mut State, d: &mut Drag, tx: &mut Tx| {
            let t = time_at(s, d.x, d.w);
            let mods = tx.mods();
            match d.phase {
                Phase::Down => {
                    tx.instant();
                    s.hide_hover();
                    s.view_goal = None;
                    // On the clips lane (or with Shift anywhere): a rubber band.
                    if d.y >= Y_CLIPS || mods.shift {
                        s.band = Some((t, t));
                        return;
                    }
                    s.armed = None;
                    let (t, _) = s.snap_scrub(t, s.live.spp(), false);
                    s.scrub_start(t);
                    tx.wake_after(crate::state::SCRUB_REST);
                }
                Phase::Move => {
                    if let Some(b) = &mut s.band {
                        b.1 = t;
                        tx.instant();
                        return;
                    }
                    // The playhead sticks to clip edges and marks (Shift: free); the guide line
                    // is drawn again only when the magnet changes.
                    let (t, changed) = s.snap_scrub(t, s.live.spp(), mods.shift || mods.alt);
                    s.scrub_move(t);
                    tx.wake_after(crate::state::SCRUB_REST);
                    // The playhead moves through Live values: no view rebuild per move.
                    if changed {
                        tx.instant();
                    } else {
                        tx.live_only();
                    }
                }
                Phase::Up => {
                    tx.instant();
                    if let Some((a, b)) = s.band.take() {
                        let add = mods.cmd || mods.ctrl;
                        if (d.dx.abs() < 3.0 && d.dy.abs() < 3.0) && !add {
                            // A click on the empty clips lane clears the selection.
                            s.select(None);
                        } else if !d.cancelled() {
                            s.band_select(a, b, add);
                        }
                        return;
                    }
                    let t = s.cut.scrub_snap.take().map_or(t, |h| h.0);
                    s.scrub_end(t);
                    // A plain click on a clip's footage selects it; a double-click zooms to it.
                    if d.dx.abs() < 3.0 && d.dy.abs() < 3.0 && d.y > Y_THUMBS {
                        let hit = s.cur.and_then(|c| s.doc.clip_at(c, t)).map(|c| c.id);
                        if hit.is_some() {
                            s.select(hit);
                            if d.clicks >= 2 {
                                s.fit_clip();
                            }
                        }
                    }
                }
            }
        })
        .on_secondary_press_local(|s: &mut State, p: rune::PointerEvent, tx: &mut Tx| {
            if s.cur.is_none() || s.drag.is_some() || s.scrub.is_some() {
                return;
            }
            tx.instant();
            let t = time_at(s, p.x, s.live.lanes_w());
            // On the footage or the clips lane, the clip under the pointer.
            let clip = if p.y > Y_THUMBS { s.cur.and_then(|c| s.doc.clip_at(c, t)).map(|c| c.id) } else { None };
            crate::ui::timeline_menu::open(s, p.window(), t, clip);
        });
    if has {
        zone = ruler(&m, zone);
        zone = thumbs(s, &m, media, zone);
        zone = wave(s, &m, media, &clips, zone);
        zone = marks(s, &m, media, zone);
        zone = ranges(s, &m, &clips, zone);
        zone = pills(s, &m, &clips, zone);
        zone = band(s, &m, zone);
        zone = guides(s, &m, zone);
        zone = zone.child(el().key("skim").absolute(-1000.0, 0.0).w(1.0).h(ZONE_H).fill(Color::WHITE.alpha(0.45)).live_rect(&s.live.skim));
        zone = playhead(s, zone);
    } else {
        zone = zone
            .child(el().absolute(PAD, Y_THUMBS).w(m.inner()).h(THUMBS).radius(6.0).fill(PAL.raised))
            .child(el().absolute(PAD, Y_WAVE).w(m.inner()).h(WAVE).radius(6.0).fill(PAL.field));
    }
    let mut lanes = el()
        .key("tl-lanes")
        .w_full()
        .h(MINI + GAP + ZONE_H)
        .on_wheel(|s: &mut State, e: rune::WheelEvent, tx: &mut Tx| {
            if s.cur.is_none() {
                return false;
            }
            // Alt+wheel over a clip slides it (Shift: by seconds).
            if e.mods.alt && e.y >= MINI + GAP + Y_THUMBS {
                let t = time_at(s, e.x, s.live.lanes_w());
                if let Some(id) = s.cur.and_then(|c| s.doc.clip_at(c, t)).map(|c| c.id) {
                    if s.wheel_nudge(id, e.dy + e.dx, e.precise, e.mods.shift) {
                        tx.instant();
                    }
                    return true;
                }
            }
            tx.instant();
            s.hide_hover();
            let anchor = time_at(s, e.x, s.live.lanes_w());
            s.wheel(e.dx, e.dy, e.mods.cmd || e.mods.ctrl, e.precise, anchor);
            true
        })
        .on_pointer_move_local(|s: &mut State, p: rune::PointerEvent, tx: &mut Tx| {
            if !s.hover_at(p.x, p.y, s.live.lanes_w()) {
                tx.live_only();
            } else {
                tx.instant();
            }
        })
        .on_hover_change(|s: &mut State, inside: bool, tx: &mut Tx| {
            if !inside && s.hide_hover() {
                tx.instant();
            } else {
                tx.live_only();
            }
        });
    // A trackpad pinch zooms around the fingers. Only macOS: winit 0.30 reports pinches there
    // alone, and elsewhere Rune would turn every Ctrl+wheel into a pinch, losing the wheel's
    // glide (the Ctrl+wheel branch of `on_wheel` already zooms there).
    if cfg!(target_os = "macos") {
        lanes = lanes.on_magnify(|s: &mut State, e: rune::MagnifyEvent, tx: &mut Tx| {
            if s.cur.is_none() {
                return false;
            }
            s.hide_hover();
            let anchor = time_at(s, e.x, s.live.lanes_w());
            if s.pinch(e.delta, anchor) {
                tx.instant();
            }
            true
        });
    }
    if has {
        lanes = lanes.child(minimap(s, media, &clips, w));
    }
    let mut lanes = lanes.child(zone);
    if has && clips.is_empty() && s.pending_in.is_none() && s.band.is_none() {
        // An empty clips lane says so and offers the one-press clip of everything (the other
        // keys are in the status strip).
        lanes = lanes.child(
            row().absolute(PAD, MINI + GAP + Y_CLIPS + 2.0).h(CLIPS - 4.0).gap(10.0).items_center().child(t("No clips yet", theme::CAPTION, PAL.text_3)).child(
            row()
                .key("whole-clip")
                .role("button")
                .label("Clip the whole video")
                .help("One clip from start to end (W)")
                .h(CLIPS - 4.0)
                .px(10.0)
                .gap(7.0)
                .items_center()
                .radius(7.0)
                .fill(PAL.raised)
                .border(1.0, PAL.border_strong)
                .border_dash(5.0, 4.0)
                .hover(PAL.hover)
                .press(PAL.press)
                .cursor(Cursor::Pointer)
                .on_press_tx(|s: &mut State, tx: &mut Tx| {
                    tx.instant();
                    s.clip_whole()
                })
                .child(icon(&icons::CLAW, 13.0).color(PAL.accent_hi))
                .child(t("Clip the whole video", theme::CAPTION, PAL.text))
                .child(kit::kbd("W")),
            ),
        );
    }
    let mut out = col().key("timeline").w_full().h_full().child(toolbar(s, w)).child(lanes);
    if has {
        if let Some(c) = drag_card(s, &m, media) {
            out = out.child(c);
        } else if let Some(c) = hover_card(s, &m, media) {
            out = out.child(c);
        }
    }
    out
}
