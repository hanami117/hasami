//! The AppKit side of the menu bar (`ui/menu_bar.rs` builds it through Rune). Main thread
//! only, never headless. Everything here is idempotent and cheap when nothing is left to do,
//! so `tidy` runs from the view each frame: Rune rebuilds its items when the model changes,
//! and the places below are put back after it.
//!
//! - The app menu: winit's About goes (the app's "About Hasami" stays), Hide and Quit are named
//!   "Hasami" instead of the executable, a line between Services and Hide.
//! - Edit: Rune's standard Undo and Redo hand ⌘Z to the window; the app's own items (which
//!   grey out with nothing to undo) take their place at the top.
//! - Window: Rune's standard Close goes. ⌘W closes the selected clip in Hasami (as a browser
//!   tab), so a Close item that does that would mislead; the red button closes the window.
//!   `NSApp.windowsMenu` (the window list, Bring All to Front) and `NSApp.helpMenu` (search).
//! - View: Enter Full Screen (⌃⌘F), AppKit's own item, last.
//! - File: Open Recent, a submenu of the first screen's Recent list.
//!
//! Rune fills the menu bar after the window's first frame. Until then an app opened from its
//! bundle has AppKit's own, one empty menu, and a bare program has none. AppKit aborts the app when a menu is asked for an item it doesn't have: read items
//! with `item_at`, never `itemAtIndex`.

use std::cell::RefCell;
use std::path::PathBuf;

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Sel};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSApplication, NSEventModifierFlags, NSMenu, NSMenuItem};
use objc2_foundation::{NSDictionary, NSObject, NSString};
use rune::AppHandle;

use crate::state::State;

/// The standard About panel (name and icon from the bundle), with the binary's own version
/// and build (so a `cargo run` outside the bundle shows them too) and the licence.
pub fn about() {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let app = NSApplication::sharedApplication(mtm);
    let keys = [NSString::from_str("ApplicationVersion"), NSString::from_str("Version"), NSString::from_str("Copyright")];
    let values = [
        NSString::from_str(env!("CARGO_PKG_VERSION")),
        NSString::from_str(hasami_core::BUILD.trim()),
        NSString::from_str("Free software under the GNU GPL, version 3 or later.\nInspired by WebmGenerator by dfaker."),
    ];
    let keys: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
    let values: Vec<&NSString> = values.iter().map(|v| &**v).collect();
    let options = NSDictionary::from_slices(&keys, &values);
    // SAFETY: main thread; the keys are AppKit's NSAboutPanelOption* strings, the values NSStrings.
    unsafe {
        let _: () = msg_send![&*app, orderFrontStandardAboutPanelWithOptions: &*options];
    }
}

define_class!(
    /// The target of Open Recent's items: the item's tag is its place in `Mac::recent`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "HasamiRecentTarget"]
    struct RecentTarget;

    impl RecentTarget {
        #[unsafe(method(openRecent:))]
        fn open_recent(&self, sender: &NSMenuItem) {
            let i = sender.tag();
            let picked = MAC.with(|m| {
                let m = m.borrow();
                let path = usize::try_from(i).ok().and_then(|i| m.recent.as_ref()?.get(i).cloned())?;
                Some((path, m.handle.clone()?))
            });
            if let Some((path, handle)) = picked {
                handle.update(move |s: &mut State, tx| {
                    tx.instant();
                    s.open_recent(&path);
                });
            }
        }
    }
);

impl RecentTarget {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        // SAFETY: NSObject's init on a fresh instance of a subclass without ivars.
        unsafe { msg_send![Self::alloc(mtm), init] }
    }
}

#[derive(Default)]
struct Mac {
    /// The one-time changes are done (app menu, standard items, windows and help menus).
    settled: bool,
    handle: Option<AppHandle<State>>,
    /// The Recent list the submenu shows.
    recent: Option<Vec<PathBuf>>,
    open_recent: Option<Retained<NSMenuItem>>,
    target: Option<Retained<RecentTarget>>,
    full_screen: Option<Retained<NSMenuItem>>,
    /// The line over Enter Full Screen.
    full_screen_line: Option<Retained<NSMenuItem>>,
}

