//! The project: sources, clips (in/out, speed, per-clip settings) and the export choices.
//! Pure data with the edits the UI needs; saved as JSON in `.hasami` files.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub use crate::grid::{GridLayout, Preset};
use crate::sequence::{Joins, SizeMatch, Story, Transition};
use crate::probe::MediaInfo;
use crate::tracks::{self, GroupPref, SubPick, SubStyle, SubWhy};
use std::collections::BTreeMap;

pub const SCHEMA: u32 = 1;
/// The shortest clip the editor allows, in seconds.
pub const MIN_CLIP: f64 = 0.05;
/// `B` adds a clip this long unless the settings say otherwise (WebmGenerator's 30 s).
pub const DEFAULT_CLIP: f64 = 30.0;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub id: u64,
    pub path: PathBuf,
    /// Where it was downloaded from, if anywhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// A title to show instead of the file name (downloads).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub info: Option<MediaInfo>,
    /// The user's markers (`M`), seconds, sorted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<f64>,
    /// Scene cuts found by the analysis, seconds, sorted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scenes: Vec<f64>,
    /// Where `scenes` is complete: the stretches scanned (sorted, joined). Empty with cuts =
    /// a project from before this was kept: the whole source.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scene_ranges: Vec<(f64, f64)>,
    /// The sound track picked for this file (`a:N`); None: the rules (`tracks::pick_audio`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<u32>,
    /// The subtitles picked for this file; None: the rules (`tracks::pick_subs`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subs: Option<SubPick>,
}

impl Source {
    pub fn name(&self) -> String {
        match &self.title {
            Some(t) if !t.is_empty() => t.clone(),
            _ => self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        }
    }

    pub fn duration(&self) -> f64 {
        self.info.as_ref().map_or(0.0, |i| i.duration)
    }

    pub fn fps(&self) -> f64 {
        self.info.as_ref().map_or(0.0, |i| i.fps)
    }

    /// The sound track and subtitles this source uses, by its own picks, else the series'
    /// (`prefs`), else the file's flags. (audio `a:N`, subtitles, why.)
    pub fn tracks(&self, prefs: Option<&GroupPref>) -> (u32, SubPick, SubWhy) {
        let empty = MediaInfo::default();
        let i = self.info.as_ref().unwrap_or(&empty);
        let audio = tracks::pick_audio(&i.audio_tracks, self.audio, prefs);
        let (subs, why) = tracks::pick_subs(&i.sub_tracks, &i.sidecars, self.subs.as_ref(), prefs);
        (audio, subs, why)
    }
}

/// A crop rectangle as fractions of the frame (0–1).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Crop {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Crop {
    pub const FULL: Crop = Crop { x: 0.0, y: 0.0, w: 1.0, h: 1.0 };

    pub fn is_full(&self) -> bool {
        self.x <= 0.001 && self.y <= 0.001 && self.w >= 0.999 && self.h >= 0.999
    }

    pub fn clamped(self) -> Crop {
        let w = self.w.clamp(0.05, 1.0);
        let h = self.h.clamp(0.05, 1.0);
        Crop { x: self.x.clamp(0.0, 1.0 - w), y: self.y.clamp(0.0, 1.0 - h), w, h }
    }

    /// The crop moved by `(dx, dy)` (fractions of the frame), kept inside the frame.
    pub fn moved(self, dx: f64, dy: f64) -> Crop {
        Crop { x: (self.x + dx).clamp(0.0, (1.0 - self.w).max(0.0)), y: (self.y + dy).clamp(0.0, (1.0 - self.h).max(0.0)), ..self }
    }

    /// The crop after dragging a handle by `(dx, dy)` (fractions of the frame). `hx` says which
    /// vertical edge the handle holds (-1 left, 1 right, 0 none) and `hy` which horizontal one
    /// (-1 top, 1 bottom, 0 none). With `ratio` (width / height, in fractions of the frame)
    /// the shape is kept: the other dimension follows, anchored at the opposite edge or
    /// corner (at the centre for an edge handle).
    pub fn dragged(self, hx: i8, hy: i8, dx: f64, dy: f64, ratio: Option<f64>) -> Crop {
        const MIN: f64 = 0.05;
        let (mut l, mut t, mut r, mut b) = (self.x, self.y, self.x + self.w, self.y + self.h);
        match hx {
            -1 => l = (l + dx).clamp(0.0, r - MIN),
            1 => r = (r + dx).clamp(l + MIN, 1.0),
            _ => {}
        }
        match hy {
            -1 => t = (t + dy).clamp(0.0, b - MIN),
            1 => b = (b + dy).clamp(t + MIN, 1.0),
            _ => {}
        }
        let Some(ratio) = ratio.filter(|q| q.is_finite() && *q > 0.0) else {
            return Crop { x: l, y: t, w: r - l, h: b - t };
        };
        // The fixed point: the opposite edge, or the centre along an axis the handle leaves.
        let ax = match hx {
            -1 => r,
            1 => l,
            _ => self.x + self.w / 2.0,
        };
        let ay = match hy {
            -1 => b,
            1 => t,
            _ => self.y + self.h / 2.0,
        };
        // Room from the fixed point to the frame's edges, as the largest width and height.
        let room = |a: f64, h: i8| match h {
            -1 => a,
            1 => 1.0 - a,
            _ => 2.0 * a.min(1.0 - a),
        };
        let (max_w, max_h) = (room(ax, hx), room(ay, hy));
        // The dragged dimension leads; a corner follows its width.
        let mut w = if hx != 0 { r - l } else { (b - t) * ratio };
        w = w.min(max_w).min(max_h * ratio).max(MIN.max(MIN * ratio));
        let h = w / ratio;
        let place = |a: f64, size: f64, hd: i8| match hd {
            -1 => a - size,
            1 => a,
            _ => a - size / 2.0,
        };
        Crop { x: place(ax, w, hx), y: place(ay, h, hy), w, h }.clamped()
    }

    /// The largest centred crop of a `sw × sh` frame with aspect `aw:ah`.
    pub fn centred(sw: u32, sh: u32, aw: f64, ah: f64) -> Crop {
        if sw == 0 || sh == 0 || aw <= 0.0 || ah <= 0.0 {
            return Crop::FULL;
        }
        let (src, want) = (sw as f64 / sh as f64, aw / ah);
        if want < src {
            let w = want / src;
            Crop { x: (1.0 - w) / 2.0, y: 0.0, w, h: 1.0 }
        } else {
            let h = src / want;
            Crop { x: 0.0, y: (1.0 - h) / 2.0, w: 1.0, h }
        }
    }
}

/// The per-clip filters of stage 6 (the basic set).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Filters {
    pub crop: Option<Crop>,
    /// Clockwise quarter turns: 0, 90, 180, 270.
    pub rotate: u32,
    pub hflip: bool,
    pub vflip: bool,
    /// Seconds.
    pub fade_in: f64,
    pub fade_out: f64,
    /// Frames per second; `None` keeps the source's.
    pub fps: Option<f64>,
    /// The clip's own output size; `None` follows the export's ([`Project::resolution`]).
    pub size: Option<Resolution>,
}

impl Default for Filters {
    fn default() -> Self {
        Filters { crop: None, rotate: 0, hflip: false, vflip: false, fade_in: 0.0, fade_out: 0.0, fps: None, size: None }
    }
}

/// An output size. The picture keeps its shape (after crop and turn), sizes are even, and
/// nothing is scaled up unless the export allows it. A target's own cap (GIF 480 px…) always
/// applies on top.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", content = "px", rename_all = "snake_case")]
pub enum Resolution {
    /// The largest size that stays sharp in the target's size budget (the source's size when
    /// there is no budget).
    #[default]
    Auto,
    Source,
    /// The shorter side, as "720p" means (also for vertical video).
    Short(u32),
    Width(u32),
    Height(u32),
}

impl Resolution {
    /// The usual sizes by name, largest first.
    pub const PRESETS: [u32; 7] = [2160, 1440, 1080, 720, 540, 480, 360];

    /// "Auto", "Source", "720p", "1280 wide", "900 high".
    pub fn label(self) -> String {
        match self {
            Resolution::Auto => "Auto".into(),
            Resolution::Source => "Source".into(),
            Resolution::Short(p) => format!("{p}p"),
            Resolution::Width(w) => format!("{w} wide"),
            Resolution::Height(h) => format!("{h} high"),
        }
    }

