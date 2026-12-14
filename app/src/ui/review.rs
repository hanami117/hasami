//! The export review page: over the workspace, under the top bar. A virtual
//! table of every clip (tick, picture, name, source, in–out, length, preset, size, warnings),
//! the toolbar (ticks, grouping, sorting, the picked rows' preset, the default preset), the
//! preview of the focused clip with the output style, and the footer with a sum per preset and
//! Export.

use std::rc::Rc;

use hasami_core::grid::Preset;
use hasami_core::probe::size_label;
use hasami_core::project::Merge;
use rune::{Color, Cursor, El, GrowthSpec, SurfaceFit, TextStyle, Tx, col, el, icon, row, spacer, text};

use crate::icons;
use crate::kit::{self, t};
use crate::review::{self, Anchor, Group, Item, Sort, Table};
use crate::soundtrack::Scope;
use crate::state::State;
use crate::theme::{self, PAL};

const ROW_H: f32 = 56.0;
const PRESET_W: f32 = 176.0;
const QUICK: [Preset; 4] = [Preset::SideBySide, Preset::Stacked, Preset::Four, Preset::Feature];

/// Which optional columns fit the table's width.
#[derive(Clone, Copy)]
struct Cols {
    source: bool,
    range: bool,
}

fn small_btn(key: &'static str, label: &str, help: &str, f: fn(&mut State, &mut Tx)) -> El {
    row()
        .key(key)
        .role("button")
        .label(label.to_string())
        .help(help.to_string())
        .h(28.0)
        .px(10.0)
        .items_center()
        .radius(7.0)
        .fill(PAL.raised)
        .border(1.0, PAL.border)
        .hover(PAL.hover)
        .cursor(Cursor::Pointer)
        .on_press_tx(move |s: &mut State, tx: &mut Tx| kit::act(s, tx, f))
        .child(t(label, theme::CAPTION, PAL.text_2))
}

/// The tick of a row or a group.
fn tick(key: String, label: String, on: Option<bool>) -> El {
    let b = el().key(key).role("checkbox").label(label).size(18.0, 18.0).radius(5.0).center().cursor(Cursor::Pointer);
    match on {
        Some(true) => b.fill(PAL.accent).child(icon(&icons::CHECK, 12.0).color(PAL.on_accent)),
        // Some of the group: a dash.
        None => b.fill(PAL.accent.alpha(0.5)).child(el().size(8.0, 2.0).radius(1.0).fill(PAL.on_accent)),
        Some(false) => b.border(1.5, PAL.border_strong).hover(PAL.hover),
    }
}

/// A preset as a dropdown: badge, name, chevron. `dim`: the default followed, or waiting
/// (one file).
pub fn preset_button(s: &State, key: String, preset: &str, own: bool, waiting: bool, w: f32) -> El {
    let tg = s.x.targets.iter().find(|t| t.id == preset);
    let name = tg.map_or_else(|| preset.to_string(), |t| t.name.clone());
    let mut b = row()
        .key(key)
        .role("button")
        .label(format!("Preset: {name}"))
        .w(w)
        .h(28.0)
        .pl(5.0)
        .pr(6.0)
        .gap(7.0)
        .items_center()
        .radius(7.0)
        .fill(PAL.field)
        .border(1.0, if own { PAL.border_strong } else { PAL.border })
        .hover(PAL.hover)
        .cursor(Cursor::Pointer);
    if let Some(tg) = tg {
        b = b.child(crate::ui::export::badge_sized(tg, 18.0));
    }
    b = b.child(t(name, theme::LABEL, if own { PAL.text } else { PAL.text_2 }).truncate().shrink().min_w(0.0));
    if !own {
        b = b.child(t("default", theme::CAPTION, PAL.text_3));
    }
    b = b.child(spacer()).child(icon(&icons::CHEVRON_DOWN, 12.0).color(PAL.text_3));
    if waiting {
        b = b.opacity(0.45).help("One file: the default preset makes it");
    }
    b
}

fn header_cell(label: &str, w: Option<f32>) -> El {
    let c = t(label, theme::OVERLINE, PAL.text_3);
    match w {
        Some(w) => el().w(w).child(c),
        None => el().grow(1.0).min_w(0.0).child(c),
    }
}

fn columns_head(cols: Cols) -> El {
    let mut r = row().key("rv-cols").w_full().h(26.0).px(14.0).gap(10.0).items_center().child(el().w(18.0)).child(el().w(56.0)).child(header_cell("CLIP", None));
    if cols.source {
        r = r.child(header_cell("SOURCE", Some(150.0)));
    }
    if cols.range {
        r = r.child(header_cell("IN – OUT", Some(132.0)));
    }
    r.child(header_cell("LENGTH", Some(52.0))).child(header_cell("PRESET", Some(PRESET_W))).child(header_cell("SIZE", Some(74.0))).child(el().w(18.0))
}

