//! Finding the external tools (ffmpeg, ffprobe, yt-dlp, gifski) and their versions. They are
//! always run as processes with argv vectors, never through a shell.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// A tool found on this system.
#[derive(Clone, Debug)]
pub struct Found {
    pub path: PathBuf,
    /// The first line of `--version` / `-version`, if it answered.
    pub version: Option<String>,
}

/// How to install a missing package on this system: `brew install mpv` on macOS,
/// `Arch: pacman -S mpv` elsewhere.
pub fn install_hint(package: &str) -> String {
    if cfg!(target_os = "macos") { format!("brew install {package}") } else { format!("Arch: pacman -S {package}") }
}

/// Where Homebrew (Apple silicon, then Intel) and MacPorts put their tools. An app opened from
/// the Finder or the Dock gets only `/usr/bin:/bin:/usr/sbin:/sbin` as `PATH`.
pub const MAC_TOOL_DIRS: [&str; 3] = ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"];

/// The tools that came with this copy: a `tools` folder beside the binary. The AppImage has
/// ffmpeg, ffprobe and gifski in `usr/lib/hasami/tools`, the macOS app in
/// `Contents/MacOS/tools`. A build from source or a distribution package has none and uses the
/// system's.
pub fn bundled_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    bundled_dir_of(&exe)
}

fn bundled_dir_of(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?.join("tools");
    dir.is_dir().then_some(dir)
}

/// The folders searched for tools: the bundled ones first, then `PATH`, then on macOS
/// [`MAC_TOOL_DIRS`] missing from it.
fn search_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = bundled_dir().into_iter().collect();
    for d in std::env::var_os("PATH").map(|p| std::env::split_paths(&p).filter(|d| d.is_absolute()).collect::<Vec<_>>()).unwrap_or_default() {
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    if cfg!(target_os = "macos") {
        for d in MAC_TOOL_DIRS.map(PathBuf::from) {
            if !dirs.contains(&d) {
                dirs.push(d);
            }
        }
    }
    dirs
}

/// `name` among the bundled tools or on `PATH` (with `.exe` on Windows; on macOS also in
/// Homebrew's folders).
pub fn which(name: &str) -> Option<PathBuf> {
    let exe = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    search_dirs().into_iter().map(|d| d.join(&exe)).find(|p| is_executable(p))
}

/// `PATH` for the tools Hasami starts: the bundled tools first, so yt-dlp (which runs ffmpeg by
/// name) finds the same ffmpeg, and on macOS Homebrew's folders added (an app opened from the
/// Finder has none; yt-dlp also runs a JavaScript runtime by name). `None` when nothing is
/// missing. The caller sets it before any thread starts.
pub fn child_path() -> Option<std::ffi::OsString> {
    let now: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    let want = path_with(bundled_dir(), &now, cfg!(target_os = "macos"));
    (want != now).then(|| std::env::join_paths(&want).ok()).flatten()
}

/// `now` with `bundled` in front (moved there if it was later) and, on macOS, the Homebrew and
/// MacPorts folders it lacks at the end.
fn path_with(bundled: Option<PathBuf>, now: &[PathBuf], mac: bool) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = bundled.into_iter().collect();
    for d in now {
        if !v.contains(d) {
            v.push(d.clone());
        }
    }
    if mac {
        for d in MAC_TOOL_DIRS.map(PathBuf::from) {
            if !v.contains(&d) {
                v.push(d);
            }
        }
    }
    v
}

fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        p.metadata().map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
    }
    #[cfg(not(unix))]
    p.is_file()
}

/// Finds `name` and asks for its version (`version_flag`: `-version` for ffmpeg, `--version`
/// for the others). Blocks for the child: call off the UI thread.
pub fn find(name: &str, version_flag: &str) -> Option<Found> {
    let path = which(name)?;
    let version = Command::new(&path)
        .arg(version_flag)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).lines().next().map(|l| l.trim().to_string()))
        .filter(|l| !l.is_empty());
    Some(Found { path, version })
}

/// This ffmpeg has the filter `name` (`ffmpeg -filters`). Homebrew's ffmpeg, for one, is built
/// without libass, so it has no `subtitles` filter. Blocks for the child: call off the UI thread.
pub fn has_filter(ffmpeg: &Path, name: &str) -> bool {
    Command::new(ffmpeg)
        .args(["-hide_banner", "-filters"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).lines().any(|l| l.split_whitespace().nth(1) == Some(name)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_tools_come_first_in_the_childrens_path() {
        let p = |v: &[&str]| v.iter().map(PathBuf::from).collect::<Vec<_>>();
        let now = p(&["/usr/bin", "/app/tools", "/bin"]);
        assert_eq!(path_with(Some("/app/tools".into()), &now, false), p(&["/app/tools", "/usr/bin", "/bin"]));
        assert_eq!(path_with(None, &now, false), now);
        let mac = path_with(None, &p(&["/usr/bin", "/opt/homebrew/bin"]), true);
        assert_eq!(mac, p(&["/usr/bin", "/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"]));
    }

    #[test]
    fn the_bundled_folder_is_beside_the_binary_when_it_exists() {
        let dir = std::env::temp_dir().join(format!("hasami-tools-test-{}", std::process::id()));
        let exe = dir.join("hasami");
        assert_eq!(bundled_dir_of(&exe), None);
        std::fs::create_dir_all(dir.join("tools")).unwrap();
        assert_eq!(bundled_dir_of(&exe), Some(dir.join("tools")));
        let _ = std::fs::remove_dir_all(dir);
    }
}
