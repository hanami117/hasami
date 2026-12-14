//! The update notice: a quiet pill in the top bar when a newer Hasami is out, and the switch and
//! "Check now" in Settings → About. The check itself (once a day, `latest.json` from the newest
//! GitHub release) is `hasami_core::update`.
//!
//! A thread started with the window wakes every hour and runs the check when it is due and the
//! switch is on. Headless runs, tests, test instances (unless `HASAMI_UPDATE_URL` points them
//! somewhere) and `HASAMI_OFFLINE=1` never fetch.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use hasami_core::update::{self, Install, Latest, Record};
use rune::{Cursor, El, Tx, icon, row};

use crate::icons;
use crate::kit::{self, t};
use crate::state::{State, ToastKind};
use crate::theme::{self, PAL};

pub struct Upd {
    /// What the checks remember (`update.json`).
    pub rec: Record,
    pub install: Install,
    /// The pill was closed for this run (✕ without skipping).
    pub hidden: bool,
    /// A "Check now" is running.
    pub checking: bool,
    /// Settings → About → Check for updates, shared with the timer thread.
    pub enabled: Arc<AtomicBool>,
}

impl Default for Upd {
    fn default() -> Self {
        Upd { rec: Record::default(), install: Install::Source, hidden: false, checking: false, enabled: Arc::new(AtomicBool::new(false)) }
    }
}

/// This copy: (version, build).
pub fn current() -> (&'static str, u32) {
    (update::VERSION, update::this_build())
}

/// May this run ask the network at all?
fn may_fetch() -> bool {
    let var = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    !crate::state::no_user_files() && !hasami_core::fourchan::offline() && !(var("HASAMI_TEST_INSTANCE") && !var("HASAMI_UPDATE_URL"))
}

/// At start (live window only): the record from disk, and the hourly timer.
pub fn start(s: &mut State) {
    s.upd.install = update::this_install();
    s.upd.enabled.store(s.x.settings.check_updates, Ordering::Relaxed);
    if !may_fetch() {
        return;
    }
    s.upd.rec = Record::load(&Record::path());
    let (Some(handle), enabled) = (s.handle.clone(), s.upd.enabled.clone()) else { return };
    std::thread::Builder::new()
        .name("update-check".into())
        .spawn(move || {
            loop {
                if enabled.load(Ordering::Relaxed) {
                    let path = Record::path();
                    let mut rec = Record::load(&path);
                    let now = update::now();
                    if update::due(&rec, now) {
                        match update::check(&mut rec, now, update::fetch) {
                            Ok(()) => hasami_core::log::info(format!("update check: the newest release is {}", rec.latest.as_ref().map_or("?", |l| l.version.as_str()))),
                            Err(e) => hasami_core::log::warn(format!("update check failed: {e}")),
                        }
                        rec.save(&path);
                        handle.update_if(move |s: &mut State, tx| {
                            tx.instant();
                            let before = s.upd.rec.offer(current()).cloned();
                            s.upd.rec = rec;
                            before != s.upd.rec.offer(current()).cloned()
                        });
                    }
                }
                std::thread::sleep(Duration::from_secs(update::TICK_SECS));
            }
        })
        .ok();
}

/// Settings → About → Check for updates.
pub fn set_enabled(s: &mut State, on: bool) {
    s.x.settings.check_updates = on;
    s.upd.enabled.store(on, Ordering::Relaxed);
    s.save_settings();
}

/// Settings → About → Check now: asks at once and says what it found.
pub fn check_now(s: &mut State) {
    if s.upd.checking {
        return;
    }
    if crate::state::no_user_files() {
        s.toast(ToastKind::Ok, "Hasami is up to date", format!("Version {} is the newest.", hasami_core::version_line()));
        return;
    }
    if !may_fetch() {
        s.toast(ToastKind::Info, "Offline", "HASAMI_OFFLINE is set (or this is a test copy): nothing is checked.");
        return;
    }
    let Some(handle) = s.handle.clone() else { return };
    s.upd.checking = true;
    std::thread::spawn(move || {
        let path = Record::path();
        let mut rec = Record::load(&path);
        let r = update::check(&mut rec, update::now(), update::fetch);
        rec.save(&path);
        handle.update(move |s: &mut State, tx| {
            tx.instant();
            s.upd.checking = false;
            s.upd.rec = rec;
            s.upd.hidden = false;
            match r {
                Err(e) => {
                    hasami_core::log::warn(format!("update check failed: {e}"));
                    s.error_toast("Couldn't check for updates", e);
                }
                Ok(()) => match s.upd.rec.latest.clone() {
                    Some(l) if update::is_newer((&l.version, l.build), current()) => {
                        // A manual check shows a skipped version again.
                        s.upd.rec.skipped = None;
                        s.upd.rec.save(&Record::path());
                        let (how, _) = update::how_to_update(&l, s.upd.install);
                        s.toast(ToastKind::Info, format!("Hasami {} is out", l.version), how);
                    }
                    _ => {
                        s.toast(ToastKind::Ok, "Hasami is up to date", format!("Version {} is the newest.", hasami_core::version_line()));
                    }
                },
            }
        });
    });
}

/// The pill's ✕: never show this version again (a newer one shows).
fn skip(s: &mut State) {
    if let Some(l) = s.upd.rec.latest.clone() {
        let path = Record::path();
        let mut rec = Record::load(&path);
        rec.skipped = Some(update::skip_key(&l.version, l.build));
        if !crate::state::no_user_files() {
            rec.save(&path);
        }
        s.upd.rec.skipped = rec.skipped;
    }
    s.upd.hidden = true;
}

