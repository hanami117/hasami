//! Sound and subtitle tracks: what a file holds (from ffprobe), which ones a source uses, the
//! choices remembered per series, and the subtitles burned into an export.
//!
//! Rules:
//! - Sound: the source's own pick, else the language picked last for the series, else the
//!   file's default track, else the first.
//! - Subtitles: the source's own pick, else what was picked last for the series (off, or a
//!   language), else a forced or "Signs" track when the file has one, else off.
//! - A series is the file name without episode numbers, release tags and quality marks
//!   ("[Group] Show - 03 [1080p].mkv" → "show"); a name with nothing left is its folder.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// One sound or subtitle stream of a file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Track {
    /// The stream's index in the file (all kinds counted).
    pub index: u32,
    /// Its place among the streams of its kind: `a:N` / `s:N` for ffmpeg, `aid` / `sid` N+1
    /// for mpv.
    pub nth: u32,
    pub codec: String,
    /// ISO 639 code as the file says (`jpn`, `eng`); empty when unknown.
    pub lang: String,
    pub title: String,
    pub default: bool,
    pub forced: bool,
    /// Sound only.
    pub channels: u32,
}

/// A font attached to the file (MKV attachments): fansub styles need them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Attachment {
    pub index: u32,
    pub name: String,
}

/// How a subtitle format is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubKind {
    /// ASS / SSA: its own styles, signs and karaoke, drawn by libass as they are.
    Ass,
    /// Plain text (SRT, WebVTT, mov_text): drawn by libass with Hasami's style.
    Text,
    /// Pictures (PGS from Blu-ray, VobSub from DVD, DVB): laid over the video.
    Image,
}

pub fn sub_kind(codec: &str) -> Option<SubKind> {
    match codec {
        "ass" | "ssa" => Some(SubKind::Ass),
        "subrip" | "srt" | "webvtt" | "mov_text" | "text" | "microdvd" | "subviewer" | "realtext" | "sami" | "stl" | "jacosub" | "mpl2" | "pjs" | "vplayer" => Some(SubKind::Text),
        "hdmv_pgs_subtitle" | "dvd_subtitle" | "dvb_subtitle" | "xsub" => Some(SubKind::Image),
        _ => None,
    }
}

/// The kind of an external subtitle file, by its extension.
pub fn file_kind(path: &Path) -> Option<SubKind> {
    match path.extension()?.to_string_lossy().to_ascii_lowercase().as_str() {
        "ass" | "ssa" => Some(SubKind::Ass),
        "srt" | "vtt" => Some(SubKind::Text),
        _ => None,
    }
}

/// Extensions the subtitle picker and the sidecar search take.
pub const SUB_EXTS: [&str; 4] = ["ass", "ssa", "srt", "vtt"];

/// A language code as a word: `jpn` → "Japanese".
pub fn lang_name(code: &str) -> String {
    let c = code.to_ascii_lowercase();
    let name = match c.as_str() {
        "jpn" | "ja" => "Japanese",
        "eng" | "en" => "English",
        "ita" | "it" => "Italian",
        "fre" | "fra" | "fr" => "French",
        "ger" | "deu" | "de" => "German",
        "spa" | "es" => "Spanish",
        "por" | "pt" => "Portuguese",
        "rus" | "ru" => "Russian",
        "chi" | "zho" | "zh" => "Chinese",
        "kor" | "ko" => "Korean",
        "ara" | "ar" => "Arabic",
        "pol" | "pl" => "Polish",
        "dut" | "nld" | "nl" => "Dutch",
        "swe" | "sv" => "Swedish",
        "tur" | "tr" => "Turkish",
        "und" | "" => "",
        _ => return code.to_string(),
    };
    name.to_string()
}

impl Track {
    pub fn kind(&self) -> Option<SubKind> {
        sub_kind(&self.codec)
    }

    /// A forced track, or one titled as such: "Forced", "Signs", "Signs & Songs".
    pub fn looks_forced(&self) -> bool {
        let t = self.title.to_lowercase();
        self.forced || t.contains("forced") || t.contains("sign")
    }

    fn commentary(&self) -> bool {
        let t = self.title.to_lowercase();
        t.contains("commentary") || t.contains("description")
    }