fn group_head(s: &State, g: &review::GroupInfo, gi: usize, ids: Rc<Vec<u64>>) -> El {
    let all = g.ticked == g.clips;
    let state = if all { Some(true) } else if g.ticked == 0 { Some(false) } else { None };
    let head_ids = ids.clone();
    let mut r = row()
        .key(format!("rv-head-{gi}"))
        .w_full()
        .h(40.0)
        .px(14.0)
        .pt(8.0)
        .gap(10.0)
        .items_center()
        .child(tick(format!("rv-gtick-{gi}"), format!("Tick the clips of {}", g.label), state).on_press_tx(move |s: &mut State, tx: &mut Tx| {
            tx.instant();
            for id in head_ids.iter() {
                if all {
                    s.rv.out.insert(*id);
                } else {
                    s.rv.out.remove(id);
                }
            }
        }));
    if s.rv.group == Group::Preset {
        let id = g.key.trim_start_matches('p');
        if let Some(tg) = s.x.targets.iter().find(|t| t.id == id) {
            r = r.child(crate::ui::export::badge_sized(tg, 20.0));
        }
    } else {
        r = r.child(icon(&icons::FILM, 14.0).color(PAL.text_3));
    }
    r = r.child(t(g.label.clone(), theme::LABEL, PAL.text).truncate().shrink().min_w(0.0)).child(t(
        format!("{} clip{} · {} · ≈ {}", g.clips, if g.clips == 1 { "" } else { "s" }, kit::len_short(g.len), size_label(g.bytes)),
        theme::TIME_TINY,
        PAL.text_3,
    ));
    if g.warnings > 0 {
        r = r.child(row().gap(4.0).items_center().child(icon(&icons::ALERT, 12.0).color(PAL.danger)).child(t(format!("{}", g.warnings), theme::TIME_TINY, PAL.danger)));
    }
    r = r.child(spacer());
    // By source in export order: the group moves in the export order (it left the column).
    if s.rv.group == Group::Source && s.rv.sort == Sort::Order {
        let src: Option<u64> = g.key.strip_prefix('s').and_then(|x| x.parse().ok());
        let groups = s.doc.sources_with_clips();
        if let Some(src) = src
            && let Some(at) = groups.iter().position(|x| *x == src)
        {
            if at > 0 {
                r = r.child(kit::icon_button("rv-up", &icons::CHEVRON_UP, 24.0, PAL.text_3).key(format!("rv-up-{gi}")).label("Export these clips earlier").help("Export these clips earlier").on_press_tx(move |s: &mut State, tx: &mut Tx| kit::act(s, tx, |s, _| s.move_source(src, true))));
            }
            if at + 1 < groups.len() {
                r = r.child(kit::icon_button("rv-down", &icons::CHEVRON_DOWN, 24.0, PAL.text_3).key(format!("rv-down-{gi}")).label("Export these clips later").help("Export these clips later").on_press_tx(move |s: &mut State, tx: &mut Tx| kit::act(s, tx, |s, _| s.move_source(src, false))));
            }
        }
    }
    // By preset: the whole group to another preset at once.
    if s.rv.group == Group::Preset && !crate::export::one_file(s) {
        let key = format!("rv-gpreset-{gi}");
        let k2 = key.clone();
        r = r.child(small_label_btn(key, "Change…", "Another preset for these clips", move |s, tx| {
            tx.instant();
            s.open_preset_menu(ids.to_vec(), Anchor::Below(k2.clone()), false);
        }));
    }
    r
}

fn small_label_btn(key: String, label: &str, help: &str, f: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    row().key(key).role("button").label(label.to_string()).help(help.to_string()).h(24.0).px(8.0).items_center().radius(6.0).hover(PAL.hover).cursor(Cursor::Pointer).on_press_tx(f).child(t(label, theme::CAPTION, PAL.text_2))
}

