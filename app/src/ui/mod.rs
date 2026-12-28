//! The window: one workspace. Top bar; the Sources column, the preview and
//! timeline, the inspector; the status strip; the Library overview over them when asked for or
//! when no source is open; the sheets and toasts over everything. Plus the keyboard map and the
//! per-frame poll.

pub mod batch;
pub mod chrome;
pub mod export;
pub mod grid_editor;
pub mod inspector;
pub mod menu_bar;
pub mod messages;
pub mod overview;
pub mod palette;
pub mod panorama;
pub mod preset_menu;
pub mod rail;
pub mod review;
pub mod sequence;
pub mod settings;
pub mod size;
pub mod stage;
pub mod targets;
pub mod timeline;
pub mod timeline_menu;
pub mod tlkit;
pub mod tips;

use std::path::PathBuf;

use rune::{Color, Cursor, Cx, El, Key, KeyEvent, TextStyle, Tx, col, el, icon, row, text};

use crate::icons;
use crate::kit::{self, t};
use crate::state::{Sheet, State, TOASTS_SHOWN, Toast, ToastKind};
use crate::theme::{self, PAL};

pub const GUTTER: f32 = 8.0;
/// Narrower than this, the editor stacks its panels.
pub const COMPACT_W: f32 = 1100.0;
/// The smallest window: a 1080p monitor turned portrait leaves room to spare.
pub const MIN_W: f32 = 720.0;
pub const MIN_H: f32 = 560.0;

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    if let Some(m) = &s.mock {
        return crate::mock::view(s, m, cx);
    }
    let scale = cx.env().scale.max(1.0);
    // The preview renders at its on-screen pixel size (never above the video's own).
    let stage_size = cx.layout_size("stage");
    if let (Some(p), Some([w, h])) = (&s.player, stage_size) {
        p.set_box((w * scale).round() as u32, (h * scale).round() as u32);
    }
    cx.focus_ring(2.0, 2.0, PAL.focus);
    // macOS: the menu bar follows the state (nothing headless).
    #[cfg(target_os = "macos")]
    menu_bar::sync(s);
    // Under 1280 points the side panels slim down and the chrome drops what it can spare.
    let root_w = cx.layout_size("root").map_or(1440.0, |[w, _]| w);
    let narrow = root_w < 1280.0;
    // Under 1100 points (a portrait monitor, half a screen) the editor stacks: preview,
    // timeline, then the library or the clip's inspector as tabs.
    let compact = root_w < COMPACT_W;
    // macOS draws the traffic lights over the window's top-left (Rune's full-size content), so
    // the top bar starts after them. 0 in full screen; Linux draws its own frame.
    let lights = if cfg!(target_os = "macos") { cx.titlebar_inset() } else { 0.0 };
    // The keys toggle the column by the window's width.
    s.root_w.set(root_w);
    let body = if s.is_home() {
        home(s, root_w, cx.layout_size("body").map_or(0.0, |[_, h]| h))
    } else if s.pano.is_some() {
        // The panorama covers the workspace too.
        panorama::page(s, cx)
    } else if s.seq.open.is_some() {
        // The sequence timeline covers the workspace (and the review it came from).
        sequence::page(s, cx)
    } else if s.grid_ed.open.is_some() {
        // So does the grid editor.
        grid_editor::page(s, cx)
    } else if s.rv.open {
        // The export review covers the workspace; the player stays loaded behind it.
        review::page(s, root_w)
    } else if s.shows_overview() {
        // Every source as a grid; also while no source is open (links only so far).
        col().key("body").w_full().grow(1.0).min_h(0.0).px(GUTTER).child(overview::overview(s, root_w))
    } else if compact {
        compact_body(s, cx, stage_size, root_w)
    } else {
        let centre = col().key("centre").grow(1.0).min_w(0.0).h_full().gap(GUTTER).child(stage::preview(s, stage_size, narrow)).child(kit::panel("tl-panel").w_full().h(timeline::PANEL_H).child(timeline::panel(s, cx)));
        row().key("body").w_full().grow(1.0).min_h(0.0).px(GUTTER).gap(GUTTER).child(rail::column(s, narrow, root_w)).child(centre).child(inspector::inspector(s, narrow))
    };
    let mut root = el()
        .key("root")
        .w_full()
        .h_full()
        .fill(PAL.bg)
        .on_drop_files(|s: &mut State, paths: &[PathBuf], tx: &mut Tx| {
            tx.instant();
            dropped(s, paths, &[]);
        })
        // A link dragged out of a browser (not on X11, where Rune takes only files).
        .on_drop_text(|s: &mut State, text: &str, tx: &mut Tx| {
            tx.instant();
            let (paths, links) = crate::uri_list::parse_uri_list(text);
            dropped(s, &paths, &links);
        })
        .on_window_focus(|s: &mut State, focused: bool, tx: &mut Tx| {
            tx.instant();
            s.focused = focused;
        })
        .on_drop_hover(|s: &mut State, hover: bool, tx: &mut Tx| {
            tx.instant();
            s.drop_hover = hover
        })
        .on_paste_content(|s: &mut State, c: &rune::ClipboardContent, tx: &mut Tx| {
            tx.instant();
            if !c.files().is_empty() {
                hasami_core::log::info(format!("paste: {} file(s)", c.files().len()));
                s.add_paths(c.files());
            } else if !s.paste_times(c.text()) {
                crate::download::paste(s, c.text());
            }
        })
        // A clicked button keeps the focus; the keys must still reach the editor.
        .on_key(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| on_key(s, ev, tx))
        .child({
            let frame = col().key("frame").w_full().h_full().child(chrome::top_bar(s, narrow, root_w, lights)).child(body);
            // The first screen has no clips to count.
            if s.is_home() { frame } else { frame.child(chrome::status_strip(s, narrow, compact)) }
        });
    root = match s.sheet {
        Sheet::None => root,
        Sheet::Export => root.child(scrim(export::sheet(s), false)),
        Sheet::Palette => root.child(scrim(palette::palette(s), true)),
        Sheet::Keys => root.child(scrim(palette::keys_sheet(), false)),
        Sheet::Settings => root.child(scrim(settings::sheet(s), false)),
        Sheet::Ask => root.child(scrim(export::question(s), false)),
        Sheet::Convert => root.child(scrim(batch::convert_sheet(s, root_w), false)),
        Sheet::Queue => root.child(scrim(batch::queue_sheet(s, root_w), false)),
        Sheet::Messages => root.child(scrim(messages::sheet(s), false)),
    };
    if s.find_menu && s.sheet == Sheet::None {
        root = root.child(timeline::find_menu(s));
    }
    if s.sheet == Sheet::None
        && let Some(m) = timeline_menu::overlay(s)
    {
        root = root.child(m);
    }
    if s.sheet == Sheet::None
        && let Some(m) = preset_menu::overlay(s)
    {
        root = root.child(m);
    }
    if s.toasts.iter().any(|t| toast_shows(s, t)) {
        root = root.child(toasts(s, root_w));
    }
    // A first-run tip, last of all so it sits over the panels (never over a sheet: it waits).
    for part in tips::overlay(s).into_iter().flatten() {
        root = root.child(part);
    }
    root
}

