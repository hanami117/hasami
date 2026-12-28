//! The menu bar in the desktop's global menu on Linux: KDE Plasma's Global Menu widget shows
//! File, Edit, Clip, Find, View and Help for Hasami's window, as macOS shows its menu bar.
//!
//! Two halves, as Qt apps do it:
//! - **The menu** is a `com.canonical.dbusmenu` object on the session bus (`PATH`, under the
//!   connection's unique name), built from `ui/menu_bar.rs`'s model: the same items, keys and
//!   commands as the Mac menu bar and the palette. The app menu's items move: Settings to the end
//!   of Edit, Check Dependencies to Help. About (a Mac panel) and Window › Zoom (the title bar's
//!   button) stay on the Mac. Keys are hints only (dbusmenu `shortcut`): the panel never takes a
//!   key from the window, so a key still goes through `ui::on_key` once, as without the menu.
//! - **The window's address**: KWin is told which menu belongs to the window, on Wayland with
//!   `org_kde_kwin_appmenu` on the window's own `wl_surface` (a second queue on winit's
//!   connection), on X11 with the `_KDE_NET_WM_APPMENU_*` window properties.
//!
//! **Light:** nothing runs per frame. The model is computed when the panel opens a menu
//! (`AboutToShow`, posted to the UI thread, which answers at once and draws nothing) and after
//! a click's command ran. When it changed, the `hasami-menu` thread emits
//! `ItemsPropertiesUpdated` (enabled, checkmarks) and an open menu follows. That thread sleeps
//! on a channel otherwise; zbus serves the calls on its own thread, which never waits for the UI.
//!
//! Where there is no global menu (no session bus, a compositor without the protocol, an X11
//! desktop other than Plasma) it does nothing and logs one debug line. Never headless.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::Duration;

use rune::AppHandle;
use rune::raw_window_handle::RawWindowHandle;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedValue, StructureBuilder, Value};

use crate::state::State;
use crate::ui::menu_bar::{self, Command, Entry, Menu, TOGGLES};

/// The menu's object path (Qt uses `/MenuBar/<n>` too).
pub const PATH: &str = "/MenuBar/1";
const IFACE: &str = "com.canonical.dbusmenu";

/// The menus, in order.
const MENUS: [Menu; 6] = [Menu::File, Menu::Edit, Menu::Clip, Menu::Find, Menu::View, Menu::Help];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Root,
    Menu,
    Separator,
    Action(Command),
}

/// One dbusmenu item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub kind: Kind,
    /// Underscores doubled: dbusmenu reads `_` as the access key mark.
    pub label: String,
    pub enabled: bool,
    /// A checkmark item, and whether it is ticked.
    pub toggle: Option<bool>,
    /// One chord in dbusmenu's key names: `["Control", "Shift", "O"]`; empty for none.
    pub shortcut: Vec<String>,
    pub children: Vec<i32>,
}

/// The tree, flattened: an item's dbusmenu id is its index, 0 is the root.
pub fn layout(model: &[Entry]) -> Vec<Item> {
    let find = |id: &str| model.iter().find(|e| e.id == id);
    let mut items = vec![node(Kind::Root, "")];
    for menu in MENUS {
        let mut entries: Vec<Entry> = model.iter().filter(|e| e.menu == menu).cloned().collect();
        match menu {
            Menu::Edit => {
                if let Some(e) = find("app.settings") {
                    entries.push(menu_bar::sep(menu));
                    entries.push(e.clone());
                }
            }
            Menu::Help => {
                if let Some(e) = find("app.doctor") {
                    let at = entries.iter().position(|x| x.id == "help.log").map_or(entries.len(), |i| i + 1);
                    entries.insert(at, e.clone());
                }
            }
            _ => {}
        }
        // No line first, last or twice in a row.
        let mut kept: Vec<Entry> = Vec::with_capacity(entries.len());
        for e in entries {
            if e.command.is_none() && kept.last().is_none_or(|l| l.command.is_none()) {
                continue;
            }
            kept.push(e);
        }
        if kept.last().is_some_and(|l| l.command.is_none()) {
            kept.pop();
        }
        let id = items.len() as i32;
        items[0].children.push(id);
        items.push(node(Kind::Menu, menu.title().unwrap_or_default()));
        for e in kept {
            let child = items.len() as i32;
            items[id as usize].children.push(child);
            items.push(match e.command {
                None => node(Kind::Separator, ""),
                Some(c) => Item {
                    kind: Kind::Action(c),
                    label: escape(e.title),
                    enabled: e.enabled,
                    toggle: TOGGLES.contains(&e.id).then_some(e.checked),
                    shortcut: e.key.map(shortcut).unwrap_or_default(),
                    children: Vec::new(),
                },
            });
        }
    }
    items
}

