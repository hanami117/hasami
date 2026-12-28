//! The macOS menu bar: Hasami, File, Edit, Clip, Find, View, Window, Help.
//!
//! Every item runs a command of the palette (`palette::COMMANDS`, looked up by name), so the
//! menus, the palette and the keys run the same code; the few items the palette has no row for
//! (About, Check Dependencies, Zoom Out, the window's Zoom…) are `Command`s of their own.
//!
//! Rune owns the menu bar (`rune::MenuItem`, `AppHandle::set_menu`). Its standard items
//! (`App::standard_menus`: Cut, Copy, Paste, Select All, Minimize) and winit's app menu
//! (Services, Hide, Quit) stay; `menu_bar_mac.rs` tidies them with AppKit: one About,
//! "Hasami" titles, the app's own Undo and Redo first in Edit instead of the standard ones,
//! no Window › Close (⌘W closes the clip here), Open Recent and Enter Full Screen. Rune's Window
//! menu has its own Zoom, so the model's Window items are for Linux's global menu only.
//!
//! **One path per key press**: every item is `keys_first`, so its key goes
//! through `ui::on_key` (or the focused text field) exactly as without the menu, and the item
//! runs only on a click. An item is enabled when its key acts now (`Gate`); a disabled one
//! gets no key equivalent, since AppKit would swallow the key and it must still reach Rune.
//!
//! The model is plain data, tested on every platform; `sync` hands it to Rune from the view
//! when it changes. Never headless. On Linux the same model is served to the desktop's global
//! menu (KDE Plasma) over D-Bus: `global_menu.rs`.

#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use rune::Tx;

use super::palette::{self, COMMANDS};
use crate::state::{Sheet, State, ToastKind};

/// A top-level menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Menu {
    /// The app menu (bold "Hasami").
    App,
    File,
    /// Rune's standard Edit menu, with the app's items added.
    Edit,
    Clip,
    Find,
    View,
    /// The Window menu. On the Mac it is all Rune's (Minimize, Zoom, Bring All to Front).
    Window,
    Help,
}

impl Menu {
    /// The menu bar title; None for the app menu.
    pub fn title(self) -> Option<&'static str> {
        Some(match self {
            Menu::App => return None,
            Menu::File => "File",
            Menu::Edit => "Edit",
            Menu::Clip => "Clip",
            Menu::Find => "Find",
            Menu::View => "View",
            Menu::Window => "Window",
            Menu::Help => "Help",
        })
    }
}

/// What an item does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// The palette command with this name: what the palette and the key run.
    Palette(&'static str),
    /// The standard About panel.
    About,
    /// What `hsm doctor` checks (ffmpeg, yt-dlp, libmpv…), as a message.
    Doctor,
    /// The `-` key (the palette's "Zoom in / out" row runs only the `+` half).
    ZoomOut,
    /// ⌘K.
    OpenPalette,
    /// The window zoomed, as the green button's zoom.
    Zoom,
    /// The project's page.
    Website,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub menu: Menu,
    /// None for a separator.
    pub command: Option<Command>,
    /// Stable item id for Rune; empty for separators.
    pub id: &'static str,
    pub title: &'static str,
    /// The key equivalent in Rune shortcut syntax ("mod+shift+o"), the key `ui::on_key` acts
    /// on; None when the item has no key or is disabled (see the module docs).
    pub chord: Option<&'static str>,
    /// The item's key even when it is disabled: a hint only, for Linux's global menu, which
    /// never takes keys from the window.
    pub key: Option<&'static str>,
    pub enabled: bool,
    pub checked: bool,
}

/// When an item's key acts (`ui::key_action`'s order).
#[derive(Clone, Copy)]
enum Gate {
    /// No sheet open: sheets are modal and take every key.
    Free,
    /// The cutting keys: no sheet, no review, a source open and the overview away.
    Work,
    /// As `Work`, with a clip selected.
    Clip,
}

/// The project's page (Help menu).
pub const WEBSITE: &str = env!("CARGO_PKG_REPOSITORY");

