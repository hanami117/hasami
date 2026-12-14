//! The command palette (Ctrl+K) and the shortcut sheet (?): one table of commands feeds both.

use rune::{Color, Cursor, El, Key, KeyEvent, ScrollSpec, Tx, col, el, icon, row, spacer, text_input};

use crate::icons;
use crate::kit::{self, t};
use crate::state::{Sheet, State};
use crate::theme::{self, PAL};

pub struct Command {
    pub group: &'static str,
    pub name: &'static str,
    /// Key caps, as shown.
    pub keys: &'static [&'static str],
    pub run: fn(&mut State, &mut Tx),
}

macro_rules! cmd {
    ($g:literal, $n:literal, [$($k:literal),*], $f:expr) => {
        Command { group: $g, name: $n, keys: &[$($k),*], run: $f }
    };
}

pub const COMMANDS: &[Command] = &[
    cmd!("Move around", "Play / pause", ["Space"], |s, _| s.toggle_play()),
    cmd!("Move around", "Back / stop / forward", ["J", "K", "L"], |s, _| s.shuttle(false)),
    cmd!("Move around", "Previous / next frame", ["←", "→"], |s, _| s.frame_step(true)),
    cmd!("Move around", "Back / forward 1 second", ["⇧←", "⇧→"], |s, _| s.seek_by(1.0)),
    cmd!("Move around", "Previous / next clip edge", ["Ctrl←", "Ctrl→"], |s, _| s.seek_edge(true)),
    cmd!("Move around", "Start / end", ["Home", "End"], |s, _| s.seek_to_start()),
    cmd!("Move around", "Loop the clip", ["P"], |s, _| s.toggle_loop()),
    cmd!("Move around", "Mute the preview", ["⇧", "M"], |s, _| s.toggle_mute()),
    cmd!("Make clips", "Set the in point", ["I"], |s, _| s.mark_in()),
    cmd!("Make clips", "Set the out point", ["O"], |s, _| s.mark_out()),
    cmd!("Make clips", "Clip here (Clip length)", ["B"], |s, _| s.add_clip_here()),
    cmd!("Make clips", "Range: start, then end", ["V"], |s, _| s.mark_range()),
    cmd!("Make clips", "Clip between the marks", [], |s, _| {
        let t = s.now();
        s.clip_between_marks(t)
    }),
    cmd!("Make clips", "Fill the gaps between clips", [], |s, _| s.fill_gaps()),
    cmd!("Make clips", "Paste clip times (1:23-1:45)", ["Ctrl", "V"], |_, tx| {
        tx.read_clipboard(|s: &mut State, c: &rune::ClipboardContent, tx: &mut Tx| {
            tx.instant();
            if !s.paste_times(c.text()) {
                s.toast(crate::state::ToastKind::Info, "No times on the clipboard", "Copy times like 1:23-1:45, one per line.");
            }
        })
    }),
    cmd!("Make clips", "Clip the whole video", ["W"], |s, _| s.clip_whole()),
    cmd!("Make clips", "Clip this scene", ["G"], |s, _| crate::analysis::clip_this_scene(s)),
    cmd!("Make clips", "Clip the whole scene", ["⇧", "G"], |s, _| crate::analysis::clip_whole_scene(s)),
    cmd!("Edit clips", "Split at the playhead", ["S"], |s, _| s.split_here()),
    cmd!("Edit clips", "Delete the clip", ["Del"], |s, _| s.delete_selected()),
    cmd!("Edit clips", "Close clip (like a tab)", ["Ctrl", "W"], |s, _| s.close_selected()),
    cmd!("Edit clips", "Reopen closed clips", ["Ctrl", "⇧", "T"], |s, _| s.reopen_closed()),
    cmd!("Select", "Next clip, round and round", ["Ctrl", "Tab"], |s, _| s.step_clip(true)),
    cmd!("Select", "Select every clip", ["Ctrl", "A"], |s, _| s.select_all()),
    cmd!("Edit clips", "Nudge (1 frame, Shift: 1 s)", ["←", "→"], |s, _| {
        s.nudge(true, false);
    }),
    cmd!("Edit clips", "Duplicate the clip", ["Ctrl", "D"], |s, _| s.duplicate_selected()),
    cmd!("Edit clips", "Merge the clips", [], |s, _| s.merge_selected()),
    cmd!("Edit clips", "Double the length", [], |s, _| s.scale_selected(2.0)),
    cmd!("Edit clips", "Halve the length", [], |s, _| s.scale_selected(0.5)),
    cmd!("Edit clips", "Grow to the next marks", [], |s, _| s.expand_selected_to_marks()),
    cmd!("Edit clips", "Split into 2 parts", [], |s, _| s.split_selected_parts(2)),
    cmd!("Edit clips", "Split into 3 parts", [], |s, _| s.split_selected_parts(3)),
    cmd!("Edit clips", "Split every Clip length", [], |s, _| s.split_selected_every()),
    cmd!("Edit clips", "Copy the clip times", [], |s, tx| s.copy_times(tx)),
    cmd!("Files", "Save the frame as PNG (and copy it)", [], |s, _| s.save_frame()),
    cmd!("Edit clips", "Make panorama…", [], |s, _| crate::panorama::open_selected(s)),
    cmd!("Edit clips", "Export this clip now", [], |s, _| {
        if let Some(id) = s.sel {
            s.export_clip(id)
        }
    }),
    cmd!("Select", "Previous / next clip", ["[", "]"], |s, _| s.step_clip(true)),
    cmd!("Edit clips", "Turn right", ["Ctrl", "R"], |s, _| s.turn_clip(true)),
    cmd!("Edit clips", "Turn left", ["Ctrl", "⇧", "R"], |s, _| s.turn_clip(false)),
    cmd!("Edit clips", "Mirror left to right", [], |s, _| s.flip_clip(true)),
    cmd!("Edit clips", "Mirror top to bottom", [], |s, _| s.flip_clip(false)),
    cmd!("Edit clips", "Same turn for every clip", [], |s, _| s.orientation_to_all()),
    cmd!("Make clips", "Add or remove a marker", ["M"], |s, _| crate::analysis::toggle_marker(s)),
    cmd!("Select", "Deselect", ["Esc"], |s, _| s.select(None)),
    cmd!("Edit clips", "Undo", ["Ctrl", "Z"], |s, _| s.undo()),
    cmd!("Edit clips", "Redo", ["Ctrl", "⇧", "Z"], |s, _| s.redo()),
    cmd!("Move around", "Zoom in / out", ["+", "−"], |s, _| s.zoom_step(true)),
    cmd!("Move around", "Zoom at the pointer", ["Ctrl", "wheel"], |s, _| s.zoom_step(true)),
    cmd!("Move around", "Scroll through time", ["wheel"], |s, _| s.pan(5.0, true)),
    cmd!("Move around", "Show the whole video", ["\\"], |s, _| s.fit()),
    cmd!("Move around", "Zoom to the clip", ["⇧", "\\"], |s, _| s.fit_clip()),
    cmd!("Edit clips", "Snapping on / off", ["N"], |s, _| s.snap = !s.snap),
    cmd!("Find", "Scene cuts", [], |s, _| crate::analysis::detect_scenes(s, false)),
    cmd!("Find", "Clips from scenes", [], |s, _| crate::analysis::clips_from_scenes(s)),
    cmd!("Find", "Split the clip at scenes", [], |s, _| crate::analysis::split_at_scenes(s)),
    cmd!("Find", "One clip per part (scene centres)", [], |s, _| crate::analysis::representative_centres(s)),
    cmd!("Find", "Loud parts", [], |s, _| crate::analysis::find_loud(s)),
    cmd!("Find", "Clips from loud parts", [], |s, _| crate::analysis::accept_loud(s, None)),
    cmd!("Find", "Clear markers and scene marks", [], |s, _| {
        crate::analysis::clear_marks(s);
        crate::analysis::clear_loud(s);
    }),
    cmd!("Files", "Open files or a project", ["Ctrl", "O"], |s, tx| s.open_dialog(tx)),
    cmd!("Files", "Open every video in a folder", ["Ctrl", "⇧", "O"], |s, tx| s.open_folder_dialog(tx)),
    cmd!("Files", "Pick every source", [], |s, _| s.pick_all_sources()),
    cmd!("Files", "Random source (not seen yet)", ["R"], |s, _| s.random_source()),
    cmd!("Files", "Remove the picked sources", [], |s, _| s.remove_picked()),
    cmd!("Files", "Find a missing source (relink)", [], |s, tx| {
        if let Some(id) = s.cur {
            s.relink_dialog(id, tx)
        }
    }),
    cmd!("Files", "Export this source's clips earlier", [], |s, _| {
        if let Some(id) = s.cur {
            s.move_source(id, true)
        }
    }),
    cmd!("Files", "Export this source's clips later", [], |s, _| {
        if let Some(id) = s.cur {
            s.move_source(id, false)
        }
    }),
    cmd!("Files", "Paste a link or files", ["Ctrl", "V"], |_, tx| tx.request_paste()),
    cmd!("Files", "Previous / next source", ["Q", "E"], |s, _| s.step_source(true)),
    cmd!("Files", "Save the project", ["Ctrl", "S"], |s, tx| s.save_project(tx)),
    cmd!("Files", "Library overview: every video", ["Ctrl", "L"], |s, _| s.toggle_overview()),
    cmd!("Files", "Show or hide the Sources column", ["Ctrl", "B"], |s, _| s.toggle_column()),
    cmd!("Files", "Show every source's clips in the column", [], |s, _| s.toggle_all_clips()),
    cmd!("Export", "Export review: every clip, its preset", ["Ctrl", "E"], |s, _| s.open_review()),
    cmd!("Export", "Export the ticked clips (in the review)", ["Ctrl", "⏎"], |s, _| {
        if s.rv.open { s.review_export() } else { s.open_review() }
    }),
    cmd!("Export", "Review: next clip", ["↓"], |s, _| {
        let o = crate::review::table(s).order();
        s.review_step(true, &o)
    }),
    cmd!("Export", "Review: tick or untick the clip", ["X"], |s, _| {
        if let Some(id) = s.rv.focus {
            s.review_tick(id)
        }
    }),
    cmd!("Export", "Review: edit the clip in the workspace", ["⏎"], |s, _| {
        if let Some(id) = s.rv.focus {
            s.review_edit(id)
        }
    }),
    cmd!("Export", "Review: edit the grid", ["G"], |s, _| crate::ui::grid_editor::open(s)),
    cmd!("Export", "Edit the sequence on a timeline (order, trims, transitions, preview)", ["S"], |s, _| crate::ui::sequence::open(s)),
    cmd!("Export", "Default preset…", [], |s, _| crate::ui::export::open(s)),
    cmd!("Export", "Preset for the selected clips…", [], |s, _| {
        let ids = s.selected();
        s.open_preset_menu(ids, crate::review::Anchor::Below("search".into()), false)
    }),
    cmd!("Export", "Export the selected clips with…", [], |s, _| {
        let ids = s.selected();
        s.open_preset_menu(ids, crate::review::Anchor::Below("search".into()), true)
    }),
    cmd!("Export", "Open the output folder", [], |s, _| crate::export::open_out_dir(s)),
    cmd!("Files", "Convert whole…", ["Ctrl", "⇧", "B"], |s, _| crate::batch::convert_picked(s)),
    cmd!("Files", "Show the convert queue", ["⇧", "Q"], |s, _| crate::batch::open_queue(s)),
    cmd!("Help", "Settings", ["Ctrl", ","], |s, _| crate::ui::settings::open(s)),
    cmd!("Help", "Keyboard shortcuts", ["?"], |s, _| s.sheet = Sheet::Keys),
    cmd!("Help", "Recent messages", [], |s, _| s.open_messages()),
    cmd!("Help", "Show the log file", [], |s, _| crate::export::reveal(s, &hasami_core::log::path())),
    cmd!("Help", "Render stats overlay", [], |s, _| s.info = !s.info),
    // Last, without keys: the palette's first rows and the shortcut sheet stay as they were.
    cmd!("Find", "Black bars (crop the clip)", [], |s, _| crate::analysis::remove_bars(s)),
    cmd!("Help", "Support Hasami on Ko-fi", [], |s, _| crate::export::open_url(s, crate::SUPPORT_URL)),
];

