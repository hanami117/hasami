//! The Panorama page: a camera pan stitched into one picture.
//!
//! Over the workspace, like the sequence timeline. On top: Back, the title with the pan found
//! ("5:31.04 – 5:34.42 · 83 frames · vertical"), Sharp / Smooth, the zoom and Save PNG. In the
//! middle the picture (whole, filling the view along the pan, or one pixel a point), or the
//! progress, or why it can't be made. On the side: the ends, nudged a frame at a time, the
//! crop of a diagonal pan, and notes.

use hasami_core::panorama::{Blend, Found};
use rune::{Color, Cx, El, ScrollSpec, SurfaceFit, Tx, col, el, row, spacer, text};

use crate::icons;
use crate::kit::{self, t};
use crate::panorama::{self as pn, Pano, Phase, Zoom};
use crate::state::State;
use crate::theme::{self, PAL};

const SIDE_W: f32 = 292.0;

pub fn page(s: &State, cx: &mut Cx<State>) -> El {
    let Some(p) = s.pano.as_deref() else { return el() };
    let view = cx.layout_size("pn-view");
    let scale = cx.env().scale.max(1.0);
    let top = row().key("pn-top").w_full().grow(1.0).min_h(0.0).gap(crate::ui::GUTTER).child(stage(p, view, scale)).child(side(p));
    col().key("body").w_full().grow(1.0).min_h(0.0).px(crate::ui::GUTTER).pb(crate::ui::GUTTER).gap(crate::ui::GUTTER).child(header(s, p)).child(top)
}

fn header(s: &State, p: &Pano) -> El {
    let name = s.doc.clip(p.clip).map(|c| if c.label.is_empty() { format!("Clip #{}", c.number) } else { c.label.clone() }).unwrap_or_default();
    let sub = match (&p.phase, p.range_line()) {
        (Phase::Measuring(_), _) => format!("{name} · looking for the pan…"),
        (_, Some(r)) => r,
        (_, None) => name,
    };
    let ready = p.phase == Phase::Ready;
    let bi = match p.blend {
        Blend::Sharp => 0,
        Blend::Smooth => 1,
    };
    let zi = match p.zoom {
        Zoom::Fit => 0,
        Zoom::Fill => 1,
        Zoom::Actual => 2,
    };
    let mut r = row()
        .key("pn-head")
        .w_full()
        .pt(10.0)
        .gap(12.0)
        .items_center()
        .child(kit::ghost_btn("pn-back", Some(&icons::CHEVRON_LEFT), "Back to the clip", |s, _| pn::close(s)).help("Esc"))
        .child(col().gap(2.0).shrink().min_w(0.0).child(t("Panorama", theme::TITLE, PAL.text)).child(t(sub, theme::BODY, PAL.text_3).truncate()))
        .child(spacer());
    if p.stitched.is_some() {
        r = r
            .child(
                kit::segmented_with("pn-blend", &["Sharp", "Smooth"], Some(bi), |s, i, _| pn::set_blend(s, if i == 0 { Blend::Sharp } else { Blend::Smooth }))
                    .help("Sharp: each pixel from the frame whose centre is nearest (crisp lines). Smooth: the mean of every frame there (less noise, softer). Keys 1 and 2."),
            )
            .child(
                kit::segmented_with("pn-zoom", &["Fit", "Fill", "100%"], Some(zi), |s, i, _| {
                    if let Some(p) = s.pano.as_mut() {
                        p.zoom = [Zoom::Fit, Zoom::Fill, Zoom::Actual][i];
                    }
                })
                .help("Fit: the whole picture. Fill: as wide (or tall) as the view, scroll along the pan. 100%: one pixel a point. Key F."),
            );
    }
    let label = if p.saving { "Saving…" } else { "Save PNG…" };
    let hint = kit::keys("Ctrl+S");
    let mut save = kit::primary("pn-save", Some(&icons::SAVE), label, Some(hint.as_str()));
    if ready && !p.saving {
        save = save.on_press_tx(|s: &mut State, tx: &mut Tx| kit::act(s, tx, pn::save));
    } else {
        save = save.opacity(0.45);
    }
    r.child(save)
}

// ── The picture ─────────────────────────────────────────────────────────────────────────