/// The stacked editor: the preview (as tall as the width allows, leaving the panes room), the
/// timeline, and the Sources list or the inspector at full width under a pane switch.
fn compact_body(s: &State, cx: &mut Cx<State>, stage_size: Option<[f32; 2]>, root_w: f32) -> El {
    use crate::state::Pane;
    const TABS_H: f32 = 34.0;
    const PANE_MIN: f32 = 240.0;
    const PREVIEW_MIN: f32 = 180.0;
    const TRANSPORT: f32 = 57.0;
    const CHROME_H: f32 = theme::TOP_BAR_H + 36.0;
    let inner_w = root_w - 2.0 * GUTTER;
    // Pure layout, no measured heights: the preview grows up to 16:9 at full width and the
    // pane keeps its minimum (a measured height would lag a frame and misplace the crop box).
    let preview_max = inner_w * 9.0 / 16.0 + TRANSPORT;
    // A short window (a small landscape one): everything keeps a usable height and the page
    // scrolls instead.
    let root_h = cx.layout_size("root").map_or(1000.0, |[_, h]| h);
    let short = root_h - CHROME_H < PREVIEW_MIN + timeline::PANEL_H + TABS_H + PANE_MIN + 4.0 * GUTTER;
    let library = s.pane == Pane::Sources;
    let clip_label = match s.sel_clip() {
        Some(c) if !c.label.trim().is_empty() => format!("Clip · {}", c.label.trim()),
        Some(c) => format!("Clip #{}", c.number),
        None => "Source".to_string(),
    };
    let tabs = row()
        .key("pane-tabs")
        .w_full()
        .h(TABS_H)
        .gap(8.0)
        .items_center()
        .child(kit::segmented_with("pane", &[&format!("Sources · {}", s.doc.sources.len()), &clip_label], Some(if library { 0 } else { 1 }), |s, i, _| {
            s.pane = if i == 0 { Pane::Sources } else { Pane::Clip };
        }))
        .child(kit::icon_btn("lib-overview", &icons::GRID, &kit::keys("Every video as a grid (Ctrl+L)"), PAL.text_2, |s, _| s.open_overview()))
        .child(rune::spacer())
        .child(chrome::compact_hints(s));
    let pane = if library { rail::rail(s, false, true).w_full() } else { inspector::pane(s) };
    let preview = col().key("centre").w_full().child(stage::preview(s, stage_size, inner_w < 900.0));
    let (preview, pane) = if short {
        (preview.h(240.0), pane.h(PANE_MIN + 140.0))
    } else {
        (preview.grow(100.0).min_h(PREVIEW_MIN).max_h(preview_max), pane.grow(1.0).min_h(PANE_MIN))
    };
    let stack = col().w_full().gap(GUTTER).child(preview).child(kit::panel("tl-panel").w_full().h(timeline::PANEL_H).child(timeline::panel(s, cx))).child(tabs).child(pane);
    let body = col().key("body").w_full().grow(1.0).min_h(0.0).px(GUTTER);
    if short {
        body.child(col().key("compact-scroll").w_full().grow(1.0).min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: false }).child(stack.pb(GUTTER)))
    } else {
        body.child(stack.grow(1.0).min_h(0.0))
    }
}

/// The dark veil behind a sheet; a press on it closes the sheet.
fn scrim(sheet: El, top: bool) -> El {
    let veil = el()
        .key("scrim")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::BLACK.alpha(0.62))
        .on_press_tx(|s: &mut State, tx: &mut Tx| kit::act(s, tx, |s, _| s.sheet = Sheet::None));
    let holder = col().key("sheet-holder").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).padding(24.0).items_center();
    let holder = if top { holder.pt(96.0) } else { holder.justify_center() };
    // The sheet swallows presses so they don't reach the veil.
    el().key("modal").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).child(veil).child(holder.child(sheet.transition(kit::rise()).on_press(|_: &mut State| {})))
}

fn hint(keys: &[&str], what: &str) -> El {
    let mut r = row().gap(4.0).items_center();
    for k in kit::key_order(keys) {
        r = r.child(kit::kbd(k));
    }
    r.child(t(what, theme::CAPTION, PAL.text_3).ml(4.0))
}

