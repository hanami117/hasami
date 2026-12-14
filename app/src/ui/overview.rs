//! The Library overview: every source as a grid of posters, for work on many
//! files (picking, Convert whole, finding one). It shows by itself while no source is open,
//! and on demand (`Ctrl+L`, the column's grid button); Esc or a picked source goes back to the
//! workspace. Not a step: the open source stays loaded behind it.

use std::rc::Rc;

use hasami_core::project::Source;
use rune::{Color, Cursor, Drag, El, GrowthSpec, SurfaceFit, Tx, col, el, icon, row, spacer};

use crate::icons;
use crate::kit::{self, t};
use crate::state::State;
use crate::theme::{self, PAL};
use crate::ui::rail;

/// A card's least width: the posters are made at 208 × 116, so cards stay near that.
const CARD_MIN: f32 = 208.0;
const GAP: f32 = 12.0;
/// The grid's padding inside its panel.
const PAD: f32 = 16.0;
/// Under the poster: name and the facts line.
const TEXT_H: f32 = 52.0;

/// How many cards a row holds, and how wide each is, in a grid `inner` points wide.
pub fn columns(inner: f32) -> (usize, f32) {
    let n = (((inner + GAP) / (CARD_MIN + GAP)).floor() as usize).clamp(1, 8);
    let w = ((inner - GAP * (n as f32 - 1.0)) / n as f32).max(120.0);
    (n, w)
}

/// One row of the overview's list (virtual): a link card, or a row of source cards.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
enum Row {
    Link(u64),
    Cards(Vec<u64>),
}

impl Row {
    fn key(&self) -> String {
        match self {
            Row::Link(id) => format!("ov-dl-{id}"),
            Row::Cards(ids) => format!("ov-row-{}", ids.first().copied().unwrap_or_default()),
        }
    }
}

fn rows(s: &State, per: usize) -> Vec<Row> {
    let mut v: Vec<Row> = s.dl.cards.iter().map(|c| Row::Link(c.id)).collect();
    let ids: Vec<u64> = s.doc.sources.iter().map(|x| x.id).collect();
    v.extend(ids.chunks(per.max(1)).map(|c| Row::Cards(c.to_vec())));
    v
}

fn card(s: &State, src: &Source, w: f32, rects: &Rc<Vec<(u64, [f32; 4])>>) -> El {
    let id = src.id;
    let cur = s.cur == Some(id);
    let sel = !s.picked.is_empty() && s.is_picked(id);
    let ph = (w * 9.0 / 16.0).round();
    let mut poster = el().w_full().h(ph).radius(8.0).clip_rounded(8.0).fill(PAL.raised);
    poster = match s.media.get(&id).and_then(|m| m.picture(src.duration())) {
        Some(p) => poster.pixels_fit(p, SurfaceFit::Fill),
        None => poster.center().child(icon(&icons::FILM, 22.0).color(PAL.text_3.alpha(0.6))),
    };
    if let Some(i) = &src.info {
        poster = poster.child(el().pin(None, None, Some(6.0), Some(6.0)).h(17.0).px(5.0).center().radius(5.0).fill(Color::BLACK.alpha(0.72)).child(t(kit::tc_short(i.duration), theme::TIME_TINY, PAL.text)));
    }
    if s.select_mode || !s.picked.is_empty() {
        poster = poster.child(el().absolute(6.0, 6.0).radius(6.0).fill(Color::BLACK.alpha(0.45)).child(rail::tick(s, src)));
    }
    let n = s.doc.clip_count(id);
    if n > 0 {
        poster = poster.child(el().pin(None, Some(6.0), Some(6.0), None).child(rail::clip_chip(n, sel).fill(Color::BLACK.alpha(0.72))));
    }
    let (meta, _) = rail::source_meta(s, src);
    let mut line = row().w_full().gap(6.0).items_center().child(meta.truncate().shrink().min_w(0.0)).child(spacer());
    if let Some(b) = rail::badges(s, src) {
        line = line.child(b);
    }
    let rects = rects.clone();
    let mut c = col()
        .key(format!("ov-{id}"))
        .role("button")
        .label(src.name())
        .help(format!("{}\n{}", src.name(), kit::home_short(&src.path)))
        .w(w)
        .padding(6.0)
        .gap(6.0)
        .radius(12.0)
        .hover(PAL.hover)
        .cursor(Cursor::Pointer)
        .on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| rail::card_drag(s, d, tx, id, &rects))
        .child(poster)
        .child(col().w_full().px(2.0).gap(3.0).child(t(src.name(), theme::LABEL, PAL.text).truncate()).child(line));
    if cur {
        c = c.fill(Color::WHITE.alpha(0.06));
    }
    if sel {
        c = c.border(if cur { 1.5 } else { 1.0 }, PAL.accent.alpha(if cur { 0.7 } else { 0.45 }));
    } else if cur {
        c = c.border(1.0, PAL.border_strong);
    }
    c
}