fn stage(p: &Pano, view: Option<[f32; 2]>, scale: f32) -> El {
    let mut area = el().key("pn-view").w_full().grow(1.0).min_h(0.0).fill(PAL.stage).clip_rounded(10.0);
    let have_pic = p.pic_size.is_some();
    if let Some((pw, ph)) = p.pic_size {
        let dim = p.busy();
        let pic = picture(p, pw, ph, view, scale).opacity(if dim { 0.35 } else { 1.0 });
        area = area.child(pic);
    }
    let card = match &p.phase {
        Phase::Measuring(f) => Some(progress_card("Measuring the frames…", *f, "Reading the clip and finding how far the picture slides between frames.")),
        Phase::Stitching(f) => Some(progress_card("Stitching…", *f, "Laying the frames of the pan on one picture.")),
        Phase::Ready if !have_pic => Some(progress_card("Preparing the preview…", 1.0, "")),
        Phase::Ready => None,
        Phase::Doubtful => Some(doubt_card(p)),
        Phase::Failed(e) => Some(fail_card(e)),
    };
    if let Some(c) = card {
        area = area.child(el().key("pn-card-layer").absolute(0.0, 0.0).w_full().h_full().center().child(c));
    }
    kit::panel("pn-stage").grow(1.0).min_w(0.0).h_full().child(col().w_full().h_full().padding(8.0).child(area))
}

/// The preview as the zoom wants it.
fn picture(p: &Pano, pw: usize, ph: usize, view: Option<[f32; 2]>, scale: f32) -> El {
    let [vw, vh] = view.unwrap_or([900.0, 700.0]);
    let (pw, ph) = (pw as f32, ph as f32);
    match p.zoom {
        Zoom::Fit => el().key("pn-pic").w_full().h_full().pixels_fit(&p.pic, SurfaceFit::Fit),
        Zoom::Fill => {
            // The short side fills the view; the long side scrolls.
            let tall = ph / pw >= vh / vw;
            if tall {
                let h = vw * ph / pw;
                col().key("pn-scroll-v").w_full().h_full().scroll(ScrollSpec { stick_bottom: false }).child(el().key("pn-pic").w(vw).h(h).pixels_fit(&p.pic, SurfaceFit::Fill))
            } else {
                let w = vh * pw / ph;
                row().key("pn-scroll-h").w_full().h_full().scroll_x().child(el().key("pn-pic").w(w).h(vh).pixels_fit(&p.pic, SurfaceFit::Fill))
            }
        }
        Zoom::Actual => {
            let (w, h) = (pw / scale, ph / scale);
            let inner = el().key("pn-pic").w(w).h(h).pixels_fit(&p.pic, SurfaceFit::Fill);
            col().key("pn-scroll-xy").w_full().h_full().scroll_xy().child(if w < vw && h < vh { el().w(vw).h(vh).center().child(inner) } else { inner })
        }
    }
}

fn card(key: &'static str) -> El {
    col().key(key).w(380.0).padding(16.0).gap(10.0).radius(12.0).fill(Color::BLACK.alpha(0.78)).border(1.0, PAL.border)
}

fn progress_card(title: &str, f: f32, detail: &str) -> El {
    let mut c = card("pn-progress").child(t(format!("{title} {:.0}%", f * 100.0), theme::SECTION, PAL.text)).child(kit::bar(f, 4.0, PAL.accent, PAL.track));
    if !detail.is_empty() {
        c = c.child(text(detail.to_string()).font(theme::CAPTION).color(PAL.text_3).wrap());
    }
    c.child(row().w_full().child(spacer()).child(kit::ghost_btn("pn-cancel", None, "Cancel", |s, _| pn::close(s))))
}

fn doubt_card(p: &Pano) -> El {
    let w = p.found.as_ref().and_then(|f| f.warn);
    let (title, detail) = w.map_or(("This may not stitch well", ""), |w| (w.title(), w.detail()));
    card("pn-doubt")
        .child(row().gap(8.0).items_center().child(rune::icon(&icons::WARN, 18.0).color(PAL.warn)).child(t(title, theme::SECTION, PAL.warn)))
        .child(text(detail.to_string()).font(theme::BODY).color(PAL.text_2).wrap())
        .child(row().w_full().gap(8.0).child(spacer()).child(kit::ghost_btn("pn-doubt-back", None, "Back", |s, _| pn::close(s))).child(kit::primary("pn-anyway", None, "Stitch anyway", None).on_press_tx(|s: &mut State, tx: &mut Tx| kit::act(s, tx, |s, _| pn::stitch(s)))))
}

