//! The GPU-style timeline mockup: toolbar, minimap, ruler with markers, thumbnail strip,
//! waveform, clip ranges with claw handles, the clips lane and the playhead. Positions are
//! flex ratios of the visible time window, so the layout needs no measured width.

use rune::{Color, El, SurfaceFit, col, el, icon, row, spacer};

use crate::kit::{self, t};
use super::{CLIPS, DURATION, Mock, PLAYHEAD, SELECTED, STRIP_STEP, VIEW, WAVE_STEP};
use crate::icons;
use crate::theme::{self, PAL};

pub struct Lanes {
    pub mini: f32,
    pub ruler: f32,
    pub thumbs: f32,
    pub wave: f32,
    pub clips: f32,
    /// Lane headers on the left (variant B).
    pub headers: bool,
}

pub const COMPACT: Lanes = Lanes { mini: 18.0, ruler: 26.0, thumbs: 52.0, wave: 46.0, clips: 30.0, headers: false };
pub const TALL: Lanes = Lanes { mini: 20.0, ruler: 28.0, thumbs: 58.0, wave: 52.0, clips: 32.0, headers: true };

/// `item` spanning `[a, b]` of the window `v`, in a row pinned over its parent.
fn span(a: f64, b: f64, v: (f64, f64), item: El) -> El {
    let (a, b) = (a.clamp(v.0, v.1), b.clamp(v.0, v.1));
    row()
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .child(el().grow((a - v.0) as f32).min_w(0.0))
        .child(item.grow((b - a) as f32).min_w(0.0))
        .child(el().grow((v.1 - b) as f32).min_w(0.0))
}

/// A zero-width anchor at `x` with `item` drawn around it.
fn at(x: f64, v: (f64, f64), item: El) -> El {
    row()
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .child(el().grow((x - v.0) as f32).min_w(0.0))
        .child(el().w(0.0).h_full().child(item))
        .child(el().grow((v.1 - x) as f32).min_w(0.0))
}

/// The parts of `v` outside every clip.
fn gaps(v: (f64, f64)) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    let mut from = v.0;
    for c in &CLIPS {
        if c.a > from {
            out.push((from, c.a.min(v.1)));
        }
        from = from.max(c.b);
    }
    if from < v.1 {
        out.push((from, v.1));
    }
    out
}

fn clip_at(tm: f64) -> Option<usize> {
    CLIPS.iter().position(|c| tm >= c.a && tm < c.b)
}

fn toolbar() -> El {
    let tool = |key: &'static str, ic: &'static rune::Icon, on: bool| {
        let b = el().key(key).size(28.0, 26.0).radius(6.0).center();
        let b = if on { b.fill(PAL.raised).border(1.0, PAL.border_strong) } else { b.hover(PAL.hover) };
        b.child(icon(ic, 15.0).color(if on { PAL.text } else { PAL.text_2 }))
    };
    let toggle = |key: &'static str, ic: &'static rune::Icon, on: bool| {
        let b = el().key(key).size(30.0, 30.0).radius(8.0).center();
        let b = if on { b.fill(PAL.accent_soft) } else { b.hover(PAL.hover) };
        b.child(icon(ic, 16.0).color(if on { PAL.accent_hi } else { PAL.text_2 }))
    };
    let zoom = row()
        .key("zoom")
        .gap(8.0)
        .items_center()
        .child(icon(&icons::ZOOM_OUT, 15.0).color(PAL.text_3))
        .child(
            el().w(96.0)
                .h(14.0)
                .center_y()
                .child(el().w_full().h(3.0).radius(2.0).fill(PAL.track))
                .child(el().absolute(0.0, 5.5).w(66.0).h(3.0).radius(2.0).fill(PAL.text_2))
                .child(el().absolute(59.0, 0.0).size(14.0, 14.0).radius(7.0).fill(PAL.text).shadow(1.0, 3.0, Color::BLACK.alpha(0.5))),
        )
        .child(icon(&icons::ZOOM_IN, 15.0).color(PAL.text_3));
    row()
        .key("tl-toolbar")
        .w_full()
        .h(44.0)
        .px(12.0)
        .gap(6.0)
        .items_center()
        .child(
            row()
                .h(32.0)
                .padding(3.0)
                .gap(2.0)
                .items_center()
                .radius(8.0)
                .fill(PAL.field)
                .border(1.0, PAL.border)
                .child(tool("tool-select", &icons::POINTER, true))
                .child(tool("tool-blade", &icons::BLADE, false)),
        )
        .child(toggle("snap", &icons::MAGNET, true))
        .child(toggle("loop", &icons::LOOP, true))
        .child(kit::vdivider(18.0).mx(4.0))
        .child(kit::ghost("analyse", Some(&icons::SPARKLE), "Analyse"))
        .child(kit::ghost("add-clip", Some(&icons::PLUS), "Clip"))
        .child(spacer())
        .child(zoom)
        .child(kit::ghost("fit", None, "Fit").ml(4.0))
}

