//! The Sources column, left of the workspace: the link field, link cards, sources and the clips
//! of every source. It folds to a strip of posters (`Ctrl+B`). The Library
//! overview (`ui/overview.rs`) shares its cards' picking.

use hasami_core::probe::size_label;
use hasami_core::project::Source;
use std::rc::Rc;

use rune::{Color, Cursor, Drag, El, GrowthSpec, Phase, Pixels, ScrollSpec, SurfaceFit, Tx, col, el, icon, row, spacer};

use crate::icons;
use crate::kit::{self, t};
use crate::state::State;
use crate::theme::{self, PAL};

pub fn thumb(p: Option<&Pixels>, w: f32, h: f32, badge: Option<&str>) -> El {
    let mut e = el().size(w, h).radius(6.0).fill(PAL.raised).border(1.0, Color::WHITE.alpha(0.06));
    if let Some(p) = p {
        e = e.pixels_fit(p, SurfaceFit::Fill);
    } else {
        e = e.center().child(icon(&icons::FILM, 16.0).color(PAL.text_3.alpha(0.6)));
    }
    if let Some(b) = badge.filter(|b| !b.is_empty()) {
        e = e.child(el().pin(None, None, Some(4.0), Some(4.0)).h(15.0).px(4.0).center().radius(4.0).fill(Color::BLACK.alpha(0.7)).child(t(b, theme::TIME_TINY, PAL.text)));
    }
    e
}

/// A small icon button inside a card or a group header.
fn mini(key: String, ic: &'static rune::Icon, help: &str, f: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    kit::icon_button("mini", ic, 24.0, PAL.text_3).key(key).label(help.to_string()).help(help.to_string()).on_press_tx(move |s: &mut State, tx: &mut Tx| kit::act(s, tx, |s, tx| f(s, tx)))
}

/// The source card under a window-space point, from last frame's card rectangles: the one
/// holding it, else the one at its height (the column), else the first or last.
pub(crate) fn card_at(rects: &[(u64, [f32; 4])], x: f32, y: f32) -> Option<u64> {
    let first = rects.first()?;
    let last = rects.last()?;
    if let Some((id, _)) = rects.iter().find(|(_, r)| x >= r[0] && x <= r[0] + r[2] && y >= r[1] && y <= r[1] + r[3]) {
        return Some(*id);
    }
    if y < first.1[1] {
        return Some(first.0);
    }
    if y > last.1[1] + last.1[3] {
        return Some(last.0);
    }
    rects.iter().find(|(_, r)| y >= r[1] - 1.0 && y <= r[1] + r[3] + 1.0).map(|(id, _)| *id)
}

/// Last frame's window rectangles of the source cards keyed `{prefix}{id}`, only while a press
/// is down (so scrolling never rebuilds the view for them).
pub(crate) fn card_rects(s: &State, prefix: &str) -> Rc<Vec<(u64, [f32; 4])>> {
    Rc::new(if s.pick_drag.is_some() { s.doc.sources.iter().filter_map(|x| Some((x.id, rune::memo::window_layout(&format!("{prefix}{}", x.id))?))).collect() } else { Vec::new() })
}

/// A press on a card: alone it shows the source, with Ctrl it is added or taken out, with
/// Shift the run up to it is picked; a drag across cards picks the cards it passes.
pub(crate) fn card_drag(s: &mut State, d: &mut Drag, tx: &mut Tx, id: u64, rects: &Rc<Vec<(u64, [f32; 4])>>) {
    tx.instant();
    let mods = tx.mods();
    match d.phase {
        Phase::Down => {
            s.pick_drag = Some(id);
            d.data = 0.0;
            if mods.cmd || mods.ctrl || mods.shift {
                d.data = 1.0;
                s.pick_source(id, mods.cmd || mods.ctrl, mods.shift);
            }
        }
        Phase::Move => {
            if d.data == 1.0 || (d.dy.abs() < 6.0 && d.dx.abs() < 6.0) {
                return;
            }
            d.data = 2.0;
            let Some(me) = rects.iter().find(|(r, _)| *r == id).map(|(_, r)| *r) else { return };
            if let Some(over) = card_at(rects, me[0] + d.x, me[1] + d.y) {
                s.pick_run(id, over);
            }
        }
        Phase::Up => {
            s.pick_drag = None;
            if d.data == 0.0 && !d.cancelled() {
                if s.select_mode {
                    // Select mode: a plain click ticks or unticks the card.
                    s.pick_source(id, true, false);
                } else {
                    // One click opens it in the centre (and leaves the overview).
                    s.picked.clear();
                    s.open_source(id);
                }
            }
        }
    }
}

