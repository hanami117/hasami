//! The AppKit side of the menu bar (`ui/menu_bar.rs` builds it through Rune). Main thread
//! only, never headless. Everything here is idempotent and cheap when nothing is left to do,
//! so `tidy` runs from the view each frame: Rune rebuilds its items when the model changes,
//! and the places below are put back after it.
//!
//! - The app menu: winit's About goes (Rune's "About Hasami" stays), Hide and Quit are named
//!   "Hasami" instead of the executable, a line between Services and Hide.
//! - Edit: Rune's standard Undo and Redo hand ⌘Z to the window; the app's own items (which
//!   grey out with nothing to undo) take their place at the top.
//! - Window: Rune's standard Close goes. ⌘W closes the selected clip in Hasami (as a browser
//!   tab), so a Close item that does that would mislead; the red button closes the window.
//!   `NSApp.windowsMenu` (the window list, Bring All to Front) and `NSApp.helpMenu` (search).
//! - View: Enter Full Screen (⌃⌘F), AppKit's own item, last.
//! - File: Open Recent, a submenu of the first screen's Recent list.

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

/// The submenu of the top-level menu titled `title`.
fn top(root: &NSMenu, title: &str) -> Option<Retained<NSMenu>> {
    (0..root.numberOfItems()).filter_map(|i| root.itemAtIndex(i)).find(|i| i.title().to_string() == title).and_then(|i| i.submenu())
}

fn items(menu: &NSMenu) -> impl Iterator<Item = Retained<NSMenuItem>> + '_ {
    (0..menu.numberOfItems()).filter_map(|i| menu.itemAtIndex(i))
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
    let Some(menu) = root.itemAtIndex(0).and_then(|i| i.submenu()) else { return false };
    // Rune's items are in: the app menu starts with "About Hasami".
    if menu.itemAtIndex(0).is_none_or(|i| i.action() != Some(ours)) {
        return false;
    }
    let mut i = 0;
    while i < menu.numberOfItems() {
        let Some(item) = menu.itemAtIndex(i) else { break };
        let action = item.action();
        if action == Some(sel!(orderFrontStandardAboutPanel:)) {
            // winit's About and the line under it.
            menu.removeItemAtIndex(i);
            if menu.itemAtIndex(i).is_some_and(|n| n.isSeparatorItem()) {
                menu.removeItemAtIndex(i);
            }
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
        if item.submenu().is_some() && item.title().to_string() == "Services" && menu.itemAtIndex(i + 1).is_some_and(|n| !n.isSeparatorItem()) {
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
            remove_actions(&window, &[sel!(performClose:)]);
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
        match menu.itemAtIndex(i) {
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
    if edit.itemAtIndex(2).is_some_and(|i| !i.isSeparatorItem()) {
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
    let last = view.numberOfItems() - 1;
    if view.indexOfItem(&item) == last && last > 0 && view.itemAtIndex(last - 1).is_some_and(|i| i.isSeparatorItem()) {
        return;
    }
    place(view, &item, view.numberOfItems());
    let at = view.indexOfItem(&item);
    if at > 0 && view.itemAtIndex(at - 1).is_some_and(|i| !i.isSeparatorItem()) {
        view.insertItem_atIndex(&NSMenuItem::separatorItem(mtm), at);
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
