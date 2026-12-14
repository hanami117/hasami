//! The preview (the hero) and the transport under it.

use rune::{Color, Cursor, El, Icon, SurfaceFit, Tx, col, el, icon, row, text};

use crate::icons;
use crate::kit::{self, t};
use crate::state::State;
use crate::theme::{self, PAL};

fn round(key: &'static str, ic: &'static Icon, help: &str, size: f32, primary: bool, f: fn(&mut State, &mut Tx)) -> El {
    let b = el().key(key).role("button").label(help.to_string()).help(help.to_string()).size(size, size).radius(size / 2.0).center().cursor(Cursor::Pointer).press_scale(0.94).on_press_tx(move |s: &mut State, tx: &mut Tx| {
        tx.instant();
        f(s, tx)
    });
    if primary {
        b.fill(PAL.text).shadow(2.0, 10.0, Color::BLACK.alpha(0.4)).hover(Color::BLACK.alpha(0.06)).child(icon(ic, size * 0.46).color(PAL.bg))
    } else {
        b.hover(PAL.hover).press(PAL.press).child(icon(ic, size * 0.5).color(PAL.text))
    }
}

fn transport(s: &State, compact: bool) -> El {
    let on = s.has_media();
    let playing = !s.paused && on;
    let mut right = row().grow(1.0).min_w(0.0).gap(6.0).items_center().justify_end();
    if let Some(c) = s.sel_clip().filter(|c| Some(c.source) == s.cur) {
        let (fg, bg) = if s.loop_clip { (PAL.accent_hi, PAL.accent_soft) } else { (PAL.text_2, Color::WHITE.alpha(0.06)) };
        right = right.child(
            row()
                .key("loop-chip")
                .role("button")
                .label("Loop the clip")
                .help("Loop the selected clip while playing (P)")
                .h(24.0)
                .px(8.0)
                .gap(6.0)
                .items_center()
                .radius(6.0)
                .fill(bg)
                .cursor(Cursor::Pointer)
                .on_press_tx(|s: &mut State, tx: &mut Tx| {
                    tx.instant();
                    s.toggle_loop()
                })
                .child(icon(&icons::LOOP, 13.0).color(fg))
                .child(if compact { el() } else { t(format!("{} – {}", kit::tc(c.start), kit::tc(c.end)), theme::TIME_TINY, fg) }),
        );
    }
    if s.backward || s.speed != 1.0 {
        let arrow = if s.backward { "◀ " } else { "" };
        right = right.child(kit::chip(&format!("{arrow}{}×", kit::trim_float(s.speed)), PAL.accent_hi, PAL.accent_soft).ml(4.0));
    }
    if !compact {
        right = right.child(text("frame 000000").live_text(&s.live.frame).font(theme::TIME_TINY).color(PAL.text_3).ml(6.0));
    }
    right = right
        .child(kit::icon_btn("volume", if s.muted { &icons::MUTE } else { &icons::VOLUME }, if s.muted { "Unmute the preview" } else { "Mute the preview" }, if s.muted { PAL.warn } else { PAL.text_2 }, |s, _| s.toggle_mute()));
    row()
        .key("transport")
        .w_full()
        .h(56.0)
        .px(16.0)
        .items_center()
        .opacity(if on { 1.0 } else { 0.5 })
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .gap(8.0)
                .items_center()
                // The first text sizes the live clock: room for the hours on long files.
                .child(text(if s.dur() >= 3600.0 { "0:00:00.00" } else { "00:00.00" }).live_text(&s.live.clock).font(theme::TIME_BIG).color(PAL.text))
                .child(t(format!("/ {}", hasami_core::timecode::format(s.dur())), theme::TIME_SMALL, PAL.text_3).mt(4.0)),
        )
        .child(
            row()
                .gap(6.0)
                .items_center()
                .child(round("frame-back", &icons::FRAME_BACK, "Previous frame (←)", 34.0, false, |s, _| s.frame_step(false)))
                .child(round("play", if playing { &icons::PAUSE } else { &icons::PLAY }, if playing { "Pause (Space)" } else { "Play (Space)" }, 42.0, true, |s, _| s.toggle_play()))
                .child(round("frame-fwd", &icons::FRAME_FWD, "Next frame (→)", 34.0, false, |s, _| s.frame_step(true))),
        )
        .child(right)
}

fn message(ic: &'static Icon, tint: Color, title: &str, detail: &str, hint: &str) -> El {
    col()
        .key("message")
        .max_w(520.0)
        .gap(10.0)
        .items_center()
        .child(icon(ic, 34.0).color(tint))
        .child(t(title, theme::TITLE, PAL.text))
        .child(text(detail.to_string()).font(theme::BODY).color(PAL.text_2).wrap().align(rune::Align::Center))
        .child(t(hint, theme::LABEL, PAL.text_3))
}