/// The small marks of what is known about a source: from a link, analysed (scene cuts, loud
/// parts, black bars, markers), or being analysed now. Each says what it is in its tooltip.
pub(crate) fn badges(s: &State, src: &Source) -> Option<El> {
    let m = s.media.get(&src.id);
    let mut marks: Vec<(&'static rune::Icon, String, bool)> = Vec::new();
    if m.is_some_and(|m| m.scan.is_some() || m.bar_scan.is_some()) {
        marks.push((&icons::SPARKLE, "Analysing…".into(), true));
    }
    if src.url.is_some() {
        marks.push((&icons::LINK, "Downloaded from a link".into(), false));
    }
    if !src.scenes.is_empty() {
        marks.push((&icons::BLADE, format!("{} scene cuts found", src.scenes.len()), false));
    }
    if m.is_some_and(|m| !m.loud.is_empty()) {
        marks.push((&icons::VOLUME, "Loud parts found".into(), false));
    }
    if m.and_then(|m| m.bars.as_ref()).is_some_and(|b| b.rect.is_some()) {
        marks.push((&icons::BARS, "Black bars found".into(), false));
    }
    if !src.markers.is_empty() {
        marks.push((&icons::MARKER, format!("{} marker{}", src.markers.len(), if src.markers.len() == 1 { "" } else { "s" }), false));
    }
    if marks.is_empty() {
        return None;
    }
    let mut r = row().gap(3.0).items_center();
    for (i, (ic, help, hot)) in marks.into_iter().enumerate() {
        r = r.child(el().key(format!("badge-{i}")).size(16.0, 16.0).center().help(help.clone()).label(help).child(icon(ic, 11.0).color(if hot { PAL.accent_hi } else { PAL.text_3 })));
    }
    Some(r)
}

/// The clips taken from a source, as a small chip.
pub(crate) fn clip_chip(n: usize, on: bool) -> El {
    row()
        .h(20.0)
        .px(6.0)
        .gap(4.0)
        .items_center()
        .radius(6.0)
        .fill(if on { PAL.accent_soft } else { Color::WHITE.alpha(0.06) })
        .help(format!("{n} clip{}", if n == 1 { "" } else { "s" }))
        .child(icon(&icons::CLAW, 11.0).color(if on { PAL.accent_hi } else { PAL.text_2 }))
        .child(t(n.to_string(), theme::TIME_TINY, if on { PAL.accent_hi } else { PAL.text_2 }))
}

/// The clip count with a chevron: a press shows the source's clips under it, or folds them
/// (the open source's always show).
fn clip_toggle(s: &State, id: u64, n: usize, sel: bool) -> El {
    let open = s.shows_clips_of(id);
    let fixed = s.cur == Some(id) || s.x.settings.all_clips;
    let help = if fixed { format!("{n} clip{} below", if n == 1 { "" } else { "s" }) } else if open { "Fold its clips".to_string() } else { format!("Show its {n} clip{}", if n == 1 { "" } else { "s" }) };
    let mut r = row().key(format!("chev-{id}")).role("button").label(help.clone()).help(help).gap(2.0).items_center().radius(7.0).child(clip_chip(n, sel)).child(icon(if open { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT }, 12.0).color(if fixed { PAL.text_3.alpha(0.5) } else { PAL.text_2 }));
    if !fixed {
        r = r.hover(PAL.hover).cursor(Cursor::Pointer).on_press_tx(move |s: &mut State, tx: &mut Tx| {
            tx.instant();
            s.toggle_unfolded(id);
        });
    }
    r
}

/// The line under a source's name: its size and codec, "Reading…", or what went wrong.
pub(crate) fn source_meta(s: &State, src: &Source) -> (El, bool) {
    let media = s.media.get(&src.id);
    let missing = media.and_then(|m| m.error.as_deref()) == Some("File missing");
    let meta = match (&src.info, media.and_then(|m| m.error.clone())) {
        (_, Some(e)) => t(if missing { "Missing: moved or deleted".to_string() } else { e }, theme::CAPTION, PAL.danger),
        (Some(i), _) => {
            let mut parts = vec![i.res_label(), i.vcodec_label(), size_label(i.size_bytes)];
            parts.retain(|p| !p.is_empty());
            t(parts.join(" · "), theme::CAPTION, PAL.text_3)
        }
        (None, None) => t("Reading…", theme::CAPTION, PAL.text_3),
    };
    (meta, missing)
}

/// The tick of a card in Select mode (or while several are picked).
pub(crate) fn tick(s: &State, src: &Source) -> El {
    let bx = el().key(format!("tick-{}", src.id)).role("checkbox").label(format!("Pick {}", src.name())).size(18.0, 18.0).radius(5.0).center();
    if s.is_picked(src.id) { bx.fill(PAL.accent).child(icon(&icons::CHECK, 12.0).color(PAL.on_accent)) } else { bx.border(1.5, PAL.border_strong) }
}

/// A source in the column: poster, name, what it is, marks, clips. One click opens it.
fn source_card(s: &State, src: &Source, rects: &Rc<Vec<(u64, [f32; 4])>>) -> El {
    let id = src.id;
    let cur = s.cur == Some(id);
    let sel = s.is_picked(id);
    let many = !s.picked.is_empty();
    let media = s.media.get(&id);
    let path = crate::kit::home_short(&src.path);
    let (meta, missing) = source_meta(s, src);
    let dur = src.info.as_ref().map(|i| kit::tc_short(i.duration)).unwrap_or_default();
    let n = s.doc.clip_count(id);
    let rects = rects.clone();
    let mut card = row()
        .key(format!("card-{id}"))
        .role("button")
        .label(src.name())
        .help(format!("{}\n{path}", src.name()))
        .w_full()
        .padding(6.0)
        .gap(9.0)
        .items_center()
        .radius(10.0)
        .hover(PAL.hover)
        .cursor(Cursor::Pointer)
        .on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| card_drag(s, d, tx, id, &rects));
    // Picking: a checkbox on every card, ticked on the picked ones.
    if s.select_mode || many {
        card = card.child(tick(s, src));
    }
    let mut line = row().w_full().gap(6.0).items_center().child(meta.truncate().shrink().min_w(0.0)).child(spacer());
    if let Some(b) = badges(s, src) {
        line = line.child(b);
    }
    let mut card = card
        .child(thumb(media.and_then(|m| m.picture(src.duration())), 72.0, 40.0, Some(&dur)))
        .child(col().grow(1.0).min_w(0.0).gap(3.0).child(t(src.name(), theme::LABEL, PAL.text).truncate()).child(line));
    if missing {
        card = card.child(mini(format!("relink-{id}"), &icons::LINK, "Find the file (relink)", move |s, tx| s.relink_dialog(id, tx)));
    }
    if n > 0 {
        card = card.child(clip_toggle(s, id, n, sel));
    }
    // The shown source keeps its fill; picked cards get only the accent border (and the
    // tick), so the shown one still stands out among 150 picked.
    if cur {
        card = card.fill(Color::WHITE.alpha(0.06));
    }
    if sel {
        card = card.border(if cur { 1.5 } else { 1.0 }, PAL.accent.alpha(if cur { 0.7 } else { 0.4 }));
    }
    card
}