fn minimap(m: &Mock, h: f32) -> El {
    let full = (0.0, DURATION);
    let mut tiles = row().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).gap(1.0);
    for p in &m.strip {
        tiles = tiles.child(el().grow(1.0).min_w(0.0).h_full().pixels_fit(p, SurfaceFit::Fill));
    }
    let mut lane = el()
        .key("minimap")
        .w_full()
        .h(h)
        .radius(5.0)
        .clip_rounded(5.0)
        .child(tiles.opacity(0.55))
        .child(span(0.0, VIEW.0, full, el().h_full().fill(Color::BLACK.alpha(0.55))))
        .child(span(VIEW.1, DURATION, full, el().h_full().fill(Color::BLACK.alpha(0.55))));
    for (i, c) in CLIPS.iter().enumerate() {
        let col = if i == SELECTED { PAL.accent } else { PAL.accent.alpha(0.7) };
        lane = lane.child(span(c.a, c.b, full, col_bottom(3.0, col)));
    }
    lane.child(span(VIEW.0, VIEW.1, full, el().h_full().radius(5.0).border(1.5, Color::WHITE.alpha(0.75))))
}

fn col_bottom(h: f32, c: Color) -> El {
    col().h_full().justify_end().child(el().w_full().h(h).fill(c))
}

fn ruler(h: f32) -> El {
    let v = VIEW;
    let mut cells = row().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0));
    let n = ((v.1 - v.0) * 2.0) as usize;
    for i in 0..n {
        let tm = v.0 + i as f64 * 0.5;
        let whole = (tm.fract()).abs() < 1e-6;
        let major = whole && (tm as i64) % 5 == 0;
        let (th, tc) = if major {
            (10.0, PAL.text_3)
        } else if whole {
            (6.0, PAL.border_strong)
        } else {
            (3.0, PAL.border_strong)
        };
        let mut cell = el().grow(1.0).min_w(0.0).h_full().child(el().absolute(0.0, h - th).w(1.0).h(th).fill(tc));
        if major {
            cell = cell.child(t(kit::tc_short(tm), theme::TIME_TINY, PAL.text_2).absolute(5.0, 3.0));
        }
        cells = cells.child(cell);
    }
    let mut lane = el().key("ruler").w_full().h(h).child(cells);
    let marker = |c: Color| icon(&icons::MARKER, 10.0).color(c).absolute(-5.0, h - 15.0);
    for x in [16.8, 22.9, 34.7] {
        lane = lane.child(at(x, v, marker(PAL.info)));
    }
    lane.child(at(29.5, v, marker(PAL.warn)))
}

fn thumbs(m: &Mock, h: f32) -> El {
    let v = VIEW;
    let first = (v.0 / STRIP_STEP) as usize;
    let last = (v.1 / STRIP_STEP) as usize;
    let mut r = row().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).gap(1.0);
    for p in &m.strip[first..last.min(m.strip.len())] {
        r = r.child(el().grow(1.0).min_w(0.0).h_full().pixels_fit(p, SurfaceFit::Fill));
    }
    let mut lane = el().key("thumbs").w_full().h(h).radius(6.0).clip_rounded(6.0).fill(PAL.raised).child(r);
    for (a, b) in gaps(v) {
        lane = lane.child(span(a, b, v, el().h_full().fill(Color::BLACK.alpha(0.42))));
    }
    lane
}

fn wave(m: &Mock, h: f32) -> El {
    let v = VIEW;
    let first = (v.0 / WAVE_STEP).round() as usize;
    let last = (v.1 / WAVE_STEP).round() as usize;
    let mut r = row().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0));
    for (i, w) in m.wave.iter().enumerate().take(last).skip(first) {
        let tm = i as f64 * WAVE_STEP;
        let c = match clip_at(tm) {
            Some(k) if k == SELECTED => PAL.accent,
            Some(_) => PAL.accent_hi.alpha(0.55),
            None => PAL.text_3.alpha(0.5),
        };
        let bh = (w * (h - 8.0)).max(2.0);
        r = r.child(el().grow(1.0).min_w(0.0).h_full().center().child(el().w(2.0).h(bh).radius(1.0).fill(c)));
    }
    el().key("wave")
        .w_full()
        .h(h)
        .radius(6.0)
        .fill(PAL.field)
        .child(el().absolute(0.0, h / 2.0).w_full().h(1.0).fill(PAL.border))
        .child(r)
}

