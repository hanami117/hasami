//! Convert whole, as two sheets over the editor: "Convert whole…" (the picked sources, a
//! target, a size, which part, names, then the big button) and the queue (progress, cancel,
//! retry, reveal, the summary). Plus the top bar's pill that shows the queue and opens it.

use hasami_core::probe::size_label;
use hasami_core::project::Resolution;
use rune::{Color, Cursor, El, GrowthSpec, ScrollSpec, TextStyle, Tx, col, el, icon, row, spacer, text};

use crate::batch::{self, Part, Row, RowState};
use crate::icons;
use crate::kit::{self, t};
use crate::state::{Sheet, State};
use crate::theme::{self, PAL};

/// The Convert sheet lists this many of its files (the rest are counted).
const LISTED: usize = 6;
/// One queue row's height.
const ROW_H: f32 = 56.0;
const SIZES: [Resolution; 7] = [Resolution::Auto, Resolution::Source, Resolution::Short(1080), Resolution::Short(720), Resolution::Short(540), Resolution::Short(480), Resolution::Short(360)];
const COL_ACTIONS: f32 = 92.0;

/// The queue's column widths for the page's width: the result column goes first, then the
/// status column slims down.
#[derive(Clone, Copy)]
struct Cols {
    status: f32,
    /// 0 = hidden (the status column says the size instead).
    result: f32,
}

impl Cols {
    fn for_width(w: f32) -> Cols {
        if w >= 1100.0 {
            Cols { status: 270.0, result: 150.0 }
        } else if w >= 860.0 {
            Cols { status: 200.0, result: 130.0 }
        } else {
            Cols { status: 170.0, result: 0.0 }
        }
    }
}

fn label(text_: &str) -> El {
    t(text_, theme::LABEL, PAL.text_2).w(64.0)
}

fn targets(s: &State) -> El {
    crate::ui::targets::picker(s, "bt", &s.batch.target, crate::ui::targets::Density::Full, |s, id| batch::set_target(s, id.to_string()))
}

fn sizes(s: &State) -> El {
    let mut r = row().key("b-sizes").gap(5.0).flex_wrap();
    for (i, z) in SIZES.into_iter().enumerate() {
        let help = match z {
            Resolution::Auto => "The largest size that stays sharp in the target's limit, per file".to_string(),
            Resolution::Source => "Each file's own size".to_string(),
            r => format!("{} on the shorter side (never larger than the file)", r.label()),
        };
        r = r.child(crate::ui::size::chip(format!("bs-{i}"), z.label(), s.batch.size == z, false, help, move |s, _| s.batch.size = z));
    }
    r
}

fn part(s: &State) -> El {
    let i = match s.batch.part {
        Part::Whole => 0,
        Part::First => 1,
        Part::Clips => 2,
    };
    let mut r = row().w_full().gap(10.0).items_center().flex_wrap().child(label("Part")).child(kit::segmented_with("b-part", &["Whole file", "First seconds", "Project clips"], Some(i), |s, i, _| {
        s.batch.part = [Part::Whole, Part::First, Part::Clips][i];
    }));
    match s.batch.part {
        Part::First => {
            let e = &s.batch.first;
            r = r
                .child(kit::field_box("b-first", None, kit::input("b-first-in", e, "10", theme::TIME_SMALL, |s| &mut s.batch.first, |_, _| {}), e.focused).w(72.0))
                .child(t("seconds from the start (shorter files go whole)", theme::CAPTION, PAL.text_3));
        }
        Part::Clips => {
            let with: usize = s.batch.rows.iter().filter(|r| r.state == RowState::Ready).filter(|r| s.doc.source_by_path(&r.path).is_some_and(|x| s.doc.clip_count(x.id) > 0)).count();
            r = r.child(t(format!("The clips you cut, one file each; files without clips go whole ({with} with clips)"), theme::CAPTION, PAL.text_3).truncate().shrink().min_w(0.0));
        }
        Part::Whole => {}
    }
    r
}

/// "Remove black bars", next to Size (it crops the picture, like a size does).
fn bars_switch(s: &State) -> El {
    row()
        .gap(8.0)
        .items_center()
        .help("Crops black bars found at 20 moments of each file. Own crops stay.")
        .child(kit::switch_on("b-bars", "Remove black bars", s.batch.remove_bars, |s, _| batch::toggle_bars(s)))
        .child(t("Remove black bars", theme::LABEL, PAL.text_2))
}