/// Every item the app adds, in menu order (Rune keeps the order within each menu).
pub fn model(s: &State) -> Vec<Entry> {
    use Command::*;
    use Gate::*;
    use Menu::*;
    let free = s.sheet == Sheet::None;
    let work = free && !s.rv.open && !s.shows_overview() && s.pano.is_none();
    let on = |g: Gate| match g {
        Free => free,
        Work => work,
        Gate::Clip => work && s.sel.is_some(),
    };
    let mut v = Vec::with_capacity(64);
    let mut add = |menu: Menu, id: &'static str, title: &'static str, command: Command, chord: Option<&'static str>, enabled: bool, checked: bool| {
        v.push(Entry { menu, command: Some(command), id, title, chord: chord.filter(|_| enabled), key: chord, enabled, checked });
    };
    // (menu, id, title, command, key, enabled, ticked)
    let missing = s.cur.and_then(|id| s.media.get(&id)).and_then(|m| m.error.as_deref()) == Some("File missing");
    let scenes = s.cur_source().is_some_and(|x| !x.scenes.is_empty());
    let loud = s.cur.and_then(|id| s.media.get(&id)).is_some_and(|m| !m.loud.is_empty());
    add(App, "app.about", "About Hasami", About, None, true, false);
    add(App, "app.settings", "Settings\u{2026}", Palette("Settings"), Some("mod+comma"), on(Free), false);
    add(App, "app.doctor", "Check Dependencies", Doctor, None, true, false);

    add(File, "file.open", "Open\u{2026}", Palette("Open files or a project"), Some("mod+o"), on(Free), false);
    add(File, "file.open_folder", "Open Folder\u{2026}", Palette("Open every video in a folder"), Some("mod+shift+o"), on(Free), false);
    add(File, "file.paste", "Paste Link or Files", Palette("Paste a link or files"), None, on(Free), false);
    add(File, "file.save", "Save Project", Palette("Save the project"), Some("mod+s"), on(Free), false);
    add(File, "file.close", "Close Clip", Palette("Close clip (like a tab)"), Some("mod+w"), on(Gate::Clip), false);
    add(File, "file.reopen", "Reopen Closed Clips", Palette("Reopen closed clips"), Some("mod+shift+t"), on(Free) && !s.closed.is_empty(), false);
    add(File, "file.relink", "Relink Missing Source\u{2026}", Palette("Find a missing source (relink)"), None, on(Free) && missing, false);
    add(File, "file.convert", "Convert Whole\u{2026}", Palette("Convert whole…"), Some("mod+shift+b"), on(Free) && !s.doc.sources.is_empty(), false);
    add(File, "file.queue", "Convert Queue", Palette("Show the convert queue"), Some("shift+q"), on(Free), false);
    add(File, "file.export", "Export\u{2026}", Palette("Export review: every clip, its preset"), Some("mod+e"), on(Free) && !s.rv.open, false);
    add(File, "file.out_dir", "Show Output Folder", Palette("Open the output folder"), None, true, false);

    add(Edit, "edit.undo", "Undo", Palette("Undo"), Some("mod+z"), on(Free) && s.history.can_undo(), false);
    add(Edit, "edit.redo", "Redo", Palette("Redo"), Some("mod+shift+z"), on(Free) && s.history.can_redo(), false);
    add(Edit, "edit.delete", "Delete Clip", Palette("Delete the clip"), Some("backspace"), on(Gate::Clip), false);
    add(Edit, "edit.duplicate", "Duplicate Clip", Palette("Duplicate the clip"), Some("mod+d"), on(Gate::Clip), false);
    add(Edit, "edit.copy_times", "Copy Clip Times", Palette("Copy the clip times"), None, on(Gate::Clip), false);
    add(Edit, "edit.paste_times", "Paste Clip Times", Palette("Paste clip times (1:23-1:45)"), None, on(Work), false);

    add(Menu::Clip, "clip.in", "Mark In", Palette("Set the in point"), Some("i"), on(Work), false);
    add(Menu::Clip, "clip.out", "Mark Out", Palette("Set the out point"), Some("o"), on(Work), false);
    add(Menu::Clip, "clip.range", "Mark Range", Palette("Range: start, then end"), Some("v"), on(Work), false);
    add(Menu::Clip, "clip.here", "Clip Here", Palette("Clip here (Clip length)"), Some("b"), on(Work), false);
    add(Menu::Clip, "clip.scene", "Clip This Scene", Palette("Clip this scene"), Some("g"), on(Work), false);
    add(Menu::Clip, "clip.whole_scene", "Clip the Whole Scene", Palette("Clip the whole scene"), Some("shift+g"), on(Work), false);
    add(Menu::Clip, "clip.whole", "Whole Video", Palette("Clip the whole video"), Some("w"), on(Work), false);
    add(Menu::Clip, "clip.split", "Split at Playhead", Palette("Split at the playhead"), Some("s"), on(Gate::Clip), false);
    add(Menu::Clip, "clip.turn_right", "Turn Right", Palette("Turn right"), Some("mod+r"), on(Gate::Clip), false);
    add(Menu::Clip, "clip.turn_left", "Turn Left", Palette("Turn left"), Some("mod+shift+r"), on(Gate::Clip), false);
    add(Menu::Clip, "clip.panorama", "Make Panorama\u{2026}", Palette("Make panorama…"), None, on(Gate::Clip), false);
    add(Menu::Clip, "clip.marker", "Add or Remove Marker", Palette("Add or remove a marker"), Some("m"), on(Work), false);
    add(Menu::Clip, "clip.loop", "Loop", Palette("Loop the clip"), Some("p"), on(Work), s.loop_clip);
    add(Menu::Clip, "clip.snap", "Snap", Palette("Snapping on / off"), Some("n"), on(Work), s.snap);

    add(Find, "find.scenes", "Scene Cuts", Palette("Scene cuts"), None, on(Work), false);
    add(Find, "find.scene_clips", "Clips from Scenes", Palette("Clips from scenes"), None, on(Work), false);
    add(Find, "find.split", "Split Clip at Scenes", Palette("Split the clip at scenes"), None, on(Gate::Clip) && scenes, false);
    add(Find, "find.centres", "One Clip per Part", Palette("One clip per part (scene centres)"), None, on(Work), false);
    add(Find, "find.loud", "Loud Parts", Palette("Loud parts"), None, on(Work), false);
    add(Find, "find.loud_clips", "Clips from Loud Parts", Palette("Clips from loud parts"), None, on(Work) && loud, false);
    add(Find, "find.bars", "Black Bars", Palette("Black bars (crop the clip)"), None, on(Gate::Clip), false);
    add(Find, "find.clear", "Clear Markers and Scene Marks", Palette("Clear markers and scene marks"), None, on(Work), false);

    add(View, "view.zoom_in", "Zoom In", Palette("Zoom in / out"), Some("equal"), on(Work), false);
    add(View, "view.zoom_out", "Zoom Out", ZoomOut, Some("minus"), on(Work), false);
    add(View, "view.fit", "Fit Whole Video", Palette("Show the whole video"), Some("backslash"), on(Work), false);
    add(View, "view.fit_clip", "Zoom to Clip", Palette("Zoom to the clip"), Some("shift+backslash"), on(Gate::Clip), false);
    add(View, "view.overview", "Library Overview", Palette("Library overview: every video"), Some("mod+l"), on(Free), s.shows_overview() && !s.doc.sources.is_empty());
    add(View, "view.column", "Sources Column", Palette("Show or hide the Sources column"), Some("mod+b"), on(Free), false);
    add(View, "view.all_clips", "Every Source's Clips", Palette("Show every source's clips in the column"), None, on(Free), s.x.settings.all_clips);
    add(View, "view.palette", "Command Palette\u{2026}", OpenPalette, Some("mod+k"), on(Free), false);

    add(Window, "window.zoom", "Zoom", Zoom, None, true, false);

    add(Help, "help.keys", "Keyboard Shortcuts", Palette("Keyboard shortcuts"), None, on(Free), false);
    add(Help, "help.messages", "Recent Messages", Palette("Recent messages"), None, on(Free), false);
    add(Help, "help.log", "Show the Log File", Palette("Show the log file"), None, true, false);
    add(Help, "help.site", "Hasami on GitHub", Website, None, true, false);
    add(Help, "help.support", "Support Hasami on Ko-fi\u{2026}", Palette("Support Hasami on Ko-fi"), None, true, false);
    // Lines between groups: after these items.
    const AFTER: &[&str] = &[
        "app.doctor", "file.paste", "file.save", "file.relink", "file.queue", "edit.redo", "edit.duplicate",
        "clip.here", "clip.whole", "clip.panorama", "find.centres", "find.loud_clips", "find.bars",
        "view.fit_clip", "view.all_clips", "help.log",
    ];
    let mut out = Vec::with_capacity(v.len() + AFTER.len() + 1);
    for e in v {
        let (menu, id) = (e.menu, e.id);
        out.push(e);
        if AFTER.contains(&id) {
            out.push(sep(menu));
        }
    }
    // Before Window › Zoom, after Rune's Minimize.
    let at = out.iter().position(|e| e.id == "window.zoom").unwrap_or(out.len());
    out.insert(at, sep(Window));
    out
}