/// A small text button of the rail.
pub(crate) fn small(key: &'static str, ic: Option<&'static rune::Icon>, label: &str, help: &str, strong: bool, f: fn(&mut State, &mut Tx)) -> El {
    let mut b = row()
        .key(key)
        .role("button")
        .label(label.to_string())
        .help(help.to_string())
        .h(26.0)
        .px(8.0)
        .gap(5.0)
        .items_center()
        .radius(7.0)
        .hover(PAL.hover)
        .press(PAL.press)
        .cursor(Cursor::Pointer)
        .on_press_tx(move |s: &mut State, tx: &mut Tx| kit::act(s, tx, f));
    if strong {
        b = b.fill(PAL.accent).hover(Color::WHITE.alpha(0.10));
    }
    if let Some(ic) = ic {
        b = b.child(icon(ic, 13.0).color(if strong { PAL.on_accent } else { PAL.text_2 }));
    }
    b.child(t(label, theme::CAPTION, if strong { PAL.on_accent } else { PAL.text_2 }))
}

/// A secondary text button of the rail: raised, with a border (a real button, not a caption).
pub(crate) fn secondary(key: &'static str, ic: Option<&'static rune::Icon>, label: &str, help: &str, f: fn(&mut State, &mut Tx)) -> El {
    small(key, ic, label, help, false, f).fill(PAL.raised).border(1.0, PAL.border_strong)
}