fn clip_row(s: &State, table: &Table, id: u64, cols: Cols, order: Rc<Vec<u64>>) -> El {
    let (Some(c), Some(info)) = (s.doc.clip(id), table.info(id)) else { return el() };
    let ticked = !s.rv.out.contains(&id);
    let focus = s.rv.focus == Some(id);
    let picked = s.rv.picked.contains(&id);
    let waiting = crate::export::one_file(s);
    let media = s.media.get(&c.source);
    let src = s.doc.source(c.source);
    let pic = media.and_then(|m| m.thumb_at((c.start + c.end) / 2.0).or_else(|| src.and_then(|x| m.picture(x.duration()))));
    let name = kit::clip_name(c);
    let src_name = src.map(|x| x.name()).unwrap_or_default();
    let warn = info.warning().map(String::from);
    // The second line: what is wrong, else where it is from (when the columns are gone).
    let mut second = row().gap(6.0).items_center().min_w(0.0);
    if let Some(w) = &warn {
        second = second.child(icon(&icons::ALERT, 11.0).color(PAL.danger)).child(t(w.clone(), theme::CAPTION, PAL.danger).truncate().shrink().min_w(0.0));
    } else if !cols.range {
        let what = if cols.source { format!("{} – {}", kit::tc(c.start), kit::tc(c.end)) } else { format!("{src_name} · {}", kit::tc(c.start)) };
        second = second.child(t(what, theme::TIME_TINY, PAL.text_3).truncate().shrink().min_w(0.0));
    } else if let Some(e) = &info.est {
        second = second.child(t(format!("{}×{} · {}", e.width, e.height, e.quality), theme::TIME_TINY, PAL.text_3).truncate().shrink().min_w(0.0));
    }
    if info.st_dropped {
        second = second.child(
            row()
                .key(format!("rv-st-{id}"))
                .h(16.0)
                .px(5.0)
                .gap(3.0)
                .items_center()
                .radius(4.0)
                .fill(PAL.warn.alpha(0.14))
                .help("This preset makes no sound: the clip's soundtrack is left out")
                .child(icon(&icons::MUSIC, 10.0).color(PAL.warn))
                .child(t("no sound", theme::TIME_TINY, PAL.warn)),
        );
    }
    if s.doc.merge == Merge::Sequence && s.doc.story.is_off(id) {
        second = second.child(el().key(format!("rv-out-{id}")).h(16.0).px(5.0).center().radius(4.0).fill(PAL.text_3.alpha(0.16)).help("Left out of the sequence (Edit sequence…)").child(t("not in sequence", theme::TIME_TINY, PAL.text_2)));
    }
    if let Some(kept) = info.hdr {
        let (label, help) = if kept { ("HDR", "HDR footage: this preset keeps it HDR") } else { ("HDR → SDR", "HDR footage: made SDR (BT.709) for this preset") };
        second = second.child(el().key(format!("rv-hdr-{id}")).h(16.0).px(5.0).center().radius(4.0).fill(PAL.warn.alpha(0.14)).help(help).child(t(label, theme::TIME_TINY, PAL.warn)));
    }
    let pkey = format!("rv-preset-{id}");
    let pkey2 = pkey.clone();
    let preset = preset_button(s, pkey.clone(), &info.preset, info.own && !info.gone, waiting, PRESET_W).on_press_tx(move |s: &mut State, tx: &mut Tx| {
        tx.instant();
        let ids = s.review_targets(id);
        s.open_preset_menu(ids, Anchor::Below(pkey2.clone()), false);
    });
    let size_c = if warn.is_some() { PAL.danger } else { PAL.text };
    let size = info.est.as_ref().map_or_else(|| "–".to_string(), |e| format!("≈ {}", size_label(e.bytes)));
    let order2 = order.clone();
    let mut r = row()
        .key(format!("rv-row-{id}"))
        .role("button")
        .label(name.clone())
        .help(format!("{name} · {src_name}\nClick: preview · Double-click: edit"))
        .w_full()
        .h(ROW_H - 4.0)
        .px(14.0)
        .gap(10.0)
        .items_center()
        .radius(9.0)
        .hover(PAL.hover)
        .cursor(Cursor::Pointer)
        .opacity(if ticked { 1.0 } else { 0.55 })
        .on_press_tx(move |s: &mut State, tx: &mut Tx| {
            tx.instant();
            let m = tx.mods();
            s.review_click(id, m.cmd || m.ctrl, m.shift, &order2);
        })
        .on_double_press_tx(move |s: &mut State, tx: &mut Tx| {
            tx.instant();
            s.review_edit(id);
        })
        .on_secondary_press(move |s: &mut State, p: rune::PointerPress, tx: &mut Tx| {
            tx.instant();
            let ids = s.review_targets(id);
            s.open_preset_menu(ids, Anchor::Point([p.x, p.y]), true);
        })
        .child(tick(format!("rv-tick-{id}"), format!("Export {name}"), Some(ticked)).on_press_tx(move |s: &mut State, tx: &mut Tx| {
            tx.instant();
            s.review_tick(id);
        }))
        .child(crate::ui::rail::thumb(pic, 56.0, 32.0, None))
        .child(col().grow(1.0).min_w(0.0).gap(3.0).child(t(name, theme::LABEL, PAL.text).truncate()).child(second));
    if cols.source {
        r = r.child(t(src_name, theme::CAPTION, PAL.text_2).truncate().w(150.0));
    }
    if cols.range {
        r = r.child(t(format!("{} – {}", kit::tc(c.start), kit::tc(c.end)), theme::TIME_TINY, PAL.text_3).w(132.0));
    }
    r = r
        .child(t(kit::len_short(info.len), theme::TIME_SMALL, PAL.text_2).w(52.0))
        .child(preset)
        .child(t(size, theme::TIME_SMALL, size_c).w(74.0))
        .child(match &warn {
            Some(w) => el().key(format!("rv-warn-{id}")).size(18.0, 18.0).center().help(w.clone()).child(icon(&icons::ALERT, 15.0).color(PAL.danger)),
            None => el().w(18.0),
        });
    if focus {
        r = r.fill(Color::WHITE.alpha(0.06)).border(1.0, PAL.accent.alpha(0.6));
    } else if picked {
        r = r.fill(PAL.accent.alpha(0.07)).border(1.0, PAL.accent.alpha(0.3));
    }
    col().w_full().py(2.0).child(r)
}