    /// What a user types for a custom size: `1280w` (or `w1280`, `1280x`) is a width,
    /// `720h` (or `x720`) a height, `720p` the shorter side, a bare number a height.
    pub fn parse(text: &str) -> Option<Resolution> {
        let t = text.trim().to_ascii_lowercase().replace(' ', "");
        let num = |s: &str| s.parse::<u32>().ok().filter(|v| (16..=8192).contains(v));
        if let Some(v) = t.strip_suffix('w').or_else(|| t.strip_prefix('w')).or_else(|| t.strip_suffix('x')) {
            return num(v).map(Resolution::Width);
        }
        if let Some(v) = t.strip_suffix('h').or_else(|| t.strip_prefix('h')).or_else(|| t.strip_prefix('x')) {
            return num(v).map(Resolution::Height);
        }
        if let Some(v) = t.strip_suffix('p') {
            return num(v).map(Resolution::Short);
        }
        num(&t).map(Resolution::Height)
    }

    /// The size this asks of a `w × h` picture: same shape, even numbers, never larger unless
    /// `upscale`. `Auto` and `Source` give the picture's size.
    pub fn apply(self, w: u32, h: u32, upscale: bool) -> (u32, u32) {
        let (w, h) = (w.max(2), h.max(2));
        let f = match self {
            Resolution::Auto | Resolution::Source => 1.0,
            Resolution::Short(p) => p as f64 / w.min(h) as f64,
            Resolution::Width(x) => x as f64 / w as f64,
            Resolution::Height(y) => y as f64 / h as f64,
        };
        let f = if upscale { f } else { f.min(1.0) };
        let even = |x: f64| (((x / 2.0).round() as u32) * 2).max(2);
        (even(w as f64 * f), even(h as f64 * f))
    }

    /// The old per-clip long-side caps (schema 1, before output sizes): 1920 / 1280 / 854 /
    /// 640 were the 1080p / 720p / 480p / 360p buttons.
    fn from_long_side(m: u32) -> Resolution {
        match m {
            1920 => Resolution::Short(1080),
            1280 => Resolution::Short(720),
            854 => Resolution::Short(480),
            640 => Resolution::Short(360),
            m => Resolution::Width(m),
        }
    }
}

impl Filters {
    pub fn is_default(&self) -> bool {
        *self == Filters::default()
    }

    /// Turns the picture a quarter turn as it is shown: clockwise or not. The pipeline is
    /// always "turn, then mirror", so with one mirror on, turning what is shown clockwise is a
    /// counter-clockwise turn underneath (a mirror reverses the sense of a turn).
    pub fn turn(&mut self, clockwise: bool) {
        let cw = clockwise != (self.hflip != self.vflip);
        self.rotate = (self.rotate % 360 + if cw { 90 } else { 270 }) % 360;
    }

    /// Mirrors the picture as it is shown, left to right (`horizontal`) or top to bottom.
    /// Both mirrors together are a half turn, so that is what is kept.
    pub fn flip(&mut self, horizontal: bool) {
        if horizontal {
            self.hflip = !self.hflip;
        } else {
            self.vflip = !self.vflip;
        }
        if self.hflip && self.vflip {
            self.hflip = false;
            self.vflip = false;
            self.rotate = (self.rotate % 360 + 180) % 360;
        }
    }

    /// The turn swaps width and height.
    pub fn swaps_axes(&self) -> bool {
        self.rotate % 180 == 90
    }

    /// The same turn and mirrors.
    pub fn same_orientation(&self, o: &Filters) -> bool {
        (self.rotate % 360, self.hflip, self.vflip) == (o.rotate % 360, o.hflip, o.vflip)
    }

    /// "90° · mirrored", or "Not turned".
    pub fn orientation_label(&self) -> String {
        let mut parts = Vec::new();
        if !self.rotate.is_multiple_of(360) {
            parts.push(format!("{}°", self.rotate % 360));
        }
        match (self.hflip, self.vflip) {
            (true, false) => parts.push("mirrored".into()),
            (false, true) => parts.push("flipped".into()),
            _ => {}
        }
        if parts.is_empty() { "Not turned".into() } else { parts.join(" · ") }
    }

    /// Where a point of the source frame (fractions, 0–1) ends up in the turned and mirrored
    /// picture.
    pub fn to_view(&self, x: f64, y: f64) -> (f64, f64) {
        let (mut x, mut y) = match self.rotate % 360 {
            90 => (1.0 - y, x),
            180 => (1.0 - x, 1.0 - y),
            270 => (y, 1.0 - x),
            _ => (x, y),
        };
        if self.hflip {
            x = 1.0 - x;
        }
        if self.vflip {
            y = 1.0 - y;
        }
        (x, y)
    }

    /// The inverse of [`Filters::to_view`].
    pub fn from_view(&self, x: f64, y: f64) -> (f64, f64) {
        let x = if self.hflip { 1.0 - x } else { x };
        let y = if self.vflip { 1.0 - y } else { y };
        match self.rotate % 360 {
            90 => (y, 1.0 - x),
            180 => (1.0 - x, 1.0 - y),
            270 => (1.0 - y, x),
            _ => (x, y),
        }
    }

    /// A crop of the source frame as a rectangle of the shown picture.
    pub fn crop_to_view(&self, c: Crop) -> Crop {
        rect_through(c, |x, y| self.to_view(x, y))
    }

    /// A rectangle of the shown picture as a crop of the source frame (the crop is applied
    /// before the turn, as in the export).
    pub fn crop_from_view(&self, c: Crop) -> Crop {
        rect_through(c, |x, y| self.from_view(x, y))
    }
}

fn rect_through(c: Crop, f: impl Fn(f64, f64) -> (f64, f64)) -> Crop {
    let (ax, ay) = f(c.x, c.y);
    let (bx, by) = f(c.x + c.w, c.y + c.h);
    Crop { x: ax.min(bx), y: ay.min(by), w: (ax - bx).abs(), h: (ay - by).abs() }
}

impl Filters {

    pub fn count(&self) -> usize {
        [
            self.crop.is_some_and(|c| !c.is_full()),
            !self.rotate.is_multiple_of(360),
            self.hflip,
            self.vflip,
            self.fade_in > 0.0,
            self.fade_out > 0.0,
            self.fps.is_some(),
            self.size.is_some(),
        ]
        .iter()
        .filter(|b| **b)
        .count()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub id: u64,
    pub source: u64,
    /// The number shown for the clip (`#8`): given when it is made, never changed and never
    /// used again for another clip, whatever is deleted or moved. 0 = a project from before
    /// numbers (given on load).
    #[serde(default)]
    pub number: u64,
    /// In and out, seconds of the source.
    pub start: f64,
    pub end: f64,
    #[serde(default)]
    pub label: String,
    #[serde(default = "one")]
    pub speed: f64,
    #[serde(default)]
    pub mute: bool,
    /// Linear gain, 1 = unchanged.
    #[serde(default = "one")]
    pub volume: f64,
    #[serde(default)]
    pub filters: Filters,
    /// The clip's own export preset (a target id); `None` = the export's default
    /// ([`Project::target`]). Separate files only: a sequence or a grid is one file made
    /// with the default. Its output size stays `filters.size` (a resolution, inside the
    /// preset's caps).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// An external sound under the clip (a song, a dub): see [`Soundtrack`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soundtrack: Option<Soundtrack>,
}

fn one() -> f64 {
    1.0
}

fn half() -> f64 {
    0.5
}

/// What a soundtrack does with the clip's own sound.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DubMode {
    /// Only the soundtrack is heard.
    #[default]
    Replace,
    /// The soundtrack and the clip's own sound together, weighed by [`Soundtrack::balance`].
    Mix,
}

/// An external sound file played under a clip, or under a whole sequence or grid
/// ([`Project::soundtrack`]): any file ffmpeg reads (a song, or the sound of a video).
///
/// Times are output seconds: the clip's speed doesn't change the soundtrack (no `atempo`).
/// The clip's mute and volume are its own sound's; its fades fade the soundtrack too.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Soundtrack {
    pub path: PathBuf,
    #[serde(default)]
    pub mode: DubMode,
    /// Mix only: 0 = only the clip's sound, 1 = only the soundtrack, 0.5 = both at full level.
    #[serde(default = "half")]
    pub balance: f64,
    /// Where in the file it starts, seconds.
    #[serde(default)]
    pub offset: f64,
    /// Seconds of the output before it starts.
    #[serde(default)]
    pub delay: f64,
    /// Linear gain, 1 = unchanged.
    #[serde(default = "one")]
    pub volume: f64,
    /// Plays again from the file's start when it ends before the clip (else silence).
    #[serde(default, rename = "loop")]
    pub repeat: bool,
    /// Seconds of fade out at the end of the output (the clip's own fade out wins when longer).
    #[serde(default = "one")]
    pub fade_out: f64,
    /// The sound track of the file used (`a:N`).
    #[serde(default)]
    pub track: u32,
}

