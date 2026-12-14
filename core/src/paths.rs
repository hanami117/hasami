//! Where Hasami keeps things: XDG paths on Linux, `~/Library` on macOS, AppData on Windows.
//! Adapted from Kotora's `core/src/paths.rs`: an absolute `$XDG_*` wins everywhere (test
//! instances use it), else the system's defaults. Nothing is ever written next to the binary or
//! into the working directory.
//!
//! macOS: settings and data in `~/Library/Application Support/Hasami` (state in its `State`
//! folder), caches in `~/Library/Caches/Hasami`, the control socket in `$TMPDIR` (per user).

use std::path::{Path, PathBuf};

const NAME: &str = "hasami";

/// The user's home folder: `HOME`, on Windows `USERPROFILE`. `None` when unset or relative.
pub fn home_dir() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    abs_var(var)
}

fn abs_var(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from).filter(|p| p.is_absolute())
}

/// `$VAR/hasami`, else `<home>/<home_rel>/hasami`, else a folder in the temp dir (never the
/// working directory).
fn xdg(var: &str, home_rel: &str, win_var: &str) -> PathBuf {
    if let Some(p) = abs_var(var) {
        return p.join(NAME);
    }
    if cfg!(target_os = "macos")
        && let Some(h) = home_dir()
    {
        return mac_dir(&h, var);
    }
    if cfg!(windows)
        && let Some(p) = abs_var(win_var)
    {
        return p.join(NAME);
    }
    match home_dir() {
        Some(h) => h.join(home_rel).join(NAME),
        None => std::env::temp_dir().join(format!("{NAME}-profile")).join(home_rel),
    }
}

/// The macOS folder for an XDG variable: Application Support (config and data, state inside
/// it) or Caches.
fn mac_dir(home: &Path, var: &str) -> PathBuf {
    let lib = home.join("Library");
    match var {
        "XDG_CACHE_HOME" => lib.join("Caches/Hasami"),
        "XDG_STATE_HOME" => lib.join("Application Support/Hasami/State"),
        _ => lib.join("Application Support/Hasami"),
    }
}

/// `$XDG_CONFIG_HOME/hasami` (`~/.config/hasami`): `config.toml`, user targets and encoders.
pub fn config_dir() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config", "APPDATA")
}

/// `$XDG_DATA_HOME/hasami` (`~/.local/share/hasami`): history, managed tools.
pub fn data_dir() -> PathBuf {
    xdg("XDG_DATA_HOME", ".local/share", "LOCALAPPDATA")
}

/// `$XDG_CACHE_HOME/hasami` (`~/.cache/hasami`): thumbnails, waveforms, work files. Safe to delete.
pub fn cache_dir() -> PathBuf {
    xdg("XDG_CACHE_HOME", ".cache", "LOCALAPPDATA")
}

/// `$XDG_STATE_HOME/hasami` (`~/.local/state/hasami`): autosaves, window state, the log.
pub fn state_dir() -> PathBuf {
    xdg("XDG_STATE_HOME", ".local/state", "LOCALAPPDATA")
}

/// The control socket: `$HASAMI_CTL_SOCKET`, else `$XDG_RUNTIME_DIR/hasami.sock`, else (macOS)
/// the user's own `$TMPDIR`, else the state folder.
pub fn ctl_socket() -> PathBuf {
    if let Some(p) = abs_var("HASAMI_CTL_SOCKET") {
        return p;
    }
    if let Some(r) = abs_var("XDG_RUNTIME_DIR") {
        return r.join("hasami.sock");
    }
    // A socket path must stay under 104 bytes on macOS: `$TMPDIR` is short and per user.
    if cfg!(target_os = "macos")
        && let Some(t) = abs_var("TMPDIR")
    {
        return t.join("hasami.sock");
    }
    state_dir().join("hasami.sock")
}

