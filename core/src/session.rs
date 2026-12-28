//! Sessions set aside. When a new video opens a fresh project while the last session is still
//! waiting on the first screen (or with "Start fresh"), that session becomes a project file of
//! its own in `autosave/sessions/`, listed in Recent, instead of being overwritten. So does
//! unsaved work when a project opens over it.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::project::Project;

/// How many set-aside sessions are kept; older ones are removed.
const KEEP: usize = 20;

/// The folder under the autosave folder `autosave_dir`.
pub fn dir(autosave_dir: &Path) -> PathBuf {
    autosave_dir.join("sessions")
}

/// Is this project file a set-aside session?
pub fn is_session(path: &Path) -> bool {
    path.parent().is_some_and(|p| p.ends_with("autosave/sessions"))
}

/// A file name made of the first source's name and the time (UTC).
fn name(doc: &Project, stamp: &str) -> String {
    let first = doc.sources.first().and_then(|s| s.path.file_stem()).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let first: String = first.chars().filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | ':')).take(60).collect();
    let when = stamp.get(..19).unwrap_or(stamp).replace(':', ".");
    let first = first.trim().trim_start_matches('.');
    if first.is_empty() { format!("Session · {when}") } else { format!("{first} · {when}") }
}

/// Writes `doc` into the sessions folder. Never replaces a file.
pub fn set_aside(autosave_dir: &Path, doc: &Project) -> Result<PathBuf, String> {
    let dir = dir(autosave_dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let base = name(doc, &crate::log::stamp());
    let mut file = dir.join(format!("{base}.hasami"));
    let mut n = 2;
    while file.exists() {
        file = dir.join(format!("{base} ({n}).hasami"));
        n += 1;
    }
    std::fs::write(&file, doc.to_json()).map_err(|e| format!("{}: {e}", file.display()))?;
    prune(&dir, KEEP);
    Ok(file)
}

/// The set-aside session that holds `doc` already (its scroll and selection aside), so going
/// back and forth between two sessions doesn't fill the folder with copies.
pub fn kept(autosave_dir: &Path, doc: &Project) -> Option<PathBuf> {
    let files = std::fs::read_dir(dir(autosave_dir)).ok()?.flatten().map(|e| e.path());
    files.filter(|p| p.extension().is_some_and(|e| e == "hasami")).find(|p| {
        Project::load(p).is_ok_and(|mut old| {
            old.view = doc.view.clone();
            old == *doc
        })
    })
}

fn prune(dir: &Path, keep: usize) {
    let Ok(read) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(SystemTime, PathBuf)> = read.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "hasami")).filter_map(|p| Some((p.metadata().ok()?.modified().ok()?, p))).collect();
    files.sort_by(|a, b| b.cmp(a));
    for (_, p) in files.into_iter().skip(keep) {
        let _ = std::fs::remove_file(p);
    }
}

/// "just now", "5 minutes ago", "2 hours ago", "yesterday", "3 days ago".
pub fn ago(since: Duration) -> String {
    let secs = since.as_secs();
    let plural = |n: u64, unit: &str| format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" });
    match secs {
        0..60 => "just now".into(),
        60..3600 => plural(secs / 60, "minute"),
        3600..86_400 => plural(secs / 3600, "hour"),
        86_400..172_800 => "yesterday".into(),
        _ => plural(secs / 86_400, "day"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        let t = |s| ago(Duration::from_secs(s));
        assert_eq!(t(5), "just now");
        assert_eq!(t(60), "1 minute ago");
        assert_eq!(t(7300), "2 hours ago");
        assert_eq!(t(90_000), "yesterday");
        assert_eq!(t(300_000), "3 days ago");
    }

    #[test]
    fn a_session_set_aside_loads_again_and_replaces_nothing() {
        let tmp = std::env::temp_dir().join(format!("hasami-session-{}", std::process::id()));
        let autosave = tmp.join("autosave");
        let mut doc = Project::default();
        doc.add_source(PathBuf::from("/v/Sunset over the bay.mp4"));
        let a = set_aside(&autosave, &doc).unwrap();
        let b = set_aside(&autosave, &doc).unwrap();
        assert_ne!(a, b);
        assert!(is_session(&a) && !is_session(&autosave.join("current.hasami")));
        assert!(a.file_name().unwrap().to_string_lossy().starts_with("Sunset over the bay · "));
        assert_eq!(Project::load(&a).unwrap(), doc);
        // Kept already, wherever it was scrolled; not once it is edited.
        assert!(kept(&autosave, &doc).is_some_and(|p| p == a || p == b));
        let mut edited = doc.clone();
        edited.add_source(PathBuf::from("/v/b.mp4"));
        assert_eq!(kept(&autosave, &edited), None);
        prune(&dir(&autosave), 1);
        assert_eq!(std::fs::read_dir(dir(&autosave)).unwrap().count(), 1);
        std::fs::remove_dir_all(&tmp).unwrap();
    }
}