/// Files (and links) dropped on the window, wherever they land: files join the Library, a
/// link is pasted.
pub fn dropped(s: &mut State, paths: &[PathBuf], links: &[String]) {
    s.drop_hover = false;
    if !paths.is_empty() {
        s.add_paths(paths);
    }
    // Links dragged from a browser: the same as pasting them.
    if !links.is_empty() {
        crate::download::paste(s, &links.join("\n"));
    }
    if paths.is_empty() && links.is_empty() {
        hasami_core::log::info("drop: nothing to open in it");
        s.toast(ToastKind::Info, "Nothing to open in that drop", "Drop video files, or a web address (https://…).");
    }
}

/// The first screen: nothing loaded. One drop zone for videos (or a link); what to do with
/// them (cut clips, or convert them whole) is chosen in the Library.
fn home(s: &State, root_w: f32, body_h: f32) -> El {
    let hot = s.drop_hover;
    let stacked = root_w < 980.0;
    let mark = el().shadow(10.0, 40.0, PAL.accent.alpha(0.16)).radius(20.0).child(kit::app_icon(s, if stacked { 64.0 } else { 84.0 }));
    let zone = col()
        .key("drop-zone")
        .w_full()
        .max_w(760.0)
        .py(if stacked { 32.0 } else { 44.0 })
        .px(if stacked { 18.0 } else { 36.0 })
        .gap(16.0)
        .items_center()
        .radius(20.0)
        .gradient(if hot { PAL.accent.alpha(0.10) } else { PAL.surface }, PAL.bg)
        .border(1.5, if hot { PAL.accent } else { PAL.border_strong })
        .border_dash(8.0, 7.0)
        .child(el().size(56.0, 56.0).radius(16.0).center().fill(PAL.accent_soft).child(icon(&icons::FILM, 28.0).color(PAL.accent_hi)))
        .child(t("Drop or choose videos", theme::DISPLAY, PAL.text))
        .child(
            col()
                .w_full()
                .max_w(480.0)
                .child(text("They go to the Library. Open one to cut clips, or pick several (Select) and convert them whole.".to_string()).font(theme::BODY.lh(19.0)).color(PAL.text_2).wrap().align(rune::Align::Center).w_full()),
        )
        .child(
            row()
                .gap(8.0)
                .mt(4.0)
                .items_center()
                // With the resume card up, Resume is the one primary button.
                .child(if s.resume.is_some() { kit::ghost("open", Some(&icons::PLUS), "Choose videos…") } else { kit::primary("open", Some(&icons::PLUS), "Choose videos…", None) }.h(38.0).help(kit::keys("Open video files (Ctrl+O)")).on_press_tx(|s: &mut State, tx: &mut Tx| kit::act(s, tx, |s, tx| s.open_dialog(tx))))
                .child(kit::ghost_btn("open-folder", Some(&icons::FOLDER), "Folder…", |s, tx| s.open_folder_dialog(tx)).help(kit::keys("Every video in a folder (Ctrl+Shift+O)"))),
        )
        .child(row().w_full().max_w(480.0).mt(6.0).gap(10.0).items_center().child(kit::divider().grow(1.0).w(0.0)).child(t("or paste a link", theme::CAPTION, PAL.text_3)).child(kit::divider().grow(1.0).w(0.0)))
        .child(el().w_full().max_w(480.0).child(crate::download::link_field_big(s)));
    let hints = row().gap(22.0).flex_wrap().justify_center().child(hint(&["Ctrl", "V"], "paste anywhere")).child(hint(&["I", "O"], "mark a clip")).child(hint(&["W"], "clip the whole video")).child(hint(&["Ctrl", "⇧", "B"], "convert whole"));
    let mut inner = col().key("home").w_full().px(if stacked { 14.0 } else { 32.0 }).py(24.0).gap(20.0).items_center().child(mark);
    if let Some(r) = &s.resume {
        inner = inner.child(resume_card(r, stacked));
    }
    inner = inner.child(zone).child(hints);
    if !s.recent.is_empty() {
        inner = inner.child(recent(s));
    }
    if let Some(e) = &s.no_libmpv {
        inner = inner.child(
            row()
                .max_w(820.0)
                .px(14.0)
                .py(10.0)
                .gap(10.0)
                .items_center()
                .radius(10.0)
                .fill(PAL.danger.alpha(0.10))
                .border(1.0, PAL.danger.alpha(0.4))
                .child(icon(&icons::ALERT, 16.0).color(PAL.danger))
                .child(text(format!("The preview can't start: {e}. Install mpv ({}).", hasami_core::tools::install_hint("mpv"))).font(theme::LABEL).color(PAL.text).wrap()),
        );
    }
    if s.tools.ffmpeg.is_none() || s.tools.ffprobe.is_none() {
        inner = inner.child(
            row()
                .max_w(820.0)
                .px(14.0)
                .py(10.0)
                .gap(10.0)
                .items_center()
                .radius(10.0)
                .fill(PAL.danger.alpha(0.10))
                .border(1.0, PAL.danger.alpha(0.4))
                .child(icon(&icons::ALERT, 16.0).color(PAL.danger))
                .child(text("ffmpeg isn't installed: Hasami needs ffmpeg and ffprobe to read and export videos.".to_string()).font(theme::LABEL).color(PAL.text).wrap()),
        );
    }
    // Centred when it fits, scrolling when the window is short.
    col().key("body").w_full().grow(1.0).min_h(0.0).child(col().key("home-scroll").scroll(rune::ScrollSpec { stick_bottom: false }).grow(1.0).child(col().w_full().min_h(body_h).justify_center().child(inner)))
}

