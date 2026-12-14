//! yt-dlp glue: a pasted link becomes a card in the rail (title, length, thumbnail from
//! `yt-dlp -J`), which downloads the whole video or just a part and then turns into a normal
//! source. Every pasted or dropped link gets a card at once, and the card shows how it went.
//! yt-dlp runs with `--ignore-config` and reads browser cookies only when the user's settings
//! name a browser or the user presses "Try with … cookies" on a card. A Reddit post is resolved
//! first (`core::reddit`), so yt-dlp gets the original media; the card says where it comes from.

use std::path::PathBuf;

use hasami_core::probe::size_label;
use hasami_core::project::parse_time;
use hasami_core::log;
use hasami_core::reddit::{self, Failure, Found, Origin, Strategy};
use hasami_core::ytdlp::{self, DlEvent, DlHandle, Download, ErrorKind, Problem, Quality, Stop, VideoInfo};
use rune::{Color, Cursor, El, Pixels, TextEdit, TextStyle, Tx, col, el, icon, row, text, text_input};

use crate::icons;
use crate::kit::{self, t};
use crate::state::{State, ToastKind};
use crate::theme::{self, PAL};

const THUMB: (u32, u32) = (208, 116);

pub enum CardState {
    Fetching,
    Ready,
    Downloading { frac: f32, speed: f64, eta: Option<f64>, downloaded: u64 },
    /// Stopped by the user: yt-dlp is finishing, and what arrived is put together.
    Saving,
    Failed(Problem),
}

pub struct Card {
    pub id: u64,
    pub url: String,
    pub site: String,
    pub info: Option<VideoInfo>,
    /// A Reddit post's media: what is downloaded instead of the card's link.
    pub origin: Option<Origin>,
    pub state: CardState,
    pub thumb: Option<Pixels>,
    /// The browser whose cookies yt-dlp reads for this link; `None` = none.
    cookies: Option<String>,
    /// The browser "Try with … cookies" would use, found when a login is asked for.
    browser: String,
    handle: Option<DlHandle>,
    /// "Just a part…" is open: the range fields show.
    pub part: bool,
    pub from: TextEdit,
    pub to: TextEdit,
    /// How much picture to take; starts at the Settings default.
    pub quality: Quality,
    /// The quality choices show.
    pub picking: bool,
    /// ✕ was pressed while downloading: "Keep what was downloaded?" shows (the download goes on
    /// until answered).
    pub asking: bool,
}

#[derive(Default)]
pub struct Downloads {
    pub cards: Vec<Card>,
    next: u64,
}

impl Downloads {
    fn card(&mut self, id: u64) -> Option<&mut Card> {
        self.cards.iter_mut().find(|c| c.id == id)
    }

    /// Asks every running download to stop, leaving its files (Hasami is closing: a live
    /// recording must not be thrown away). Returns how many there were.
    pub fn cancel_all(&self) -> usize {
        let live: Vec<&DlHandle> = self.cards.iter().filter_map(|c| c.handle.as_ref()).collect();
        for h in &live {
            h.cancel(Stop::Leave);
        }
        live.len()
    }

    pub fn all_finished(&self) -> bool {
        self.cards.iter().filter_map(|c| c.handle.as_ref()).all(DlHandle::is_finished)
    }
}

pub fn has_cards(s: &State) -> bool {
    !s.dl.cards.is_empty()
}

/// Where downloads are kept: a folder next to the finished clips.
fn download_dir(s: &State) -> PathBuf {
    s.x.settings.out_dir().join("Downloads")
}

/// Ctrl+V anywhere, a dropped link, or Enter in the link field: links become cards, file
/// paths sources. Whatever arrives is logged and answered.
pub fn paste(s: &mut State, text: &str) {
    let text = text.trim();
    // Paths, or the `file://` addresses a file manager copies (percent-encoded).
    let paths: Vec<PathBuf> = crate::dnd::parse_uri_list(text).0.into_iter().filter(|p| p.is_file()).collect();
    if !paths.is_empty() {
        s.add_paths(&paths);
        return;
    }
    let links = ytdlp::links_in(text);
    if links.is_empty() {
        log::info(format!("paste: no link or file in {} character(s)", text.chars().count()));
        if text.is_empty() {
            s.toast(ToastKind::Info, "Nothing to paste", "Copy a web address (https://…) or a video file first.");
        } else {
            s.toast(ToastKind::Info, "That isn't a link", "Paste a web address (https://…), or drop a video file.");
        }
        return;
    }
    // Cards go on top: the first link ends up first.
    for url in links.into_iter().rev() {
        add_url(s, url);
    }
}

pub fn submit_link(s: &mut State) {
    let text = s.url.text.clone();
    s.url.clear();
    paste(s, &text);
}

/// A link arrived: it has a card at once, in the Library.
pub fn add_url(s: &mut State, url: String) {
    let url = ytdlp::clean_url(&url);
    let host = log::host_of(&url);
    s.leave_resume();
    if let Some(src) = s.doc.sources.iter().find(|x| x.url.as_deref().is_some_and(|u| ytdlp::clean_url(u) == url)).map(|x| x.id) {
        log::info(format!("link from {host}: already in the Library"));
        s.toast(ToastKind::Info, "Already in the Library", "This link was downloaded before.");
        s.set_current(src);
        return;
    }
    // The card must be on screen, also in the stacked layout (its Sources pane).
    s.reveal_sources();
    if let Some(i) = s.dl.cards.iter().position(|c| c.url == url) {
        log::info(format!("link from {host}: it already has a card"));
        let card = s.dl.cards.remove(i);
        let (id, failed) = (card.id, matches!(card.state, CardState::Failed(_)));
        s.dl.cards.insert(0, card);
        if failed {
            read(s, id);
        }
        return;
    }
    let cookies = s.x.settings.cookies_from_browser.clone().filter(|b| !b.is_empty());
    let card = new_card(s, url, cookies);
    let id = card.id;
    s.dl.cards.insert(0, card);
    read(s, id);
}

fn new_card(s: &mut State, url: String, cookies: Option<String>) -> Card {
    s.dl.next += 1;
    let site = ytdlp::site_of(&url);
    let quality = s.x.settings.download_quality;
    Card { id: s.dl.next, url, site, info: None, origin: None, state: CardState::Fetching, thumb: None, cookies, browser: String::new(), handle: None, part: false, from: TextEdit::new(""), to: TextEdit::new(""), quality, picking: false, asking: false }
}

