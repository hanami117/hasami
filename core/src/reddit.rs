//! Reddit post links: Hasami reads the post's JSON and gives yt-dlp the **original** media, not
//! Reddit's re-encoded preview. yt-dlp's own Reddit extractor can pick that preview for link
//! posts, so a post is always resolved here first.
//!
//! - A link to another site (redgifs, imgur, YouTube, Streamable…): that link, for yt-dlp.
//! - A video hosted on Reddit: its DASH (else HLS) manifest, so picture and sound are merged.
//!   `fallback_url` has no sound and is never used.
//! - An `i.redd.it` GIF or video, and the moving items of a gallery: the file itself.
//! - Crossposts follow the post they copy.
//! - `preview.reddit_video_preview` (about 480p, often silent) only when the original host
//!   fails, and the card says so.
//!
//! The JSON is fetched by `curl` (no HTTP code in Hasami). When Reddit refuses that (403 or
//! 429, after one retry), or when the card uses browser cookies, yt-dlp fetches it instead:
//! `--dump-pages` prints the pages its Reddit reader gets, so cookies stay inside yt-dlp and
//! nothing is written to disk. Nothing from those pages is logged.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::Value;

use crate::jobs::RunEnd;
use crate::log;
use crate::ytdlp::{self, ErrorKind, Problem, VideoInfo};

/// Sent to Reddit: it turns down requests that call themselves `curl`.
const AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0";
/// The wait before the one retry of a 403 or 429.
const RETRY_AFTER: Duration = Duration::from_millis(if cfg!(test) { 10 } else { 2000 });
/// Redirects followed for one link.
const HOPS: usize = 5;
/// Items taken from one gallery.
const MAX_ITEMS: usize = ytdlp::MAX_LINKS;
/// Bytes of the post title kept in a file name.
const NAME_BYTES: usize = 100;

// ───────── links ─────────

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    /// A post, by its id.
    Post(String),
    /// A `/r/<sub>/s/<code>` share link: Reddit redirects it to the post.
    Share(String),
}

/// The Reddit post a link points to: `reddit.com` (www, old, new…) comment, gallery and share
/// links, and `redd.it/<id>`. `None` for anything else, media hosts (`v.redd.it`,
/// `i.redd.it`) included.
pub fn link(url: &str) -> Option<Link> {
    let url = url.trim();
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.split(':').next().unwrap_or("").to_ascii_lowercase();
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let post = |id: &str| (!id.is_empty() && id.len() <= 12 && id.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| Link::Post(id.to_ascii_lowercase()));
    if host == "redd.it" || host == "www.redd.it" {
        return match parts[..] {
            [id] => post(id),
            _ => None,
        };
    }
    if host != "reddit.com" && !host.ends_with(".reddit.com") {
        return None;
    }
    match parts[..] {
        ["comments", id, ..] | ["gallery", id, ..] => post(id),
        ["r" | "u" | "user", _, "comments", id, ..] => post(id),
        ["r" | "u" | "user", _, "s", _] => Some(Link::Share(url.to_string())),
        _ => None,
    }
}

fn is_reddit_host(host: &str) -> bool {
    ["reddit.com", "redd.it", "redditmedia.com"].iter().any(|d| host == *d || host.strip_suffix(d).is_some_and(|h| h.ends_with('.')))
}

fn json_url(id: &str) -> String {
    format!("https://www.reddit.com/comments/{id}/.json?raw_json=1&limit=1")
}

// ───────── the post ─────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strategy {
    /// Hosted somewhere else: yt-dlp gets that link.
    External,
    /// A video hosted on Reddit: its DASH or HLS manifest.
    Video,
    /// A GIF or video file on Reddit: downloaded as it is.
    File,
}

/// One thing to download from a post.
#[derive(Clone, Debug, PartialEq)]
pub struct Media {
    pub strategy: Strategy,
    /// The host the original is on.
    pub site: String,
    /// Reddit's id of the media, for the file name; `None` = yt-dlp's own id.
    pub id: Option<String>,
    /// The original, best first.
    pub originals: Vec<String>,
    /// Reddit's re-encode: only when every original fails.
    pub copies: Vec<String>,
    pub duration: Option<f64>,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Post {
    pub id: String,
    pub title: String,
    /// A picture of the post, for the card.
    pub thumbnail: Option<String>,
    /// Empty: no video or GIF in the post.
    pub media: Vec<Media>,
}

/// Reddit escapes `&` and friends in JSON unless asked not to (`raw_json=1`).
fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&#x27;", "'").replace("&amp;", "&")
}

fn str_at<'a>(v: &'a Value, path: &str) -> Option<&'a str> {
    v.pointer(path).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// The web address at `path`; anything that isn't one http(s) link is ignored.
fn url_at(v: &Value, path: &str) -> Option<String> {
    ytdlp::url_in(&unescape(str_at(v, path)?))
}

fn num_at(v: &Value, path: &str) -> f64 {
    v.pointer(path).and_then(Value::as_f64).filter(|x| x.is_finite() && *x > 0.0).unwrap_or(0.0)
}

/// The path of a link ends in one of `ext`.
fn ends_in(url: &str, ext: &[&str]) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
    path.rsplit_once('.').is_some_and(|(_, e)| ext.contains(&e))
}