/// Over the sources when several are picked: what to do with them all.
pub(crate) fn picked_bar(s: &State) -> El {
    let n = s.picked.len();
    let clips: usize = s.picked.iter().map(|id| s.doc.clip_count(*id)).sum();
    row()
        .key("picked-bar")
        .transition(kit::rise())
        .w_full()
        .h(38.0)
        .pl(10.0)
        .pr(4.0)
        .gap(4.0)
        .items_center()
        .radius(9.0)
        .fill(PAL.accent.alpha(0.10))
        .border(1.0, PAL.accent.alpha(0.35))
        // The clip count is in the tooltip: with three word buttons the bar has no room for it.
        .child(t(format!("{n} picked"), theme::LABEL, PAL.text).help(if clips > 0 { format!("{n} files · {clips} clip{}", if clips == 1 { "" } else { "s" }) } else { format!("{n} files") }))
        .child(spacer())
        .child(small("picked-batch", Some(&icons::STACK), "Convert whole…", &kit::keys("Convert them whole to a target (Ctrl+Shift+B)"), true, |s, _| crate::batch::convert_picked(s)))
        .child(small("picked-remove", None, "Remove", "Remove them from the library", false, |s, _| s.remove_picked()))
        .child(small("picked-clear", None, "Done", "Pick none, leave Select (Esc)", false, |s, _| {
            s.picked.clear();
            s.select_mode = false;
        }))
}

fn clip_row(s: &State, c: &hasami_core::project::Clip) -> El {
    let id = c.id;
    let sel = s.sel == Some(id);
    let picked = sel || s.also.contains(&id);
    // Its own frame, else the source's poster while the strip is being made.
    let dur = s.doc.source(c.source).map_or(0.0, |x| x.duration());
    let p = s.media.get(&c.source).and_then(|m| m.thumb_at((c.start + c.end) / 2.0).or_else(|| m.picture(dur)));
    let label = kit::clip_name(c);
    let mut r = row()
        .key(format!("bin-{id}"))
        .role("button")
        .label(label.clone())
        .help(format!("{label} · {} – {} · {}", kit::tc(c.start), kit::tc(c.end), kit::len_short(c.out_len())))
        .w_full()
        .padding(6.0)
        .gap(10.0)
        .items_center()
        .radius(9.0)
        .hover(PAL.hover)
        .cursor(Cursor::Pointer)
        // Right-click: "Export with…" for this clip, or the selected clips it is one of.
        .on_secondary_press(move |s: &mut State, p: rune::PointerPress, tx: &mut Tx| {
            tx.instant();
            if !s.selected().contains(&id) {
                s.overview = false;
                s.open_clip(id);
            }
            let ids = s.selected();
            s.open_preset_menu(ids, crate::review::Anchor::Point([p.x, p.y]), true);
        })
        .on_press_tx(move |s: &mut State, tx: &mut Tx| {
            tx.instant();
            let mods = tx.mods();
            if mods.cmd || mods.ctrl {
                // Ctrl+click adds the clip to the selection, or takes it out.
                s.toggle_selected(id);
            } else if mods.shift {
                // Shift+click selects the clips of the list from the selected one to this one.
                s.select_list_range_to(id);
            } else {
                s.overview = false;
                s.pane = crate::state::Pane::Clip;
                s.open_clip(id);
            }
        })
        .child({
            let pic = thumb(p, 56.0, 32.0, None);
            // An unnamed clip's name already starts with its number.
            if c.label.is_empty() {
                pic
            } else {
                pic.child(
                    el().absolute(3.0, 3.0)
                        .h(15.0)
                        .min_w(15.0)
                        .px(2.0)
                        .radius(4.0)
                        .center()
                        .fill(if picked { PAL.accent } else { Color::BLACK.alpha(0.7) })
                        .child(t(c.number.to_string(), theme::TIME_TINY, if picked { PAL.on_accent } else { PAL.text })),
                )
            }
        })
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(t(label, theme::LABEL, PAL.text).truncate())
                .child(t(format!("{} – {}", kit::tc(c.start), kit::tc(c.end)), theme::TIME_TINY, PAL.text_3)),
        )
        .child(t(kit::len_short(c.out_len()), theme::TIME_TINY, if sel { PAL.accent_hi } else { PAL.text_2 }));
    if picked {
        r = r.fill(PAL.accent.alpha(if sel { 0.08 } else { 0.05 })).border(1.0, PAL.accent.alpha(if sel { 0.5 } else { 0.3 }));
    }
    r
}

