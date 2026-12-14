//! The window chrome around the workspace: the top bar (brand, what is open, search, queue,
//! export) and the status strip (clips, total length, target). No step tabs: one workspace.

use hasami_core::duration;
use hasami_core::project::Merge;
use rune::{Cursor, El, TextStyle, Tx, el, icon, row, spacer};

use crate::icons;
use crate::kit::{self, t};
use crate::state::{Sheet, State};
use crate::theme::{self, PAL};

fn brand(s: &State, name: bool) -> El {
    let r = row().key("brand").gap(8.0).items_center().child(kit::app_icon(s, 32.0));
    if name { r.child(t("Hasami", TextStyle::new(15.0, 600.0).tracking(-0.1), PAL.text)) } else { r }
}

fn search(narrow: bool) -> El {
    row()
        .key("search")
        .role("button")
        .label("Search and commands")
        .w(if narrow { 150.0 } else { 230.0 })
        .h(32.0)
        .px(10.0)
        .gap(8.0)
        .items_center()
        .radius(8.0)
        .fill(PAL.field)
        .border(1.0, PAL.border)
        .hover(PAL.hover)
        .cursor(Cursor::Pointer)
        .on_press_tx(|s: &mut State, tx: &mut Tx| kit::act(s, tx, |s, _| crate::ui::palette::open(s)))
        .child(icon(&icons::SEARCH, 15.0).color(PAL.text_3))
        .help(kit::keys("Search every command (Ctrl+K)"))
        .child(t("Search…", theme::BODY, PAL.text_3).truncate().shrink().min_w(0.0))
        .child(spacer())
        .child(row().gap(3.0).child(kit::kbd("Ctrl")).child(kit::kbd("K")))
}

/// `lights`: where the macOS traffic lights end (`Cx::titlebar_inset`), 0 without them.
pub fn top_bar(s: &State, narrow: bool, root_w: f32, lights: f32) -> El {
    let empty = s.doc.sources.is_empty();
    // Stacked editor: the search is an icon.
    let compact = root_w < crate::ui::COMPACT_W;
    let tiny = root_w < 900.0;
    let pad = if compact { 10.0 } else { 16.0 };
    let mut r = row().key("top").w_full().h(theme::TOP_BAR_H).px(pad).gap(if compact { 8.0 } else { 14.0 }).items_center();
    if lights > 0.0 {
        r = r.pl(lights + pad);
    }
    // macOS: the bar is the title bar, so its empty parts drag the window.
    if cfg!(target_os = "macos") {
        r = r.window_drag();
    }
    r = r.child(brand(s, !tiny));
    if !empty {
        let n = s.doc.clips.len();
        let plural = |n: usize, w: &str| format!("{n} {w}{}", if n == 1 { "" } else { "s" });
        // The overview is about every file; the workspace about the open one.
        let title = if s.rv.open {
            format!("Export review · {}", plural(n, "clip"))
        } else if s.shows_overview() { format!("Library · {}", plural(s.doc.sources.len(), "video")) } else { format!("{} · {}", s.title(), plural(n, "clip")) };
        r = r.child(row().key("project").gap(8.0).items_center().shrink().min_w(0.0).child(kit::vdivider(18.0)).child(t(title, theme::LABEL, PAL.text_2).truncate().shrink().min_w(0.0)));
    }
    r = r.child(spacer());
    // A newer Hasami is out: a quiet pill (not on the first screen's narrowest sizes).
    if !tiny {
        r = crate::update::pill(s, r);
    }
    r = if compact { r.child(kit::icon_btn("search", &icons::SEARCH, &kit::keys("Search every command (Ctrl+K)"), PAL.text_2, |s, _| crate::ui::palette::open(s))) } else { r.child(search(narrow)) };
    // The convert queue: a press opens it.
    r = crate::ui::batch::pill(s, r);
    r = crate::ui::export::queue_pill(s, r);
    if !tiny {
        r = r.child(kit::icon_btn("keys", &icons::HELP, "Keyboard shortcuts (?)", PAL.text_2, |s, _| s.sheet = Sheet::Keys));
    }
    r = r.child(kit::icon_btn("settings", &icons::GEAR, &kit::keys("Settings (Ctrl+,)"), PAL.text_2, |s, _| crate::ui::settings::open(s)));
    // The review has its own Export in its footer.
    if !empty && !s.rv.open {
        let busy = s.x.progress_label();
        let help = kit::keys(if busy.is_some() { "Exporting. Open the export review (Ctrl+E)" } else { "Review the clips, then export (Ctrl+E)" });
        r = r.child(kit::primary("export", Some(&icons::DOWNLOAD), busy.as_deref().unwrap_or("Export"), None).help(help).on_press_tx(|s: &mut State, tx: &mut Tx| kit::act(s, tx, |s, _| s.open_review())));
    }
    r
}