const MOVING: [&str; 4] = ["gif", "mp4", "webm", "gifv"];
const STILL: [&str; 4] = ["jpg", "jpeg", "png", "webp"];

/// `https://v.redd.it/<id>/…` → the id.
fn vreddit_id(url: &str) -> Option<String> {
    let rest = url.split_once("://v.redd.it/")?.1;
    let id = rest.split(['/', '?', '#']).next()?;
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')).then(|| id.to_string())
}

/// The name of a file without its extension: `https://i.redd.it/abc.gif?x` → `abc`.
fn file_id(url: &str) -> Option<String> {
    let path = url.split(['?', '#']).next()?;
    let name = path.rsplit('/').next()?;
    let stem: String = name.split('.').next()?.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').take(40).collect();
    (!stem.is_empty()).then_some(stem)
}

/// Reddit's re-encode of a post's video: DASH, else HLS.
fn preview_copies(v: &Value) -> Vec<String> {
    ["/preview/reddit_video_preview/dash_url", "/preview/reddit_video_preview/hls_url"].iter().filter_map(|p| url_at(v, p)).collect()
}

/// The video hosted on Reddit, if the post has one.
fn reddit_video(v: &Value) -> Option<Media> {
    let r = ["/secure_media/reddit_video", "/media/reddit_video"].iter().find_map(|p| v.pointer(p))?;
    let originals: Vec<String> = ["/dash_url", "/hls_url"].iter().filter_map(|p| url_at(r, p)).collect();
    let id = originals.first().and_then(|u| vreddit_id(u))?;
    Some(Media {
        strategy: Strategy::Video,
        site: "v.redd.it".into(),
        id: Some(id),
        originals,
        copies: vec![],
        duration: Some(num_at(r, "/duration")).filter(|d| *d > 0.0),
        width: num_at(r, "/width") as u32,
        height: num_at(r, "/height") as u32,
    })
}

/// The moving items of `media_metadata`: a gallery's, in its order, or the ones inside a text
/// post. Still pictures are left out.
fn metadata_items(v: &Value) -> Vec<Media> {
    let Some(meta) = v.pointer("/media_metadata").and_then(Value::as_object) else { return vec![] };
    let order: Vec<&str> = match v.pointer("/gallery_data/items").and_then(Value::as_array) {
        Some(items) => items.iter().filter_map(|i| str_at(i, "/media_id")).collect(),
        None => meta.keys().map(String::as_str).collect(),
    };
    let mut out: Vec<Media> = vec![];
    for key in order {
        let Some(m) = meta.get(key) else { continue };
        if str_at(m, "/status").is_some_and(|s| s != "valid") {
            continue;
        }
        let id: String = key.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').take(40).collect();
        let media = match str_at(m, "/e") {
            // The GIF is what was uploaded; the MP4 next to it is Reddit's conversion.
            Some("AnimatedImage") => url_at(m, "/s/gif").or_else(|| url_at(m, "/s/mp4")).map(|u| Media {
                strategy: Strategy::File,
                site: ytdlp::site_of(&u),
                id: Some(id),
                originals: vec![u],
                copies: vec![],
                duration: None,
                width: num_at(m, "/s/x") as u32,
                height: num_at(m, "/s/y") as u32,
            }),
            Some("RedditVideo") => {
                let originals: Vec<String> = ["/dashUrl", "/hlsUrl"].iter().filter_map(|p| url_at(m, p)).collect();
                (!originals.is_empty()).then(|| Media { strategy: Strategy::Video, site: "v.redd.it".into(), id: Some(id), originals, copies: vec![], duration: None, width: num_at(m, "/x") as u32, height: num_at(m, "/y") as u32 })
            }
            _ => None,
        };
        out.extend(media);
        if out.len() == MAX_ITEMS {
            break;
        }
    }
    out
}

/// What to download from a post (`v` is the post's own data, after any crosspost).
fn media_of(v: &Value, outer: &Value, post_id: &str) -> Vec<Media> {
    let dest = ["url_overridden_by_dest", "url"].iter().find_map(|k| str_at(v, &format!("/{k}"))).map(unescape).unwrap_or_default();
    let dest = if dest.starts_with('/') { format!("https://www.reddit.com{dest}") } else { dest };
    let dest = ytdlp::url_in(&dest);
    let host = dest.as_deref().map(ytdlp::site_of).unwrap_or_default();
    let domain = str_at(v, "/domain").map(str::to_ascii_lowercase).unwrap_or_else(|| host.clone());
    let own = domain.starts_with("self.") || is_reddit_host(&domain);
    let mut copies = preview_copies(v);
    if copies.is_empty() {
        copies = preview_copies(outer);
    }
    let copy_id = copies.first().and_then(|u| vreddit_id(u)).unwrap_or_else(|| post_id.to_string());
    let only_copy = |site: &str, copies: Vec<String>| Media { strategy: Strategy::External, site: site.into(), id: Some(copy_id.clone()), originals: vec![], copies, duration: None, width: 0, height: 0 };

    if !own {
        let Some(url) = dest else { return vec![] };
        if ends_in(&url, &STILL) && copies.is_empty() {
            return vec![];
        }
        return vec![Media { strategy: Strategy::External, site: host, id: None, originals: vec![url], copies, duration: None, width: 0, height: 0 }];
    }
    if v.get("is_gallery").and_then(Value::as_bool) == Some(true) {
        return metadata_items(v);
    }
    if let Some(m) = reddit_video(v) {
        return vec![m];
    }
    if domain == "i.redd.it" {
        return match dest {
            Some(url) if ends_in(&url, &MOVING) => vec![Media { strategy: Strategy::File, site: "i.redd.it".into(), id: file_id(&url), originals: vec![url], copies, duration: None, width: num_at(v, "/preview/images/0/source/width") as u32, height: num_at(v, "/preview/images/0/source/height") as u32 }],
            _ => vec![],
        };
    }
    // A Reddit video that isn't there yet (still processing, or removed): the copy, if any.
    if domain == "v.redd.it" {
        return if copies.is_empty() { vec![] } else { vec![only_copy("v.redd.it", copies)] };
    }
    metadata_items(v)
}

