//! Hasami: clips, WebMs and GIFs from any video (Rune UI).
//!
//! Headless checks (never run the app windowed from an agent):
//! `hasami --snap target/out.png --scene cut-clips --size 1440x900 --scale 1` (`--list-scenes`).

mod analysis;
mod batch;
mod ctl;
mod detail;
mod download;
mod export;
#[cfg(target_os = "linux")]
mod global_menu;
mod icons;
mod kit;
#[cfg(target_os = "macos")]
mod menu_bar_mac;
mod mock;
mod notify;
mod panorama;
mod pick;
mod preview;
mod review;
mod scenes;
mod seqart;
mod proxy;
mod sources;
mod soundtrack;
mod state;
mod theme;
mod tips;
mod tl;
mod tracks;
mod ui;
mod update;
mod uri_list;
mod work;

use std::path::PathBuf;
use std::sync::Arc;

use hasami_core::settings::OnStart;
use rune::{App, AppSpec, NativeSurface, Waker};

use crate::preview::Live2;
use crate::state::State;

/// Where Settings → About → Support, the palette and the Mac Help menu send you.
pub const SUPPORT_URL: &str = "https://ko-fi.com/hanami117";

/// Headless `init`: no player (scenes start their own, silent one).
fn init() -> State {
    State::new(NativeSurface::new(), Arc::new(Live2::new()))
}

fn setup(s: &mut State, wake: Waker) {
    s.surface.set_waker(wake.clone());
    s.seq.tl.pv.surface.set_waker(wake.clone());
    s.grid_ed.tl.pv.surface.set_waker(wake.clone());
    // The app icon (the crab), drawn in the top bar, the first screen and About.
    let cache = rune::ImageCache::new(wake);
    let icon = cache.svg(&include_bytes!("../../assets/icons/io.github.hanami117.hasami.svg")[..], 96.0, 2.0);
    if rune::is_headless() {
        // Snapshots show it on the first frame.
        let _ = icon.wait();
    }
    s.app_icon = Some(icon);
    s.images = Some(cache);
}

/// What is named on the command line (`hasami FILE|URL…`): files with absolute paths, and
/// http(s) links as they are.
fn launch_items(args: impl IntoIterator<Item = String>) -> Vec<String> {
    args.into_iter()
        .filter(|a| !a.starts_with('-'))
        .map(|a| match hasami_core::ytdlp::url_in(&a) {
            Some(url) => url,
            None => std::path::absolute(&a).map_or(a, |p| p.to_string_lossy().into_owned()),
        })
        .collect()
}

const HELP: &str = "usage: hasami [FILE|URL…]

  hasami video.mp4      open a video (or a .hasami project)
  hasami https://…      add a link: a download card in the Library
  hasami --safe         start clean: don't restore the last session, software decoding,
                        a detailed log
  hasami --version

The log is hasami.log in ~/.local/state/hasami ($XDG_STATE_HOME; on macOS
~/Library/Application Support/Hasami/State). HASAMI_LOG=debug adds detail,
HASAMI_LOG=off turns it off. `hsm doctor` checks ffmpeg, yt-dlp and libmpv.";

/// What the log says first: enough to understand a report without asking.
fn log_start(safe: bool, s: &hasami_core::settings::Settings, tools: &state::ToolPaths) {
    use hasami_core::log;
    let env = |k: &str| std::env::var(k).unwrap_or_else(|_| "-".into());
    log::info(format!(
        "session: {} · desktop {} · wayland {} · x11 {} · safe mode {}",
        env("XDG_SESSION_TYPE"),
        env("XDG_CURRENT_DESKTOP"),
        if std::env::var_os("WAYLAND_DISPLAY").is_some() { "yes" } else { "no" },
        if std::env::var_os("DISPLAY").is_some() { "yes" } else { "no" },
        if safe { "on" } else { "off" }
    ));
    let show = |p: &Option<PathBuf>| p.as_ref().map_or("missing".to_string(), |p| p.display().to_string());
    log::info(format!("tools: ffmpeg {} · ffprobe {} · yt-dlp {} · gifski {}", show(&tools.ffmpeg), show(&tools.ffprobe), show(&tools.ytdlp), show(&tools.gifski)));
    log::info(format!("output folder {} · hardware decoding {} · cookies from browser {}", s.out_dir().display(), if s.hwdec { "on" } else { "off" }, s.cookies_from_browser.as_deref().unwrap_or("off")));
}

/// The window's frame. macOS: the traffic lights pinned in the top bar, which keeps clear of
/// them (`ui::view`).
fn window(spec: AppSpec<State>) -> App<State> {
    let app = App::new(spec).chrome(rune::Chrome { traffic_lights: Some(theme::TRAFFIC_LIGHTS), ..rune::Chrome::DEFAULT }).on_open_files(on_open_files);
    // macOS: Rune's standard Edit (Cut … Select All, keys to text fields first) and Window
    // (Minimize) items; the app's own menus are `ui/menu_bar.rs`.
    #[cfg(target_os = "macos")]
    let app = app.standard_menus();
    app
}

/// macOS: files opened with Hasami in the Finder ("Open With", a double-click on a project, a
/// drop on the Dock icon), also the ones that started it. The types it is offered for are in
/// `packaging/macos/build.sh`. As `hasami FILE` does, after the start-up's own update.
fn on_open_files(s: &mut State, paths: &[PathBuf], tx: &mut rune::Tx) {
    tx.instant();
    open_from_finder(s, paths);
    if let Some(h) = &s.handle {
        h.open();
    }
}

fn open_from_finder(s: &mut State, paths: &[PathBuf]) {
    // The project that is open already: only bring the window forward.
    let paths: Vec<PathBuf> = paths.iter().filter(|p| s.project_path.as_ref() != Some(p)).cloned().collect();
    if !paths.is_empty() {
        s.add_paths(&paths);
    }
}