thread_local! {
    static MAC: RefCell<Mac> = RefCell::new(Mac::default());
}

/// Recent items shown in File › Open Recent.
const RECENT_MAX: usize = 10;

/// Puts AppKit's side of the menu bar in order (see the module docs). From the view.
pub fn tidy(handle: &AppHandle<State>, recent: &[PathBuf]) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let app = NSApplication::sharedApplication(mtm);
    let Some(root) = app.mainMenu() else { return };
    MAC.with(|m| {
        let mut m = m.borrow_mut();
        if m.handle.is_none() {
            m.handle = Some(handle.clone());
        }
        if !m.settled {
            m.settled = settle(mtm, &app, &root);
        }
        for name in ["Clip", "Find", "Help"] {
            if let Some(menu) = top(&root, name) {
                stays(mtm, &menu);
            }
        }
        if let Some(edit) = top(&root, "Edit") {
            own_undo_first(mtm, &edit);
        }
        if let Some(view) = top(&root, "View") {
            full_screen_last(mtm, &mut m, &view);
        }
        if let Some(file) = top(&root, "File") {
            open_recent(mtm, &mut m, &file, recent);
        }
    });
}

/// The item at `i`, or None past either end, where AppKit's own `itemAtIndex:` aborts the app.
fn item_at(menu: &NSMenu, i: isize) -> Option<Retained<NSMenuItem>> {
    (0..menu.numberOfItems()).contains(&i).then(|| menu.itemAtIndex(i)).flatten()
}

fn items(menu: &NSMenu) -> impl Iterator<Item = Retained<NSMenuItem>> + '_ {
    (0..menu.numberOfItems()).filter_map(|i| item_at(menu, i))
}

/// The submenu of the top-level menu titled `title`.
fn top(root: &NSMenu, title: &str) -> Option<Retained<NSMenu>> {
    items(root).find(|i| i.title().to_string() == title).and_then(|i| i.submenu())
}

fn is_line(menu: &NSMenu, i: isize) -> bool {
    item_at(menu, i).is_some_and(|n| n.isSeparatorItem())
}

/// Rune empties a menu to rebuild it, drops it when nothing else is in it and makes it again
/// further right: a hidden line keeps the menu, its place in the bar and AppKit's Help search.
/// (File, Edit, View and Window hold items that aren't Rune's to remove.)
fn stays(mtm: MainThreadMarker, menu: &NSMenu) {
    if !items(menu).any(|i| i.isSeparatorItem() && i.isHidden()) {
        let line = NSMenuItem::separatorItem(mtm);
        line.setHidden(true);
        menu.insertItem_atIndex(&line, 0);
    }
}

/// Puts `item` at index `at` of `menu` (counted with it in place) when it isn't there yet.
fn place(menu: &NSMenu, item: &NSMenuItem, at: isize) {
    let now = menu.indexOfItem(item);
    if now == at {
        return;
    }
    if now >= 0 {
        menu.removeItem(item);
    }
    let at = at.min(menu.numberOfItems()).max(0);
    menu.insertItem_atIndex(item, at);
}