fn fail_card(e: &str) -> El {
    card("pn-failed")
        .child(row().gap(8.0).items_center().child(rune::icon(&icons::ALERT, 18.0).color(PAL.warn)).child(t("No panorama", theme::SECTION, PAL.text)))
        .child(text(e.to_string()).font(theme::BODY).color(PAL.text_2).wrap())
        .child(row().w_full().child(spacer()).child(kit::ghost_btn("pn-failed-back", None, "Back to the clip", |s, _| pn::close(s))))
}

// ── The side ────────────────────────────────────────────────────────────────────────────

fn side(p: &Pano) -> El {
    let mut c = col().w_full().padding(14.0).gap(12.0);
    c = c.child(kit::overline("The pan"));
    match &p.found {
        Some(f) => {
            c = c.child(facts(p, f)).child(kit::divider()).child(ends(p, f));
        }
        None => {
            c = c.child(t(if p.busy() { "Looking for the frames where the camera moves…" } else { "No pan found." }, theme::BODY, PAL.text_3));
        }
    }
    if let Some(st) = p.stitched.as_ref().filter(|st| !st.is_full()) {
        let [_, _, w, h] = st.full;
        c = c.child(kit::divider()).child(
            row()
                .w_full()
                .gap(10.0)
                .items_center()
                .child(col().grow(1.0).min_w(0.0).gap(2.0).child(t("Crop to the full picture", theme::ROW, PAL.text)).child(text(format!("A diagonal pan leaves empty corners. On: the biggest rectangle with no gaps ({w} × {h}). Off: everything, the corners see-through.")).font(theme::CAPTION).color(PAL.text_3).wrap()))
                .child(kit::switch_on("pn-crop", "Crop to the full picture", p.crop, |s, _| {
                    let on = s.pano.as_ref().is_some_and(|p| !p.crop);
                    pn::set_crop(s, on)
                })),
        );
    }
    c = c.child(kit::divider()).child(notes(p));
    if let Some(path) = &p.saved {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        c = c.child(row().gap(6.0).items_center().child(rune::icon(&icons::CHECK, 14.0).color(PAL.ok)).child(t(format!("Saved as {name}"), theme::CAPTION, PAL.ok).truncate().shrink().min_w(0.0)));
    }
    kit::panel("pn-side").w(SIDE_W).h_full().child(col().key("pn-side-scroll").w_full().h_full().scroll(ScrollSpec { stick_bottom: false }).child(c))
}

fn facts(p: &Pano, f: &Found) -> El {
    let way = match f.dir {
        hasami_core::panorama::Dir::Down => "Vertical, the camera going down",
        hasami_core::panorama::Dir::Up => "Vertical, the camera going up",
        hasami_core::panorama::Dir::Left => "Horizontal, the camera going left",
        hasami_core::panorama::Dir::Right => "Horizontal, the camera going right",
        hasami_core::panorama::Dir::Diagonal => "Diagonal",
    };
    let fact = |k: &str, v: String| row().w_full().gap(8.0).child(t(k, theme::CAPTION, PAL.text_3).w(64.0)).child(t(v, theme::BODY, PAL.text).shrink().min_w(0.0));
    let mut c = col().w_full().gap(6.0).child(fact("From", hasami_core::panorama::clock(p.inp.time_of(f.first)))).child(fact("To", hasami_core::panorama::clock(p.inp.time_of(f.last)))).child(fact("Frames", f.frames().to_string())).child(fact("Way", way.into()));
    if let Some((w, h)) = p.out_size {
        c = c.child(fact("Size", format!("{w} × {h} px")));
    }
    if let Some(w) = f.warn
        && p.phase != Phase::Doubtful
    {
        c = c.child(row().w_full().gap(6.0).items_start().child(rune::icon(&icons::WARN, 14.0).color(PAL.warn)).child(text(format!("{}. Check the seams.", w.title())).font(theme::CAPTION).color(PAL.warn).wrap().shrink().min_w(0.0)));
    }
    c
}