/// The table's rows (virtual): group headers and clips.
fn list(s: &State, table: Rc<Table>, cols: Cols) -> El {
    let order = Rc::new(table.order());
    let (keys, build, seen) = (table.clone(), table.clone(), table.clone());
    // The clips of each group, for its tick.
    let mut gids: Vec<Vec<u64>> = vec![Vec::new(); table.groups.len()];
    let mut g = 0;
    for it in &table.items {
        match it {
            Item::Head(i) => g = *i,
            Item::Clip(id) => gids[g].push(*id),
        }
    }
    let gids: Rc<Vec<Rc<Vec<u64>>>> = Rc::new(gids.into_iter().map(Rc::new).collect());
    let _ = s;
    col()
        .key("rv-list")
        .growth(GrowthSpec::default())
        .virtual_rows(
            table.items.len(),
            ROW_H,
            move |_: &State, i| match keys.items.get(i) {
                Some(Item::Head(g)) => format!("rv-h-{g}").into(),
                Some(Item::Clip(id)) => format!("rv-c-{id}").into(),
                None => format!("gone-{i}").into(),
            },
            move |s: &State, i| match build.items.get(i) {
                Some(Item::Head(g)) => build.groups.get(*g).map_or_else(el, |gi| group_head(s, gi, *g, gids.get(*g).cloned().unwrap_or_default())),
                Some(Item::Clip(id)) => clip_row(s, &build, *id, cols, order.clone()),
                None => el(),
            },
        )
        .virtual_rows_version(table.items.as_slice())
        .on_visible_rows(move |s: &mut State, range: std::ops::Range<usize>| {
            let rows = seen.items.get(range).unwrap_or_default();
            let mut ids: Vec<u64> = rows.iter().filter_map(|it| if let Item::Clip(c) = it { s.doc.clip(*c).map(|c| c.source) } else { None }).collect();
            ids.dedup();
            crate::work::want(s, &ids)
        })
}

fn toolbar(s: &State, narrow: bool) -> El {
    let gi = match s.rv.group {
        Group::Source => 0,
        Group::Preset => 1,
        Group::None => 2,
    };
    let si = match s.rv.sort {
        Sort::Order => 0,
        Sort::Name => 1,
        Sort::Length => 2,
        Sort::Size => 3,
    };
    let mut r = row()
        .key("rv-tools")
        .w_full()
        .px(14.0)
        .py(10.0)
        .gap(8.0)
        .items_center()
        .flex_wrap()
        .child(small_btn("rv-all", "All", "Tick every clip", |s, _| s.review_tick_all(true)))
        .child(small_btn("rv-none", "None", "Untick every clip", |s, _| s.review_tick_all(false)));
    if let Some(cur) = s.cur {
        r = r.child(small_btn("rv-only", "Only this video", "Tick only the clips of the video in the preview", |s, _| {
            if let Some(c) = s.cur {
                s.review_tick_source(c)
            }
        }));
        let _ = cur;
    }
    r = r
        .child(kit::vdivider(18.0).mx(4.0))
        .child(row().gap(8.0).items_center().child(t("Group", theme::CAPTION, PAL.text_3)).child(kit::segmented_with("rv-group", &["Source", "Preset", "None"], Some(gi), |s, i, _| s.rv.group = [Group::Source, Group::Preset, Group::None][i])))
        .child(row().gap(8.0).items_center().ml(if narrow { 0.0 } else { 6.0 }).child(t("Sort", theme::CAPTION, PAL.text_3)).child(kit::segmented_with("rv-sort", &["Order", "Name", "Length", "Size"], Some(si), |s, i, _| s.rv.sort = [Sort::Order, Sort::Name, Sort::Length, Sort::Size][i])))
        .child(spacer());
    if s.rv.picked.len() > 1 {
        let n = s.rv.picked.len();
        r = r.child(
            row()
                .key("rv-bulk")
                .role("button")
                .label(format!("Preset for {n} picked"))
                .help("One preset for every picked clip")
                .h(28.0)
                .px(10.0)
                .gap(6.0)
                .items_center()
                .radius(7.0)
                .fill(PAL.accent.alpha(0.14))
                .border(1.0, PAL.accent.alpha(0.5))
                .hover(PAL.hover)
                .cursor(Cursor::Pointer)
                .on_press_tx(|s: &mut State, tx: &mut Tx| {
                    tx.instant();
                    let ids = s.rv.picked.clone();
                    s.open_preset_menu(ids, Anchor::Below("rv-bulk".into()), false);
                })
                .child(t(format!("{n} picked · Preset"), theme::CAPTION, PAL.text))
                .child(icon(&icons::CHEVRON_DOWN, 12.0).color(PAL.text_2)),
        );
    }
    r
}

/// The default preset's button: the Export sheet, now the place to pick it and its format.
fn default_button(s: &State) -> El {
    let default = s.x.current().map(|t| t.name.clone()).unwrap_or_default();
        row()
            .key("rv-default")
            .role("button")
            .label("Default preset")
            .help("The preset of clips without their own: its format, size and options")
            .h(28.0)
            .px(10.0)
            .gap(6.0)
            .items_center()
            .radius(7.0)
            .fill(PAL.raised)
            .border(1.0, PAL.border_strong)
            .hover(PAL.hover)
            .cursor(Cursor::Pointer)
            .on_press_tx(|s: &mut State, tx: &mut Tx| kit::act(s, tx, |s, _| crate::ui::export::open(s)))
            .child(icon(&icons::TARGET, 13.0).color(PAL.accent_hi))
            .child(t(format!("Default: {default}"), theme::CAPTION, PAL.text))
            .child(icon(&icons::CHEVRON_DOWN, 12.0).color(PAL.text_3))
    
}