/// The Sources header: Select (or All / None and Done while picking), and Convert whole.
/// The overview has the same one.
pub(crate) fn sources_head(s: &State) -> El {
    let n = s.doc.sources.len();
    let all = n > 1 && s.picked.len() == n;
    let mut head = row().w_full().px(10.0).pb(4.0).h(30.0).gap(6.0).items_center();
    let picking = s.select_mode || s.picked.len() > 1;
    if n > 1 && picking {
        head = if all { head.child(small("pick-none", None, "None", "Pick none (Esc)", false, |s, _| s.picked.clear())) } else { head.child(small("pick-all", Some(&icons::CHECK), "All", &kit::keys("Pick every source (Ctrl+A)"), false, |s, _| s.pick_all_sources())) };
    } else if n > 1 {
        // Select mode: checkboxes on the cards, so picking needs no Ctrl or Shift.
        head = head.child(small("select", Some(&icons::CHECK), "Select", "Pick several files to convert them whole", false, |s, _| s.select_mode = true));
    }
    if s.select_mode && s.picked.len() < 2 {
        head = head.child(small("select-done", None, "Done", "Leave Select (Esc)", false, |s, _| s.select_mode = false));
    }
    head = head.child(spacer());
    if n > 0 && s.picked.len() < 2 {
        head = head.child(secondary("convert-one", Some(&icons::STACK), "Convert whole…", "Convert this file whole to a target (Ctrl+Shift+B)", |s, _| crate::batch::convert_picked(s)));
    }
    // Not while a drag is picking: the cards must stay put under the pointer.
    if s.picked.len() > 1 && s.pick_drag.is_none() {
        return col().w_full().gap(6.0).child(head).child(col().w_full().px(8.0).pb(4.0).child(picked_bar(s)));
    }
    head
}

/// One row of the rail's list. The list is virtual (only the rows near the viewport are
/// built), so a library of hundreds of files costs what the visible rows cost.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Item {
    /// A link being fetched or downloaded (its card id).
    Link(u64),
    Source(u64),
    /// A clip, under its source.
    Clip(u64),
}

impl Item {
    fn key(&self) -> String {
        match self {
            Item::Link(id) => format!("dl-{id}"),
            Item::Source(id) => format!("src-{id}"),
            Item::Clip(id) => format!("bin-{id}"),
        }
    }
}

/// The rail's rows, in order: link cards, then each source with its clips under it when they
/// show (the open source's, the unfolded ones', or all with "All clips").
fn items(s: &State) -> Vec<Item> {
    let mut v: Vec<Item> = s.dl.cards.iter().map(|c| Item::Link(c.id)).collect();
    let mut by_source: std::collections::HashMap<u64, Vec<u64>> = std::collections::HashMap::new();
    for c in &s.doc.clips {
        by_source.entry(c.source).or_default().push(c.id);
    }
    for x in &s.doc.sources {
        v.push(Item::Source(x.id));
        if s.shows_clips_of(x.id)
            && let Some(clips) = by_source.get(&x.id)
        {
            v.extend(clips.iter().map(|c| Item::Clip(*c)));
        }
    }
    v
}

/// Row `it` of the list; spacing is padding inside the row (virtual rows take no gaps).
fn item_el(s: &State, it: Item, rects: &Rc<Vec<(u64, [f32; 4])>>) -> El {
    let inner = match it {
        Item::Link(id) => match s.dl.cards.iter().find(|c| c.id == id) {
            Some(c) => crate::download::card_view(c, false),
            None => el(),
        },
        Item::Source(id) => match s.doc.source(id) {
            Some(src) => source_card(s, src, rects),
            None => el(),
        },
        Item::Clip(id) => match s.doc.clip(id) {
            // Under its source, a step in.
            Some(c) => return col().w_full().pl(18.0).pr(6.0).pb(2.0).child(clip_row(s, c)),
            None => el(),
        },
    };
    col().w_full().px(6.0).pb(2.0).child(inner)
}