impl Soundtrack {
    /// The defaults for a newly picked file: Replace, from its start, a 1 s fade out.
    pub fn new(path: PathBuf) -> Self {
        Soundtrack { path, mode: DubMode::Replace, balance: 0.5, offset: 0.0, delay: 0.0, volume: 1.0, repeat: false, fade_out: 1.0, track: 0 }
    }

    /// The file's name, for the UI.
    pub fn name(&self) -> String {
        self.path.file_name().map_or_else(|| self.path.display().to_string(), |n| n.to_string_lossy().into_owned())
    }

    /// Where the file's start sits on the output's clock: the delay, less the part of the file
    /// skipped ("Start in file"). Negative when it starts inside the file.
    pub fn at(&self) -> f64 {
        self.delay.max(0.0) - self.offset.max(0.0)
    }

    /// Slides the soundtrack so the file's start sits at `at` on the output's clock: a delay
    /// when it is after the start, else that much of the file skipped.
    pub fn set_at(&mut self, at: f64) {
        let at = if at.is_finite() { (at * 1000.0).round() / 1000.0 } else { 0.0 };
        if at >= 0.0 {
            self.delay = at;
            self.offset = 0.0;
        } else {
            self.delay = 0.0;
            self.offset = -at;
        }
    }

    /// The pieces of the file heard in an output of `total` seconds, for a file of `file_len`
    /// seconds: `(from, to)` on the output's clock, the first from the delay, then (looped)
    /// whole rounds from the file's start. Without a loop the first piece is drawn at its full
    /// length even past the end, so a longer file shows it.
    pub fn rounds(&self, file_len: f64, total: f64) -> Vec<(f64, f64)> {
        if file_len <= 0.0 {
            return vec![];
        }
        let from = self.delay.max(0.0);
        let first = (file_len - self.offset.max(0.0)).max(0.0);
        let mut out = vec![(from, from + first)];
        if self.repeat && first > 0.0 {
            let mut at = from + first;
            // A short file under a long video: at most a few hundred rounds are drawn.
            while at < total && out.len() < 400 {
                out.push((at, at + file_len));
                at += file_len;
            }
        }
        out
    }

    /// Mix weights (clip's own sound, soundtrack): the louder side stays at full level.
    pub fn weights(&self) -> (f64, f64) {
        let b = self.balance.clamp(0.0, 1.0);
        match self.mode {
            DubMode::Replace => (0.0, 1.0),
            DubMode::Mix => ((2.0 * (1.0 - b)).min(1.0), (2.0 * b).min(1.0)),
        }
    }
}