/// The keys worth knowing now, one set for the whole window: marking a clip, a clip
/// selected, or nothing yet. (Every key is in the shortcuts sheet, `?`.)
fn key_hints(s: &State) -> Vec<(&'static [&'static str], String)> {
    // The grid editor, the sequence timeline and the panorama have keys of their own.
    if s.pano.is_some() {
        return vec![(&["1", "2"], "sharp / smooth".into()), (&["F"], "zoom".into()), (&["Ctrl", "S"], "save".into()), (&["Esc"], "back".into())];
    }
    if s.grid_ed.open.is_some() {
        return vec![(&["Space"], "play".into()), (&["V", "H"], "split".into()), (&["1", "9"], "clip".into()), (&["Esc"], "back".into())];
    }
    if s.seq.open.is_some() {
        return vec![(&["Space"], "play".into()), (&["X"], "leave out".into()), (&["1", "9"], "transition".into()), (&["Esc"], "back".into())];
    }
    // The overview and the review hide the timeline: its keys wait.
    if s.cur.is_none() || s.shows_overview() || s.rv.open {
        return Vec::new();
    }
    if s.pending_in.is_some() {
        return vec![(&["O"], "close the clip".into()), (&["I"], "move the in point".into())];
    }
    if s.sel.is_some() {
        return vec![(&["S"], "split".into()), (&["Del"], "delete".into()), (&["[", "]"], "prev / next".into()), (&["Ctrl", "E"], "export".into())];
    }
    let len = kit::secs_plain(s.x.settings.clip_len());
    vec![(&["I", "O"], "mark".into()), (&["B"], format!("{len} s")), (&["G"], "scene".into()), (&["⇧", "G"], "whole scene".into()), (&["W"], "whole video".into())]
}

fn hints_row(s: &State, max: usize) -> El {
    let mut r = row().key("key-hints").gap(12.0).items_center().shrink().min_w(0.0);
    for (keys, what) in key_hints(s).into_iter().take(max) {
        let mut h = row().gap(3.0).items_center();
        for k in keys {
            h = h.child(kit::kbd(k));
        }
        r = r.child(h.child(t(what, theme::CAPTION, PAL.text_3).ml(3.0)));
    }
    r
}

/// Beside the stacked editor's tabs: the first keys of the same set.
pub fn compact_hints(s: &State) -> El {
    hints_row(s, 2)
}