pub fn sep(menu: Menu) -> Entry {
    Entry { menu, command: None, id: "", title: "", chord: None, key: None, enabled: true, checked: false }
}

/// The items that are on/off switches (a checkmark, even when off, in Linux's global menu).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub const TOGGLES: &[&str] = &["clip.loop", "clip.snap", "view.overview", "view.all_clips"];

/// Runs a picked item, as its key would (`kit::act`: at once, sheets fade).
pub fn run(s: &mut State, command: Command, tx: &mut Tx) {
    crate::kit::act(s, tx, |s, tx| match command {
        Command::Palette(name) => {
            if let Some(c) = palette::command(name) {
                (c.run)(s, tx);
            }
        }
        Command::About => about(),
        Command::Doctor => check_dependencies(s),
        Command::ZoomOut => s.zoom_step(false),
        Command::OpenPalette => palette::open(s),
        Command::Zoom => tx.toggle_maximized(),
        Command::Website => crate::export::open_url(s, WEBSITE),
    });
}

#[cfg(target_os = "macos")]
fn about() {
    crate::menu_bar_mac::about();
}
#[cfg(not(target_os = "macos"))]
fn about() {}

/// `hsm doctor` from the menu: the tools are looked for off the UI thread, then a message says
/// what is missing (the full report goes to the log).
fn check_dependencies(s: &mut State) {
    let Some(handle) = s.handle.clone() else { return };
    if rune::is_headless() {
        return;
    }
    s.toast(ToastKind::Info, "Checking dependencies…", "");
    std::thread::spawn(move || {
        let report = hasami_ctl::doctor();
        hasami_core::log::info(format!("check dependencies:\n{report}"));
        handle.update(move |s: &mut State, tx| {
            tx.instant();
            let (kind, title, detail) = doctor_message(&report);
            s.toast(kind, title, detail);
        });
    });
}

