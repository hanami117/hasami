//! The update check (no UI: `app/src/update.rs` has the notice and the switch).
//!
//! Hasami has no web site and no server of its own. Each release carries a small `latest.json`
//! asset, and GitHub always serves the newest release's copy at a stable address
//! ([`LATEST_URL`]). Once per UTC day while the app runs (at start, then from an hourly timer
//! that asks [`due`]), a worker thread fetches that file with `curl`: a plain GET with the
//! User-Agent `Hasami/<version>`, nothing else. A failed check is only logged and tried again
//! about an hour later.
//!
//! A newer version (semver, then the build number) that the user hasn't skipped shows a quiet
//! notice in the top bar. Nothing is ever downloaded or installed by the app: "Download" opens
//! the browser, and a copy from a package manager is told to update there.
//!
//! The switch is `check_updates` in `config.toml` (Settings → About → Check for updates); off,
//! nothing is sent. `HASAMI_OFFLINE=1`, test instances and headless runs never fetch.
//! `HASAMI_UPDATE_URL` points the check somewhere else (testing).
//!
//! When the last check ran, its answer and the skipped version live in
//! `$XDG_STATE_HOME/hasami/update.json`: state, not settings.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// This build's version (the workspace's).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The newest release's `latest.json`. GitHub redirects `releases/latest/download/<name>` to
/// the asset of the release marked Latest (drafts and pre-releases are never Latest).
pub const LATEST_URL: &str = "https://github.com/hanami117/hasami/releases/latest/download/latest.json";

/// The release page, for "What's new" when the file names none.
pub const RELEASES_URL: &str = "https://github.com/hanami117/hasami/releases/latest";

/// Seconds in a day: checks go by UTC day.
pub const DAY: u64 = 86_400;

/// A failed check is tried again after this long (a little under the hourly timer, so a tick
/// that comes early still retries).
pub const RETRY: u64 = 55 * 60;

/// How often the running app asks whether a check is due, in seconds. A wall-clock comparison,
/// so a computer that slept through the day is caught within the hour after it wakes.
pub const TICK_SECS: u64 = 3600;

/// The whole request (connect, TLS, redirects, body), in seconds.
const TIMEOUT_SECS: u32 = 8;

/// The biggest answer read (the real file is a few hundred bytes).
const MAX_BYTES: usize = 64 * 1024;

/// `latest.json`. Every field but `version` may be missing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Latest {
    pub version: String,
    /// The build of that version (the repo's `BUILD` file); missing reads as 1.
    #[serde(default)]
    pub build: u32,
    /// The release day, `YYYY-MM-DD`.
    #[serde(default)]
    pub date: String,
    /// The release page.
    #[serde(default)]
    pub notes_url: String,
    #[serde(default)]
    pub downloads: Downloads,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Downloads {
    /// The Linux x86_64 AppImage (stable name).
    pub appimage: String,
    /// The macOS disk image, Apple silicon (stable name).
    pub macos_dmg: String,
    /// The source tarball of that release.
    pub linux_tarball: String,
    /// The AUR packages' pages.
    pub aur: String,
    pub aur_bin: String,
}

// ---- versions ----

/// A semantic version: `1.2.3`, `v1.2.3`, `1.2.3-beta.2` (build metadata after `+` ignored).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Vec<String>,
}

impl Version {
    pub fn parse(s: &str) -> Option<Version> {
        let s = s.trim();
        let s = s.strip_prefix('v').unwrap_or(s);
        let s = s.split('+').next()?;
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (s, None),
        };
        let mut nums = core.split('.').map(|n| (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).then(|| n.parse::<u64>().ok()).flatten());
        let (major, minor, patch) = (nums.next()??, nums.next()??, nums.next()??);
        if nums.next().is_some() {
            return None;
        }
        let pre = match pre {
            Some(p) if p.is_empty() || p.split('.').any(str::is_empty) => return None,
            Some(p) => p.split('.').map(String::from).collect(),
            None => Vec::new(),
        };
        Some(Version { major, minor, patch, pre })
    }
}

impl Ord for Version {
    /// Semver order: numbers first; a pre-release sorts before its release; pre-release parts
    /// compare as numbers when both are numbers, else as text, numbers first.
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch)).then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => {
                for (a, b) in self.pre.iter().zip(&other.pre) {
                    let o = match (a.parse::<u64>(), b.parse::<u64>()) {
                        (Ok(x), Ok(y)) => x.cmp(&y),
                        (Ok(_), Err(_)) => Ordering::Less,
                        (Err(_), Ok(_)) => Ordering::Greater,
                        (Err(_), Err(_)) => a.cmp(b),
                    };
                    if o != Ordering::Equal {
                        return o;
                    }
                }
                self.pre.len().cmp(&other.pre.len())
            }
        })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// A missing build (0) counts as build 1.