/// Asks yt-dlp what the card's link is.
fn read(s: &mut State, id: u64) {
    let Some(c) = s.dl.card(id) else { return };
    c.state = CardState::Fetching;
    c.info = None;
    c.origin = None;
    c.site = ytdlp::site_of(&c.url);
    let (url, cookies) = (c.url.clone(), c.cookies.clone());
    log::info(format!("link from {}: reading{}", log::host_of(&url), cookies.as_deref().map(|b| format!(" with {b} cookies")).unwrap_or_default()));
    if rune::is_headless() || cfg!(test) {
        return;
    }
    let Some(tool) = s.tools.ytdlp.clone() else {
        failed(s, id, Problem::other(format!("yt-dlp isn't installed. Install it ({}), then try again.", hasami_core::tools::install_hint("yt-dlp"))), String::new());
        return;
    };
    let Some(handle) = s.handle.clone() else {
        failed(s, id, Problem::other("Hasami isn't ready yet. Try again."), String::new());
        return;
    };
    std::thread::spawn(move || {
        let result: Result<Vec<Item>, Failure> = match reddit::link(&url) {
            Some(link) => reddit::read(hasami_core::tools::which("curl").as_deref(), &tool, &link, cookies.as_deref()).map(|found| found.into_iter().map(|Found { origin, info }| (Some(origin), info)).collect()),
            None => ytdlp::fetch_info(&tool, &url, cookies.as_deref()).map(|info| vec![(None, info)]).map_err(|problem| Failure { problem, site: None }),
        };
        let browser = result.as_ref().err().filter(|f| f.problem.cookies_may_help).map(|_| cookies.unwrap_or_else(default_browser)).unwrap_or_default();
        handle.update(move |s: &mut State, tx| {
            tx.instant();
            match result {
                Ok(items) => {
                    let pictures = arrived(s, id, items);
                    load_thumbs(s, pictures);
                }
                Err(f) => unread(s, id, f, browser),
            }
        });
    });
}

/// One thing a link offers: where it comes from (Reddit posts) and what it is.
type Item = (Option<Origin>, VideoInfo);

/// The link was read. A post with several videos gets a card for each, below the first.
/// Returns the pictures to load.
fn arrived(s: &mut State, id: u64, items: Vec<Item>) -> Vec<(u64, String)> {
    let Some(at) = s.dl.cards.iter().position(|c| c.id == id) else { return vec![] };
    let (url, cookies) = (s.dl.cards[at].url.clone(), s.dl.cards[at].cookies.clone());
    let mut pictures = vec![];
    let mut next = at;
    for (i, (origin, info)) in items.into_iter().enumerate() {
        let card = if i == 0 {
            id
        } else {
            let media = origin.as_ref().map(|o| &o.url);
            if s.dl.cards.iter().any(|c| c.url == url && c.origin.as_ref().map(|o| &o.url) == media) {
                continue;
            }
            let card = new_card(s, url.clone(), cookies.clone());
            let new = card.id;
            next += 1;
            s.dl.cards.insert(next, card);
            new
        };
        if let Some(u) = info.thumbnail.clone() {
            pictures.push((card, u));
        }
        if let Some(c) = s.dl.card(card) {
            c.origin = origin;
        }
        fetched(s, card, info);
    }
    pictures
}

/// The link couldn't be read: the card names the host that failed (a post's original one).
fn unread(s: &mut State, id: u64, f: Failure, browser: String) {
    if let (Some(c), Some(site)) = (s.dl.card(id), f.site) {
        c.site = site;
    }
    failed(s, id, f.problem, browser);
}

/// Thumbnails: ffmpeg reads each picture's URL (JPEG, WebP, GIF…) and hands back pixels.
fn load_thumbs(s: &State, pictures: Vec<(u64, String)>) {
    let (Some(ffmpeg), Some(handle)) = (s.tools.ffmpeg.clone(), s.handle.clone()) else { return };
    if pictures.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        for (id, url) in pictures {
            let Ok(rgba) = hasami_media::thumbs::still(&ffmpeg, &url, 0.0, THUMB.0, THUMB.1) else { continue };
            let p = Pixels::new();
            p.set(THUMB.0, THUMB.1, rgba);
            handle.update(move |s: &mut State, tx| {
                tx.instant();
                if let Some(c) = s.dl.card(id) {
                    c.thumb = Some(p);
                }
            });
        }
    });
}

fn fetched(s: &mut State, id: u64, info: VideoInfo) {
    let Some(c) = s.dl.card(id) else { return };
    log::info(format!("link from {}: ready", log::host_of(&c.url)));
    if let Some(d) = info.duration {
        c.to.replace_text(kit::tc_short(d.min(30.0)));
        c.from.replace_text("0:00");
    }
    c.info = Some(info);
    c.state = CardState::Ready;
}

/// The outcome goes on the card, in the log, and in a message (the card may be out of sight).
fn failed(s: &mut State, id: u64, problem: Problem, browser: String) {
    let Some(c) = s.dl.card(id) else { return };
    log::error(format!("link from {} failed ({}): {}", log::host_of(&c.url), problem.kind.label(), ytdlp::without_links(&problem.detail)));
    // A post's download from another site: that site is the one that failed.
    if let Some(o) = c.origin.as_ref().filter(|o| o.strategy == Strategy::External && !o.copy) {
        c.site = o.site.clone();
    }
    let title = if problem.kind == ErrorKind::NoVideo { "No video in this post" } else { "The link didn't work" };
    let headline = headline(&problem, &c.site, c.cookies.as_deref());
    c.browser = browser;
    c.handle = None;
    c.state = CardState::Failed(problem);
    s.error_toast(title, headline);
}

/// What went wrong, plainly.
fn headline(p: &Problem, site: &str, cookies: Option<&str>) -> String {
    match p.kind {
        ErrorKind::LoginRequired => match cookies {
            Some(b) => format!("{site} still asks for a login with {0} cookies. Log in there in {0}, then try again.", browser_name(b)),
            None if matches!(site, "reddit.com" | "old.reddit.com" | "new.reddit.com" | "redd.it") => "Reddit won't show this post without a login.".into(),
            None => format!("{site} asks you to log in to see this."),
        },
        ErrorKind::Unavailable => "This video is private or no longer there.".into(),
        ErrorKind::GeoBlocked => "This video isn't available in your country.".into(),
        ErrorKind::Unsupported => "yt-dlp can't download from this page.".into(),
        ErrorKind::Network => format!("Couldn't reach {site}. Check the network, then try again."),
        ErrorKind::NoVideo => "There's no video or GIF in this post.".into(),
        ErrorKind::Other => p.detail.clone(),
    }
}