/// The crop box over the preview: the frame outside it dimmed, thirds inside, and handles on
/// its corners and edges. `size` is the stage's, in points.
fn crop_overlay(s: &State, size: [f32; 2]) -> Option<El> {
    use rune::{Drag, Phase};
    if !s.crop_edit {
        return None;
    }
    // The clip's own turned size, not mpv's: it is known at once, while mpv's size only
    // follows the new filter a frame later.
    let (vw, vh) = s.view_frame().or(s.video).filter(|(w, h)| *w > 0 && *h > 0)?;
    let k = (size[0] / vw as f32).min(size[1] / vh as f32);
    let (rw, rh) = (vw as f32 * k, vh as f32 * k);
    if rw < 40.0 || rh < 40.0 {
        return None;
    }
    // The box is drawn on the turned picture; the clip keeps it in source pixels.
    let c = s.crop_view();
    let (x, y, w, h) = (c.x as f32 * rw, c.y as f32 * rh, c.w as f32 * rw, c.h as f32 * rh);
    let dim = Color::BLACK.alpha(0.62);
    let line = Color::WHITE.alpha(0.28);
    let grip = move |key: &'static str, hx: i8, hy: i8, gx: f32, gy: f32, gw: f32, gh: f32, cursor: Cursor| {
        // A generous hit area around a small visible grip.
        el().key(key)
            .role("slider")
            .label("Crop handle")
            .absolute(gx - 8.0, gy - 8.0)
            .size(gw + 16.0, gh + 16.0)
            .center()
            .cursor(cursor)
            .on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| {
                tx.instant();
                match d.phase {
                    Phase::Down => s.crop_begin(),
                    Phase::Move => s.crop_move(hx, hy, (d.dx / rw) as f64, (d.dy / rh) as f64),
                    Phase::Up => s.crop_end(),
                }
            })
            .child(el().size(gw, gh).radius(3.0).fill(PAL.text).border(1.5, PAL.accent).shadow(1.0, 4.0, Color::BLACK.alpha(0.6)))
    };
    let px = |v: f64, full: u32| (v * full as f64).round() as u32;
    let label = format!("{} × {}", px(c.w, vw) & !1, px(c.h, vh) & !1);
    let mut o = el()
        .key("crop-overlay")
        .absolute((size[0] - rw) / 2.0, (size[1] - rh) / 2.0)
        .size(rw, rh)
        // Outside the box.
        .child(el().absolute(0.0, 0.0).size(rw, y).fill(dim))
        .child(el().absolute(0.0, y + h).size(rw, (rh - y - h).max(0.0)).fill(dim))
        .child(el().absolute(0.0, y).size(x, h).fill(dim))
        .child(el().absolute(x + w, y).size((rw - x - w).max(0.0), h).fill(dim))
        // The box: drag it to move the crop.
        .child(
            el().key("crop-box")
                .role("slider")
                .label("Crop")
                .absolute(x, y)
                .size(w, h)
                .border(1.5, PAL.accent)
                .cursor(Cursor::Move)
                .on_drag(|s: &mut State, d: &mut Drag, tx: &mut Tx| {
                    tx.instant();
                    // The box's own size tells the frame's: w = crop.w × frame width.
                    let c = s.crop_view();
                    match d.phase {
                        Phase::Down => s.crop_begin(),
                        Phase::Move => s.crop_move(0, 0, (d.dx / d.w.max(1.0)) as f64 * c.w, (d.dy / d.h.max(1.0)) as f64 * c.h),
                        Phase::Up => s.crop_end(),
                    }
                })
                .child(el().absolute(w / 3.0, 0.0).w(1.0).h(h).fill(line))
                .child(el().absolute(w * 2.0 / 3.0, 0.0).w(1.0).h(h).fill(line))
                .child(el().absolute(0.0, h / 3.0).w(w).h(1.0).fill(line))
                .child(el().absolute(0.0, h * 2.0 / 3.0).w(w).h(1.0).fill(line)),
        )
        .child(el().absolute(x + 6.0, y + 6.0).h(20.0).px(7.0).center().radius(6.0).fill(Color::BLACK.alpha(0.7)).child(t(label, theme::TIME_TINY, PAL.text)));
    const G: f32 = 12.0;
    const BAR: f32 = 28.0;
    o = o
        .child(grip("crop-n", 0, -1, x + w / 2.0 - BAR / 2.0, y - 3.0, BAR, 6.0, Cursor::ResizeRow))
        .child(grip("crop-s", 0, 1, x + w / 2.0 - BAR / 2.0, y + h - 3.0, BAR, 6.0, Cursor::ResizeRow))
        .child(grip("crop-w", -1, 0, x - 3.0, y + h / 2.0 - BAR / 2.0, 6.0, BAR, Cursor::ResizeColumn))
        .child(grip("crop-e", 1, 0, x + w - 3.0, y + h / 2.0 - BAR / 2.0, 6.0, BAR, Cursor::ResizeColumn))
        .child(grip("crop-nw", -1, -1, x - G / 2.0, y - G / 2.0, G, G, Cursor::Crosshair))
        .child(grip("crop-ne", 1, -1, x + w - G / 2.0, y - G / 2.0, G, G, Cursor::Crosshair))
        .child(grip("crop-sw", -1, 1, x - G / 2.0, y + h - G / 2.0, G, G, Cursor::Crosshair))
        .child(grip("crop-se", 1, 1, x + w - G / 2.0, y + h - G / 2.0, G, G, Cursor::Crosshair));
    Some(o)
}