/// The column's width when open.
pub fn column_w(narrow: bool) -> f32 {
    if narrow { 248.0 } else { 272.0 }
}

/// The folded column's width.
pub const STRIP_W: f32 = 56.0;

/// The column's rows (virtual): links, sources, clips. Only the rows on screen get probed and
/// a poster; the shown source and the ones with clips get their timeline pictures.
fn list(s: &State) -> El {
    // Last frame's card rectangles while a press is down: a drag across the cards picks the
    // ones it passes. (Read only then, so scrolling the column doesn't rebuild the view.)
    let rects = card_rects(s, "card-");
    // The rows are listed once per view; the list's closures share them.
    let all = Rc::new(items(s));
    let (keys, build, seen) = (all.clone(), all.clone(), all.clone());
    col()
        .key("rail-list")
        .growth(GrowthSpec::default())
        .virtual_rows(
            all.len(),
            54.0,
            move |_: &State, i| keys.get(i).map_or_else(|| format!("gone-{i}"), Item::key).into(),
            move |s: &State, i| match build.get(i) {
                Some(it) => item_el(s, *it, &rects),
                None => el(),
            },
        )
        .virtual_rows_version(all.as_slice())
        .on_visible_rows(move |s: &mut State, range: std::ops::Range<usize>| {
            let rows = seen.get(range).unwrap_or_default();
            let ids: Vec<u64> = rows.iter().filter_map(|it| if let Item::Source(id) = it { Some(*id) } else { None }).collect();
            let mut changed = crate::work::want(s, &ids);
            for it in rows {
                if let Item::Clip(id) = it
                    && let Some(src) = s.doc.clip(*id).map(|c| c.source)
                    && s.media.get(&src).is_some_and(|m| !m.full && m.error.is_none())
                {
                    crate::work::full(s, src);
                    changed = true;
                }
            }
            changed
        })
}

/// The scroll viewport of the column's list; it reports its offset (for the session) without
/// touching the state.
fn scroller(s: &State, key: &'static str, list: El) -> El {
    let at = s.column_scroll.clone();
    col().w_full().grow(1.0).min_h(0.0).child(col().key(key).scroll(ScrollSpec { stick_bottom: false }).on_scroll_offset(move |p: rune::ScrollPos| at.set(p.offset[1])).grow(1.0).child(list))
}

/// The Sources column (open) or its strip (folded), by the window's width and the user's
/// choice (`State::column_open`).
pub fn column(s: &State, narrow: bool, root_w: f32) -> El {
    if s.column_open(root_w) { rail(s, narrow, false) } else { strip(s) }
}

/// The open column at full height. Also the stacked layout's Sources pane (`stacked`, made
/// `w_full` there): its pane switch already has the overview button, and nothing folds.
pub fn rail(s: &State, narrow: bool, stacked: bool) -> El {
    let n = s.doc.sources.len();
    let mut head = row().w_full().items_center().gap(2.0).child(t("Sources", theme::SECTION, PAL.text)).child(t(n.to_string(), theme::TIME_SMALL, PAL.text_3).ml(6.0)).child(spacer());
    if !stacked {
        head = head.child(kit::icon_btn("lib-overview", &icons::GRID, "Every video as a grid (Ctrl+L)", PAL.text_2, |s, _| s.open_overview()));
    }
    // Every source's clips, or the open one's only (remembered).
    let all = s.x.settings.all_clips;
    head = head.child(kit::icon_btn("col-all-clips", &icons::LAYERS, if all { "Clips of the open video only" } else { "All clips: every source's clips" }, if all { PAL.accent_hi } else { PAL.text_3 }, |s, _| s.toggle_all_clips()).fill(if all { PAL.accent_soft } else { Color::TRANSPARENT }));
    head = head
        .child(kit::icon_btn("lib-folder", &icons::FOLDER, "Add every video in a folder (Ctrl+Shift+O)", PAL.text_3, |s, tx| s.open_folder_dialog(tx)))
        .child(kit::icon_btn("lib-add", &icons::PLUS, "Add videos (Ctrl+O), or drop them here", PAL.text, |s, tx| s.open_dialog(tx)));
    if !stacked {
        head = head.child(kit::icon_btn("col-fold", &icons::SIDEBAR, "Hide the Sources column (Ctrl+B)", PAL.text_3, |s, _| s.toggle_column()));
    }
    // Files dragged over the window: the column, where they will land, lights up.
    let panel = kit::panel("rail").w(column_w(narrow)).h_full().fill(PAL.side);
    let panel = if s.drop_hover { panel.border(1.5, PAL.accent) } else { panel };
    panel
        .child(
            col()
                .w_full()
                .padding(12.0)
                .pb(8.0)
                .gap(10.0)
                .child(head)
                .child(crate::download::link_field(s)),
        )
        .child(sources_head(s))
        .child(scroller(s, "rail-scroll", list(s)))
        .child(kit::divider())
        .child(
            row()
                .w_full()
                .h(44.0)
                .px(8.0)
                .gap(2.0)
                .items_center()
                .child(kit::icon_btn("undo", &icons::UNDO, "Undo (Ctrl+Z)", if s.history.can_undo() { PAL.text_2 } else { PAL.text_3.alpha(0.4) }, |s, _| s.undo()))
                .child(kit::icon_btn("save", &icons::SAVE, "Save the project (Ctrl+S)", PAL.text_2, |s, tx| s.save_project(tx)))
                .child(kit::icon_btn("open-proj", &icons::FOLDER, "Open a video or a project (Ctrl+O)", PAL.text_2, |s, tx| s.open_dialog(tx)))
                .child(spacer())
                .child(t(if s.dirty { "autosaved" } else { "saved" }, theme::CAPTION, PAL.text_3).mr(8.0)),
        )
}

