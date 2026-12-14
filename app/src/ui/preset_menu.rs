//! The preset menu: every target by group, the default first. A dropdown on
//! a review row, the review's toolbar and the inspector's Preset row; "Export with…" on a
//! right-click (then a pick exports at once). Placed under its control or at the pointer,
//! flipped up or left when the window has no room, scrolled when it is taller than the window.

use rune::{Color, Cursor, El, ScrollSpec, Tx, col, el, icon, row, spacer};

use crate::icons;
use crate::kit::{self, t};
use crate::review::Anchor;
use crate::state::State;
use crate::theme::{self, PAL};

const W: f32 = 300.0;
const ITEM_H: f32 = 30.0;
const HEAD_H: f32 = 24.0;

/// The preset the clips share, if they all have the same (`None` inside: the default).
fn shared(s: &State, clips: &[u64]) -> Option<Option<String>> {
    let mut it = clips.iter().filter_map(|id| s.doc.clip(*id)).map(|c| c.target.clone());
    let first = it.next()?;
    it.all(|x| x == first).then_some(first)
}

fn item(key: String, badge: El, name: String, note: String, on: bool, pick: Option<String>) -> El {
    row()
        .key(key)
        .role("menuitem")
        .label(name.clone())
        .w_full()
        .h(ITEM_H)
        .px(8.0)
        .gap(9.0)
        .items_center()
        .radius(6.0)
        .hover(PAL.hover)
        .cursor(Cursor::Pointer)
        .fill(if on { PAL.accent.alpha(0.10) } else { Color::TRANSPARENT })
        .on_press_tx(move |s: &mut State, tx: &mut Tx| {
            let pick = pick.clone();
            kit::act(s, tx, move |s, _| s.pick_preset(pick))
        })
        .child(badge)
        .child(t(name, theme::LABEL, PAL.text).truncate().shrink().min_w(0.0))
        .child(t(note, theme::CAPTION, PAL.text_3).truncate().shrink().min_w(0.0))
        .child(spacer())
        .child(if on { icon(&icons::CHECK, 14.0).color(PAL.accent_hi) } else { el() })
}

/// The menu over everything, or nothing when closed. A press outside closes it.
pub fn overlay(s: &State) -> Option<El> {
    let m = s.rv.menu.as_ref()?;
    let now = shared(s, &m.clips);
    let default = s.x.targets.iter().find(|t| t.id == s.doc.target);
    let n = m.clips.len();
    let title = match (m.export_now, n) {
        (true, 1) => "Export this clip with…".to_string(),
        (true, n) => format!("Export {n} clips with…"),
        (false, 1) => "Preset for this clip".to_string(),
        (false, n) => format!("Preset for {n} clips"),
    };
    let mut list = col().w_full().gap(0.0);
    let mut h = HEAD_H + 10.0;
    if !m.export_now {
        let name = default.map_or_else(String::new, |t| t.name.clone());
        let badge = el().size(20.0, 20.0).radius(6.0).center().border(1.0, PAL.border_strong).child(icon(&icons::TARGET, 12.0).color(PAL.text_2));
        list = list.child(item("pm-default".into(), badge, "Same as export".into(), name, now == Some(None), None));
        h += ITEM_H;
    }
    for (gid, gname) in hasami_core::targets::GROUPS {
        let in_group: Vec<_> = s.x.targets.iter().filter(|t| t.group == gid).collect();
        if in_group.is_empty() {
            continue;
        }
        list = list.child(row().w_full().h(HEAD_H).px(8.0).items_end().pb(4.0).child(kit::overline(gname)));
        h += HEAD_H;
        for tg in in_group {
            let on = now.as_ref().is_some_and(|x| x.as_deref() == Some(tg.id.as_str()));
            let note = if tg.id == s.doc.target { format!("{} · default", tg.variant) } else { tg.variant.clone() };
            list = list.child(item(format!("pm-{}", tg.id), crate::ui::export::badge_sized(tg, 20.0), tg.name.clone(), note, on, Some(tg.id.clone())));
            h += ITEM_H;
        }
    }
    let win = rune::memo::layout("root").map_or([1360.0, 860.0], |r| [r[2], r[3]]);
    let max_h = (win[1] - 16.0).max(200.0);
    let shown_h = h.min(max_h);
    let (x, y) = match &m.at {
        Anchor::Point([px, py]) => {
            let x = if px + W + 8.0 <= win[0] { *px } else { (px - W).max(8.0) };
            let y = if py + shown_h + 8.0 <= win[1] { *py } else { (py - shown_h).max(8.0) };
            (x, y)
        }
        Anchor::Below(key) => {
            let r = rune::memo::window_layout(key).unwrap_or([win[0] / 2.0, win[1] / 3.0, 0.0, 0.0]);
            // Right-aligned with the control when it is near the right edge.
            let x = (r[0] + r[2] - W).max(8.0).min(r[0]).min(win[0] - W - 8.0).max(8.0);
            let below = r[1] + r[3] + 4.0;
            let y = if below + shown_h + 8.0 <= win[1] { below } else if r[1] - shown_h - 4.0 >= 8.0 { r[1] - shown_h - 4.0 } else { (win[1] - shown_h - 8.0).max(8.0) };
            (x, y)
        }
    };
    let head = row().w_full().h(HEAD_H).px(8.0).items_center().child(t(title, theme::CAPTION, PAL.text_2));
    let body = if h > max_h {
        col().w_full().grow(1.0).min_h(0.0).child(col().key("pm-scroll").scroll(ScrollSpec { stick_bottom: false }).grow(1.0).child(list))
    } else {
        list
    };
    let menu = col()
        .key("preset-menu")
        .role("menu")
        .w(W)
        .h(shown_h)
        .padding(5.0)
        .radius(10.0)
        .fill(PAL.raised)
        .border(1.0, PAL.border_strong)
        .shadow(8.0, 24.0, Color::BLACK.alpha(0.5))
        .child(head)
        .child(body);
    let away = |s: &mut State, tx: &mut Tx| {
        tx.instant();
        s.rv.menu = None;
    };
    let catcher = el().key("pm-away").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).on_press_tx(away).on_secondary_press(move |s: &mut State, _p, tx: &mut Tx| away(s, tx));
    Some(el().key("pm-layer").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).child(catcher).child(menu.absolute(x, y)))
}