fn on_close(s: &mut State, _tx: &mut rune::Tx) {
    s.shutdown();
}

fn main() {
    // The bundled tools first (yt-dlp runs ffmpeg by name), and on macOS Homebrew's folders: an
    // app opened from the Finder has none in `PATH`.
    if let Some(path) = hasami_core::tools::child_path() {
        // SAFETY: the first thing `main` does, before any other thread exists.
        unsafe { std::env::set_var("PATH", path) };
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("hasami {}", hasami_core::version_line());
        return;
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{HELP}");
        return;
    }
    let safe = args.iter().any(|a| a == "--safe");
    // The live window always keeps a log; headless runs only when asked.
    let default = if rune::is_headless() { None } else if safe { Some(hasami_core::log::Level::Debug) } else { Some(hasami_core::log::Level::Info) };
    if let Some(level) = hasami_core::log::level_from_env(default) {
        hasami_core::log::init(level);
        hasami_core::log::install_panic_hook();
    }
    rune::set_app_id(hasami_core::APP_ID);
    let spec = AppSpec::<State> {
        scenes: scenes::SCENES,
        setup: Some(setup),
        on_key: Some(ui::on_key),
        poll: Some(ui::poll),
        min_size: Some((ui::MIN_W, ui::MIN_H)),
        ..AppSpec::new("Hasami", (1440.0, 900.0), init, ui::view)
    };
    if rune::is_headless() {
        window(spec).run();
        return;
    }
    let items = launch_items(rune::extra_args().iter().cloned());
    // One Hasami per session: a second launch hands its files and links to the first and
    // leaves.
    let listener = match crate::ctl::claim(&items) {
        Ok(l) => l,
        Err(()) => return,
    };
    let surface = NativeSurface::new();
    let live = Arc::new(Live2::new());
    let (s2, l2) = (surface.clone(), live.clone());
    let app = window(spec).init(move || State::new(s2, l2)).on_close(on_close);
    let handle = app.handle();
    // Linux: the menus in Plasma's Global Menu (`global_menu`).
    #[cfg(target_os = "linux")]
    let app = {
        let h3 = handle.clone();
        app.on_window(move |w| global_menu::start(w, h3.clone()))
    };
    let settings = hasami_core::settings::Settings::load();
    hasami_core::speed::set(settings.speed);
    hasami_core::cache::set_limit_mb(settings.cache_limit_mb);
    log_start(safe, &settings, &state::ToolPaths::find(&settings));
    let hwdec = settings.hwdec && !safe;
    let player = preview::start_live(&surface, &live, handle.clone(), hwdec);
    match &player {
        Ok(_) => hasami_core::log::info(format!("preview: libmpv ready (hwdec {})", if hwdec { "auto-copy" } else { "no" })),
        Err(e) => hasami_core::log::error(format!("preview: libmpv did not start: {e}")),
    }
    let h2 = handle.clone();
    handle.update(move |s: &mut State, tx| {
        tx.instant();
        s.handle = Some(h2);
        s.safe = safe;
        match player {
            Ok(p) => s.player = Some(p),
            Err(e) => s.no_libmpv = Some(e),
        }
        // The 4chan board limits, when the ones in the cache are older than a day.
        export::refresh_limits(s, false);
        export::detect_encoders(s);
        // Once a day: is a newer Hasami out? (Settings → About → Check for updates.)
        update::start(s);
        // Safe mode restores nothing by itself. Files named on the command line go to a
        // fresh project unless "On start" says to resume.
        s.start_session(if safe { OnStart::Ask } else { s.x.settings.on_start });
        if safe {
            s.toast(state::ToastKind::Info, "Safe mode", "The last session was not restored.");
        }
        let (_, _, missing) = crate::ctl::open_items(s, items);
        if missing > 0 {
            s.error_toast("Not found", format!("{missing} of the files named on the command line"));
        }
    });
    if let Some(l) = listener {
        crate::ctl::serve(l, handle.clone());
    }
    app.run();
    crate::ctl::release();
    hasami_core::log::info("closed");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_from_the_finder_join_the_library_and_the_open_project_stays() {
        let root = std::env::temp_dir().join(format!("hasami-finder-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let (a, b, mine) = (root.join("a.mp4"), root.join("b.mp4"), root.join("mine.hasami"));
        std::fs::write(&a, b"x").unwrap();
        std::fs::write(&b, b"x").unwrap();
        let mut s = init();
        open_from_finder(&mut s, &[a, b]);
        assert_eq!(s.doc.sources.len(), 2);
        s.save_project_to(mine.clone());
        // Changed since: a double-click on the same project must not load the old one over it.
        s.doc.sources.pop();
        open_from_finder(&mut s, std::slice::from_ref(&mine));
        assert_eq!(s.doc.sources.len(), 1);
        // Another project opens.
        s.project_path = None;
        open_from_finder(&mut s, std::slice::from_ref(&mine));
        assert_eq!((s.doc.sources.len(), s.project_path.as_ref()), (2, Some(&mine)));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_link_on_the_command_line_gets_a_card_not_a_file_path() {
        let url = "https://example.org/v/1?utm_source=x";
        let items = launch_items(["--safe", url, "video.mp4"].map(String::from));
        assert_eq!(items.len(), 2);
        assert_eq!(items[0], url);
        assert!(std::path::Path::new(&items[1]).is_absolute());
        let mut s = init();
        crate::ctl::open_items(&mut s, vec![items[0].clone()]);
        assert!(s.doc.sources.is_empty());
        assert_eq!(s.dl.cards.iter().map(|c| c.url.as_str()).collect::<Vec<_>>(), ["https://example.org/v/1"]);
    }
}