/// The in/out brackets over the thumbnail and wave lanes: claw handles outside the selected
/// clip's range, a quiet outline around the others.
fn ranges() -> El {
    let v = VIEW;
    let mut layer = el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0));
    for (i, c) in CLIPS.iter().enumerate() {
        let b = if i == SELECTED {
            const HW: f32 = 11.0;
            let handle = |left: bool| {
                el().pin(if left { Some(-HW) } else { None }, Some(0.0), if left { None } else { Some(-HW) }, Some(0.0))
                    .w(HW)
                    .corners(if left { [6.0, 0.0, 0.0, 6.0] } else { [0.0, 6.0, 6.0, 0.0] })
                    .fill(PAL.claw)
                    .shadow(0.0, 10.0, PAL.claw.alpha(0.45))
                    .center()
                    .child(el().w(2.0).h(18.0).radius(1.0).fill(PAL.on_accent.alpha(0.6)))
            };
            el().h_full()
                .fill(PAL.accent.alpha(0.10))
                .child(el().pin(Some(0.0), Some(0.0), Some(0.0), None).h(2.0).fill(PAL.accent))
                .child(el().pin(Some(0.0), None, Some(0.0), Some(0.0)).h(2.0).fill(PAL.accent))
                .child(handle(true))
                .child(handle(false))
        } else {
            el().h_full().radius(5.0).border(1.0, Color::WHITE.alpha(0.30))
        };
        layer = layer.child(span(c.a, c.b, v, b));
    }
    layer
}

fn clips_lane(h: f32) -> El {
    let v = VIEW;
    let mut lane = el().key("clips").w_full().h(h);
    for (i, c) in CLIPS.iter().enumerate() {
        let sel = i == SELECTED;
        let (fill, fg, sub) = if sel { (PAL.accent, PAL.on_accent, PAL.on_accent.alpha(0.7)) } else { (PAL.raised, PAL.text, PAL.text_3) };
        let mut pill = row()
            .h_full()
            .px(8.0)
            .gap(7.0)
            .items_center()
            .radius(7.0)
            .clip_rounded(7.0)
            .fill(fill)
            .child(
                el().size(16.0, 16.0)
                    .radius(4.0)
                    .center()
                    .fill(if sel { PAL.on_accent.alpha(0.18) } else { Color::WHITE.alpha(0.08) })
                    .child(t((i + 1).to_string(), theme::TIME_TINY, fg)),
            )
            .child(t(c.label, theme::LABEL, fg).truncate_fade().shrink().min_w(0.0))
            .child(spacer())
            .child(t(format!("{:.1} s", c.b - c.a), theme::TIME_TINY, sub));
        if !sel {
            pill = pill.border(1.0, PAL.border_strong);
        } else {
            pill = pill.shadow(2.0, 10.0, PAL.accent.alpha(0.3));
        }
        lane = lane.child(span(c.a, c.b, v, pill));
    }
    lane
}

fn playhead(top: f32) -> El {
    let cap = el()
        .absolute(-25.0, top)
        .w(50.0)
        .h(18.0)
        .radius(5.0)
        .center()
        .fill(PAL.text)
        .shadow(1.0, 6.0, Color::BLACK.alpha(0.5))
        .child(t(kit::tc(PLAYHEAD).trim_start_matches("0:").to_string(), theme::TIME_TINY, PAL.bg));
    let line = el().pin(Some(-1.0), Some(top + 16.0), None, Some(0.0)).w(2.0).fill(PAL.text).shadow(0.0, 4.0, Color::BLACK.alpha(0.6));
    el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).child(at(PLAYHEAD, VIEW, el().h_full().w(0.0).child(line).child(cap)))
}

fn header(h: f32, ic: Option<&'static rune::Icon>, label: &str, extra: Option<El>) -> El {
    let mut r = row().w_full().h(h).px(12.0).gap(8.0).items_center();
    if let Some(ic) = ic {
        r = r.child(icon(ic, 15.0).color(PAL.text_3));
    }
    r = r.child(t(label, theme::LABEL, PAL.text_2));
    if let Some(e) = extra {
        r = r.child(spacer()).child(e);
    }
    r
}

pub fn timeline(m: &Mock, l: &Lanes) -> El {
    const GAP: f32 = 6.0;
    let media = col()
        .key("media")
        .w_full()
        .gap(GAP)
        .child(thumbs(m, l.thumbs))
        .child(wave(m, l.wave))
        .child(ranges());
    let lanes = col()
        .key("lanes")
        .grow(1.0)
        .min_w(0.0)
        .gap(GAP)
        .child(minimap(m, l.mini))
        .child(ruler(l.ruler))
        .child(media)
        .child(clips_lane(l.clips))
        .child(playhead(l.mini + GAP + 2.0));
    let mut body = row().key("tl-body").w_full().grow(1.0).min_h(0.0).px(12.0).pb(12.0).gap(10.0);
    if l.headers {
        let quiet = |ic: &'static rune::Icon| icon(ic, 14.0).color(PAL.text_3);
        body = body.child(
            col()
                .key("lane-heads")
                .w(124.0)
                .gap(GAP)
                .child(el().h(l.mini))
                .child(header(l.ruler, None, "", None))
                .child(header(l.thumbs, Some(&icons::FILM), "Video", Some(quiet(&icons::LAYERS))).radius(6.0).fill(PAL.raised))
                .child(header(l.wave, Some(&icons::WAVE), "Audio", Some(quiet(&icons::VOLUME))).radius(6.0).fill(PAL.raised))
                .child(header(l.clips, Some(&icons::CLAW), "Clips", Some(t("3", theme::TIME_TINY, PAL.text_3)))),
        );
    }
    col().key("timeline").w_full().h_full().child(toolbar()).child(body.child(lanes))
}