/// The last session, offered above the drop zone: nothing comes back by itself.
fn resume_card(r: &crate::state::Resume, stacked: bool) -> El {
    let count = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
    let mut title = format!("Resume: {}, {}", count(r.doc.sources.len(), "video"), count(r.doc.clips.len(), "clip"));
    if let Some(since) = r.saved.and_then(|t| t.elapsed().ok()) {
        title.push_str(&format!(" · {}", hasami_core::session::ago(since)));
    }
    let names: Vec<String> = r.doc.sources.iter().take(3).filter_map(|x| x.path.file_name()).map(|n| n.to_string_lossy().into_owned()).collect();
    let more = r.doc.sources.len().saturating_sub(names.len());
    let names = if more > 0 { format!("{} and {more} more", names.join(", ")) } else { names.join(", ") };
    let text_col = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(3.0)
        .child(t(title, theme::SECTION, PAL.text).truncate())
        .child(t(names, theme::CAPTION, PAL.text_2).truncate())
        .child(text("A new video starts fresh; this session stays in Recent.".to_string()).font(theme::CAPTION).color(PAL.text_3).wrap());
    let buttons = row()
        .gap(8.0)
        .items_center()
        .child(kit::primary("resume", None, "Resume", None).h(34.0).on_press_tx(|s: &mut State, tx: &mut Tx| kit::act(s, tx, |s, _| s.resume_session())))
        .child(kit::ghost_btn("start-fresh", None, "New session", |s, _| s.leave_resume()));
    let card = if stacked { col().gap(12.0).child(text_col.w_full()).child(buttons) } else { row().gap(16.0).items_center().child(el().size(40.0, 40.0).radius(12.0).center().fill(PAL.accent_soft).child(icon(&icons::LAYERS, 20.0).color(PAL.accent_hi))).child(text_col).child(buttons) };
    card.key("resume-card").w_full().max_w(760.0).padding(16.0).radius(16.0).fill(PAL.surface).border(1.0, PAL.accent.alpha(0.45))
}

/// The last things opened, under the drop zone: one press brings a project or a video back.
fn recent(s: &State) -> El {
    let mut list = row().key("recent").w_full().max_w(820.0).flex_wrap().gap(8.0);
    for (i, p) in s.recent.iter().take(6).enumerate() {
        let project = p.extension().is_some_and(|e| e == "hasami");
        let kind = if hasami_core::session::is_session(p) { "Earlier session" } else { "Project" };
        let name = p.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let folder = p.parent().map(kit::home_short).unwrap_or_default();
        let path = p.clone();
        let ic: &'static rune::Icon = if project { &icons::LAYERS } else { &icons::FILM };
        list = list.child(
            row()
                .key(format!("recent-{i}"))
                .role("button")
                .label(name.clone())
                .help(kit::home_short(p))
                .w(267.0)
                .h(52.0)
                .px(12.0)
                .gap(10.0)
                .items_center()
                .radius(12.0)
                .fill(PAL.surface)
                .border(1.0, PAL.border)
                .hover(PAL.hover)
                .press(PAL.press)
                .press_scale(0.98)
                .cursor(Cursor::Pointer)
                .on_press_tx(move |s: &mut State, tx: &mut Tx| {
                    tx.instant();
                    s.open_recent(&path);
                })
                .child(el().size(30.0, 30.0).radius(8.0).center().fill(if project { PAL.accent_soft } else { Color::WHITE.alpha(0.06) }).child(icon(ic, 15.0).color(if project { PAL.accent_hi } else { PAL.text_2 })))
                .child(col().grow(1.0).min_w(0.0).gap(2.0).child(t(name, theme::LABEL, PAL.text).truncate()).child(t(if project { format!("{kind} · {folder}") } else { folder }, theme::CAPTION, PAL.text_3).truncate())),
        );
    }
    col().w_full().max_w(820.0).gap(10.0).child(kit::overline("Recent")).child(list)
}

fn toast_action(key: String, ic: &'static rune::Icon, label: &str, f: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    row()
        .key(key)
        .role("button")
        .label(label.to_string())
        .h(26.0)
        .px(9.0)
        .gap(6.0)
        .items_center()
        .radius(7.0)
        .fill(Color::WHITE.alpha(0.07))
        .hover(PAL.hover)
        .press(PAL.press)
        .cursor(Cursor::Pointer)
        .on_press_tx(move |s: &mut State, tx: &mut Tx| {
            tx.instant();
            f(s, tx)
        })
        .child(icon(ic, 13.0).color(PAL.text_2))
        .child(t(label, theme::CAPTION, PAL.text))
}

/// Finished exports stay until dismissed, so under a sheet they wait: they must not cover its
/// buttons. Passing messages show over everything.
fn toast_shows(s: &State, t: &Toast) -> bool {
    // The Messages panel lists them all: no toast on top of it.
    t.shown && s.sheet != Sheet::Messages && (s.sheet == Sheet::None || t.until.is_some())
}

/// The toasts that are drawn: the newest [`TOASTS_SHOWN`]; and how many more wait in Messages.
fn visible_toasts(s: &State) -> (Vec<&Toast>, usize) {
    let all: Vec<&Toast> = s.toasts.iter().filter(|t| toast_shows(s, t)).collect();
    let hidden = all.len().saturating_sub(TOASTS_SHOWN);
    (all[hidden..].to_vec(), hidden)
}

/// Toast width: inside the inspector column on a wide window (so the preview and the timeline
/// stay clear), the window's width less the margins on a small one.
const TOAST_W: f32 = 300.0;