/// The changes made once; true when all of them could be made.
fn settle(mtm: MainThreadMarker, app: &NSApplication, root: &NSMenu) -> bool {
    let ours = sel!(runeMenuAction:);
    let Some(menu) = item_at(root, 0).and_then(|i| i.submenu()) else { return false };
    // Not before the app's own items are in ("About Hasami" among them).
    if !items(&menu).any(|i| i.action() == Some(ours)) {
        return false;
    }
    let mut i = 0;
    while i < menu.numberOfItems() {
        let Some(item) = item_at(&menu, i) else { break };
        let action = item.action();
        // winit's About, and its line where the app's items already end with one.
        if action == Some(sel!(orderFrontStandardAboutPanel:)) || (item.isSeparatorItem() && is_line(&menu, i - 1)) {
            menu.removeItemAtIndex(i);
            continue;
        }
        let title = if action == Some(sel!(hide:)) {
            Some("Hide Hasami")
        } else if action == Some(sel!(terminate:)) {
            Some("Quit Hasami")
        } else {
            None
        };
        if let Some(t) = title.filter(|t| item.title().to_string() != *t) {
            item.setTitle(&NSString::from_str(t));
        }
        // A line between Services and Hide, as every Mac app has.
        if item.submenu().is_some() && item.title().to_string() == "Services" && !is_line(&menu, i + 1) {
            menu.insertItem_atIndex(&NSMenuItem::separatorItem(mtm), i + 1);
        }
        i += 1;
    }
    let mut done = true;
    // The standard Undo and Redo (the app's own take their place) and Window › Close.
    match top(root, "Edit") {
        Some(edit) => remove_actions(&edit, &[sel!(undo:), sel!(redo:)]),
        None => done = false,
    }
    match top(root, "Window") {
        Some(window) => {
            // With the "Close All" AppKit adds to it.
            remove_actions(&window, &[sel!(performClose:), sel!(closeAll:)]);
            if app.windowsMenu().is_none() {
                app.setWindowsMenu(Some(&window));
            }
        }
        None => done = false,
    }
    match top(root, "Help") {
        Some(help) if app.helpMenu().is_none() => app.setHelpMenu(Some(&help)),
        Some(_) => {}
        None => done = false,
    }
    // One window: no "Show Tab Bar" in View.
    if let Some(class) = AnyClass::get(c"NSWindow") {
        // SAFETY: a class method of NSWindow taking a BOOL, on the main thread.
        unsafe {
            let _: () = msg_send![class, setAllowsAutomaticWindowTabbing: false];
        }
    }
    done
}

fn remove_actions(menu: &NSMenu, actions: &[Sel]) {
    let mut i = 0;
    while i < menu.numberOfItems() {
        match item_at(menu, i) {
            Some(item) if item.action().is_some_and(|a| actions.contains(&a)) => menu.removeItemAtIndex(i),
            _ => i += 1,
        }
    }
}

/// The app's Undo and Redo (Rune items) first in Edit; the standard line before Cut follows.
fn own_undo_first(mtm: MainThreadMarker, edit: &NSMenu) {
    let ours = sel!(runeMenuAction:);
    let find = |title: &str| items(edit).find(|i| i.action() == Some(ours) && i.title().to_string() == title);
    let (Some(undo), Some(redo)) = (find("Undo"), find("Redo")) else { return };
    place(edit, &undo, 0);
    place(edit, &redo, 1);
    if item_at(edit, 2).is_some_and(|i| !i.isSeparatorItem()) {
        edit.insertItem_atIndex(&NSMenuItem::separatorItem(mtm), 2);
    }
}

/// AppKit's Enter Full Screen (it renames itself Exit Full Screen), last in View after a line.
fn full_screen_last(mtm: MainThreadMarker, m: &mut Mac, view: &NSMenu) {
    let action = sel!(toggleFullScreen:);
    let item = match items(view).find(|i| i.action() == Some(action)) {
        Some(i) => i,
        None => m
            .full_screen
            .get_or_insert_with(|| {
                // SAFETY: a fresh item for the main menu; nil target: the key window answers it.
                let item = unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm), &NSString::from_str("Enter Full Screen"), Some(action), &NSString::from_str("f")) };
                item.setKeyEquivalentModifierMask(NSEventModifierFlags::Control | NSEventModifierFlags::Command);
                item
            })
            .clone(),
    };
    let line = m.full_screen_line.get_or_insert_with(|| NSMenuItem::separatorItem(mtm)).clone();
    let last = view.numberOfItems() - 1;
    if view.indexOfItem(&item) == last && is_line(view, last - 1) {
        return;
    }
    // Both again at the end: Rune adds its rebuilt items after them.
    for i in [&line, &item] {
        if view.indexOfItem(i) >= 0 {
            view.removeItem(i);
        }
        view.addItem(i);
    }
}