/// The preview of the focused clip: picture, a small transport, what it will be.
fn preview_pane(s: &State, table: &Table, w: f32) -> El {
    let mut stage = el().key("stage").w_full().h((w - 2.0) * 9.0 / 16.0).fill(PAL.stage).center().radius(10.0).clip_rounded(10.0);
    if s.cur.is_some() && s.no_libmpv.is_none() {
        stage = stage.native_surface(&s.surface, SurfaceFit::Fit);
    } else {
        stage = stage.child(icon(&icons::FILM, 28.0).color(PAL.text_3.alpha(0.5)));
    }
    let focus = s.rv.focus.and_then(|id| s.doc.clip(id));
    let playing = !s.paused && s.has_media();
    let transport = row()
        .key("rv-transport")
        .w_full()
        .h(40.0)
        .gap(8.0)
        .items_center()
        .child(
            el().key("rv-play")
                .role("button")
                .label(if playing { "Pause (Space)" } else { "Play (Space)" })
                .help(if playing { "Pause (Space)" } else { "Play the clip (Space)" })
                .size(32.0, 32.0)
                .radius(16.0)
                .center()
                .fill(PAL.text)
                .cursor(Cursor::Pointer)
                .on_press_tx(|s: &mut State, tx: &mut Tx| {
                    tx.instant();
                    s.toggle_play()
                })
                .child(icon(if playing { &icons::PAUSE } else { &icons::PLAY }, 15.0).color(PAL.bg)),
        )
        .child(text("00:00.00").live_text(&s.live.clock).font(theme::TIME_SMALL).color(PAL.text))
        .child(spacer())
        .child(match focus {
            Some(c) => row().gap(5.0).items_center().help("The clip loops while it plays").child(icon(&icons::LOOP, 12.0).color(PAL.accent_hi)).child(t(format!("{} – {}", kit::tc(c.start), kit::tc(c.end)), theme::TIME_TINY, PAL.accent_hi)),
            None => el(),
        });
    let mut facts = col().w_full().gap(6.0);
    if let (Some(c), Some(info)) = (focus, s.rv.focus.and_then(|id| table.info(id))) {
        let tg = info.target.as_ref();
        facts = facts.child(t(kit::clip_name(c), theme::ROW, PAL.text).truncate()).child(t(s.doc.source(c.source).map(|x| x.name()).unwrap_or_default(), theme::CAPTION, PAL.text_3).truncate());
        if let Some(tg) = tg {
            let mut line = row().w_full().gap(8.0).items_center().mt(4.0).child(crate::ui::export::badge_sized(tg, 22.0)).child(
                col().grow(1.0).min_w(0.0).child(t(tg.name.clone(), theme::LABEL, PAL.text).truncate()).child(t(format!("{} · {} {}", tg.variant, tg.container.to_uppercase(), tg.encoder.label()), theme::CAPTION, PAL.text_3).truncate()),
            );
            if info.gone {
                line = line.child(t("its preset is gone", theme::CAPTION, PAL.warn));
            }
            facts = facts.child(line);
        }
        if let Some(e) = &info.est {
            facts = facts.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .items_end()
                    .child(t(format!("≈ {}", size_label(e.bytes)), TextStyle::new(17.0, 600.0).features("'tnum' 1"), if e.warn.is_some() { PAL.danger } else { PAL.text }))
                    .child(t(format!("{}×{} · {}", e.width, e.height, e.quality), theme::TIME_TINY, PAL.text_3).mb(2.0)),
            );
            facts = facts.child(t(e.size_note.clone(), theme::CAPTION, PAL.text_3).truncate());
            if let Some(w) = &e.warn {
                facts = facts.child(row().w_full().gap(6.0).items_center().child(icon(&icons::ALERT, 13.0).color(PAL.danger)).child(text(w.clone()).font(theme::CAPTION).color(PAL.danger).wrap().grow(1.0).min_w(0.0)));
            }
        }
        if let Some(kept) = info.hdr {
            facts = facts.child(t(if kept { "HDR footage, kept HDR (10-bit)." } else { "HDR footage, made SDR (BT.709)." }, theme::CAPTION, PAL.warn));
        }
        if let Some(st) = &c.soundtrack {
            facts = facts.child(if info.st_dropped {
                row()
                    .key("rv-st-warn")
                    .w_full()
                    .gap(6.0)
                    .items_start()
                    .child(icon(&icons::ALERT, 13.0).color(PAL.warn).mt(1.0))
                    .child(text(format!("Soundtrack {} left out: this preset makes no sound.", st.name())).font(theme::CAPTION).color(PAL.warn).wrap().grow(1.0).min_w(0.0))
            } else {
                row().w_full().gap(6.0).items_center().child(icon(&icons::MUSIC, 12.0).color(PAL.text_3)).child(t(crate::soundtrack::summary(st), theme::CAPTION, PAL.text_3).truncate().shrink().min_w(0.0))
            });
        }
    } else {
        facts = facts.child(t("Click a clip to see it here.", theme::CAPTION, PAL.text_3));
    }
    col().key("rv-side").w(w).h_full().gap(12.0).padding(12.0).child(stage).child(transport).child(facts).child(hints()).child(spacer()).child(output_box(s))
}