fn node(kind: Kind, label: &str) -> Item {
    Item { kind, label: escape(label), enabled: true, toggle: None, shortcut: Vec::new(), children: Vec::new() }
}

fn escape(label: &str) -> String {
    label.replace('_', "__")
}

/// A model chord ("mod+shift+o") in dbusmenu's names: `Control`, `Shift`, `Alt`, then the key
/// as Qt names it (`O`, `,`, `=`, `\`, `Backspace`; `minus` is the libdbusmenu name for `-`).
pub fn shortcut(chord: &str) -> Vec<String> {
    chord
        .split('+')
        .map(|part| {
            match part {
                "mod" | "ctrl" => "Control",
                "shift" => "Shift",
                "alt" => "Alt",
                "comma" => ",",
                "equal" => "=",
                "minus" => "minus",
                "backslash" => "\\",
                "backspace" => "Backspace",
                k => return k.to_uppercase(),
            }
            .to_string()
        })
        .collect()
}

/// An item's properties, all of them (`names` empty) or the ones named. Every property is
/// sent, defaults too, so an update that turns one back to its default is seen.
fn props(it: &Item, names: &[String]) -> HashMap<String, OwnedValue> {
    let mut all: Vec<(&str, Value<'static>)> = Vec::new();
    match it.kind {
        Kind::Separator => all.push(("type", "separator".into())),
        Kind::Root | Kind::Menu => {
            if !it.label.is_empty() {
                all.push(("label", it.label.clone().into()));
            }
            all.push(("enabled", true.into()));
            all.push(("children-display", "submenu".into()));
        }
        Kind::Action(_) => {
            all.push(("label", it.label.clone().into()));
            all.push(("enabled", it.enabled.into()));
            if let Some(on) = it.toggle {
                all.push(("toggle-type", "checkmark".into()));
                all.push(("toggle-state", i32::from(on).into()));
            }
            if !it.shortcut.is_empty() {
                all.push(("shortcut", vec![it.shortcut.clone()].into()));
            }
        }
    }
    all.into_iter()
        .filter(|(k, _)| names.is_empty() || names.iter().any(|n| n == k))
        .filter_map(|(k, v)| Some((k.to_string(), v.try_into_owned().ok()?)))
        .collect()
}

/// Item properties by id, as `GetGroupProperties` and `ItemsPropertiesUpdated` send them.
type Group = Vec<(i32, HashMap<String, OwnedValue>)>;

/// `(ia{sv}av)`: an item, its properties and its children `depth` levels down (-1: all).
type Node = (i32, HashMap<String, OwnedValue>, Vec<Value<'static>>);

fn tree(items: &[Item], id: i32, depth: i32, names: &[String]) -> Option<Node> {
    let it = items.get(usize::try_from(id).ok()?)?;
    let children = if depth == 0 {
        Vec::new()
    } else {
        it.children
            .iter()
            .filter_map(|&c| {
                let (id, props, children) = tree(items, c, if depth > 0 { depth - 1 } else { -1 }, names)?;
                StructureBuilder::new().add_field(id).add_field(props).add_field(children).build().ok().map(Value::from)
            })
            .collect()
    };
    Some((id, props(it, names), children))
}

/// What the menu shows now, as served.
#[derive(Default)]
pub struct Served {
    revision: u32,
    items: Vec<Item>,
}

/// How a new model differs from the one served.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// The items moved (the first model): the whole layout is read again.
    Layout,
    /// Only these items' properties (enabled, checkmarks).
    Props(Vec<i32>),
}

pub type Shared = Arc<Mutex<Served>>;

/// Serves `items` from now on; what changed, None when nothing did.
pub fn publish(shared: &Shared, items: Vec<Item>) -> Option<(u32, Change)> {
    let mut s = shared.lock().ok()?;
    if s.items == items {
        return None;
    }
    let same_shape = s.items.len() == items.len() && s.items.iter().zip(&items).all(|(a, b)| a.kind == b.kind && a.children == b.children);
    let change = if same_shape {
        Change::Props(s.items.iter().zip(&items).enumerate().filter(|(_, (a, b))| a != b).map(|(i, _)| i as i32).collect())
    } else {
        Change::Layout
    };
    s.revision = s.revision.wrapping_add(1);
    s.items = items;
    Some((s.revision, change))
}

/// What the menu asks of the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ev {
    /// An item was clicked.
    Click(Command),
    /// A menu is opening: the app hands over its current model.
    Opening,
}

pub type OnEvent = Arc<dyn Fn(Ev) + Send + Sync>;

/// The `com.canonical.dbusmenu` object.
pub struct DbusMenu {
    shared: Shared,
    on: OnEvent,
}