fn ends(p: &Pano, f: &Found) -> El {
    let n = p.measure.as_ref().map_or(f.last + 1, |m| m.frames());
    let busy = p.busy();
    let step = |key: &'static str, label: &'static str, help: &'static str, ok: bool, end: bool, by: i64| {
        let b = el().key(key).role("button").label(help).h(26.0).w(34.0).center().radius(6.0).fill(PAL.field).border(1.0, PAL.border).child(t(label, theme::LABEL, if ok { PAL.text } else { PAL.text_3 })).help(help);
        if ok && !busy {
            b.hover(PAL.hover).cursor(rune::Cursor::Pointer).on_press_tx(move |s: &mut State, tx: &mut Tx| kit::act(s, tx, |s, _| pn::nudge(s, end, by)))
        } else {
            b.opacity(0.5)
        }
    };
    let line = |name: &str, frame: usize, a: El, b: El| row().w_full().gap(8.0).items_center().child(t(name, theme::ROW, PAL.text).w(44.0)).child(t(format!("frame {}", frame + 1), theme::CAPTION, PAL.text_3)).child(spacer()).child(a).child(b);
    let mut c = col()
        .w_full()
        .gap(8.0)
        .child(t("Nudge the ends", theme::ROW, PAL.text))
        .child(text("Found by the motion: still frames and cuts are left out. Move an end a frame at a time if it starts too early or stops too late.").font(theme::CAPTION).color(PAL.text_3).wrap())
        .child(line("Start", f.first, step("pn-start-back", "−1", "Start a frame earlier", f.first > 0, false, -1), step("pn-start-fwd", "+1", "Start a frame later", f.first + 1 < f.last, false, 1)))
        .child(line("End", f.last, step("pn-end-back", "−1", "End a frame earlier", f.last > f.first + 1, true, -1), step("pn-end-fwd", "+1", "End a frame later", f.last + 1 < n, true, 1)));
    if pn::nudged(p) {
        c = c.child(row().w_full().child(spacer()).child(kit::ghost_btn("pn-reset", None, "Back to what was found", |s, _| pn::reset_range(s))));
    }
    c
}

fn notes(p: &Pano) -> El {
    let mut v = vec!["The raw picture: subtitles are not burned in.".to_string()];
    if p.geometry_note {
        v.push("The clip's crop and turn are left out: the panorama uses the whole frame.".into());
    }
    let mut c = col().w_full().gap(6.0);
    for (i, n) in v.into_iter().enumerate() {
        c = c.child(row().key(format!("pn-note-{i}")).w_full().gap(6.0).items_start().child(rune::icon(&icons::INFO, 13.0).color(PAL.text_3)).child(text(n).font(theme::CAPTION).color(PAL.text_3).wrap().shrink().min_w(0.0)));
    }
    c
}

pub mod scenes {
    //! Pages with a made-up pan: a tall drawing (sky, moon, hills, towers) cut into frames.
    use super::*;
    use hasami_core::panorama::{Composer, Dir, Stitched, Warn};

    /// The drawing, `w`×`h` RGB.
    fn drawing(w: usize, h: usize) -> Vec<u8> {
        let mut v = vec![0u8; w * h * 3];
        for y in 0..h {
            let fy = y as f32 / h as f32;
            for x in 0..w {
                let fx = x as f32 / w as f32;
                // Night sky to dusk, top to bottom.
                let mut c = [(20.0 + 140.0 * fy) as u8, (24.0 + 70.0 * fy) as u8, (60.0 + 90.0 * (1.0 - fy)) as u8];
                // A moon.
                let (dx, dy) = (x as f32 - w as f32 * 0.7, y as f32 - h as f32 * 0.12);
                if dx * dx + dy * dy < (w as f32 * 0.09).powi(2) {
                    c = [236, 228, 200];
                }
                // Stars.
                if (x * 7919 + y * 104729) % 1999 == 0 && fy < 0.5 {
                    c = [250, 250, 255];
                }
                // Towers.
                let tower = ((fx * 9.0).floor() as usize * 37 % 11) as f32 / 11.0;
                if fy > 0.55 + tower * 0.2 && (fx * 9.0).fract() < 0.7 {
                    let lit = ((x / 6 + y / 9) % 5 == 0) && (y / 9) % 2 == 0;
                    c = if lit { [250, 200, 110] } else { [30, 28, 44] };
                }
                // Hills.
                let hill = 0.86 + 0.05 * (fx * 7.0).sin();
                if fy > hill {
                    c = [26, (60.0 + 40.0 * fx) as u8, 40];
                }
                v[(y * w + x) * 3..(y * w + x) * 3 + 3].copy_from_slice(&c);
            }
        }
        v
    }