/// One poster of the folded strip: the shown one ringed, picked ones ticked, clips as a dot.
fn strip_row(s: &State, src: &Source) -> El {
    let id = src.id;
    let cur = s.cur == Some(id);
    let picked = !s.picked.is_empty() && s.is_picked(id);
    let n = s.doc.clip_count(id);
    let mut pic = thumb(s.media.get(&id).and_then(|m| m.picture(src.duration())), 40.0, 26.0, None);
    if cur {
        pic = pic.border(1.5, PAL.accent);
    }
    if picked {
        pic = pic.child(el().absolute(2.0, 2.0).size(12.0, 12.0).radius(3.0).center().fill(PAL.accent).child(icon(&icons::CHECK, 9.0).color(PAL.on_accent)));
    }
    if n > 0 {
        pic = pic.child(el().pin(None, Some(2.0), Some(2.0), None).h(12.0).min_w(12.0).px(2.0).radius(4.0).center().fill(Color::BLACK.alpha(0.75)).child(t(n.to_string(), theme::TIME_TINY, PAL.accent_hi)));
    }
    let help = if n > 0 { format!("{} · {n} clip{}", src.name(), if n == 1 { "" } else { "s" }) } else { src.name() };
    col()
        .w_full()
        .py(3.0)
        .items_center()
        .child(
            el().key(format!("strip-{id}"))
                .role("button")
                .label(src.name())
                .help(help)
                .padding(3.0)
                .radius(8.0)
                .hover(PAL.hover)
                .cursor(Cursor::Pointer)
                .fill(if cur { Color::WHITE.alpha(0.06) } else { Color::TRANSPARENT })
                .on_press_tx(move |s: &mut State, tx: &mut Tx| {
                    tx.instant();
                    let m = tx.mods();
                    if m.cmd || m.ctrl || m.shift || s.select_mode {
                        s.pick_source(id, m.cmd || m.ctrl || s.select_mode, m.shift);
                    } else {
                        s.picked.clear();
                        s.open_source(id);
                    }
                })
                .child(pic),
        )
}