/// yt-dlp's name of a browser → the one shown.
fn browser_name(b: &str) -> String {
    let b = b.split([':', '+']).next().unwrap_or(b);
    let mut c = b.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

const BROWSERS: [&str; 5] = ["firefox", "brave", "chromium", "chrome", "edge"];

/// The browser to offer: the desktop's default one, else one that has a profile here, else
/// Firefox. Looks only at names, never inside a profile. Runs a process: not on the UI thread.
fn default_browser() -> String {
    let default = std::process::Command::new("xdg-settings").args(["get", "default-web-browser"]).stderr(std::process::Stdio::null()).output().ok().map(|o| String::from_utf8_lossy(&o.stdout).to_ascii_lowercase()).unwrap_or_default();
    if let Some(b) = BROWSERS.iter().find(|b| default.contains(**b)) {
        return b.to_string();
    }
    let profiles = [("firefox", ".mozilla/firefox"), ("firefox", ".config/mozilla/firefox"), ("brave", ".config/BraveSoftware"), ("chromium", ".config/chromium"), ("chrome", ".config/google-chrome"), ("edge", ".config/microsoft-edge")];
    let home = hasami_core::paths::home_dir();
    profiles.iter().find(|(_, dir)| home.as_ref().is_some_and(|h| h.join(dir).is_dir())).map_or("firefox", |(b, _)| b).to_string()
}

/// "Try with … cookies" and "Try again": the same link once more.
fn retry(s: &mut State, id: u64, with_cookies: bool) {
    let Some(c) = s.dl.card(id) else { return };
    if with_cookies && !c.browser.is_empty() {
        c.cookies = Some(c.browser.clone());
    }
    // A download that failed goes on downloading; a link that couldn't be read is read again.
    if c.info.is_some() { start(s, id) } else { read(s, id) }
}

/// Starts the download: everything, or the card's range when "Just a part" is open.
pub fn start(s: &mut State, id: u64) {
    let dir = download_dir(s);
    let (Some(tool), Some(handle)) = (s.tools.ytdlp.clone(), s.handle.clone()) else {
        failed(s, id, Problem::other(format!("yt-dlp isn't installed. Install it ({}), then try again.", hasami_core::tools::install_hint("yt-dlp"))), String::new());
        return;
    };
    let ffmpeg = s.tools.ffmpeg.clone();
    let Some(c) = s.dl.card(id) else { return };
    let section = if c.part {
        let a = parse_time(&c.from.text, 0.0).unwrap_or(0.0);
        match parse_time(&c.to.text, a) {
            Some(b) if b > a => Some((a, b)),
            _ => {
                // The card stays as it is, with its fields, to be put right.
                log::info("download not started: the part has no valid start and end");
                s.error_toast("The part needs a start and an end", "Like 1:20 and 1:50.");
                return;
            }
        }
    } else {
        None
    };
    if let Err(e) = std::fs::create_dir_all(&dir) {
        failed(s, id, Problem::other(format!("{}: {e}", dir.display())), String::new());
        return;
    }
    c.state = CardState::Downloading { frac: 0.0, speed: 0.0, eta: None, downloaded: 0 };
    c.picking = false;
    c.asking = false;
    let (url, title, cookies) = (c.url.clone(), c.info.as_ref().map(|i| i.title.clone()), c.cookies.clone());
    let d = request(c, dir, section, ffmpeg);
    log::info(format!("link from {}: downloading from {}", log::host_of(&url), log::host_of(&d.url)));
    let used = cookies;
    let h = ytdlp::download(&tool, d, move |ev| {
        let (url, title) = (url.clone(), title.clone());
        // On the download's thread: finding the browser runs a process.
        let browser = match &ev {
            DlEvent::Failed(p) if p.cookies_may_help => used.clone().unwrap_or_else(default_browser),
            _ => String::new(),
        };
        handle.update_if(move |s: &mut State, tx| {
            tx.instant();
            match ev {
                DlEvent::Progress { frac, speed, eta, downloaded, .. } => {
                    let Some(c) = s.dl.card(id) else { return false };
                    let CardState::Downloading { frac: f0, downloaded: d0, .. } = c.state else { return false };
                    let same = (f0 * 200.0) as i32 == (frac * 200.0) as i32 && d0 >> 18 == downloaded >> 18;
                    c.state = CardState::Downloading { frac, speed, eta, downloaded };
                    !same
                }
                DlEvent::Done(path) => {
                    log::info(format!("link from {}: downloaded", log::host_of(&url)));
                    downloaded(s, id, path, Some(url), title);
                    true
                }
                DlEvent::Kept(path) => {
                    log::info(format!("link from {}: stopped; what had arrived is kept", log::host_of(&url)));
                    kept(s, id, path, title);
                    true
                }
                DlEvent::Failed(p) => {
                    failed(s, id, p, browser);
                    true
                }
                DlEvent::Cancelled => {
                    if let Some(c) = s.dl.card(id) {
                        c.state = CardState::Ready;
                        c.handle = None;
                        c.asking = false;
                    }
                    true
                }
            }
        });
    });
    if let Some(c) = s.dl.card(id) {
        c.handle = Some(h);
    }
}

/// The card's file is here: it becomes a source. `url` marks the link as downloaded (a
/// partial one is not: pasting it again offers it again).
fn downloaded(s: &mut State, id: u64, path: PathBuf, url: Option<String>, title: Option<String>) {
    s.dl.cards.retain(|c| c.id != id);
    s.add_paths(std::slice::from_ref(&path));
    if let Some(src) = s.doc.sources.iter_mut().find(|x| x.path == path) {
        src.url = url;
        src.title = title.filter(|t| !t.is_empty());
    }
    s.touch();
}

/// What had arrived of a stopped download is a source.
fn kept(s: &mut State, id: u64, path: PathBuf, title: Option<String>) {
    downloaded(s, id, path.clone(), None, title);
    s.toast(ToastKind::Ok, "Kept what was downloaded", kit::home_short(&path));
}

/// What yt-dlp is asked for: the card's link, or a Reddit post's original media (named after
/// the post), at the card's quality (the cap is on the short side, so portrait video keeps its
/// full size).
fn request(c: &Card, out_dir: PathBuf, section: Option<(f64, f64)>, ffmpeg: Option<PathBuf>) -> Download {
    let o = c.origin.as_ref();
    Download {
        url: o.map_or_else(|| c.url.clone(), |o| o.url.clone()),
        out_dir,
        section,
        quality: c.quality,
        live: c.info.as_ref().is_some_and(|i| i.is_live),
        ffmpeg,
        cookies_from_browser: c.cookies.clone(),
        name: o.map(|o| o.name.clone()),
    }
}

/// ✕ on a downloading card: when something has arrived (or it is a live stream) the card asks
/// what to do with it, while the download goes on; else it just stops.
fn ask_stop(s: &mut State, id: u64) {
    let Some(c) = s.dl.card(id) else { return };
    let live = c.info.as_ref().is_some_and(|i| i.is_live);
    match c.state {
        CardState::Downloading { downloaded, .. } if live || downloaded > 0 => c.asking = !c.asking,
        CardState::Downloading { .. } => stop(s, id, Stop::Discard),
        _ => {}
    }
}

/// The answer to "Keep what was downloaded?".
fn stop(s: &mut State, id: u64, how: Stop) {
    let Some(c) = s.dl.card(id) else { return };
    c.asking = false;
    let Some(h) = &c.handle else {
        c.state = CardState::Ready;
        return;
    };
    h.cancel(how);
    if how == Stop::Keep {
        c.state = CardState::Saving;
    }
}

fn dismiss(s: &mut State, id: u64) {
    if let Some(c) = s.dl.card(id)
        && let Some(h) = &c.handle
    {
        h.cancel(Stop::Discard);
    }
    s.dl.cards.retain(|c| c.id != id);
}

/// Under a card that asks: keep or throw away what arrived. Keep leads for a live stream, which
/// can't be had again.
fn ask_row(c: &Card) -> El {
    let id = c.id;
    let live = c.info.as_ref().is_some_and(|i| i.is_live);
    let keep = small_btn(format!("keep-{id}"), "Keep", live, move |s, _| stop(s, id, Stop::Keep));
    let drop = small_btn(format!("drop-{id}"), "Discard", !live, move |s, _| stop(s, id, Stop::Discard));
    let on = small_btn(format!("goon-{id}"), if live { "Keep recording" } else { "Go on" }, false, move |s, _| {
        if let Some(c) = s.dl.card(id) {
            c.asking = false;
        }
    });
    let (first, second) = if live { (keep, drop) } else { (drop, keep) };
    col().mt(4.0).w_full().gap(6.0).child(text("Stop and keep what was downloaded?".to_string()).font(theme::CAPTION).color(PAL.text).wrap().w_full()).child(row().w_full().gap(6.0).flex_wrap().child(first).child(second).child(on))
}

/// The card's quality: a button that opens the choices.
fn quality_btn(c: &Card) -> El {
    let id = c.id;
    small_btn(format!("quality-{id}"), &format!("{} {}", c.quality.label(), if c.picking { "▴" } else { "▾" }), false, move |s, _| {
        if let Some(c) = s.dl.card(id) {
            c.picking = !c.picking;
        }
    })
}

fn quality_row(c: &Card) -> El {
    let id = c.id;
    Quality::ALL.into_iter().enumerate().fold(row().mt(4.0).w_full().gap(4.0).flex_wrap(), |r, (i, q)| {
        r.child(small_btn(format!("q{i}-{id}"), q.label(), q == c.quality, move |s, _| {
            if let Some(c) = s.dl.card(id) {
                c.quality = q;
                c.picking = false;
            }
        }))
    })
}

// ── Views ───────────────────────────────────────────────────────────────────────────────

fn link_input(s: &State, key: &'static str, placeholder: &str, font: TextStyle) -> El {
    text_input(&s.url, font)
        .key(key)
        .grow(1.0)
        .min_w(0.0)
        .single_line()
        .color(PAL.text)
        .placeholder(placeholder.to_string(), PAL.text_3)
        .on_edit(|s: &mut State| &mut s.url)
        .on_submit(|s: &mut State, tx: &mut Tx| {
            tx.instant();
            submit_link(s);
            tx.blur();
        })
}

/// The rail's link field.
pub fn link_field(s: &State) -> El {
    kit::field_box("url", Some(&icons::LINK), link_input(s, "url-input", "Paste a link, or drop files", theme::BODY), s.url.focused)
}

/// The empty screen's big link field with its Add button.
pub fn link_field_big(s: &State) -> El {
    row()
        .key("link")
        .role("textbox")
        .w_full()
        .h(44.0)
        .pl(14.0)
        .pr(5.0)
        .gap(10.0)
        .items_center()
        .radius(12.0)
        .fill(PAL.field)
        .border(1.5, PAL.accent.alpha(0.7))
        .outline(3.0, 0.0, PAL.focus.alpha(0.18))
        .cursor(Cursor::Text)
        .child(icon(&icons::LINK, 17.0).color(PAL.text_3))
        .child(link_input(s, "link-input", "Paste a link: YouTube, Twitch, X, Reddit…", theme::BODY))
        // A secondary button: Choose videos (or Resume) is the screen's one primary.
        .child(kit::ghost("add", None, "Add").h(34.0).on_press_tx(|s: &mut State, tx: &mut Tx| {
            tx.instant();
            submit_link(s)
        }))
}

fn small_btn(key: String, label: &str, primary: bool, f: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    let b = el().key(key).role("button").label(label.to_string()).h(24.0).px(9.0).center().radius(6.0).cursor(Cursor::Pointer).on_press_tx(move |s: &mut State, tx: &mut Tx| {
        tx.instant();
        f(s, tx)
    });
    if primary {
        b.fill(PAL.accent).hover(Color::WHITE.alpha(0.10)).child(t(label, TextStyle::new(11.5, 600.0), PAL.on_accent))
    } else {
        b.fill(PAL.raised).border(1.0, PAL.border_strong).hover(PAL.hover).child(t(label, theme::CAPTION, PAL.text))
    }
}

/// What a failed card offers.
fn failed_actions(c: &Card, p: &Problem) -> El {
    let id = c.id;
    let mut acts = row().mt(4.0).w_full().gap(6.0).items_center().flex_wrap();
    let offer = p.cookies_may_help && !c.browser.is_empty() && c.cookies.as_deref() != Some(c.browser.as_str());
    if offer {
        acts = acts.child(small_btn(format!("cookies-{id}"), &format!("Try with {} cookies", browser_name(&c.browser)), true, move |s, _| retry(s, id, true)));
    }
    // Waiting may be enough too (a rate limit), not only cookies.
    if (!offer && p.cookies_may_help) || matches!(p.kind, ErrorKind::Network | ErrorKind::Other) {
        acts = acts.child(small_btn(format!("retry-{id}"), "Try again", !offer, move |s, _| retry(s, id, false)));
    }
    let url = c.url.clone();
    acts.child(small_btn(format!("browse-{id}"), "Open in browser", false, move |s, _| crate::export::open_url(s, &url)))
}

fn range_field(id: u64, key: String, edit: &TextEdit, placeholder: &str, pick: fn(&mut Card) -> &mut TextEdit) -> El {
    row().key(format!("{key}-box")).role("textbox").w(64.0).h(24.0).px(7.0).items_center().radius(6.0).fill(PAL.field).border(1.0, PAL.claw.alpha(0.55)).cursor(Cursor::Text).child(
        text_input(edit, theme::TIME_TINY)
            .key(key)
            .grow(1.0)
            .min_w(0.0)
            .single_line()
            .color(PAL.text)
            .placeholder(placeholder.to_string(), PAL.text_3)
            .on_edit(move |s: &mut State| match s.dl.cards.iter().position(|c| c.id == id) {
                Some(i) => pick(&mut s.dl.cards[i]),
                None => &mut s.url,
            })
            .on_submit(move |s: &mut State, tx: &mut Tx| {
                tx.instant();
                tx.blur();
                start(s, id);
            }),
    )
}

/// Where the card's media comes from: a site, or "from redgifs via Reddit".
fn from_where(c: &Card) -> String {
    match &c.origin {
        Some(o) if o.copy => reddit::via("reddit.com"),
        Some(o) => o.label(),
        None if reddit::link(&c.url).is_some() && c.site != ytdlp::site_of(&c.url) => reddit::via(&c.site),
        None => c.site.clone(),
    }
}

/// The warning on a card that can only get Reddit's re-encode.
fn copy_note(o: &Origin) -> Option<String> {
    let why = if reddit::via(&o.site) == "from Reddit" { "the original didn't answer".to_string() } else { format!("{} didn't give the original", o.site) };
    o.copy.then(|| format!("{}: {why}.", o.label()))
}

pub fn card_view(c: &Card, wide: bool) -> El {
    let id = c.id;
    let (tw, th) = if wide { (104.0, 58.0) } else { (80.0, 45.0) };
    let title = c.info.as_ref().map(|i| i.title.clone()).filter(|x| !x.is_empty()).unwrap_or_else(|| if matches!(c.state, CardState::Fetching) { "Reading link…".into() } else { c.url.clone() });
    let dur = c.info.as_ref().and_then(|i| i.duration).map(kit::tc_short).unwrap_or_default();
    let live = c.info.as_ref().is_some_and(|i| i.is_live);
    let mut info = col().grow(1.0).min_w(0.0).gap(3.0).child(t(title, theme::LABEL, PAL.text).truncate());
    let meta = row().gap(6.0).items_center();
    let mut actions: Option<El> = None;
    info = match &c.state {
        CardState::Fetching => {
            let how = c.cookies.as_deref().map(|b| format!(" · with {} cookies", browser_name(b))).unwrap_or_default();
            info.child(meta.child(icon(&icons::LINK, 12.0).color(PAL.text_3)).child(t(format!("{}{how}", c.url.split_once("://").map_or(c.url.as_str(), |x| x.1)), theme::CAPTION, PAL.text_3).truncate()))
        }
        CardState::Ready => {
            let i = c.info.clone().unwrap_or_default();
            let mut parts = vec![from_where(c)];
            if i.height > 0 {
                // The short side: a portrait 1080×1920 is "1080p".
                parts.push(format!("{}p", if i.width > 0 { i.height.min(i.width) } else { i.height }));
            }
            if let Some(b) = i.filesize {
                parts.push(format!("≈ {}", size_label(b)));
            }
            if live {
                parts.push("live".into());
            }
            let mut acts = row().mt(4.0).gap(6.0).items_center().flex_wrap();
            if c.part {
                acts = acts
                    .child(range_field(id, format!("from-{id}"), &c.from, "0:00", |c| &mut c.from))
                    .child(t("to", theme::CAPTION, PAL.text_3))
                    .child(range_field(id, format!("to-{id}"), &c.to, "0:30", |c| &mut c.to))
                    .child(small_btn(format!("dl-part-{id}"), "Get part", true, move |s, _| start(s, id)))
                    .child(quality_btn(c));
            } else {
                acts = acts.child(small_btn(format!("dl-{id}"), if live { "Record" } else { "Download" }, true, move |s, _| start(s, id))).child(quality_btn(c)).child(small_btn(format!("part-{id}"), "Just a part…", false, move |s, _| {
                    if let Some(c) = s.dl.card(id) {
                        c.part = true;
                        c.from.focused = true;
                    }
                }));
            }
            actions = Some(if c.picking { col().w_full().child(acts).child(quality_row(c)) } else { acts });
            info.child(meta.child(icon(&icons::LINK, 12.0).color(PAL.text_3)).child(t(parts.join(" · "), theme::CAPTION, PAL.text_3).truncate()))
        }
        CardState::Saving => info.child(meta.child(icon(&icons::DOWNLOAD, 12.0).color(PAL.accent_hi)).child(t("Saving what arrived…", theme::CAPTION, PAL.text_2).truncate())),
        CardState::Downloading { frac, speed, eta, downloaded } => {
            if c.asking {
                actions = Some(ask_row(c));
            }
            let pct = if *frac > 0.0 { format!("{:.0}%", frac * 100.0) } else { size_label(*downloaded) };
            let mut tail = from_where(c);
            if *speed > 0.0 {
                tail.push_str(&format!(" · {}/s", size_label(*speed as u64)));
            }
            if let Some(e) = eta {
                tail.push_str(&format!(" · {} left", kit::tc_short(*e)));
            }
            info.child(meta.child(icon(&icons::DOWNLOAD, 12.0).color(PAL.accent_hi)).child(t(pct, theme::TIME_TINY, PAL.accent_hi)).child(t(tail, theme::CAPTION, PAL.text_3).truncate()))
                .child(kit::bar(frac.clamp(0.02, 1.0), 3.0, PAL.accent, PAL.track).mt(3.0))
        }
        CardState::Failed(p) => {
            actions = Some(failed_actions(c, p));
            info.child(meta.child(icon(&icons::ALERT, 12.0).color(PAL.danger)).child(t(from_where(c), theme::CAPTION, PAL.text_3).truncate()))
        }
    };
    // Why, across the card's whole width: it must be readable in the narrow rail.
    let why = match &c.state {
        CardState::Failed(p) => {
            let mut why = col().w_full().gap(3.0).child(text(headline(p, &c.site, c.cookies.as_deref())).font(theme::CAPTION).color(PAL.danger).wrap().max_lines(4).w_full());
            if !matches!(p.kind, ErrorKind::Other | ErrorKind::NoVideo) {
                let who = if p.detail.starts_with("Reddit ") { "" } else { "yt-dlp: " };
                why = why.child(text(format!("{who}{}", p.detail)).font(theme::CAPTION).color(PAL.text_3).wrap().max_lines(2).w_full());
            }
            Some(why)
        }
        _ => c.origin.as_ref().and_then(copy_note).map(|n| col().w_full().child(text(n).font(theme::CAPTION).color(PAL.warn).wrap().max_lines(3).w_full())),
    };
    let close = kit::icon_button("x", &icons::CLOSE, 22.0, PAL.text_3)
        .key(format!("dl-x-{id}"))
        .label("Remove")
        .help(match c.state {
            CardState::Downloading { .. } => "Stop the download",
            CardState::Saving => "Saving what was downloaded",
            _ => "Remove this link",
        })
        .on_press_tx(move |s: &mut State, tx: &mut Tx| {
            tx.instant();
            match s.dl.card(id).map(|c| &c.state) {
                Some(CardState::Downloading { .. }) => ask_stop(s, id),
                Some(CardState::Saving) => {}
                _ => dismiss(s, id),
            }
        });
    let top = row().w_full().gap(10.0).items_center().child(crate::ui::rail::thumb(c.thumb.as_ref(), tw, th, Some(&dur))).child(info).child(close);
    let mut card = col().key(format!("url-{id}")).w_full().padding(8.0).gap(4.0).radius(10.0).border(1.0, if matches!(c.state, CardState::Failed(_)) { PAL.danger.alpha(0.5) } else { PAL.border_strong }).border_dash(5.0, 4.0).child(top);
    if let Some(w) = why {
        card = card.child(w);
    }
    if let Some(a) = actions {
        card = card.child(a);
    }
    card
}

/// The URL cards, on top of the sources.
pub mod scenes {
    use super::*;
    use crate::scenes::clips;

    fn fake(s: &mut State, state: CardState, part: bool) {
        add_url(s, "https://vimeo.com/76979871".into());
        let c = &mut s.dl.cards[0];
        c.info = Some(VideoInfo { title: "Garden in the rain".into(), duration: Some(185.0), width: 1920, height: 1080, filesize: Some(140_000_000), site: "vimeo.com".into(), ..Default::default() });
        c.state = state;
        c.part = part;
        c.from.replace_text("1:20");
        c.to.replace_text("1:50");
        if let Ok(mut v) = crate::mock::footage::render(&crate::mock::footage::LOOKS[4], THUMB.0, THUMB.1, 30.0, 0.0, 1) {
            let p = Pixels::new();
            p.set(THUMB.0, THUMB.1, v.remove(0));
            c.thumb = Some(p);
        }
    }

    pub fn card(s: &mut State) {
        clips(s);
        fake(s, CardState::Ready, true);
        broken(s, "https://example.com/watch?v=abc", "ERROR: Unsupported URL: https://example.com/watch?v=abc", "");
    }

    /// A card that failed with this stderr, offering `browser`'s cookies.
    fn broken(s: &mut State, url: &str, stderr: &str, browser: &str) {
        add_url(s, url.into());
        let id = s.dl.cards[0].id;
        failed(s, id, Problem::from_stderr(stderr, ""), browser.into());
        s.toasts.clear();
    }

    const INSTAGRAM: &str = "ERROR: [Instagram] C0abcDEF123: Instagram sent an empty media response. Check if this post is accessible in your browser without being logged-in. If it is not, then use --cookies-from-browser or --cookies for the authentication.";
    const REEL: &str = "https://www.instagram.com/reel/C0abcDEF123/?igsh=abc";

    pub fn login(s: &mut State) {
        clips(s);
        broken(s, REEL, INSTAGRAM, "firefox");
    }

    pub fn login_first(s: &mut State) {
        broken(s, REEL, INSTAGRAM, "firefox");
    }

    pub fn login_cookies(s: &mut State) {
        clips(s);
        s.x.settings.cookies_from_browser = Some("firefox".into());
        broken(s, REEL, INSTAGRAM, "firefox");
    }

    pub fn errors(s: &mut State) {
        broken(s, "https://www.youtube.com/watch?v=aqz-KE-bpKQ", "ERROR: [youtube] aqz-KE-bpKQ: The uploader has not made this video available in your country", "");
        broken(s, "https://vimeo.com/76979871", "ERROR: [vimeo] 76979871: Unable to download webpage: [Errno -3] Temporary failure in name resolution", "");
        broken(s, "https://youtu.be/abc123def45", "ERROR: [youtube] abc123def45: Private video. Sign in if you've been granted access to this video. Use --cookies-from-browser or --cookies for the authentication.", "brave");
    }

    /// A post's media on its card: `site`'s original, or Reddit's copy.
    fn post(s: &mut State, url: &str, title: &str, strategy: Strategy, site: &str, copy: bool, size: (u32, u32)) {
        add_url(s, url.into());
        let id = s.dl.cards[0].id;
        let origin = Origin { url: format!("https://{site}/made-up"), strategy, site: site.into(), copy, name: title.into() };
        let info = VideoInfo { title: title.into(), duration: Some(17.0), width: size.0, height: size.1, ..Default::default() };
        arrived(s, id, vec![(Some(origin), info)]);
        if let Ok(mut v) = crate::mock::footage::render(&crate::mock::footage::LOOKS[2], THUMB.0, THUMB.1, 30.0, 0.0, 1) {
            let p = Pixels::new();
            p.set(THUMB.0, THUMB.1, v.remove(0));
            s.dl.cards[0].thumb = Some(p);
        }
    }

    pub fn reddit_cards(s: &mut State) {
        clips(s);
        post(s, "https://www.reddit.com/r/test/comments/1video1/x/", "A video hosted on Reddit", Strategy::Video, "v.redd.it", false, (1920, 1080));
        post(s, "https://www.reddit.com/r/test/comments/1link02/x/", "The original is gone", Strategy::External, "redgifs.com", true, (270, 480));
        post(s, "https://www.reddit.com/r/test/comments/1link01/x/", "A tall clip from another site", Strategy::External, "redgifs.com", false, (1080, 1922));
    }

    pub fn reddit_errors(s: &mut State) {
        add_url(s, "https://www.reddit.com/r/test/comments/1self01/x/".into());
        let id = s.dl.cards[0].id;
        unread(s, id, Failure { problem: Problem { kind: ErrorKind::NoVideo, detail: "No video in this post".into(), cookies_may_help: false }, site: None }, String::new());
        broken(s, "https://redd.it/1limit1", "", "firefox");
        let id = s.dl.cards[0].id;
        failed(s, id, Problem { kind: ErrorKind::Other, detail: "Reddit is limiting requests right now (HTTP 429). Wait a minute, then try again.".into(), cookies_may_help: true }, "firefox".into());
        broken(s, "https://www.reddit.com/r/test/comments/1priv01/x/", "ERROR: [Reddit] 1priv01: Account authentication is required. Use --cookies-from-browser or --cookies for the authentication.", "firefox");
        s.toasts.clear();
    }

    pub fn reading(s: &mut State) {
        clips(s);
        add_url(s, REEL.into());
    }

    /// Two cards on top of what the scene has: one downloading, one that failed.
    pub fn add_cards(s: &mut State) {
        broken(s, "https://example.com/watch?v=abc", "ERROR: Unsupported URL: https://example.com/watch?v=abc", "");
        fake(s, CardState::Downloading { frac: 0.63, speed: 2_400_000.0, eta: Some(21.0), downloaded: 88_000_000 }, false);
    }

    pub fn downloading(s: &mut State) {
        clips(s);
        fake(s, CardState::Downloading { frac: 0.63, speed: 2_400_000.0, eta: Some(21.0), downloaded: 88_000_000 }, false);
    }

    pub fn quality(s: &mut State) {
        clips(s);
        fake(s, CardState::Ready, false);
        s.dl.cards[0].picking = true;
    }

    /// ✕ on a live recording: "keep what was downloaded?"; below it, one being saved.
    pub fn stop_live(s: &mut State) {
        clips(s);
        add_url(s, "https://www.twitch.tv/made_up_channel".into());
        let c = &mut s.dl.cards[0];
        c.info = Some(VideoInfo { title: "Saturday night build".into(), is_live: true, width: 1920, height: 1080, site: "twitch.tv".into(), ..Default::default() });
        c.state = CardState::Saving;
        fake(s, CardState::Downloading { frac: 0.0, speed: 1_100_000.0, eta: None, downloaded: 212_000_000 }, false);
        let c = &mut s.dl.cards[0];
        c.info.as_mut().unwrap().is_live = true;
        c.info.as_mut().unwrap().duration = None;
        c.asking = true;
    }

    pub fn empty_fetching(s: &mut State) {
        add_url(s, "https://www.youtube.com/watch?v=aqz-KE-bpKQ".into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        State::new(rune::NativeSurface::new(), std::sync::Arc::new(crate::preview::Live2::new()))
    }

    fn item(url: &str, site: &str, copy: bool) -> Item {
        let origin = Origin { url: url.into(), strategy: Strategy::External, site: site.into(), copy, name: "A post [x]".into() };
        (Some(origin), VideoInfo { title: "A post".into(), thumbnail: Some("https://example.org/t.jpg".into()), ..Default::default() })
    }

    #[test]
    fn a_reddit_card_downloads_the_original_and_says_where_from() {
        let mut s = state();
        add_url(&mut s, "https://www.reddit.com/r/test/comments/1abcde/t/?utm_source=share&share_id=x".into());
        let (id, post) = (s.dl.cards[0].id, "https://www.reddit.com/r/test/comments/1abcde/t/");
        assert_eq!(s.dl.cards[0].url, post);
        let pictures = arrived(&mut s, id, vec![item("https://www.redgifs.com/watch/a", "redgifs.com", false), item("https://i.redd.it/b.gif", "i.redd.it", false)]);
        assert_eq!((s.dl.cards.len(), pictures.len()), (2, 2));
        assert_eq!(from_where(&s.dl.cards[0]), "from redgifs via Reddit");
        let d = request(&s.dl.cards[0], PathBuf::from("/dl"), None, None);
        assert_eq!((d.url.as_str(), d.name.as_deref(), d.quality, d.live), ("https://www.redgifs.com/watch/a", Some("A post [x]"), Quality::P1080, false));
        // Read again: no second card for the same item.
        arrived(&mut s, id, vec![item("https://www.redgifs.com/watch/a", "redgifs.com", false), item("https://i.redd.it/b.gif", "i.redd.it", false)]);
        assert_eq!(s.dl.cards.len(), 2);
        // A download that fails at the original host names it.
        failed(&mut s, id, Problem::from_stderr("ERROR: [RedGifs] a: Read timed out", ""), String::new());
        assert_eq!((s.dl.cards[0].site.as_str(), from_where(&s.dl.cards[0]).as_str()), ("redgifs.com", "from redgifs via Reddit"));

        arrived(&mut s, id, vec![item("https://v.redd.it/p/DASHPlaylist.mpd", "redgifs.com", true)]);
        let o = s.dl.cards[0].origin.clone().unwrap();
        assert_eq!(copy_note(&o).as_deref(), Some("Reddit copy, lower quality: redgifs.com didn't give the original."));
        assert_eq!(from_where(&s.dl.cards[0]), "from Reddit");
    }

    #[test]
    fn a_post_without_video_says_so_and_an_unread_one_names_the_host() {
        let mut s = state();
        add_url(&mut s, "https://www.reddit.com/r/test/comments/1self01/t/".into());
        let id = s.dl.cards[0].id;
        unread(&mut s, id, Failure { problem: Problem { kind: ErrorKind::NoVideo, detail: "No video in this post".into(), cookies_may_help: false }, site: None }, String::new());
        assert!(s.toasts.iter().any(|t| t.detail.contains("no video or GIF")));
        unread(&mut s, id, Failure { problem: Problem::from_stderr("ERROR: [RedGifs] a: HTTP Error 410: Gone", ""), site: Some("redgifs.com".into()) }, String::new());
        assert_eq!(from_where(&s.dl.cards[0]), "from redgifs via Reddit");
        // A link that isn't Reddit's has no origin: yt-dlp gets the link itself.
        add_url(&mut s, "https://example.org/v/1".into());
        let d = request(&s.dl.cards[0], PathBuf::from("/dl"), None, None);
        assert_eq!((d.url.as_str(), d.name, d.quality), ("https://example.org/v/1", None, Quality::P1080));
    }

    #[test]
    fn a_card_takes_the_default_quality_and_stopping_asks_when_there_is_something() {
        let mut s = state();
        s.x.settings.download_quality = Quality::P720;
        add_url(&mut s, "https://example.org/v/9".into());
        let id = s.dl.cards[0].id;
        assert_eq!(s.dl.cards[0].quality, Quality::P720);
        fetched(&mut s, id, VideoInfo { title: "A stream".into(), is_live: true, ..Default::default() });
        s.dl.cards[0].quality = Quality::Audio;
        let d = request(&s.dl.cards[0], PathBuf::from("/dl"), None, None);
        assert_eq!((d.quality, d.live), (Quality::Audio, true));
        // A live stream asks even before any size is known; a second ✕ takes the question back.
        s.dl.cards[0].state = CardState::Downloading { frac: 0.0, speed: 0.0, eta: None, downloaded: 0 };
        ask_stop(&mut s, id);
        assert!(s.dl.cards[0].asking);
        ask_stop(&mut s, id);
        assert!(!s.dl.cards[0].asking);
        // A plain video with nothing yet just stops.
        s.dl.cards[0].info.as_mut().unwrap().is_live = false;
        ask_stop(&mut s, id);
        assert!(!s.dl.cards[0].asking && matches!(s.dl.cards[0].state, CardState::Ready));
        // What was kept is a source, and the card goes; the link is not marked as downloaded.
        let dir = std::env::temp_dir().join(format!("hasami-kept-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("A stream (partial).mkv");
        std::fs::write(&file, b"x").unwrap();
        kept(&mut s, id, file.clone(), Some("A stream".into()));
        assert!(s.dl.cards.is_empty());
        let src = s.doc.source_by_path(&file).unwrap();
        assert_eq!((src.url.as_deref(), src.title.as_deref()), (None, Some("A stream")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mkv_files_are_taken_from_a_paste_a_drop_and_a_folder() {
        let dir = std::env::temp_dir().join(format!("hasami mkv {}", std::process::id()));
        std::fs::create_dir_all(dir.join("folder")).unwrap();
        let files = ["a.mkv", "B.MKV", "c d.mkv", "folder/e.Mkv"].map(|n| dir.join(n));
        for f in &files {
            std::fs::write(f, b"x").unwrap();
        }
        let mut s = state();
        paste(&mut s, &files[0].display().to_string());
        paste(&mut s, &format!("file://{}", files[1].display().to_string().replace(' ', "%20")));
        crate::ui::dropped(&mut s, std::slice::from_ref(&files[2]), &[], None);
        crate::ui::dropped(&mut s, &[dir.join("folder")], &[], None);
        for f in &files {
            assert!(s.doc.source_by_path(f).is_some(), "{}", f.display());
        }
        assert!(s.dl.cards.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    const EMPTY: &str = "ERROR: [Instagram] C0abc: Instagram sent an empty media response. If it is not, then use --cookies-from-browser or --cookies for the authentication.";

    #[test]
    fn every_pasted_or_dropped_link_gets_a_card_at_once() {
        let mut s = state();
        paste(&mut s, "Look at this https://www.instagram.com/reel/C0abc/?igsh=xyz&utm_source=ig");
        assert!(matches!(s.dl.cards[0].state, CardState::Fetching));
        assert_eq!(s.dl.cards[0].url, "https://www.instagram.com/reel/C0abc/");
        assert_eq!(s.pane, crate::state::Pane::Sources);
        // The same reel with other tracking: one card.
        crate::ui::dropped(&mut s, &[], &["https://www.instagram.com/reel/C0abc/?igsh=other".into()], None);
        assert_eq!(s.dl.cards.len(), 1);
        crate::ui::dropped(&mut s, &[], &["https://example.org/a".into(), "https://example.org/b".into()], None);
        assert_eq!(s.dl.cards.iter().map(|c| c.url.as_str()).collect::<Vec<_>>(), ["https://example.org/a", "https://example.org/b", "https://www.instagram.com/reel/C0abc/"]);
        let before = s.toasts.len();
        paste(&mut s, "nothing here");
        assert!(s.toasts.len() > before);
    }

    #[test]
    fn a_failure_stays_on_the_card_and_cookies_are_one_press_away() {
        let mut s = state();
        s.x.settings.cookies_from_browser = None;
        add_url(&mut s, "https://www.instagram.com/reel/C0abc/".into());
        let id = s.dl.cards[0].id;
        failed(&mut s, id, Problem::from_stderr(EMPTY, ""), "firefox".into());
        assert!(matches!(&s.dl.cards[0].state, CardState::Failed(p) if p.kind == ErrorKind::LoginRequired));
        assert!(s.toasts.iter().any(|t| t.detail.contains("asks you to log in")));
        assert_eq!(s.dl.cards[0].cookies, None);
        retry(&mut s, id, true);
        assert!(matches!(s.dl.cards[0].state, CardState::Fetching));
        assert_eq!(s.dl.cards[0].cookies.as_deref(), Some("firefox"));
        // For this link only: the setting is not changed.
        assert_eq!(s.x.settings.cookies_from_browser, None);
        failed(&mut s, id, Problem::from_stderr(EMPTY, ""), "firefox".into());
        let CardState::Failed(p) = &s.dl.cards[0].state else { panic!() };
        assert!(headline(p, "instagram.com", Some("firefox")).contains("still asks"));
        // Pasting it again reads it again.
        add_url(&mut s, "https://www.instagram.com/reel/C0abc/".into());
        assert!(matches!(s.dl.cards[0].state, CardState::Fetching) && s.dl.cards.len() == 1);
        fetched(&mut s, id, VideoInfo { title: "A reel".into(), duration: Some(12.0), ..Default::default() });
        assert!(matches!(s.dl.cards[0].state, CardState::Ready));
    }
}