fn row_el(s: &State, r: &Row, w: f32, per: usize, rects: &Rc<Vec<(u64, [f32; 4])>>) -> El {
    match r {
        Row::Link(id) => match s.dl.cards.iter().find(|c| c.id == *id) {
            Some(c) => col().w_full().pb(8.0).child(crate::download::card_view(c, true)),
            None => el(),
        },
        Row::Cards(ids) => {
            let mut r = row().w_full().gap(GAP).pb(GAP).items_start();
            for id in ids {
                if let Some(src) = s.doc.source(*id) {
                    r = r.child(card(s, src, w, rects));
                }
            }
            // The last row keeps the cards' width.
            for _ in ids.len()..per {
                r = r.child(el().w(w));
            }
            r
        }
    }
}

/// The overview, over the whole body. `root_w` sizes the grid without a measured width, so the
/// first frame is right.
pub fn overview(s: &State, root_w: f32) -> El {
    let inner = root_w - 2.0 * crate::ui::GUTTER - 2.0 * PAD;
    let (per, w) = columns(inner);
    let row_h = (w * 9.0 / 16.0).round() + TEXT_H + 12.0 + GAP;
    let all = Rc::new(rows(s, per));
    let rects = rail::card_rects(s, "ov-");
    let (keys, build, seen) = (all.clone(), all.clone(), all.clone());
    let list = col()
        .key("ov-list")
        .growth(GrowthSpec::default())
        .virtual_rows(
            all.len(),
            row_h,
            move |_: &State, i| keys.get(i).map_or_else(|| format!("gone-{i}"), Row::key).into(),
            move |s: &State, i| match build.get(i) {
                Some(r) => row_el(s, r, w, per, &rects),
                None => el(),
            },
        )
        .virtual_rows_version(all.as_slice())
        // Only the cards on screen get probed and a poster.
        .on_visible_rows(move |s: &mut State, range: std::ops::Range<usize>| {
            let ids: Vec<u64> = seen.get(range).unwrap_or_default().iter().flat_map(|r| if let Row::Cards(ids) = r { ids.clone() } else { Vec::new() }).collect();
            crate::work::want(s, &ids)
        });
    let n = s.doc.sources.len();
    let narrow = root_w < 1100.0;
    let mut head = row()
        .w_full()
        .px(PAD)
        .pt(14.0)
        .pb(10.0)
        .gap(10.0)
        .items_center()
        .child(el().size(30.0, 30.0).radius(9.0).center().fill(PAL.accent_soft).child(icon(&icons::GRID, 16.0).color(PAL.accent_hi)))
        .child(t("Library", theme::TITLE, PAL.text))
        .child(t(format!("{n} video{}", if n == 1 { "" } else { "s" }), theme::BODY, PAL.text_3))
        .child(spacer());
    if !narrow {
        head = head.child(col().w(300.0).child(crate::download::link_field(s)));
    }
    head = head
        .child(kit::ghost_btn("ov-folder", Some(&icons::FOLDER), "Folder…", |s, tx| s.open_folder_dialog(tx)).help(kit::keys("Every video in a folder (Ctrl+Shift+O)")))
        .child(kit::ghost_btn("ov-open", Some(&icons::PLUS), "Choose videos…", |s, tx| s.open_dialog(tx)).help(kit::keys("Add video files (Ctrl+O)")));
    if s.cur_source().is_some() {
        head = head.child(kit::primary("ov-back", Some(&icons::CHEVRON_LEFT), "Back to the video", None).h(34.0).help("Back to the open video (Esc)").on_press_tx(|s: &mut State, tx: &mut Tx| kit::act(s, tx, |s, _| s.close_overview())));
    }
    let mut panel = kit::panel("overview").w_full().h_full().child(head);
    // Files dragged over the window land here.
    if s.drop_hover {
        panel = panel.border(1.5, PAL.accent).fill(PAL.surface.mix(PAL.accent, 0.015));
    }
    if narrow {
        panel = panel.child(col().w_full().px(PAD).pb(8.0).child(crate::download::link_field(s)));
    }
    if n == 0 {
        // Links only so far: their cards, and the way to add files.
        panel = panel.child(
            col()
                .w_full()
                .px(PAD)
                .pb(6.0)
                .child(t(if crate::download::has_cards(s) { "Your links are below. Drop a video here to start cutting." } else { "Drop videos here, or choose them." }, theme::BODY, PAL.text_2)),
        );
    } else {
        panel = panel.child(el().w_full().px(PAD - 10.0).child(rail::sources_head(s)));
    }
    panel.child(col().w_full().grow(1.0).min_h(0.0).px(PAD).child(col().key("ov-scroll").scroll(rune::ScrollSpec { stick_bottom: false }).grow(1.0).child(list)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_stay_near_their_poster_size() {
        // 1360 wide: six cards of about 208.
        let (n, w) = columns(1360.0 - 16.0 - 32.0);
        assert_eq!(n, 6);
        assert!((200.0..240.0).contains(&w), "{w}");
        // A narrow window still gets cards, never fewer than one.
        assert_eq!(columns(300.0).0, 1);
        assert_eq!(columns(5000.0).0, 8);
    }
}