fn names(s: &State) -> El {
    let e = &s.batch.template;
    row()
        .w_full()
        .gap(10.0)
        .items_center()
        .flex_wrap()
        .child(label("File names"))
        .child(
            kit::field_box("b-tpl", None, kit::input("b-tpl-in", e, batch_tpl_hint(), theme::TIME_SMALL, |s| &mut s.batch.template, |s, _| batch::template_done(s)), e.focused)
                .w(250.0)
                .help("{name} file, {target}, {ext}, {clip} clip name, {n} number. Never overwrites."),
        )
        .child(icon(&icons::CHEVRON_RIGHT, 13.0).color(PAL.text_3))
        .child(t(batch::name_example(s), theme::TIME_SMALL, PAL.text_2).truncate().shrink().min_w(0.0))
}

fn batch_tpl_hint() -> &'static str {
    hasami_core::batch::DEFAULT_TEMPLATE
}

fn status_icon(st: &RowState) -> El {
    let (ic, c, bg): (&'static rune::Icon, Color, Color) = match st {
        RowState::Ready => (&icons::FILM, PAL.text_3, Color::WHITE.alpha(0.05)),
        RowState::Waiting => (&icons::HISTORY, PAL.text_3, Color::WHITE.alpha(0.05)),
        RowState::Running => (&icons::BOLT, PAL.accent_hi, PAL.accent_soft),
        RowState::Done(_) => (&icons::CHECK, PAL.ok, PAL.ok.alpha(0.14)),
        RowState::Failed { .. } => (&icons::ALERT, PAL.danger, PAL.danger.alpha(0.14)),
        RowState::Cancelled => (&icons::CLOSE, PAL.text_3, Color::WHITE.alpha(0.05)),
    };
    el().size(30.0, 30.0).radius(8.0).center().fill(bg).child(icon(ic, 15.0).color(c))
}

fn act(key: String, ic: &'static rune::Icon, help: &str, f: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    kit::icon_button("b-act", ic, 26.0, PAL.text_2).key(key).label(help.to_string()).help(help.to_string()).on_press_tx(move |s: &mut State, tx: &mut Tx| {
        tx.instant();
        f(s, tx)
    })
}