/// The command named `name` (the macOS menu bar runs commands through this table).
pub fn command(name: &str) -> Option<&'static Command> {
    COMMANDS.iter().find(|c| c.name == name)
}

pub fn open(s: &mut State) {
    s.sheet = Sheet::Palette;
    s.palette.clear();
    s.palette.focused = true;
    s.palette_sel = 0;
}

/// The commands matching the query (every word must appear in the name or the group).
pub fn matches(query: &str) -> Vec<&'static Command> {
    let q = query.to_lowercase();
    let words: Vec<&str> = q.split_whitespace().collect();
    COMMANDS
        .iter()
        .filter(|c| {
            let hay = format!("{} {}", c.group, c.name).to_lowercase();
            words.iter().all(|w| hay.contains(w))
        })
        .collect()
}

fn run_selected(s: &mut State, tx: &mut Tx) {
    let list = matches(&s.palette.text);
    let Some(c) = list.get(s.palette_sel.min(list.len().saturating_sub(1))) else { return };
    s.sheet = Sheet::None;
    (c.run)(s, tx);
}

fn caps(keys: &[&str]) -> El {
    let mut r = row().gap(3.0).items_center();
    for k in kit::key_order(keys) {
        r = r.child(kit::kbd(k));
    }
    r
}

pub fn palette(s: &State) -> El {
    let list = matches(&s.palette.text);
    let sel = s.palette_sel.min(list.len().saturating_sub(1));
    let mut rows = col().key("pal-rows").w_full().padding(6.0);
    for (i, c) in list.iter().enumerate() {
        let run = c.run;
        let mut r = row()
            .key(c.name)
            .role("button")
            .label(c.name)
            .w_full()
            .h(36.0)
            .px(10.0)
            .gap(10.0)
            .items_center()
            .radius(8.0)
            .hover(PAL.hover)
            .cursor(Cursor::Pointer)
            .on_press_tx(move |s: &mut State, tx: &mut Tx| {
                tx.instant();
                s.sheet = Sheet::None;
                run(s, tx);
            })
            .child(t(c.group, theme::CAPTION, PAL.text_3).w(76.0))
            .child(t(c.name, theme::BODY, PAL.text))
            .child(spacer())
            .child(caps(c.keys));
        if i == sel {
            r = r.fill(PAL.accent_soft);
        }
        rows = rows.child(r);
    }
    if list.is_empty() {
        rows = rows.child(row().h(48.0).center().w_full().child(t("No command matches", theme::BODY, PAL.text_3)));
    }
    let field = row().key("pal-field").role("textbox").w_full().h(52.0).px(16.0).gap(10.0).items_center().child(icon(&icons::SEARCH, 17.0).color(PAL.text_3)).child(
        text_input(&s.palette, theme::ROW)
            .key("pal-input")
            .grow(1.0)
            .single_line()
            .color(PAL.text)
            .placeholder("Type a command…".to_string(), PAL.text_3)
            .on_edit(|s: &mut State| &mut s.palette)
            .on_input_change(|s: &mut State, tx: &mut Tx| {
                tx.instant();
                s.palette_sel = 0;
            })
            .on_input_key(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| {
                tx.instant();
                let n = matches(&s.palette.text).len();
                match ev.key {
                    Key::Down => {
                        s.palette_sel = (s.palette_sel + 1).min(n.saturating_sub(1));
                        true
                    }
                    Key::Up => {
                        s.palette_sel = s.palette_sel.saturating_sub(1);
                        true
                    }
                    Key::Escape => {
                        s.sheet = Sheet::None;
                        tx.blur();
                        true
                    }
                    _ => false,
                }
            })
            .on_submit(|s: &mut State, tx: &mut Tx| {
                tx.instant();
                tx.blur();
                run_selected(s, tx);
            }),
    );
    col()
        .key("palette")
        .w(560.0)
        .h(440.0)
        .radius(14.0)
        .clip_rounded(14.0)
        .fill(PAL.surface)
        .border(1.0, PAL.border_strong)
        .shadow(24.0, 64.0, Color::BLACK.alpha(0.6))
        .child(field)
        .child(kit::divider())
        .child(col().w_full().grow(1.0).min_h(0.0).child(col().key("pal-scroll").scroll(ScrollSpec { stick_bottom: false }).grow(1.0).child(rows)))
}