/// Where finished clips go by default: `$XDG_VIDEOS_DIR/Hasami` (from `user-dirs.dirs`), else
/// `~/Videos/Hasami` (`~/Movies/Hasami` on macOS). Configurable in Settings.
pub fn default_output_dir() -> PathBuf {
    if cfg!(target_os = "macos")
        && abs_var("XDG_VIDEOS_DIR").is_none()
        && let Some(h) = home_dir()
    {
        return h.join("Movies/Hasami");
    }
    let videos = abs_var("XDG_VIDEOS_DIR")
        .or_else(|| user_dirs_videos(&xdg_config_root()?.join("user-dirs.dirs")))
        .or_else(|| home_dir().map(|h| h.join("Videos")))
        .unwrap_or_else(|| std::env::temp_dir().join("Videos"));
    videos.join("Hasami")
}

/// Where panoramas go by default: `$XDG_PICTURES_DIR/Hasami` (from `user-dirs.dirs`), else
/// `~/Pictures/Hasami` (also on macOS). Configurable in Settings.
pub fn default_pictures_dir() -> PathBuf {
    let pics = abs_var("XDG_PICTURES_DIR")
        .or_else(|| {
            let text = std::fs::read_to_string(xdg_config_root()?.join("user-dirs.dirs")).ok()?;
            parse_user_dir(&text, "XDG_PICTURES_DIR", &home_dir()?)
        })
        .or_else(|| home_dir().map(|h| h.join("Pictures")))
        .unwrap_or_else(|| std::env::temp_dir().join("Pictures"));
    pics.join("Hasami")
}

fn xdg_config_root() -> Option<PathBuf> {
    abs_var("XDG_CONFIG_HOME").or_else(|| home_dir().map(|h| h.join(".config")))
}

/// `XDG_VIDEOS_DIR="$HOME/Clips"` from a `user-dirs.dirs` file.
fn user_dirs_videos(file: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(file).ok()?;
    parse_user_dirs_videos(&text, &home_dir()?)
}

pub(crate) fn parse_user_dirs_videos(text: &str, home: &Path) -> Option<PathBuf> {
    parse_user_dir(text, "XDG_VIDEOS_DIR", home)
}

/// `KEY="$HOME/…"` from a `user-dirs.dirs` file.
pub(crate) fn parse_user_dir(text: &str, key: &str, home: &Path) -> Option<PathBuf> {
    let line = text.lines().map(str::trim).find(|l| l.strip_prefix(key).is_some_and(|r| r.starts_with('=')))?;
    let value = line[key.len() + 1..].trim().trim_matches('"');
    let path = match value.strip_prefix("$HOME") {
        Some(rest) => home.join(rest.trim_start_matches('/')),
        None => PathBuf::from(value),
    };
    // `XDG_VIDEOS_DIR="$HOME/"` means "no Videos folder" by the spec (the same for the others).
    (path.is_absolute() && path != home).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_folders() {
        let h = Path::new("/Users/someone");
        assert_eq!(mac_dir(h, "XDG_CONFIG_HOME"), Path::new("/Users/someone/Library/Application Support/Hasami"));
        assert_eq!(mac_dir(h, "XDG_DATA_HOME"), Path::new("/Users/someone/Library/Application Support/Hasami"));
        assert_eq!(mac_dir(h, "XDG_STATE_HOME"), Path::new("/Users/someone/Library/Application Support/Hasami/State"));
        assert_eq!(mac_dir(h, "XDG_CACHE_HOME"), Path::new("/Users/someone/Library/Caches/Hasami"));
    }

    #[test]
    fn user_dirs_parsing() {
        let home = Path::new("/home/someone");
        let f = "# comment\nXDG_DESKTOP_DIR=\"$HOME/Desktop\"\nXDG_VIDEOS_DIR=\"$HOME/Clips\"\n";
        assert_eq!(parse_user_dirs_videos(f, home), Some(PathBuf::from("/home/someone/Clips")));
        assert_eq!(parse_user_dirs_videos("XDG_VIDEOS_DIR=\"/data/vids\"", home), Some(PathBuf::from("/data/vids")));
        assert_eq!(parse_user_dirs_videos("XDG_VIDEOS_DIR=\"$HOME/\"", home), None);
        assert_eq!(parse_user_dirs_videos("", home), None);
        assert_eq!(parse_user_dir("XDG_PICTURES_DIR=\"$HOME/Pics\"\nXDG_PICTURES_DIRX=\"/no\"", "XDG_PICTURES_DIR", home), Some(PathBuf::from("/home/someone/Pics")));
    }
}