    /// What the track is, for people: "Japanese (default)", "English – Signs & Songs (forced)".
    /// The codec comes apart in [`Self::tech`].
    pub fn name(&self) -> String {
        let lang = lang_name(&self.lang);
        let mut s = if lang.is_empty() { format!("Track {}", self.nth + 1) } else { lang.clone() };
        let title = self.title.trim();
        if !title.is_empty() && !s.eq_ignore_ascii_case(title) {
            s.push_str(" – ");
            s.push_str(title);
        }
        if self.forced {
            s.push_str(" (forced)");
        } else if self.default {
            s.push_str(" (default)");
        }
        s
    }

    /// The format, shown dimmed beside the name: "AAC mono", "ASS", "PGS".
    pub fn tech(&self) -> String {
        let codec = match self.codec.as_str() {
            "hdmv_pgs_subtitle" => "PGS".to_string(),
            "dvd_subtitle" => "VobSub".to_string(),
            "dvb_subtitle" => "DVB".to_string(),
            "subrip" => "SRT".to_string(),
            "webvtt" => "WebVTT".to_string(),
            "mov_text" => "Text".to_string(),
            c => crate::probe::codec_label(c),
        };
        if self.channels > 0 {
            let ch = match self.channels {
                1 => "mono".to_string(),
                2 => "2.0".to_string(),
                6 => "5.1".to_string(),
                8 => "7.1".to_string(),
                n => format!("{n} ch"),
            };
            format!("{codec} {ch}")
        } else {
            codec
        }
    }

    /// "English · Signs & Songs · ASS · forced", "Japanese · AAC 2.0 · default".
    pub fn label(&self) -> String {
        let mut parts = vec![];
        let lang = lang_name(&self.lang);
        parts.push(if lang.is_empty() { format!("Track {}", self.nth + 1) } else { lang });
        if !self.title.trim().is_empty() && !parts[0].eq_ignore_ascii_case(self.title.trim()) {
            parts.push(self.title.trim().to_string());
        }
        let tech = self.tech();
        if !tech.is_empty() {
            parts.push(tech);
        }
        if self.forced {
            parts.push("forced".into());
        } else if self.default {
            parts.push("default".into());
        }
        parts.join(" · ")
    }
}

/// Reads one ffprobe stream object into a track (`nth` is counted by the caller).
pub fn track_from_json(s: &serde_json::Value, nth: u32) -> Track {
    let tag = |k: &str| s["tags"][k].as_str().or_else(|| s["tags"][k.to_uppercase()].as_str()).unwrap_or("").trim().to_string();
    let flag = |k: &str| s["disposition"][k].as_i64().unwrap_or(0) == 1;
    Track {
        index: s["index"].as_u64().unwrap_or(0) as u32,
        nth,
        codec: s["codec_name"].as_str().unwrap_or("").to_string(),
        lang: tag("language"),
        title: tag("title"),
        default: flag("default"),
        forced: flag("forced"),
        channels: s["channels"].as_u64().unwrap_or(0) as u32,
    }
}

/// An attachment stream that holds a font (by MIME type or file name).
pub fn font_from_json(s: &serde_json::Value) -> Option<Attachment> {
    let name = s["tags"]["filename"].as_str().unwrap_or("").to_string();
    let mime = s["tags"]["mimetype"].as_str().unwrap_or("").to_ascii_lowercase();
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    let font = mime.contains("font") || mime.contains("truetype") || mime.contains("opentype") || matches!(ext.as_str(), "ttf" | "otf" | "ttc" | "otc");
    font.then(|| Attachment { index: s["index"].as_u64().unwrap_or(0) as u32, name })
}

// ── Choices ────────────────────────────────────────────────────────────────────────────

/// The subtitles a source shows and burns in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubPick {
    Off,
    /// An embedded track by its `nth` (`s:N`).
    Track(u32),
    /// A subtitle file (`.ass`, `.srt`…).
    File(PathBuf),
}

/// How plain text subtitles (SRT) look. ASS keeps its own styles.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SubStyle {
    /// Font size on libass's 288-line canvas for SRT (20 ≈ 7% of the height).
    pub size: u32,
    /// Outline width on the same canvas.
    pub outline: f32,
    /// At the top instead of the bottom.
    pub top: bool,
    /// Distance from the edge on the same canvas.
    pub margin: u32,
}

impl Default for SubStyle {
    fn default() -> Self {
        SubStyle { size: 20, outline: 1.5, top: false, margin: 16 }
    }
}