/// How the ticked clips come out: separate files (each its preset), one sequence or a grid
/// (the default preset).
fn output_box(s: &State) -> El {
    let mi = match s.doc.merge {
        Merge::Separate => 0,
        Merge::Sequence => 1,
        Merge::Grid => 2,
    };
    let mut c = col()
        .key("rv-output")
        .w_full()
        .gap(8.0)
        .padding(10.0)
        .radius(10.0)
        .fill(PAL.raised)
        .border(1.0, PAL.border)
        .child(kit::overline("OUTPUT"))
        .child(kit::segmented_with("rv-merge", &["Separate files", "One sequence", "Grid"], Some(mi), |s, i, _| {
            s.edit(|d| d.merge = [Merge::Separate, Merge::Sequence, Merge::Grid][i]);
        }));
    match s.doc.merge {
        Merge::Sequence => {
            let seq = crate::ui::sequence::summary(s);
            // Plain cuts are already said by the picks.
            let seq = if seq == "Cut" { String::new() } else { seq };
            c = c.child(crate::ui::sequence::mini_strip(s));
            c = c.child(row().w_full().gap(8.0).items_center().child(t("Transition", theme::CAPTION, PAL.text_3)).child(crate::ui::sequence::quick("rv-xfade", s)));
            c = c.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .items_center()
                    .child(t(seq, theme::CAPTION, PAL.text_2).truncate().shrink().min_w(0.0))
                    .child(spacer())
                    .child(kit::ghost_btn("rv-seq-edit", Some(&icons::LAYERS), "Edit sequence…", |s, _| crate::ui::sequence::open(s)).h(26.0).help("The sequence on a timeline: order, trims, transitions, soundtrack, preview (S)")),
            );
        }
        Merge::Grid => {
            let gi = s.doc.grid.preset_of().and_then(|p| QUICK.iter().position(|q| *q == p));
            c = c.child(kit::segmented_with("rv-grid", &QUICK.map(Preset::label), gi, |s, i, _| {
                s.edit(|d| d.grid.apply_preset(QUICK[i]));
            }));
            c = c.child(kit::ghost_btn("rv-grid-edit", Some(&icons::GRID), "Edit layout…", |s, _| crate::ui::grid_editor::open(s)).help("Rows, columns, which clip plays where (G)"));
        }
        Merge::Separate => {}
    }
    if s.doc.merge != Merge::Separate {
        c = c.child(under_soundtrack(s));
    }
    let mut ticked = review::ticked(s).len();
    if s.doc.merge == Merge::Sequence {
        ticked = review::ticked(s).into_iter().filter(|id| !s.doc.story.is_off(*id)).count();
    }
    let note = if s.doc.merge != Merge::Separate && ticked > 1 {
        let name = s.x.current().map(|t| t.name.clone()).unwrap_or_default();
        format!("One file from the {ticked} ticked clips, made with the default ({name}). Clip presets apply to separate files.")
    } else {
        "One file per ticked clip, each with its own preset.".to_string()
    };
    c.child(text(note).font(theme::CAPTION).color(PAL.text_3).wrap())
}

fn under_live(s: &mut State, f: impl FnOnce(&mut hasami_core::project::Soundtrack)) {
    crate::soundtrack::tweak_live(s, Scope::Whole, f);
}