/// From `/comments/<id>/.json`.
pub fn parse_post(json: &str) -> Result<Post, String> {
    let bad = || "Reddit gave no readable post".to_string();
    let v: Value = serde_json::from_str(json).map_err(|_| bad())?;
    let outer = v.pointer("/0/data/children/0/data").or_else(|| v.pointer("/data/children/0/data")).ok_or_else(bad)?;
    let id: String = str_at(outer, "/id").ok_or_else(bad)?.chars().filter(char::is_ascii_alphanumeric).take(12).collect();
    let inner = outer.pointer("/crosspost_parent_list/0").filter(|p| p.is_object()).unwrap_or(outer);
    let title = str_at(outer, "/title").map(unescape).unwrap_or_else(|| "Reddit post".into());
    let thumbnail = [inner, outer].iter().find_map(|p| url_at(p, "/preview/images/0/source/url").or_else(|| url_at(p, "/thumbnail")));
    let media = media_of(inner, outer, &id);
    Ok(Post { id, title, thumbnail, media })
}

// ───────── fetching the JSON ─────────

/// The curl arguments for one request: the status and any redirect follow the body.
pub fn curl_args(url: &str) -> Vec<String> {
    ["-sS", "--max-time", "20", "--proto", "=https", "-A", AGENT, "-H", "Accept: application/json", "-w", "\n%{http_code} %{redirect_url}", "--", url].map(String::from).to_vec()
}

struct Answer {
    status: u16,
    body: String,
    redirect: Option<String>,
}

fn network(detail: &str) -> Problem {
    Problem { kind: ErrorKind::Network, detail: detail.into(), cookies_may_help: false }
}