/// The shortcut sheet: every command with keys, in two columns.
pub fn keys_sheet() -> El {
    let groups = ["Make clips", "Edit clips", "Select", "Move around", "Files", "Export", "Help"];
    let column = |names: &[&str]| {
        let mut c = col().grow(1.0).min_w(0.0).gap(14.0);
        for g in names {
            let mut sec = col().w_full().gap(2.0).child(kit::overline(g).mb(4.0));
            for cmd in COMMANDS.iter().filter(|c| c.group == *g && !c.keys.is_empty()) {
                sec = sec.child(row().w_full().h(28.0).items_center().gap(10.0).child(t(cmd.name, theme::BODY, PAL.text_2).truncate().shrink().min_w(0.0)).child(spacer()).child(caps(cmd.keys)));
            }
            c = c.child(sec);
        }
        c
    };
    col()
        .key("keys-sheet")
        .w_full()
        .max_w(1040.0)
        .radius(16.0)
        .clip_rounded(16.0)
        .fill(PAL.surface)
        .border(1.0, PAL.border_strong)
        .shadow(24.0, 64.0, Color::BLACK.alpha(0.6))
        .child(
            row()
                .w_full()
                .px(24.0)
                .pt(16.0)
                .pb(12.0)
                .items_center()
                .child(col().gap(3.0).child(t("Keyboard shortcuts", theme::TITLE, PAL.text)).child(t(kit::keys("Everything also lives in the command palette (Ctrl+K)."), theme::BODY, PAL.text_3)))
                .child(spacer())
                .child(kit::icon_btn("close-keys", &icons::CLOSE, "Close (Esc)", PAL.text_2, |s, _| s.sheet = Sheet::None)),
        )
        .child(kit::divider())
        .child(row().w_full().px(24.0).py(18.0).gap(28.0).items_start().child(column(&groups[..2])).child(column(&groups[2..4])).child(column(&groups[4..])))
        .child(el().h(4.0))
}