pub fn build_of(build: u32) -> u32 {
    build.max(1)
}

/// This copy's build (the `BUILD` file).
pub fn this_build() -> u32 {
    crate::BUILD.trim().parse().unwrap_or(1)
}

/// `candidate` is newer than `current`: a higher version, or the same version with a higher
/// build. An unreadable version is never newer.
pub fn is_newer(candidate: (&str, u32), current: (&str, u32)) -> bool {
    match (Version::parse(candidate.0), Version::parse(current.0)) {
        (Some(a), Some(b)) => match a.cmp(&b) {
            Ordering::Greater => true,
            Ordering::Equal => build_of(candidate.1) > build_of(current.1),
            Ordering::Less => false,
        },
        _ => false,
    }
}

// ---- the record ----

/// What the checks remember (`update.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Record {
    /// The last check that got an answer (Unix seconds).
    pub last_check: Option<u64>,
    /// The last try, answered or not.
    pub last_attempt: Option<u64>,
    /// The last answer.
    pub latest: Option<Latest>,
    /// "Skip this version": `version` or `version-build`.
    pub skipped: Option<String>,
}

impl Record {
    pub fn path() -> PathBuf {
        crate::paths::state_dir().join("update.json")
    }

    pub fn load(path: &Path) -> Record {
        std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, s).is_ok() {
                let _ = std::fs::rename(&tmp, path);
            }
        }
    }

    /// The release the notice is about: newer than this copy and not skipped.
    pub fn offer(&self, current: (&str, u32)) -> Option<&Latest> {
        let l = self.latest.as_ref()?;
        let key = skip_key(&l.version, l.build);
        (is_newer((&l.version, l.build), current) && self.skipped.as_deref() != Some(key.as_str())).then_some(l)
    }
}

/// How a skipped release is remembered: `0.2.0`, or `0.2.0-3` from build 2 on.
pub fn skip_key(version: &str, build: u32) -> String {
    if build_of(build) == 1 { version.to_string() } else { format!("{version}-{build}") }
}

/// The UTC day of a Unix time.
pub fn utc_day(t: u64) -> u64 {
    t / DAY
}

/// A check is due: none answered yet today (UTC), and the last failed try (if any) is more
/// than [`RETRY`] old.
pub fn due(rec: &Record, now: u64) -> bool {
    let checked_today = rec.last_check.is_some_and(|t| utc_day(t) == utc_day(now) && t <= now);
    let tried_lately = rec.last_attempt.is_some_and(|t| t <= now && now - t < RETRY);
    !checked_today && !tried_lately
}

/// Runs one check into `rec` (the caller saves it). `fetch` does the request.
pub fn check(rec: &mut Record, now: u64, fetch: impl FnOnce() -> Result<Latest, String>) -> Result<(), String> {
    rec.last_attempt = Some(now);
    let answer = fetch()?;
    rec.last_check = Some(now);
    rec.latest = Some(answer);
    Ok(())
}

// ---- how this copy was installed ----

/// How this copy was installed, which says how to update it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Install {
    /// The AppImage: download the new one.
    AppImage,
    /// The app bundle from the disk image: download the new one.
    MacApp,
    /// A package (`/usr/…`: the AUR's hasami or hasami-bin): the package manager updates it.
    Package,
    /// `install.sh` (`~/.local/bin`) or a build in a checkout: pull and build again.
    Source,
}

/// From the running binary's path and the AppImage runtime's variables.
pub fn install_kind(exe: &Path, appimage: bool) -> Install {
    let s = exe.to_string_lossy();
    if appimage {
        Install::AppImage
    } else if s.contains(".app/Contents/MacOS/") {
        Install::MacApp
    } else if s.starts_with("/usr/") || s.starts_with("/opt/") {
        Install::Package
    } else {
        Install::Source
    }
}

/// This copy's kind.
pub fn this_install() -> Install {
    let exe = std::env::current_exe().unwrap_or_default();
    install_kind(&exe, std::env::var_os("APPIMAGE").is_some() && std::env::var_os("APPDIR").is_some())
}

