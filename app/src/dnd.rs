//! Files dragged onto the window from another app (Dolphin, Nautilus, a browser).
//!
//! Rune takes drops through winit's `DroppedFile`, and winit 0.30 never sends it on Wayland
//! (only X11, macOS and Windows have it). Newer Rune revs only add Wayland drops to
//! layer-shell overlays, not to normal windows. So on Wayland Hasami listens itself: a
//! `wl_data_device` on winit's own Wayland connection, on an event queue and thread of its own,
//! that takes `text/uri-list` (or KDE's copy of it) with the Copy action only, never Move, so
//! the file manager never deletes the user's files. The drop then goes where Rune would have
//! sent it: the element under the pointer (`Tx::element_at`) picks the page.
//!
//! On X11, macOS and Windows Rune's own drop path (`on_drop_files` on the root, winit's
//! `DroppedFile`) works, and this does nothing.

use std::path::PathBuf;

/// What a `text/uri-list` holds: local files (percent-decoded) and other links (https…).
/// Comment lines (`#`) and blank lines are skipped.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn parse_uri_list(text: &str) -> (Vec<PathBuf>, Vec<String>) {
    let mut files = Vec::new();
    let mut links = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        if let Some(rest) = line.strip_prefix("file://") {
            // `file:///a/b` or `file://localhost/a/b`; another host is not a local file.
            let path = if rest.starts_with('/') {
                rest
            } else if let Some(p) = rest.strip_prefix("localhost") {
                p
            } else {
                continue;
            };
            if let Some(p) = percent_decode(path) {
                files.push(PathBuf::from(p));
            }
        } else if line.starts_with('/') {
            // Some apps put bare paths in their text drops.
            files.push(PathBuf::from(line));
        } else if line.contains("://") {
            links.push(line.to_string());
        }
    }
    (files, links)
}

/// `%20` → space. `None` for a bad escape or bytes that are not a path on this system.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn percent_decode(s: &str) -> Option<std::ffi::OsString> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Some(std::ffi::OsString::from_vec(out))
    }
    #[cfg(not(unix))]
    {
        String::from_utf8(out).ok().map(Into::into)
    }
}

/// The mime types Hasami takes from a drag, best first.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub const MIMES: [&str; 5] = ["text/uri-list", "application/x-kde4-urilist", "text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];

/// The best of `offered` that Hasami takes.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn pick_mime(offered: &[String]) -> Option<&'static str> {
    MIMES.into_iter().find(|m| offered.iter().any(|o| o == m))
}

#[cfg(target_os = "linux")]
pub use wayland::{display_of, start};

#[cfg(not(target_os = "linux"))]
pub fn start(_: &rune::WindowHandle, _: rune::AppHandle<crate::state::State>) {}