/// The folded column: open it, the overview, add, the links waiting, then a poster per source
/// (virtual rows, like the open column).
fn strip(s: &State) -> El {
    let ids: Rc<Vec<u64>> = Rc::new(s.doc.sources.iter().map(|x| x.id).collect());
    let (keys, build, seen) = (ids.clone(), ids.clone(), ids.clone());
    let list = col()
        .key("strip-list")
        .growth(GrowthSpec::default())
        .virtual_rows(
            ids.len(),
            38.0,
            move |_: &State, i| keys.get(i).map_or_else(|| format!("gone-{i}"), |id| format!("strip-row-{id}")).into(),
            move |s: &State, i| match build.get(i).and_then(|id| s.doc.source(*id)) {
                Some(src) => strip_row(s, src),
                None => el(),
            },
        )
        .virtual_rows_version(ids.as_slice())
        .on_visible_rows(move |s: &mut State, range: std::ops::Range<usize>| crate::work::want(s, seen.get(range).unwrap_or_default()));
    let mut top = col()
        .w_full()
        .pt(10.0)
        .pb(6.0)
        .gap(4.0)
        .items_center()
        .child(kit::icon_btn("col-open", &icons::SIDEBAR, "Show the Sources column (Ctrl+B)", PAL.text_2, |s, _| s.toggle_column()))
        .child(kit::icon_btn("lib-overview", &icons::GRID, "Every video as a grid (Ctrl+L)", PAL.text_2, |s, _| s.open_overview()))
        .child(kit::icon_btn("lib-add", &icons::PLUS, "Add videos (Ctrl+O), or drop them here", PAL.text, |s, tx| s.open_dialog(tx)));
    let links = s.dl.cards.len();
    if links > 0 {
        // Links being read or downloaded: their cards are in the open column.
        top = top.child(
            el().key("strip-links")
                .role("button")
                .label("Links")
                .help(format!("{links} link{} reading or downloading: show them", if links == 1 { "" } else { "s" }))
                .size(32.0, 32.0)
                .center()
                .radius(8.0)
                .fill(PAL.accent_soft)
                .hover(PAL.hover)
                .cursor(Cursor::Pointer)
                .on_press_tx(|s: &mut State, tx: &mut Tx| kit::act(s, tx, |s, _| s.toggle_column()))
                .child(icon(&icons::DOWNLOAD, 15.0).color(PAL.accent_hi))
                .child(el().pin(None, Some(-2.0), Some(-2.0), None).h(14.0).min_w(14.0).px(3.0).radius(7.0).center().fill(PAL.accent).child(t(links.to_string(), theme::TIME_TINY, PAL.on_accent))),
        );
    }
    let picking = s.picked.len() > 1;
    if picking {
        top = top.child(
            el().key("strip-convert")
                .role("button")
                .label("Convert whole…")
                .help(format!("Convert the {} picked whole (Ctrl+Shift+B)", s.picked.len()))
                .size(32.0, 32.0)
                .center()
                .radius(8.0)
                .fill(PAL.accent)
                .cursor(Cursor::Pointer)
                .on_press_tx(|s: &mut State, tx: &mut Tx| kit::act(s, tx, |s, _| crate::batch::convert_picked(s)))
                .child(icon(&icons::STACK, 15.0).color(PAL.on_accent)),
        );
    }
    let panel = kit::panel("rail-strip").w(STRIP_W).h_full().fill(PAL.side);
    let panel = if s.drop_hover { panel.border(1.5, PAL.accent) } else { panel };
    panel.child(top).child(kit::divider()).child(scroller(s, "strip-scroll", list))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::Live2;
    use std::path::PathBuf;
    use std::sync::Arc;

    #[test]
    fn clips_show_under_the_open_source_and_the_unfolded_ones() {
        let mut s = State::new(rune::NativeSurface::new(), Arc::new(Live2::new()));
        let ids: Vec<u64> = (0..3).map(|i| s.doc.add_source(PathBuf::from(format!("/nowhere/{i}.mp4")))).collect();
        assert_eq!(items(&s), ids.iter().map(|id| Item::Source(*id)).collect::<Vec<_>>());
        let a = s.doc.add_clip(ids[0], 0.0, 1.0).unwrap();
        let b = s.doc.add_clip(ids[2], 0.0, 1.0).unwrap();
        // Nothing open: every source is one row.
        s.cur = None;
        assert_eq!(items(&s).len(), 3);
        s.cur = Some(ids[2]);
        assert_eq!(items(&s), [Item::Source(ids[0]), Item::Source(ids[1]), Item::Source(ids[2]), Item::Clip(b)]);
        s.toggle_unfolded(ids[0]);
        assert_eq!(items(&s), [Item::Source(ids[0]), Item::Clip(a), Item::Source(ids[1]), Item::Source(ids[2]), Item::Clip(b)]);
        s.toggle_unfolded(ids[0]);
        s.x.settings.all_clips = true;
        assert_eq!(items(&s).len(), 5);
        // Keys are unique: the virtual list finds rows by them.
        let keys: std::collections::HashSet<String> = items(&s).iter().map(Item::key).collect();
        assert_eq!(keys.len(), items(&s).len());
    }
}