impl DbusMenu {
    fn click(&self, id: i32, event: &str) -> bool {
        let Ok(s) = self.shared.lock() else { return false };
        let Some(it) = usize::try_from(id).ok().and_then(|i| s.items.get(i)) else { return false };
        match (event, it.kind) {
            ("clicked", Kind::Action(c)) if it.enabled => {
                drop(s);
                (self.on)(Ev::Click(c));
            }
            // A submenu opening (Qt sends it with AboutToShow).
            ("opened", Kind::Menu | Kind::Root) => {
                drop(s);
                (self.on)(Ev::Opening);
            }
            _ => {}
        }
        true
    }
}

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl DbusMenu {
    fn get_layout(&self, parent_id: i32, recursion_depth: i32, property_names: Vec<String>) -> zbus::fdo::Result<(u32, Node)> {
        let s = self.shared.lock().map_err(|_| zbus::fdo::Error::Failed("poisoned".into()))?;
        let node = tree(&s.items, parent_id, recursion_depth, &property_names).ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("no item {parent_id}")))?;
        Ok((s.revision, node))
    }

    fn get_group_properties(&self, ids: Vec<i32>, property_names: Vec<String>) -> Group {
        let Ok(s) = self.shared.lock() else { return Vec::new() };
        let ids: Vec<i32> = if ids.is_empty() { (0..s.items.len() as i32).collect() } else { ids };
        ids.into_iter().filter_map(|id| Some((id, props(s.items.get(usize::try_from(id).ok()?)?, &property_names)))).collect()
    }

    fn get_property(&self, id: i32, name: String) -> zbus::fdo::Result<OwnedValue> {
        let s = self.shared.lock().map_err(|_| zbus::fdo::Error::Failed("poisoned".into()))?;
        let it = usize::try_from(id).ok().and_then(|i| s.items.get(i)).ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("no item {id}")))?;
        props(it, std::slice::from_ref(&name)).remove(&name).ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("no property {name}")))
    }

    fn event(&self, id: i32, event_id: String, _data: OwnedValue, _timestamp: u32) -> zbus::fdo::Result<()> {
        if self.click(id, &event_id) { Ok(()) } else { Err(zbus::fdo::Error::InvalidArgs(format!("no item {id}"))) }
    }

    /// The ids not found.
    fn event_group(&self, events: Vec<(i32, String, OwnedValue, u32)>) -> Vec<i32> {
        events.into_iter().filter(|(id, ev, _, _)| !self.click(*id, ev)).map(|(id, ..)| id).collect()
    }

    /// Qt's answer: no wait here. The app hands over its model on the UI thread and the
    /// changes follow as `ItemsPropertiesUpdated`, which an open menu takes.
    fn about_to_show(&self, _id: i32) -> bool {
        (self.on)(Ev::Opening);
        false
    }

    fn about_to_show_group(&self, _ids: Vec<i32>) -> (Vec<i32>, Vec<i32>) {
        (self.on)(Ev::Opening);
        (Vec::new(), Vec::new())
    }

    #[zbus(signal)]
    async fn items_properties_updated(emitter: &SignalEmitter<'_>, updated: Group, removed: Vec<(i32, Vec<String>)>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn layout_updated(emitter: &SignalEmitter<'_>, revision: u32, parent: i32) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn item_activation_requested(emitter: &SignalEmitter<'_>, id: i32, timestamp: u32) -> zbus::Result<()>;

    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }

    #[zbus(property)]
    fn text_direction(&self) -> &str {
        "ltr"
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "normal"
    }

    #[zbus(property)]
    fn icon_theme_path(&self) -> Vec<String> {
        Vec::new()
    }
}

/// The menu on its own session bus connection; its unique name is the menu's address.
pub fn serve(shared: Shared, on: OnEvent) -> zbus::Result<zbus::blocking::Connection> {
    zbus::blocking::connection::Builder::session()?.serve_at(PATH, DbusMenu { shared, on })?.build()
}

/// Tells the panel what changed.
pub fn emit(conn: &zbus::blocking::Connection, shared: &Shared, revision: u32, change: &Change) -> zbus::Result<()> {
    match change {
        Change::Layout => conn.emit_signal(None::<&str>, PATH, IFACE, "LayoutUpdated", &(revision, 0i32)),
        Change::Props(ids) => {
            let updated: Group = {
                let Ok(s) = shared.lock() else { return Ok(()) };
                ids.iter().filter_map(|&id| Some((id, props(s.items.get(id as usize)?, &[])))).collect()
            };
            conn.emit_signal(None::<&str>, PATH, IFACE, "ItemsPropertiesUpdated", &(updated, Vec::<(i32, Vec<String>)>::new()))
        }
    }
}

/// The window the menu belongs to.
#[derive(Clone, Copy, Debug)]
enum Target {
    /// winit's `wl_surface` proxy.
    Wayland(usize),
    /// The X11 window id.
    X11(u32),
}

enum Msg {
    Changed(u32, Change),
    /// The window was made again (a GPU release): its new surface gets the address.
    Window(Target),
}