/// File › Open Recent, after Paste Link or Files: rebuilt when the list changes, hidden when
/// it is empty.
fn open_recent(mtm: MainThreadMarker, m: &mut Mac, file: &NSMenu, recent: &[PathBuf]) {
    let shown: Vec<PathBuf> = recent.iter().take(RECENT_MAX).cloned().collect();
    let target = m.target.get_or_insert_with(|| RecentTarget::new(mtm)).clone();
    let item = m
        .open_recent
        .get_or_insert_with(|| {
            // SAFETY: a fresh item with a submenu, for the main menu.
            let item = unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm), &NSString::from_str("Open Recent"), None, &NSString::from_str("")) };
            item.setSubmenu(Some(&NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Open Recent"))));
            item
        })
        .clone();
    if m.recent.as_ref() != Some(&shown) {
        let Some(sub) = item.submenu() else { return };
        sub.removeAllItems();
        for (i, p) in shown.iter().enumerate() {
            let name = p.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string());
            // SAFETY: a fresh item; its target is kept alive in `Mac` for the process.
            unsafe {
                let child = NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm), &NSString::from_str(&name), Some(sel!(openRecent:)), &NSString::from_str(""));
                let obj: &AnyObject = &target;
                child.setTarget(Some(obj));
                child.setTag(i as isize);
                child.setToolTip(Some(&NSString::from_str(&crate::kit::home_short(p))));
                sub.addItem(&child);
            }
        }
        item.setHidden(shown.is_empty());
        m.recent = Some(shown);
    }
    let Some(paste) = items(file).find(|i| i.title().to_string() == "Paste Link or Files") else { return };
    if file.indexOfItem(&item) == file.indexOfItem(&paste) + 1 {
        return;
    }
    if file.indexOfItem(&item) >= 0 {
        file.removeItem(&item);
    }
    file.insertItem_atIndex(&item, file.indexOfItem(&paste) + 1);
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use super::*;

    /// The menu bar as text: each menu's name and items, `-` for a line. Hidden items are left out.
    fn bar() -> Bar {
        let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
        let Some(root) = app.mainMenu() else { return Vec::new() };
        let name = |i: Retained<NSMenuItem>| if i.isSeparatorItem() { "-".to_string() } else { i.title().to_string() };
        items(&root).map(|top| (top.title().to_string(), top.submenu().map_or(Vec::new(), |m| items(&m).filter(|i| !i.isHidden()).map(name).collect()))).collect()
    }

    /// Set in the copy of this test program that runs `launch`.
    const CHILD: &str = "HASAMI_MENU_BAR_LAUNCH";

    /// The copy says this once its checks have passed: AppKit ends the program when the app quits,
    /// so an exit code of 0 alone says nothing.
    const CHECKED: &str = "menu bar checked";

    /// A real launch, its window hidden and nothing activated: the menu code runs before Rune has
    /// filled the menu bar (which once aborted the app), after it, and after the menus changed.
    /// AppKit needs the main thread, which the test runner never gives a test, so the test runs
    /// its own program again, and that copy runs `launch` before `main` (as Rune's tests do).
    #[test]
    fn the_menu_bar_of_a_launch() {
        let out = std::process::Command::new(std::env::current_exe().unwrap()).env(CHILD, "1").output().unwrap();
        let (said, err) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        println!("{said}");
        assert!(out.status.success() && said.contains(CHECKED), "{}\n{said}\n{err}", out.status);
    }

    extern "C" fn launch_in_child() {
        if std::env::var_os(CHILD).is_some() {
            let _ = std::panic::catch_unwind(launch);
            // `launch` ends the program itself.
            std::process::exit(1);
        }
    }

    /// dyld runs this on the main thread, before `main`.
    #[used]
    // SAFETY: the section holds pointers to `extern "C" fn()`, as this one is.
    #[unsafe(link_section = "__DATA,__mod_init_func")]
    static LAUNCH_IN_CHILD: extern "C" fn() = launch_in_child;

    fn launch() {
        let spec = rune::AppSpec::new("Hasami", (900.0, 600.0), crate::init, |_: &State, _: &mut rune::Cx<State>| rune::el());
        let hidden = rune::WindowOptions { visible: false, ..Default::default() };
        let app = crate::window(spec).args(Vec::<String>::new()).window_options(hidden).open_inactive();
        let handle = app.handle();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let h = handle.clone();
        // Before the first frame, with the one empty menu AppKit gives an app opened from its
        // bundle (this bare program gets none).
        handle.update(move |s: &mut State, _| {
            let mtm = MainThreadMarker::new().unwrap();
            let app = NSApplication::sharedApplication(mtm);
            if app.mainMenu().is_none() {
                let (root, top) = (NSMenu::new(mtm), NSMenuItem::new(mtm));
                top.setSubmenu(Some(&NSMenu::new(mtm)));
                root.addItem(&top);
                app.setMainMenu(Some(&root));
            }
            s.handle = Some(h);
            s.recent = vec!["/v/one.mp4".into(), "/v/two.mp4".into()];
            crate::ui::menu_bar::sync(s);
        });
        let (h, out) = (handle.clone(), seen.clone());
        std::thread::spawn(move || {
            for turn in 0..6 {
                std::thread::sleep(Duration::from_millis(250));
                let out = out.clone();
                h.update(move |s: &mut State, _| {
                    // The menus change (a sheet greys them out and back): Rune rebuilds its items.
                    if turn % 2 == 1 {
                        s.sheet = if turn % 4 == 1 { crate::state::Sheet::Settings } else { crate::state::Sheet::None };
                    }
                    crate::ui::menu_bar::sync(s);
                    let mut seen = out.lock().unwrap();
                    seen.push(bar());
                    // The Help menu AppKit was given (its search field) is still the one shown.
                    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
                    let shown = app.mainMenu().and_then(|root| top(&root, "Help"));
                    if app.helpMenu() != shown {
                        println!("turn {turn}: the Help menu was made again");
                        std::process::exit(1);
                    }
                    if turn == 5 {
                        let ok = std::panic::catch_unwind(|| check(&seen)).is_ok();
                        std::process::exit(if ok { 0 } else { 1 });
                    }
                });
            }
            // The window never came up.
            std::thread::sleep(Duration::from_secs(20));
            std::process::exit(2);
        });
        app.try_run().unwrap();
    }

    type Bar = Vec<(String, Vec<String>)>;

    fn check(seen: &[Bar]) {
        // Turns 1, 3 and 5 hand Rune new menus; the turn after each tidies them.
        for turn in [0, 2, 4] {
            let bar = &seen[turn];
            let menu = |name: &str| bar.iter().find(|(n, _)| n == name).unwrap_or_else(|| panic!("no {name} in {bar:?}")).1.clone();
            println!("turn {turn}");
            for (name, items) in bar {
                println!("  {name}: {}", items.join(" | "));
            }
            assert_eq!(&bar[0].1[..5], ["About Hasami", "Settings\u{2026}", "Check Dependencies", "-", "Services"]);
            assert_eq!(bar[0].1.iter().filter(|t| t.starts_with("About")).count(), 1);
            assert_eq!(bar.iter().skip(1).map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["File", "Edit", "Clip", "Find", "View", "Window", "Help"]);
            assert_eq!(&menu("Edit")[..4], ["Undo", "Redo", "-", "Cut"]);
            assert_eq!(menu("Edit").iter().filter(|t| *t == "Undo").count(), 1);
            assert_eq!(menu("File").iter().filter(|t| *t == "Open Recent").count(), 1);
            assert_eq!(&menu("View")[menu("View").len() - 2..], ["-", "Enter Full Screen"]);
            assert_eq!(&menu("Window")[..4], ["Minimize", "Zoom", "-", "Bring All to Front"]);
            for (name, items) in bar {
                assert!(!items.windows(2).any(|w| w[0] == "-" && w[1] == "-"), "two lines in a row in {name}: {items:?}");
                assert!(items.first().is_none_or(|t| t != "-"), "{name} starts with a line: {items:?}");
            }
        }
        println!("{CHECKED}");
    }
}