impl SubStyle {
    pub const SIZES: [(u32, &'static str); 4] = [(16, "Small"), (20, "Medium"), (24, "Large"), (30, "Huge")];

    /// `force_style` for the `subtitles` filter: ASS style fields, comma-separated.
    pub fn force_style(&self) -> String {
        // `force_style` takes the old SSA numbers: 2 bottom centre, 6 top centre.
        let align = if self.top { 6 } else { 2 };
        format!(
            "FontName=Sans,FontSize={},Outline={},Shadow=0.5,BorderStyle=1,PrimaryColour=&H00FFFFFF,OutlineColour=&H00000000,Alignment={align},MarginV={}",
            self.size.clamp(8, 72),
            fmt_num(self.outline.clamp(0.0, 8.0) as f64),
            self.margin.min(200)
        )
    }
}

fn fmt_num(x: f64) -> String {
    let s = format!("{x:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// What was picked last for a series: the sound language, and the subtitles (off, a language,
/// or a forced / signs track).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupPref {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub audio_lang: String,
    /// None: never chosen.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subs: Option<SubPref>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubPref {
    Off,
    /// A language, and whether the track was a forced / signs one.
    Lang { lang: String, signs: bool },
    /// A sidecar file next to each episode (same name, a subtitle extension).
    Sidecar,
}

/// The series of a file: its name without release group, episode number, quality and tags,
/// lower case. Its folder when nothing is left.
pub fn group_key(path: &Path) -> String {
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let name = series_name(&stem);
    if name.chars().filter(|c| c.is_alphabetic()).count() >= 2 {
        return name;
    }
    path.parent().map(|p| format!("dir:{}", p.display())).unwrap_or_default()
}

/// "[Group] Show Name - 03v2 [1080p][ABCD1234]" → "show name"; "Show.S01E03.1080p.WEB" →
/// "show".
pub fn series_name(stem: &str) -> String {
    // Bracketed tags out.
    let mut s = String::new();
    let mut depth = 0i32;
    for ch in stem.chars() {
        match ch {
            '[' | '(' | '{' => depth += 1,
            ']' | ')' | '}' => depth = (depth - 1).max(0),
            _ if depth == 0 => s.push(ch),
            _ => {}
        }
    }
    // Words: separators become spaces.
    let words: Vec<String> = s.split(|c: char| c == '.' || c == '_' || c.is_whitespace()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect();
    let mut out: Vec<String> = vec![];
    for w in words {
        let w = w.trim_matches(|c: char| !c.is_alphanumeric()).to_string();
        if w.is_empty() {
            // A lone " - " separator: an episode number follows.
            continue;
        }
        if is_episode_or_tag(&w) {
            // Everything after the episode is the episode's own (title, quality).
            if !out.is_empty() {
                break;
            }
            continue;
        }
        out.push(w);
    }
    out.join(" ")
}

fn is_episode_or_tag(w: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
    // 03, 03v2, 1080p, s01e03, e03, ep03, x264, hevc, web…
    let strip_v = |s: &str| s.split_once('v').map_or(s.to_string(), |(a, b)| if digits(b) { a.to_string() } else { s.to_string() });
    let w0 = strip_v(w);
    if digits(&w0) && w0.len() <= 4 {
        return true;
    }
    if let Some(r) = w.strip_suffix('p')
        && digits(r)
    {
        return true;
    }
    if let Some(r) = w.strip_prefix('s')
        && let Some((a, b)) = r.split_once('e')
        && digits(a)
        && digits(&strip_v(b))
    {
        return true;
    }
    for p in ["ep", "e", "episode", "#"] {
        if let Some(r) = w.strip_prefix(p)
            && digits(&strip_v(r))
        {
            return true;
        }
    }
    matches!(w, "x264" | "x265" | "h264" | "h265" | "hevc" | "av1" | "web" | "webrip" | "web-dl" | "bluray" | "bdrip" | "bd" | "dvd" | "remux" | "aac" | "flac" | "opus" | "10bit" | "8bit")
}

/// The prefs remembered between sessions (`cache_dir()/tracks.json`), keyed by [`group_key`].
pub type Prefs = BTreeMap<String, GroupPref>;

pub fn prefs_path() -> PathBuf {
    crate::paths::cache_dir().join("tracks.json")
}

pub fn load_prefs(path: &Path) -> Prefs {
    std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// Writes the prefs (at most 500 series: the extra ones are dropped by name order, which is
/// as good as any for a cache).
pub fn save_prefs(path: &Path, prefs: &Prefs) {
    let mut p = prefs.clone();
    while p.len() > 500 {
        let k = p.keys().next().cloned().unwrap_or_default();
        p.remove(&k);
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(t) = serde_json::to_string_pretty(&p) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, t).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

/// The sound track to use: the source's own pick, else the series' language, else the
/// file's default, else the first. Returns its `nth` (0 when the file has none listed).
pub fn pick_audio(tracks: &[Track], own: Option<u32>, pref: Option<&GroupPref>) -> u32 {
    if let Some(n) = own
        && tracks.iter().any(|t| t.nth == n)
    {
        return n;
    }
    if let Some(p) = pref.filter(|p| !p.audio_lang.is_empty()) {
        let same: Vec<&Track> = tracks.iter().filter(|t| t.lang.eq_ignore_ascii_case(&p.audio_lang)).collect();
        if let Some(t) = same.iter().find(|t| !t.commentary() && t.default).or_else(|| same.iter().find(|t| !t.commentary())).or(same.first()) {
            return t.nth;
        }
    }
    tracks.iter().find(|t| t.default).or(tracks.first()).map_or(0, |t| t.nth)
}

/// Why a subtitle choice was made, for the inspector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubWhy {
    Picked,
    Remembered,
    /// The file has a forced or signs track: proposed.
    Forced,
    Default,
}

/// The subtitles to use: the source's own pick, else the series' choice, else a forced /
/// signs track, else off. `sidecars` are the subtitle files next to the source.
pub fn pick_subs(tracks: &[Track], sidecars: &[PathBuf], own: Option<&SubPick>, pref: Option<&GroupPref>) -> (SubPick, SubWhy) {
    match own {
        Some(SubPick::Track(n)) if tracks.iter().any(|t| t.nth == *n) => return (SubPick::Track(*n), SubWhy::Picked),
        Some(SubPick::File(p)) => return (SubPick::File(p.clone()), SubWhy::Picked),
        Some(SubPick::Off) => return (SubPick::Off, SubWhy::Picked),
        _ => {}
    }
    match pref.and_then(|p| p.subs.as_ref()) {
        Some(SubPref::Off) => return (SubPick::Off, SubWhy::Remembered),
        Some(SubPref::Lang { lang, signs }) => {
            let same: Vec<&Track> = tracks.iter().filter(|t| t.lang.eq_ignore_ascii_case(lang) && t.kind().is_some()).collect();
            if let Some(t) = same.iter().find(|t| t.looks_forced() == *signs).or(same.first()) {
                return (SubPick::Track(t.nth), SubWhy::Remembered);
            }
        }
        Some(SubPref::Sidecar) => {
            if let Some(f) = sidecars.first() {
                return (SubPick::File(f.clone()), SubWhy::Remembered);
            }
        }
        None => {}
    }
    match tracks.iter().find(|t| t.looks_forced() && t.kind().is_some()) {
        Some(t) => (SubPick::Track(t.nth), SubWhy::Forced),
        None => (SubPick::Off, SubWhy::Default),
    }
}

/// What to remember for the series after the user picked `audio` / `subs` on a file with
/// these tracks.
pub fn remember(pref: &mut GroupPref, tracks_a: &[Track], tracks_s: &[Track], audio: Option<u32>, subs: Option<&SubPick>) {
    if let Some(n) = audio
        && let Some(t) = tracks_a.iter().find(|t| t.nth == n)
        && !t.lang.is_empty()
    {
        pref.audio_lang = t.lang.clone();
    }
    match subs {
        Some(SubPick::Off) => pref.subs = Some(SubPref::Off),
        Some(SubPick::File(_)) => pref.subs = Some(SubPref::Sidecar),
        Some(SubPick::Track(n)) => {
            if let Some(t) = tracks_s.iter().find(|t| t.nth == *n) {
                pref.subs = Some(SubPref::Lang { lang: t.lang.clone(), signs: t.looks_forced() });
            }
        }
        None => {}
    }
}

/// Subtitle files next to `video` with its name: `Show 03.ass`, `Show 03.en.srt`,
/// `Show 03.eng.forced.ass`. Sorted, ASS first.
pub fn sidecars(video: &Path) -> Vec<PathBuf> {
    let (Some(dir), Some(stem)) = (video.parent(), video.file_stem().map(|s| s.to_string_lossy().into_owned())) else { return vec![] };
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    let mut out: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let Some(ext) = p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()) else { return false };
            if !SUB_EXTS.contains(&ext.as_str()) {
                return false;
            }
            let name = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            name == stem || name.strip_prefix(&stem).is_some_and(|rest| rest.starts_with('.') && rest.len() <= 16)
        })
        .collect();
    out.sort_by_key(|p| (file_kind(p) != Some(SubKind::Ass), p.clone()));
    out
}

/// What a batch item (or `hsm batch --subs`) asks for; resolved against the file once it is
/// probed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrackAsk {
    /// The sound track (`a:N`); None: the rules.
    pub audio: Option<u32>,
    pub subs: SubAsk,
    pub style: SubStyle,
    /// The series' remembered choices.
    pub pref: Option<GroupPref>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum SubAsk {
    /// The rules: remembered, else a forced / signs track, else none.
    #[default]
    Auto,
    Off,
    /// The N-th subtitle track (0-based, as `s:N`).
    Index(u32),
    /// The first track in this language (`eng`, `en`, `ita`), full subtitles before signs.
    Lang(String),
    Pick(SubPick),
}

impl SubAsk {
    /// `hsm batch --subs`: `off`, `auto`, a number (1-based, as players count), or a language.
    pub fn parse(v: &str) -> Result<SubAsk, String> {
        let v = v.trim();
        match v.to_ascii_lowercase().as_str() {
            "" | "auto" => Ok(SubAsk::Auto),
            "off" | "none" | "no" => Ok(SubAsk::Off),
            n if n.chars().all(|c| c.is_ascii_digit()) => match n.parse::<u32>() {
                Ok(k) if k >= 1 => Ok(SubAsk::Index(k - 1)),
                _ => Err("--subs counts tracks from 1".into()),
            },
            l if l.len() <= 8 && l.chars().all(|c| c.is_ascii_alphabetic() || c == '-') => Ok(SubAsk::Lang(l.to_string())),
            _ => Err(format!("--subs takes off, auto, a track number or a language, not {v}")),
        }
    }
}

/// Two- and three-letter codes of one language match (`en` = `eng`).
fn same_lang(a: &str, b: &str) -> bool {
    if a.eq_ignore_ascii_case(b) {
        return true;
    }
    let (na, nb) = (lang_name(a), lang_name(b));
    !na.is_empty() && na == nb && na != a && nb != b
}

/// The sound track and the subtitles for a probed file.
pub fn resolve(ask: &TrackAsk, info: &crate::probe::MediaInfo) -> (u32, Option<SubBurn>) {
    let audio = pick_audio(&info.audio_tracks, ask.audio, ask.pref.as_ref());
    let pick = match &ask.subs {
        SubAsk::Auto => pick_subs(&info.sub_tracks, &info.sidecars, None, ask.pref.as_ref()).0,
        SubAsk::Off => SubPick::Off,
        SubAsk::Index(n) => SubPick::Track(*n),
        SubAsk::Lang(l) => {
            let same: Vec<&Track> = info.sub_tracks.iter().filter(|t| same_lang(&t.lang, l) && t.kind().is_some()).collect();
            same.iter().find(|t| !t.looks_forced()).or(same.first()).map_or(SubPick::Off, |t| SubPick::Track(t.nth))
        }
        SubAsk::Pick(p) => p.clone(),
    };
    (audio, burn_for(&pick, &info.sub_tracks, &info.fonts, ask.style))
}

// ── Burning in ─────────────────────────────────────────────────────────────────────────

/// Subtitles drawn into a clip's picture.
#[derive(Clone, Debug, PartialEq)]
pub struct SubBurn {
    pub kind: SubKind,
    /// An embedded track: its `nth` (`s:N`) in the clip's source. None: `file` is a subtitle
    /// file.
    pub stream: Option<u32>,
    /// The subtitle file: an external one, or an embedded text track copied out of the video
    /// (`subcache::prepare`).
    pub file: Option<PathBuf>,
    /// The embedded track's format (empty for a file).
    pub codec: String,
    /// The source's font attachments, extracted for libass.
    pub fonts: Vec<Attachment>,
    pub style: SubStyle,
}

/// The burn for a source's pick. None when off, or when the track or file is not one Hasami
/// can draw.
pub fn burn_for(pick: &SubPick, subs: &[Track], fonts: &[Attachment], style: SubStyle) -> Option<SubBurn> {
    let fonts = fonts.to_vec();
    match pick {
        SubPick::Off => None,
        SubPick::Track(n) => {
            let t = subs.iter().find(|t| t.nth == *n)?;
            let kind = t.kind()?;
            Some(SubBurn { kind, stream: Some(*n), file: None, codec: t.codec.clone(), fonts: if kind == SubKind::Image { vec![] } else { fonts }, style })
        }
        SubPick::File(p) => Some(SubBurn { kind: file_kind(p)?, stream: None, file: Some(p.clone()), codec: String::new(), fonts, style }),
    }
}

/// A value for a filter option inside a filtergraph: escaped for the option parser, then for
/// the graph parser (ffmpeg-filters "Notes on filtergraph escaping").
pub fn filter_value(v: &str) -> String {
    let mut lvl1 = String::new();
    for c in v.chars() {
        if matches!(c, '\\' | '\'' | ':') {
            lvl1.push('\\');
        }
        lvl1.push(c);
    }
    let mut out = String::new();
    for c in lvl1.chars() {
        if matches!(c, '\\' | '\'' | '[' | ']' | ',' | ';') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The folder the fonts of an export's clips go to (inside its work folder).
pub fn fonts_dir(work_dir: &Path) -> PathBuf {
    work_dir.join("fonts")
}

/// The `subtitles=` filter for a text or ASS burn of a clip from `source`.
pub fn subtitles_filter(b: &SubBurn, source: &Path, work_dir: &Path) -> String {
    let file = b.file.as_deref().unwrap_or(source);
    let mut f = format!("subtitles=filename={}", filter_value(&file.to_string_lossy()));
    if let (None, Some(n)) = (&b.file, b.stream) {
        f.push_str(&format!(":si={n}"));
    }
    if !b.fonts.is_empty() {
        f.push_str(&format!(":fontsdir={}", filter_value(&fonts_dir(work_dir).to_string_lossy())));
    }
    if b.kind == SubKind::Text {
        f.push_str(&format!(":force_style={}", filter_value(&b.style.force_style())));
    }
    f
}

/// ffmpeg argv that writes font attachments of `source`: each (stream index, file to write).
/// The files get names of our own: an attachment's name could hold a path.
pub fn extract_fonts_args(source: &Path, dumps: &[(u32, &Path)]) -> Vec<String> {
    let mut a: Vec<String> = ["-hide_banner", "-nostdin", "-loglevel", "error", "-y"].map(String::from).to_vec();
    for (index, file) in dumps {
        a.push(format!("-dump_attachment:{index}"));
        a.push(file.to_string_lossy().into_owned());
    }
    a.push("-i".into());
    a.push(source.to_string_lossy().into_owned());
    // An output is required; nothing is decoded.
    a.extend(["-t", "0", "-map", "0:v:0?", "-f", "null", "-"].map(String::from));
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(nth: u32, codec: &str, lang: &str, title: &str, default: bool, forced: bool) -> Track {
        Track { index: nth + 1, nth, codec: codec.into(), lang: lang.into(), title: title.into(), default, forced, channels: 0 }
    }

    #[test]
    fn a_track_has_a_name_for_people_and_a_format_beside_it() {
        let a = t(0, "aac", "jpn", "", true, false);
        assert_eq!((a.name().as_str(), a.tech().as_str()), ("Japanese (default)", "AAC"));
        let s = t(1, "ass", "eng", "Signs & Songs", false, true);
        assert_eq!((s.name().as_str(), s.tech().as_str()), ("English – Signs & Songs (forced)", "ASS"));
        // The one-line label keeps everything.
        assert_eq!(s.label(), "English · Signs & Songs · ASS · forced");
        let u = t(2, "subrip", "und", "", false, false);
        assert_eq!(u.name(), "Track 3");
    }

    #[test]
    fn series_names() {
        assert_eq!(series_name("[MadeUpSubs] The Lantern Keeper - 03 (1080p) [ABCD1234]"), "the lantern keeper");
        assert_eq!(series_name("[Group] Show Name - 12v2 [1080p][x265]"), "show name");
        assert_eq!(series_name("Show.Name.S01E03.Episode.Title.1080p.WEB-DL"), "show name");
        assert_eq!(series_name("Show_Name_EP07"), "show name");
        assert_eq!(series_name("Movie Title (1999) 1080p BluRay"), "movie title");
        assert_eq!(series_name("Some Show 05"), "some show");
        // Two episodes of one show share a key, another show doesn't.
        let a = group_key(Path::new("/v/[G] Show - 01 [1080p].mkv"));
        let b = group_key(Path::new("/other/[H] Show - 02 [720p].mkv"));
        assert_eq!(a, b);
        assert_ne!(a, group_key(Path::new("/v/[G] Other Show - 01.mkv")));
        // Nothing left: the folder.
        assert_eq!(group_key(Path::new("/v/clips/0001.mp4")), "dir:/v/clips");
    }

    #[test]
    fn audio_choice() {
        let a = vec![
            Track { channels: 2, ..t(0, "aac", "jpn", "", true, false) },
            Track { channels: 2, ..t(1, "aac", "eng", "Commentary", false, false) },
            Track { channels: 6, ..t(2, "aac", "eng", "", false, false) },
        ];
        // The file's default.
        assert_eq!(pick_audio(&a, None, None), 0);
        // The series' language, skipping the commentary.
        let p = GroupPref { audio_lang: "eng".into(), subs: None };
        assert_eq!(pick_audio(&a, None, Some(&p)), 2);
        // The source's own pick wins; a pick that's gone falls back.
        assert_eq!(pick_audio(&a, Some(1), Some(&p)), 1);
        assert_eq!(pick_audio(&a, Some(9), None), 0);
        // A language the file lacks: the default.
        assert_eq!(pick_audio(&a, None, Some(&GroupPref { audio_lang: "ita".into(), subs: None })), 0);
        // No default flag: the first.
        let b = vec![t(0, "aac", "eng", "", false, false), t(1, "aac", "jpn", "", false, false)];
        assert_eq!(pick_audio(&b, None, None), 0);
        assert_eq!(pick_audio(&[], None, None), 0);
        assert_eq!(a[2].label(), "English · AAC 5.1");
    }

    #[test]
    fn subtitle_choice_and_memory() {
        let s = vec![t(0, "ass", "eng", "Full Subs", true, false), t(1, "ass", "eng", "Signs & Songs", false, false), t(2, "hdmv_pgs_subtitle", "ita", "", false, true)];
        // No pick, no memory: the first forced / signs track is proposed.
        assert_eq!(pick_subs(&s, &[], None, None), (SubPick::Track(1), SubWhy::Forced));
        // No forced track: off.
        assert_eq!(pick_subs(&s[..1], &[], None, None), (SubPick::Off, SubWhy::Default));
        // Remembered: full English subs (not the signs track).
        let mut p = GroupPref::default();
        remember(&mut p, &[], &s, None, Some(&SubPick::Track(0)));
        assert_eq!(p.subs, Some(SubPref::Lang { lang: "eng".into(), signs: false }));
        assert_eq!(pick_subs(&s, &[], None, Some(&p)), (SubPick::Track(0), SubWhy::Remembered));
        // Remembered signs: the signs track of the next episode.
        remember(&mut p, &[], &s, None, Some(&SubPick::Track(1)));
        assert_eq!(pick_subs(&s, &[], None, Some(&p)).0, SubPick::Track(1));
        // Remembered off beats the forced track.
        remember(&mut p, &[], &s, None, Some(&SubPick::Off));
        assert_eq!(pick_subs(&s, &[], None, Some(&p)), (SubPick::Off, SubWhy::Remembered));
        // A sidecar remembered: the next episode's sidecar.
        remember(&mut p, &[], &s, None, Some(&SubPick::File("/a/x.ass".into())));
        let side = vec![PathBuf::from("/b/ep2.ass")];
        assert_eq!(pick_subs(&s, &side, None, Some(&p)).0, SubPick::File("/b/ep2.ass".into()));
        // The source's own pick wins.
        assert_eq!(pick_subs(&s, &side, Some(&SubPick::Track(2)), Some(&p)), (SubPick::Track(2), SubWhy::Picked));
        // A forced flag counts as forced.
        assert!(s[2].looks_forced() && s[1].looks_forced() && !s[0].looks_forced());
    }

    #[test]
    fn burns_and_escaping() {
        let s = vec![t(0, "ass", "eng", "", true, false), t(1, "subrip", "eng", "", false, false), t(2, "hdmv_pgs_subtitle", "eng", "", false, false), t(3, "eia_608", "", "", false, false)];
        let fonts = vec![Attachment { index: 7, name: "a.ttf".into() }];
        let st = SubStyle::default();
        let b = burn_for(&SubPick::Track(0), &s, &fonts, st).unwrap();
        assert_eq!((b.kind, b.stream, b.fonts.clone()), (SubKind::Ass, Some(0), fonts.clone()));
        assert_eq!(burn_for(&SubPick::Track(1), &s, &fonts, st).unwrap().kind, SubKind::Text);
        let img = burn_for(&SubPick::Track(2), &s, &fonts, st).unwrap();
        assert!(img.kind == SubKind::Image && img.fonts.is_empty());
        assert!(burn_for(&SubPick::Track(3), &s, &fonts, st).is_none());
        assert!(burn_for(&SubPick::Off, &s, &fonts, st).is_none());
        assert_eq!(burn_for(&SubPick::File("/x/a.srt".into()), &s, &[], st).unwrap().kind, SubKind::Text);
        assert!(burn_for(&SubPick::File("/x/a.sup".into()), &s, &[], st).is_none());
        // Both escaping levels: ' : , [ ] ; and the backslash.
        assert_eq!(filter_value("/a b/it's:x,[1];"), r"/a b/it\\\'s\\:x\,\[1\]\;");
        let f = subtitles_filter(&b, Path::new("/v/ep.mkv"), Path::new("/w"));
        assert_eq!(f, r"subtitles=filename=/v/ep.mkv:si=0:fontsdir=/w/fonts");
        let txt = burn_for(&SubPick::File("/v/ep.srt".into()), &s, &[], st).unwrap();
        let f = subtitles_filter(&txt, Path::new("/v/ep.mkv"), Path::new("/w"));
        assert!(f.starts_with("subtitles=filename=/v/ep.srt:force_style=FontName=Sans\\,FontSize=20\\,"), "{f}");
    }

    #[test]
    fn batch_asks() {
        assert_eq!(SubAsk::parse("off"), Ok(SubAsk::Off));
        assert_eq!(SubAsk::parse("2"), Ok(SubAsk::Index(1)));
        assert_eq!(SubAsk::parse("eng"), Ok(SubAsk::Lang("eng".into())));
        assert!(SubAsk::parse("0").is_err() && SubAsk::parse("a/b").is_err());
        let info = crate::probe::MediaInfo {
            sub_tracks: vec![t(0, "ass", "eng", "Signs", false, true), t(1, "ass", "eng", "Dialogue", false, false), t(2, "subrip", "ita", "", false, false)],
            audio_tracks: vec![t(0, "aac", "jpn", "", true, false), t(1, "aac", "eng", "", false, false)],
            ..Default::default()
        };
        let ask = |subs| TrackAsk { subs, ..Default::default() };
        assert_eq!(resolve(&ask(SubAsk::Auto), &info).1.unwrap().stream, Some(0));
        assert!(resolve(&ask(SubAsk::Off), &info).1.is_none());
        // A language: full subtitles before signs; two-letter codes match.
        assert_eq!(resolve(&ask(SubAsk::Lang("en".into())), &info).1.unwrap().stream, Some(1));
        assert_eq!(resolve(&ask(SubAsk::Lang("ita".into())), &info).1.unwrap().kind, SubKind::Text);
        assert!(resolve(&ask(SubAsk::Lang("fra".into())), &info).1.is_none());
        assert!(resolve(&ask(SubAsk::Index(7)), &info).1.is_none());
        let a = TrackAsk { pref: Some(GroupPref { audio_lang: "eng".into(), subs: None }), ..Default::default() };
        assert_eq!(resolve(&a, &info).0, 1);
    }

    #[test]
    fn font_args_use_our_names() {
        let a = extract_fonts_args(Path::new("/v/ep.mkv"), &[(5, Path::new("/c/subs/k-f5.ttf")), (6, Path::new("/c/subs/k-f6.otf"))]);
        assert!(a.windows(2).any(|w| w[0] == "-dump_attachment:5" && w[1] == "/c/subs/k-f5.ttf"));
        assert!(a.windows(2).any(|w| w[0] == "-dump_attachment:6" && w[1] == "/c/subs/k-f6.otf"));
    }
}