/// The served menu and the `hasami-menu` thread's channel, once it runs.
struct Live {
    shared: Shared,
    tx: Mutex<mpsc::Sender<Msg>>,
}

static LIVE: OnceLock<Live> = OnceLock::new();

/// Hands the current model to the menu; on the UI thread, when a menu opens or after a click.
fn refresh(s: &State) {
    let Some(live) = LIVE.get() else { return };
    if let Some((rev, change)) = publish(&live.shared, layout(&menu_bar::model(s)))
        && let Ok(tx) = live.tx.lock()
    {
        let _ = tx.send(Msg::Changed(rev, change));
    }
}

/// From `App::on_window`: serves the menu (once) and gives the window its address.
pub fn start(window: &rune::WindowHandle, app: AppHandle<State>) {
    if rune::is_headless() {
        return;
    }
    let target = window.with_raw_handle(|h| match h.as_raw() {
        RawWindowHandle::Wayland(w) => Some(Target::Wayland(w.surface.as_ptr() as usize)),
        RawWindowHandle::Xlib(w) => u32::try_from(w.window).ok().map(Target::X11),
        RawWindowHandle::Xcb(w) => Some(Target::X11(w.window.get())),
        _ => None,
    });
    let Ok(Some(target)) = target else { return };
    if let Some(live) = LIVE.get() {
        if let Ok(tx) = live.tx.lock() {
            let _ = tx.send(Msg::Window(target));
        }
        return;
    }
    let (tx, rx) = mpsc::channel();
    let shared = Shared::default();
    if LIVE.set(Live { shared: shared.clone(), tx: Mutex::new(tx) }).is_err() {
        return;
    }
    let spawned = std::thread::Builder::new().name("hasami-menu".into()).spawn(move || run(target, shared, &rx, app));
    if let Err(e) = spawned {
        hasami_core::log::debug(format!("global menu: no thread: {e}"));
    }
}

fn run(target: Target, shared: Shared, rx: &mpsc::Receiver<Msg>, app: AppHandle<State>) {
    let skip = |why: String| hasami_core::log::debug(format!("global menu: off ({why})"));
    // The window side first: no menu on the bus where nothing would show it.
    let mut wl = None;
    match target {
        Target::Wayland(surface) => match wayland::Appmenu::new(surface) {
            Ok(w) => wl = Some(w),
            Err(e) => return skip(e),
        },
        Target::X11(_) if !desktop_is_kde() => return skip("X11 desktop other than KDE Plasma".into()),
        Target::X11(_) => {}
    }
    let on: OnEvent = Arc::new(move |ev| match ev {
        Ev::Click(c) => app.update(move |s: &mut State, tx| {
            menu_bar::run(s, c, tx);
            refresh(s);
        }),
        Ev::Opening => app.update_if(|s: &mut State, _| {
            refresh(s);
            false
        }),
    });
    let conn = match serve(shared.clone(), on.clone()) {
        Ok(c) => c,
        Err(e) => return skip(format!("no session bus: {e}")),
    };
    let Some(name) = conn.unique_name().map(|n| n.to_string()) else { return skip("no unique bus name".into()) };
    // The first model, before the panel can read the menu.
    on(Ev::Opening);
    let mut target = target;
    if let Ok(Msg::Window(t)) = rx.recv_timeout(Duration::from_secs(5)) {
        target = t;
    }
    let attach = |target: Target, wl: &mut Option<wayland::Appmenu>| -> Result<(), String> {
        match (target, wl.as_mut()) {
            (Target::Wayland(surface), Some(w)) => w.attach(surface, &name),
            (Target::X11(window), _) => x11(window, &name),
            (Target::Wayland(_), None) => Err("a Wayland window on an X11 start".into()),
        }
    };
    match attach(target, &mut wl) {
        Ok(()) => hasami_core::log::info(format!("global menu: served at {name} {PATH}")),
        Err(e) => return skip(e),
    }
    while let Ok(first) = rx.recv() {
        // Several changes at once become one signal.
        let mut last: Option<(u32, Change)> = None;
        for msg in std::iter::once(first).chain(std::iter::from_fn(|| rx.try_recv().ok())) {
            match msg {
                Msg::Changed(rev, change) => {
                    last = Some(match (last, change) {
                        (Some((_, Change::Props(mut a))), Change::Props(b)) => {
                            a.extend(b);
                            a.sort_unstable();
                            a.dedup();
                            (rev, Change::Props(a))
                        }
                        (_, c) => (rev, c),
                    });
                }
                Msg::Window(t) => {
                    if let Err(e) = attach(t, &mut wl) {
                        hasami_core::log::debug(format!("global menu: the new window has no menu: {e}"));
                    }
                }
            }
        }
        if let Some((rev, change)) = last
            && let Err(e) = emit(&conn, &shared, rev, &change)
        {
            hasami_core::log::debug(format!("global menu: {e}"));
        }
    }
}

