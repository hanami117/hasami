//! Open dialogs that take many files at once.
//!
//! On Linux Hasami asks the XDG desktop portal's FileChooser itself, on a thread of its own
//! (zbus's blocking API): the window never waits, the answer comes back through
//! `AppHandle::update`, and the dialog filters by MIME type. Without a portal (no session bus, no
//! FileChooser), and on macOS and Windows, Rune's dialog opens instead (NSOpenPanel on macOS, as
//! a sheet): several files, but one folder at a time; more folders go in by drag and drop or
//! paste. Headless runs use Rune's (scripted) dialogs.

use std::path::PathBuf;
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicBool, Ordering};

use rune::Tx;

use crate::state::State;

/// What to ask for.
#[derive(Clone)]
pub struct Ask {
    pub title: String,
    /// Folders instead of files.
    pub folders: bool,
    /// More than one may be picked.
    pub several: bool,
    pub filters: Vec<Filter>,
}

/// One choice in the dialog's file type list.
#[derive(Clone)]
pub struct Filter {
    pub name: String,
    /// Extensions (`"mp4"`), or `"*"` for all files.
    pub ext: Vec<String>,
    /// MIME types the desktop's dialog filters by instead; empty = by extension only.
    pub mimes: Vec<&'static str>,
}

/// Video and sound by MIME type. Matroska is named both ways: shared-mime-info 2.5 calls
/// `.mkv` `video/matroska`, older ones `video/x-matroska`.
pub const MEDIA_MIMES: [&str; 8] = ["video/*", "audio/*", "image/gif", "video/matroska", "video/x-matroska", "audio/matroska", "audio/x-matroska", "application/x-matroska"];

/// The type of a `.hasami` file (registered by `install.sh`).
pub const PROJECT_MIME: &str = "application/x-hasami-project";

impl Ask {
    pub fn files(title: &str) -> Self {
        Ask { title: title.into(), folders: false, several: true, filters: Vec::new() }
    }

    pub fn folders(title: &str) -> Self {
        Ask { title: title.into(), folders: true, several: true, filters: Vec::new() }
    }

    /// Just one: a subtitle file, a soundtrack.
    pub fn one(mut self) -> Self {
        self.several = false;
        self
    }

    pub fn filter(mut self, name: &str, ext: &[&str]) -> Self {
        self.filters.push(Filter { name: name.into(), ext: ext.iter().map(|e| e.to_string()).collect(), mimes: Vec::new() });
        self
    }

    /// Videos and sound: the dialog goes by MIME type, and offers the extensions as a second
    /// choice. `ext` may hold `"hasami"` for projects.
    pub fn media(mut self, name: &str, ext: &[&str]) -> Self {
        let mut mimes = MEDIA_MIMES.to_vec();
        if ext.contains(&"hasami") {
            mimes.push(PROJECT_MIME);
        }
        self.filters.push(Filter { name: name.into(), ext: ext.iter().map(|e| e.to_string()).collect(), mimes });
        self
    }
}

/// What runs with the picked paths (never empty).
pub type Then = fn(&mut State, Vec<PathBuf>);

/// A portal dialog is open: a second one would only stack behind it.
#[cfg(target_os = "linux")]
static OPEN: AtomicBool = AtomicBool::new(false);