impl Clip {
    /// Source seconds.
    pub fn len(&self) -> f64 {
        (self.end - self.start).max(0.0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() <= 0.0
    }

    /// Seconds in the output (after speed).
    pub fn out_len(&self) -> f64 {
        self.len() / self.speed.max(0.01)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Merge {
    /// One file per clip.
    #[default]
    Separate,
    /// All clips joined in order into one file.
    Sequence,
    /// The first clips side by side in one picture (`Project::grid`), playing together.
    Grid,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Project {
    pub schema: u32,
    pub sources: Vec<Source>,
    pub clips: Vec<Clip>,
    pub next_id: u64,
    /// The number the next clip gets (see [`Clip::number`]).
    pub next_number: u64,
    /// The chosen target's id.
    pub target: String,
    /// The format picked for that target (`x264` for a 4chan MP4); `None` = the target's own.
    pub format: Option<String>,
    pub merge: Merge,
    /// Seconds of each transition between clips in a sequence (0 = straight cuts).
    pub crossfade: f64,
    /// The transition between clips in a sequence (old projects: a fade, or cuts at 0 s).
    #[serde(skip_serializing_if = "is_default")]
    pub transition: Transition,
    /// How clips of another shape fill a sequence's picture.
    #[serde(skip_serializing_if = "is_default")]
    pub seq_fit: SizeMatch,
    /// The sequence's own clip order, the clips left out, joins of their own.
    #[serde(skip_serializing_if = "Story::is_empty")]
    pub story: Story,
    /// The layout when `merge` is `Grid` (projects from before the editor say "2x2").
    #[serde(deserialize_with = "crate::grid::legacy")]
    pub grid: GridLayout,
    /// The output size of every clip that has none of its own.
    pub resolution: Resolution,
    /// Sizes may go above the picture's own (off: a size larger than the clip keeps the clip's).
    pub upscale: bool,
    /// The export's own size limit in bytes, over the target's (None: the target's).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size_limit: Option<u64>,
    /// A bare number in the limit field is MiB (else MB).
    pub limit_mib: bool,
    /// How text subtitles (SRT) are drawn when burned in.
    pub sub_style: SubStyle,
    /// The sound and subtitle choices per series (`tracks::group_key`), also kept in a cache
    /// across projects.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub track_prefs: BTreeMap<String, GroupPref>,
    /// Where the user was: the open source, the selected clip, the picked sources, the
    /// Sources column's scroll. Written with the autosave and the project, read on open.
    #[serde(skip_serializing_if = "View::is_empty")]
    pub view: View,
    /// One soundtrack under a whole sequence or grid (separate files use each clip's own).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub soundtrack: Option<Soundtrack>,
}

/// What the window showed when the project was saved, so a session comes back as it was.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct View {
    /// The source open in the preview and the timeline.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shown: Option<u64>,
    /// The selected clip.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clip: Option<u64>,
    /// Sources picked for Convert whole.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub picked: Vec<u64>,
    /// The Sources column's scroll, in points from the top.
    #[serde(skip_serializing_if = "is_zero")]
    pub scroll: f32,
    /// The Library overview was open.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub overview: bool,
}

fn is_default<T: Default + PartialEq>(x: &T) -> bool {
    *x == T::default()
}

fn is_zero(x: &f32) -> bool {
    *x == 0.0
}

impl View {
    pub fn is_empty(&self) -> bool {
        *self == View::default()
    }
}

impl Default for Project {
    fn default() -> Self {
        Project {
            schema: SCHEMA,
            sources: Vec::new(),
            clips: Vec::new(),
            next_id: 1,
            next_number: 1,
            target: "web".into(),
            format: None,
            merge: Merge::Separate,
            crossfade: 0.0,
            transition: Transition::default(),
            seq_fit: SizeMatch::default(),
            story: Story::default(),
            grid: GridLayout::default(),
            resolution: Resolution::Auto,
            upscale: false,
            size_limit: None,
            limit_mib: false,
            sub_style: SubStyle::default(),
            track_prefs: BTreeMap::new(),
            view: View::default(),
            soundtrack: None,
        }
    }
}

impl Project {
    fn id(&mut self) -> u64 {
        let id = self.next_id.max(1);
        self.next_id = id + 1;
        id
    }

    /// Carries the id and clip-number counters over from `newer`: undo and redo bring back an
    /// older project, but what was handed out since is never handed out again.
    pub fn keep_counters(&mut self, newer: &Project) {
        self.next_id = self.next_id.max(newer.next_id);
        self.next_number = self.next_number.max(newer.next_number);
    }

    /// What was learnt about a source since (its probe, a download's link and title) is not
    /// an edit: undo and redo keep it.
    pub fn keep_facts(&mut self, newer: &Project) {
        for s in &mut self.sources {
            if let Some(n) = newer.sources.iter().find(|n| n.id == s.id && n.path == s.path) {
                s.info = n.info.clone().or(s.info.take());
                s.url = n.url.clone().or(s.url.take());
                s.title = n.title.clone().or(s.title.take());
            }
        }
    }

    /// The next clip number; never given twice.
    fn number(&mut self) -> u64 {
        let n = self.next_number.max(1);
        self.next_number = n + 1;
        n
    }

    pub fn source(&self, id: u64) -> Option<&Source> {
        self.sources.iter().find(|s| s.id == id)
    }

    pub fn source_mut(&mut self, id: u64) -> Option<&mut Source> {
        self.sources.iter_mut().find(|s| s.id == id)
    }

    pub fn source_by_path(&self, path: &Path) -> Option<&Source> {
        self.sources.iter().find(|s| s.path == path)
    }

    pub fn clip(&self, id: u64) -> Option<&Clip> {
        self.clips.iter().find(|c| c.id == id)
    }

    pub fn clip_mut(&mut self, id: u64) -> Option<&mut Clip> {
        self.clips.iter_mut().find(|c| c.id == id)
    }

    /// Adds a source (or returns the one already there for `path`).
    pub fn add_source(&mut self, path: PathBuf) -> u64 {
        if let Some(s) = self.source_by_path(&path) {
            return s.id;
        }
        let id = self.id();
        self.sources.push(Source { id, path, url: None, title: None, info: None, markers: Vec::new(), scenes: Vec::new(), scene_ranges: Vec::new(), audio: None, subs: None });
        id
    }

    /// Removes a source and its clips.
    pub fn remove_source(&mut self, id: u64) {
        self.sources.retain(|s| s.id != id);
        self.clips.retain(|c| c.source != id);
    }

    /// The clips of one source, in time order.
    pub fn clips_of(&self, source: u64) -> Vec<&Clip> {
        let mut v: Vec<&Clip> = self.clips.iter().filter(|c| c.source == source).collect();
        v.sort_by(|a, b| a.start.total_cmp(&b.start));
        v
    }

    pub fn clip_count(&self, source: u64) -> usize {
        self.clips.iter().filter(|c| c.source == source).count()
    }

    /// Every clip in the sequence's order (the storyboard), the left-out ones too.
    pub fn sequence_all(&self) -> Vec<&Clip> {
        let export: Vec<u64> = self.clips.iter().map(|c| c.id).collect();
        self.story.arrange(&export).into_iter().filter_map(|id| self.clip(id)).collect()
    }

    /// The clips that play in the sequence, in its order.
    pub fn sequence(&self) -> Vec<&Clip> {
        self.sequence_all().into_iter().filter(|c| !self.story.is_off(c.id)).collect()
    }

    /// The joins between these clips (ids in the sequence's order): the transition, its
    /// seconds, joins of their own, the size match.
    pub fn joins(&self, ids: &[u64]) -> Joins {
        let each = ids.iter().skip(1).map(|id| self.story.joins.get(id).copied()).collect();
        Joins { style: self.transition, secs: self.crossfade, each, fit: self.seq_fit }
    }

    /// The export order's ids (for [`Story`]'s edits).
    pub fn clip_ids(&self) -> Vec<u64> {
        self.clips.iter().map(|c| c.id).collect()
    }

    /// The 1-based position of a clip in the export order.
    pub fn clip_number(&self, id: u64) -> usize {
        self.clips.iter().position(|c| c.id == id).map_or(0, |i| i + 1)
    }

    /// Total output length of every clip.
    pub fn total_len(&self) -> f64 {
        self.clips.iter().map(Clip::out_len).sum()
    }

    /// Adds a clip over `[a, b]` of `source` (clamped to the source and to [`MIN_CLIP`]).
    pub fn add_clip(&mut self, source: u64, a: f64, b: f64) -> Option<u64> {
        let dur = self.source(source)?.duration();
        let (a, b) = clamp_range(a.min(b), a.max(b), dur);
        let id = self.id();
        let number = self.number();
        // Keep the export order = time order within a source, after earlier sources' clips.
        let at = self
            .clips
            .iter()
            .rposition(|c| c.source == source && c.start <= a)
            .map(|i| i + 1)
            .or_else(|| self.clips.iter().position(|c| c.source == source))
            .unwrap_or(self.clips.len());
        self.clips.insert(at, Clip { id, number, source, start: a, end: b, label: String::new(), speed: 1.0, mute: false, volume: 1.0, filters: Filters::default(), target: None, soundtrack: None });
        self.group_clips();
        Some(id)
    }

    /// Keeps the export order = the library's order of sources, each source's clips in the
    /// order they already have (a stable sort).
    pub fn group_clips(&mut self) {
        let rank = |src: u64, sources: &[Source]| sources.iter().position(|s| s.id == src).unwrap_or(usize::MAX);
        let sources = std::mem::take(&mut self.sources);
        self.clips.sort_by_key(|c| rank(c.source, &sources));
        self.sources = sources;
    }

    /// Moves a source one place up or down in the library, and its clips with it in the export
    /// order. False when it can't move.
    pub fn move_source(&mut self, id: u64, up: bool) -> bool {
        let Some(i) = self.sources.iter().position(|s| s.id == id) else { return false };
        let j = if up { i.checked_sub(1) } else { (i + 1 < self.sources.len()).then_some(i + 1) };
        let Some(j) = j else { return false };
        self.sources.swap(i, j);
        self.group_clips();
        true
    }

    /// Points a source at another file (it was moved or renamed). Its clips, markers and scene
    /// cuts stay; the file is read again. False when `path` is already another source.
    pub fn relink(&mut self, id: u64, path: PathBuf) -> bool {
        if self.sources.iter().any(|s| s.path == path && s.id != id) {
            return false;
        }
        let Some(s) = self.source_mut(id) else { return false };
        s.path = path;
        s.info = None;
        true
    }

    /// The sources that have clips, in export order.
    pub fn sources_with_clips(&self) -> Vec<u64> {
        let mut out: Vec<u64> = vec![];
        for c in &self.clips {
            if !out.contains(&c.source) {
                out.push(c.source);
            }
        }
        out
    }

    pub fn remove_clip(&mut self, id: u64) {
        self.clips.retain(|c| c.id != id);
    }

    /// Sets a clip's in point; the out point stays. True if it changed.
    pub fn set_start(&mut self, id: u64, t: f64) -> bool {
        let Some(c) = self.clip_mut(id) else { return false };
        let t = t.clamp(0.0, (c.end - MIN_CLIP).max(0.0));
        std::mem::replace(&mut c.start, t) != t
    }

    /// Sets a clip's out point; the in point stays.
    pub fn set_end(&mut self, id: u64, t: f64) -> bool {
        let dur = self.clip(id).and_then(|c| self.source(c.source)).map_or(0.0, Source::duration);
        let Some(c) = self.clip_mut(id) else { return false };
        let hi = if dur > 0.0 { dur } else { f64::MAX };
        let t = t.clamp(c.start + MIN_CLIP, hi.max(c.start + MIN_CLIP));
        std::mem::replace(&mut c.end, t) != t
    }

    /// Moves a clip to start at `t`, keeping its length.
    pub fn slide(&mut self, id: u64, t: f64) -> bool {
        let dur = self.clip(id).and_then(|c| self.source(c.source)).map_or(0.0, Source::duration);
        let Some(c) = self.clip_mut(id) else { return false };
        let len = c.len();
        let t = t.clamp(0.0, (dur - len).max(0.0));
        let changed = c.start != t;
        c.start = t;
        c.end = t + len;
        changed
    }

    /// Splits the clip at `t` (inside it). Returns the new second half's id.
    pub fn split(&mut self, id: u64, t: f64) -> Option<u64> {
        let i = self.clips.iter().position(|c| c.id == id)?;
        let c = &self.clips[i];
        if t <= c.start + MIN_CLIP || t >= c.end - MIN_CLIP {
            return None;
        }
        let mut second = c.clone();
        second.id = self.id();
        second.number = self.number();
        second.start = t;
        second.filters.fade_in = 0.0;
        let new_id = second.id;
        self.clips[i].end = t;
        self.clips[i].filters.fade_out = 0.0;
        self.clips.insert(i + 1, second);
        Some(new_id)
    }

    /// Adds a marker at `t`, or removes the one within `near` seconds of it. True if added.
    pub fn toggle_marker(&mut self, source: u64, t: f64, near: f64) -> bool {
        let Some(s) = self.source_mut(source) else { return false };
        if let Some(i) = s.markers.iter().position(|m| (m - t).abs() <= near) {
            s.markers.remove(i);
            return false;
        }
        s.markers.push(t.max(0.0));
        s.markers.sort_by(f64::total_cmp);
        true
    }

    /// Splits a clip at every time in `cuts` that falls inside it. Returns the ids of the
    /// pieces in order (the original first); one id when nothing was cut.
    pub fn split_at_all(&mut self, id: u64, cuts: &[f64]) -> Vec<u64> {
        let mut cuts: Vec<f64> = cuts.to_vec();
        cuts.sort_by(f64::total_cmp);
        let mut pieces = vec![id];
        let mut last = id;
        for t in cuts {
            if let Some(next) = self.split(last, t) {
                pieces.push(next);
                last = next;
            }
        }
        pieces
    }

    /// One clip per stretch between `cuts` (and the ends of the source), skipping stretches
    /// shorter than `min_len`. Returns the new clips' ids.
    pub fn clips_between(&mut self, source: u64, cuts: &[f64], min_len: f64) -> Vec<u64> {
        let Some(dur) = self.source(source).map(Source::duration).filter(|d| *d > 0.0) else { return Vec::new() };
        let mut edges: Vec<f64> = cuts.iter().copied().filter(|t| *t > 0.0 && *t < dur).collect();
        edges.sort_by(f64::total_cmp);
        edges.insert(0, 0.0);
        edges.push(dur);
        let mut made = Vec::new();
        for w in edges.windows(2) {
            if w[1] - w[0] >= min_len.max(MIN_CLIP)
                && let Some(id) = self.add_clip(source, w[0], w[1])
            {
                made.push(id);
            }
        }
        made
    }

    /// The clip of `source` under `t`, if any (the shortest when several overlap).
    pub fn clip_at(&self, source: u64, t: f64) -> Option<&Clip> {
        self.clips.iter().filter(|c| c.source == source && t >= c.start && t < c.end).min_by(|a, b| a.len().total_cmp(&b.len()))
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".into())
    }

    pub fn from_json(s: &str) -> Result<Project, String> {
        let mut v: serde_json::Value = serde_json::from_str(s).map_err(|e| format!("Not a Hasami project ({e})."))?;
        // Before output sizes a clip had `max_dim`, a cap on its longer side.
        let mut caps = Vec::new();
        if let Some(clips) = v.get_mut("clips").and_then(|c| c.as_array_mut()) {
            for c in clips {
                let cap = c.get_mut("filters").and_then(|f| f.as_object_mut()).and_then(|f| f.remove("max_dim")).and_then(|m| m.as_u64());
                caps.push(cap);
            }
        }
        let mut p: Project = serde_json::from_value(v).map_err(|e| format!("Not a Hasami project ({e})."))?;
        for (c, cap) in p.clips.iter_mut().zip(caps) {
            if let (Some(m), None) = (cap, c.filters.size) {
                c.filters.size = Some(Resolution::from_long_side(m as u32));
            }
        }
        if p.schema > SCHEMA {
            return Err(format!("This project was made by a newer Hasami (schema {}).", p.schema));
        }
        // Targets that became one target with a format ("4chan-gif-vp8" → /gif/ as VP8).
        let (id, format) = crate::targets::canonical(&p.target);
        if id != p.target {
            p.format = p.format.take().or(format.map(String::from));
            p.target = id.to_string();
        }
        // A clip's preset from before a rename finds its new target (its format is the new
        // target's own: a clip's preset carries no format).
        for c in &mut p.clips {
            if let Some(t) = c.target.take() {
                c.target = Some(crate::targets::canonical(&t).0.to_string());
            }
        }
        let max = p.sources.iter().map(|s| s.id).chain(p.clips.iter().map(|c| c.id)).max().unwrap_or(0);
        p.next_id = p.next_id.max(max + 1);
        // A project from before clip numbers: the numbers are the places the clips have now.
        for (i, c) in p.clips.iter_mut().enumerate() {
            if c.number == 0 {
                c.number = i as u64 + 1;
            }
        }
        let top = p.clips.iter().map(|c| c.number).max().unwrap_or(0);
        p.next_number = p.next_number.max(top + 1);
        let ids: Vec<u64> = p.sources.iter().map(|s| s.id).collect();
        p.clips.retain(|c| ids.contains(&c.source) && c.end > c.start);
        Ok(p)
    }

    /// Writes the project to `path` (through a temp file, so a crash never leaves half a file).
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let tmp = path.with_extension("hasami.tmp");
        std::fs::write(&tmp, self.to_json()).map_err(|e| format!("{}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn load(path: &Path) -> Result<Project, String> {
        let s = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Project::from_json(&s)
    }
}

/// A clip of `len` seconds centred on `centre` in a source of `dur` seconds, as WebmGenerator
/// makes a new clip (half before the playhead, half after). Near the start or end it slides
/// to stay whole; it shrinks only when the source is shorter than `len`.
pub fn centred_clip(centre: f64, len: f64, dur: f64) -> (f64, f64) {
    let len = len.max(MIN_CLIP);
    if dur <= 0.0 {
        let a = (centre - len / 2.0).max(0.0);
        return (a, a + len);
    }
    let len = len.min(dur);
    let a = (centre - len / 2.0).clamp(0.0, dur - len);
    (a, a + len)
}

fn clamp_range(a: f64, b: f64, dur: f64) -> (f64, f64) {
    let hi = if dur > 0.0 { dur } else { f64::MAX };
    let a = a.clamp(0.0, (hi - MIN_CLIP).max(0.0));
    let b = b.clamp(a + MIN_CLIP, hi.max(a + MIN_CLIP));
    (a, b)
}

/// Where the autosave lives: `$XDG_STATE_HOME/hasami/autosave/current.hasami`.
pub fn autosave_path() -> PathBuf {
    crate::paths::state_dir().join("autosave").join("current.hasami")
}

/// What start-up found in the autosave folder.
#[derive(Debug, PartialEq)]
pub enum Recovered {
    /// No session to restore.
    None,
    /// The last session.
    Current(Project),
    /// The last autosave was damaged: this is the session before it. The string says why.
    Previous(Project, String),
    /// Nothing could be read. The string says why.
    Broken(String),
}

/// Reads the autosave in `dir` for start-up. A good `current.hasami` is copied to
/// `previous.hasami` (so one bad write never loses everything); a damaged one is set aside as
/// `damaged.hasami` and the previous session is used instead.
pub fn recover_autosave(dir: &Path) -> Recovered {
    let (current, previous) = (dir.join("current.hasami"), dir.join("previous.hasami"));
    if !current.exists() {
        return Recovered::None;
    }
    match Project::load(&current) {
        Ok(doc) => {
            if !doc.sources.is_empty() {
                let _ = std::fs::copy(&current, &previous);
            }
            Recovered::Current(doc)
        }
        Err(why) => {
            let _ = std::fs::rename(&current, dir.join("damaged.hasami"));
            match Project::load(&previous) {
                Ok(doc) => Recovered::Previous(doc, why),
                Err(_) => Recovered::Broken(why),
            }
        }
    }
}

/// Writes the autosave now (through a temp file).
pub fn write_autosave(json: &str) -> Result<(), String> {
    write_autosave_to(&autosave_path(), json)
}

/// One writer at a time: the debounce thread and the close handler can both be writing, and
/// they share the temp file.
static AUTOSAVE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn write_autosave_to(path: &Path, json: &str) -> Result<(), String> {
    let _one = AUTOSAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, json).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Parses what a user types in a time field: `83.4`, `1:23.4`, `1:02:03`, with `s` allowed at
/// the end. `+2` / `-0.5` are relative to `base`.
pub fn parse_time(text: &str, base: f64) -> Option<f64> {
    let t = text.trim().trim_end_matches('s').trim();
    if t.is_empty() {
        return None;
    }
    let (rel, body) = match t.as_bytes()[0] {
        b'+' => (1.0, &t[1..]),
        b'-' => (-1.0, &t[1..]),
        _ => (0.0, t),
    };
    let mut secs = 0.0;
    for part in body.split(':') {
        let v: f64 = part.trim().replace(',', ".").parse().ok()?;
        // `parse` also takes "nan" and "inf": neither is a time.
        if !v.is_finite() || v < 0.0 {
            return None;
        }
        secs = secs * 60.0 + v;
    }
    Some(if rel == 0.0 { secs } else { (base + rel * secs).max(0.0) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_soundtrack_slides_as_delay_or_start_in_file() {
        let mut st = Soundtrack::new("/music/song.mp3".into());
        st.set_at(2.5);
        assert_eq!((st.delay, st.offset, st.at()), (2.5, 0.0, 2.5));
        st.set_at(-4.0);
        assert_eq!((st.delay, st.offset, st.at()), (0.0, 4.0, -4.0));
        // Rounds: a 10 s file, 4 s skipped, under 20 s of video.
        assert_eq!(st.rounds(10.0, 20.0), vec![(0.0, 6.0)]);
        st.repeat = true;
        assert_eq!(st.rounds(10.0, 20.0), vec![(0.0, 6.0), (6.0, 16.0), (16.0, 26.0)]);
        // A longer song shows its whole length.
        st.repeat = false;
        st.set_at(1.0);
        assert_eq!(st.rounds(60.0, 20.0), vec![(1.0, 61.0)]);
        assert!(st.rounds(0.0, 20.0).is_empty());
    }

    #[test]
    fn a_new_clip_is_centred_and_slides_at_the_ends() {
        // In the middle: half before, half after.
        assert_eq!(centred_clip(100.0, 30.0, 600.0), (85.0, 115.0));
        // Near the start or the end it slides instead of shrinking.
        assert_eq!(centred_clip(4.0, 30.0, 600.0), (0.0, 30.0));
        assert_eq!(centred_clip(0.0, 30.0, 600.0), (0.0, 30.0));
        assert_eq!(centred_clip(598.0, 30.0, 600.0), (570.0, 600.0));
        assert_eq!(centred_clip(600.0, 30.0, 600.0), (570.0, 600.0));
        // A source shorter than the length: the whole source.
        assert_eq!(centred_clip(5.0, 30.0, 12.0), (0.0, 12.0));
        // Unknown length: still a clip, never before 0.
        assert_eq!(centred_clip(3.0, 10.0, 0.0), (0.0, 10.0));
        let (a, b) = centred_clip(50.0, 0.0, 100.0);
        assert!(b - a >= MIN_CLIP - 1e-9);
    }

    #[test]
    fn autosave_writers_never_collide() {
        // The close handler and the debounce thread write at the same moment: every write
        // succeeds and the file is always one whole document.
        let dir = std::env::temp_dir().join(format!("hasami-autosave-race-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("current.hasami");
        let docs: Vec<String> = (0..4).map(|i| format!("{{\"n\":{i},\"pad\":\"{}\"}}", "x".repeat(20_000 * (i + 1)))).collect();
        let threads: Vec<_> = docs
            .iter()
            .cloned()
            .map(|d| {
                let p = path.clone();
                std::thread::spawn(move || (0..25).map(|_| write_autosave_to(&p, &d)).collect::<Result<Vec<_>, _>>())
            })
            .collect();
        for t in threads {
            t.join().unwrap().unwrap();
        }
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(docs.contains(&text));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn project() -> (Project, u64) {
        let mut p = Project::default();
        let s = p.add_source(PathBuf::from("/tmp/a.mp4"));
        p.source_mut(s).unwrap().info = Some(MediaInfo { duration: 60.0, fps: 30.0, width: 1920, height: 1080, ..Default::default() });
        (p, s)
    }

    #[test]
    fn sources_are_unique_by_path() {
        let (mut p, s) = project();
        assert_eq!(p.add_source(PathBuf::from("/tmp/a.mp4")), s);
        assert_ne!(p.add_source(PathBuf::from("/tmp/b.mp4")), s);
        assert_eq!(p.sources.len(), 2);
    }

    #[test]
    fn clips_clamp_and_keep_time_order() {
        let (mut p, s) = project();
        let b = p.add_clip(s, 30.0, 40.0).unwrap();
        let a = p.add_clip(s, 12.0, 5.0).unwrap();
        let c = p.add_clip(s, 58.0, 99.0).unwrap();
        assert_eq!(p.clips.iter().map(|c| c.id).collect::<Vec<_>>(), vec![a, b, c]);
        assert_eq!((p.clip(a).unwrap().start, p.clip(a).unwrap().end), (5.0, 12.0));
        assert_eq!(p.clip(c).unwrap().end, 60.0);
        assert_eq!(p.clip_number(b), 2);
        assert!((p.total_len() - 19.0).abs() < 1e-9);
    }

    #[test]
    fn clip_numbers_are_given_once_and_never_reused() {
        let (mut p, s) = project();
        let a = p.add_clip(s, 30.0, 40.0).unwrap();
        let b = p.add_clip(s, 5.0, 12.0).unwrap();
        let c = p.add_clip(s, 50.0, 58.0).unwrap();
        // Numbers follow creation, not the time order the list keeps.
        assert_eq!([a, b, c].map(|i| p.clip(i).unwrap().number), [1, 2, 3]);
        // Deleting the last one does not free its number.
        p.clips.retain(|x| x.id != c);
        let d = p.add_clip(s, 20.0, 25.0).unwrap();
        assert_eq!(p.clip(d).unwrap().number, 4);
        // A split gives its second half a new number; the first keeps its own.
        let e = p.split(a, 35.0).unwrap();
        assert_eq!((p.clip(a).unwrap().number, p.clip(e).unwrap().number), (1, 5));
        // Saved and loaded: the same numbers and the counter.
        let q = Project::from_json(&p.to_json()).unwrap();
        assert_eq!(q.next_number, 6);
        assert_eq!(q.clips.iter().map(|c| c.number).collect::<Vec<_>>(), p.clips.iter().map(|c| c.number).collect::<Vec<_>>());
    }

    #[test]
    fn soundtracks_load_save_and_default() {
        // Projects from before soundtracks: none.
        let q = Project::from_json(r#"{"sources":[{"id":3,"path":"/v/a.mp4"}],"clips":[{"id":7,"source":3,"start":1,"end":2}]}"#).unwrap();
        assert_eq!(q.clips[0].soundtrack, None);
        assert_eq!(q.soundtrack, None);
        assert!(!q.to_json().contains("soundtrack"));
        // A hand-written one with only a path gets the defaults.
        let q = Project::from_json(r#"{"sources":[{"id":3,"path":"/v/a.mp4"}],"clips":[{"id":7,"source":3,"start":1,"end":2,"soundtrack":{"path":"/m/song.flac"}}]}"#).unwrap();
        let st = q.clips[0].soundtrack.clone().unwrap();
        assert_eq!(st, Soundtrack { fade_out: 1.0, ..Soundtrack::new(PathBuf::from("/m/song.flac")) });
        assert_eq!(st.weights(), (0.0, 1.0));
        // Saved and loaded as it was; `loop` is the file's word.
        let (mut p, s) = project();
        let id = p.add_clip(s, 1.0, 5.0).unwrap();
        let mix = Soundtrack { mode: DubMode::Mix, balance: 0.25, offset: 3.5, delay: 1.0, volume: 0.8, repeat: true, ..Soundtrack::new(PathBuf::from("/m/song.flac")) };
        p.clip_mut(id).unwrap().soundtrack = Some(mix.clone());
        p.soundtrack = Some(Soundtrack::new(PathBuf::from("/m/under.mp3")));
        let text = p.to_json();
        assert!(text.contains("\"loop\": true") && text.contains("\"mode\": \"mix\""), "{text}");
        let q = Project::from_json(&text).unwrap();
        assert_eq!(q.clip(id).unwrap().soundtrack.as_ref(), Some(&mix));
        assert_eq!(q.soundtrack, p.soundtrack);
        // Mix weights: the louder side at full level.
        assert_eq!(mix.weights(), (1.0, 0.5));
        assert_eq!(Soundtrack { balance: 0.5, ..mix.clone() }.weights(), (1.0, 1.0));
        assert_eq!(Soundtrack { balance: 1.0, ..mix }.weights(), (0.0, 1.0));
    }

    /// A project from before the storyboard opens as it was (a crossfade stays a fade, the
    /// order is the export order), and one that never uses it writes none of its keys.
    #[test]
    fn old_sequences_open_unchanged() {
        let mut p = Project::default();
        let src = p.add_source("/v/a.mp4".into());
        p.source_mut(src).unwrap().info = Some(MediaInfo { duration: 60.0, width: 640, height: 360, fps: 30.0, has_video: true, ..Default::default() });
        let a = p.add_clip(src, 10.0, 14.0).unwrap();
        let b = p.add_clip(src, 0.0, 4.0).unwrap();
        p.merge = Merge::Sequence;
        p.crossfade = 0.5;
        let json = serde_json::to_string(&p).unwrap();
        for key in ["\"transition\"", "\"seq_fit\"", "\"story\""] {
            assert!(!json.contains(key), "{key} in {json}");
        }
        let back: Project = serde_json::from_str(&json).unwrap();
        assert_eq!(back.transition, Transition::Fade);
        assert_eq!(back.seq_fit, SizeMatch::Fit);
        let ids: Vec<u64> = back.sequence().iter().map(|c| c.id).collect();
        assert_eq!(ids, vec![b, a]);
        let j = back.joins(&ids);
        assert_eq!((j.style, j.secs, j.total(&[4.0, 4.0])), (Transition::Fade, 0.5, 7.5));
        // A storyboard of its own survives the trip.
        let mut p = back;
        let ex = p.clip_ids();
        p.story.place(&ex, a, 0);
        p.story.toggle(b);
        p.transition = Transition::ZoomIn;
        let again: Project = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(again.story, p.story);
        assert_eq!(again.sequence().iter().map(|c| c.id).collect::<Vec<_>>(), vec![a]);
        assert_eq!(again.sequence_all().len(), 2);
    }

    #[test]
    fn old_projects_are_numbered_by_their_order() {
        let (mut p, s) = project();
        for (a, b) in [(1.0, 2.0), (10.0, 12.0), (20.0, 22.0)] {
            p.add_clip(s, a, b);
        }
        // What an older file looks like: no numbers, no counter.
        let mut v: serde_json::Value = serde_json::from_str(&p.to_json()).unwrap();
        v.as_object_mut().unwrap().remove("next_number");
        for c in v["clips"].as_array_mut().unwrap() {
            c.as_object_mut().unwrap().remove("number");
        }
        let mut q = Project::from_json(&v.to_string()).unwrap();
        assert_eq!(q.clips.iter().map(|c| c.number).collect::<Vec<_>>(), vec![1, 2, 3]);
        assert_eq!(q.add_clip(s, 30.0, 31.0).map(|i| q.clip(i).unwrap().number), Some(4));
    }

    #[test]
    fn trims_never_cross() {
        let (mut p, s) = project();
        let c = p.add_clip(s, 10.0, 20.0).unwrap();
        assert!(p.set_start(c, 25.0));
        assert!((p.clip(c).unwrap().start - (20.0 - MIN_CLIP)).abs() < 1e-9);
        p.set_end(c, 0.0);
        assert!(p.clip(c).unwrap().len() >= MIN_CLIP - 1e-9);
        p.set_start(c, 10.0);
        p.set_end(c, 500.0);
        assert_eq!(p.clip(c).unwrap().end, 60.0);
        p.set_end(c, 30.0);
        assert!(p.slide(c, 55.0));
        let k = p.clip(c).unwrap();
        assert_eq!((k.start, k.end), (40.0, 60.0));
    }

    #[test]
    fn split_and_clip_at() {
        let (mut p, s) = project();
        let c = p.add_clip(s, 10.0, 20.0).unwrap();
        p.clip_mut(c).unwrap().speed = 2.0;
        let d = p.split(c, 14.0).unwrap();
        assert_eq!(p.clip(c).unwrap().end, 14.0);
        assert_eq!((p.clip(d).unwrap().start, p.clip(d).unwrap().end, p.clip(d).unwrap().speed), (14.0, 20.0, 2.0));
        assert!(p.split(c, 10.0).is_none());
        assert_eq!(p.clip_at(s, 15.0).unwrap().id, d);
        assert!(p.clip_at(s, 25.0).is_none());
        assert!((p.total_len() - 5.0).abs() < 1e-9);
    }

    #[test]
    fn removing_a_source_removes_its_clips() {
        let (mut p, s) = project();
        p.add_clip(s, 1.0, 2.0);
        p.remove_source(s);
        assert!(p.clips.is_empty() && p.sources.is_empty());
    }

    #[test]
    fn json_round_trip() {
        let (mut p, s) = project();
        let c = p.add_clip(s, 1.0, 2.5).unwrap();
        p.clip_mut(c).unwrap().filters.crop = Some(Crop::centred(1920, 1080, 1.0, 1.0));
        p.clip_mut(c).unwrap().label = "Hello".into();
        p.merge = Merge::Sequence;
        let q = Project::from_json(&p.to_json()).unwrap();
        assert_eq!(p, q);
        assert!(Project::from_json("{\"schema\": 99}").is_err());
        assert!(Project::from_json("nope").is_err());
        // Old or hand-written files: missing fields get defaults, orphan clips go.
        let q = Project::from_json(r#"{"clips":[{"id":7,"source":3,"start":1,"end":2}]}"#).unwrap();
        assert!(q.clips.is_empty() && q.next_id >= 1);
    }

    #[test]
    fn markers_and_scene_splits() {
        let (mut p, s) = project();
        assert!(p.toggle_marker(s, 12.0, 0.1));
        assert!(p.toggle_marker(s, 4.0, 0.1));
        assert_eq!(p.source(s).unwrap().markers, vec![4.0, 12.0]);
        assert!(!p.toggle_marker(s, 12.05, 0.1));
        assert_eq!(p.source(s).unwrap().markers, vec![4.0]);
        let c = p.add_clip(s, 10.0, 30.0).unwrap();
        let pieces = p.split_at_all(c, &[25.0, 5.0, 15.0, 15.01, 40.0]);
        assert_eq!(pieces.len(), 3);
        let ends: Vec<(f64, f64)> = pieces.iter().map(|i| (p.clip(*i).unwrap().start, p.clip(*i).unwrap().end)).collect();
        assert_eq!(ends, vec![(10.0, 15.0), (15.0, 25.0), (25.0, 30.0)]);
        let (mut p, s) = project();
        let made = p.clips_between(s, &[20.0, 20.5, 45.0, 99.0], 1.0);
        let ends: Vec<(f64, f64)> = made.iter().map(|i| (p.clip(*i).unwrap().start, p.clip(*i).unwrap().end)).collect();
        assert_eq!(ends, vec![(0.0, 20.0), (20.5, 45.0), (45.0, 60.0)]);
        // Markers survive a save.
        p.toggle_marker(s, 3.0, 0.1);
        p.source_mut(s).unwrap().scenes = vec![20.0];
        assert_eq!(Project::from_json(&p.to_json()).unwrap(), p);
    }

    /// The view (open source, clip, picks, scroll) rides with the project; an empty one is
    /// not written, and projects from before it read as empty.
    #[test]
    fn the_view_is_saved_with_the_project() {
        let mut p = Project::default();
        let a = p.add_source(PathBuf::from("/nowhere/a.mp4"));
        assert!(!p.to_json().contains("\"view\""));
        p.view = View { shown: Some(a), clip: None, picked: vec![a], scroll: 108.0, overview: true };
        let back = Project::from_json(&p.to_json()).unwrap();
        assert_eq!(back.view, p.view);
        let old = p.to_json().replace("\"view\"", "\"unused\"");
        assert!(Project::from_json(&old).unwrap().view.is_empty());
    }

    #[test]
    fn autosave_recovery() {
        let dir = std::env::temp_dir().join(format!("hasami-recover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(recover_autosave(&dir), Recovered::None);
        let (p, _) = project();
        p.save(&dir.join("current.hasami")).unwrap();
        assert_eq!(recover_autosave(&dir), Recovered::Current(p.clone()));
        assert!(dir.join("previous.hasami").exists());
        // A torn write: the session before it comes back, the bad file is kept aside.
        std::fs::write(dir.join("current.hasami"), "{\"sources\": [").unwrap();
        assert!(matches!(recover_autosave(&dir), Recovered::Previous(q, _) if q == p));
        assert!(dir.join("damaged.hasami").exists() && !dir.join("current.hasami").exists());
        std::fs::write(dir.join("current.hasami"), "junk").unwrap();
        std::fs::write(dir.join("previous.hasami"), "junk").unwrap();
        assert!(matches!(recover_autosave(&dir), Recovered::Broken(_)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn crop_maths() {
        let c = Crop::centred(1920, 1080, 1.0, 1.0);
        assert!((c.w - 0.5625).abs() < 1e-9 && c.h == 1.0 && (c.x - 0.21875).abs() < 1e-9);
        let c = Crop::centred(1080, 1920, 16.0, 9.0);
        assert!(c.w == 1.0 && c.h < 0.32);
        assert!(Crop::FULL.is_full());
        let k = Crop { x: 0.9, y: -1.0, w: 0.5, h: 2.0 }.clamped();
        assert_eq!((k.x, k.y, k.w, k.h), (0.5, 0.0, 0.5, 1.0));
    }

    #[test]
    fn crop_dragging() {
        let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
        let c = Crop { x: 0.2, y: 0.2, w: 0.4, h: 0.4 };
        // Free: only the held edges move, and they stop at the frame and at each other.
        let d = c.dragged(1, 1, 0.1, 0.2, None);
        assert!(near(d.x, 0.2) && near(d.y, 0.2) && near(d.w, 0.5) && near(d.h, 0.6));
        let d = c.dragged(-1, 0, -0.5, 9.0, None);
        assert!(near(d.x, 0.0) && near(d.w, 0.6) && near(d.h, 0.4) && near(d.y, 0.2));
        let d = c.dragged(-1, -1, 5.0, 5.0, None);
        assert!(near(d.w, 0.05) && near(d.h, 0.05) && near(d.x + d.w, 0.6) && near(d.y + d.h, 0.6));
        // Locked shape (ratio 1 in frame fractions): the corner drag keeps it and the
        // opposite corner stays.
        let d = c.dragged(1, 1, 0.2, 0.0, Some(1.0));
        assert!(near(d.w, 0.6) && near(d.h, 0.6) && near(d.x, 0.2) && near(d.y, 0.2));
        // It can't grow past the frame: both dimensions stop together.
        let d = c.dragged(1, 1, 5.0, 0.0, Some(1.0));
        assert!(near(d.w, 0.8) && near(d.h, 0.8));
        // An edge handle grows around the centre of the other axis.
        let d = c.dragged(0, 1, 0.0, 0.2, Some(1.0));
        assert!(near(d.h, 0.6) && near(d.w, 0.6) && near(d.x, 0.1) && near(d.y, 0.2));
        let d = c.dragged(-1, -1, -0.1, 0.0, Some(2.0));
        assert!(near(d.w, 0.5) && near(d.h, 0.25) && near(d.x + d.w, 0.6) && near(d.y + d.h, 0.6), "{d:?}");
        // Moving keeps the size and stays inside.
        let m = c.moved(0.9, -0.9);
        assert!(near(m.x, 0.6) && near(m.y, 0.0) && near(m.w, 0.4));
    }

    #[test]
    fn orientation_maths() {
        let near = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9;
        let mut f = Filters::default();
        // A quarter turn clockwise: the top-left corner goes to the top-right.
        f.turn(true);
        assert_eq!(f.rotate, 90);
        assert!(near(f.to_view(0.0, 0.0), (1.0, 0.0)) && near(f.to_view(1.0, 0.0), (1.0, 1.0)));
        assert!(f.swaps_axes());
        f.turn(false);
        f.turn(false);
        assert_eq!(f.rotate, 270);
        assert!(near(f.to_view(0.0, 0.0), (0.0, 1.0)));
        // Every orientation round-trips points and crops.
        for rot in [0, 90, 180, 270] {
            for (h, v) in [(false, false), (true, false), (false, true)] {
                let f = Filters { rotate: rot, hflip: h, vflip: v, ..Default::default() };
                for p in [(0.1, 0.7), (0.9, 0.2), (0.0, 1.0)] {
                    let q = f.to_view(p.0, p.1);
                    assert!(near(f.from_view(q.0, q.1), p), "{rot} {h} {v}");
                }
                let c = Crop { x: 0.1, y: 0.2, w: 0.3, h: 0.5 };
                let back = f.crop_from_view(f.crop_to_view(c));
                assert!(near((back.x, back.y), (c.x, c.y)) && near((back.w, back.h), (c.w, c.h)));
                let view = f.crop_to_view(c);
                let (vw, vh) = if f.swaps_axes() { (c.h, c.w) } else { (c.w, c.h) };
                assert!(near((view.w, view.h), (vw, vh)));
            }
        }
        // Turning what is shown with a mirror on: the picture still turns the way asked. The
        // source's top-left shows top-right (mirrored); a clockwise turn of the picture takes
        // the shown top-right corner to the bottom-right.
        let mut m = Filters { hflip: true, ..Default::default() };
        assert!(near(m.to_view(0.0, 0.0), (1.0, 0.0)));
        m.turn(true);
        assert!(near(m.to_view(0.0, 0.0), (1.0, 1.0)), "{:?}", m.to_view(0.0, 0.0));
        assert_eq!(m.rotate, 270);
        // Both mirrors are a half turn.
        let mut b = Filters::default();
        b.flip(true);
        b.flip(false);
        assert_eq!((b.rotate, b.hflip, b.vflip), (180, false, false));
        assert_eq!(b.orientation_label(), "180°");
        assert_eq!(Filters::default().orientation_label(), "Not turned");
        assert_eq!(Filters { rotate: 90, hflip: true, ..Default::default() }.orientation_label(), "90° · mirrored");
    }

    #[test]
    fn output_sizes() {
        assert_eq!(Resolution::Short(720).apply(1920, 1080, false), (1280, 720));
        // 720p of a vertical video is 720 wide.
        assert_eq!(Resolution::Short(720).apply(1080, 1920, false), (720, 1280));
        // Never up unless asked.
        assert_eq!(Resolution::Short(1080).apply(1280, 720, false), (1280, 720));
        assert_eq!(Resolution::Short(1080).apply(1280, 720, true), (1920, 1080));
        // Keep the shape, even numbers.
        assert_eq!(Resolution::Width(500).apply(853, 481, false), (500, 282));
        assert_eq!(Resolution::Height(301).apply(1920, 1080, false), (536, 302));
        assert_eq!(Resolution::Source.apply(853, 481, false), (854, 482));
        assert_eq!(Resolution::parse("1280w"), Some(Resolution::Width(1280)));
        assert_eq!(Resolution::parse(" 1280 x"), Some(Resolution::Width(1280)));
        assert_eq!(Resolution::parse("x720"), Some(Resolution::Height(720)));
        assert_eq!(Resolution::parse("720H"), Some(Resolution::Height(720)));
        assert_eq!(Resolution::parse("900p"), Some(Resolution::Short(900)));
        assert_eq!(Resolution::parse("640"), Some(Resolution::Height(640)));
        assert_eq!(Resolution::parse("0"), None);
        assert_eq!(Resolution::parse("big"), None);
        assert_eq!(Resolution::Short(720).label(), "720p");
        // Saved as data, and old projects' long-side caps come back as sizes.
        let (mut p, s) = project();
        let c = p.add_clip(s, 1.0, 2.0).unwrap();
        p.clip_mut(c).unwrap().filters.size = Some(Resolution::Width(1000));
        p.resolution = Resolution::Short(540);
        assert_eq!(Project::from_json(&p.to_json()).unwrap(), p);
        let old = r#"{"sources":[{"id":1,"path":"/a.mp4"}],"clips":[{"id":2,"source":1,"start":0,"end":1,"filters":{"max_dim":1280}},{"id":3,"source":1,"start":0,"end":1}]}"#;
        let q = Project::from_json(old).unwrap();
        assert_eq!(q.clips[0].filters.size, Some(Resolution::Short(720)));
        assert_eq!(q.clips[1].filters.size, None);
        assert_eq!(q.resolution, Resolution::Auto);
    }

    #[test]
    fn a_clip_preset_is_saved_and_old_ids_find_their_target() {
        let (mut p, s) = project();
        let c = p.add_clip(s, 1.0, 2.0).unwrap();
        // None (the export's default) is not written at all: older Hasami reads it as before.
        assert!(!p.to_json().contains("\"target\": null"));
        p.clip_mut(c).unwrap().target = Some("discord-free".into());
        let back = Project::from_json(&p.to_json()).unwrap();
        assert_eq!(back, p);
        assert_eq!(back.clips[0].target.as_deref(), Some("discord-free"));
        let old = r#"{"sources":[{"id":1,"path":"/a.mp4"}],"clips":[{"id":2,"source":1,"start":0,"end":1,"target":"4chan-bant"},{"id":3,"source":1,"start":0,"end":1}]}"#;
        let q = Project::from_json(old).unwrap();
        assert_eq!(q.clips[0].target.as_deref(), Some("4chan-b"));
        assert_eq!(q.clips[1].target, None);
    }

    #[test]
    fn many_sources_keep_one_export_order() {
        let (mut p, a) = project();
        let b = p.add_source(PathBuf::from("/tmp/b.mkv"));
        let c = p.add_source(PathBuf::from("/tmp/c.webm"));
        for id in [b, c] {
            p.source_mut(id).unwrap().info = Some(MediaInfo { duration: 30.0, fps: 25.0, width: 720, height: 1280, ..Default::default() });
        }
        // Clips land grouped by the library's order, whatever order they are made in.
        let c1 = p.add_clip(c, 1.0, 2.0).unwrap();
        let a1 = p.add_clip(a, 5.0, 6.0).unwrap();
        let b1 = p.add_clip(b, 3.0, 4.0).unwrap();
        let a0 = p.add_clip(a, 1.0, 2.0).unwrap();
        let order = |p: &Project| p.clips.iter().map(|c| c.id).collect::<Vec<_>>();
        assert_eq!(order(&p), vec![a0, a1, b1, c1]);
        assert_eq!(p.sources_with_clips(), vec![a, b, c]);
        // Moving a source moves its clips.
        assert!(p.move_source(c, true));
        assert_eq!(order(&p), vec![a0, a1, c1, b1]);
        assert!(p.move_source(c, true));
        assert!(!p.move_source(c, true));
        assert_eq!(order(&p), vec![c1, a0, a1, b1]);
        assert!(!p.move_source(b, false));
        // Relinking keeps the clips; a path already in use is refused.
        assert!(!p.relink(b, PathBuf::from("/tmp/a.mp4")));
        assert!(p.relink(b, PathBuf::from("/new/b.mkv")));
        assert_eq!(p.source(b).unwrap().path, PathBuf::from("/new/b.mkv"));
        assert!(p.source(b).unwrap().info.is_none());
        assert_eq!(p.clips_of(b).len(), 1);
        // Save and load keep every source, clip and the order.
        let q = Project::from_json(&p.to_json()).unwrap();
        assert_eq!(q, p);
        p.remove_source(a);
        assert_eq!(order(&p), vec![c1, b1]);
    }

    #[test]
    fn time_parsing() {
        assert_eq!(parse_time("nan", 0.0), None);
        assert_eq!(parse_time("inf", 0.0), None);
        assert_eq!(parse_time("1:NaN", 0.0), None);
        assert_eq!(parse_time("+infinity", 3.0), None);
        assert_eq!(parse_time("83.4", 0.0), Some(83.4));
        assert_eq!(parse_time("1:23.5", 0.0), Some(83.5));
        assert_eq!(parse_time("1:02:03", 0.0), Some(3723.0));
        assert_eq!(parse_time("8.40 s", 0.0), Some(8.4));
        assert_eq!(parse_time("+2", 10.0), Some(12.0));
        assert_eq!(parse_time("-0.5s", 10.0), Some(9.5));
        assert_eq!(parse_time("-50", 10.0), Some(0.0));
        assert_eq!(parse_time("1,5", 0.0), Some(1.5));
        assert_eq!(parse_time("abc", 0.0), None);
        assert_eq!(parse_time("", 0.0), None);
    }
}