/// KDE Plasma, from `XDG_CURRENT_DESKTOP`.
fn desktop_is_kde() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.split(':').any(|p| p.eq_ignore_ascii_case("kde")))
}

/// X11: the address as window properties, which KWin and the panel read.
fn x11(window: u32, name: &str) -> Result<(), String> {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, PropMode};
    use x11rb::wrapper::ConnectionExt as _;
    let (c, _) = x11rb::connect(None).map_err(|e| format!("no X11 connection: {e}"))?;
    let e = |e: &dyn std::fmt::Display| format!("X11: {e}");
    for (prop, value) in [("_KDE_NET_WM_APPMENU_SERVICE_NAME", name), ("_KDE_NET_WM_APPMENU_OBJECT_PATH", PATH)] {
        let atom = c.intern_atom(false, prop.as_bytes()).map_err(|x| e(&x))?.reply().map_err(|x| e(&x))?.atom;
        c.change_property8(PropMode::REPLACE, window, atom, AtomEnum::STRING, value.as_bytes()).map_err(|x| e(&x))?;
    }
    c.flush().map_err(|x| e(&x))
}

mod wayland {
    use wayland_backend::client::{Backend, ObjectId};
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::wl_registry::{self, WlRegistry};
    use wayland_client::protocol::wl_surface::WlSurface;
    use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
    use wayland_protocols_plasma::appmenu::client::org_kde_kwin_appmenu::OrgKdeKwinAppmenu;
    use wayland_protocols_plasma::appmenu::client::org_kde_kwin_appmenu_manager::OrgKdeKwinAppmenuManager;

    pub struct Wl;

    impl Dispatch<WlRegistry, GlobalListContents> for Wl {
        fn event(_: &mut Self, _: &WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
    }
    wayland_client::delegate_noop!(Wl: OrgKdeKwinAppmenuManager);
    wayland_client::delegate_noop!(Wl: OrgKdeKwinAppmenu);

    /// The `wl_display` a proxy belongs to (libwayland ≥ 1.23), looked up at run time so an
    /// older libwayland still starts Hasami (without the global menu).
    fn display_of(surface: *mut std::ffi::c_void) -> Option<*mut std::ffi::c_void> {
        type GetDisplay = unsafe extern "C" fn(*mut std::ffi::c_void) -> *mut std::ffi::c_void;
        // SAFETY: libwayland-client is already loaded by winit; this only finds it again.
        let lib = unsafe { libloading::Library::new("libwayland-client.so.0") }.ok()?;
        // SAFETY: the symbol has this C signature in wayland-client-core.h.
        let f: GetDisplay = *unsafe { lib.get::<GetDisplay>(b"wl_proxy_get_display\0") }.ok()?;
        // Kept loaded for the life of the process (it is anyway: winit uses it).
        std::mem::forget(lib);
        // SAFETY: `surface` is winit's live wl_surface proxy.
        let d = unsafe { f(surface) };
        (!d.is_null()).then_some(d)
    }

    /// KWin's appmenu manager, on a queue of winit's connection.
    pub struct Appmenu {
        conn: Connection,
        queue: EventQueue<Wl>,
        manager: OrgKdeKwinAppmenuManager,
        /// The window's: kept, or KWin forgets the address.
        menu: Option<OrgKdeKwinAppmenu>,
    }

    impl Appmenu {
        /// From winit's surface: its display, and the manager when the compositor has one.
        pub fn new(surface: usize) -> Result<Self, String> {
            let display = display_of(surface as *mut std::ffi::c_void).ok_or("libwayland older than 1.23")?;
            // SAFETY: the display is winit's, alive for the whole life of the process.
            let conn = Connection::from_backend(unsafe { Backend::from_foreign_display(display.cast()) });
            Self::on(conn)
        }

        pub fn on(conn: Connection) -> Result<Self, String> {
            let (globals, queue) = registry_queue_init::<Wl>(&conn).map_err(|e| format!("Wayland registry: {e}"))?;
            let manager = globals.bind::<OrgKdeKwinAppmenuManager, _, _>(&queue.handle(), 1..=2, ()).map_err(|_| "the compositor has no org_kde_kwin_appmenu_manager".to_string())?;
            Ok(Self { conn, queue, manager, menu: None })
        }

