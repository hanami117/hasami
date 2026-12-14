//! The timeline's right-click menu. Over a clip: edit
//! it (split here, in / out here, merge, double / halve, expand to marks, split into parts,
//! copy times, export it, delete). Over the footage: make a clip there (B, G, V, between
//! marks, the gap) and markers. Each item shows its key. Placed like the Find menu: at the
//! pointer, flipped up or left when the window has no room.

use std::rc::Rc;

use rune::{Color, Cursor, El, PointerPress, Tx, col, el, icon, row, spacer};

use crate::icons;
use crate::kit::{self, t};
use crate::state::State;
use crate::theme::{self, PAL};

/// What was right-clicked.
pub struct TlMenu {
    /// The pointer, window points.
    pub at: [f32; 2],
    /// The time under it.
    pub t: f64,
    /// The clip under it, if any (selected by the click).
    pub clip: Option<u64>,
}

type Act = Rc<dyn Fn(&mut State, &mut Tx)>;

enum Row {
    Item { key: &'static str, label: String, ic: Option<&'static rune::Icon>, keys: &'static str, act: Act, danger: bool },
    /// "Split into 2 3 4 5 parts".
    Parts,
    Sep,
}

const W: f32 = 268.0;
const ITEM_H: f32 = 30.0;
const SEP_H: f32 = 9.0;

fn item(key: &'static str, label: impl Into<String>, ic: Option<&'static rune::Icon>, keys: &'static str, f: impl Fn(&mut State, &mut Tx) + 'static) -> Row {
    Row::Item { key, label: label.into(), ic, keys, act: Rc::new(f), danger: false }
}

/// Opens the menu for a right-click at `at` (window points) over time `t`, on `clip` if any.
/// A clip outside the selection becomes the selection; one inside it keeps the others.
pub fn open(s: &mut State, at: PointerPress, t: f64, clip: Option<u64>) {
    s.find_menu = false;
    s.hide_hover();
    if let Some(id) = clip
        && !s.selected().contains(&id)
    {
        s.select(Some(id));
    }
    s.cut.menu = Some(TlMenu { at: [at.x, at.y], t, clip });
}

pub fn close(s: &mut State) -> bool {
    s.cut.menu.take().is_some()
}

/// The rows for what was clicked, built when the menu shows (so they follow the state).
fn rows(s: &State, m: &TlMenu) -> Vec<Row> {
    let t = m.t;
    let mut v = Vec::new();
    if let Some(id) = m.clip.filter(|id| s.doc.clip(*id).is_some()) {
        let n = s.selected().len();
        let c = s.doc.clip(id).cloned().unwrap_or_else(|| unreachable!());
        let inside = t > c.start + 0.05 && t < c.end - 0.05;
        if inside {
            v.push(item("ctx-split", "Split here", Some(&icons::BLADE), "S", move |s, _| {
                s.seek_exact(t);
                s.split_here();
            }));
            v.push(item("ctx-in", "In point here", None, "I", move |s, _| {
                s.seek_exact(t);
                s.mark_in();
            }));
            v.push(item("ctx-out", "Out point here", None, "O", move |s, _| {
                s.seek_exact(t);
                s.mark_out();
            }));
            v.push(Row::Sep);
        }
        v.push(item("ctx-dup", "Duplicate", Some(&icons::COPY), "Ctrl D", |s, _| s.duplicate_selected()));
        let fps = s.fps_now();
        let touching = hasami_core::cutops::touching(&s.doc, id, if fps > 0.0 { 1.0 / fps } else { 0.04 }).len();
        if n > 1 || touching > 1 {
            let k = if n > 1 { n } else { touching };
            v.push(item("ctx-merge", format!("Merge {k} clips"), Some(&icons::LAYERS), "", |s, _| s.merge_selected()));
        }
        v.push(item("ctx-double", "Double the length", None, "", |s, _| s.scale_selected(2.0)));
        v.push(item("ctx-halve", "Halve the length", None, "", |s, _| s.scale_selected(0.5)));
        let marks = s.cur_source().is_some_and(|x| !x.markers.is_empty() || !x.scenes.is_empty());
        v.push(item("ctx-expand", if marks { "Grow to the next marks" } else { "Grow to the whole video" }, Some(&icons::TARGET), "", |s, _| s.expand_selected_to_marks()));
        if n == 1 {
            v.push(Row::Parts);
            let len = s.x.settings.clip_len();
            if c.len() > len + 0.05 {
                v.push(item("ctx-every", format!("Split every {} s", kit::secs_plain(len)), None, "", |s, _| s.split_selected_every()));
            }
        }
        v.push(Row::Sep);
        v.push(item("ctx-copy", if n > 1 { format!("Copy {n} clips' times") } else { "Copy the times".into() }, Some(&icons::CLIPBOARD), "", |s, tx| s.copy_times(tx)));
        v.push(item("ctx-loop", if s.loop_clip { "Stop looping" } else { "Loop this clip" }, Some(&icons::LOOP), "P", |s, _| s.toggle_loop()));
        v.push(item("ctx-zoom", "Zoom to the clip", Some(&icons::ZOOM_IN), "⇧ \\", |s, _| s.fit_clip()));
        if n <= 1 {
            let target = crate::review::preset_name(s, crate::export::preset_of(s, &c));
            v.push(item("ctx-export", if target.is_empty() { "Export this clip".to_string() } else { format!("Export this clip · {target}") }, Some(&icons::BOLT), "", move |s, _| s.export_clip(id)));
        }
        // "Export with…": the preset list in the menu's place, a pick exports at once (once).
        let at = m.at;
        v.push(item("ctx-export-with", if n > 1 { format!("Export {n} clips with…") } else { "Export with…".into() }, Some(&icons::DOWNLOAD), "", move |s, _| {
            let ids = s.selected();
            s.open_preset_menu(ids, crate::review::Anchor::Point(at), true);
        }));
        v.push(item("ctx-preset", if n > 1 { format!("Preset for {n} clips…") } else { "Preset…".into() }, Some(&icons::TARGET), "", move |s, _| {
            let ids = s.selected();
            s.open_preset_menu(ids, crate::review::Anchor::Point(at), false);
        }));
        if n == 1 {
            v.push(item("ctx-panorama", "Make panorama…", Some(&icons::PANORAMA), "", move |s, _| crate::panorama::open(s, id)));
        }
        // A soundtrack under this clip (the clicked one, whatever else is selected).
        let has_st = c.soundtrack.is_some();
        v.push(item("ctx-soundtrack", if has_st { "Change soundtrack…" } else { "Add soundtrack…" }, Some(&icons::MUSIC), "", move |s, tx| {
            s.select(Some(id));
            crate::soundtrack::pick(s, tx, crate::soundtrack::Scope::Clip(id));
        }));
        if has_st {
            v.push(item("ctx-soundtrack-off", "Remove soundtrack", None, "", move |s, _| crate::soundtrack::remove(s, crate::soundtrack::Scope::Clip(id))));
        }
        v.push(Row::Sep);
        v.push(Row::Item { key: "ctx-delete", label: if n > 1 { format!("Delete {n} clips") } else { "Delete".into() }, ic: Some(&icons::TRASH), keys: "Del", act: Rc::new(|s, _| s.delete_selected()), danger: true });
        return v;
    }
    let len = kit::secs_plain(s.x.settings.clip_len());
    v.push(item("ctx-clip", format!("Clip here · {len} s"), Some(&icons::PLUS), "B", move |s, _| s.clip_at_time(t)));
    v.push(item("ctx-scene", "Clip this scene", Some(&icons::FILM), "G", move |s, _| {
        s.seek_exact(t);
        crate::analysis::clip_this_scene(s);
    }));
    match s.pending_in {
        Some(_) => v.push(item("ctx-range", "End the range here", None, "V", move |s, _| {
            s.seek_exact(t);
            s.mark_range();
        })),
        None => v.push(item("ctx-range", "Start a range here", None, "V", move |s, _| {
            s.seek_exact(t);
            s.mark_range();
        })),
    }
    if s.cur_source().is_some_and(|x| !x.markers.is_empty() || !x.scenes.is_empty()) {
        v.push(item("ctx-marks", "Clip between the marks", Some(&icons::TARGET), "", move |s, _| s.clip_between_marks(t)));
    }
    let clips = s.cur.map_or(0, |c| s.doc.clip_count(c));
    if clips > 0 && s.cur.and_then(|c| hasami_core::cutops::gap_at(&s.doc, c, t, s.dur())).is_some() {
        v.push(item("ctx-gap", "Clip this gap", None, "", move |s, _| s.clip_gap_at(t)));
    }
    if clips == 0 {
        v.push(item("ctx-whole", "Clip the whole video", Some(&icons::CLAW), "W", |s, _| s.clip_whole()));
    }
    v.push(Row::Sep);
    let near = s.cur_source().is_some_and(|x| x.markers.iter().any(|m| (m - t).abs() <= 0.25));
    v.push(item("ctx-marker", if near { "Remove the marker" } else { "Add a marker here" }, Some(&icons::MARKER), "M", move |s, _| {
        s.seek_exact(t);
        crate::analysis::toggle_marker(s);
    }));
    v.push(item("ctx-frame", "Save this frame (PNG)", Some(&icons::SAVE), "", move |s, _| {
        s.seek_exact(t);
        s.save_frame();
    }));
    v.push(item("ctx-paste", "Paste clip times", Some(&icons::CLIPBOARD), "Ctrl V", |_, tx| {
        tx.read_clipboard(|s: &mut State, c: &rune::ClipboardContent, tx: &mut Tx| {
            tx.instant();
            if !s.paste_times(c.text()) {
                s.toast(crate::state::ToastKind::Info, "No times on the clipboard", "Copy times like 1:23-1:45, one per line.");
            }
        });
    }));
    if clips >= 2 {
        v.push(item("ctx-fill", "Fill the gaps between clips", Some(&icons::STACK), "", |s, _| s.fill_gaps()));
    }
    v
}

fn keys_cap(keys: &str) -> El {
    let mut r = row().gap(3.0).items_center();
    for k in keys.split(' ').filter(|k| !k.is_empty()) {
        r = r.child(kit::kbd(k));
    }
    r
}

fn parts_row() -> El {
    let mut chips = row().gap(4.0).items_center();
    for n in 2..=5usize {
        chips = chips.child(
            el().key(format!("ctx-parts-{n}"))
                .role("menuitem")
                .label(format!("Split into {n} parts"))
                .size(24.0, 22.0)
                .center()
                .radius(5.0)
                .fill(PAL.field)
                .border(1.0, PAL.border)
                .hover(PAL.hover)
                .cursor(Cursor::Pointer)
                .on_press_tx(move |s: &mut State, tx: &mut Tx| {
                    tx.instant();
                    s.cut.menu = None;
                    s.split_selected_parts(n);
                })
                .child(t(n.to_string(), theme::TIME_TINY, PAL.text)),
        );
    }
    row()
        .key("ctx-parts")
        .w_full()
        .h(ITEM_H)
        .px(9.0)
        .gap(9.0)
        .items_center()
        .child(icon(&icons::BLADE, 15.0).color(PAL.text_2))
        .child(t("Split into", theme::LABEL, PAL.text))
        .child(spacer())
        .child(chips.child(t("parts", theme::CAPTION, PAL.text_3).ml(2.0)))
}

/// The menu over everything, or nothing when closed. A press outside closes it; so does a
/// second right-click.
pub fn overlay(s: &State) -> Option<El> {
    let m = s.cut.menu.as_ref()?;
    let rows = rows(s, m);
    let h = rows.iter().map(|r| if matches!(r, Row::Sep) { SEP_H } else { ITEM_H }).sum::<f32>() + 10.0;
    let win = rune::memo::layout("root").map_or([1360.0, 860.0], |r| [r[2], r[3]]);
    // At the pointer; to its left or above it when the window has no room.
    let x = if m.at[0] + W + 8.0 <= win[0] { m.at[0] } else { (m.at[0] - W).max(4.0) };
    let y = if m.at[1] + h + 8.0 <= win[1] { m.at[1] } else { (m.at[1] - h).max(4.0) };
    let mut list = col().key("tl-menu").role("menu").w(W).padding(5.0).gap(0.0).radius(10.0).fill(PAL.raised).border(1.0, PAL.border_strong).shadow(8.0, 24.0, Color::BLACK.alpha(0.5));
    for r in rows {
        list = list.child(match r {
            Row::Sep => el().w_full().h(SEP_H).center_y().child(el().w_full().h(1.0).fill(PAL.border)),
            Row::Parts => parts_row(),
            Row::Item { key, label, ic, keys, act, danger } => {
                let fg = if danger { PAL.danger } else { PAL.text };
                let mut e = row()
                    .key(key)
                    .role("menuitem")
                    .label(label.clone())
                    .w_full()
                    .h(ITEM_H)
                    .px(9.0)
                    .gap(9.0)
                    .items_center()
                    .radius(6.0)
                    .hover(if danger { PAL.danger.alpha(0.14) } else { PAL.hover })
                    .cursor(Cursor::Pointer)
                    .on_press_tx(move |s: &mut State, tx: &mut Tx| {
                        let act = act.clone();
                        kit::act(s, tx, move |s, tx| {
                            s.cut.menu = None;
                            act(s, tx);
                        })
                    });
                e = e.child(match ic {
                    Some(ic) => icon(ic, 15.0).color(if danger { PAL.danger } else { PAL.text_2 }),
                    None => el().w(15.0),
                });
                e.child(t(label, theme::LABEL, fg).truncate().shrink().min_w(0.0)).child(spacer()).child(keys_cap(keys))
            }
        });
    }
    let away = |s: &mut State, tx: &mut Tx| {
        tx.instant();
        s.cut.menu = None;
    };
    let catcher = el().key("tl-menu-away").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).on_press_tx(away).on_secondary_press(move |s: &mut State, _p, tx: &mut Tx| away(s, tx));
    Some(el().key("tl-menu-layer").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).child(catcher).child(list.absolute(x, y)))
}