/// The message for a `hsm doctor` report: what is missing, one per line, or that all is there.
pub fn doctor_message(report: &str) -> (ToastKind, String, String) {
    let missing: Vec<String> = report
        .lines()
        .filter_map(|l| l.strip_prefix("missing"))
        .map(|l| {
            let l = l.trim_start();
            let (name, why) = l.split_once(char::is_whitespace).unwrap_or((l, ""));
            format!("{name}: {}", why.trim())
        })
        .collect();
    if missing.is_empty() {
        (ToastKind::Ok, "Everything Hasami uses was found".into(), "ffmpeg, ffprobe, yt-dlp, gifski and libmpv.".into())
    } else {
        let n = missing.len();
        (ToastKind::Warn, format!("{n} missing"), missing.join("\n"))
    }
}

/// A palette command at index `I`, as a plain `fn` for a Rune menu item (items hold no
/// captures).
fn palette_at<const I: usize>(s: &mut State, tx: &mut Tx) {
    if let Some(c) = COMMANDS.get(I) {
        let run = c.run;
        crate::kit::act(s, tx, run);
    }
}

macro_rules! palette_fns {
    ($($i:literal)*) => { [$(palette_at::<$i> as fn(&mut State, &mut Tx)),*] };
}

/// `palette_at` for every index the table can have.
const PALETTE_FNS: [fn(&mut State, &mut Tx); 160] = palette_fns!(0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31 32 33 34 35 36 37 38 39 40 41 42 43 44 45 46 47 48 49 50 51 52 53 54 55 56 57 58 59 60 61 62 63 64 65 66 67 68 69 70 71 72 73 74 75 76 77 78 79 80 81 82 83 84 85 86 87 88 89 90 91 92 93 94 95 96 97 98 99 100 101 102 103 104 105 106 107 108 109 110 111 112 113 114 115 116 117 118 119 120 121 122 123 124 125 126 127 128 129 130 131 132 133 134 135 136 137 138 139 140 141 142 143 144 145 146 147 148 149 150 151 152 153 154 155 156 157 158 159);