/// One line in the status strip's row (a sheet is open, and covers the middle of the window):
/// the newest message, without buttons. Messages has the rest once the sheet is closed.
fn toast_line(s: &State, root_w: f32) -> El {
    let (shown, _) = visible_toasts(s);
    let Some(toast) = shown.last() else { return el() };
    let id = toast.id;
    let (ic, tint) = kit::kind_look(toast.kind);
    let mut line = row()
        .key(format!("toast-{id}"))
        .transition(kit::rise())
        .pin(Some(12.0), None, None, Some(4.0))
        .w((root_w - 24.0).min(560.0))
        .h(28.0)
        .px(10.0)
        .gap(8.0)
        .items_center()
        .radius(14.0)
        .fill(PAL.raised)
        .border(1.0, tint.alpha(0.55))
        .shadow(8.0, 28.0, Color::BLACK.alpha(0.55))
        .child(icon(ic, 14.0).color(tint))
        .child(t(toast.title.clone(), TextStyle::new(13.0, 600.0), PAL.text).truncate());
    if !toast.detail.is_empty() {
        line = line.child(el().grow(1.0).min_w(0.0).child(t(toast.detail.clone(), theme::CAPTION, PAL.text_2).truncate()));
    }
    line.child(kit::icon_button("toast-x", &icons::CLOSE, 20.0, PAL.text_3).on_press_tx(move |s: &mut State, tx: &mut Tx| {
        if s.x.settings.reduce_motion {
            tx.instant();
        }
        s.toasts.retain(|t| t.id != id);
    }))
}

/// Top right, under the top bar: the timeline, the preview and its transport are never covered
/// (only the top of the inspector, which is a form). Under a sheet: one line in the status
/// strip's row, clear of the sheet's buttons. Two at most; a chip counts the rest, which
/// Messages keeps.
fn toasts(s: &State, root_w: f32) -> El {
    if s.sheet != Sheet::None {
        return toast_line(s, root_w);
    }
    let (shown, hidden) = visible_toasts(s);
    let w = TOAST_W.min(root_w - 32.0);
    let mut stack = col().key("toasts").w(w).gap(8.0).pin(None, Some(64.0), Some(16.0), None);
    if hidden > 0 {
        stack = stack.child(
            row()
                .key("toasts-more")
                .role("button")
                .label("Open the recent messages")
                .h(26.0)
                .px(10.0)
                .items_center()
                .radius(13.0)
                .fill(PAL.raised)
                .border(1.0, PAL.border_strong)
                .hover(PAL.hover)
                .cursor(Cursor::Pointer)
                .on_press_tx(|s: &mut State, tx: &mut Tx| {
                    tx.instant();
                    s.open_messages();
                })
                .child(t(format!("{hidden} more in Messages"), theme::CAPTION, PAL.text_2)),
        );
    }
    for toast in shown {
        let id = toast.id;
        let (ic, tint) = kit::kind_look(toast.kind);
        let mut head = row().gap(6.0).items_center().child(t(toast.title.clone(), TextStyle::new(13.0, 600.0), PAL.text).truncate());
        if toast.count > 1 {
            head = head.child(t(format!("×{}", toast.count), theme::CAPTION, PAL.text_3));
        }
        let mut body = col().grow(1.0).min_w(0.0).gap(3.0).child(head);
        if !toast.detail.is_empty() {
            body = body.child(text(toast.detail.clone()).font(theme::CAPTION).color(PAL.text_2).wrap().max_lines(4));
        }
        if let Some(file) = &toast.file {
            let (f1, f2, f3) = (file.clone(), file.clone(), file.clone());
            body = body.child(
                row()
                    .gap(6.0)
                    .mt(6.0)
                    .child(toast_action(format!("reveal-{id}"), &icons::FOLDER, "Show file", move |s, _| crate::export::reveal(s, &f1)))
                    .child(toast_action(format!("copy-{id}"), &icons::CLIPBOARD, "Copy", move |s, tx| crate::export::copy_file(s, tx, &f2)))
                    .child(toast_action(format!("open-{id}"), &icons::EXTERNAL, "Open", move |s, _| crate::export::open_path(s, &f3))),
            );
        }
        if !toast.files.is_empty() {
            let mut names = col().w_full().mt(3.0).gap(1.0);
            for n in crate::export::listed(&toast.files, 4) {
                names = names.child(t(n, theme::CAPTION, PAL.text_3).truncate());
            }
            let (f1, f2) = (toast.files.clone(), toast.files.clone());
            let mut buttons = row().gap(6.0).mt(6.0).child(toast_action(format!("folder-{id}"), &icons::FOLDER, "Open folder", move |s, _| crate::export::show_folder(s, f1.clone())));
            if toast.copy_files {
                buttons = buttons.child(toast_action(format!("copyall-{id}"), &icons::CLIPBOARD, "Copy", move |s, tx| crate::export::copy_files(s, tx, &f2)));
            }
            body = body.child(names).child(buttons);
        }
        // The actions of a passing message: Show, Undo (while it still undoes that edit), Show file.
        let mut actions = row().gap(6.0).mt(6.0);
        if !toast.show.is_empty() {
            let ids = toast.show.clone();
            actions = actions.child(toast_action(format!("show-{id}"), &icons::TARGET, "Show", move |s, _| s.show_clips(&ids)));
        }
        if s.can_undo_toast(toast) {
            actions = actions.child(toast_action(format!("undo-{id}"), &icons::UNDO, "Undo", move |s, _| {
                s.toasts.retain(|t| t.id != id);
                s.undo();
            }));
        }
        if let Some(file) = &toast.reveal {
            let f = file.clone();
            actions = actions.child(toast_action(format!("showfile-{id}"), &icons::FOLDER, "Show file", move |s, _| crate::export::reveal(s, &f)));
        }
        if !toast.show.is_empty() || s.can_undo_toast(toast) || toast.reveal.is_some() {
            body = body.child(actions);
        }
        stack = stack.child(
            row()
                .key(format!("toast-{id}"))
                .transition(kit::rise())
                .w_full()
                .padding(12.0)
                .gap(10.0)
                .items_start()
                .radius(12.0)
                .fill(PAL.raised)
                .border(1.0, tint.alpha(0.45))
                .shadow(8.0, 28.0, Color::BLACK.alpha(0.55))
                .child(icon(ic, 16.0).color(tint).mt(1.0))
                .child(body)
                .child(kit::icon_button("toast-x", &icons::CLOSE, 22.0, PAL.text_3).on_press_tx(move |s: &mut State, tx: &mut Tx| {
                    if s.x.settings.reduce_motion {
                        tx.instant();
                    }
                    s.toasts.retain(|t| t.id != id);
                })),
        );
    }
    stack
}