/// The soundtrack under the one file (a sequence or a grid): its file, Replace or Mix, the
/// balance and the loop. A preset without sound says it is left out.
fn under_soundtrack(s: &State) -> El {
    use hasami_core::project::DubMode;
    let Some(st) = &s.doc.soundtrack else {
        return row()
            .key("rv-st")
            .w_full()
            .gap(8.0)
            .items_center()
            .child(t("Soundtrack", theme::CAPTION, PAL.text_3))
            .child(spacer())
            .child(kit::ghost_btn("rv-st-add", Some(&icons::MUSIC), "Add…", |s, tx| crate::soundtrack::pick(s, tx, Scope::Whole)).h(26.0).help("One song or sound under the whole file"));
    };
    let mut c = col()
        .key("rv-st")
        .w_full()
        .gap(6.0)
        .child(
            row()
                .w_full()
                .gap(6.0)
                .items_center()
                .child(icon(&icons::MUSIC, 13.0).color(PAL.accent_hi))
                .child(t(st.name(), theme::CAPTION, PAL.text).truncate().shrink().min_w(0.0))
                .help(kit::home_short(&st.path))
                .child(spacer())
                .child(kit::ghost_btn("rv-st-change", None, "Change…", |s, tx| crate::soundtrack::pick(s, tx, Scope::Whole)).h(24.0))
                .child(kit::icon_btn("rv-st-remove", &icons::TRASH, "Remove the soundtrack", PAL.text_2, |s, _| crate::soundtrack::remove(s, Scope::Whole))),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(kit::segmented_with("rv-st-mode", &["Replace", "Mix"], Some(usize::from(st.mode == DubMode::Mix)), |s, i, _| {
                    crate::soundtrack::tweak(s, Scope::Whole, |st| st.mode = if i == 1 { DubMode::Mix } else { DubMode::Replace })
                }))
                .child(spacer())
                .child(t("Loop", theme::CAPTION, PAL.text_3))
                .child(kit::switch_on("rv-st-loop", "Loop the soundtrack", st.repeat, |s, _| crate::soundtrack::tweak(s, Scope::Whole, |st| st.repeat = !st.repeat))),
        );
    if st.mode == DubMode::Mix {
        c = c.child(row().w_full().gap(8.0).items_center().child(t("Clips", theme::CAPTION, PAL.text_3)).child(kit::slider("rv-st-balance", "Balance", st.balance as f32, |s, f| {
            let b = if (f - 0.5).abs() < 0.03 { 0.5 } else { (f as f64 * 100.0).round() / 100.0 };
            under_live(s, |st| st.balance = b);
        })).child(t("Song", theme::CAPTION, PAL.text_3)));
    }
    if crate::export::effective(s).is_some_and(|t| crate::soundtrack::dropped_by(&t)) {
        c = c.child(row().key("rv-st-dropped").w_full().gap(6.0).items_start().child(icon(&icons::ALERT, 13.0).color(PAL.warn).mt(1.0)).child(text("The default preset makes no sound: the soundtrack is left out.").font(theme::CAPTION).color(PAL.warn).wrap().grow(1.0).min_w(0.0)));
    }
    c
}

fn footer(s: &State, table: &Table) -> El {
    let tot = review::totals(s, table);
    let one = s.doc.merge != Merge::Separate && tot.clips > 1;
    let mut chips = row().key("rv-sums").grow(1.0).min_w(0.0).gap(6.0).items_center().clip_rounded(0.0);
    if !one {
        // Many presets: their badges say which, the names go to the tooltips.
        let named = tot.presets.len() <= 3;
        for (p, n, bytes) in &tot.presets {
            let tg = s.x.targets.iter().find(|t| t.id == *p);
            let mut chip = row().key(format!("rv-sum-{p}")).h(28.0).pl(4.0).pr(9.0).gap(6.0).items_center().radius(7.0).fill(PAL.raised).border(1.0, PAL.border);
            if let Some(tg) = tg {
                chip = chip.child(crate::ui::export::badge_sized(tg, 20.0));
            }
            if named {
                chip = chip.child(t(review::preset_name(s, p), theme::CAPTION, PAL.text));
            }
            chip = chip.help(format!("{}: {n} clip{} · ≈ {}", review::preset_name(s, p), if *n == 1 { "" } else { "s" }, size_label(*bytes))).child(t(format!("{n} · ≈ {}", size_label(*bytes)), theme::TIME_TINY, PAL.text_3));
            chips = chips.child(chip);
        }
    }
    let presets = if one { 1 } else { tot.presets.len() };
    let summary = format!(
        "{} clip{} · {} preset{} · ≈ {}",
        tot.clips,
        if tot.clips == 1 { "" } else { "s" },
        presets,
        if presets == 1 { "" } else { "s" },
        size_label(if one { one_file_bytes(s).unwrap_or(tot.bytes) } else { tot.bytes })
    );
    let warn = (tot.warnings > 0).then(|| row().key("rv-warnings").gap(5.0).items_center().child(icon(&icons::ALERT, 13.0).color(PAL.danger)).child(t(format!("{} over", tot.warnings), theme::CAPTION, PAL.danger)).help("Clips too long or too big for their preset"));
    let busy = s.x.progress_label();
    let label = match (&busy, tot.clips) {
        (Some(b), _) if crate::export::clash_all(s) == Some(crate::export::Clash::Already) => b.clone(),
        (_, 0) => "Nothing ticked".to_string(),
        _ if one => "Export 1 file".to_string(),
        (_, 1) => "Export 1 clip".to_string(),
        (_, n) => format!("Export {n} clips"),
    };
    let go = row()
        .key("rv-go")
        .role("button")
        .label(label.clone())
        .h(40.0)
        .px(18.0)
        .gap(10.0)
        .items_center()
        .radius(10.0)
        .fill(PAL.accent)
        .shadow(4.0, 16.0, PAL.accent.alpha(0.35))
        .hover(Color::WHITE.alpha(0.10))
        .press(Color::BLACK.alpha(0.10))
        .cursor(Cursor::Pointer)
        .opacity(if tot.clips == 0 { 0.45 } else { 1.0 })
        .on_press_tx(|s: &mut State, tx: &mut Tx| kit::act(s, tx, |s, _| s.review_export()))
        .child(icon(&icons::DOWNLOAD, 17.0).color(PAL.on_accent))
        .child(t(label, TextStyle::new(14.0, 600.0), PAL.on_accent))
        .child(row().gap(3.0).child(kit::kbd("Ctrl")).child(kit::kbd("⏎")));
    let mut r = row().key("rv-foot").w_full().h(60.0).px(14.0).gap(12.0).items_center().fill(PAL.side).child(chips).child(t(summary, theme::TIME_SMALL, PAL.text_2));
    if let Some(w) = warn {
        r = r.child(w);
    }
    r.child(go)
}