#[cfg(target_os = "linux")]
mod wayland {
    use std::io::Read;
    use std::os::fd::AsFd;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    use rune::AppHandle;
    use rune::raw_window_handle::RawWindowHandle;
    use wayland_client::protocol::wl_data_device::{self, WlDataDevice};
    use wayland_client::protocol::wl_data_device_manager::{DndAction, WlDataDeviceManager};
    use wayland_client::protocol::wl_data_offer::{self, WlDataOffer};
    use wayland_client::protocol::{wl_registry, wl_seat};
    use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, event_created_child};

    use crate::state::State;

    /// One listener per process: the window can be made again (a GPU release), the display
    /// stays the same.
    static STARTED: AtomicBool = AtomicBool::new(false);

    /// Starts listening for drops on the window's Wayland connection. Nothing on X11.
    pub fn start(window: &rune::WindowHandle, app: AppHandle<State>) {
        let surface = window.with_raw_handle(|h| match h.as_raw() {
            RawWindowHandle::Wayland(w) => Some(w.surface.as_ptr() as usize),
            _ => None,
        });
        let Ok(Some(surface)) = surface else { return };
        if STARTED.swap(true, Ordering::SeqCst) {
            return;
        }
        let Some(display) = display_of(surface as *mut std::ffi::c_void) else {
            hasami_core::log::error("drops: this libwayland is older than 1.23 (no wl_proxy_get_display); drag and drop is off. Paste files with Ctrl+V instead.");
            return;
        };
        // SAFETY: the display is winit's, alive while the event loop runs, which is the whole
        // life of the process for Hasami's one window.
        let backend = unsafe { wayland_backend::client::Backend::from_foreign_display(display.cast()) };
        let conn = Connection::from_backend(backend);
        let spawned = std::thread::Builder::new().name("hasami-dnd".into()).spawn(move || run(conn, app));
        if let Err(e) = spawned {
            hasami_core::log::error(format!("drops: no thread: {e}"));
        }
    }

    /// The `wl_display` a proxy belongs to (libwayland ≥ 1.23), looked up at run time so an
    /// older libwayland still starts Hasami (without drops).
    pub fn display_of(surface: *mut std::ffi::c_void) -> Option<*mut std::ffi::c_void> {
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

    struct Dnd {
        /// `None` in tests: nothing to tell.
        app: Option<AppHandle<State>>,
        conn: Connection,
        manager: Option<WlDataDeviceManager>,
        seats: Vec<wl_seat::WlSeat>,
        devices: Vec<WlDataDevice>,
        /// The drag over the window: its offer, the type taken, and where it is (points).
        over: Option<(WlDataOffer, Option<&'static str>)>,
        at: (f64, f64),
    }

    /// The mime types an offer advertised.
    #[derive(Default)]
    struct Offered(Mutex<Vec<String>>);

    fn run(conn: Connection, app: AppHandle<State>) {
        let mut queue = conn.new_event_queue::<Dnd>();
        let qh = queue.handle();
        let _registry = conn.display().get_registry(&qh, ());
        let mut d = Dnd { app: Some(app), conn: conn.clone(), manager: None, seats: Vec::new(), devices: Vec::new(), over: None, at: (0.0, 0.0) };
        if let Err(e) = queue.roundtrip(&mut d) {
            hasami_core::log::error(format!("drops: Wayland roundtrip failed: {e}"));
            return;
        }
        if d.manager.is_none() {
            hasami_core::log::error("drops: the compositor has no wl_data_device_manager; drag and drop is off");
            return;
        }
        hasami_core::log::info(format!("drops: listening on Wayland ({} seat(s))", d.devices.len()));
        loop {
            if let Err(e) = queue.blocking_dispatch(&mut d) {
                hasami_core::log::error(format!("drops: Wayland listener stopped: {e}"));
                return;
            }
        }
    }

    impl Dnd {
        /// A data device for every seat, once the manager is known.
        fn devices(&mut self, qh: &QueueHandle<Self>) {
            let Some(m) = &self.manager else { return };
            while self.devices.len() < self.seats.len() {
                let seat = &self.seats[self.devices.len()];
                self.devices.push(m.get_data_device(seat, qh, ()));
            }
        }

        fn hover(&self, on: bool) {
            let Some(app) = &self.app else { return };
            app.update_if(move |s: &mut State, tx| {
                if s.drop_hover == on {
                    return false;
                }
                tx.instant();
                s.drop_hover = on;
                true
            });
        }

        fn forget(&mut self) {
            if let Some((offer, _)) = self.over.take() {
                offer.destroy();
            }
        }

        /// The drop: read the list on a thread (the source app writes it through a pipe), then
        /// hand it to the window.
        fn dropped(&mut self) {
            let Some((offer, mime)) = self.over.take() else { return };
            self.hover(false);
            let Some(mime) = mime else {
                offer.destroy();
                return;
            };
            let (mut reader, writer) = match std::io::pipe() {
                Ok(p) => p,
                Err(e) => {
                    hasami_core::log::error(format!("drops: no pipe: {e}"));
                    offer.destroy();
                    return;
                }
            };
            offer.receive(mime.to_string(), writer.as_fd());
            drop(writer);
            let _ = self.conn.flush();
            let (conn, app, at) = (self.conn.clone(), self.app.clone(), self.at);
            let Some(app) = app else { return };
            std::thread::spawn(move || {
                let mut text = String::new();
                let read = reader.read_to_string(&mut text);
                if offer.version() >= 3 {
                    offer.finish();
                }
                offer.destroy();
                let _ = conn.flush();
                if let Err(e) = read {
                    hasami_core::log::error(format!("drops: could not read the dropped list: {e}"));
                    return;
                }
                let (files, links) = super::parse_uri_list(&text);
                hasami_core::log::info(format!("drops: {} file(s), {} link(s) at {:.0},{:.0}", files.len(), links.len(), at.0, at.1));
                let (x, y) = (at.0 as f32, at.1 as f32);
                app.update(move |_: &mut State, tx| {
                    tx.instant();
                    tx.element_at(x, y, move |s: &mut State, picked, tx| {
                        tx.instant();
                        crate::ui::dropped(s, &files, &links, picked.as_ref().map(|p| p.path()));
                    });
                });
            });
        }
    }

    impl Dispatch<wl_registry::WlRegistry, ()> for Dnd {
        fn event(d: &mut Self, registry: &wl_registry::WlRegistry, event: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
            if let wl_registry::Event::Global { name, interface, version } = event {
                if interface == WlDataDeviceManager::interface().name && d.manager.is_none() {
                    d.manager = Some(registry.bind::<WlDataDeviceManager, _, _>(name, version.min(3), qh, ()));
                } else if interface == wl_seat::WlSeat::interface().name {
                    d.seats.push(registry.bind::<wl_seat::WlSeat, _, _>(name, 1, qh, ()));
                }
                d.devices(qh);
            }
        }
    }

    impl Dispatch<wl_seat::WlSeat, ()> for Dnd {
        fn event(_: &mut Self, _: &wl_seat::WlSeat, _: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    }

    impl Dispatch<WlDataDeviceManager, ()> for Dnd {
        fn event(_: &mut Self, _: &WlDataDeviceManager, _: <WlDataDeviceManager as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    }

    impl Dispatch<WlDataOffer, Offered> for Dnd {
        fn event(_: &mut Self, _: &WlDataOffer, event: wl_data_offer::Event, data: &Offered, _: &Connection, _: &QueueHandle<Self>) {
            if let wl_data_offer::Event::Offer { mime_type } = event {
                data.0.lock().unwrap().push(mime_type);
            }
        }
    }

    impl Dispatch<WlDataDevice, ()> for Dnd {
        fn event(d: &mut Self, _: &WlDataDevice, event: wl_data_device::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
            match event {
                wl_data_device::Event::Enter { serial, x, y, id, .. } => {
                    d.forget();
                    d.at = (x, y);
                    let Some(offer) = id else { return };
                    let mime = offer.data::<Offered>().and_then(|o| super::pick_mime(&o.0.lock().unwrap()));
                    // A refused drag never reaches the drop: say why now.
                    if mime.is_none()
                        && let Some(o) = offer.data::<Offered>()
                    {
                        hasami_core::log::info(format!("drops: nothing readable in this drag (offered: {})", o.0.lock().unwrap().join(", ")));
                    }
                    offer.accept(serial, mime.map(String::from));
                    if offer.version() >= 3 {
                        // Copy only: a Move would let the file manager delete the user's file.
                        let copy = if mime.is_some() { DndAction::Copy } else { DndAction::None };
                        offer.set_actions(copy, copy);
                    }
                    d.over = Some((offer, mime));
                    if mime.is_some() {
                        d.hover(true);
                    }
                }
                wl_data_device::Event::Motion { x, y, .. } => d.at = (x, y),
                wl_data_device::Event::Leave => {
                    d.forget();
                    d.hover(false);
                }
                wl_data_device::Event::Drop => d.dropped(),
                // The clipboard: Rune reads it its own way; this copy is not needed.
                wl_data_device::Event::Selection { id: Some(o) } => o.destroy(),
                _ => {}
            }
        }

        event_created_child!(Dnd, WlDataDevice, [
            wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, Offered::default()),
        ]);
    }

    /// Against a real compositor: `WAYLAND_DISPLAY` must name a scratch one (e.g.
    /// `kwin_wayland --virtual`), never the desktop's. A surface made on one connection (as
    /// winit makes the window's) leads to its display, and a second queue on that same
    /// connection gets a data device for each seat: the listener's whole setup.
    #[test]
    #[ignore = "needs a scratch Wayland compositor"]
    fn the_listener_attaches_to_a_foreign_connection() {
        use wayland_client::protocol::{wl_compositor, wl_surface};
        struct Win(Option<wl_compositor::WlCompositor>);
        impl Dispatch<wl_registry::WlRegistry, ()> for Win {
            fn event(w: &mut Self, r: &wl_registry::WlRegistry, e: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
                if let wl_registry::Event::Global { name, interface, .. } = e
                    && interface == "wl_compositor"
                {
                    w.0 = Some(r.bind(name, 1, qh, ()));
                }
            }
        }
        impl Dispatch<wl_compositor::WlCompositor, ()> for Win {
            fn event(_: &mut Self, _: &wl_compositor::WlCompositor, _: wl_compositor::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
        impl Dispatch<wl_surface::WlSurface, ()> for Win {
            fn event(_: &mut Self, _: &wl_surface::WlSurface, _: wl_surface::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
        // "winit": its own connection and surface.
        let win = Connection::connect_to_env().expect("WAYLAND_DISPLAY names no compositor");
        let mut q = win.new_event_queue::<Win>();
        let _r = win.display().get_registry(&q.handle(), ());
        let mut w = Win(None);
        q.roundtrip(&mut w).unwrap();
        let surface = w.0.as_ref().expect("no wl_compositor").create_surface(&q.handle(), ());
        q.roundtrip(&mut w).unwrap();
        // Hasami: from the surface pointer alone, to the same display.
        let display = display_of(surface.id().as_ptr().cast()).expect("wl_proxy_get_display");
        assert_eq!(display, win.backend().display_ptr().cast());
        let conn = Connection::from_backend(unsafe { wayland_backend::client::Backend::from_foreign_display(display.cast()) });
        let mut queue = conn.new_event_queue::<Dnd>();
        let _registry = conn.display().get_registry(&queue.handle(), ());
        let mut d = Dnd { app: None, conn: conn.clone(), manager: None, seats: Vec::new(), devices: Vec::new(), over: None, at: (0.0, 0.0) };
        queue.roundtrip(&mut d).unwrap();
        queue.roundtrip(&mut d).unwrap();
        assert!(d.manager.is_some(), "no wl_data_device_manager");
        assert!(!d.devices.is_empty() && d.devices.len() == d.seats.len(), "{} seats, {} devices", d.seats.len(), d.devices.len());
        assert!(d.manager.as_ref().unwrap().version() >= 3, "data device manager v{}: no drop actions", d.manager.as_ref().unwrap().version());
        // A drop with nothing over the window does nothing.
        d.dropped();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_lists_become_files_and_links() {
        let text = "# from Dolphin\r\nfile:///tmp/My%20Videos/a%C3%A9.mp4\r\nfile://localhost/tmp/b.mkv\r\nfile://otherhost/c.mp4\r\n\r\nhttps://example.com/v/1\r\n/tmp/plain path.webm\n";
        let (files, links) = parse_uri_list(text);
        assert_eq!(files, vec![PathBuf::from("/tmp/My Videos/aé.mp4"), PathBuf::from("/tmp/b.mkv"), PathBuf::from("/tmp/plain path.webm")]);
        assert_eq!(links, vec!["https://example.com/v/1".to_string()]);
        // A broken escape is left out, not guessed.
        assert!(parse_uri_list("file:///tmp/a%2").0.is_empty());
    }

    #[test]
    fn the_uri_list_wins_over_plain_text() {
        let offered = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(pick_mime(&offered(&["text/plain;charset=utf-8", "application/x-kde4-urilist", "text/uri-list"])), Some("text/uri-list"));
        assert_eq!(pick_mime(&offered(&["application/x-kde4-urilist"])), Some("application/x-kde4-urilist"));
        assert_eq!(pick_mime(&offered(&["image/png"])), None);
    }
}