/// The keyboard map (docs/UI.md §5.3). Text fields take their own keys first.
pub fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let before = s.sheet;
    let handled = key_action(s, ev, tx);
    // A sheet coming or going fades; everything else a key does lands at once.
    if s.sheet != before && !s.x.settings.reduce_motion {
        tx.animated();
    }
    handled
}

/// The keys that still act while the overview shows: commands with Ctrl, Esc, `?`, the
/// queue (`Shift+Q`). The cutting keys wait for the workspace.
fn overview_key(ev: &KeyEvent) -> bool {
    match &ev.key {
        Key::Escape | Key::Command(_) => true,
        Key::Enter => ev.mods.cmd,
        Key::Text(k) => k == "?" || (k == "Q" && ev.mods.shift),
        _ => false,
    }
}

fn key_action(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let (shift, cmd) = (ev.mods.shift, ev.mods.cmd);
    // Sheets first: Esc closes, Ctrl+Enter starts the export.
    if s.sheet != Sheet::None {
        let handled = match &ev.key {
            Key::Escape => {
                s.sheet = Sheet::None;
                true
            }
            // G: the grid editor, when the export is a grid.
            Key::Text(k) if s.sheet == Sheet::Export && s.doc.merge == hasami_core::project::Merge::Grid && k.eq_ignore_ascii_case("g") && !cmd => {
                grid_editor::open(s);
                true
            }
            // S: the sequence timeline, when the export is one sequence.
            Key::Text(k) if s.sheet == Sheet::Export && s.doc.merge == hasami_core::project::Merge::Sequence && k.eq_ignore_ascii_case("s") && !cmd => {
                sequence::open(s);
                true
            }
            // The default preset is picked: on to the review.
            Key::Enter if s.sheet == Sheet::Export => {
                s.sheet = Sheet::None;
                s.open_review();
                true
            }
            Key::Enter if s.sheet == Sheet::Convert => {
                crate::batch::go(s);
                true
            }
            // Plain Enter keeps the files and adds a number. `Ctrl+Enter` pressed twice must
            // not answer anything.
            Key::Enter if s.sheet == Sheet::Ask && !cmd => {
                crate::export::answer(s, crate::export::Answer::Number);
                true
            }
            Key::Command('k') => {
                s.sheet = Sheet::None;
                true
            }
            Key::Text(k) if k == "?" && s.sheet == Sheet::Keys => {
                s.sheet = Sheet::None;
                true
            }
            _ => false,
        };
        if handled {
            tx.instant();
        }
        // A sheet is modal: the editor's keys don't act under it.
        return true;
    }
    // The panorama page takes every key while it shows.
    if s.pano.is_some() {
        if crate::panorama::on_key(s, ev, tx) {
            tx.instant();
            return true;
        }
        return !matches!(ev.key, Key::Command('k' | ',' | 'q'));
    }
    // The sequence timeline takes every key while it shows: the workspace's keys would act
    // out of sight.
    if s.seq.open.is_some() {
        if sequence::on_key(s, ev) {
            tx.instant();
            return true;
        }
        return !matches!(ev.key, Key::Command('k' | ',' | 'q'));
    }
    // So does the grid editor.
    if s.grid_ed.open.is_some() {
        if grid_editor::on_key(s, ev) {
            tx.instant();
            return true;
        }
        return !matches!(ev.key, Key::Command('k' | ',' | 'q'));
    }
    // The preset menu: Esc closes it.
    if s.rv.menu.is_some() && matches!(ev.key, Key::Escape) {
        s.rv.menu = None;
        tx.instant();
        return true;
    }
    if s.rv.open
        && let Some(done) = review_key(s, ev)
    {
        if done {
            tx.instant();
        }
        return done;
    }
    // Esc closes the tip on screen first.
    if matches!(ev.key, Key::Escape) && s.tip_drawn.get().is_some() {
        crate::tips::got_it(s);
        tx.instant();
        return true;
    }
    // The overview hides the timeline: its editing keys would act out of sight.
    if s.shows_overview() && !overview_key(ev) {
        return false;
    }
    let handled = match &ev.key {
        Key::Text(k) if !cmd && !ev.mods.alt => match k.as_str() {
            " " => {
                s.toggle_play();
                true
            }
            "k" | "K" => {
                s.shuttle_stop();
                true
            }
            "l" | "L" => {
                s.shuttle(false);
                true
            }
            "j" | "J" => {
                s.shuttle(true);
                true
            }
            "," | "<" => {
                s.frame_step(false);
                true
            }
            "." | ">" => {
                s.frame_step(true);
                true
            }
            "i" | "I" => {
                s.mark_in();
                true
            }
            "o" | "O" => {
                s.mark_out();
                true
            }
            "v" | "V" => {
                s.mark_range();
                true
            }
            "r" | "R" => {
                s.random_source();
                true
            }
            "b" | "B" => {
                s.add_clip_here();
                true
            }
            "w" | "W" => {
                s.clip_whole();
                true
            }
            "g" | "G" if shift => {
                crate::analysis::clip_whole_scene(s);
                true
            }
            "g" | "G" => {
                crate::analysis::clip_this_scene(s);
                true
            }
            "s" | "S" | "c" | "C" => {
                s.split_here();
                true
            }
            "d" | "D" => {
                s.delete_selected();
                true
            }
            "p" | "P" => {
                s.toggle_loop();
                true
            }
            "m" | "M" => {
                if shift { s.toggle_mute() } else { crate::analysis::toggle_marker(s) }
                true
            }
            "n" | "N" => {
                s.snap = !s.snap;
                true
            }
            "[" => {
                s.step_clip(false);
                true
            }
            "]" => {
                s.step_clip(true);
                true
            }
            // Shift+Q: the convert queue.
            "Q" if shift => {
                crate::batch::open_queue(s);
                true
            }
            "q" | "Q" => {
                s.step_source(false);
                true
            }
            "e" | "E" => {
                s.step_source(true);
                true
            }
            "+" | "=" => {
                s.zoom_step(true);
                true
            }
            "-" | "_" => {
                s.zoom_step(false);
                true
            }
            "\\" => {
                s.fit();
                true
            }
            "|" => {
                s.fit_clip();
                true
            }
            "?" => {
                s.sheet = Sheet::Keys;
                true
            }
            _ => false,
        },
        Key::Command('k') => {
            palette::open(s);
            true
        }
        Key::Command(',') => {
            settings::open(s);
            true
        }
        Key::Command('o') => {
            if shift { s.open_folder_dialog(tx) } else { s.open_dialog(tx) }
            true
        }
        Key::Command('b') if shift => {
            crate::batch::convert_picked(s);
            true
        }
        // The Sources column: shown or folded (on a stacked window, the pane switch).
        Key::Command('b') => {
            s.toggle_column();
            true
        }
        // The Library overview: every source as a grid.
        Key::Command('l') => {
            s.toggle_overview();
            true
        }
        Key::Command('s') => {
            s.save_project(tx);
            true
        }
        Key::Command('z') => {
            if shift { s.redo() } else { s.undo() }
            true
        }
        Key::Command('y') => {
            s.redo();
            true
        }
        // Clips as browser tabs: Ctrl+W closes, Ctrl+Shift+T reopens, Ctrl+Tab walks. They are
        // not the plain `W` (clip the whole video), and Ctrl+W never closes the window.
        Key::Command('w') if !shift => {
            s.close_selected();
            true
        }
        Key::Command('t') if shift => {
            s.reopen_closed();
            true
        }
        Key::Tab if ev.mods.ctrl || cmd => {
            s.step_clip(!shift);
            true
        }
        Key::Command('d') => {
            s.duplicate_selected();
            true
        }
        // In the overview (or Select mode) every source; in the workspace every clip.
        Key::Command('a') => {
            if s.shows_overview() || s.select_mode { s.pick_all_sources() } else { s.select_all() }
            true
        }
        Key::Command('r') => {
            s.turn_clip(!shift);
            true
        }
        Key::Command('e') => {
            s.open_review();
            true
        }
        Key::Enter if cmd => {
            s.open_review();
            true
        }
        Key::Left if cmd => {
            s.seek_edge(false);
            true
        }
        Key::Right if cmd => {
            s.seek_edge(true);
            true
        }
        Key::Left => {
            if !s.nudge(false, shift) {
                if shift { s.seek_by(-1.0) } else { s.frame_step(false) }
            }
            true
        }
        Key::Right => {
            if !s.nudge(true, shift) {
                if shift { s.seek_by(1.0) } else { s.frame_step(true) }
            }
            true
        }
        Key::Home => {
            s.seek_to_start();
            true
        }
        Key::End => {
            s.seek_to_end();
            true
        }
        Key::Delete | Key::Backspace => {
            s.delete_selected();
            true
        }
        Key::Escape => {
            if s.find_menu {
                s.find_menu = false;
            } else if timeline_menu::close(s) {
                // The right-click menu: closed.
            } else if crate::analysis::cancel_scene_search(s) {
                // G was looking for the scene: stopped.
            } else if s.crop_edit {
                s.toggle_crop_edit();
            } else if s.armed.take().is_some() {
                // The arrows step frames again; the clip stays selected.
            } else if !s.also.is_empty() {
                s.also.clear();
            } else if !s.picked.is_empty() || s.select_mode {
                s.picked.clear();
                s.select_mode = false;
            } else if s.overview && s.cur_source().is_some() {
                // The overview goes; the open video is back.
                s.close_overview();
            } else if s.pending_in.take().is_none() {
                s.select(None);
            }
            tx.blur();
            true
        }
        _ => false,
    };
    if handled {
        tx.instant();
    }
    handled
}