fn row_el(r: &Row, cols: Cols) -> El {
    let id = r.id;
    let dim = matches!(r.state, RowState::Cancelled);
    let name = r.file_name();
    let sub = match &r.task {
        Some(task) if !task.name.is_empty() => {
            let clip = task.clip.as_ref().map(|c| format!("{} – {} · ", kit::tc(c.start), kit::tc(c.end))).unwrap_or_default();
            format!("{clip}→ {}", task.name)
        }
        _ => r.path.parent().map(kit::home_short).unwrap_or_default(),
    };
    let who = col().grow(1.0).min_w(0.0).gap(2.0).child(t(name, theme::LABEL, if dim { PAL.text_3 } else { PAL.text }).truncate()).child(t(sub, theme::CAPTION, PAL.text_3).truncate());

    let status = match &r.state {
        RowState::Running => {
            let eta = r.eta.map(|e| format!(" · {} left", kit::tc_short(e))).unwrap_or_default();
            col()
                
                .w(cols.status)
                .gap(5.0)
                .child(row().w_full().gap(6.0).child(text(format!("{:.0}%", r.frac * 100.0)).font(theme::TIME_SMALL).color(PAL.text)).child(t(format!("{}{eta}", r.step), theme::CAPTION, PAL.text_3).truncate().shrink().min_w(0.0)))
                .child(kit::bar(r.frac.clamp(0.0, 1.0), 4.0, PAL.accent, PAL.track))
        }
        RowState::Failed { message, detail } => {
            let help = if detail.trim().is_empty() { message.clone() } else { format!("{message}\n\n{}", detail.lines().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n")) };
            el().w(cols.status).help(help).child(t(message.clone(), theme::CAPTION, PAL.danger).truncate())
        }
        st => {
            let (txt, c) = match st {
                RowState::Ready => ("Ready".to_string(), PAL.text_2),
                RowState::Waiting => ("Waiting".to_string(), PAL.text_3),
                // No room for the result column: the size goes here.
                RowState::Done(o) if cols.result == 0.0 => (format!("Done · {}", size_label(o.bytes)), PAL.ok),
                RowState::Done(_) => ("Done".to_string(), PAL.ok),
                _ => ("Cancelled".to_string(), PAL.text_3),
            };
            el().w(cols.status).child(t(txt, theme::CAPTION, c).truncate())
        }
    };

    let result = match &r.state {
        RowState::Done(o) => {
            let limit = r.limit();
            let frac = if limit > 0 { (o.bytes as f32 / limit as f32).clamp(0.0, 1.0) } else { 0.0 };
            let size = match &r.task {
                Some(task) if limit > 0 => format!("{} of {}", hasami_core::targets::size_for_limit(o.bytes, limit), crate::ui::export::limit_label(&task.target)),
                _ => size_label(o.bytes),
            };
            let mut c = col().w(cols.result).gap(3.0).child(t(size, theme::TIME_SMALL, PAL.text)).child(t(format!("{}×{} · {}", o.width, o.height, kit::len_short(o.duration)), theme::TIME_TINY, PAL.text_3));
            if limit > 0 {
                c = c.child(kit::bar(frac, 3.0, PAL.ok, PAL.track).w(90.0));
            }
            c
        }
        _ => match r.info {
            Some((d, w, h)) => col().w(cols.result).gap(2.0).child(t(format!("{w}×{h}"), theme::TIME_SMALL, PAL.text_2)).child(t(kit::len_short(d), theme::TIME_TINY, PAL.text_3)),
            None => el().w(cols.result),
        },
    };

    let mut actions = row().w(COL_ACTIONS).gap(2.0).justify_end();
    actions = actions.child(act(format!("b-clip-{id}"), &icons::CLAW, "Open to cut", move |s, _| batch::open_in_editor(s, id)));
    match &r.state {
        RowState::Running | RowState::Waiting => actions = actions.child(act(format!("b-cancel-{id}"), &icons::CLOSE, "Cancel", move |s, _| batch::cancel(s, id))),
        RowState::Failed { .. } | RowState::Cancelled => {
            actions = actions.child(act(format!("b-retry-{id}"), &icons::LOOP, "Try again", move |s, _| batch::retry(s, id))).child(act(format!("b-rm-{id}"), &icons::TRASH, "Remove from the list", move |s, _| batch::remove(s, id)))
        }
        RowState::Done(o) => {
            let p = o.path.clone();
            actions = actions.child(act(format!("b-reveal-{id}"), &icons::FOLDER, "Show in the file manager", move |s, _| crate::export::reveal(s, &p))).child(act(format!("b-rm-{id}"), &icons::CLOSE, "Remove from the list", move |s, _| batch::remove(s, id)))
        }
        RowState::Ready => actions = actions.child(act(format!("b-rm-{id}"), &icons::CLOSE, "Remove from the list", move |s, _| batch::remove(s, id))),
    }

    // Spacing inside the row: the queue is a virtual list.
    let mut e = row().key(format!("brow-{id}")).w_full().h(ROW_H).px(14.0).py(2.0).child(
        row().w_full().h_full().px(8.0).gap(12.0).items_center().radius(10.0).hover(Color::WHITE.alpha(0.025)).fill(if r.state == RowState::Running { PAL.accent.alpha(0.05) } else { Color::TRANSPARENT }).child(status_icon(&r.state)).child(who).child(status).child(if cols.result > 0.0 { result } else { el() }).child(actions),
    );
    e = e.role("listitem");
    e
}

fn counts(s: &State) -> String {
    let rows: Vec<&Row> = batch::queued(s).collect();
    let done = rows.iter().filter(|r| matches!(r.state, RowState::Done(_))).count();
    let failed = rows.iter().filter(|r| matches!(r.state, RowState::Failed { .. })).count();
    let working = rows.iter().filter(|r| r.state == RowState::Running).count();
    let waiting = rows.iter().filter(|r| r.state == RowState::Waiting).count();
    let mut parts = vec![];
    if done > 0 {
        parts.push(format!("{done} done"));
    }
    if working > 0 {
        parts.push(format!("{working} working"));
    }
    if waiting > 0 {
        parts.push(format!("{waiting} waiting"));
    }
    if failed > 0 {
        parts.push(format!("{failed} failed"));
    }
    parts.join(" · ")
}

/// A sheet's frame: header, a body that scrolls or holds a list, footer. `tall`: as tall as
/// the window allows (else as tall as its content).
fn frame(key: &'static str, max_w: f32, tall: bool, header: El, body: El, footer: El) -> El {
    let c = col().key(key).w_full().max_w(max_w);
    let c = if tall { c.h_full() } else { c };
    // As tall as the window allows (a tall, narrow one shows more of the list), 780 at least.
    let win_h = rune::memo::layout("root").map_or(860.0, |r| r[3]);
    c.max_h((win_h * 0.92).max(780.0))
        .radius(16.0)
        .clip_rounded(16.0)
        .fill(PAL.surface)
        .border(1.0, PAL.border_strong)
        .shadow(24.0, 64.0, Color::BLACK.alpha(0.6))
        .child(header)
        .child(kit::divider())
        .child(body)
        .child(kit::divider())
        .child(footer)
}

fn header(title: &str, sub: String, ic: &'static rune::Icon, pad: f32) -> El {
    row()
        .w_full()
        .px(pad)
        .pt(16.0)
        .pb(14.0)
        .items_center()
        .gap(12.0)
        .child(el().size(36.0, 36.0).radius(10.0).center().fill(PAL.accent_soft).child(icon(ic, 19.0).color(PAL.accent_hi)))
        .child(col().grow(1.0).min_w(0.0).gap(3.0).child(t(title, theme::TITLE, PAL.text)).child(t(sub, theme::BODY, PAL.text_3).truncate()))
}

fn close_btn() -> El {
    kit::icon_btn("close", &icons::CLOSE, "Close (Esc)", PAL.text_2, |s, _| s.sheet = Sheet::None)
}

fn folder_field(s: &State, w: f32) -> El {
    kit::field("b-folder", Some(&icons::FOLDER), &kit::home_short(&batch::out_dir(s)), false)
        .max_w(w)
        .shrink()
        .min_w(0.0)
        .role("button")
        .label("Output folder")
        .help("Choose where the converted files go")
        .cursor(Cursor::Pointer)
        .on_press_tx(|_: &mut State, tx: &mut Tx| batch::pick_folder(tx))
}

fn at_once(s: &State, narrow: bool) -> El {
    let par = s.batch.parallel.clamp(1, 4) - 1;
    row()
        .gap(8.0)
        .items_center()
        .help("They share the processor")
        .child(if narrow { el() } else { t("Files at the same time", theme::LABEL, PAL.text_2) })
        .child(kit::segmented_with("b-par", &["1", "2", "3", "4"], Some(par), |s, i, _| batch::set_parallel(s, i + 1)))
}

/// The sheet's own files: the first few by name, the rest counted.
fn files_list(s: &State) -> El {
    let ready: Vec<&Row> = s.batch.rows.iter().filter(|r| r.state == RowState::Ready).collect();
    let mut list = col().key("b-files").w_full().gap(2.0);
    for r in ready.iter().take(LISTED) {
        let id = r.id;
        let src = s.doc.source_by_path(&r.path);
        let meta = src.and_then(|x| x.info.as_ref()).map(|i| format!("{} · {}", i.res_label(), kit::len_short(i.duration))).unwrap_or_default();
        list = list.child(
            row()
                .key(format!("bf-{id}"))
                .w_full()
                .h(34.0)
                .px(8.0)
                .gap(10.0)
                .items_center()
                .radius(8.0)
                .hover(Color::WHITE.alpha(0.025))
                .child(icon(&icons::FILM, 14.0).color(PAL.text_3))
                .child(t(r.file_name(), theme::LABEL, PAL.text).truncate().shrink().min_w(0.0))
                .child(t(r.path.parent().map(kit::home_short).unwrap_or_default(), theme::CAPTION, PAL.text_3).truncate().shrink().min_w(0.0))
                .child(spacer())
                .child(t(meta, theme::TIME_TINY, PAL.text_3))
                .child(act(format!("bf-rm-{id}"), &icons::CLOSE, "Leave this file out", move |s, _| batch::remove(s, id))),
        );
    }
    if ready.len() > LISTED {
        list = list.child(row().w_full().h(28.0).px(8.0).items_center().child(t(format!("and {} more", ready.len() - LISTED), theme::CAPTION, PAL.text_3)));
    }
    list
}

/// "Convert whole…": the picked sources, whole, through one target. `w` is the window's
/// width: a narrow window stacks the choices' labels and slims the footer.
pub fn convert_sheet(s: &State, w: f32) -> El {
    let compact = w < 900.0;
    let pad = if compact { 16.0 } else { 24.0 };
    let ready = s.batch.ready();
    // The total length once every file has been read (the Library reads the rows it shows).
    let lens: Vec<f64> = s.batch.rows.iter().filter(|r| r.state == RowState::Ready).filter_map(|r| s.doc.source_by_path(&r.path)?.info.as_ref().map(|i| i.duration)).collect();
    let len = if lens.len() == ready && ready > 0 { format!(" · {}", kit::len_short(lens.iter().sum())) } else { String::new() };
    let sub = format!("{ready} file{}{len} · each converted whole, no cutting", if ready == 1 { "" } else { "s" });
    let head = header("Convert whole", sub, &icons::STACK, pad).child(close_btn());
    let upscale = row()
        .gap(8.0)
        .items_center()
        .help("Off: a small file keeps its own size")
        .child(kit::switch_on("b-up", "Allow bigger than source", s.doc.upscale, |s, _| {
            s.edit(|d| d.upscale = !d.upscale);
        }))
        .child(t("Allow bigger than source", theme::LABEL, PAL.text_2));
    let mut choices = col()
        .w_full()
        .px(pad)
        .pt(14.0)
        .pb(16.0)
        .gap(12.0)
        .child(row().w_full().gap(10.0).items_start().child(label("Target").mt(6.0)).child(col().grow(1.0).min_w(0.0).child(targets(s))));
    if let Some(chips) = batch::target(s).and_then(|tg| crate::ui::export::format_chips(s, tg, s.batch.format.as_deref(), "bfmt", |s, f| s.batch.format = f)) {
        let mut c = col().grow(1.0).min_w(0.0).gap(6.0).child(chips);
        if let Some(w) = batch::effective(s).as_ref().and_then(|tg| crate::ui::export::format_caution(s, tg).map(|w| w.w_full())) {
            c = c.child(w);
        }
        choices = choices.child(row().w_full().gap(10.0).items_start().child(label("Format").mt(5.0)).child(c));
    }
    if let Some(ctl) = batch::effective(s).and_then(|tg| crate::ui::export::archive_controls(s, &tg, "ba")) {
        choices = choices.child(row().w_full().gap(10.0).items_start().child(label("Archive").mt(3.0)).child(ctl.grow(1.0).min_w(0.0)));
    }
    let target = batch::effective(s);
    let too_long = target.as_ref().and_then(|tg| Some((batch::length_warning(s, tg)?, hasami_core::duration::explain(tg, hasami_core::project::Merge::Separate))));
    choices = choices
        .child(row().w_full().gap(10.0).items_center().flex_wrap().child(label("Size")).child(sizes(s)).child(spacer()).child(upscale).child(bars_switch(s)))
        .child(crate::ui::export::limit_row(
            "b-limit",
            &s.batch.limit_text,
            s.batch.limit,
            s.batch.limit_mib,
            batch::target(s).map(|t| crate::ui::export::limit_label(&t.with_format_text(s.batch.format.as_deref()))).unwrap_or_default(),
            |s| &mut s.batch.limit_text,
            |s, _| match hasami_core::targets::parse_limit(s.batch.limit_text.text.as_str(), s.batch.limit_mib) {
                Ok(v) => {
                    s.batch.limit = v;
                    s.batch.limit_text = rune::TextEdit::new(v.map(hasami_core::targets::limit_text).unwrap_or_default());
                }
                Err(e) => {
                    s.toast(crate::state::ToastKind::Info, "Size limit", e);
                }
            },
            |s, mib| {
                s.batch.limit_mib = mib;
                let txt = s.batch.limit_text.text.as_str().trim().to_string();
                if let Ok(v) = hasami_core::targets::parse_limit(&txt, mib) {
                    s.batch.limit = v;
                }
            },
        ))
        .child(part(s))
        .child(names(s));
    if let Some((warn, why)) = too_long {
        choices = choices.child(row().key("b-too-long").w_full().gap(7.0).items_center().help(why).child(icon(&icons::ALERT, 13.0).color(PAL.warn)).child(t(warn, theme::CAPTION, PAL.warn).truncate().shrink().min_w(0.0)));
    }
    choices = choices
        .child(kit::divider().mt(4.0))
        .child(row().w_full().pt(2.0).gap(8.0).items_center().child(kit::overline(&format!("Files · {ready}"))).child(spacer()).child(t(kit::keys("Pick others in the Library: Select, or Ctrl+click"), theme::CAPTION, PAL.text_3).truncate().shrink().min_w(0.0)))
        .child(files_list(s));
    let body = col().w_full().grow(1.0).min_h(0.0).child(col().key("b-sheet-scroll").scroll(ScrollSpec { stick_bottom: false }).grow(1.0).child(choices));
    let label_go = match ready {
        0 => "Nothing to convert".to_string(),
        1 => "Convert 1 file".to_string(),
        n => format!("Convert {n} files"),
    };
    let go = row()
        .key("b-go")
        .role("button")
        .label(label_go.clone())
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
        .opacity(if ready == 0 { 0.45 } else { 1.0 })
        .on_press_tx(|s: &mut State, tx: &mut Tx| kit::act(s, tx, |s, _| batch::go(s)))
        .child(icon(&icons::STACK, 17.0).color(PAL.on_accent))
        .child(t(label_go, TextStyle::new(14.0, 600.0), PAL.on_accent))
        .child(el().h(18.0).min_w(18.0).px(5.0).ml(4.0).center().radius(4.0).fill(PAL.on_accent.alpha(0.14)).child(t("⏎", TextStyle::new(10.5, 600.0), PAL.on_accent.alpha(0.8))));
    // A narrow window: two lines (the folder; the parallel count and the button), the label kept.
    let footer = if compact {
        col()
            .w_full()
            .px(pad)
            .py(12.0)
            .gap(10.0)
            .fill(PAL.side)
            .child(folder_field(s, 400.0))
            .child(row().w_full().gap(10.0).items_center().child(at_once(s, false)).child(spacer()).child(go))
    } else {
        row().w_full().px(pad).py(12.0).gap(10.0).items_center().fill(PAL.side).child(folder_field(s, 260.0)).child(at_once(s, false)).child(spacer()).child(go)
    };
    frame("b-sheet", 1000.0, true, head, body, footer)
}

/// The queue: every file sent to it, with progress, cancel, retry, reveal and a summary.
pub fn queue_sheet(s: &State, w: f32) -> El {
    let sheet_w = (w - 48.0).min(1000.0);
    let cols = Cols::for_width(sheet_w + 120.0);
    let compact = w < 900.0;
    let pad = if compact { 16.0 } else { 24.0 };
    let n = batch::queued(s).count();
    let (done, total, frac) = s.batch.progress();
    // One count per state; the run's progress is its own bar, not a second total.
    let sub = if n == 0 { "Nothing yet".to_string() } else { counts(s) };
    let mut head = header("Queue", sub, &icons::HISTORY, pad);
    if s.batch.active() > 0 && !compact {
        head = head.child(
            row()
                .key("b-run")
                .gap(8.0)
                .items_center()
                .help(format!("This run: {done} of {total} files"))
                .child(kit::bar(frac.clamp(0.0, 1.0), 5.0, PAL.accent, PAL.track).w(120.0))
                .child(t(format!("{:.0}%", frac * 100.0), theme::TIME_SMALL, PAL.text_2)),
        );
    }
    if n > 0 {
        head = head.child(kit::icon_btn("b-open-out", &icons::EXTERNAL, "Open the output folder", PAL.text_2, |s, _| {
            let dir = batch::out_dir(s);
            crate::export::open_path(s, &dir);
        }));
    }
    let head = head.child(close_btn());
    let body = if n == 0 {
        col()
            .key("b-queue-empty")
            .w_full()
            .min_h(240.0)
            .gap(12.0)
            .padding(24.0)
            .items_center()
            .justify_center()
            .child(el().size(52.0, 52.0).radius(16.0).center().fill(PAL.accent_soft).child(icon(&icons::STACK, 26.0).color(PAL.accent_hi)))
            .child(t("Nothing in the queue", theme::TITLE, PAL.text))
            .child(text("Pick videos in the Library (Select, then tick them), then press Convert whole…".to_string()).font(theme::BODY.lh(19.0)).color(PAL.text_3).wrap().align(rune::Align::Center).max_w(440.0))
    } else {
        let head_row = row()
            .w_full()
            .h(30.0)
            .px(22.0)
            .gap(12.0)
            .items_center()
            .child(el().w(30.0))
            .child(el().grow(1.0).min_w(0.0).child(kit::overline("File")))
            .child(el().w(cols.status).child(kit::overline("Status")))
            .child(if cols.result > 0.0 { el().w(cols.result).child(kit::overline("Result")) } else { el() })
            .child(el().w(COL_ACTIONS));
        // The rows' keys change only when rows come or go.
        let ids: Vec<u64> = batch::queued(s).map(|r| r.id).collect();
        let list = col()
            .key("b-rows")
            .growth(GrowthSpec::default())
            .virtual_rows(
                n,
                ROW_H,
                |s: &State, i| batch::queued(s).nth(i).map_or_else(|| format!("brow-gone-{i}").into(), |r| format!("brow-{}", r.id).into()),
                move |s: &State, i| match batch::queued(s).nth(i) {
                    Some(r) => row_el(r, cols),
                    None => el().h(ROW_H),
                },
            )
            .virtual_rows_version(ids);
        col().w_full().grow(1.0).min_h(0.0).child(head_row).child(col().w_full().grow(1.0).min_h(0.0).child(col().key("b-scroll").scroll(ScrollSpec { stick_bottom: false }).grow(1.0).child(list)))
    };
    let mut footer = row().w_full().px(pad).py(12.0).gap(10.0).items_center().fill(PAL.side).child(folder_field(s, if compact { 180.0 } else { 260.0 })).child(at_once(s, compact)).child(spacer());
    if batch::queued(s).any(|r| r.state.is_finished()) {
        footer = footer.child(kit::ghost_btn("b-clear", None, if compact { "Clear done" } else { "Clear finished" }, |s, _| batch::clear_finished(s)));
    }
    if s.batch.active() > 0 {
        footer = footer.child(kit::ghost_btn("b-cancel-all", Some(&icons::CLOSE), "Cancel all", |s, _| batch::cancel_everything(s)));
    }
    footer = footer.child(kit::ghost_btn("b-more", Some(&icons::PLUS), if compact { "Add" } else { "Convert more…" }, |s, _| batch::convert_picked(s)).help(kit::keys("Convert the sources picked in the Library (Ctrl+Shift+B)")));
    frame("b-queue", 1000.0, n > 0, head, body, footer)
}

/// The top bar's queue pill: while files convert, the run's progress and the file going; once
/// they are done, how it went. A press opens the queue.
pub fn pill(s: &State, r: El) -> El {
    let n = batch::queued(s).count();
    if n == 0 {
        return r;
    }
    let active = s.batch.active();
    // Under 1280 points the top bar has no room for the file's name.
    let roomy = rune::memo::layout("root").is_none_or(|b| b[2] >= 1280.0);
    let base = row()
        .key("batch-pill")
        .role("button")
        .label("Convert queue")
        .help("The convert queue (Shift+Q)")
        .h(32.0)
        .pl(10.0)
        .pr(10.0)
        .gap(8.0)
        .items_center()
        .radius(8.0)
        .fill(PAL.raised)
        .hover(PAL.hover)
        .cursor(Cursor::Pointer)
        .on_press_tx(|s: &mut State, tx: &mut Tx| kit::act(s, tx, |s, _| batch::open_queue(s)));
    if active == 0 {
        let failed = batch::queued(s).filter(|r| matches!(r.state, RowState::Failed { .. })).count();
        let done = batch::queued(s).filter(|r| matches!(r.state, RowState::Done(_))).count();
        let (ic, c, what): (&'static rune::Icon, Color, String) = if failed > 0 { (&icons::ALERT, PAL.danger, format!("{failed} failed")) } else { (&*icons::CHECK, PAL.ok, format!("{done} converted")) };
        return r.child(base.border(1.0, PAL.border_strong).child(icon(ic, 14.0).color(c)).child(t(what, theme::CAPTION, PAL.text_2)));
    }
    let (done, total, frac) = s.batch.progress();
    let running = s.batch.rows.iter().find(|r| r.state == RowState::Running);
    let what = running.map(|r| r.file_name()).unwrap_or_else(|| "Waiting".into());
    r.child(
        base.border(1.0, PAL.accent.alpha(0.4))
            .child(icon(&icons::STACK, 15.0).color(PAL.accent_hi))
            .child(el().w(54.0).child(kit::bar(frac.clamp(0.0, 1.0), 5.0, PAL.accent, PAL.track)))
            .child(text(format!("{}/{}", done, total.max(1))).font(theme::TIME_SMALL).color(PAL.text))
            .child(if roomy { t(what, theme::CAPTION, PAL.text_3).truncate().max_w(160.0).shrink().min_w(0.0) } else { el() }),
    )
}