/// The release the pill is about, if it shows.
pub fn offer(s: &State) -> Option<&Latest> {
    if s.upd.hidden || !s.x.settings.check_updates {
        return None;
    }
    s.upd.rec.offer(current())
}

/// The top bar's pill: "Update 0.2.0" opens the release page; ✕ skips that version.
pub fn pill(s: &State, r: El) -> El {
    let Some(l) = offer(s) else { return r };
    let (how, _) = update::how_to_update(l, s.upd.install);
    let page = if update::is_web(&l.notes_url) { l.notes_url.clone() } else { update::RELEASES_URL.to_string() };
    let label = format!("Update {}", l.version);
    let open = row()
        .key("update-pill")
        .role("button")
        .label(format!("Hasami {} is out", l.version))
        .help(format!("Hasami {} is out. {how} Click for what's new.", l.version))
        .h(28.0)
        .pl(10.0)
        .pr(4.0)
        .gap(6.0)
        .items_center()
        .radius(14.0)
        .fill(PAL.accent.alpha(0.14))
        .border(1.0, PAL.accent.alpha(0.5))
        .hover(PAL.accent.alpha(0.22))
        .cursor(Cursor::Pointer)
        .on_press_tx(move |s: &mut State, _tx: &mut Tx| crate::export::open_url(s, &page))
        .child(icon(&icons::DOWNLOAD, 13.0).color(PAL.accent_hi))
        .child(t(label, theme::LABEL, PAL.accent_hi))
        .child(kit::icon_btn("update-skip", &icons::CLOSE, "Skip this version", PAL.text_3, |s, _| skip(s)).w(22.0).h(22.0));
    r.child(open)
}

/// Settings → About: "Last checked …" for the switch's caption.
pub fn last_checked(s: &State) -> String {
    match s.upd.rec.last_check {
        None => "Not checked yet.".into(),
        Some(t) => {
            let ago = update::now().saturating_sub(t);
            let when = match ago {
                0..=119 => "just now".to_string(),
                120..=7199 => format!("{} minutes ago", ago / 60),
                7200..=172_799 => format!("{} hours ago", ago / 3600),
                _ => format!("{} days ago", ago / 86_400),
            };
            format!("Last checked {when}.")
        }
    }
}

/// `THIRD_PARTY_NOTICES.md` as installed with this copy, if it can be found.
pub fn notices_file() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    notices_beside(&exe)
}

fn notices_beside(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    let name = "THIRD_PARTY_NOTICES.md";
    [
        // The AppImage and the AUR packages (usr/lib/hasami/hasami, /usr/bin/hasami).
        dir.join("../../share/licenses/hasami").join(name),
        dir.join("../share/licenses/hasami").join(name),
        // Hasami.app (Contents/MacOS/hasami).
        dir.join("../Resources").join(name),
        // A build in a checkout (target/release/hasami).
        dir.join("../..").join(name),
    ]
    .into_iter()
    .find(|p| p.is_file())
}

/// The notices online, when no copy came with this one.
pub const NOTICES_URL: &str = "https://github.com/hanami117/hasami/blob/main/THIRD_PARTY_NOTICES.md";

/// Settings → About → Licences: the notices file, or the copy on GitHub.
pub fn show_notices(s: &mut State) {
    match notices_file() {
        Some(p) => crate::export::open_path(s, &p),
        None => crate::export::open_url(s, NOTICES_URL),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn latest(v: &str) -> Latest {
        Latest { version: v.into(), build: 1, notes_url: "https://github.com/hanami117/hasami/releases/tag/v99.0.0".into(), ..Default::default() }
    }

    #[test]
    fn a_newer_version_shows_and_skip_or_the_switch_hide_it() {
        let mut s = crate::init();
        assert!(offer(&s).is_none());
        s.upd.rec = Record { latest: Some(latest("99.0.0")), last_check: Some(1), ..Default::default() };
        assert_eq!(offer(&s).map(|l| l.version.as_str()), Some("99.0.0"));
        s.x.settings.check_updates = false;
        assert!(offer(&s).is_none());
        s.x.settings.check_updates = true;
        skip(&mut s);
        assert!(offer(&s).is_none());
        assert_eq!(s.upd.rec.skipped.as_deref(), Some("99.0.0"));
        // The same version as this one never shows.
        let mut s = crate::init();
        s.upd.rec.latest = Some(latest(update::VERSION));
        assert!(offer(&s).is_none());
    }

    #[test]
    fn nothing_is_fetched_without_a_live_app() {
        assert!(!may_fetch());
    }

    #[test]
    fn the_notices_are_found_beside_each_kind_of_install() {
        let root = std::env::temp_dir().join(format!("hasami-notices-test-{}", std::process::id()));
        let app = root.join("usr/lib/hasami");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::create_dir_all(root.join("usr/share/licenses/hasami")).unwrap();
        assert_eq!(notices_beside(&app.join("hasami")), None);
        std::fs::write(root.join("usr/share/licenses/hasami/THIRD_PARTY_NOTICES.md"), "x").unwrap();
        assert!(notices_beside(&app.join("hasami")).is_some());
        let _ = std::fs::remove_dir_all(root);
    }
}