/// The review's keys, under the preview (all of them are in the shortcuts sheet too).
fn hints() -> El {
    let mut r = row().key("rv-hints").w_full().gap(10.0).items_center().wrap();
    let keys: [(&[&str], &str); 4] = [(&["↑", "↓"], "walk"), (&["X"], "tick"), (&["Space"], "play"), (&["⏎"], "edit")];
    for (ks, what) in keys {
        let mut h = row().gap(3.0).items_center();
        for k in ks {
            h = h.child(kit::kbd(k));
        }
        r = r.child(h.child(t(what, theme::CAPTION, PAL.text_3).ml(3.0)));
    }
    r
}

/// The estimate of the one file a sequence or grid of the ticked clips makes.
fn one_file_bytes(s: &State) -> Option<u64> {
    let tg = crate::export::effective(s)?;
    let ticked = review::ticked(s);
    let jobs: Vec<(u64, hasami_core::encode::ClipJob)> = ticked.iter().filter_map(|id| Some((*id, crate::export::clip_job(s, s.doc.clip(*id)?)?))).collect();
    Some(match s.doc.merge {
        Merge::Grid => {
            let (used, g) = s.doc.grid.spec(&ticked);
            let clips: Vec<_> = used.iter().filter_map(|id| jobs.iter().find(|j| j.0 == *id).map(|j| j.1.clone())).collect();
            hasami_core::encode::grid_estimate_under(&tg, &clips, &g, s.doc.soundtrack.as_ref()).bytes
        }
        _ => {
            // The storyboard's order, without the clips left out of it.
            let (ids, jobs): (Vec<u64>, Vec<_>) = s.doc.sequence().iter().filter_map(|c| jobs.iter().find(|j| j.0 == c.id).cloned()).unzip();
            hasami_core::encode::estimate_clips_under(&tg, &jobs, &crate::export::seq_joins(s, &ids), s.doc.soundtrack.as_ref()).bytes
        }
    })
}

/// The review page: the body under the top bar.
pub fn page(s: &State, root_w: f32) -> El {
    let narrow = root_w < 1240.0;
    let side_w = if narrow { 300.0 } else { 360.0 };
    let table_w = root_w - 2.0 * crate::ui::GUTTER - side_w - 2.0;
    // Grouped by source, the group says where the clips are from.
    let by_source = s.rv.group == Group::Source;
    let cols = Cols { source: !by_source && table_w > 860.0, range: table_w > if by_source { 820.0 } else { 990.0 } };
    let table = Rc::new(review::table(s));
    let nsrc = s.doc.sources_with_clips().len();
    let n = s.doc.clips.len();
    let (own, _) = crate::export::own_presets(s);
    let sub = format!(
        "{n} clip{}{} · {}",
        if n == 1 { "" } else { "s" },
        if nsrc > 1 { format!(" from {nsrc} sources") } else { String::new() },
        if own > 0 { format!("{own} with a preset of their own") } else { "all on the default preset".to_string() }
    );
    let head = row()
        .key("rv-head")
        .w_full()
        .px(14.0)
        .pt(12.0)
        .gap(12.0)
        .items_center()
        .child(col().gap(2.0).shrink().min_w(0.0).child(t("Export review", theme::TITLE, PAL.text)).child(t(sub, theme::BODY, PAL.text_3).truncate()))
        .child(spacer())
        .child(default_button(s))
        .child(kit::ghost_btn("rv-back", Some(&icons::CHEVRON_LEFT), "Back to the video", |s, _| s.close_review()).help("Back to the workspace (Esc)"));
    let body = if table.items.is_empty() {
        col().w_full().grow(1.0).center().gap(8.0).child(icon(&icons::CLAW, 28.0).color(PAL.text_3)).child(t("No clips yet", theme::SECTION, PAL.text)).child(t("Mark clips in the workspace (I and O, B, G or W), then come back.", theme::BODY, PAL.text_3))
    } else {
        col().w_full().grow(1.0).min_h(0.0).child(col().key("rv-scroll").scroll(rune::ScrollSpec { stick_bottom: false }).grow(1.0).child(list(s, table.clone(), cols)))
    };
    let main = col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .child(head)
        .child(toolbar(s, narrow))
        .child(kit::divider())
        .child(columns_head(cols))
        .child(body)
        .child(kit::divider())
        .child(footer(s, &table));
    let panel = kit::panel("review").w_full().h_full().child(row().w_full().h_full().child(main).child(kit::vdivider(0.0).h_full()).child(preview_pane(s, &table, side_w)));
    col().key("body").w_full().grow(1.0).min_h(0.0).px(crate::ui::GUTTER).pb(crate::ui::GUTTER).child(panel)
}