/// The review's keys (`None`: not the review's, the usual map runs): the arrows walk the
/// rows, Space plays, Enter edits, Ctrl+Enter exports, Ctrl+A picks every row, Esc lets go of
/// the picked rows, then closes. The cutting keys wait for the workspace.
fn review_key(s: &mut State, ev: &KeyEvent) -> Option<bool> {
    let cmd = ev.mods.cmd;
    let order = || crate::review::table(s).order();
    Some(match &ev.key {
        Key::Escape => {
            if s.rv.picked.len() > 1 {
                s.rv.picked.clear();
            } else {
                s.close_review();
            }
            true
        }
        Key::Up | Key::Down => {
            let o = order();
            s.review_step(matches!(ev.key, Key::Down), &o);
            true
        }
        Key::Enter if cmd => {
            s.review_export();
            true
        }
        Key::Enter => {
            if let Some(id) = s.rv.focus {
                s.review_edit(id);
            }
            true
        }
        Key::Command('a') => {
            s.rv.picked = order();
            true
        }
        Key::Command('e') => {
            s.close_review();
            true
        }
        Key::Text(k) if k == " " => {
            s.toggle_play();
            true
        }
        Key::Text(k) if k.eq_ignore_ascii_case("g") && !cmd && s.doc.merge == hasami_core::project::Merge::Grid => {
            grid_editor::open(s);
            true
        }
        Key::Text(k) if k.eq_ignore_ascii_case("s") && !cmd && s.doc.merge == hasami_core::project::Merge::Sequence => {
            sequence::open(s);
            true
        }
        // Ticks with the keyboard: X on the focused row (or the picked ones).
        Key::Text(k) if k.eq_ignore_ascii_case("x") && !cmd => {
            if let Some(id) = s.rv.focus {
                s.review_tick(id);
            }
            true
        }
        _ if overview_key(ev) => return None,
        _ => false,
    })
}