fn curl_once(curl: &Path, url: &str) -> Result<Answer, Problem> {
    let out = Command::new(curl).args(curl_args(url)).stdin(Stdio::null()).stderr(Stdio::piped()).output().map_err(|e| Problem::other(format!("Couldn't start curl: {e}")))?;
    if !out.status.success() {
        return Err(network("Reddit didn't answer"));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let (body, tail) = text.rsplit_once('\n').ok_or_else(|| network("Reddit didn't answer"))?;
    let (status, redirect) = tail.split_once(' ').unwrap_or((tail, ""));
    Ok(Answer { status: status.trim().parse().map_err(|_| network("Reddit didn't answer"))?, body: body.to_string(), redirect: ytdlp::url_in(redirect) })
}

/// One request, tried again once after a 403 or 429.
fn curl_get(curl: &Path, url: &str) -> Result<Answer, Problem> {
    let a = curl_once(curl, url)?;
    if !matches!(a.status, 403 | 429) {
        return Ok(a);
    }
    std::thread::sleep(RETRY_AFTER);
    curl_once(curl, url)
}

enum Curl {
    Post(Post),
    /// Reddit wouldn't give it to curl: this HTTP status.
    Refused(u16),
}

fn read_with_curl(curl: &Path, link: &Link) -> Result<Curl, Problem> {
    let (mut url, mut json) = match link {
        Link::Post(id) => (json_url(id), true),
        Link::Share(u) => (u.replacen("http://", "https://", 1), false),
    };
    for _ in 0..HOPS {
        let a = curl_get(curl, &url)?;
        match a.status {
            200 if json => return Ok(parse_post(&a.body).map_or(Curl::Refused(200), Curl::Post)),
            300..400 => {
                let Some(to) = a.redirect.filter(|u| is_reddit_host(&ytdlp::site_of(u))) else { return Ok(Curl::Refused(a.status)) };
                if to.contains("/login") {
                    return Ok(Curl::Refused(403));
                }
                match self::link(&to) {
                    // The share link's post, or the post moved: ask for its JSON.
                    Some(Link::Post(id)) if !(json && to.contains(".json")) => (url, json) = (json_url(&id), true),
                    _ => url = to,
                }
            }
            404 | 410 => return Err(Problem { kind: ErrorKind::Unavailable, detail: format!("Reddit says this post doesn't exist (HTTP {})", a.status), cookies_may_help: false }),
            200 | 403 | 429 => return Ok(Curl::Refused(a.status)),
            s => return Err(Problem::other(format!("Reddit answered with an error (HTTP {s})"))),
        }
    }
    Err(Problem::other("Reddit keeps redirecting this link"))
}

/// yt-dlp arguments that only read a post and print the pages it gets. Just its Reddit reader
/// runs (plus the generic one, to follow a share link): the media is resolved here.
pub fn reader_args(link: &Link, cookies_from_browser: Option<&str>) -> Vec<String> {
    let (url, readers) = match link {
        Link::Post(id) => (format!("https://www.reddit.com/comments/{id}/"), "Reddit"),
        Link::Share(u) => (ytdlp::clean_url(u), "Reddit,generic"),
    };
    let mut a: Vec<String> = ["--ignore-config", "--no-playlist", "--no-colors", "--simulate", "--dump-pages", "--use-extractors", readers].map(String::from).to_vec();
    if let Some(b) = cookies_from_browser.filter(|b| !b.is_empty()) {
        a.extend(["--cookies-from-browser".into(), b.to_string()]);
    }
    a.extend(["--".into(), url]);
    a
}

fn base64(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for b in s.trim().trim_end_matches('=').bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

/// The post among the pages `--dump-pages` printed.
fn dumped_post(stdout: &str) -> Option<Post> {
    let mut lines = stdout.lines();
    while let Some(l) = lines.next() {
        if let Some((_, url)) = l.split_once("Dumping request to ")
            && url.contains("/comments/")
            && url.contains(".json")
            && let Some(post) = lines.next().and_then(base64).and_then(|b| parse_post(&String::from_utf8_lossy(&b)).ok())
        {
            return Some(post);
        }
    }
    None
}

fn read_with_ytdlp(tool: &Path, link: &Link, cookies: Option<&str>) -> Result<Post, Problem> {
    let mut cmd = Command::new(tool);
    cmd.args(reader_args(link, cookies));
    let (end, out, tail) = ytdlp::run_timed(cmd)?;
    // Whatever yt-dlp did after reading the post doesn't matter.
    if let Some(p) = dumped_post(&out) {
        return Ok(p);
    }
    match end {
        RunEnd::Cancelled => Err(network("Reddit took too long to answer")),
        _ => Err(Problem::from_stderr(&tail, "Reddit gave no readable post")),
    }
}

fn limited() -> Problem {
    Problem { kind: ErrorKind::Other, detail: "Reddit is limiting requests right now (HTTP 429). Wait a minute, then try again.".into(), cookies_may_help: true }
}

/// The post behind a link. Blocks: call off the UI thread.
pub fn fetch_post(curl: Option<&Path>, tool: &Path, link: &Link, cookies: Option<&str>) -> Result<Post, Problem> {
    let mut refused = None;
    // curl has no cookies: with a browser named, yt-dlp does the asking.
    if cookies.is_none_or(str::is_empty)
        && let Some(curl) = curl
    {
        match read_with_curl(curl, link)? {
            Curl::Post(p) => return Ok(p),
            Curl::Refused(s) => {
                log::info(format!("reddit: no post for curl (HTTP {s}), asking through yt-dlp"));
                refused = Some(s);
            }
        }
    }
    read_with_ytdlp(tool, link, cookies).map_err(|p| {
        if refused == Some(429) || p.detail.contains("HTTP Error 429") {
            limited()
        } else if refused == Some(403) && p.kind == ErrorKind::Other {
            Problem { kind: ErrorKind::LoginRequired, detail: "Reddit refused the request (HTTP 403)".into(), cookies_may_help: true }
        } else {
            p
        }
    })
}

// ───────── resolving ─────────

/// Where a card's download really comes from.
#[derive(Clone, Debug, PartialEq)]
pub struct Origin {
    /// What yt-dlp gets.
    pub url: String,
    pub strategy: Strategy,
    /// The host of the original (also when this is the copy).
    pub site: String,
    /// Reddit's re-encode, because the original failed.
    pub copy: bool,
    /// yt-dlp's output name, without the extension.
    pub name: String,
}

impl Origin {
    /// For the card: "from redgifs via Reddit".
    pub fn label(&self) -> String {
        match self.strategy {
            _ if self.copy => "Reddit copy, lower quality".into(),
            Strategy::External => via(&self.site),
            Strategy::Video => "Reddit video".into(),
            Strategy::File => "Reddit file".into(),
        }
    }
}

/// "from redgifs via Reddit".
pub fn via(host: &str) -> String {
    if is_reddit_host(host) {
        return "from Reddit".into();
    }
    let short = ["www.", "m.", "i.", "v.", "media."].iter().find_map(|p| host.strip_prefix(p).filter(|r| r.contains('.'))).unwrap_or(host);
    let short = if short == "youtu.be" { "youtube" } else { short.strip_suffix(".com").unwrap_or(short) };
    format!("from {short} via Reddit")
}

/// A yt-dlp output template (without extension) from the post's title. `id` `None` = yt-dlp's.
fn file_name(title: &str, post_id: &str, id: Option<&str>, copy: bool) -> String {
    // yt-dlp expands `$VARS` and `~` in templates, and `%` starts a field.
    let clean: String = title
        .chars()
        .map(|c| match c {
            '/' | '\\' | '|' => '-',
            ':' | '*' | '?' | '"' | '<' | '>' | '$' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean = clean.trim_start_matches(['.', '-', '~', ' ']);
    let mut end = clean.len().min(NAME_BYTES);
    while !clean.is_char_boundary(end) {
        end -= 1;
    }
    let name = match clean[..end].trim_end() {
        "" => format!("Reddit post {post_id}"),
        n => n.replace('%', "%%"),
    };
    let id = id.map_or_else(|| "%(id)s".to_string(), str::to_string);
    format!("{name} [{id}]{}", if copy { " (Reddit copy)" } else { "" })
}

/// A copy is worth taking: the original is really gone, not just out of reach for now. A login
/// not yet tried with cookies, or a network failure, is shown instead.
fn copy_will_do(p: &Problem, with_cookies: bool) -> bool {
    p.kind != ErrorKind::Network && (with_cookies || !p.cookies_may_help)
}

/// The first original yt-dlp can read, else the first copy: `(url, is a copy, info)`.
pub fn pick(m: &Media, with_cookies: bool, mut probe: impl FnMut(&str) -> Result<VideoInfo, Problem>) -> Result<(String, bool, VideoInfo), Problem> {
    let mut first = None;
    for u in &m.originals {
        match probe(u) {
            Ok(i) => return Ok((u.clone(), false, i)),
            Err(p) => {
                first.get_or_insert(p);
            }
        }
    }
    if first.as_ref().is_none_or(|p| copy_will_do(p, with_cookies)) {
        for u in &m.copies {
            match probe(u) {
                Ok(i) => return Ok((u.clone(), true, i)),
                Err(p) => {
                    first.get_or_insert(p);
                }
            }
        }
    }
    Err(first.unwrap_or_else(|| Problem::other("Reddit gave no link to the video")))
}

/// One download a post offers.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub origin: Origin,
    pub info: VideoInfo,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub problem: Problem,
    /// The host that failed, when the post itself was read.
    pub site: Option<String>,
}

fn no_video() -> Problem {
    Problem { kind: ErrorKind::NoVideo, detail: "No video in this post".into(), cookies_may_help: false }
}

/// What a post offers to download. `probe` is yt-dlp's `-J` on a media link; files on Reddit
/// need none.
pub fn resolve(post: &Post, with_cookies: bool, mut probe: impl FnMut(&str) -> Result<VideoInfo, Problem>) -> Result<Vec<Found>, Failure> {
    let n = post.media.len();
    let mut found = vec![];
    let mut failure = None;
    for (i, m) in post.media.iter().enumerate() {
        let picked = match (m.strategy, m.originals.first()) {
            (Strategy::File, Some(u)) => Ok((u.clone(), false, VideoInfo { id: m.id.clone().unwrap_or_default(), webpage_url: u.clone(), ..Default::default() })),
            _ => pick(m, with_cookies, &mut probe),
        };
        let (url, copy, mut info) = match picked {
            Ok(x) => x,
            Err(problem) => {
                log::info(format!("reddit: the media on {} can't be read ({})", m.site, problem.kind.label()));
                failure.get_or_insert(Failure { problem, site: Some(m.site.clone()) });
                continue;
            }
        };
        info.title = if n > 1 { format!("{} ({}/{n})", post.title, i + 1) } else { post.title.clone() };
        info.site = m.site.clone();
        if info.thumbnail.is_none() || m.strategy != Strategy::External {
            // A GIF is its own picture; the post's picture only fits a lone item.
            let own = (m.strategy == Strategy::File && n > 1).then(|| url.clone());
            info.thumbnail = own.or_else(|| post.thumbnail.clone()).or_else(|| (m.strategy == Strategy::File).then(|| url.clone())).or(info.thumbnail);
        }
        if !copy {
            info.duration = info.duration.or(m.duration);
            if info.width == 0 || info.height == 0 {
                (info.width, info.height) = (m.width, m.height);
            }
        }
        // Only external originals keep yt-dlp's id: a manifest's would be "DASHPlaylist".
        let id = if copy { Some(m.id.clone().or_else(|| vreddit_id(&url)).unwrap_or_else(|| post.id.clone())) } else { m.id.clone() };
        let name = file_name(&post.title, &post.id, id.as_deref(), copy);
        found.push(Found { origin: Origin { url, strategy: m.strategy, site: m.site.clone(), copy, name }, info });
    }
    match (found.is_empty(), failure) {
        (false, _) => Ok(found),
        (true, Some(f)) => Err(f),
        (true, None) => Err(Failure { problem: no_video(), site: None }),
    }
}

/// Reads a Reddit link and what it offers. Blocks: call off the UI thread.
pub fn read(curl: Option<&Path>, tool: &Path, link: &Link, cookies: Option<&str>) -> Result<Vec<Found>, Failure> {
    let post = fetch_post(curl, tool, link, cookies).map_err(|problem| Failure { problem, site: None })?;
    resolve(&post, cookies.is_some_and(|b| !b.is_empty()), |u| ytdlp::fetch_info(tool, u, cookies))
}

#[cfg(test)]
mod tests {
    use super::*;

    const REDGIFS: &str = include_str!("../tests/fixtures/reddit/link_redgifs.json");
    const VIDEO: &str = include_str!("../tests/fixtures/reddit/video.json");
    const CROSSPOST: &str = include_str!("../tests/fixtures/reddit/crosspost_video.json");
    const GIF: &str = include_str!("../tests/fixtures/reddit/image_gif.json");
    const GALLERY: &str = include_str!("../tests/fixtures/reddit/gallery.json");
    const SELF: &str = include_str!("../tests/fixtures/reddit/self_text.json");

    /// A probe that answers for every link but the ones containing `broken`.
    fn probe<'a>(broken: &'a str, problem: &'a str, asked: &'a mut Vec<String>) -> impl FnMut(&str) -> Result<VideoInfo, Problem> + 'a {
        move |u| {
            asked.push(u.to_string());
            if !broken.is_empty() && u.contains(broken) {
                Err(Problem::from_stderr(problem, ""))
            } else {
                Ok(VideoInfo { title: "DASHPlaylist".into(), ..Default::default() })
            }
        }
    }

    fn resolved(json: &str) -> (Post, Result<Vec<Found>, Failure>, Vec<String>) {
        let post = parse_post(json).unwrap();
        let mut asked = vec![];
        let r = resolve(&post, false, probe("", "", &mut asked));
        (post, r, asked)
    }

    #[test]
    fn links() {
        let post = |u| link(u) == Some(Link::Post("1abcde".into()));
        for u in [
            "https://www.reddit.com/r/test/comments/1abcde/a_title/",
            "https://old.reddit.com/r/test/comments/1abcde/a_title/?utm_source=share",
            "https://new.reddit.com/r/test/comments/1ABCDE",
            "https://reddit.com/comments/1abcde",
            "http://m.reddit.com/r/test/comments/1abcde/a_title/k2xyz9/",
            "https://www.reddit.com/user/someone/comments/1abcde/x/",
            "https://www.reddit.com/gallery/1abcde",
            "https://redd.it/1abcde",
        ] {
            assert!(post(u), "{u}");
        }
        for u in ["https://www.reddit.com/r/test/s/AbCd123xyz", "https://www.reddit.com/u/someone/s/AbCd123xyz"] {
            assert_eq!(link(u), Some(Link::Share(u.into())));
        }
        for u in [
            "https://v.redd.it/abc123",
            "https://i.redd.it/abc123.gif",
            "https://preview.redd.it/abc123.gif",
            "https://www.reddit.com/r/test/",
            "https://www.reddit.com/user/someone",
            "https://notreddit.com/comments/1abcde",
            "https://reddit.com.example.org/comments/1abcde",
            "https://www.reddit.com/comments/../x",
            "ftp://reddit.com/comments/1abcde",
            "https://example.org/r/test/comments/1abcde",
        ] {
            assert_eq!(link(u), None, "{u}");
        }
    }

    #[test]
    fn a_link_post_gives_the_original_host_not_the_preview() {
        let (_, r, asked) = resolved(REDGIFS);
        let f = &r.unwrap()[0];
        assert_eq!(f.origin.url, "https://www.redgifs.com/watch/examplemadeupclip");
        assert_eq!((f.origin.strategy, f.origin.copy, f.origin.label().as_str()), (Strategy::External, false, "from redgifs via Reddit"));
        assert_eq!(asked, std::slice::from_ref(&f.origin.url));
        assert_eq!(f.info.title, "A link post to redgifs & more");
        assert_eq!(f.origin.name, "A link post to redgifs & more [%(id)s]");
    }

    #[test]
    fn the_preview_is_the_last_resort_and_is_labelled() {
        let post = parse_post(REDGIFS).unwrap();
        let gone = "ERROR: [RedGifs] x: Unable to download JSON metadata: HTTP Error 410: Gone";
        let mut asked = vec![];
        let f = resolve(&post, false, probe("redgifs", gone, &mut asked)).unwrap().remove(0);
        assert_eq!(f.origin.url, "https://v.redd.it/previewid0001/DASHPlaylist.mpd?a=1&v=1");
        assert_eq!((f.origin.copy, f.origin.label().as_str()), (true, "Reddit copy, lower quality"));
        assert_eq!(f.origin.name, "A link post to redgifs & more [previewid0001] (Reddit copy)");
        assert_eq!(asked.len(), 2);
        // A network failure or a login not yet tried is shown, not swapped for the copy.
        for stderr in ["ERROR: [RedGifs] x: Read timed out", "ERROR: [RedGifs] x: Login required. Use --cookies-from-browser"] {
            let mut asked = vec![];
            let e = resolve(&post, false, probe("redgifs", stderr, &mut asked)).unwrap_err();
            assert_eq!((asked.len(), e.site.as_deref()), (1, Some("redgifs.com")), "{stderr}");
        }
        // With cookies and still no login: the copy.
        let mut asked = vec![];
        assert!(resolve(&post, true, probe("redgifs", "ERROR: [RedGifs] x: Login required", &mut asked)).unwrap()[0].origin.copy);
        // Both gone: the original's reason.
        let mut asked = vec![];
        let e = resolve(&post, false, probe("http", gone, &mut asked)).unwrap_err();
        assert_eq!((e.problem.kind, asked.len()), (ErrorKind::Unavailable, 3));
    }

    #[test]
    fn a_reddit_video_uses_dash_then_hls_never_the_silent_file() {
        let (post, r, asked) = resolved(VIDEO);
        let f = &r.unwrap()[0];
        assert_eq!(f.origin.url, "https://v.redd.it/madeupvid001/DASHPlaylist.mpd?a=1&v=1&f=sd");
        assert_eq!((f.origin.strategy, f.origin.label().as_str()), (Strategy::Video, "Reddit video"));
        assert_eq!(f.origin.name, "A video hosted on Reddit [madeupvid001]");
        assert_eq!((f.info.duration, f.info.width, f.info.height), (Some(14.0), 1080, 1920));
        assert!(f.info.thumbnail.as_deref().unwrap().contains("&s=made"));
        assert_eq!(asked.len(), 1);
        assert!(post.media[0].originals.iter().chain(&post.media[0].copies).all(|u| !u.contains("DASH_1080")));
        let mut asked = vec![];
        let f = resolve(&post, false, probe(".mpd", "ERROR: something broke", &mut asked)).unwrap().remove(0);
        assert_eq!((f.origin.url.as_str(), f.origin.copy), ("https://v.redd.it/madeupvid001/HLSPlaylist.m3u8?a=1&v=1&f=sd", false));
    }

    #[test]
    fn a_crosspost_follows_its_parent() {
        let (post, r, _) = resolved(CROSSPOST);
        let f = &r.unwrap()[0];
        assert_eq!(f.origin.url, "https://v.redd.it/parentvid001/DASHPlaylist.mpd?a=1&v=1");
        assert_eq!((post.id.as_str(), f.info.title.as_str()), ("1xpost1", "The crosspost's own title"));
    }

    #[test]
    fn an_ireddit_gif_is_the_file_itself() {
        let (_, r, asked) = resolved(GIF);
        let f = &r.unwrap()[0];
        assert_eq!(f.origin.url, "https://i.redd.it/madeupgif01.gif");
        assert_eq!((f.origin.strategy, f.origin.copy), (Strategy::File, false));
        assert_eq!(f.origin.name, "A gif, 100%% made up [madeupgif01]");
        assert!(asked.is_empty());
        // A still picture is not a video.
        let still = GIF.replace("madeupgif01.gif", "madeupgif01.jpg");
        assert_eq!(resolved(&still).1.unwrap_err().problem.kind, ErrorKind::NoVideo);
    }

    #[test]
    fn a_gallery_gives_its_moving_items_in_order() {
        let (_, r, asked) = resolved(GALLERY);
        let f = r.unwrap();
        assert_eq!(
            f.iter().map(|f| f.origin.url.as_str()).collect::<Vec<_>>(),
            ["https://v.redd.it/galleryvid01/DASHPlaylist.mpd?a=1", "https://i.redd.it/galleryanim1.gif"]
        );
        assert_eq!(f[0].info.title, "A mixed gallery (1/2)");
        assert_eq!(f[1].info.thumbnail.as_deref(), Some("https://i.redd.it/galleryanim1.gif"));
        assert_eq!(asked.len(), 1);
        let stills = GALLERY.replace("\"AnimatedImage\"", "\"Image\"").replace("\"RedditVideo\"", "\"Image\"");
        let e = resolved(&stills).1.unwrap_err();
        assert_eq!((e.problem.kind, e.problem.detail.as_str()), (ErrorKind::NoVideo, "No video in this post"));
    }

    #[test]
    fn a_text_post_without_media_has_no_video() {
        let (post, r, asked) = resolved(SELF);
        assert!(post.media.is_empty() && asked.is_empty());
        assert_eq!(r.unwrap_err().problem.kind, ErrorKind::NoVideo);
        assert!(parse_post("<html>blocked</html>").is_err());
        assert!(parse_post(r#"{"reason":"private","error":403}"#).is_err());
    }

    #[test]
    fn file_names_are_safe_templates() {
        assert_eq!(file_name("../$HOME/a: 100% \"x\"?\n", "p1", Some("m1"), false), "HOME-a 100%% x [m1]");
        assert_eq!(file_name("~$", "p1", None, false), "Reddit post p1 [%(id)s]");
        let long = file_name(&"è".repeat(300), "p1", Some("m"), false);
        assert!(long.len() <= NAME_BYTES + " [m]".len());
        assert_eq!(via("youtu.be"), "from youtube via Reddit");
        assert_eq!(via("i.imgur.com"), "from imgur via Reddit");
        assert_eq!(via("streamable.com"), "from streamable via Reddit");
        assert_eq!(via("v.redd.it"), "from Reddit");
    }

    #[test]
    fn dumped_pages_are_read_back() {
        assert_eq!(base64("aGVsbG8gd29ybGQ="), Some(b"hello world".to_vec()));
        assert_eq!(base64("not base64!"), None);
        let out = "[Reddit] Extracting URL: x\n[Reddit] Dumping request to https://www.reddit.com/comments/1abcde/.json\nW3siZGF0YSI6eyJjaGlsZHJlbiI6W3siZGF0YSI6eyJpZCI6IjFhYmNkZSIsInRpdGxlIjoiVCJ9fV19fV0=\n";
        assert_eq!(dumped_post(out).unwrap().id, "1abcde");
        assert_eq!(dumped_post("[Reddit] Dumping request to https://old.reddit.com/\nPGh0bWw+\n"), None);
        let a = reader_args(&Link::Post("1abcde".into()), None);
        assert!(a.contains(&"--ignore-config".into()) && a.contains(&"--simulate".into()) && !a.iter().any(|x| x.contains("cookies")));
        assert!(a.windows(2).any(|w| w[0] == "--use-extractors" && w[1] == "Reddit"));
        let a = reader_args(&Link::Share("https://www.reddit.com/r/x/s/Ab?utm_source=y".into()), Some("firefox"));
        assert!(a.windows(2).any(|w| w[0] == "--cookies-from-browser" && w[1] == "firefox"));
        assert_eq!(a[a.len() - 2..], ["--".to_string(), "https://www.reddit.com/r/x/s/Ab".to_string()]);
    }

    /// Stand-ins for curl and yt-dlp: shell scripts that note each call.
    #[cfg(unix)]
    mod fake {
        use super::*;
        use std::os::unix::fs::PermissionsExt;
        use std::path::PathBuf;

        struct Tools(PathBuf);

        impl Tools {
            fn new(name: &str) -> Tools {
                let dir = std::env::temp_dir().join(format!("hasami-reddit-{name}-{}", std::process::id()));
                let _ = std::fs::remove_dir_all(&dir);
                std::fs::create_dir_all(&dir).unwrap();
                Tools(dir)
            }
            fn script(&self, name: &str, body: &str) -> PathBuf {
                let p = self.0.join(name);
                std::fs::write(&p, format!("#!/bin/sh\ncd \"$(dirname \"$0\")\"\necho \"$@\" >> {name}.calls\n{body}\n")).unwrap();
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
                // "Text file busy" while another test forks: wait until it runs.
                for _ in 0..50 {
                    if Command::new(&p).arg("probe").output().is_ok() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                let _ = std::fs::remove_file(self.0.join(format!("{name}.calls")));
                p
            }
            fn calls(&self, name: &str) -> usize {
                std::fs::read_to_string(self.0.join(format!("{name}.calls"))).map_or(0, |s| s.lines().filter(|l| l.contains("--ignore-config") || l.contains("--max-time")).count())
            }
        }

        impl Drop for Tools {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        const AUTH: &str = "echo 'ERROR: [Reddit] 1abcde: Account authentication is required. Use --cookies-from-browser or --cookies for the authentication.' >&2; exit 1";

        #[test]
        fn a_403_is_retried_once_then_gives_a_clear_login_problem() {
            let t = Tools::new("403");
            let curl = t.script("curl", "printf '<html>\\n403 '");
            let ytdlp = t.script("yt-dlp", AUTH);
            let p = fetch_post(Some(&curl), &ytdlp, &Link::Post("1abcde".into()), None).unwrap_err();
            assert_eq!((p.kind, p.cookies_may_help), (ErrorKind::LoginRequired, true));
            assert_eq!((t.calls("curl"), t.calls("yt-dlp")), (2, 1));
        }

        #[test]
        fn a_429_says_to_wait() {
            let t = Tools::new("429");
            let curl = t.script("curl", "printf 'slow down\\n429 '");
            let ytdlp = t.script("yt-dlp", "echo 'ERROR: [Reddit] 1abcde: Unable to download JSON metadata: HTTP Error 429: Too Many Requests' >&2; exit 1");
            let p = fetch_post(Some(&curl), &ytdlp, &Link::Post("1abcde".into()), None).unwrap_err();
            assert!(p.detail.contains("429") && p.detail.contains("Wait"), "{}", p.detail);
            assert_eq!(t.calls("curl"), 2);
        }

        #[test]
        fn a_share_link_follows_the_redirect() {
            let t = Tools::new("share");
            std::fs::write(t.0.join("post.json"), VIDEO).unwrap();
            let curl = t.script("curl", "case \"$*\" in */s/*) printf '\\n301 https://www.reddit.com/r/test/comments/1video1/t/?share_id=x';; */comments/1video1/.json*) cat post.json; printf '\\n200 ';; *) printf '\\n404 ';; esac");
            let ytdlp = t.script("yt-dlp", AUTH);
            let p = fetch_post(Some(&curl), &ytdlp, &link("https://www.reddit.com/r/test/s/AbCd").unwrap(), None).unwrap();
            assert_eq!((p.id.as_str(), t.calls("curl"), t.calls("yt-dlp")), ("1video1", 2, 0));
        }

        #[test]
        fn with_cookies_yt_dlp_reads_the_post() {
            let t = Tools::new("cookies");
            // base64 of a minimal post, as `--dump-pages` prints it.
            let ytdlp = t.script("yt-dlp", "echo '[Reddit] Dumping request to https://www.reddit.com/comments/1abcde/.json'; echo W3siZGF0YSI6eyJjaGlsZHJlbiI6W3siZGF0YSI6eyJpZCI6IjFhYmNkZSIsInRpdGxlIjoiVCJ9fV19fV0=; echo 'ERROR: Unsupported URL' >&2; exit 1");
            let curl = t.script("curl", "printf '\\n500 '");
            let p = fetch_post(Some(&curl), &ytdlp, &Link::Post("1abcde".into()), Some("firefox")).unwrap();
            assert_eq!((p.title.as_str(), t.calls("curl")), ("T", 0));
        }
    }
}