/// Shows the dialog; `then` gets the picked paths. Cancelling does nothing.
pub fn open(s: &mut State, tx: &mut Tx, ask: Ask, then: Then) {
    #[cfg(target_os = "linux")]
    if !rune::is_headless()
        && let Some(app) = s.handle.clone()
    {
        if OPEN.swap(true, Ordering::SeqCst) {
            s.toast(crate::state::ToastKind::Info, "A file dialog is already open", "Finish or close it first.");
            return;
        }
        let spawned = std::thread::Builder::new().name("hasami-pick".into()).spawn(move || {
            let answer = portal::open(&ask);
            OPEN.store(false, Ordering::SeqCst);
            match answer {
                Ok(Some(paths)) if !paths.is_empty() => app.update(move |s: &mut State, tx| {
                    tx.instant();
                    then(s, paths);
                }),
                Ok(_) => {}
                Err(portal::Error::Unavailable) => {
                    hasami_core::log::info("pick: no FileChooser portal; Rune's dialog instead");
                    app.update(move |_: &mut State, tx| fallback(tx, ask, then));
                }
                Err(portal::Error::Other(e)) => {
                    hasami_core::log::error(format!("pick: the file dialog failed: {e}"));
                    app.update(move |s: &mut State, tx| {
                        tx.instant();
                        s.error_toast("No file dialog", format!("{e}. Drop the files on the window, or paste them ({}).", crate::kit::keys("Ctrl+V")));
                    });
                }
            }
        });
        if spawned.is_err() {
            OPEN.store(false, Ordering::SeqCst);
        }
        return;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = s;
    fallback(tx, ask, then);
}

/// Rune's dialog: files, or one folder.
fn fallback(tx: &mut Tx, ask: Ask, then: Then) {
    let mut options = rune::FileDialogOptions { title: ask.title.clone(), ..Default::default() };
    for f in &ask.filters {
        let ext: Vec<&str> = f.ext.iter().map(String::as_str).collect();
        options = options.filter(f.name.as_str(), &ext);
    }
    let answer = move |s: &mut State, result: rune::FileDialogFilesResult, tx: &mut Tx| {
        tx.instant();
        match result {
            Ok(Some(paths)) if !paths.is_empty() => then(s, paths),
            Ok(_) => {}
            Err(e) => s.error_toast("No file dialog", format!("{e}. Drop the files on the window, or paste them ({}).", crate::kit::keys("Ctrl+V"))),
        }
    };
    let one = move |s: &mut State, result: rune::FileDialogResult, tx: &mut Tx| answer(s, result.map(|p| p.map(|p| vec![p])), tx);
    match (ask.folders, ask.several) {
        (true, _) => tx.open_folder(options, one),
        (false, true) => tx.open_files(options, answer),
        (false, false) => tx.open_file(options, one),
    }
}

/// One portal filter: `(sa(us))`, entries of type 0 (a glob) or 1 (a MIME type).
pub type PortalFilter = (String, Vec<(u32, String)>);

/// The portal's filter list, `a(sa(us))`. A filter never mixes globs and MIME types: KDE's
/// dialog shows only the files that pass both (a Matroska without `.mkv`, or a project, would
/// be hidden). So a media filter becomes two choices: by MIME type, then by file name (globs in
/// lower and upper case; camera files are often `.MOV`).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn portal_filters(ask: &Ask) -> Vec<PortalFilter> {
    let mut out = Vec::new();
    for f in &ask.filters {
        let mut globs = Vec::new();
        for e in &f.ext {
            if e == "*" {
                globs.push((0, "*".to_string()));
                continue;
            }
            globs.push((0, format!("*.{}", e.to_ascii_lowercase())));
            if e.to_ascii_uppercase() != e.to_ascii_lowercase() {
                globs.push((0, format!("*.{}", e.to_ascii_uppercase())));
            }
        }
        if f.mimes.is_empty() {
            out.push((f.name.clone(), globs));
        } else {
            out.push((f.name.clone(), f.mimes.iter().map(|m| (1, m.to_string())).collect()));
            out.push((format!("{} (by file name)", f.name), globs));
        }
    }
    out
}

/// The portal's `current_filter`: the first one, when it goes by MIME type. Without it KDE
/// puts a merged "all supported" choice of its own in front and selects that.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn portal_current(ask: &Ask) -> Option<PortalFilter> {
    ask.filters.first().filter(|f| !f.mimes.is_empty())?;
    portal_filters(ask).into_iter().next()
}

#[cfg(target_os = "linux")]
mod portal {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use zbus::blocking::{Connection, Proxy};
    use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

    use super::Ask;