/// The plain `fn` an item runs.
pub fn action(c: Command) -> fn(&mut State, &mut Tx) {
    match c {
        Command::Palette(name) => match COMMANDS.iter().position(|c| c.name == name) {
            Some(i) if i < PALETTE_FNS.len() => PALETTE_FNS[i],
            _ => |_, _| {},
        },
        Command::About => |s, tx| run(s, Command::About, tx),
        Command::Doctor => |s, tx| run(s, Command::Doctor, tx),
        Command::ZoomOut => |s, tx| run(s, Command::ZoomOut, tx),
        Command::OpenPalette => |s, tx| run(s, Command::OpenPalette, tx),
        Command::Zoom => |s, tx| run(s, Command::Zoom, tx),
        Command::Website => |s, tx| run(s, Command::Website, tx),
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::RefCell;

    use rune::{KeyPlatform, MenuItem, Shortcut};

    use super::{Entry, action};
    use crate::state::State;

    thread_local! {
        /// The model last handed to Rune.
        static LAST: RefCell<Option<Vec<Entry>>> = const { RefCell::new(None) };
    }

    /// From the view (UI thread = main thread on macOS): hands the menus to Rune when they
    /// changed, then lets AppKit's side catch up (cheap when nothing is left to do).
    pub fn sync(s: &State) {
        if rune::is_headless() {
            return;
        }
        let Some(handle) = s.handle.as_ref() else { return };
        let mut model = super::model(s);
        model.retain(|e| e.menu != super::Menu::Window);
        let changed = LAST.with(|l| {
            let mut l = l.borrow_mut();
            if l.as_ref() == Some(&model) {
                return false;
            }
            *l = Some(model.clone());
            true
        });
        if changed {
            if let Err(e) = handle.set_menu(model.iter().map(item)) {
                hasami_core::log::warn(format!("menu bar: {e}"));
            }
            for e in handle.take_menu_errors() {
                hasami_core::log::warn(format!("menu bar: {e}"));
            }
            // Rune puts the items in after this frame: one more frame tidies them.
            handle.update(|_, _| {});
        }
        crate::menu_bar_mac::tidy(handle, &s.recent);
    }

    fn item(e: &Entry) -> MenuItem<State> {
        let mut m = match e.command {
            None => MenuItem::separator(),
            Some(c) => MenuItem::new(e.title, action(c)).id(e.id).enabled(e.enabled).checked(e.checked).keys_first(),
        };
        if let Some(title) = e.menu.title() {
            m = m.menu(title);
        }
        if let Some(sc) = e.chord.and_then(shortcut) {
            m = m.key_equivalent(sc);
        }
        m
    }

    /// A chord as a menu shortcut ("mod" is ⌘).
    pub fn shortcut(chord: &str) -> Option<Shortcut> {
        Shortcut::parse_on(chord, KeyPlatform::Mac).ok()
    }
}
#[cfg(target_os = "macos")]
pub use mac::sync;

#[cfg(test)]
mod tests {
    use rune::{Key, KeyEvent, KeyPlatform, Mods, Shortcut};

    use super::*;

    fn find<'a>(m: &'a [Entry], id: &str) -> &'a Entry {
        m.iter().find(|e| e.id == id).unwrap_or_else(|| panic!("no item {id}"))
    }

    fn titles(m: &[Entry], menu: Menu) -> Vec<&'static str> {
        m.iter().filter(|e| e.menu == menu).map(|e| if e.command.is_none() { "-" } else { e.title }).collect()
    }

    /// The key press a chord names, as Rune reports it (`Key::Command` with ⌘, else text).
    fn press(chord: &str) -> KeyEvent {
        let mut mods = Mods::default();
        let mut key = None;
        for part in chord.split('+') {
            match part {
                "mod" => mods.cmd = true,
                "shift" => mods.shift = true,
                k => key = Some(k),
            }
        }
        let name = match key.unwrap() {
            "comma" => ",",
            "equal" => "=",
            "minus" => "-",
            "backslash" => "\\",
            k => k,
        };
        let key = match name {
            "backspace" => Key::Backspace,
            k if mods.cmd => Key::Command(k.chars().next().unwrap()),
            k if mods.shift && k == "\\" => Key::Text("|".into()),
            k if mods.shift => Key::Text(k.to_uppercase()),
            k => Key::Text(k.into()),
        };
        KeyEvent { key, mods }
    }

    #[test]
    fn every_item_runs_a_command_that_exists() {
        let (s, _) = crate::tl::tests::state();
        let m = model(&s);
        assert!(COMMANDS.len() <= PALETTE_FNS.len(), "PALETTE_FNS needs more entries");
        for e in &m {
            if let Some(Command::Palette(name)) = e.command {
                assert!(palette::command(name).is_some(), "{}: no palette command {name:?}", e.id);
                let i = COMMANDS.iter().position(|c| c.name == name).unwrap();
                assert_eq!(action(Command::Palette(name)) as usize, PALETTE_FNS[i] as usize, "{}", e.id);
            }
        }
        // Ids are unique (Rune refuses the whole menu otherwise), titles too within a menu.
        let mut ids: Vec<_> = m.iter().filter(|e| e.command.is_some()).map(|e| e.id).collect();
        let n = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), n);
    }

    #[test]
    fn the_menus_hold_the_agreed_items_in_order() {
        let (s, _) = crate::tl::tests::state();
        let m = model(&s);
        assert_eq!(titles(&m, Menu::App), ["About Hasami", "Settings\u{2026}", "Check Dependencies", "-"]);
        assert_eq!(titles(&m, Menu::Clip)[..4], ["Mark In", "Mark Out", "Mark Range", "Clip Here"]);
        assert_eq!(titles(&m, Menu::Window), ["-", "Zoom"]);
        assert_eq!(titles(&m, Menu::Help).last(), Some(&"Support Hasami on Ko-fi\u{2026}"));
        assert_eq!(titles(&m, Menu::Edit)[..3], ["Undo", "Redo", "-"]);
        // No separator twice in a row or at the end of a menu (but the app menu's, above Services).
        for menu in [Menu::File, Menu::Edit, Menu::Clip, Menu::Find, Menu::View, Menu::Help] {
            let t = titles(&m, menu);
            assert!(t.last() != Some(&"-") && !t.windows(2).any(|w| w == ["-", "-"]), "{menu:?}: {t:?}");
        }
    }

    #[test]
    fn every_shortcut_is_one_the_keys_act_on() {
        let (mut s, ids) = crate::tl::tests::state();
        s.select(Some(ids[1]));
        s.history.checkpoint(&s.doc.clone());
        let m = model(&s);
        let with_keys: Vec<_> = m.iter().filter(|e| e.chord.is_some()).collect();
        assert!(with_keys.len() > 25);
        for e in with_keys {
            let chord = e.chord.unwrap();
            assert!(Shortcut::parse_on(chord, KeyPlatform::Mac).is_ok(), "{}: {chord} is a menu shortcut", e.id);
            // On a fresh copy: the key is taken by `on_key` (so the item never runs twice).
            let (mut k, ids) = crate::tl::tests::state();
            k.select(Some(ids[1]));
            k.history.checkpoint(&k.doc.clone());
            k.closed.push(Vec::new());
            let ev = press(chord);
            assert!(crate::ui::on_key(&mut k, &ev, &mut Tx::default()), "{}: {chord} ({ev:?}) is a key of the app", e.id);
        }
        assert_eq!(find(&m, "clip.in").chord, Some("i"));
        assert_eq!(find(&m, "file.open").chord, Some("mod+o"));
    }

    #[test]
    fn items_follow_the_state() {
        let (mut s, ids) = crate::tl::tests::state();
        let m = model(&s);
        // Nothing selected: the clip's items are grey, with no key (it goes to Rune as is).
        for id in ["edit.delete", "clip.split", "edit.duplicate", "clip.turn_right", "find.bars", "file.close"] {
            assert!(!find(&m, id).enabled && find(&m, id).chord.is_none(), "{id}");
        }
        assert!(!find(&m, "edit.undo").enabled && !find(&m, "edit.redo").enabled);
        assert!(find(&m, "clip.in").enabled && find(&m, "clip.whole").enabled);
        assert!(find(&m, "clip.snap").checked == s.snap);
        s.select(Some(ids[0]));
        s.seek_exact(7.0);
        s.split_here();
        let m = model(&s);
        assert!(find(&m, "edit.delete").enabled && find(&m, "clip.split").enabled);
        assert!(find(&m, "edit.undo").enabled, "the split can be undone");
        // A sheet takes every key: only About, the checks and the help pages stay.
        s.sheet = Sheet::Settings;
        let on: Vec<_> = model(&s).into_iter().filter(|e| e.command.is_some() && e.enabled).map(|e| e.id).collect();
        assert_eq!(on, ["app.about", "app.doctor", "file.out_dir", "window.zoom", "help.log", "help.site", "help.support"]);
        // The overview hides the timeline: its keys wait, the ⌘ ones still act.
        s.sheet = Sheet::None;
        s.overview = true;
        let m = model(&s);
        assert!(!find(&m, "clip.in").enabled && !find(&m, "edit.delete").enabled);
        assert!(find(&m, "file.open").enabled && find(&m, "view.overview").checked);
    }

    #[test]
    fn picking_an_item_runs_its_command() {
        let (mut s, ids) = crate::tl::tests::state();
        let n = s.doc.clips.len();
        s.select(Some(ids[0]));
        (action(Command::Palette("Delete the clip")))(&mut s, &mut Tx::default());
        assert_eq!(s.doc.clips.len(), n - 1);
        (action(Command::Palette("Undo")))(&mut s, &mut Tx::default());
        assert_eq!(s.doc.clips.len(), n);
        let snap = s.snap;
        (action(Command::Palette("Snapping on / off")))(&mut s, &mut Tx::default());
        assert_eq!(s.snap, !snap);
        (action(Command::OpenPalette))(&mut s, &mut Tx::default());
        assert_eq!(s.sheet, Sheet::Palette);
    }

    #[test]
    fn the_dependency_check_says_what_is_missing() {
        let report = "hasami 0.1.0 (build 1)\nok       ffmpeg   ffmpeg version 9.1 (/x)\nmissing  yt-dlp   optional: downloads from websites\nmissing  libass   this ffmpeg can't burn in text subtitles (SRT, ASS)\nsocket   /tmp/x\n";
        let (kind, title, detail) = doctor_message(report);
        assert_eq!(kind, ToastKind::Warn);
        assert_eq!(title, "2 missing");
        assert_eq!(detail, "yt-dlp: optional: downloads from websites\nlibass: this ffmpeg can't burn in text subtitles (SRT, ASS)");
        assert_eq!(doctor_message("ok       ffmpeg   x\n").0, ToastKind::Ok);
    }
}