    /// The pan over the drawing, stitched: `n` frames of 640×360 moving `(vx, vy)` each.
    fn stitched(v: [i64; 2], n: usize) -> (Found, Stitched) {
        let (fw, fh) = (640usize, 360usize);
        let (dw, dh) = (fw + (v[0].unsigned_abs() as usize) * n, fh + (v[1].unsigned_abs() as usize) * n);
        let d = drawing(dw, dh);
        let places: Vec<[i64; 2]> = (0..n as i64).map(|k| [v[0] * k, v[1] * k]).collect();
        let travel = [(v[0] * (n as i64 - 1)) as f64, (v[1] * (n as i64 - 1)) as f64];
        let mut c = Composer::new(fw, fh, places.clone(), travel).unwrap_or_else(|e| panic!("{e}"));
        for (k, [x, y]) in places.iter().enumerate() {
            let mut f = Vec::with_capacity(fw * fh * 3);
            for r in 0..fh {
                let i = ((*y as usize + r) * dw + *x as usize) * 3;
                f.extend_from_slice(&d[i..i + fw * 3]);
            }
            c.add(k, &f);
        }
        let dir = match v {
            [0, _] => Dir::Down,
            [_, 0] => Dir::Right,
            _ => Dir::Diagonal,
        };
        (Found { first: 9, last: 9 + n - 1, dir, warn: None, travel }, c.finish())
    }

    fn base(s: &mut State) -> Option<u64> {
        let id = crate::scenes::clips(s)?;
        s.select(Some(id));
        Some(id)
    }

    pub fn ready(s: &mut State) {
        let Some(id) = base(s) else { return };
        let (f, st) = stitched([0, 28], 40);
        pn::for_scene(s, id, Phase::Ready, Some(f), Some(st));
    }

    pub fn fill(s: &mut State) {
        ready(s);
        if let Some(p) = s.pano.as_mut() {
            p.zoom = Zoom::Fill;
        }
    }

    pub fn smooth(s: &mut State) {
        ready(s);
        pn::set_blend(s, Blend::Smooth);
    }

    pub fn horizontal(s: &mut State) {
        let Some(id) = base(s) else { return };
        let (f, st) = stitched([36, 0], 50);
        pn::for_scene(s, id, Phase::Ready, Some(f), Some(st));
    }

    pub fn diagonal(s: &mut State) {
        let Some(id) = base(s) else { return };
        let (f, st) = stitched([14, 10], 40);
        pn::for_scene(s, id, Phase::Ready, Some(f), Some(st));
    }

    pub fn diagonal_uncropped(s: &mut State) {
        diagonal(s);
        pn::set_crop(s, false);
    }

    pub fn measuring(s: &mut State) {
        let Some(id) = base(s) else { return };
        pn::for_scene(s, id, Phase::Measuring(0.42), None, None);
    }

    pub fn stitching(s: &mut State) {
        let Some(id) = base(s) else { return };
        let (f, _) = stitched([0, 28], 40);
        pn::for_scene(s, id, Phase::Stitching(0.6), Some(f), None);
    }

    pub fn doubtful(s: &mut State) {
        let Some(id) = base(s) else { return };
        let (mut f, _) = stitched([0, 28], 40);
        f.warn = Some(Warn::NotSliding);
        pn::for_scene(s, id, Phase::Doubtful, Some(f), None);
    }

    pub fn failed(s: &mut State) {
        let Some(id) = base(s) else { return };
        pn::for_scene(s, id, Phase::Failed(hasami_core::panorama::NoPan::Still.message().into()), None, None);
    }
}