/// What the notice says about updating, and the link its main button opens (`None`: no
/// download, the text says what to do).
pub fn how_to_update(latest: &Latest, install: Install) -> (String, Option<String>) {
    let page = if latest.notes_url.is_empty() { RELEASES_URL.to_string() } else { latest.notes_url.clone() };
    match install {
        Install::AppImage => ("Download the new AppImage and replace this one.".into(), Some(nonempty(&latest.downloads.appimage).unwrap_or(page))),
        Install::MacApp => ("Download the new disk image and drag Hasami to Applications again.".into(), Some(nonempty(&latest.downloads.macos_dmg).unwrap_or(page))),
        Install::Package => ("Update it with your package manager (for example, your AUR helper).".into(), None),
        Install::Source => ("In your copy of the source: git pull, then ./install.sh.".into(), None),
    }
}

fn nonempty(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_string())
}

/// A link from `latest.json` that may be opened: https only.
pub fn is_web(url: &str) -> bool {
    url.starts_with("https://") && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

// ---- fetching ----

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Where to ask: [`LATEST_URL`], or `HASAMI_UPDATE_URL`.
pub fn url() -> String {
    std::env::var("HASAMI_UPDATE_URL").ok().filter(|u| !u.is_empty()).unwrap_or_else(|| LATEST_URL.to_string())
}

/// The curl arguments: quiet, https only (also after redirects), failing on HTTP errors.
pub fn curl_args(url: &str) -> Vec<String> {
    let mut a: Vec<String> = ["-fsSL", "--proto", "=https", "--proto-redir", "=https", "--max-redirs", "5", "--max-time"].map(String::from).to_vec();
    a.push(TIMEOUT_SECS.to_string());
    a.push("-A".into());
    a.push(format!("Hasami/{VERSION}"));
    a.push("--".into());
    a.push(url.to_string());
    a
}

/// Reads an answer.
pub fn parse(body: &[u8]) -> Result<Latest, String> {
    if body.len() > MAX_BYTES {
        return Err("latest.json is too big".into());
    }
    let l: Latest = serde_json::from_slice(body).map_err(|e| format!("bad latest.json: {e}"))?;
    if Version::parse(&l.version).is_none() {
        return Err(format!("bad version in latest.json: {:?}", l.version));
    }
    Ok(l)
}

/// Fetches `latest.json` with curl. Blocks up to a few seconds: call off the UI thread.
pub fn fetch() -> Result<Latest, String> {
    let curl = crate::tools::which("curl").ok_or("curl is not installed")?;
    let out = Command::new(curl).args(curl_args(&url())).stdin(Stdio::null()).stderr(Stdio::piped()).output().map_err(|e| format!("curl: {e}"))?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if why.is_empty() { format!("curl stopped (exit code {})", out.status.code().map_or("?".into(), |c| c.to_string())) } else { why });
    }
    parse(&out.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn latest(v: &str, b: u32) -> Latest {
        Latest { version: v.into(), build: b, ..Default::default() }
    }

    #[test]
    fn versions_compare_like_semver() {
        let newer = |a: &str, b: &str| Version::parse(a).unwrap() > Version::parse(b).unwrap();
        assert!(newer("0.1.1", "0.1.0"));
        assert!(newer("0.10.0", "0.9.9"));
        assert!(newer("1.0.0", "1.0.0-rc.2"));
        assert!(newer("1.0.0-rc.10", "1.0.0-rc.2"));
        assert!(newer("1.0.0-beta", "1.0.0-2"));
        assert!(newer("v2.0.0", "1.9.9"));
        assert!(!newer("0.1.0", "0.1.0+build5"));
        for bad in ["", "1", "1.2", "1.2.3.4", "1.x.3", "1.2.3-", "1.2.3-a..b"] {
            assert!(Version::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_higher_build_of_the_same_version_is_newer() {
        assert!(is_newer(("0.1.0", 2), ("0.1.0", 1)));
        assert!(is_newer(("0.1.0", 2), ("0.1.0", 0)));
        assert!(!is_newer(("0.1.0", 0), ("0.1.0", 1)));
        assert!(!is_newer(("0.1.0", 9), ("0.1.1", 1)));
        assert!(!is_newer(("garbage", 9), ("0.1.0", 1)));
    }

    #[test]
    fn checks_once_per_utc_day_and_retry_a_failure_after_an_hour() {
        let day = 20_000 * DAY;
        let mut rec = Record::default();
        assert!(due(&rec, day + 10));
        check(&mut rec, day + 10, || Ok(latest("0.2.0", 1))).unwrap();
        assert!(!due(&rec, day + 10 + 5 * 3600));
        assert!(due(&rec, day + DAY + 1));
        // A failure: tried, not checked; again only after RETRY.
        let mut rec = Record::default();
        assert!(check(&mut rec, day + 100, || Err("no network".into())).is_err());
        assert_eq!((rec.last_check, rec.last_attempt), (None, Some(day + 100)));
        assert!(!due(&rec, day + 100 + 600));
        assert!(due(&rec, day + 100 + RETRY));
        // A clock set back doesn't block the check forever.
        let rec = Record { last_check: Some(day + DAY * 5), last_attempt: Some(day + DAY * 5), ..Default::default() };
        assert!(due(&rec, day + 1));
    }

    #[test]
    fn the_offer_is_newer_and_not_skipped() {
        let mut rec = Record { latest: Some(latest("0.2.0", 1)), ..Default::default() };
        assert!(rec.offer(("0.1.0", 1)).is_some());
        assert!(rec.offer(("0.2.0", 1)).is_none());
        rec.skipped = Some(skip_key("0.2.0", 1));
        assert!(rec.offer(("0.1.0", 1)).is_none());
        rec.latest = Some(latest("0.2.0", 2));
        assert_eq!(skip_key("0.2.0", 2), "0.2.0-2");
        assert!(rec.offer(("0.1.0", 1)).is_some(), "a new build of a skipped version shows again");
    }

    #[test]
    fn reads_latest_json_and_ignores_unknown_fields() {
        let body = br#"{"version":"0.2.0","build":1,"date":"2027-01-10","notes_url":"https://github.com/hanami117/hasami/releases/tag/v0.2.0",
            "downloads":{"appimage":"https://github.com/hanami117/hasami/releases/latest/download/Hasami-x86_64.AppImage","future":"x"},"minimum_supported":null}"#;
        let l = parse(body).unwrap();
        assert_eq!(l.version, "0.2.0");
        assert!(l.downloads.appimage.ends_with("Hasami-x86_64.AppImage"));
        assert!(parse(br#"{"version":"soon"}"#).is_err());
        assert!(parse(b"<html>404</html>").is_err());
        assert!(parse(&vec![b' '; MAX_BYTES + 1]).is_err());
    }

    #[test]
    fn the_install_kind_follows_the_binary() {
        assert_eq!(install_kind(Path::new("/tmp/.mount_HasamiX/usr/lib/hasami/hasami"), true), Install::AppImage);
        assert_eq!(install_kind(Path::new("/Applications/Hasami.app/Contents/MacOS/hasami"), false), Install::MacApp);
        assert_eq!(install_kind(Path::new("/usr/bin/hasami"), false), Install::Package);
        assert_eq!(install_kind(Path::new("/usr/lib/hasami/hasami"), false), Install::Package);
        assert_eq!(install_kind(Path::new("/home/someone/.local/bin/hasami"), false), Install::Source);
        let l = Latest { notes_url: "https://example.org/notes".into(), ..latest("0.2.0", 1) };
        assert_eq!(how_to_update(&l, Install::AppImage).1.as_deref(), Some("https://example.org/notes"));
        assert!(how_to_update(&l, Install::Package).1.is_none());
    }

    #[test]
    fn curl_stays_on_https_and_sends_only_the_version() {
        let a = curl_args(LATEST_URL);
        assert!(a.windows(2).any(|w| w == ["--proto", "=https"]));
        assert!(a.windows(2).any(|w| w == ["--proto-redir", "=https"]));
        assert_eq!(a.last().unwrap(), LATEST_URL);
        assert!(a.contains(&format!("Hasami/{VERSION}")));
        assert!(is_web("https://github.com/x"));
        assert!(!is_web("http://github.com/x"));
        assert!(!is_web("file:///etc/passwd"));
        assert!(!is_web("https://a b"));
    }

    #[test]
    fn the_record_round_trips() {
        let dir = std::env::temp_dir().join(format!("hasami-update-test-{}", std::process::id()));
        let path = dir.join("update.json");
        let rec = Record { last_check: Some(5), last_attempt: Some(6), latest: Some(latest("0.2.0", 3)), skipped: Some("0.1.9".into()) };
        rec.save(&path);
        assert_eq!(Record::load(&path), rec);
        assert_eq!(Record::load(&dir.join("missing.json")), Record::default());
        let _ = std::fs::remove_dir_all(dir);
    }
}