        /// Ties the menu at `name` + `PATH` to the surface (winit's `wl_surface` pointer).
        pub fn attach(&mut self, surface: usize, name: &str) -> Result<(), String> {
            // SAFETY: winit's live wl_surface proxy, on this same display.
            let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), surface as *mut _) }.map_err(|e| format!("wl_surface: {e:?}"))?;
            let surface = WlSurface::from_id(&self.conn, id).map_err(|e| format!("wl_surface: {e:?}"))?;
            if let Some(old) = self.menu.take() {
                old.release();
            }
            let menu = self.manager.create(&surface, &self.queue.handle(), ());
            menu.set_address(name.to_string(), super::PATH.to_string());
            self.menu = Some(menu);
            self.queue.roundtrip(&mut Wl).map(|_| ()).map_err(|e| format!("Wayland: {e}"))
        }
    }

    /// Against a scratch compositor (`scripts/wayland-check.sh`: `kwin_wayland --virtual`),
    /// never the desktop's: a surface made on one connection, as winit makes the window's,
    /// gets the menu's address from a second queue on that connection, without a protocol
    /// error.
    #[cfg(test)]
    #[test]
    #[ignore = "needs a scratch KWin"]
    fn the_window_gets_the_address_on_a_scratch_kwin() {
        use wayland_client::protocol::wl_compositor::{self, WlCompositor};
        use wayland_client::protocol::wl_surface;
        struct Win(Option<WlCompositor>);
        impl Dispatch<WlRegistry, ()> for Win {
            fn event(w: &mut Self, r: &WlRegistry, e: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
                if let wl_registry::Event::Global { name, interface, .. } = e
                    && interface == "wl_compositor"
                {
                    w.0 = Some(r.bind(name, 1, qh, ()));
                }
            }
        }
        impl Dispatch<WlCompositor, ()> for Win {
            fn event(_: &mut Self, _: &WlCompositor, _: wl_compositor::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
        impl Dispatch<WlSurface, ()> for Win {
            fn event(_: &mut Self, _: &WlSurface, _: wl_surface::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
        let win = Connection::connect_to_env().expect("WAYLAND_DISPLAY names no compositor");
        let mut q = win.new_event_queue::<Win>();
        let _r = win.display().get_registry(&q.handle(), ());
        let mut w = Win(None);
        q.roundtrip(&mut w).unwrap();
        let surface = w.0.as_ref().expect("no wl_compositor").create_surface(&q.handle(), ());
        q.roundtrip(&mut w).unwrap();
        let mut menu = Appmenu::new(surface.id().as_ptr() as usize).expect("KWin advertises org_kde_kwin_appmenu_manager");
        menu.attach(surface.id().as_ptr() as usize, ":1.42").expect("set_address");
        // Again, as for a window made again.
        menu.attach(surface.id().as_ptr() as usize, ":1.42").expect("set_address again");
        q.roundtrip(&mut w).expect("the window's connection is fine");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Sheet;

    fn labels(items: &[Item], id: i32) -> Vec<String> {
        items[id as usize].children.iter().map(|&c| if items[c as usize].kind == Kind::Separator { "-".into() } else { items[c as usize].label.clone() }).collect()
    }

    fn by_label<'a>(items: &'a [Item], menu: &str, label: &str) -> (i32, &'a Item) {
        let m = items[0].children.iter().copied().find(|&c| items[c as usize].label == menu).unwrap_or_else(|| panic!("no menu {menu}"));
        let id = items[m as usize].children.iter().copied().find(|&c| items[c as usize].label == label).unwrap_or_else(|| panic!("no {label} in {menu}"));
        (id, &items[id as usize])
    }

    #[test]
    fn the_menus_are_the_mac_ones_for_plasma() {
        let (s, _) = crate::tl::tests::state();
        let items = layout(&menu_bar::model(&s));
        assert_eq!(labels(&items, 0), ["File", "Edit", "Clip", "Find", "View", "Help"]);
        let edit = items[0].children[1];
        assert_eq!(labels(&items, edit)[..3], ["Undo", "Redo", "-"]);
        assert_eq!(labels(&items, edit).last().unwrap(), "Settings\u{2026}");
        let help = items[0].children[5];
        assert_eq!(labels(&items, help), ["Keyboard Shortcuts", "Recent Messages", "Show the Log File", "Check Dependencies", "-", "Hasami on GitHub", "Support Hasami on Ko-fi\u{2026}"]);
        // No About, no Window menu, no line first, last or twice.
        assert!(!items.iter().any(|i| i.label == "About Hasami" || i.label == "Zoom" || i.label == "Window"));
        for &m in &items[0].children {
            let l = labels(&items, m);
            assert!(l.first() != Some(&"-".into()) && l.last() != Some(&"-".into()) && !l.windows(2).any(|w| w[0] == "-" && w[1] == "-"), "{l:?}");
        }
        // Every app item of the model is there once (but About and Zoom).
        let model = menu_bar::model(&s);
        let n = model.iter().filter(|e| e.command.is_some() && e.id != "app.about" && e.id != "window.zoom").count();
        assert_eq!(items.iter().filter(|i| matches!(i.kind, Kind::Action(_))).count(), n);
    }

    #[test]
    fn shortcuts_are_shown_in_qt_names() {
        assert_eq!(shortcut("mod+shift+o"), ["Control", "Shift", "O"]);
        assert_eq!(shortcut("i"), ["I"]);
        assert_eq!(shortcut("mod+comma"), ["Control", ","]);
        assert_eq!(shortcut("minus"), ["minus"]);
        assert_eq!(shortcut("shift+backslash"), ["Shift", "\\"]);
        assert_eq!(shortcut("backspace"), ["Backspace"]);
        let (s, _) = crate::tl::tests::state();
        let items = layout(&menu_bar::model(&s));
        assert_eq!(by_label(&items, "File", "Open\u{2026}").1.shortcut, ["Control", "O"]);
        // Shown even when greyed (nothing selected): a hint, the panel never takes the key.
        let (_, del) = by_label(&items, "Edit", "Delete Clip");
        assert!(!del.enabled);
        assert_eq!(del.shortcut, ["Backspace"]);
        assert_eq!(by_label(&items, "Edit", "Settings\u{2026}").1.shortcut, ["Control", ","]);
    }

    #[test]
    fn toggles_are_checkmarks_and_follow_the_state() {
        let (mut s, ids) = crate::tl::tests::state();
        let shared = Shared::default();
        assert_eq!(publish(&shared, layout(&menu_bar::model(&s))).map(|c| c.1), Some(Change::Layout));
        assert_eq!(publish(&shared, layout(&menu_bar::model(&s))), None, "nothing changed");
        let items = layout(&menu_bar::model(&s));
        let (snap_id, snap) = by_label(&items, "Clip", "Snap");
        assert_eq!(snap.toggle, Some(s.snap));
        assert_eq!(by_label(&items, "Clip", "Mark In").1.toggle, None);
        // Every item the model ever ticks is a toggle.
        s.overview = true;
        s.loop_clip = true;
        s.x.settings.all_clips = true;
        for e in menu_bar::model(&s).iter().filter(|e| e.checked) {
            assert!(TOGGLES.contains(&e.id), "{} is ticked but not a toggle", e.id);
        }
        s.overview = false;
        s.loop_clip = false;
        s.x.settings.all_clips = false;
        // A split: Undo turns on, Snap off; only those items' properties change.
        let undo_id = by_label(&items, "Edit", "Undo").0;
        s.select(Some(ids[0]));
        s.seek_exact(7.0);
        s.split_here();
        s.snap = !s.snap;
        let (_, change) = publish(&shared, layout(&menu_bar::model(&s))).expect("a change");
        let Change::Props(changed) = change else { panic!("{change:?}") };
        assert!(changed.contains(&undo_id) && changed.contains(&snap_id), "{changed:?}");
        let served = shared.lock().unwrap();
        assert!(served.items[undo_id as usize].enabled);
        assert_eq!(props(&served.items[snap_id as usize], &[]).get("toggle-state").and_then(|v| i32::try_from(v).ok()), Some(i32::from(s.snap)));
        drop(served);
        // A sheet greys everything but the help pages.
        s.sheet = Sheet::Settings;
        let items = layout(&menu_bar::model(&s));
        assert!(!by_label(&items, "File", "Open\u{2026}").1.enabled && by_label(&items, "Help", "Show the Log File").1.enabled);
    }

    #[test]
    fn get_layout_follows_depth_and_names() {
        let (s, _) = crate::tl::tests::state();
        let items = layout(&menu_bar::model(&s));
        let (id, props0, kids) = tree(&items, 0, 0, &[]).unwrap();
        assert_eq!((id, kids.len()), (0, 0));
        assert_eq!(props0.get("children-display").map(|v| String::try_from(v.try_clone().unwrap()).unwrap()).as_deref(), Some("submenu"));
        let (_, _, kids) = tree(&items, 0, 1, &[]).unwrap();
        assert_eq!(kids.len(), 6);
        let (_, p, _) = tree(&items, by_label(&items, "File", "Open\u{2026}").0, -1, &["label".into()]).unwrap();
        assert_eq!(p.keys().collect::<Vec<_>>(), ["label"]);
        assert!(tree(&items, 9999, -1, &[]).is_none());
        assert_eq!(escape("a_b"), "a__b");
    }

    /// Only on a private session bus (`HASAMI_PRIVATE_BUS=1` under `dbus-run-session`, as
    /// `scripts/wayland-check.sh` runs it), never the desktop's: a panel's calls, by D-Bus.
    #[test]
    #[ignore = "needs a private session bus"]
    fn a_panel_reads_the_menu_and_clicks_on_a_private_bus() {
        use zbus::blocking::Proxy;
        type Wire = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);
        assert!(std::env::var("HASAMI_PRIVATE_BUS").is_ok_and(|v| v == "1") && std::env::var("DBUS_SESSION_BUS_ADDRESS").is_ok(), "run under dbus-run-session with HASAMI_PRIVATE_BUS=1");
        let (mut s, ids) = crate::tl::tests::state();
        let shared = Shared::default();
        publish(&shared, layout(&menu_bar::model(&s)));
        let (tx, events) = mpsc::channel();
        let tx = Mutex::new(tx);
        let on: OnEvent = Arc::new(move |ev| {
            let _ = tx.lock().unwrap().send(ev);
        });
        let conn = serve(shared.clone(), on).expect("the menu is served");
        let name = conn.unique_name().unwrap().to_string();
        let panel = zbus::blocking::Connection::session().unwrap();
        let menu = Proxy::new(&panel, name.as_str(), PATH, IFACE).unwrap();
        assert_eq!(menu.get_property::<u32>("Version").unwrap(), 3);
        let str_of = |p: &HashMap<String, OwnedValue>, k: &str| p.get(k).and_then(|v| String::try_from(v.try_clone().ok()?).ok());
        let (_rev, (root, root_props, tops)): (u32, Wire) = menu.call("GetLayout", &(0i32, -1i32, Vec::<String>::new())).unwrap();
        assert_eq!((root, str_of(&root_props, "children-display").as_deref()), (0, Some("submenu")));
        let tops: Vec<Wire> = tops.into_iter().map(|v| Wire::try_from(v).expect("a menu node")).collect();
        let titles: Vec<String> = tops.iter().map(|t| str_of(&t.1, "label").unwrap()).collect();
        assert_eq!(titles, ["File", "Edit", "Clip", "Find", "View", "Help"]);
        let file: Vec<Wire> = tops[0].2.iter().map(|v| Wire::try_from(v.try_clone().unwrap()).unwrap()).collect();
        let open = file.iter().find(|c| str_of(&c.1, "label").as_deref() == Some("Open\u{2026}")).expect("File › Open…");
        let keys: Vec<Vec<String>> = open.1.get("shortcut").unwrap().try_clone().unwrap().try_into().unwrap();
        assert_eq!(keys, [["Control", "O"]]);
        assert!(file.iter().any(|c| str_of(&c.1, "type").as_deref() == Some("separator")));
        let clip: Vec<Wire> = tops[2].2.iter().map(|v| Wire::try_from(v.try_clone().unwrap()).unwrap()).collect();
        let snap = clip.iter().find(|c| str_of(&c.1, "label").as_deref() == Some("Snap")).unwrap();
        assert_eq!(str_of(&snap.1, "toggle-type").as_deref(), Some("checkmark"));
        // A click runs the item's command; the menu opening asks the app for its state.
        let _: () = menu.call("Event", &(open.0, "clicked", Value::from(0i32), 0u32)).unwrap();
        assert_eq!(events.recv_timeout(Duration::from_secs(3)).unwrap(), Ev::Click(Command::Palette("Open files or a project")));
        let need: bool = menu.call("AboutToShow", &(tops[1].0,)).unwrap();
        assert!(!need);
        assert_eq!(events.recv_timeout(Duration::from_secs(3)).unwrap(), Ev::Opening);
        // A greyed item doesn't run.
        let undo = Wire::try_from(tops[1].2[0].try_clone().unwrap()).unwrap();
        assert_eq!(undo.1.get("enabled").map(|v| bool::try_from(v).unwrap()), Some(false));
        let _: () = menu.call("Event", &(undo.0, "clicked", Value::from(0i32), 0u32)).unwrap();
        assert!(events.recv_timeout(Duration::from_millis(200)).is_err());
        // A change: Undo turns on and the panel is told, with the new properties.
        let mut updates = menu.receive_signal("ItemsPropertiesUpdated").unwrap();
        s.select(Some(ids[0]));
        s.seek_exact(7.0);
        s.split_here();
        let (rev, change) = publish(&shared, layout(&menu_bar::model(&s))).unwrap();
        emit(&conn, &shared, rev, &change).unwrap();
        let msg = updates.next().expect("ItemsPropertiesUpdated");
        let (updated, _removed): (Group, Vec<(i32, Vec<String>)>) = msg.body().deserialize().unwrap();
        let undo_now = updated.iter().find(|(id, _)| *id == undo.0).expect("Undo updated");
        assert_eq!(undo_now.1.get("enabled").map(|v| bool::try_from(v).unwrap()), Some(true));
        let group: Group = menu.call("GetGroupProperties", &(vec![undo.0], vec!["enabled".to_string()])).unwrap();
        assert_eq!(group.len(), 1);
        assert_eq!(group[0].1.get("enabled").map(|v| bool::try_from(v).unwrap()), Some(true));
        let label: OwnedValue = menu.call("GetProperty", &(undo.0, "label")).unwrap();
        assert_eq!(String::try_from(label).unwrap(), "Undo");
    }
}
