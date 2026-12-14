//! The first-run tip over the window: a small note with an arrow to the control it explains.
//! Built only when one is due (`tips::due`); the placement keeps it off the timeline lanes, the
//! preview's transport and the toast column (`tips::place`).

use rune::{el, row, spacer, text};

use crate::kit::{self, t};
use crate::state::State;
use crate::theme::{self, PAL};
use crate::tips::{self, Side};

/// The tip that is due, placed, or nothing. Also remembers what it drew for Got it and Esc.
pub fn overlay(s: &State) -> Option<Vec<rune::El>> {
    s.tip_drawn.set(None);
    let tip = tips::due(s)?;
    let anchor = tip.anchors.iter().find_map(|k| rune::memo::layout(k))?;
    let win = rune::memo::layout("root")?;
    let mut keep: Vec<[f32; 4]> = Vec::new();
    // The timeline's lanes: its panel under the 44-point toolbar.
    if let Some(p) = rune::memo::layout("tl-panel") {
        keep.push([p[0], p[1] + 44.0, p[2], (p[3] - 44.0).max(0.0)]);
    }
    if let Some(t) = rune::memo::layout("transport") {
        keep.push(t);
    }
    keep.push([win[0] + win[2] - tips::TOAST_W, win[1] + tips::TOAST_TOP, tips::TOAST_W, tips::TOAST_H]);
    let placed = tips::place(anchor, tips::SIZE, win, &keep, tip.sides)?;
    s.tip_drawn.set(Some(tip.id));
    let [w, h] = tips::SIZE;
    let [x, y] = placed.pos;
    // The arrow: a square turned 45°, on the tip's edge nearest the control; the body covers
    // its inner half.
    let (cx, cy) = match placed.side {
        Side::Above => (placed.arrow, h),
        Side::Below => (placed.arrow, 0.0),
        Side::Left => (w, placed.arrow),
        Side::Right => (0.0, placed.arrow),
    };
    let arrow = el().key("tip-arrow").absolute(cx - 6.0, cy - 6.0).size(12.0, 12.0).rotate(std::f32::consts::FRAC_PI_4).fill(PAL.raised).border(1.0, PAL.accent.alpha(0.7));
    let body = rune::col()
        .key("tip-body")
        .absolute(0.0, 0.0)
        .size(w, h)
        .px(14.0)
        .py(12.0)
        .gap(8.0)
        .radius(12.0)
        .fill(PAL.raised)
        .border(1.0, PAL.accent.alpha(0.7))
        .shadow(8.0, 28.0, rune::Color::BLACK.alpha(0.55))
        .child(el().w_full().h(36.0).child(text(crate::kit::keys(tip.text)).font(theme::BODY.lh(18.0)).color(PAL.text).wrap().w_full().max_lines(2)))
        .child(
            row()
                .w_full()
                .gap(6.0)
                .items_center()
                .child(t(format!("{} of {}", tips::TIPS.iter().position(|x| x.id == tip.id).map_or(1, |i| i + 1), tips::TIPS.len()), theme::CAPTION, PAL.text_3))
                .child(spacer())
                .child(kit::ghost_btn("tip-hide", None, "Hide tips", |s, _| tips::hide(s)).h(28.0).help("No more tips. Settings brings them back"))
                .child(kit::primary("tip-ok", None, "Got it", None).h(28.0).px(12.0).help("Got it (Esc)").on_press_tx(|s: &mut State, tx: &mut rune::Tx| kit::act(s, tx, |s, _| tips::got_it(s)))),
        );
    let tip_el = el().key("tip").absolute(x, y).size(w, h).transition(kit::rise()).child(arrow).child(body);
    if !tip.ring {
        return Some(vec![tip_el]);
    }
    // An outline round the control (it takes no presses), so the tip's arrow can sit off to
    // one side.
    let ring = el().key("tip-ring").absolute(anchor[0] - 3.0, anchor[1] - 3.0).size(anchor[2] + 6.0, anchor[3] + 6.0).radius(11.0).border(2.0, PAL.accent.alpha(0.85)).transition(kit::rise());
    Some(vec![ring, tip_el])
}