/// A window's `Runtime` for tests, made as the app's own window makes it: a bare `Runtime::new`
/// animates every change, while a window lands what no click or key caused (see `poll`).
#[cfg(test)]
pub(crate) fn test_runtime(s: State, size: (f32, f32)) -> rune::Runtime<State> {
    let spec = rune::AppSpec { poll: Some(poll), on_key: Some(on_key), ..rune::AppSpec::new("Hasami", size, crate::init, view) };
    let mut rt = rune::App::new(spec).headless_runtime(size, rune::Env { system_dark: true, scale: 1.0 });
    rt.state = s;
    rt
}

/// Before each frame: lands a resting scrub on its exact frame and expires toasts.
pub fn poll(s: &mut State, t: f64, tx: &mut Tx) -> bool {
    // What appears by itself (a toast, a tip) keeps its rise and fade: Rune lands a change no
    // click or key in the window caused unless it is asked to move. An `instant()` still wins.
    tx.animated();
    if s.scrub.is_some() {
        s.scrub_rest();
    }
    sequence::poll(s);
    grid_editor::poll(s);
    // The timeline's glide: one step per frame until it lands.
    let glided = s.step_view(t);
    // Pictures for the zoom, when the strip is too sparse (asked once per new window).
    let tw = crate::ui::timeline::tile_w(s.cur.and_then(|c| s.media.get(&c)));
    crate::detail::want(s, tw);
    if s.view_goal.is_some() {
        tx.wake_after(std::time::Duration::from_millis(4));
    }
    if glided {
        tx.instant();
    }
    // Toasts enter and leave here, in their own commit, so they can rise and fade whatever
    // the commit that made them was doing.
    let changed = !s.toasts.is_empty() && (s.show_toasts() | s.expire_toasts());
    if let Some(d) = s.next_expiry() {
        tx.wake_after(d);
    }
    if changed && s.x.settings.reduce_motion {
        tx.instant();
    }
    // A restored session puts the Sources column back where it was.
    if let Some(y) = s.scroll_goal.take() {
        tx.scroll_to_y("rail-scroll", y);
        tx.scroll_to_y("strip-scroll", y);
    }
    // A tip whose job the user did on their own goes without being shown.
    let tip_gone = crate::tips::retire(s);
    changed || glided || tip_gone
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::Live2;
    use std::sync::Arc;

    fn state() -> State {
        let mut s = State::new(rune::NativeSurface::new(), Arc::new(Live2::new()));
        s.tools.ffmpeg = Some("/nonexistent/ffmpeg".into());
        s.tools.ffprobe = Some("/nonexistent/ffprobe".into());
        s
    }

    /// Wherever they land, dropped files join the Library; one opens in the workspace, more
    /// open the overview to be picked.
    #[test]
    fn drops_go_to_the_library() {
        let dir = std::env::temp_dir().join(format!("hasami-ui-drop-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.mp4"), dir.join("b.mp4"));
        std::fs::write(&a, b"x").unwrap();
        std::fs::write(&b, b"x").unwrap();
        let mut s = state();
        s.drop_hover = true;
        dropped(&mut s, std::slice::from_ref(&a), &[]);
        assert_eq!((s.doc.sources.len(), s.shows_overview(), s.drop_hover, s.batch.rows.len()), (1, false, false, 0));
        let mut s = state();
        dropped(&mut s, &[a.clone(), b.clone()], &[]);
        assert_eq!((s.doc.sources.len(), s.shows_overview(), s.batch.rows.len()), (2, true, 0));
        // A folder: its videos.
        let mut s = state();
        dropped(&mut s, std::slice::from_ref(&dir), &[]);
        assert_eq!(s.doc.sources.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A link dragged out of a browser gets its card; text with neither a link nor a path says so.
    #[test]
    fn a_dropped_link_gets_a_card() {
        let mut rt = test_runtime(state(), (1440.0, 900.0));
        rt.frame(0.0);
        rt.drop_text("https://example.org/v/1", Some((700.0, 450.0)));
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.dl.cards.iter().map(|c| c.url.as_str()).collect::<Vec<_>>(), ["https://example.org/v/1"]);
        assert!(rt.state.doc.sources.is_empty() && !rt.state.drop_hover);
        rt.drop_text("just words", Some((700.0, 450.0)));
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        assert_eq!((rt.state.dl.cards.len(), rt.state.toasts.last().map(|t| t.title.as_str())), (1, Some("Nothing to open in that drop")));
    }

    /// What appears by itself rises and fades, in a window as in a bare `Runtime`.
    #[test]
    fn a_toast_nobody_clicked_for_fades() {
        let mut rt = test_runtime(state(), (1440.0, 900.0));
        rt.frame(0.0);
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        rt.update(|s, _| {
            s.toast(ToastKind::Ok, "Exported", "");
        });
        let key = format!("toast-{}", rt.state.toasts[0].id);
        let opacity = |rt: &rune::Runtime<State>| rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key.as_str())).map(|e| e.opacity);
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        let first = opacity(&rt).expect("the toast is there");
        assert!(first < 0.9, "it fades in, not at once ({first})");
        for _ in 0..60 {
            rt.frame(1.0 / 60.0);
        }
        assert!(opacity(&rt).is_some_and(|o| o > 0.99), "then it stays ({:?})", opacity(&rt));
        rt.update(|s, _| s.toasts[0].until = Some(std::time::Instant::now()));
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        assert!(opacity(&rt).is_some_and(|o| o < 1.0), "it fades out, not at once ({:?})", opacity(&rt));
    }
}