pub fn preview(s: &State, stage_size: Option<[f32; 2]>, narrow: bool) -> El {
    let mut stage = el().key("stage").w_full().grow(1.0).min_h(0.0).fill(PAL.stage).center();
    if let Some(e) = &s.no_libmpv {
        stage = stage.child(message(&icons::ALERT, PAL.danger, "libmpv is missing", e, &format!("Install mpv ({}), then start Hasami again.", hasami_core::tools::install_hint("mpv"))));
    } else if let Some(e) = s.error.as_ref().filter(|_| s.cur.is_some()) {
        stage = stage.child(message(&icons::ALERT, PAL.danger, "Can't play this file", e, "Pick another source in the library."));
    } else if let Some(e) = s.cur.and_then(|id| s.media.get(&id)).and_then(|m| m.error.as_ref()) {
        // ffprobe could not read it: say so even where the player has not tried.
        stage = stage.child(message(&icons::ALERT, PAL.danger, "Can't read this file", e, "Remove it from the library, or pick another source."));
    } else if s.cur.is_some() {
        stage = stage.native_surface(&s.surface, SurfaceFit::Fit);
        let mut chips = row().absolute(12.0, 12.0).gap(6.0);
        let info = s.cur_source().and_then(|x| x.info.clone()).unwrap_or_default();
        // The file's own (upright) size: the clip's turn and crop show in the inspector.
        let probed = (info.width > 0 && info.height > 0).then_some((info.width, info.height));
        if let Some((w, h)) = probed.or(s.video) {
            let fps = s.fps_now();
            let label = if fps > 0.0 { format!("{w}×{h} · {} fps", kit::trim_float((fps * 100.0).round() / 100.0)) } else { format!("{w}×{h}") };
            chips = chips.child(kit::chip(&label, PAL.text_2, Color::BLACK.alpha(0.55)));
        }
        if !info.vcodec.is_empty() {
            chips = chips.child(kit::chip(&info.vcodec_label(), PAL.text_2, Color::BLACK.alpha(0.55)));
        }
        if s.loading {
            chips = chips.child(kit::chip("Opening…", PAL.accent_hi, Color::BLACK.alpha(0.55)));
        }
        if !s.crop_edit {
            stage = stage.child(chips);
        }
        if let Some(o) = stage_size.and_then(|z| crop_overlay(s, z)) {
            stage = stage.child(o);
        }
        if s.info {
            stage = stage.child(
                el().key("info")
                    .pin(None, Some(12.0), Some(12.0), None)
                    .px(10.0)
                    .py(6.0)
                    .radius(8.0)
                    .fill(Color::BLACK.alpha(0.6))
                    .child(text("3840×2160 · 30.0 fps · render 00.00 ms · due→surface 00.00 ms (max 00.00)").live_text(&s.live.stats).font(theme::TIME_SMALL).color(PAL.accent_hi)),
            );
        }
    }
    if s.drop_hover {
        stage = stage.child(
            el().key("drop-veil")
                .pin(Some(8.0), Some(8.0), Some(8.0), Some(8.0))
                .radius(10.0)
                .fill(PAL.accent.alpha(0.10))
                .border(2.0, PAL.accent)
                .center()
                .child(t("Drop to add to the library", theme::TITLE, PAL.text)),
        );
    }
    kit::panel("preview").grow(1.0).min_h(0.0).min_w(0.0).child(stage).child(kit::divider()).child(transport(s, narrow || stage_size.is_some_and(|[w, _]| w < 640.0)))
}