/// The strip's bar and length. With a length limit they show what the limit is compared with:
/// the longest file (separate files, grid) or the joined sequence; without one, the clips' sum.
fn length_budget(s: &State, compact: bool) -> (El, El) {
    let total = s.doc.total_len();
    let target = s.x.current().filter(|t| t.max_duration > 0.0 && !s.doc.clips.is_empty());
    let check = target.map(|t| crate::export::length_check(s, t));
    let over = check.as_ref().is_some_and(|c| c.is_over());
    let separate = check.as_ref().is_some_and(|c| c.merge == Merge::Separate);
    let mut segs = row().key("budget-bar").w(if compact { 110.0 } else { 200.0 }).h(6.0).gap(2.0).radius(3.0).clip_rounded(3.0).fill(PAL.track);
    let base = if over { PAL.danger } else { PAL.accent };
    let used = match &check {
        // One file against the limit.
        Some(c) if c.merge != Merge::Sequence => {
            segs = segs.child(el().grow(c.measured as f32).h_full().fill(base));
            c.measured
        }
        _ => {
            for c in &s.doc.clips {
                let colr = if Some(c.id) == s.sel { base } else { base.alpha(0.6) };
                segs = segs.child(el().grow(c.out_len() as f32).h_full().fill(colr));
            }
            total
        }
    };
    if let Some(c) = check.as_ref().filter(|c| c.limit > used) {
        segs = segs.child(el().grow((c.limit - used) as f32));
    }
    let mut x = row().key("length").gap(4.0).items_center();
    let (Some(c), Some(tg)) = (check, target) else {
        // No length limit: no bar to fill, just the length ("12.6 s").
        return (el(), x.child(t(kit::len_short(total), theme::TIME_SMALL, PAL.text)));
    };
    x = x.help(duration::explain(tg, c.merge));
    if let Some(w) = crate::export::length_warning(s, tg) {
        x = x.child(icon(&icons::ALERT, 13.0).color(PAL.danger)).child(t(w, theme::TIME_SMALL, PAL.danger));
        // Separate files name a clip: a press goes to it.
        if let Some(id) = c.too_long.first().and_then(|&(i, _)| s.doc.clips.get(i)).map(|c| c.id) {
            x = x.role("button").label("Select the clip that is too long").px(4.0).radius(5.0).hover(PAL.hover).cursor(Cursor::Pointer).on_press_tx(move |s: &mut State, tx: &mut Tx| {
                kit::act(s, tx, |s, _| {
                    s.sheet = Sheet::None;
                    s.overview = false;
                    s.open_clip(id);
                })
            });
        }
    } else {
        if separate {
            x = x.child(t("longest", theme::CAPTION, PAL.text_3));
        }
        x = x.child(t(duration::clock(c.measured), theme::TIME_SMALL, PAL.text)).child(t(format!("of {}", duration::clock(c.limit)), theme::TIME_SMALL, PAL.text_3));
    }
    (segs, x)
}

/// The bottom strip: the clips against the target, and the target.
pub fn status_strip(s: &State, narrow: bool, compact: bool) -> El {
    let (segs, length) = length_budget(s, compact);
    let n = s.doc.clips.len();
    let mut r = row()
        .key("status")
        .w_full()
        .h(36.0)
        .px(if compact { 12.0 } else { 18.0 })
        .gap(12.0)
        .items_center()
        .child(icon(&icons::CLAW, 14.0).color(PAL.text_3))
        .child(t(format!("{n} clip{}", if n == 1 { "" } else { "s" }), theme::LABEL, PAL.text_2))
        .child(segs)
        .child(length)
        .child(spacer());
    if !narrow && !key_hints(s).is_empty() {
        r = r.child(hints_row(s, 5)).child(kit::vdivider(18.0).mx(6.0));
    }
    r = r.child(messages_button(s));
    r = crate::ui::export::status_target(s, r);
    r
}

/// The bell: opens the recent messages. Unread ones put a small dot on it (a count in
/// orange read as a warning).
fn messages_button(s: &State) -> El {
    let unread = s.unread > 0;
    let mut bell = el().size(16.0, 16.0).child(icon(&icons::BELL, 15.0).color(if unread { PAL.text } else { PAL.text_3 }));
    if unread {
        bell = bell.child(el().absolute(10.0, -1.0).size(7.0, 7.0).radius(3.5).fill(PAL.accent).border(1.0, PAL.bg));
    }
    let help = if unread { format!("Recent messages ({} new)", s.unread.min(99)) } else { "Recent messages".to_string() };
    row()
        .key("messages")
        .role("button")
        .label("Recent messages")
        .help(help)
        .h(26.0)
        .px(7.0)
        .items_center()
        .radius(7.0)
        .hover(PAL.hover)
        .cursor(rune::Cursor::Pointer)
        .on_press_tx(|s: &mut State, tx: &mut rune::Tx| kit::act(s, tx, |s, _| s.open_messages()))
        .child(bell)
}