    const DEST: &str = "org.freedesktop.portal.Desktop";
    const PATH: &str = "/org/freedesktop/portal/desktop";

    pub enum Error {
        /// No session bus or no FileChooser: use another dialog.
        Unavailable,
        Other(String),
    }

    fn err(e: zbus::Error) -> Error {
        use zbus::fdo::Error as F;
        if let zbus::Error::FDO(f) = &e
            && matches!(**f, F::ServiceUnknown(_) | F::NameHasNoOwner(_) | F::UnknownInterface(_) | F::UnknownMethod(_) | F::UnknownObject(_))
        {
            return Error::Unavailable;
        }
        Error::Other(e.to_string())
    }

    static TOKEN: AtomicU64 = AtomicU64::new(0);

    /// Blocks until the user answers: `Ok(None)` when they cancel.
    pub fn open(ask: &Ask) -> Result<Option<Vec<PathBuf>>, Error> {
        let conn = Connection::session().map_err(|_| Error::Unavailable)?;
        let portal = Proxy::new(&conn, DEST, PATH, "org.freedesktop.portal.FileChooser").map_err(err)?;
        let token = format!("hasami_{}", TOKEN.fetch_add(1, Ordering::Relaxed));
        let sender = conn.unique_name().ok_or(Error::Unavailable)?.trim_start_matches(':').replace('.', "_");
        let path = format!("{PATH}/request/{sender}/{token}");
        // Subscribe before calling: the portal may answer before the call returns.
        let request = Proxy::new(&conn, DEST, path.as_str(), "org.freedesktop.portal.Request").map_err(err)?;
        let mut responses = request.receive_signal("Response").map_err(err)?;
        let mut options: HashMap<&str, Value> = HashMap::new();
        options.insert("handle_token", Value::from(token.as_str()));
        options.insert("multiple", Value::from(ask.several));
        options.insert("modal", Value::from(true));
        if ask.folders {
            options.insert("directory", Value::from(true));
        } else {
            let filters = super::portal_filters(ask);
            if !filters.is_empty() {
                options.insert("filters", Value::from(filters));
            }
            if let Some(current) = super::portal_current(ask) {
                options.insert("current_filter", Value::from(zbus::zvariant::Structure::from(current)));
            }
        }
        let handle: OwnedObjectPath = portal.call("OpenFile", &("", ask.title.as_str(), options)).map_err(err)?;
        let message = if handle.as_str() == path {
            responses.next()
        } else {
            // An old portal picks its own request path.
            let request = Proxy::new(&conn, DEST, handle.as_str(), "org.freedesktop.portal.Request").map_err(err)?;
            request.receive_signal("Response").map_err(err)?.next()
        };
        let message = message.ok_or_else(|| Error::Other("the file dialog portal went away".into()))?;
        let (status, results): (u32, HashMap<String, OwnedValue>) = message.body().deserialize().map_err(err)?;
        match status {
            0 => {
                let uris = results.get("uris").and_then(|v| v.try_clone().ok()).and_then(|v| Vec::<String>::try_from(v).ok()).unwrap_or_default();
                let (paths, _) = crate::uri_list::parse_uri_list(&uris.join("\n"));
                Ok(Some(paths))
            }
            1 => Ok(None),
            _ => Err(Error::Other("the file dialog failed".into())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_become_portal_globs() {
        let ask = Ask::files("t").filter("Videos", &["mp4", "MOV"]).filter("All files", &["*"]);
        assert_eq!(
            portal_filters(&ask),
            vec![
                ("Videos".to_string(), vec![(0, "*.mp4".to_string()), (0, "*.MP4".to_string()), (0, "*.mov".to_string()), (0, "*.MOV".to_string())]),
                ("All files".to_string(), vec![(0, "*".to_string())]),
            ]
        );
        assert_eq!(portal_current(&ask), None);
    }

    #[test]
    fn the_video_dialog_goes_by_mime_type_with_globs_and_all_files_as_other_choices() {
        let mut ext = crate::state::MEDIA_EXT.to_vec();
        ext.push("hasami");
        let ask = Ask::files("Open videos or a project").media("Videos and projects", &ext).filter("All files", &["*"]);
        let f = portal_filters(&ask);
        assert_eq!(f.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), ["Videos and projects", "Videos and projects (by file name)", "All files"]);
        // The default: MIME types only, Matroska by both its names, and projects.
        assert!(f[0].1.iter().all(|e| e.0 == 1));
        for m in ["video/*", "video/matroska", "video/x-matroska", "application/x-hasami-project"] {
            assert!(f[0].1.contains(&(1, m.to_string())), "{m}");
        }
        assert_eq!(portal_current(&ask).as_ref(), Some(&f[0]));
        // By name: globs only, .mkv in both cases.
        assert!(f[1].1.iter().all(|e| e.0 == 0));
        for g in ["*.mkv", "*.MKV", "*.hasami"] {
            assert!(f[1].1.contains(&(0, g.to_string())), "{g}");
        }
        assert_eq!(f[2].1, [(0, "*".to_string())]);
        // Without projects, no project type.
        let plain = Ask::files("t").media("Videos", &["mkv"]);
        assert!(!portal_filters(&plain)[0].1.contains(&(1, PROJECT_MIME.to_string())));
        // The D-Bus shapes are what the portal declares.
        #[cfg(target_os = "linux")]
        {
            use zbus::zvariant::{Structure, Value};
            assert_eq!(Value::from(f.clone()).value_signature().to_string(), "a(sa(us))");
            assert_eq!(Value::from(Structure::from(portal_current(&ask).unwrap())).value_signature().to_string(), "(sa(us))");
        }
    }

    /// Asks with `ask` in a window of its own and answers with `paths`: what `then` got, and
    /// whether the dialog let several be picked.
    fn answered(ask: Ask, paths: &[&str]) -> (Vec<PathBuf>, bool) {
        let mut rt = crate::ui::test_runtime(crate::init(), (1200.0, 800.0));
        rt.update(|_, tx| fallback(tx, ask, |s, paths| s.recent = paths));
        rt.frame(0.0);
        let several = rt.file_dialog_multiple();
        let paths: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
        if several { rt.resolve_file_dialog_files(Some(paths)) } else { rt.resolve_file_dialog(paths.into_iter().next()) }.expect("a dialog is open");
        // The answer arrives with the next frame.
        rt.frame(1.0 / 60.0);
        (rt.state.recent.clone(), several)
    }

    #[test]
    fn runes_dialog_gives_every_picked_file() {
        let videos = || Ask::files("Open videos").filter("Videos", &["mp4"]);
        assert_eq!(answered(videos(), &["/v/a.mp4", "/v/b.mp4"]), (vec!["/v/a.mp4".into(), "/v/b.mp4".into()], true));
        assert_eq!(answered(videos().one(), &["/v/a.mp4"]), (vec!["/v/a.mp4".into()], false));
        assert_eq!(answered(Ask::folders("Open folders"), &["/v"]), (vec!["/v".into()], false));
    }

    #[test]
    fn the_install_registers_the_project_type() {
        let xml = include_str!("../../packaging/io.github.hanami117.hasami.xml");
        assert!(xml.contains(PROJECT_MIME) && xml.contains("*.hasami"));
        let desktop = include_str!("../../packaging/io.github.hanami117.hasami.desktop");
        assert!(desktop.contains("video/matroska;") && desktop.contains(PROJECT_MIME));
        assert!(include_str!("../../install.sh").contains("update-mime-database"));
        // The Mac app's own list: projects are Hasami's, videos and sound are only offered.
        let mac = include_str!("../../packaging/macos/build.sh");
        assert!(mac.contains(PROJECT_MIME) && mac.contains("<string>public.movie</string>") && mac.contains("<string>public.audio</string>"));
    }
}
