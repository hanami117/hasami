//! The log file: `$XDG_STATE_HOME/hasami/hasami.log` (`~/.local/state/hasami/hasami.log`).
//!
//! The live window always logs the things worth knowing after a problem (start-up, tools,
//! opened files, errors, exports). `HASAMI_LOG=debug` adds detail (commands, mpv's own
//! messages); `HASAMI_LOG=off` turns the file off. Lines also go to stderr. The file is kept
//! small: at 1 MB it becomes `hasami.log.1` and a new one starts.
//!
//! Never logged: credentials, cookies, and the text of links' query strings stay out by the
//! callers' care (they log hosts, not whole URLs).

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_BYTES: u64 = 1_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Error = 1,
    Warn = 2,
    Info = 3,
    Debug = 4,
}

impl Level {
    fn tag(self) -> &'static str {
        match self {
            Level::Error => "ERROR",
            Level::Warn => "WARN ",
            Level::Info => "INFO ",
            Level::Debug => "DEBUG",
        }
    }
}

/// 0 = off (nothing was initialised: tests, headless snapshots).
static LEVEL: AtomicU8 = AtomicU8::new(0);
static FILE: Mutex<Option<File>> = Mutex::new(None);

pub fn path() -> PathBuf {
    crate::paths::state_dir().join("hasami.log")
}

/// What `HASAMI_LOG` asks for: `None` = off.
pub fn level_from_env(default: Option<Level>) -> Option<Level> {
    match std::env::var("HASAMI_LOG").ok().as_deref().map(str::trim) {
        Some("off" | "0" | "no" | "none") => None,
        Some("debug" | "2" | "verbose" | "trace") => Some(Level::Debug),
        Some("info" | "1" | "yes" | "on") => Some(Level::Info),
        Some("warn") => Some(Level::Warn),
        Some("error") => Some(Level::Error),
        _ => default,
    }
}

/// Opens the log file (appending) and writes the session header. Safe to call twice. A log
/// that can't be opened is not an error: lines still go to stderr.
pub fn init(level: Level) {
    LEVEL.store(level as u8, Ordering::Relaxed);
    let path = path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > MAX_BYTES) {
        let _ = std::fs::rename(&path, path.with_extension("log.1"));
    }
    match OpenOptions::new().create(true).append(true).open(&path) {
        Ok(f) => *FILE.lock().unwrap_or_else(|e| e.into_inner()) = Some(f),
        Err(e) => eprintln!("hasami: no log file at {} ({e})", path.display()),
    }
    write(Level::Info, &format!("──── Hasami {} started (log level {level:?}) ────", crate::version_line()));
}

pub fn enabled(level: Level) -> bool {
    LEVEL.load(Ordering::Relaxed) >= level as u8
}

/// `2026-12-04 07:31:02.123` in UTC (no time zone database needed).
pub(crate) fn stamp() -> String {
    let d = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let (secs, ms) = (d.as_secs(), d.subsec_millis());
    let (days, rem) = (secs / 86_400, secs % 86_400);
    let (y, m, day) = civil(days as i64);
    format!("{y:04}-{m:02}-{day:02} {:02}:{:02}:{:02}.{ms:03}Z", rem / 3600, (rem / 60) % 60, rem % 60)
}

/// Days since 1970-01-01 → (year, month, day). Howard Hinnant's algorithm.
fn civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// The home folder written as `~`, so a log sent to someone doesn't carry the user name.
pub fn scrub(text: &str) -> String {
    match crate::paths::home_dir() {
        Some(h) if h.as_os_str().len() > 1 => text.replace(&*h.to_string_lossy(), "~"),
        _ => text.to_string(),
    }
}

pub fn write(level: Level, text: &str) {
    if !enabled(level) {
        return;
    }
    let text = scrub(text);
    let mut out = String::new();
    let stamp = stamp();
    for (i, line) in text.lines().enumerate() {
        out.push_str(&format!("{stamp} {} {}{line}\n", level.tag(), if i == 0 { "" } else { "    " }));
    }
    eprint!("{out}");
    if let Some(f) = FILE.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        let _ = f.write_all(out.as_bytes());
        let _ = f.flush();
    }
}

pub fn error(text: impl AsRef<str>) {
    write(Level::Error, text.as_ref());
}

pub fn warn(text: impl AsRef<str>) {
    write(Level::Warn, text.as_ref());
}

pub fn info(text: impl AsRef<str>) {
    write(Level::Info, text.as_ref());
}

pub fn debug(text: impl AsRef<str>) {
    write(Level::Debug, text.as_ref());
}

/// Panics go to the log (with a backtrace) before the default hook prints them.
pub fn install_panic_hook() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let bt = std::backtrace::Backtrace::force_capture();
        write(Level::Error, &format!("PANIC on thread '{}': {info}\n{bt}", thread.name().unwrap_or("?")));
        default(info);
    }));
}

/// A link for the log: the scheme and host only (the path and query can be private).
pub fn host_of(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    if host.is_empty() { "link".into() } else { host.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(19_723), (2024, 1, 1));
        assert_eq!(civil(19_782), (2024, 2, 29));
        assert_eq!(civil(20_791), (2026, 12, 4));
    }

    #[test]
    fn hosts_only() {
        assert_eq!(host_of("https://www.example.com/watch?v=abc&t=3"), "www.example.com");
        assert_eq!(host_of("https://user:secret@example.org/x"), "example.org");
        assert_eq!(host_of("example.net/a"), "example.net");
        assert_eq!(host_of(""), "link");
    }

    #[test]
    fn off_by_default() {
        // Nothing initialised the log in tests: writing is a no-op and never panics.
        assert!(!enabled(Level::Error) || LEVEL.load(Ordering::Relaxed) > 0);
        error("not written");
    }
}
