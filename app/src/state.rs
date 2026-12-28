//! The window's state: the project, what is selected, the preview player, the timeline's
//! window, and the actions the keys and controls run.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use hasami_core::project::{self, Clip, Project, Source};
use hasami_core::settings::OnStart;
use hasami_core::undo::History;
use hasami_media::player::frame_seek_time;
use hasami_media::thumbs::Strip;
use hasami_media::{Player, PlayerEvent, Seek};
use rune::{AppHandle, NativeSurface, Pixels, TextEdit, Tx};

use crate::preview::Live2;

pub mod cut;
pub mod workspace;

/// After the pointer rests this long while scrubbing, the preview lands on the exact frame.
pub const SCRUB_REST: Duration = Duration::from_millis(120);
/// Headless only: how long a scripted seek may wait for its frame.
const HEADLESS_WAIT: Duration = Duration::from_secs(20);
/// Handles snap to edges within this many points.
pub const SNAP_PX: f64 = 8.0;

/// How seeks behave while the timeline is dragged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrubMode {
    /// Exact frames all the way (mpv drops seeks it can't keep up with).
    Exact,
    /// Keyframes while moving, the exact frame on rest and on release.
    Keyframes,
}

pub struct Scrub {
    pub t: f64,
    pub was_paused: bool,
    pub moved: Instant,
    pub exact_sent: bool,
}

/// The external tools found at start.
#[derive(Clone, Debug, Default)]
pub struct ToolPaths {
    pub ffmpeg: Option<PathBuf>,
    pub ffprobe: Option<PathBuf>,
    pub ytdlp: Option<PathBuf>,
    pub gifski: Option<PathBuf>,
}

impl ToolPaths {
    /// The tools on `PATH`, unless the settings name another ffmpeg or yt-dlp (a setting that
    /// points at nothing is ignored, so a stale path never breaks the app).
    pub fn find(settings: &hasami_core::settings::Settings) -> ToolPaths {
        use hasami_core::tools::which;
        let exe = |p: &PathBuf, name: &str| {
            let p = if p.is_dir() { p.join(name) } else { p.clone() };
            p.is_file().then_some(p)
        };
        let ffmpeg = settings.ffmpeg_path.as_ref().and_then(|p| exe(p, "ffmpeg"));
        // ffprobe lives next to a custom ffmpeg.
        let ffprobe = ffmpeg.as_ref().and_then(|f| f.parent()).map(|d| d.join("ffprobe")).filter(|p| p.is_file());
        ToolPaths {
            ffmpeg: ffmpeg.or_else(|| which("ffmpeg")),
            ffprobe: ffprobe.or_else(|| which("ffprobe")),
            ytdlp: settings.ytdlp_path.as_ref().and_then(|p| exe(p, "yt-dlp")).or_else(|| which("yt-dlp")),
            gifski: which("gifski"),
        }
    }
}

/// Headless runs and unit tests never read or write the user's own files (settings, recents,
/// the autosave).
pub fn no_user_files() -> bool {
    rune::is_headless() || cfg!(test)
}

/// The video and audio extensions a dropped folder is searched for.
pub const MEDIA_EXT: [&str; 21] = ["mp4", "mkv", "webm", "mov", "avi", "m4v", "ts", "flv", "gif", "wmv", "mpg", "mpeg", "ogv", "mp3", "m4a", "opus", "ogg", "flac", "wav", "m2ts", "3gp"];

fn is_media(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| MEDIA_EXT.contains(&e.to_ascii_lowercase().as_str()))
}

/// At most this many files from one folder.
pub const FOLDER_LIMIT: usize = 500;

/// What a drop or a pick really holds: files as they are, the media files of folders (one
/// level, sorted; with `deep` the videos of their sub-folders too), nothing that doesn't
/// exist. The second value counts what was left out.
pub fn usable_paths(paths: &[PathBuf], deep: bool) -> (Vec<PathBuf>, usize) {
    let mut out = Vec::new();
    let mut skipped = 0;
    for p in paths {
        if p.is_dir() {
            let mut inside: Vec<PathBuf> = if deep {
                hasami_core::batch::scan(std::slice::from_ref(p), true).files
            } else {
                std::fs::read_dir(p).map(|d| d.flatten().map(|e| e.path()).filter(|f| f.is_file() && is_media(f)).collect()).unwrap_or_default()
            };
            inside.sort();
            if inside.is_empty() {
                skipped += 1;
            }
            out.extend(inside.into_iter().take(FOLDER_LIMIT));
        } else if p.is_file() {
            out.push(p.clone());
        } else {
            skipped += 1;
        }
    }
    (out, skipped)
}

/// What the timeline and the rail show for one source besides the model.
#[derive(Default)]
pub struct SourceMedia {
    pub strip: Option<Strip>,
    pub thumbs: Vec<Option<Pixels>>,
    /// Peaks, 0–255, `thumbs::WAVE_RATE` per second.
    pub wave: Arc<Vec<u8>>,
    /// Where `wave` is filled in so far, in seconds (it comes in pieces, the part in view
    /// first); empty bars are not drawn elsewhere.
    pub wave_known: Vec<(f64, f64)>,
    /// The waveform is complete (or there is none to wait for).
    pub wave_done: bool,
    /// Making the full work's thumbnails and waveform.
    pub busy: bool,
    /// The Library card's picture (the light work's), when it has landed.
    pub poster: Option<Pixels>,
    /// The light work (probe and poster) for the Library card.
    pub light: crate::work::Light,
    /// The full work (strip and waveform) was started.
    pub full: bool,
    pub error: Option<String>,
    /// A scene scan in progress.
    pub scan: Option<crate::analysis::Scan>,
    /// The last scene scan: its cuts and how busy each moment was (not saved).
    pub scene_scan: Option<hasami_core::analyse::SceneScan>,
    /// Soft edges found by "Clip this scene" (pauses, camera moves) and where (not saved).
    pub soft: hasami_core::sceneclip::SoftCache,
    /// Loud sections suggested by the analysis (not saved): `(start, end)`, loudest first.
    pub loud: Vec<(f64, f64)>,
    /// The black bars found in this source (not saved).
    pub bars: Option<hasami_core::analyse::Bars>,
    /// A black bar search in progress.
    pub bar_scan: Option<crate::analysis::BarScan>,
    /// Pictures made for the zoom when the strip is too sparse.
    pub detail: crate::detail::Detail,
    /// Dropping this stops the source's worker.
    #[allow(dead_code)]
    pub alive: crate::work::Alive,
}

impl SourceMedia {
    /// A piece of the waveform landed: `peaks` from peak number `start`, of `total` in all.
    pub fn wave_add(&mut self, total: usize, start: usize, peaks: &[u8]) {
        let w = Arc::make_mut(&mut self.wave);
        let need = total.max(start + peaks.len());
        if w.len() < need {
            w.resize(need, 0);
        }
        w[start..start + peaks.len()].copy_from_slice(peaks);
        let rate = hasami_media::thumbs::WAVE_RATE;
        hasami_core::sceneclip::add_range(&mut self.wave_known, (start as f64 / rate, (start + peaks.len()) as f64 / rate));
    }

    /// The waveform has peaks at `t`.
    pub fn wave_has(&self, t: f64) -> bool {
        self.wave_known.iter().any(|(a, b)| t >= *a - 1e-6 && t <= *b + 1e-6)
    }

    /// The thumbnail nearest to `t`. A long strip fills in coarse first (every 8th), so while
    /// one is missing its nearest neighbour that has landed stands in.
    pub fn thumb_at(&self, t: f64) -> Option<&Pixels> {
        let i = self.strip.as_ref()?.index_at(t);
        (0..=8).flat_map(|d| [i.checked_sub(d), Some(i + d)]).flatten().find_map(|k| self.thumbs.get(k)?.as_ref())
    }

    /// The picture for the source's card: its poster, else a strip picture a little way in,
    /// past any black first frame.
    pub fn picture(&self, duration: f64) -> Option<&Pixels> {
        self.poster.as_ref().or_else(|| self.thumb_at(duration * 0.12)).or_else(|| self.thumbs.iter().flatten().next())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grab {
    Start,
    End,
    Body,
}

/// A clip handle or body being dragged.
pub struct ClipDrag {
    pub clip: u64,
    pub grab: Grab,
    pub start0: f64,
    pub end0: f64,
    /// The edge is held by a magnet at this time, and what the magnet is ("Playhead").
    pub snapped: Option<(f64, &'static str)>,
    /// Where the playhead was when the drag began: a magnet (the playhead itself follows the
    /// edge while dragging).
    pub playhead0: f64,
    was_paused: bool,
    /// Every selected clip with its in and out when a body drag began on one of several: they
    /// all move together (empty for a handle or a single clip).
    pub group: Vec<(u64, f64, f64)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sheet {
    None,
    Export,
    Palette,
    Keys,
    Settings,
    /// A question about the export just asked for (`State::x.question`).
    Ask,
    /// "Convert whole…": the picked sources, whole, to a target (the batch queue's choices).
    Convert,
    /// The batch queue: progress, cancel, retry, reveal (the top bar's pill opens it).
    Queue,
    /// The messages shown so far, newest first (the status bar's bell opens it).
    Messages,
}

/// The stacked (compact) layout's pane under the timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    /// The Sources list (links, sources, clips).
    Sources,
    /// The inspector: the selected clip, or the open source's facts.
    Clip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastKind {
    /// A fact or a hint (blue).
    Info,
    /// Something worked (green).
    Ok,
    /// It worked, but look (amber): a partial result, a fallback, a limit.
    Warn,
    /// It didn't work (red, stays longest).
    Error,
}

/// How many toasts are kept.
const TOASTS: usize = 4;

/// How many are drawn at once; the rest wait in Messages (the stack says how many).
pub const TOASTS_SHOWN: usize = 2;

/// How many past messages the list keeps.
const HISTORY: usize = 40;

/// A message that was shown (a toast), kept in the list the status bar opens.
#[derive(Clone, Debug)]
pub struct Message {
    pub kind: ToastKind,
    pub title: String,
    pub detail: String,
    pub at: Instant,
    /// How many times the same message came in a row.
    pub count: u32,
    /// A file the message is about: its row offers Show file.
    pub file: Option<PathBuf>,
}

/// How long a passing toast stays, by kind and length: a hint 5–12 s, a warning 10–18 s, an error
/// 15–30 s (what went wrong is worth reading twice). It is always in Messages afterwards.
pub fn toast_secs(kind: ToastKind, title: &str, detail: &str) -> u64 {
    let chars = (title.chars().count() + detail.chars().count()) as f64;
    let base = (4.0 + chars * 0.05).clamp(5.0, 12.0);
    match kind {
        ToastKind::Info | ToastKind::Ok => base,
        ToastKind::Warn => (base * 1.5).clamp(10.0, 18.0),
        ToastKind::Error => (base * 2.0).clamp(15.0, 30.0),
    }
    .round() as u64
}

pub struct Toast {
    pub id: u64,
    pub kind: ToastKind,
    pub title: String,
    pub detail: String,
    /// A finished file: the toast offers Reveal, Copy and Open.
    pub file: Option<PathBuf>,
    /// Several finished files: the toast lists them, with one Open folder.
    pub files: Vec<PathBuf>,
    /// The listed files can be copied too (a clip export, not a batch).
    pub copy_files: bool,
    /// New clips: the toast offers Show (select them, bring them into view).
    pub show: Vec<u64>,
    /// An edit that Undo takes back: the toast offers Undo while the history is still at this
    /// revision (a later edit would make Undo take back something else).
    pub undo: Option<u64>,
    /// A saved file: the toast offers Show file.
    pub reveal: Option<PathBuf>,
    /// The same message again while it was up: shown as ×2, the timer starts over.
    pub count: u32,
    pub until: Option<Instant>,
    /// False until the first poll after it was added: it then enters in an animated commit.
    pub shown: bool,
}

/// The inspector's text fields (they mirror the selected clip between edits).
pub struct Fields {
    pub start: TextEdit,
    pub end: TextEdit,
    pub len: TextEdit,
    pub label: TextEdit,
    /// The clip's custom output size (`1280w`, `720h`).
    pub size: TextEdit,
    /// The Export sheet's size limit ("8 MB").
    pub limit: TextEdit,
    /// The clip the fields were last filled from, and its values.
    shown: Option<(u64, f64, f64, String)>,
    /// The selected clip's soundtrack: where it starts in the file, and its delay.
    pub st_offset: TextEdit,
    pub st_delay: TextEdit,
    /// The soundtrack the two were filled from: (clip, offset, delay).
    st_shown: Option<(u64, f64, f64)>,
}

/// The last session, waiting on the first screen: Resume, or Start fresh.
pub struct Resume {
    pub doc: Project,
    /// When it was last saved.
    pub saved: Option<std::time::SystemTime>,
    /// The last autosave was damaged: this is the one before it.
    older: bool,
    /// The autosave folder it came from.
    dir: PathBuf,
}

pub struct State {
    /// Set while the first screen offers the last session. Nothing is autosaved over it.
    pub resume: Option<Resume>,
    pub surface: NativeSurface,
    pub live: Arc<Live2>,
    pub player: Option<Player>,
    pub handle: Option<AppHandle<State>>,
    pub tools: ToolPaths,

    // ── The project ──
    pub doc: Project,
    pub history: History,
    /// Clips removed with Ctrl+W or Delete, newest last, for Ctrl+Shift+T: each entry is the
    /// clips of one removal with the place they had in the project's list.
    pub closed: Vec<Vec<(usize, Clip)>>,
    pub project_path: Option<PathBuf>,
    /// Edited since the last save to `project_path`.
    pub dirty: bool,
    autosave: Option<mpsc::Sender<String>>,
    pub media: HashMap<u64, SourceMedia>,
    /// The source in the preview and the timeline.
    pub cur: Option<u64>,
    /// The selected clip.
    pub sel: Option<u64>,
    /// `I` was pressed with no clip to edit: the in point waits for `O`.
    pub pending_in: Option<f64>,
    /// Where each source was left.
    pos: HashMap<u64, f64>,

    // ── The preview ──
    pub paused: bool,
    pub eof: bool,
    pub speed: f64,
    pub backward: bool,
    pub duration: f64,
    pub fps: f64,
    pub video: Option<(u32, u32)>,
    pub loading: bool,
    pub scrub: Option<Scrub>,
    pub scrub_mode: ScrubMode,
    pub error: Option<String>,
    /// libmpv couldn't be loaded: the preview can't work at all.
    pub no_libmpv: Option<String>,
    pub muted: bool,
    pub info: bool,
    /// The timeline's Find menu (scene cuts, centres, loud sections, black bars) is open.
    pub find_menu: bool,
    /// The inspector's crop shapes are shown (the Crop line is open).
    pub crop_menu: bool,
    /// The first-run tip the last view drew (its id), so Got it and Esc know what they close.
    pub tip_drawn: std::cell::Cell<Option<&'static str>>,

    // ── The timeline ──
    /// The visible window, seconds.
    pub view: (f64, f64),
    pub snap: bool,
    pub loop_clip: bool,
    pub drag: Option<ClipDrag>,
    /// Where the window is gliding to (smooth zoom and scroll), and the poll time of the last
    /// step.
    pub view_goal: Option<(f64, f64)>,
    pub view_step_at: Option<f64>,
    /// What the arrow keys nudge: the selected clip's in or out handle, or the whole clip
    /// (`Body`). Set by pressing a handle or a clip; `None` = the arrows step frames.
    pub armed: Option<Grab>,
    /// More selected clips besides `sel` (Ctrl / Shift click, rubber band).
    pub also: Vec<u64>,
    /// A rubber band being dragged on the timeline: from, to (seconds).
    pub band: Option<(f64, f64)>,
    /// The time under the pointer on the timeline (the hover card's picture), when shown.
    pub hover: Option<f64>,
    /// When the last arrow nudge landed: nudges in a quick run are one undo step.
    pub nudged_at: Option<Instant>,

    // ── Chrome ──
    /// The Library overview (a grid of every source) is open over the workspace. It also
    /// shows, without this, while no source is open (`State::shows_overview`).
    pub overview: bool,
    /// The stacked layout's pane under the timeline.
    pub pane: Pane,
    /// The window is under `ui::COLUMN_AUTO_W` and the user opened the folded column anyway.
    pub column_peek: bool,
    /// The window's width at the last view (the keys need it to toggle the column).
    pub root_w: std::cell::Cell<f32>,
    /// The Sources column's scroll (set by the list itself, read when the session is saved).
    pub column_scroll: std::rc::Rc<std::cell::Cell<f32>>,
    /// A scroll to put the Sources column back to (a restored session), applied by the poll.
    pub scroll_goal: Option<f32>,
    pub sheet: Sheet,
    pub drop_hover: bool,
    /// The window is the active one. When it isn't, finished exports also notify the desktop.
    pub focused: bool,
    pub toasts: Vec<Toast>,
    /// Every message shown, oldest first (the list behind the status bar's bell).
    pub messages: Vec<Message>,
    /// Messages shown since the list was last opened.
    pub unread: usize,
    next_toast: u64,
    pub fields: Fields,
    pub url: TextEdit,
    /// The Export sheet's custom output size.
    pub size_edit: TextEdit,
    /// The Settings sheet's fields.
    pub set: crate::ui::settings::Fields,
    pub palette: TextEdit,
    pub palette_sel: usize,
    pub x: crate::export::Exports,
    pub dl: crate::download::Downloads,
    /// Convert whole: the sheet's choices and files, and the queue.
    pub batch: crate::batch::Batch,
    /// The Library's light work (probes and posters of the rows it shows).
    pub light: crate::work::LightQueue,
    /// The grid editor's selection and drag.
    pub grid_ed: crate::ui::grid_editor::Ed,
    /// The Panorama page, while it shows.
    pub pano: Option<Box<crate::panorama::Pano>>,
    /// The sequence timeline: open or not, selection, drags, view, soundtrack, preview.
    pub seq: crate::ui::sequence::Ed,

    /// The crop is being adjusted on the preview: the whole frame shows, with handles.
    pub crop_edit: bool,
    /// The shape the crop handles keep (width / height in pixels); `None` = free.
    pub crop_aspect: Option<f64>,
    /// The crop when the current handle drag began.
    crop_drag: Option<project::Crop>,
    /// App pictures (the icon), decoded once the window's waker exists.
    pub images: Option<rune::ImageCache>,
    pub app_icon: Option<rune::Image>,
    /// `--safe`: nothing restored, software decoding.
    pub safe: bool,
    /// Recently opened projects and videos, for the empty screen.
    pub recent: Vec<PathBuf>,
    /// Sources picked in the rail besides the shown one (Ctrl / Shift click, a drag across
    /// the cards). Empty = just the current source.
    pub picked: Vec<u64>,
    /// A drag across the source cards: the card it started on.
    pub pick_drag: Option<u64>,
    /// The Library's Select mode: cards show checkboxes and a click picks (no Ctrl needed).
    pub select_mode: bool,

    /// A look-pass mockup screen (headless scenes only).
    pub mock: Option<Box<crate::mock::Mock>>,
    /// The cutting speed-ups' state (`state/cut.rs`).
    pub cut: cut::CutUi,
    /// The export review (`review.rs`): open, ticks, picked rows, grouping, the preset menu.
    pub rv: crate::review::Review,
    /// Sources whose clips the Sources column shows besides the open one's (their chevron).
    pub unfolded: Vec<u64>,
    /// The update notice and its switch (`update.rs`).
    pub upd: crate::update::Upd,
}

impl State {
    pub fn new(surface: NativeSurface, live: Arc<Live2>) -> State {
        let scrub_mode = match std::env::var("HASAMI_SCRUB").as_deref() {
            Ok("keyframes") => ScrubMode::Keyframes,
            _ => ScrubMode::Exact,
        };
        let mut s = State {
            resume: None,
            surface,
            live,
            player: None,
            handle: None,
            tools: ToolPaths::default(),
            doc: Project::default(),
            history: History::default(),
            closed: Vec::new(),
            project_path: None,
            dirty: false,
            autosave: None,
            media: HashMap::new(),
            cur: None,
            sel: None,
            pending_in: None,
            pos: HashMap::new(),
            paused: true,
            eof: false,
            speed: 1.0,
            backward: false,
            duration: 0.0,
            fps: 0.0,
            video: None,
            loading: false,
            scrub: None,
            scrub_mode,
            error: None,
            no_libmpv: None,
            muted: false,
            info: std::env::var_os("HASAMI_STATS").is_some_and(|v| !v.is_empty()),
            find_menu: false,
            crop_menu: false,
            tip_drawn: std::cell::Cell::new(None),
            view: (0.0, 0.0),
            snap: true,
            loop_clip: true,
            drag: None,
            view_goal: None,
            view_step_at: None,
            armed: None,
            also: Vec::new(),
            band: None,
            hover: None,
            nudged_at: None,
            overview: false,
            pane: Pane::Clip,
            column_peek: false,
            root_w: std::cell::Cell::new(1360.0),
            column_scroll: Default::default(),
            scroll_goal: None,
            sheet: Sheet::None,
            drop_hover: false,
            focused: true,
            toasts: Vec::new(),
            messages: Vec::new(),
            unread: 0,
            next_toast: 1,
            fields: Fields { start: TextEdit::new(""), end: TextEdit::new(""), len: TextEdit::new(""), label: TextEdit::new(""), size: TextEdit::new(""), limit: TextEdit::new(""), shown: None, st_offset: TextEdit::new(""), st_delay: TextEdit::new(""), st_shown: None },
            size_edit: TextEdit::new(""),
            url: TextEdit::new(""),
            set: Default::default(),
            palette: TextEdit::new(""),
            palette_sel: 0,
            x: crate::export::Exports::new(),
            dl: crate::download::Downloads::default(),
            crop_edit: false,
            crop_aspect: None,
            crop_drag: None,
            images: None,
            app_icon: None,
            safe: false,
            recent: if no_user_files() { Vec::new() } else { hasami_core::recent::load() },
            batch: crate::batch::Batch::new(&hasami_core::settings::Settings::default()),
            light: Default::default(),
            grid_ed: Default::default(),
            pano: None,
            seq: Default::default(),
            picked: Vec::new(),
            pick_drag: None,
            select_mode: false,
            mock: None,
            cut: cut::CutUi::default(),
            rv: Default::default(),
            unfolded: Vec::new(),
            upd: Default::default(),
        };
        s.tools = ToolPaths::find(&s.x.settings);
        s.show_clip_length();
        s.batch = crate::batch::Batch::new(&s.x.settings);
        if let Some(t) = s.x.settings.default_target.clone() {
            // An id from before a rename finds its new target (and its format).
            let (id, format) = hasami_core::targets::canonical(&t);
            s.x.pick_target(id);
            if s.x.targets.iter().any(|x| x.id == id) {
                s.doc.target = id.to_string();
                s.doc.format = format.map(String::from);
            }
        }
        s
    }

    // ── Lookups ─────────────────────────────────────────────────────────────────────────

    pub fn cur_source(&self) -> Option<&Source> {
        self.doc.source(self.cur?)
    }

    pub fn sel_clip(&self) -> Option<&Clip> {
        self.doc.clip(self.sel?)
    }

    /// The current source's length: mpv's once the file is open, else ffprobe's.
    pub fn dur(&self) -> f64 {
        if self.duration > 0.0 { self.duration } else { self.cur_source().map_or(0.0, Source::duration) }
    }

    pub fn fps_now(&self) -> f64 {
        if self.fps > 0.0 { self.fps } else { self.cur_source().map_or(0.0, Source::fps) }
    }

    pub fn now(&self) -> f64 {
        self.live.time()
    }

    /// The window title's project part.
    pub fn title(&self) -> String {
        if let Some(p) = &self.project_path {
            return p.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        }
        self.cur_source().map(Source::name).unwrap_or_default()
    }

    // ── Toasts ──────────────────────────────────────────────────────────────────────────

    pub fn toast(&mut self, kind: ToastKind, title: impl Into<String>, detail: impl Into<String>) -> u64 {
        let (title, detail) = (title.into(), detail.into());
        let now = Instant::now();
        let secs = toast_secs(kind, &title, &detail);
        // The same message again (a key pressed twice) is one toast with a count, not a stack.
        match self.messages.last_mut() {
            Some(m) if m.kind == kind && m.title == title && m.detail == detail && m.file.is_none() => {
                m.count += 1;
                m.at = now;
                self.unread = self.unread.max(1);
            }
            _ => {
                self.messages.push(Message { kind, title: title.clone(), detail: detail.clone(), at: now, count: 1, file: None });
                if self.messages.len() > HISTORY {
                    self.messages.remove(0);
                }
                self.unread += 1;
            }
        }
        let same = |t: &Toast| t.kind == kind && t.title == title && t.detail == detail && t.until.is_some() && t.file.is_none() && t.files.is_empty();
        if let Some(t) = self.toasts.iter_mut().find(|t| same(t)) {
            t.count += 1;
            t.until = Some(now + Duration::from_secs(secs));
            return t.id;
        }
        let id = self.next_toast;
        self.next_toast += 1;
        self.toasts.push(Toast { id, kind, title, detail, file: None, files: Vec::new(), copy_files: false, show: Vec::new(), undo: None, reveal: None, count: 1, until: Some(now + Duration::from_secs(secs)), shown: false });
        self.trim_toasts();
        id
    }

    /// A message for an edit that Ctrl+Z takes back: the toast has an Undo button.
    pub fn toast_undo(&mut self, kind: ToastKind, title: impl Into<String>, detail: impl Into<String>) {
        let id = self.toast(kind, title, detail);
        self.offer_undo(id);
    }

    /// Puts Undo on toast `id`: the edit just made is the last step.
    fn offer_undo(&mut self, id: u64) {
        let rev = self.history.rev();
        if let Some(t) = self.toasts.iter_mut().find(|t| t.id == id) {
            t.undo = Some(rev);
        }
    }

    /// A message about a saved file: Show file, and the file stays in the Messages row.
    pub fn toast_saved(&mut self, title: impl Into<String>, file: PathBuf) {
        let detail = crate::kit::home_short(&file);
        let id = self.toast(ToastKind::Ok, title, detail);
        if let Some(t) = self.toasts.iter_mut().find(|t| t.id == id) {
            t.reveal = Some(file.clone());
        }
        if let Some(m) = self.messages.last_mut() {
            m.file = Some(file);
        }
    }

    /// Does toast `t` still have a working Undo button?
    pub fn can_undo_toast(&self, t: &Toast) -> bool {
        t.undo == Some(self.history.rev()) && self.history.can_undo()
    }

    /// Four at most: passing messages make room, oldest first. Finished exports stay until
    /// dismissed (a passing message over four of them is a fifth for a moment).
    fn trim_toasts(&mut self) {
        while self.toasts.len() > TOASTS {
            let older = &self.toasts[..self.toasts.len() - 1];
            let Some(i) = older.iter().position(|t| t.until.is_some()) else { break };
            self.toasts.remove(i);
        }
    }

    /// A finished file. The toast stays until it is dismissed.
    pub fn toast_file(&mut self, title: impl Into<String>, detail: impl Into<String>, file: PathBuf) {
        let id = self.toast(ToastKind::Ok, title, detail);
        if let Some(m) = self.messages.last_mut() {
            m.file = Some(file.clone());
        }
        self.keep_toast(id, |t| t.file = Some(file));
    }

    /// Several finished files, listed, with one Open folder. Stays until dismissed.
    pub fn toast_files(&mut self, kind: ToastKind, title: impl Into<String>, detail: impl Into<String>, files: Vec<PathBuf>, copy: bool) {
        let id = self.toast(kind, title, detail);
        if let [one] = files.as_slice()
            && let Some(m) = self.messages.last_mut()
        {
            m.file = Some(one.clone());
        }
        self.keep_toast(id, |t| {
            t.files = files;
            t.copy_files = copy;
        });
    }

    fn keep_toast(&mut self, id: u64, fill: impl FnOnce(&mut Toast)) {
        if let Some(t) = self.toasts.iter_mut().find(|t| t.id == id) {
            fill(t);
            t.until = None;
        }
        // Now that it stays, a finished export past the fourth pushes the oldest out.
        if self.toasts.iter().filter(|t| t.until.is_none()).count() > TOASTS
            && let Some(i) = self.toasts.iter().position(|t| t.until.is_none())
        {
            self.toasts.remove(i);
        }
    }

    /// A toast for new clips, with a Show button.
    pub fn toast_clips(&mut self, title: impl Into<String>, detail: impl Into<String>, clips: Vec<u64>) {
        let id = self.toast(ToastKind::Ok, title, detail);
        if let Some(t) = self.toasts.iter_mut().find(|t| t.id == id) {
            t.show = clips;
            t.until = Some(Instant::now() + Duration::from_secs(toast_secs(ToastKind::Ok, &t.title, &t.detail).max(12)));
        }
        self.offer_undo(id);
    }

    /// Selects `ids` (the ones still there) and brings them into view.
    pub fn show_clips(&mut self, ids: &[u64]) {
        let clips: Vec<(u64, f64, f64)> = ids.iter().filter_map(|i| self.doc.clip(*i)).map(|c| (c.id, c.start, c.end)).collect();
        let Some(first) = clips.first() else { return };
        self.select(Some(first.0));
        self.also = clips.iter().skip(1).map(|c| c.0).collect();
        let (a, b) = clips.iter().fold((f64::MAX, 0.0_f64), |(a, b), c| (a.min(c.1), b.max(c.2)));
        let pad = (b - a) * 0.08;
        self.glide_view(a - pad, b + pad);
    }

    /// Opens the list of past messages.
    pub fn open_messages(&mut self) {
        self.unread = 0;
        self.sheet = Sheet::Messages;
    }

    pub fn error_toast(&mut self, title: impl Into<String>, detail: impl Into<String>) {
        let (title, detail) = (title.into(), detail.into());
        hasami_core::log::error(format!("{title}: {detail}"));
        self.toast(ToastKind::Error, title, detail);
    }

    /// Lets new toasts in. True if any was waiting.
    pub fn show_toasts(&mut self) -> bool {
        let mut any = false;
        for t in self.toasts.iter_mut().filter(|t| !t.shown) {
            t.shown = true;
            any = true;
        }
        any
    }

    /// Drops expired toasts. True if any went.
    pub fn expire_toasts(&mut self) -> bool {
        let n = self.toasts.len();
        let now = Instant::now();
        self.toasts.retain(|t| t.until.is_none_or(|u| u > now));
        n != self.toasts.len()
    }

    /// The soonest toast expiry, for `tx.wake_after`.
    pub fn next_expiry(&self) -> Option<Duration> {
        let now = Instant::now();
        self.toasts.iter().filter_map(|t| t.until).min().map(|u| u.saturating_duration_since(now) + Duration::from_millis(20))
    }

    // ── Player events ───────────────────────────────────────────────────────────────────

    /// A player event that changes what the view shows. True only when it did.
    pub fn apply(&mut self, ev: PlayerEvent) -> bool {
        match ev {
            PlayerEvent::Loaded => {
                let was = (self.loading, self.error.is_some());
                self.loading = false;
                self.error = None;
                self.apply_loop();
                was != (false, false)
            }
            PlayerEvent::Pause(p) => std::mem::replace(&mut self.paused, p) != p,
            PlayerEvent::Eof(e) => std::mem::replace(&mut self.eof, e) != e,
            PlayerEvent::Speed(v) => std::mem::replace(&mut self.speed, v) != v,
            PlayerEvent::Backward(b) => std::mem::replace(&mut self.backward, b) != b,
            PlayerEvent::Duration(d) => {
                let was_full = self.view.1 <= 0.0 || (self.view.0 == 0.0 && (self.view.1 - self.dur()).abs() < 0.05);
                let changed = std::mem::replace(&mut self.duration, d) != d;
                if changed && was_full {
                    self.view = (0.0, d);
                    self.view_goal = None;
                }
                changed
            }
            PlayerEvent::Fps(f) => std::mem::replace(&mut self.fps, f) != f,
            PlayerEvent::VideoSize(w, h) => {
                let v = (w > 0 && h > 0).then_some((w, h));
                std::mem::replace(&mut self.video, v) != v
            }
            PlayerEvent::Error(e) => {
                let name = self.cur_source().map(|s| s.path.display().to_string()).unwrap_or_default();
                hasami_core::log::error(format!("preview: {e} [{name}]"));
                self.loading = false;
                self.error = Some(e);
                true
            }
            PlayerEvent::Time(_) | PlayerEvent::Seeking(_) | PlayerEvent::Restart => false,
        }
    }

    pub fn has_media(&self) -> bool {
        self.cur.is_some() && self.error.is_none()
    }

    fn p(&self) -> Option<&Player> {
        self.player.as_ref().filter(|_| self.has_media())
    }

    // ── Sources ─────────────────────────────────────────────────────────────────────────

    /// Adds files (dropped, picked or named on the command line): videos become sources,
    /// `.hasami` files open as the project.
    pub fn add_paths(&mut self, paths: &[PathBuf]) {
        if let Some(p) = paths.iter().find(|p| p.extension().is_some_and(|e| e == "hasami")) {
            self.open_project(p.clone());
            return;
        }
        let deep = self.batch.recursive;
        // A deep folder can take a while to search: not on the window's thread.
        if deep
            && !rune::is_headless()
            && paths.iter().any(|p| p.is_dir())
            && let Some(h) = self.handle.clone()
        {
            let paths = paths.to_vec();
            std::thread::spawn(move || {
                let found = usable_paths(&paths, true);
                h.update(move |s: &mut State, tx| {
                    tx.instant();
                    s.add_usable(found);
                });
            });
            return;
        }
        self.add_usable(usable_paths(paths, deep));
    }

    fn add_usable(&mut self, (usable, skipped): (Vec<PathBuf>, usize)) {
        if skipped > 0 && usable.is_empty() {
            self.error_toast("Nothing to open", "These are not files, or the folder has no videos in it.");
            return;
        }
        self.add_sources(&usable);
    }

    /// Adds `paths` as sources as they are (a missing file becomes a source with an error:
    /// projects keep their sources when a disk is unplugged). One file opens in the workspace;
    /// several open the Library overview to pick from, the first one ready behind it.
    pub fn add_sources(&mut self, paths: &[PathBuf]) {
        if let Some(id) = self.library_add(paths) {
            // Several at once (a folder, a multi-drop): the overview, to pick from. One: open.
            self.overview = paths.len() > 1;
            self.pane = if paths.len() > 1 { Pane::Sources } else { Pane::Clip };
            self.set_current(id);
        }
    }

    /// Puts `paths` in the Library (the source list) and starts reading them, without changing
    /// what is shown: every file, however it arrives, lands in the library, as in
    /// WebmGenerator. Returns the first one's id.
    pub fn library_add(&mut self, paths: &[PathBuf]) -> Option<u64> {
        if paths.is_empty() {
            return None;
        }
        self.leave_resume();
        hasami_core::log::info(format!("adding {} file(s): {}", paths.len(), paths.iter().take(5).map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")));
        if self.tools.ffprobe.is_none() || self.tools.ffmpeg.is_none() {
            self.error_toast("ffmpeg isn't installed", "Hasami needs ffmpeg and ffprobe to read videos. Install ffmpeg, then start Hasami again.");
        }
        if !no_user_files() {
            for p in paths.iter().take(3) {
                hasami_core::recent::push(p);
            }
        }
        let mut first = None;
        let mut added = false;
        for p in paths {
            let known = self.doc.source_by_path(p).map(|s| s.id);
            let id = self.doc.add_source(p.clone());
            first.get_or_insert(id);
            if known.is_none() {
                added = true;
                // Not an undo step: Ctrl+Z never takes a video out of the library.
                if let Some(src) = self.doc.source(id) {
                    self.history.source_added(src);
                }
                crate::work::start(self, id);
            }
        }
        if added {
            self.touch();
        }
        first
    }

    /// Nothing is in the Library: the first screen shows.
    pub fn is_home(&self) -> bool {
        self.doc.sources.is_empty() && !crate::download::has_cards(self)
    }

    /// Shows `id` in the preview and the timeline.
    pub fn set_current(&mut self, id: u64) {
        if self.cur == Some(id) || self.doc.source(id).is_none() {
            return;
        }
        if let Some(c) = self.cur {
            self.pos.insert(c, self.now());
        }
        self.cur = Some(id);
        self.pending_in = None;
        if self.sel_clip().is_some_and(|c| c.source != id) {
            self.sel = None;
        }
        self.load_current();
        // The timeline wants its strip and waveform.
        crate::work::full(self, id);
        self.sync_fields();
        // The open source is part of the session (debounced, on the autosave's thread).
        if self.autosave.is_some() {
            self.autosave_now();
        }
    }

    /// Opens the current source in the player, paused where it was left.
    fn load_current(&mut self) {
        let Some(src) = self.cur_source() else { return };
        let (id, path) = (src.id, src.path.clone());
        let info = src.info.clone().unwrap_or_default();
        let no_video = src.info.as_ref().is_some_and(|i| !i.has_video);
        let start = self.pos.get(&id).copied().unwrap_or(0.0);
        self.duration = 0.0;
        self.fps = info.fps;
        self.video = (info.width > 0).then_some((info.width, info.height));
        self.eof = false;
        self.error = None;
        self.paused = true;
        self.speed = 1.0;
        self.backward = false;
        self.view = (0.0, info.duration);
        self.view_goal = None;
        self.live.set_fps(info.fps);
        self.live.set_duration(info.duration);
        self.live.show(start);
        crate::tracks::prefetch(self);
        let Some(player) = &self.player else {
            if !rune::is_headless() {
                self.error = self.no_libmpv.clone().or_else(|| Some("The preview isn't running.".into()));
            }
            return;
        };
        if !path.exists() {
            self.error = Some("This file is missing (moved or deleted).".into());
            return;
        }
        player.set_speed(1.0);
        player.set_backward(false);
        // Before the file opens, so its first frame is already upright (and not under the
        // previous source's crop).
        player.set_prop("vf", &self.preview_vf());
        crate::tracks::apply_player(self, false);
        if rune::is_headless() {
            let r = if no_video {
                // Sound only: no frame will come; wait for the file to open.
                player.load_and_wait_no_video(&path, HEADLESS_WAIT)
            } else {
                player.load_and_wait(&path, Some(0.0), HEADLESS_WAIT).and_then(|_| if start > 0.0 { player.seek_and_wait(start, HEADLESS_WAIT) } else { Ok(()) })
            };
            match r {
                Ok(()) => {
                    self.duration = player.get_f64("duration").unwrap_or(info.duration);
                    self.fps = player.get_f64("container-fps").unwrap_or(info.fps);
                    let (w, h) = (player.get_i64("dwidth").unwrap_or(0) as u32, player.get_i64("dheight").unwrap_or(0) as u32);
                    self.video = (w > 0).then_some((w, h));
                    self.view = (0.0, self.duration);
                    self.view_goal = None;
                    self.live.set_fps(self.fps);
                    self.live.set_duration(self.duration);
                }
                Err(e) => self.error = Some(e),
            }
        } else {
            self.loading = true;
            if let Err(e) = player.load(&path, Some(start), true) {
                self.error = Some(e);
                self.loading = false;
            }
        }
        self.apply_loop();
        self.apply_preview_filters();
    }

    /// Writes `config.toml`. Headless runs only write when they were given scratch folders
    /// (`HASAMI_TEST_INSTANCE`), so a stray `--snap` never touches the user's settings.
    pub fn save_settings(&self) {
        hasami_core::speed::set(self.x.settings.speed);
        hasami_core::cache::set_limit_mb(self.x.settings.cache_limit_mb);
        if !cfg!(test) && (!no_user_files() || std::env::var_os("HASAMI_TEST_INSTANCE").is_some()) {
            self.x.settings.save();
        }
    }

    /// Opens the current source again where it is (a decoder setting changed).
    pub fn reload_current(&mut self) {
        if let Some(id) = self.cur {
            self.pos.insert(id, self.now());
            let view = self.view;
            self.load_current();
            if view.1 > view.0 {
                self.view = view;
                self.view_goal = None;
            }
        }
    }

    /// The probe of an opened source landed (the full work's): also looks for black bars when
    /// the setting asks.
    pub fn source_probed(&mut self, id: u64, info: hasami_core::probe::MediaInfo) {
        self.source_info(id, info);
        crate::analysis::bars_on_open(self, id);
    }

    /// A source's probe landed.
    pub fn source_info(&mut self, id: u64, info: hasami_core::probe::MediaInfo) {
        let dur = info.duration;
        let mut turned = false;
        if let Some(s) = self.doc.source_mut(id) {
            // The live probe lands after the file opened: a phone video's turn comes now.
            turned = s.info.as_ref().map_or(0, |i| i.rotation) != info.rotation;
            // The analysis and the thumbnails tone-map HDR pictures.
            hasami_core::analyse::set_hdr(&s.path, info.hdr.as_ref().map(|h| h.kind()));
            s.info = Some(info);
        }
        if turned && self.cur == Some(id) {
            self.apply_preview_filters();
        }
        // The tracks are known now: the preview takes the source's sound and subtitles.
        if self.cur == Some(id) {
            crate::tracks::apply_player(self, true);
            crate::tracks::prefetch(self);
        }
        if self.cur == Some(id) && self.duration <= 0.0 && self.view.1 <= 0.0 {
            self.view = (0.0, dur);
            self.view_goal = None;
            self.live.set_duration(dur);
        }
        self.autosave_now();
    }

    /// One of Recent (the first screen, the macOS File menu): opened again, or forgotten when
    /// the file is gone.
    pub fn open_recent(&mut self, path: &Path) {
        if path.exists() {
            self.add_paths(&[path.to_path_buf()]);
        } else {
            self.error_toast("That file is gone", crate::kit::home_short(path));
            self.recent.retain(|p| p != path);
        }
    }

    pub fn remove_source(&mut self, id: u64) {
        self.remove_sources(&[id]);
    }

    /// The current source left the library: the preview stops.
    pub fn leave_current(&mut self) {
        if let Some(c) = self.cur.take() {
            self.pos.remove(&c);
        }
        self.duration = 0.0;
        self.video = None;
        self.view = (0.0, 0.0);
        self.view_goal = None;
        self.error = None;
        if let Some(p) = &self.player {
            p.run(&["stop"]);
        }
    }

    /// Q / E: the previous or next source.
    pub fn step_source(&mut self, forward: bool) {
        let n = self.doc.sources.len();
        if n < 2 {
            return;
        }
        let i = self.doc.sources.iter().position(|s| Some(s.id) == self.cur).unwrap_or(0);
        let j = if forward { (i + 1) % n } else { (i + n - 1) % n };
        self.set_current(self.doc.sources[j].id);
    }

    // ── Project files ───────────────────────────────────────────────────────────────────

    /// The doc changed: sync what mirrors it and schedule an autosave.
    pub fn touch(&mut self) {
        self.dirty = true;
        self.sync_fields();
        self.apply_loop();
        self.autosave_now();
        crate::proxy::sync(self);
    }

    pub(crate) fn autosave_now(&mut self) {
        if no_user_files() || self.resume.is_some() {
            return;
        }
        self.doc.view = self.view_now();
        let tx = self.autosave.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel::<String>();
            std::thread::spawn(move || {
                while let Ok(mut json) = rx.recv() {
                    // Debounce: keep the newest of a burst of edits.
                    while let Ok(newer) = rx.recv_timeout(Duration::from_millis(700)) {
                        json = newer;
                    }
                    if let Err(e) = project::write_autosave(&json) {
                        // Say it once: a full disk would repeat this on every edit.
                        static TOLD: std::sync::Once = std::sync::Once::new();
                        TOLD.call_once(|| hasami_core::log::error(format!("autosave failed: {e}")));
                    }
                }
            });
            tx
        });
        let _ = tx.send(self.doc.to_json());
    }

    /// Start-up: what happens to the last session, as "On start" says. A damaged autosave
    /// falls back to the session before it, and says so.
    pub fn start_session(&mut self, mode: OnStart) {
        let dir = project::autosave_path().parent().map(Path::to_path_buf).unwrap_or_default();
        self.start_session_in(dir, mode);
    }

    /// Scenes: the session in `dir`, saved two hours ago, waiting.
    pub fn resume_scene(&mut self, dir: PathBuf) {
        self.start_session_in(dir, OnStart::Ask);
        if let Some(r) = &mut self.resume {
            r.saved = std::time::SystemTime::now().checked_sub(Duration::from_secs(7300));
        }
    }

    fn start_session_in(&mut self, dir: PathBuf, mode: OnStart) {
        let current = dir.join("current.hasami");
        let saved = std::fs::metadata(&current).and_then(|m| m.modified()).ok();
        let (doc, older) = match project::recover_autosave(&dir) {
            project::Recovered::None => return,
            project::Recovered::Current(doc) => (doc, false),
            project::Recovered::Previous(doc, why) => {
                hasami_core::log::warn(format!("the autosave was damaged ({why}); using the session before it"));
                // The damaged file was set aside: this one is the session now.
                if let Err(e) = doc.save(&current) {
                    hasami_core::log::error(format!("the older session was not kept as the autosave: {e}"));
                }
                (doc, true)
            }
            project::Recovered::Broken(why) => {
                self.error_toast("The last session could not be restored", format!("{why} The file is kept as damaged.hasami in the autosave folder."));
                return;
            }
        };
        if doc.sources.is_empty() {
            return;
        }
        hasami_core::log::info(format!("the last session has {} source(s), {} clip(s); on start: {mode:?}", doc.sources.len(), doc.clips.len()));
        self.resume = Some(Resume { doc, saved, older, dir });
        match mode {
            OnStart::Ask => {}
            OnStart::Resume => self.resume_session(),
            OnStart::Fresh => self.leave_resume(),
        }
    }

    /// "Resume": the waiting session comes back.
    pub fn resume_session(&mut self) {
        let Some(r) = self.resume.take() else { return };
        hasami_core::log::info(format!("resumed the last session: {} source(s), {} clip(s)", r.doc.sources.len(), r.doc.clips.len()));
        self.set_project(r.doc, None);
        self.autosave_now();
        if r.older {
            self.toast(ToastKind::Warn, "Restored an older autosave", "The last one was damaged; it is kept as damaged.hasami in the autosave folder.");
        }
    }

    /// "New session", or something new arrived while the last session was waiting: it is set
    /// aside as a project of its own, listed in Recent.
    pub fn leave_resume(&mut self) {
        let Some(r) = self.resume.take() else { return };
        match hasami_core::session::set_aside(&r.dir, &r.doc) {
            Ok(file) => {
                hasami_core::log::info(format!("the last session is kept as {}", file.display()));
                let _ = std::fs::remove_file(r.dir.join("current.hasami"));
                self.note_recent(&file);
                self.toast(ToastKind::Info, "New session", "The last one is kept under Recent on the first screen.");
            }
            Err(e) => {
                hasami_core::log::error(format!("the last session was not set aside: {e}"));
                self.error_toast("The last session could not be kept in Recent", format!("{e}. A copy is in previous.hasami in the autosave folder."));
            }
        }
    }

    fn note_recent(&mut self, file: &Path) {
        if !no_user_files() {
            hasami_core::recent::push(file);
        }
        self.recent = hasami_core::recent::pushed(std::mem::take(&mut self.recent), file);
    }

    /// A project is about to replace what is open: work that is in no file of the user's (never
    /// saved, or changed since) is set aside like a waiting session, under the autosave folder
    /// `dir`. False when it could not be kept: don't replace it.
    fn keep_unsaved(&mut self, dir: &Path) -> bool {
        if self.doc.sources.is_empty() || (self.project_path.is_some() && !self.dirty) {
            return true;
        }
        self.doc.view = self.view_now();
        if hasami_core::session::kept(dir, &self.doc).is_some() {
            return true;
        }
        match hasami_core::session::set_aside(dir, &self.doc) {
            Ok(file) => {
                hasami_core::log::info(format!("the unsaved work is kept as {}", file.display()));
                self.note_recent(&file);
                self.toast(ToastKind::Info, "Your unsaved work is kept", "It is under Recent on the first screen.");
                true
            }
            Err(e) => {
                hasami_core::log::error(format!("the unsaved work was not set aside: {e}"));
                self.error_toast("The project was not opened", format!("What is open now is not saved, and could not be kept: {e}. Save it first."));
                false
            }
        }
    }

    /// The window is closing: write the autosave now, stop exports and downloads (so no
    /// ffmpeg or yt-dlp outlives the window), and wait a moment for them to go.
    pub fn shutdown(&mut self) {
        if no_user_files() {
            return;
        }
        self.doc.view = self.view_now();
        if self.resume.is_none()
            && (!self.doc.sources.is_empty() || self.dirty)
            && let Err(e) = project::write_autosave(&self.doc.to_json())
        {
            hasami_core::log::error(format!("autosave at close failed: {e}"));
        }
        let jobs = self.x.cancel_all() + self.batch.cancel_all();
        let downloads = self.dl.cancel_all();
        self.analysis_cancel_all();
        if jobs + downloads > 0 {
            hasami_core::log::info(format!("closing: stopping {jobs} export(s) and {downloads} download(s)"));
            let until = Instant::now() + Duration::from_millis(2500);
            while Instant::now() < until && !(self.x.all_finished() && self.dl.all_finished() && self.batch.all_finished()) {
                std::thread::sleep(Duration::from_millis(30));
            }
        }
        if let Some(p) = &self.player {
            p.set_pause(true);
        }
    }

    /// Replaces the project (a `.hasami` file, or the autosave at start).
    pub fn set_project(&mut self, doc: Project, path: Option<PathBuf>) {
        self.doc = doc;
        self.history.clear();
        self.closed.clear();
        self.project_path = path;
        self.dirty = false;
        self.media.clear();
        self.pos.clear();
        self.cur = None;
        self.sel = None;
        self.pending_in = None;
        self.picked.clear();
        self.x.pick_target(&self.doc.target.clone());
        let ids: Vec<u64> = self.doc.sources.iter().map(|s| s.id).collect();
        for id in &ids {
            crate::work::start(self, *id);
        }
        self.overview = false;
        if let Some(id) = ids.first() {
            self.set_current(*id);
        }
        // Where the user was: the open source, the clip, the picked ones, the scroll.
        let view = self.doc.view.clone();
        self.restore_view(&view);
        self.sync_fields();
    }

    pub fn open_project(&mut self, path: PathBuf) {
        match Project::load(&path) {
            Ok(doc) => {
                self.leave_resume();
                let autosave = project::autosave_path();
                if !no_user_files() && !self.keep_unsaved(autosave.parent().unwrap_or(Path::new("."))) {
                    return;
                }
                hasami_core::log::info(format!("opened the project {}", path.display()));
                if !no_user_files() {
                    hasami_core::recent::push(&path);
                    self.recent = hasami_core::recent::load();
                }
                // A set-aside session is not a file of the user's: Ctrl+S asks for a name.
                let session = hasami_core::session::is_session(&path);
                self.set_project(doc, (!session).then_some(path));
                self.dirty = session;
                self.autosave_now();
            }
            Err(e) => self.error_toast("Can't open this project", e),
        }
    }

    pub fn save_project_to(&mut self, path: PathBuf) {
        let path = if path.extension().is_some_and(|e| e == "hasami") { path } else { path.with_extension("hasami") };
        self.doc.view = self.view_now();
        match self.doc.save(&path) {
            Ok(()) => {
                self.toast_saved("Project saved", path.clone());
                if !no_user_files() {
                    hasami_core::recent::push(&path);
                }
                self.project_path = Some(path);
                self.dirty = false;
            }
            Err(e) => self.error_toast("Can't save the project", e),
        }
    }

    pub fn save_project(&mut self, tx: &mut Tx) {
        if let Some(p) = self.project_path.clone() {
            self.save_project_to(p);
            return;
        }
        let name = format!("{}.hasami", Path::new(&self.title()).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "project".into()));
        let options = rune::FileDialogOptions { title: "Save the project".into(), file_name: Some(name), ..Default::default() }.filter("Hasami project", &["hasami"]);
        tx.save_file(options, |s: &mut State, result, tx| {
            tx.instant();
            match result {
                Ok(Some(path)) => s.save_project_to(path),
                Ok(None) => {}
                Err(e) => s.error_toast("No file dialog", e.to_string()),
            }
        });
    }

    pub fn open_dialog(&mut self, tx: &mut Tx) {
        let mut ext = MEDIA_EXT.to_vec();
        ext.push("hasami");
        let ask = crate::pick::Ask::files("Open videos or a project").media("Videos and projects", &ext).filter("All files", &["*"]);
        crate::pick::open(self, tx, ask, |s, paths| s.add_paths(&paths));
    }

    // ── Editing ─────────────────────────────────────────────────────────────────────────

    /// Runs one undoable edit.
    pub fn edit(&mut self, f: impl FnOnce(&mut Project)) -> bool {
        let before = self.doc.clone();
        f(&mut self.doc);
        if self.doc == before {
            return false;
        }
        self.history.checkpoint(&before);
        self.touch();
        true
    }

    pub fn undo(&mut self) {
        if self.history.undo(&mut self.doc) {
            self.after_history();
        }
    }

    pub fn redo(&mut self) {
        if self.history.redo(&mut self.doc) {
            self.after_history();
        }
    }

    fn after_history(&mut self) {
        if self.sel.is_some_and(|c| self.doc.clip(c).is_none()) {
            self.sel = None;
            self.armed = None;
        }
        let doc = &self.doc;
        self.also.retain(|c| doc.clip(*c).is_some());
        let ids: Vec<u64> = self.doc.sources.iter().map(|s| s.id).collect();
        self.media.retain(|id, _| ids.contains(id));
        for id in ids {
            if !self.media.contains_key(&id) {
                crate::work::start(self, id);
            }
        }
        if self.cur.is_some_and(|c| self.doc.source(c).is_none()) {
            self.cur = None;
            if let Some(id) = self.doc.sources.first().map(|s| s.id) {
                self.set_current(id);
            }
        } else if self.cur.is_none()
            && let Some(id) = self.doc.sources.first().map(|s| s.id)
        {
            self.set_current(id);
        }
        self.x.pick_target(&self.doc.target.clone());
        self.touch();
        self.apply_preview_filters();
    }

    /// `t` on the frame grid of the current source.
    pub fn quantize(&self, t: f64) -> f64 {
        let fps = self.fps_now();
        if fps > 0.0 { (t * fps).round() / fps } else { t }
    }

    pub fn select(&mut self, clip: Option<u64>) {
        self.also.clear();
        if self.sel == clip {
            return;
        }
        self.armed = None;
        self.sel = clip;
        self.crop_edit = false;
        self.crop_drag = None;
        if clip.is_some() {
            self.pending_in = None;
        }
        self.sync_fields();
        self.apply_loop();
        self.apply_preview_filters();
    }

    /// Selects a clip, shows its source and parks the playhead on its first frame.
    pub fn open_clip(&mut self, id: u64) {
        let Some(c) = self.doc.clip(id) else { return };
        let (src, start, end) = (c.source, c.start, c.end);
        self.set_current(src);
        self.select(Some(id));
        self.reveal(start, end);
        let now = self.now();
        if now < start || now >= end {
            self.seek_exact(start);
        }
    }

    /// `[` / `]`: the previous or next clip of the current source.
    pub fn step_clip(&mut self, forward: bool) {
        let Some(cur) = self.cur else { return };
        let clips = self.doc.clips_of(cur);
        if clips.is_empty() {
            return;
        }
        let now = self.now();
        let i = clips.iter().position(|c| Some(c.id) == self.sel);
        let next = match (i, forward) {
            (Some(i), true) => clips.get(i + 1).or(clips.first()),
            (Some(0), false) => clips.last(),
            (Some(i), false) => clips.get(i - 1),
            (None, true) => clips.iter().find(|c| c.start >= now).or(clips.first()),
            (None, false) => clips.iter().rev().find(|c| c.end <= now).or(clips.last()),
        };
        if let Some((id, a, b)) = next.map(|c| (c.id, c.start, c.end)) {
            self.select(Some(id));
            self.reveal(a, b);
            self.seek_exact(a);
        }
    }

    /// `I`: the selected clip's in point moves here; with no clip, the in point waits for `O`.
    pub fn mark_in(&mut self) {
        if self.cur.is_none() {
            return;
        }
        let t = self.quantize(self.now());
        match self.sel_clip().filter(|c| Some(c.source) == self.cur && t < c.end).map(|c| c.id) {
            Some(id) => {
                self.edit(|d| {
                    d.set_start(id, t);
                });
            }
            None => {
                self.select(None);
                self.pending_in = Some(t);
            }
        }
    }

    /// `O`: closes the pending in point into a new clip, or moves the selected clip's out.
    pub fn mark_out(&mut self) {
        let Some(cur) = self.cur else { return };
        let t = out_point(self.quantize(self.now()), self.fps_now(), self.dur());
        if let Some(a) = self.pending_in.filter(|a| t > *a) {
            self.pending_in = None;
            self.new_clip(cur, a, t);
            return;
        }
        match self.sel_clip().filter(|c| c.source == cur && t > c.start).map(|c| c.id) {
            Some(id) => {
                self.edit(|d| {
                    d.set_end(id, t);
                });
            }
            None => {
                // No in point: the clip runs from the previous clip's end (or the start) to here.
                let from = self.doc.clips_of(cur).iter().filter(|c| c.end <= t).map(|c| c.end).fold(0.0, f64::max);
                let a = from.max(t - 30.0).max(0.0);
                if t > a {
                    self.pending_in = None;
                    self.new_clip(cur, a, t);
                }
            }
        }
    }

    fn new_clip(&mut self, source: u64, a: f64, b: f64) {
        // No clips on a source that can't be read (or is still being read): there is
        // nothing to cut, and its length isn't known.
        if self.doc.source(source).is_none_or(|x| x.duration() <= 0.0) {
            let busy = self.media.get(&source).is_some_and(|m| m.busy);
            let why = if busy { "Hasami is still reading this file: try again in a moment." } else { "This file can't be read, so there is nothing to cut." };
            self.toast(ToastKind::Info, "No clip here", why);
            return;
        }
        let mut made = None;
        // "Detect on open" found bars: new clips start without them.
        let crop = if self.x.settings.bars_on_open { self.media.get(&source).and_then(|m| m.bars).and_then(|b| b.crop()) } else { None };
        self.edit(|d| {
            made = d.add_clip(source, a, b);
            if let (Some(id), Some(c)) = (made, crop)
                && let Some(clip) = d.clip_mut(id)
            {
                clip.filters.crop = Some(c);
            }
        });
        if let Some(id) = made {
            self.select(Some(id));
        }
    }

    /// `W`: one clip from the first frame to the end of the current source. When that clip is
    /// already there it is selected instead of made again.
    pub fn clip_whole(&mut self) {
        let Some(cur) = self.cur else { return };
        let dur = self.doc.source(cur).map_or(0.0, Source::duration).max(self.dur());
        let fps = self.fps_now();
        let slack = if fps > 0.0 { 1.5 / fps } else { 0.05 };
        if dur > 0.0
            && let Some(id) = self.doc.clips_of(cur).iter().find(|c| c.start <= slack && c.end >= dur - slack).map(|c| c.id)
        {
            self.select(Some(id));
            return;
        }
        self.pending_in = None;
        self.new_clip(cur, 0.0, dur);
    }

    /// `B`: a clip of the Clip length setting centred on the playhead (as WebmGenerator does):
    /// half before it, half after, slid inside the source rather than cut short.
    pub fn add_clip_here(&mut self) {
        let Some(cur) = self.cur else { return };
        let dur = self.dur();
        let (a, b) = project::centred_clip(self.now(), self.x.settings.clip_len(), dur);
        let len = b - a;
        // On a frame, but never past the end.
        let a = self.quantize(a);
        let a = if dur > 0.0 { a.min((dur - len).max(0.0)) } else { a };
        self.new_clip(cur, a, a + len);
    }

    /// Sets the Clip length (seconds), saves it and refills both fields that show it.
    pub fn set_clip_length(&mut self, secs: f64) {
        self.x.settings.clip_length = hasami_core::settings::clean_clip_length(secs);
        self.save_settings();
        self.show_clip_length();
    }

    /// Writes the setting into the toolbar's and the Settings sheet's fields (not into one
    /// being typed in).
    pub fn show_clip_length(&mut self) {
        let text = crate::kit::secs_plain(self.x.settings.clip_len());
        for f in [&mut self.set.clip_len, &mut self.set.clip_len_bar] {
            if !f.focused {
                f.replace_text(text.clone());
            }
        }
    }

    /// Enter in a Clip length field: `30`, `90`, `1:30`, `12.5 s`. Anything else puts the
    /// current value back.
    pub fn submit_clip_length(&mut self, text: &str) {
        match project::parse_time(text, 0.0).filter(|v| *v >= 0.1) {
            Some(v) => self.set_clip_length(v),
            None => {
                self.toast(ToastKind::Info, "Clip length", "Type seconds, like 30 or 1:30.");
                self.show_clip_length();
            }
        }
    }

    /// `S`: splits the clip under the playhead.
    pub fn split_here(&mut self) {
        let Some(cur) = self.cur else { return };
        let t = self.quantize(self.now());
        let target = self.sel_clip().filter(|c| c.source == cur && t > c.start && t < c.end).map(|c| c.id).or_else(|| self.doc.clip_at(cur, t).map(|c| c.id));
        let Some(id) = target else {
            self.toast(ToastKind::Info, "Nothing to split", "Put the playhead inside a clip first.");
            return;
        };
        let mut second = None;
        self.edit(|d| second = d.split(id, t));
        if second.is_some() {
            self.select(second);
        }
    }

    /// Delete, the trash buttons and `Ctrl+W`: removes the selected clips (one undo step) and
    /// goes on to the clip next to them, for reviewing a run of clips: the next one (the first
    /// left after a group), or the previous one when they were the last. The timeline glides
    /// there and the playhead goes to its start.
    pub fn delete_selected(&mut self) {
        let Some(id) = self.sel else {
            self.pending_in = None;
            return;
        };
        let mut gone = self.also.clone();
        gone.push(id);
        let next = self.doc.clip(id).and_then(|c| neighbour(&self.doc.clips_of(c.source).iter().map(|c| c.id).collect::<Vec<_>>(), &gone));
        self.remove_selected();
        if let Some(id) = next.filter(|n| self.doc.clip(*n).is_some()) {
            self.select(Some(id));
            if let Some((a, b)) = self.doc.clip(id).map(|c| (c.start, c.end)) {
                self.reveal(a, b);
                self.seek_exact(a);
            }
        }
    }

    /// Removes the selected clips and leaves nothing selected.
    fn remove_selected(&mut self) {
        self.pending_in = None;
        if let Some(id) = self.sel {
            let mut gone = std::mem::take(&mut self.also);
            gone.push(id);
            self.sel = None;
            self.armed = None;
            self.remember_closed(&gone);
            self.edit(|d| d.clips.retain(|c| !gone.contains(&c.id)));
            self.apply_preview_filters();
            if gone.len() > 1 {
                self.toast_undo(ToastKind::Info, format!("Deleted {} clips", gone.len()), crate::kit::keys("Ctrl+Shift+T brings them back."));
            }
        }
    }

    /// Keeps the clips `gone` (about to be removed) for [`Self::reopen_closed`].
    fn remember_closed(&mut self, gone: &[u64]) {
        const KEEP: usize = 50;
        let group: Vec<(usize, Clip)> = self.doc.clips.iter().enumerate().filter(|(_, c)| gone.contains(&c.id)).map(|(i, c)| (i, c.clone())).collect();
        if group.is_empty() {
            return;
        }
        self.closed.push(group);
        if self.closed.len() > KEEP {
            self.closed.remove(0);
        }
    }

    /// `Ctrl+W`: closes the selected clips like a browser tab: the same as Delete.
    pub fn close_selected(&mut self) {
        self.delete_selected();
    }

    /// `Ctrl+Shift+T`: brings back the clips removed last (Ctrl+W or Delete); again, the ones
    /// before. Clips that are back already (after an undo) are skipped.
    pub fn reopen_closed(&mut self) {
        while let Some(group) = self.closed.pop() {
            let mut back: Vec<(usize, Clip)> = group.into_iter().filter(|(_, c)| self.doc.source(c.source).is_some() && self.doc.clip(c.id).is_none()).collect();
            back.sort_by_key(|(i, _)| *i);
            let Some(src) = back.first().map(|(_, c)| c.source) else { continue };
            let ids: Vec<u64> = back.iter().map(|(_, c)| c.id).collect();
            self.edit(|d| {
                for (i, c) in back {
                    let at = i.min(d.clips.len());
                    d.clips.insert(at, c);
                }
            });
            self.set_current(src);
            self.show_clips(&ids);
            return;
        }
        self.toast(ToastKind::Info, "No closed clips", crate::kit::keys("Ctrl+W or Delete closes clips; Ctrl+Shift+T brings them back."));
    }

    pub fn duplicate_selected(&mut self) {
        let Some(c) = self.sel_clip().cloned() else { return };
        let mut made = None;
        self.edit(|d| {
            made = d.add_clip(c.source, c.start, c.end);
            if let Some(n) = made.and_then(|id| d.clip_mut(id)) {
                n.speed = c.speed;
                n.mute = c.mute;
                n.volume = c.volume;
                n.filters = c.filters.clone();
                n.label = c.label.clone();
            }
        });
        if made.is_some() {
            self.select(made);
        }
    }

    // ── Dragging clips ──────────────────────────────────────────────────────────────────

    pub fn drag_begin(&mut self, clip: u64, grab: Grab) {
        let Some(c) = self.doc.clip(clip) else { return };
        let (start0, end0) = (c.start, c.end);
        self.history.checkpoint(&self.doc.clone());
        // Dragging the body of one of several selected clips takes them all along.
        let everyone = self.selected();
        let group: Vec<(u64, f64, f64)> = if grab == Grab::Body && everyone.len() > 1 && everyone.contains(&clip) { everyone.iter().filter_map(|i| self.doc.clip(*i)).map(|c| (c.id, c.start, c.end)).collect() } else { Vec::new() };
        let keep = std::mem::take(&mut self.also);
        self.select(Some(clip));
        self.also = if group.is_empty() { keep } else { everyone.into_iter().filter(|i| *i != clip).collect() };
        self.armed = Some(grab);
        self.view_goal = None;
        let playhead0 = self.now();
        let was_paused = self.paused;
        if let Some(p) = self.p() {
            p.set_pause(true);
        }
        self.live.scrubbing.store(true, Ordering::Relaxed);
        self.drag = Some(ClipDrag { clip, grab, start0, end0, snapped: None, playhead0, was_paused, group });
    }

    /// The magnet nearest `t` within reach, and what it is: the playhead, the ends of the
    /// source, the other clips' edges, markers and scene cuts.
    pub fn snap_time(&self, t: f64, skip: u64, spp: f64, playhead: f64) -> Option<(f64, &'static str)> {
        if !self.snap {
            return None;
        }
        let cur = self.cur?;
        let reach = SNAP_PX * spp;
        let mut best: Option<(f64, &'static str)> = None;
        let mut consider = |x: f64, what: &'static str| {
            if x.is_finite() && (x - t).abs() <= reach && best.is_none_or(|(b, _)| (x - t).abs() < (b - t).abs()) {
                best = Some((x, what));
            }
        };
        consider(playhead, "Playhead");
        consider(0.0, "Start");
        consider(self.dur(), "End");
        let moving = |id: u64| self.drag.as_ref().is_some_and(|d| d.group.iter().any(|g| g.0 == id));
        for c in self.doc.clips.iter().filter(|c| c.source == cur && c.id != skip && !moving(c.id)) {
            consider(c.start, "Clip edge");
            consider(c.end, "Clip edge");
        }
        if let Some(src) = self.doc.source(cur) {
            for t in &src.markers {
                consider(*t, "Marker");
            }
            for t in &src.scenes {
                consider(*t, "Scene cut");
            }
        }
        best
    }

    /// The pointer moved `dt` seconds from where the drag began (`free`: no magnets).
    pub fn drag_move(&mut self, dt: f64, spp: f64, free: bool) {
        let Some(d) = &self.drag else { return };
        let (id, grab, start0, end0, playhead) = (d.clip, d.grab, d.start0, d.end0, d.playhead0);
        let snap = |s: &State, t: f64| if free { None } else { s.snap_time(t, id, spp, playhead) };
        let (show, snapped) = match grab {
            Grab::Start => {
                let raw = start0 + dt;
                let hit = snap(self, raw);
                let t = hit.map_or_else(|| self.quantize(raw), |h| h.0);
                self.doc.set_start(id, t);
                (self.doc.clip(id).map_or(t, |c| c.start), hit)
            }
            Grab::End => {
                let raw = end0 + dt;
                let hit = snap(self, raw);
                let t = hit.map_or_else(|| self.quantize(raw), |h| h.0);
                self.doc.set_end(id, t);
                (self.last_frame_of(id).unwrap_or(t), hit)
            }
            Grab::Body => {
                let len = end0 - start0;
                let raw = start0 + dt;
                let hit = snap(self, raw).or_else(|| snap(self, raw + len).map(|(e, w)| (e - len, w)));
                let t = hit.map_or_else(|| self.quantize(raw), |h| h.0);
                let group = self.drag.as_ref().map(|d| d.group.clone()).unwrap_or_default();
                if group.is_empty() {
                    self.doc.slide(id, t);
                } else {
                    self.move_group(&group, t - start0);
                }
                (self.doc.clip(id).map_or(t, |c| c.start), hit)
            }
        };
        // The magnet's line sits on the edge that snapped.
        let snapped = snapped.and_then(|(_, what)| {
            let c = self.doc.clip(id)?;
            let edge = match grab {
                Grab::End => c.end,
                Grab::Start => c.start,
                Grab::Body if (c.end - (start0 + dt + (end0 - start0))).abs() < (c.start - (start0 + dt)).abs() => c.end,
                Grab::Body => c.start,
            };
            Some((edge, what))
        });
        if let Some(d) = &mut self.drag {
            d.snapped = snapped;
        }
        self.sync_fields();
        self.show_frame(show);
    }

    /// The clip's last frame (the one before its out point).
    pub fn last_frame_of(&self, id: u64) -> Option<f64> {
        let c = self.doc.clip(id)?;
        let fps = self.fps_now();
        let back = if fps > 0.0 { 1.0 / fps } else { 0.0 };
        Some((c.end - back).max(c.start))
    }

    /// Moves the clips `base` (id, in, out as they were) by `delta` seconds, all by the same
    /// amount so their gaps stay: the delta is cut short so that none leaves its source. Returns
    /// the delta used.
    pub fn move_group(&mut self, base: &[(u64, f64, f64)], delta: f64) -> f64 {
        let (mut lo, mut hi) = (f64::MIN, f64::MAX);
        for (id, a, b) in base {
            let dur = self.doc.clip(*id).and_then(|c| self.doc.source(c.source)).map_or(0.0, Source::duration);
            lo = lo.max(-a);
            if dur > 0.0 {
                hi = hi.min(dur - b);
            }
        }
        let delta = delta.clamp(lo.min(0.0), hi.max(0.0));
        for (id, a, b) in base {
            if let Some(c) = self.doc.clip_mut(*id) {
                c.start = a + delta;
                c.end = b + delta;
            }
        }
        delta
    }

    /// The playhead and the preview go to `t` at once (a handle being moved).
    pub fn show_frame(&mut self, t: f64) {
        self.live.show(t);
        let target = self.frame_target(t);
        if let Some(p) = self.p() {
            if rune::is_headless() {
                let _ = p.seek_and_wait(target, HEADLESS_WAIT);
            } else {
                p.seek(target, Seek::Exact);
            }
        }
    }

    pub fn drag_end(&mut self, cancelled: bool) {
        let Some(d) = self.drag.take() else { return };
        if cancelled && let Some(c) = self.doc.clip_mut(d.clip) {
            c.start = d.start0;
            c.end = d.end0;
        }
        if cancelled {
            for (id, a, b) in &d.group {
                if let Some(c) = self.doc.clip_mut(*id) {
                    c.start = *a;
                    c.end = *b;
                }
            }
        }
        self.history.discard_if_same(&self.doc);
        self.live.scrubbing.store(false, Ordering::Relaxed);
        if !d.was_paused
            && let Some(p) = self.p()
        {
            p.set_pause(false);
        }
        self.touch();
    }

    // ── The inspector's fields ──────────────────────────────────────────────────────────

    /// Refills the in/out/length/label fields when the selected clip changed under them.
    pub fn sync_fields(&mut self) {
        if !self.fields.size.focused {
            crate::ui::size::fill_custom(self, crate::ui::size::Scope::Clip);
        }
        let st = self.sel_clip().and_then(|c| c.soundtrack.as_ref().map(|st| (c.id, st.offset, st.delay)));
        if self.fields.st_shown != st {
            if let Some((_, offset, delay)) = st {
                if !self.fields.st_offset.focused {
                    self.fields.st_offset.replace_text(crate::kit::tc(offset));
                }
                if !self.fields.st_delay.focused {
                    self.fields.st_delay.replace_text(format!("{delay:.2} s"));
                }
            }
            self.fields.st_shown = st;
        }
        let now = self.sel_clip().map(|c| (c.id, c.start, c.end, c.label.clone()));
        if self.fields.shown == now {
            return;
        }
        if let Some((_, a, b, label)) = &now {
            self.fields.start.replace_text(crate::kit::tc(*a));
            self.fields.end.replace_text(crate::kit::tc(*b));
            self.fields.len.replace_text(format!("{:.2} s", b - a));
            if self.fields.label.text != *label {
                self.fields.label.replace_text(label.clone());
            }
        }
        self.fields.shown = now;
    }

    /// Enter in the in / out / length field.
    pub fn submit_field(&mut self, which: Grab) {
        let Some(c) = self.sel_clip().cloned() else { return };
        let id = c.id;
        match which {
            Grab::Start => {
                if let Some(t) = project::parse_time(&self.fields.start.text, c.start) {
                    self.edit(|d| {
                        d.set_start(id, t);
                    });
                }
            }
            Grab::End => {
                if let Some(t) = project::parse_time(&self.fields.end.text, c.end) {
                    self.edit(|d| {
                        d.set_end(id, t);
                    });
                }
            }
            Grab::Body => {
                if let Some(len) = project::parse_time(&self.fields.len.text, c.len()) {
                    self.edit(|d| {
                        d.set_end(id, c.start + len.max(project::MIN_CLIP));
                    });
                }
            }
        }
        // Whatever was typed, show the value the clip really has now.
        self.fields.shown = None;
        self.sync_fields();
    }

    pub fn submit_label(&mut self) {
        let Some(id) = self.sel else { return };
        let label = self.fields.label.text.trim().to_string();
        self.edit(|d| {
            if let Some(c) = d.clip_mut(id) {
                c.label = label;
            }
        });
    }

    // ── The timeline's window ───────────────────────────────────────────────────────────

    /// Puts the window at `[a, b]` at once (kept inside the source, at least a few frames).
    pub fn set_view(&mut self, a: f64, b: f64) {
        if let Some(v) = self.clamp_view(a, b) {
            self.view = v;
            self.view_goal = None;
        }
    }

    fn clamp_view(&self, a: f64, b: f64) -> Option<(f64, f64)> {
        let dur = self.dur();
        if dur <= 0.0 {
            return None;
        }
        let min = self.min_window();
        let len = (b - a).clamp(min, dur);
        let a = a.clamp(0.0, dur - len);
        Some((a, a + len))
    }

    /// Glides the window to `[a, b]` (at once with "Reduce motion"). The next glide starts from
    /// this one's goal, so wheel notches add up.
    pub fn glide_view(&mut self, a: f64, b: f64) {
        let Some(goal) = self.clamp_view(a, b) else { return };
        if self.x.settings.reduce_motion || goal == self.view {
            self.view = goal;
            self.view_goal = None;
        } else {
            self.view_goal = Some(goal);
        }
    }

    /// Where the window is going: the glide's goal, or where it is.
    pub fn view_target(&self) -> (f64, f64) {
        self.view_goal.unwrap_or(self.view)
    }

    /// One step of the glide at poll time `t` (seconds). True when the window moved.
    pub fn step_view(&mut self, t: f64) -> bool {
        const TAU: f64 = 0.065;
        let Some((ga, gb)) = self.view_goal else {
            self.view_step_at = None;
            return false;
        };
        let dt = self.view_step_at.map_or(1.0 / 120.0, |t0| (t - t0).clamp(0.0, 0.05));
        self.view_step_at = Some(t);
        let k = 1.0 - (-dt / TAU).exp();
        let (a, b) = self.view;
        // Both edges move by the same share, so a zoom's anchor stays under the pointer.
        let (na, nb) = (a + (ga - a) * k, b + (gb - b) * k);
        let px = (gb - ga) / self.live.lanes_w().max(100.0) as f64;
        if (na - ga).abs() < px * 0.3 && (nb - gb).abs() < px * 0.3 {
            self.view = (ga, gb);
            self.view_goal = None;
            self.view_step_at = None;
        } else {
            self.view = (na, nb);
        }
        true
    }

    fn min_window(&self) -> f64 {
        let fps = self.fps_now();
        let frames = if fps > 0.0 { 12.0 / fps } else { 0.5 };
        frames.min(self.dur().max(0.01))
    }

    /// Zooms by `factor` (< 1 = in) keeping `anchor` seconds under the same point.
    pub fn zoom_at(&mut self, anchor: f64, factor: f64, smooth: bool) {
        let (a, b) = self.view_target();
        let len = ((b - a) * factor).clamp(self.min_window(), self.dur().max(0.01));
        // The anchor's place in the window as it is drawn now (not the goal's), so the time
        // under the pointer stays there.
        let (va, vb) = self.view;
        let f = if vb > va { ((anchor - va) / (vb - va)).clamp(0.0, 1.0) } else { 0.5 };
        let (na, nb) = (anchor - f * len, anchor + (1.0 - f) * len);
        if smooth { self.glide_view(na, nb) } else { self.set_view(na, nb) }
    }

    pub fn zoom_step(&mut self, zoom_in: bool) {
        let (a, b) = self.view;
        self.zoom_at(self.now().clamp(a, b), if zoom_in { 0.6 } else { 1.0 / 0.6 }, true);
    }

    pub fn pan(&mut self, dt: f64, smooth: bool) {
        let (a, b) = self.view_target();
        if smooth { self.glide_view(a + dt, b + dt) } else { self.set_view(a + dt, b + dt) }
    }

    pub fn fit(&mut self) {
        let dur = self.dur();
        self.glide_view(0.0, dur);
    }

    /// `Shift+\` or a double-click on a clip: the selected clip fills most of the window.
    pub fn fit_clip(&mut self) {
        if let Some(c) = self.sel_clip() {
            let pad = c.len() * 0.12;
            let (a, b) = (c.start - pad, c.end + pad);
            self.glide_view(a, b);
        }
    }

    /// Makes `[a, b]` visible, moving the window as little as it can.
    pub fn reveal(&mut self, a: f64, b: f64) {
        let (v0, v1) = self.view_target();
        if a >= v0 && b <= v1 {
            return;
        }
        let len = v1 - v0;
        if b - a > len * 0.9 {
            let pad = (b - a) * 0.15;
            self.glide_view(a - pad, b + pad);
        } else if a < v0 {
            self.glide_view(a - len * 0.1, a + len * 0.9);
        } else {
            self.glide_view(b - len * 0.9, b + len * 0.1);
        }
    }

    /// Playback ran out of the window: the next page glides in, the playhead near its left.
    pub fn follow(&mut self, t: f64) -> bool {
        if self.scrub.is_some() || self.drag.is_some() || self.band.is_some() {
            return false;
        }
        let (v0, v1) = self.view_target();
        if t >= v0 && t <= v1 {
            return false;
        }
        let len = v1 - v0;
        self.glide_view(t - len * 0.05, t + len * 0.95);
        self.view_goal.is_some() || self.view != (v0, v1)
    }

    /// The zoom slider's position: 0 = everything, 1 = the closest zoom.
    pub fn zoom_frac(&self) -> f32 {
        let (dur, min) = (self.dur(), self.min_window());
        let len = self.view.1 - self.view.0;
        if dur <= min || len <= 0.0 {
            return 0.0;
        }
        (1.0 - ((len / min).ln() / (dur / min).ln())).clamp(0.0, 1.0) as f32
    }

    pub fn set_zoom_frac(&mut self, f: f32) {
        let (dur, min) = (self.dur(), self.min_window());
        if dur <= min {
            return;
        }
        let len = min * (dur / min).powf(1.0 - f.clamp(0.0, 1.0) as f64);
        let mid = self.now().clamp(self.view.0, self.view.1);
        let (a, b) = self.view;
        let k = if b > a { (mid - a) / (b - a) } else { 0.5 };
        self.set_view(mid - k * len, mid + (1.0 - k) * len);
    }

    // ── Playback ────────────────────────────────────────────────────────────────────────

    /// The seek target that shows the frame the UI names for `t` (the frame on screen at `t`).
    pub fn frame_target(&self, t: f64) -> f64 {
        let fps = self.fps_now();
        if fps > 0.0 { frame_seek_time(hasami_core::timecode::frame_at(t + 1e-6, fps), fps) } else { t }
    }

    /// Moves the playhead to `t` now and the picture as soon as mpv lands there.
    pub fn seek_exact(&mut self, t: f64) {
        let t = t.clamp(0.0, self.dur().max(0.0));
        self.live.show(t);
        let target = self.frame_target(t);
        let Some(p) = self.p() else { return };
        if rune::is_headless() {
            let _ = p.seek_and_wait(target, HEADLESS_WAIT);
        } else {
            p.seek(target, Seek::Exact);
        }
    }

    pub fn toggle_play(&mut self) {
        let Some(p) = self.p() else { return };
        if self.eof && self.paused {
            // At the end: Space plays again from the start, as players do.
            p.seek(0.0, Seek::Exact);
        }
        let base = self.base_speed();
        if self.backward || (self.speed - base).abs() > 1e-6 {
            p.set_backward(false);
            p.set_speed(base);
        }
        p.toggle_pause();
    }

    /// K: stop, back to normal speed and direction.
    pub fn shuttle_stop(&mut self) {
        let Some(p) = self.p() else { return };
        p.set_pause(true);
        p.set_speed(self.base_speed());
        if self.backward {
            p.set_backward(false);
        }
    }

    /// L (forward) and J (backward): play; again in the same direction doubles the speed (≤ 8×).
    pub fn shuttle(&mut self, backward: bool) {
        let Some(p) = self.p() else { return };
        let same = !self.paused && self.backward == backward;
        let speed = if same { (self.speed * 2.0).min(8.0) } else { 1.0 };
        if self.backward != backward {
            p.set_backward(backward);
        }
        p.set_speed(speed);
        p.set_pause(false);
    }

    pub fn frame_step(&mut self, forward: bool) {
        let Some(p) = self.p() else { return };
        if self.backward {
            p.set_backward(false);
        }
        if forward { p.frame_step() } else { p.frame_back_step() }
    }

    pub fn seek_by(&mut self, dt: f64) {
        let t = self.now() + dt;
        self.seek_exact(t);
    }

    /// Home: the selected clip's in point, then the start of the source.
    pub fn seek_to_start(&mut self) {
        let t = self.sel_clip().map_or(0.0, |c| c.start);
        let t = if (self.now() - t).abs() < 1e-3 { 0.0 } else { t };
        self.seek_exact(t);
        self.reveal(t, t);
    }

    /// End: the selected clip's last frame, then the source's.
    pub fn seek_to_end(&mut self) {
        let fps = self.fps_now();
        let back = if fps > 0.0 { 1.0 / fps } else { 0.0 };
        let clip_end = self.sel_clip().map(|c| (c.end - back).max(c.start));
        let last = (self.dur() - back).max(0.0);
        let t = match clip_end {
            Some(t) if (self.now() - t).abs() > 1e-3 => t,
            _ => last,
        };
        self.seek_exact(t);
        self.reveal(t, t);
    }

    /// Ctrl+←/→: the previous or next clip edge.
    pub fn seek_edge(&mut self, forward: bool) {
        let Some(cur) = self.cur else { return };
        let now = self.now();
        let eps = 1e-3;
        let mut edges: Vec<f64> = self.doc.clips.iter().filter(|c| c.source == cur).flat_map(|c| [c.start, c.end]).collect();
        edges.push(0.0);
        edges.push(self.dur());
        if let Some(src) = self.doc.source(cur) {
            edges.extend(src.markers.iter().chain(&src.scenes));
        }
        let t = if forward {
            edges.into_iter().filter(|e| *e > now + eps).fold(f64::INFINITY, f64::min)
        } else {
            edges.into_iter().filter(|e| *e < now - eps).fold(f64::NEG_INFINITY, f64::max)
        };
        if t.is_finite() {
            self.seek_exact(t);
            self.reveal(t, t);
        }
    }

    pub fn toggle_mute(&mut self) {
        self.muted = !self.muted;
        if let Some(p) = &self.player {
            p.set_prop("mute", if self.muted { "yes" } else { "no" });
        }
    }

    pub fn toggle_loop(&mut self) {
        self.loop_clip = !self.loop_clip;
        self.apply_loop();
    }

    /// The speed the preview plays at when nothing shuttles: the selected clip's, so a clip
    /// sounds in the preview as it will in the export.
    pub fn base_speed(&self) -> f64 {
        self.sel_clip().filter(|c| Some(c.source) == self.cur).map_or(1.0, |c| c.speed.clamp(0.25, 4.0))
    }

    /// Tells mpv how the selected clip plays: its A–B loop, its speed (mpv keeps the pitch,
    /// as the export's `atempo` does) and its volume. With no clip: no loop, 1×, full volume.
    pub fn apply_loop(&self) {
        // First: whether a soundtrack's mix plays decides the volume below.
        crate::soundtrack::sync_preview(self);
        let Some(p) = &self.player else { return };
        let clip = self.sel_clip().filter(|c| Some(c.source) == self.cur);
        if !self.backward {
            p.set_speed(self.base_speed());
        }
        // A soundtrack's preview mix has the clip's volume in it already.
        let volume = clip.filter(|_| !crate::soundtrack::active()).map_or(100.0, |c| if c.mute { 0.0 } else { (c.volume * 100.0).clamp(0.0, 200.0) });
        p.set_prop("volume", &format!("{volume:.0}"));
        match clip.filter(|_| self.loop_clip) {
            Some(c) => {
                p.set_prop("ab-loop-a", &format!("{:.6}", c.start));
                p.set_prop("ab-loop-b", &format!("{:.6}", c.end));
            }
            None => {
                p.set_prop("ab-loop-a", "no");
                p.set_prop("ab-loop-b", "no");
            }
        }
    }

    /// The preview's `vf`: the source upright, then the selected clip's crop, turn and
    /// mirrors (no crop while it is adjusted: the whole turned picture shows under the
    /// handles).
    fn preview_vf(&self) -> String {
        let rotation = self.cur_source().and_then(|x| x.info.as_ref()).map_or(0, |i| i.rotation);
        let clip = self.sel_clip().filter(|c| Some(c.source) == self.cur);
        crate::export::preview_vf(rotation, clip, !self.crop_edit)
    }

    pub fn apply_preview_filters(&mut self) {
        let Some(p) = &self.player else { return };
        p.set_prop("vf", &self.preview_vf());
        crate::soundtrack::sync_preview(self);
        if rune::is_headless() {
            // Scripted runs wait for the filter's frame, and read its size (a live window
            // gets it as an event).
            let _ = p.redraw_and_wait(Duration::from_secs(5));
            let (w, h) = (p.get_i64("dwidth").unwrap_or(0) as u32, p.get_i64("dheight").unwrap_or(0) as u32);
            if w > 0 && h > 0 {
                self.video = Some((w, h));
            }
        }
    }

    // ── Gestures and the crop handles ───────────────────────────────────────────────────

    /// A drag that edits the project starts: the whole drag is one undo step.
    pub fn gesture_begin(&mut self) {
        self.history.checkpoint(&self.doc.clone());
    }

    pub fn gesture_end(&mut self) {
        self.history.discard_if_same(&self.doc);
        self.touch();
        crate::soundtrack::sync_preview(self);
    }

    /// Shows or hides the crop handles on the preview.
    pub fn toggle_crop_edit(&mut self) {
        if self.sel_clip().is_none() {
            return;
        }
        self.crop_edit = !self.crop_edit;
        self.crop_drag = None;
        self.apply_preview_filters();
    }

    /// The selected clip's crop (the whole frame when it has none).
    pub fn crop_now(&self) -> project::Crop {
        self.sel_clip().and_then(|c| c.filters.crop).unwrap_or(project::Crop::FULL).clamped()
    }

    pub fn crop_begin(&mut self) {
        self.crop_drag = Some(self.crop_now());
        self.gesture_begin();
    }

    /// A crop handle (`hx`, `hy`: the edges it holds; both 0 = the whole box) moved `(dx, dy)`
    /// fractions of the frame from where the drag began.
    ///
    /// Handles and moves are in the shown (turned, mirrored) picture; the crop itself is kept
    /// in the source frame, as the export applies it before the turn.
    pub fn crop_move(&mut self, hx: i8, hy: i8, dx: f64, dy: f64) {
        let (Some(c0), Some(id)) = (self.crop_drag, self.sel) else { return };
        let Some((vw, vh)) = self.view_frame() else { return };
        let Some(f) = self.sel_clip().map(|c| c.filters.clone()) else { return };
        // The lock is a pixel shape; the crop is in fractions of the frame.
        let ratio = self.crop_aspect.map(|a| a * vh as f64 / vw.max(1) as f64);
        let v0 = f.crop_to_view(c0);
        let v = if hx == 0 && hy == 0 { v0.moved(dx, dy) } else { v0.dragged(hx, hy, dx, dy, ratio) };
        let next = f.crop_from_view(v).clamped();
        if let Some(c) = self.doc.clip_mut(id) {
            c.filters.crop = (!next.is_full()).then_some(next);
        }
    }

    /// The selected clip's picture size after its turn (before its crop), in source pixels.
    pub fn view_frame(&self) -> Option<(u32, u32)> {
        let c = self.sel_clip()?;
        let i = self.doc.source(c.source)?.info.as_ref()?;
        let (w, h) = (i.width.max(1), i.height.max(1));
        Some(if c.filters.swaps_axes() { (h, w) } else { (w, h) })
    }

    /// The selected clip's crop as a rectangle of the shown picture.
    pub fn crop_view(&self) -> project::Crop {
        let c = self.crop_now();
        self.sel_clip().map_or(c, |k| k.filters.crop_to_view(c))
    }

    /// Turns the selected clip a quarter turn (`Ctrl+R`, `Ctrl+Shift+R` the other way).
    pub fn turn_clip(&mut self, clockwise: bool) {
        self.orient_clip(|f| f.turn(clockwise));
    }

    /// Mirrors the selected clip left–right or top–bottom.
    pub fn flip_clip(&mut self, horizontal: bool) {
        self.orient_clip(|f| f.flip(horizontal));
    }

    fn orient_clip(&mut self, f: impl FnOnce(&mut project::Filters)) {
        let Some(id) = self.sel else {
            self.toast(ToastKind::Info, "No clip selected", "Select a clip to turn or mirror it.");
            return;
        };
        self.edit(|d| {
            if let Some(c) = d.clip_mut(id) {
                f(&mut c.filters)
            }
        });
        self.apply_preview_filters();
    }

    /// Gives every clip the selected clip's turn and mirrors (one undo step).
    pub fn orientation_to_all(&mut self) {
        let Some(src) = self.sel_clip().map(|c| c.filters.clone()) else { return };
        let changed = self.edit(|d| {
            for c in &mut d.clips {
                c.filters.rotate = src.rotate;
                c.filters.hflip = src.hflip;
                c.filters.vflip = src.vflip;
            }
        });
        if changed {
            let n = self.doc.clips.len();
            self.toast_undo(ToastKind::Ok, "Turned every clip", format!("{n} clips: {}.", src.orientation_label().to_lowercase()));
        }
    }

    pub fn crop_end(&mut self) {
        if self.crop_drag.take().is_some() {
            self.gesture_end();
        }
    }

    // ── Scrubbing ───────────────────────────────────────────────────────────────────────

    pub fn scrub_start(&mut self, t: f64) {
        if self.p().is_none() {
            self.live.show(t);
            return;
        }
        self.live.scrubbing.store(true, Ordering::Relaxed);
        let was_paused = self.paused;
        if let Some(p) = self.p() {
            p.set_pause(true);
        }
        self.scrub = Some(Scrub { t, was_paused, moved: Instant::now(), exact_sent: false });
        self.scrub_seek(t);
    }

    /// A pointer move: the playhead follows at once, the frame as fast as mpv can seek.
    pub fn scrub_move(&mut self, t: f64) {
        if let Some(s) = &mut self.scrub {
            s.t = t;
            s.moved = Instant::now();
            s.exact_sent = false;
        }
        self.scrub_seek(t);
    }

    fn scrub_seek(&mut self, t: f64) {
        self.live.show(t);
        let t = self.frame_target(t);
        let mode = self.scrub_mode;
        let Some(p) = self.p() else { return };
        if rune::is_headless() {
            // Scripted runs outpace mpv's async seeks: wait for the frame. Never live.
            let _ = p.seek_and_wait(t, HEADLESS_WAIT);
            return;
        }
        match mode {
            ScrubMode::Exact => {
                p.seek(t, Seek::Exact);
                if let Some(s) = &mut self.scrub {
                    s.exact_sent = true;
                }
            }
            ScrubMode::Keyframes => p.seek(t, Seek::Keyframe),
        }
    }

    /// From `poll`: after a rest, land on the exact frame (keyframe mode).
    pub fn scrub_rest(&mut self) {
        let Some(s) = &self.scrub else { return };
        if s.exact_sent || s.moved.elapsed() < SCRUB_REST {
            return;
        }
        let t = self.frame_target(s.t);
        if let Some(p) = self.p() {
            p.seek(t, Seek::Exact);
        }
        if let Some(s) = &mut self.scrub {
            s.exact_sent = true;
        }
    }

    pub fn scrub_end(&mut self, t: f64) {
        let Some(s) = self.scrub.take() else { return };
        self.live.show(t);
        let t = self.frame_target(t);
        let Some(p) = self.p() else {
            self.live.scrubbing.store(false, Ordering::Relaxed);
            return;
        };
        if rune::is_headless() {
            let _ = p.seek_and_wait(t, HEADLESS_WAIT);
            self.live.scrubbing.store(false, Ordering::Relaxed);
            return;
        }
        self.live.releasing.store(true, Ordering::Relaxed);
        p.seek(t, Seek::Exact);
        if !s.was_paused {
            p.set_pause(false);
        }
    }
}

/// An out point on the last frame keeps that frame: the clip runs to the end of the file
/// (`End` then `O` used to drop it).
fn out_point(t: f64, fps: f64, dur: f64) -> f64 {
    if fps > 0.0 && dur > 0.0 && t >= dur - 1.5 / fps { dur } else { t }
}

/// The clip to select after removing `gone` from `order` (clip ids in timeline order): the
/// first one left after the last removed, else the last one left before it.
fn neighbour(order: &[u64], gone: &[u64]) -> Option<u64> {
    let last = gone.iter().filter_map(|id| order.iter().position(|o| o == id)).max()?;
    order.iter().skip(last + 1).find(|o| !gone.contains(o)).or_else(|| order[..last].iter().rev().find(|o| !gone.contains(o))).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved_session(tag: &str) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("hasami-resume-{tag}-{}", std::process::id()));
        let dir = root.join("autosave");
        std::fs::create_dir_all(&dir).unwrap();
        let mut doc = Project::default();
        doc.add_source(root.join("old.mp4"));
        doc.save(&dir.join("current.hasami")).unwrap();
        (root, dir)
    }

    fn set_aside_files(dir: &Path) -> usize {
        std::fs::read_dir(hasami_core::session::dir(dir)).map_or(0, |d| d.count())
    }

    fn fresh_state() -> State {
        State::new(NativeSurface::new(), Arc::new(Live2::new()))
    }

    #[test]
    fn the_last_session_waits_and_resume_brings_it_back() {
        let (root, dir) = saved_session("ask");
        let mut s = fresh_state();
        s.start_session_in(dir.clone(), OnStart::Ask);
        assert!(s.resume.is_some() && s.doc.sources.is_empty() && s.is_home());
        s.resume_session();
        assert!(s.resume.is_none());
        assert_eq!(s.doc.sources.len(), 1);
        assert_eq!(set_aside_files(&dir), 0);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn something_new_starts_fresh_and_keeps_the_last_session() {
        for (tag, what) in [("file", 0), ("link", 1), ("button", 2), ("setting", 3)] {
            let (root, dir) = saved_session(tag);
            let new = root.join("new.mp4");
            std::fs::write(&new, b"x").unwrap();
            let mut s = fresh_state();
            s.start_session_in(dir.clone(), if what == 3 { OnStart::Fresh } else { OnStart::Ask });
            match what {
                0 => s.add_paths(std::slice::from_ref(&new)),
                1 => crate::download::paste(&mut s, "https://example.org/v/1"),
                2 => s.leave_resume(),
                _ => {}
            }
            assert!(s.resume.is_none(), "{tag}");
            assert_eq!(s.doc.sources.len(), usize::from(what == 0), "{tag}");
            assert_eq!(set_aside_files(&dir), 1, "{tag}");
            let kept = s.recent.iter().find(|p| hasami_core::session::is_session(p)).expect(tag).clone();
            assert_eq!(Project::load(&kept).unwrap().sources[0].path, root.join("old.mp4"));
            // Opening it again from Recent: not a named project.
            s.open_project(kept);
            assert!(s.project_path.is_none() && s.doc.sources.len() == 1, "{tag}");
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn a_project_opening_over_unsaved_work_keeps_it_once() {
        let (root, dir) = saved_session("over");
        let mut s = fresh_state();
        // Nothing open: nothing to keep.
        assert!(s.keep_unsaved(&dir));
        assert_eq!(set_aside_files(&dir), 0);
        // Never saved: kept, and listed in Recent. Kept already: not again.
        s.doc.add_source(root.join("a.mp4"));
        assert!(s.keep_unsaved(&dir) && s.keep_unsaved(&dir));
        assert_eq!(set_aside_files(&dir), 1);
        assert_eq!(Project::load(&s.recent[0]).unwrap().sources[0].path, root.join("a.mp4"));
        // A saved project: only what changed since.
        s.project_path = Some(root.join("mine.hasami"));
        s.doc.add_source(root.join("b.mp4"));
        s.dirty = false;
        assert!(s.keep_unsaved(&dir));
        assert_eq!(set_aside_files(&dir), 1);
        s.dirty = true;
        assert!(s.keep_unsaved(&dir));
        assert_eq!(set_aside_files(&dir), 2);
        // It can't be written: the caller must not go on.
        let file = root.join("not-a-folder");
        std::fs::write(&file, b"x").unwrap();
        s.doc.add_source(root.join("c.mp4"));
        assert!(!s.keep_unsaved(&file));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn always_resume_restores_at_once() {
        let (root, dir) = saved_session("always");
        let mut s = fresh_state();
        s.start_session_in(dir, OnStart::Resume);
        assert!(s.resume.is_none() && s.doc.sources.len() == 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ctrl_z_never_takes_an_added_video_out_but_brings_a_removed_one_back() {
        let root = std::env::temp_dir().join(format!("hasami-undo-add-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let (a, b) = (root.join("a.mp4"), root.join("b.mp4"));
        std::fs::write(&a, b"x").unwrap();
        std::fs::write(&b, b"x").unwrap();
        let mut s = fresh_state();
        s.add_paths(std::slice::from_ref(&a));
        let ia = s.doc.sources[0].id;
        assert!(!s.history.can_undo());
        s.edit(|d| {
            d.add_clip(ia, 1.0, 2.0);
        });
        // A folder: its other video arrives.
        s.add_paths(std::slice::from_ref(&root));
        assert_eq!(s.doc.sources.len(), 2);
        for _ in 0..5 {
            s.undo();
        }
        assert_eq!((s.doc.sources.len(), s.doc.clips.len()), (2, 0));
        s.redo();
        assert_eq!(s.doc.clips.len(), 1);
        s.remove_source(ia);
        assert_eq!((s.doc.sources.len(), s.doc.clips.len()), (1, 0));
        s.undo();
        assert_eq!((s.doc.sources.len(), s.doc.clips.len()), (2, 1));
        assert!(s.doc.source(ia).is_some());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn out_on_the_last_frame_takes_it() {
        // 1 s at 30 fps: the last frame starts at 0.9667.
        assert_eq!(out_point(29.0 / 30.0, 30.0, 1.0), 1.0);
        assert_eq!(out_point(1.0, 30.0, 1.0), 1.0);
        assert_eq!(out_point(28.0 / 30.0, 30.0, 1.0), 28.0 / 30.0);
        assert_eq!(out_point(0.5, 0.0, 1.0), 0.5);
    }

    #[test]
    fn drops_keep_files_and_open_folders() {
        let dir = std::env::temp_dir().join(format!("hasami-drop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        for f in ["b.MKV", "a.mp4", "notes.txt", "sub/deep.mp4"] {
            std::fs::write(dir.join(f), b"x").unwrap();
        }
        // A folder gives its videos (one level, sorted); a file stays whatever its name.
        let (got, skipped) = usable_paths(&[dir.clone(), dir.join("notes.txt"), dir.join("gone.mp4")], false);
        assert_eq!(got, vec![dir.join("a.mp4"), dir.join("b.MKV"), dir.join("notes.txt")]);
        assert_eq!(skipped, 1);
        let empty = dir.join("sub2");
        std::fs::create_dir_all(&empty).unwrap();
        assert_eq!(usable_paths(&[empty], false), (Vec::new(), 1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A state with one source of `dur` seconds that is shown (no player, no file).
    fn with_source(dur: f64) -> State {
        let mut s = State::new(rune::NativeSurface::new(), Arc::new(crate::preview::Live2::new()));
        let id = s.doc.add_source(PathBuf::from("/media/long.mkv"));
        s.doc.source_mut(id).unwrap().info = Some(hasami_core::probe::MediaInfo { duration: dur, ..Default::default() });
        s.cur = Some(id);
        s
    }

    fn new_clip_at(s: &mut State, t: f64) -> (f64, f64) {
        s.live.show(t);
        s.add_clip_here();
        let c = s.sel_clip().expect("the new clip is selected");
        (c.start, c.end)
    }

    #[test]
    fn b_makes_a_clip_of_the_setting_centred_on_the_playhead() {
        let mut s = with_source(300.0);
        // 30 s by default, half before and half after.
        assert_eq!(s.x.settings.clip_len(), 30.0);
        assert_eq!(new_clip_at(&mut s, 100.0), (85.0, 115.0));
        // Near the start and the end it slides, it does not shrink.
        assert_eq!(new_clip_at(&mut s, 4.0), (0.0, 30.0));
        assert_eq!(new_clip_at(&mut s, 299.0), (270.0, 300.0));
        // Another length, typed in the field.
        s.submit_clip_length("1:30");
        assert_eq!(s.x.settings.clip_len(), 90.0);
        assert_eq!(s.set.clip_len_bar.text, "90");
        assert_eq!(new_clip_at(&mut s, 150.0), (105.0, 195.0));
        s.submit_clip_length("12.5 s");
        assert_eq!(new_clip_at(&mut s, 150.0), (143.75, 156.25));
        // Nonsense keeps the setting and puts it back in the field.
        s.set.clip_len_bar.replace_text("abc");
        s.submit_clip_length("abc");
        assert_eq!(s.x.settings.clip_len(), 12.5);
        assert_eq!(s.set.clip_len_bar.text, "12.5");
        s.submit_clip_length("0");
        assert_eq!(s.x.settings.clip_len(), 12.5);
    }

    #[test]
    fn analysis_looks_inside_the_selected_clips_or_the_marked_range() {
        let mut s = with_source(300.0);
        let cur = s.cur.unwrap();
        // Nothing selected, nothing marked: the whole source.
        assert!(crate::analysis::analysis_range(&s).is_empty());
        // An in point waiting, the playhead 20 s later: that stretch. Too close: nothing.
        s.pending_in = Some(100.0);
        s.live.show(120.0);
        assert_eq!(crate::analysis::analysis_range(&s), vec![(100.0, 120.0)]);
        s.live.show(100.2);
        assert!(crate::analysis::analysis_range(&s).is_empty());
        s.live.show(90.0);
        assert!(crate::analysis::analysis_range(&s).is_empty());
        // A selected clip wins.
        s.pending_in = None;
        let id = s.doc.add_clip(cur, 40.0, 70.0).unwrap();
        s.select(Some(id));
        assert_eq!(crate::analysis::analysis_range(&s), vec![(40.0, 70.0)]);
        // More selected clips: one range each, overlapping ones joined.
        let b = s.doc.add_clip(cur, 200.0, 230.0).unwrap();
        let c = s.doc.add_clip(cur, 60.0, 90.0).unwrap();
        s.also = vec![b, c];
        assert_eq!(crate::analysis::analysis_range(&s), vec![(40.0, 90.0), (200.0, 230.0)]);
        s.select(None);
        assert!(crate::analysis::analysis_range(&s).is_empty());
    }

    #[test]
    fn made_clips_skip_duplicates_and_show_selects_them() {
        let mut s = with_source(300.0);
        let cur = s.cur.unwrap();
        let sel = s.doc.add_clip(cur, 40.0, 70.0).unwrap();
        s.select(Some(sel));
        // Centres: a 30 s clip can't hold three clip lengths.
        s.toasts.clear();
        crate::analysis::representative_centres(&mut s);
        assert!(s.toasts.iter().any(|t| t.title.contains("too short for scene centres")));
        assert_eq!(s.doc.clips.len(), 1);
        // A clip equal to the selected one (within 0.1 s) is not added again; a new one is.
        let made = crate::analysis::add_fresh_for_test(&mut s, cur, &[(40.05, 69.95), (100.0, 130.0)]);
        assert_eq!(made.len(), 1);
        assert_eq!(s.doc.clips.len(), 2);
        let again = crate::analysis::add_fresh_for_test(&mut s, cur, &[(100.0, 130.0)]);
        assert!(again.is_empty());
        s.show_clips(&[sel, made[0]]);
        assert_eq!(s.sel, Some(sel));
        assert_eq!(s.also, vec![made[0]]);
    }

    #[test]
    fn clip_this_scene_selects_the_new_clip_and_never_makes_it_twice() {
        let mut s = with_source(300.0);
        let cur = s.cur.unwrap();
        // Read all the way (no sound): three looks, so 100 and 110 s are scene cuts. No scan.
        let soft = &mut s.media.entry(cur).or_default().soft;
        soft.ranges = vec![(0.0, 300.0)];
        soft.frames = hasami_core::sceneclip::synthetic_frames((0.0, 300.0), 5.0, &[(0.0, 0.1), (100.0, 0.5), (110.0, 0.9)]);
        // The scene 110–300 is longer than the longest scene clip (60): 60 s centred on the playhead.
        s.live.show(200.0);
        crate::analysis::clip_this_scene(&mut s);
        let c = s.sel_clip().expect("the new clip is selected");
        assert_eq!((c.start, c.end), (170.0, 230.0));
        // A pause at 185 (ending at 186): the clip starts there instead.
        s.media.get_mut(&cur).unwrap().soft.edges = vec![hasami_core::sceneclip::Soft { start: 186.0, end: 185.0, strength: 0.8, kind: hasami_core::sceneclip::EdgeKind::Pause }];
        s.live.show(201.0);
        crate::analysis::clip_this_scene(&mut s);
        assert_eq!(s.sel_clip().map(|c| (c.start, c.end)), Some((186.0, 246.0)));
        // Shift+G: the whole scene.
        crate::analysis::clip_whole_scene(&mut s);
        assert_eq!(s.sel_clip().map(|c| (c.start, c.end)), Some((110.0, 300.0)));
        // The scene 100–110 fits whole.
        s.live.show(105.0);
        crate::analysis::clip_this_scene(&mut s);
        let c = s.sel_clip().unwrap();
        assert_eq!((c.start, c.end), (100.0, 110.0));
        // Again: no second clip, the existing one is selected.
        s.select(None);
        crate::analysis::clip_this_scene(&mut s);
        assert_eq!(s.doc.clips.len(), 4);
        assert_eq!(s.sel_clip().map(|c| c.start), Some(100.0));
    }

    #[test]
    fn g_with_no_cut_in_five_minutes_makes_the_max_clip_and_says_so() {
        let mut s = with_source(700.0);
        let cur = s.cur.unwrap();
        // 5 minutes each side of 350 s were read: no cut.
        let soft = &mut s.media.entry(cur).or_default().soft;
        soft.ranges = vec![(50.0, 650.0)];
        soft.frames = hasami_core::sceneclip::synthetic_frames((50.0, 650.0), 2.0, &[(50.0, 0.3)]);
        s.live.show(350.0);
        s.toasts.clear();
        crate::analysis::clip_this_scene(&mut s);
        let c = s.sel_clip().expect("a clip was made");
        assert_eq!((c.start, c.end), (320.0, 380.0));
        assert!(s.toasts.iter().any(|t| t.title.starts_with("No scene cut near")), "{:?}", s.toasts.iter().map(|t| &t.title).collect::<Vec<_>>());
        // Near the start the clip slides in; the playhead stays inside it.
        s.select(None);
        let soft = &mut s.media.get_mut(&cur).unwrap().soft;
        soft.ranges = vec![(0.0, 330.0)];
        soft.frames = hasami_core::sceneclip::synthetic_frames((0.0, 330.0), 2.0, &[(0.0, 0.3)]);
        s.live.show(30.0);
        // 0 is the start of the source (that side is closed); 300 s past 30 were read, no cut.
        crate::analysis::clip_this_scene(&mut s);
        assert_eq!(s.sel_clip().map(|c| (c.start, c.end)), Some((0.0, 60.0)));
    }

    #[test]
    fn g_again_at_the_same_spot_goes_on_and_elsewhere_starts_over() {
        use std::sync::atomic::Ordering;
        let mut s = with_source(700.0);
        let cur = s.cur.unwrap();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let search = |cancel: &std::sync::Arc<std::sync::atomic::AtomicBool>, token| crate::analysis::Scan { frac: 0.3, cancel: cancel.clone(), then: crate::analysis::Then::Here(350.0, false), token, window: Some((305.0, 395.0)) };
        s.media.entry(cur).or_default().scan = Some(search(&cancel, 7));
        // The playhead moved 0.5 s, then to 380 s (inside the 305–395 s being read): same search.
        for t in [350.5, 380.0] {
            s.live.show(t);
            crate::analysis::clip_this_scene(&mut s);
            let sc = s.media.get(&cur).unwrap().scan.as_ref().expect("still searching");
            assert_eq!(sc.token, 7);
            assert!(!cancel.load(Ordering::SeqCst));
        }
        // Somewhere else: the old search is stopped (and with no ffmpeg here, nothing replaces it).
        s.live.show(600.0);
        crate::analysis::clip_this_scene(&mut s);
        assert!(cancel.load(Ordering::SeqCst), "the old search was cancelled");
        assert!(s.media.get(&cur).unwrap().scan.as_ref().is_none_or(|sc| sc.token != 7));
    }

    #[test]
    fn toasts_stay_long_enough_to_read_and_are_kept_in_the_list() {
        // A hint 5–12 s by its length, a warning longer, an error longest.
        assert!(toast_secs(ToastKind::Info, "No black bars found", "") >= 5);
        let long = "Looked 5 minutes each side. The clip is the Longest scene clip, centred on the playhead.";
        let (short, longer) = (toast_secs(ToastKind::Info, "Nothing to split", ""), toast_secs(ToastKind::Info, "No scene cut near the playhead", long));
        assert!(longer > short && longer <= 12, "{short} {longer}");
        assert!(toast_secs(ToastKind::Warn, "x", "y") >= 10);
        assert!(toast_secs(ToastKind::Error, "x", "y") >= 15);
        assert!(toast_secs(ToastKind::Info, &"w".repeat(2000), "") <= 12);
        assert!(toast_secs(ToastKind::Error, &"w".repeat(2000), "") <= 30);
        let mut s = with_source(60.0);
        s.toast(ToastKind::Info, "No black bars found", "The picture fills the frame.");
        s.toast(ToastKind::Error, "Scene detection failed", "boom");
        assert_eq!((s.messages.len(), s.unread), (2, 2));
        // The toasts pass; the messages stay, and opening the list reads them.
        s.toasts.clear();
        s.open_messages();
        assert_eq!((s.sheet, s.unread, s.messages.len()), (Sheet::Messages, 0, 2));
        assert_eq!(s.messages[0].title, "No black bars found");
        for i in 0..60 {
            s.toast(ToastKind::Info, format!("m{i}"), "");
        }
        assert_eq!(s.messages.len(), 40);
        assert_eq!(s.messages.last().map(|m| m.title.as_str()), Some("m59"));
    }

    #[test]
    fn the_same_toast_twice_is_one_with_a_count() {
        let mut s = with_source(60.0);
        s.toast(ToastKind::Info, "Nothing to split", "Put the playhead inside a clip first.");
        s.toast(ToastKind::Info, "Nothing to split", "Put the playhead inside a clip first.");
        s.toast(ToastKind::Info, "Nothing to split", "Put the playhead inside a clip first.");
        assert_eq!(s.toasts.len(), 1);
        assert_eq!(s.toasts[0].count, 3);
        assert_eq!((s.messages.len(), s.messages[0].count, s.unread), (1, 3, 1));
        // Another message in between: the list gets a new line, the toast still up counts on.
        s.toast(ToastKind::Warn, "Using x264", "");
        s.toast(ToastKind::Info, "Nothing to split", "Put the playhead inside a clip first.");
        assert_eq!((s.toasts.len(), s.messages.len(), s.toasts[0].count), (2, 3, 4));
    }

    #[test]
    fn a_toasts_undo_works_only_until_the_next_edit() {
        let (mut s, [a, ..]) = three_clips();
        s.select(Some(a));
        s.delete_selected();
        s.toast_undo(ToastKind::Info, "Deleted a clip", "");
        let t = s.toasts.last().unwrap();
        assert!(s.can_undo_toast(t));
        // Any later step makes the button wrong: it would undo something else.
        s.edit(|d| d.crossfade = 1.0);
        assert!(!s.can_undo_toast(s.toasts.last().unwrap()));
    }

    #[test]
    fn same_search_is_near_or_inside_the_window() {
        use crate::analysis::same_search;
        assert!(same_search(100.0, None, 100.9));
        assert!(!same_search(100.0, None, 101.5));
        assert!(same_search(100.0, Some((55.0, 145.0)), 140.0));
        assert!(!same_search(100.0, Some((55.0, 145.0)), 146.0));
    }

    /// Three clips of the shown source (10–20, 30–40, 50–60 s) and their ids.
    fn three_clips() -> (State, [u64; 3]) {
        let mut s = with_source(300.0);
        let cur = s.cur.unwrap();
        let ids = [(10.0, 20.0), (30.0, 40.0), (50.0, 60.0)].map(|(a, b)| s.doc.add_clip(cur, a, b).unwrap());
        (s, ids)
    }

    fn starts(s: &State) -> Vec<f64> {
        s.doc.clips.iter().map(|c| c.start).collect()
    }

    #[test]
    fn the_neighbour_is_the_next_clip_else_the_previous() {
        assert_eq!(neighbour(&[1, 2, 3], &[2]), Some(3));
        assert_eq!(neighbour(&[1, 2, 3], &[3]), Some(2));
        assert_eq!(neighbour(&[1, 2, 3], &[1, 2]), Some(3));
        assert_eq!(neighbour(&[1, 2, 3], &[2, 3]), Some(1));
        assert_eq!(neighbour(&[1, 2, 3], &[1, 3]), Some(2));
        assert_eq!(neighbour(&[1, 2, 3], &[1, 2, 3]), None);
        assert_eq!(neighbour(&[], &[9]), None);
    }

    #[test]
    fn ctrl_w_closes_like_a_tab_and_ctrl_shift_t_reopens() {
        let (mut s, [a, b, c]) = three_clips();
        // The middle one: the next is selected.
        s.select(Some(b));
        s.close_selected();
        assert_eq!(starts(&s), vec![10.0, 50.0]);
        assert_eq!(s.sel, Some(c));
        // The last one: the previous is selected.
        s.close_selected();
        assert_eq!(s.sel, Some(a));
        // Back, newest first, in their old places, and selected.
        s.reopen_closed();
        assert_eq!((starts(&s), s.sel), (vec![10.0, 50.0], Some(c)));
        s.reopen_closed();
        assert_eq!((starts(&s), s.sel), (vec![10.0, 30.0, 50.0], Some(b)));
        // Nothing left to bring back.
        s.toasts.clear();
        s.reopen_closed();
        assert_eq!(s.doc.clips.len(), 3);
        assert!(s.toasts.iter().any(|t| t.title == "No closed clips"));
        // The last of all: nothing is left to select.
        s.select(Some(a));
        s.close_selected();
        assert_eq!(s.sel, Some(b));
    }

    #[test]
    fn closing_several_clips_is_one_step_and_one_reopen() {
        let (mut s, [a, b, c]) = three_clips();
        s.select(Some(a));
        s.also = vec![b];
        s.close_selected();
        assert_eq!((starts(&s), s.sel), (vec![50.0], Some(c)));
        s.undo();
        assert_eq!(s.doc.clips.len(), 3, "one undo step");
        // After the undo they are back already: reopening skips them instead of doubling them.
        s.toasts.clear();
        s.reopen_closed();
        assert_eq!(s.doc.clips.len(), 3);
        s.select(Some(a));
        s.also = vec![b];
        s.close_selected();
        s.reopen_closed();
        assert_eq!((starts(&s), s.sel, s.also.clone()), (vec![10.0, 30.0, 50.0], Some(a), vec![b]));
        // Closing the only clips left selects nothing.
        s.select(Some(a));
        s.also = vec![b, c];
        s.close_selected();
        assert!(s.doc.clips.is_empty() && s.sel.is_none());
    }

    #[test]
    fn delete_can_be_reopened_too() {
        let (mut s, [_, b, c]) = three_clips();
        s.select(Some(b));
        s.delete_selected();
        assert_eq!(s.sel, Some(c), "Delete goes on to the next clip");
        assert_eq!(s.now(), 50.0, "and the playhead to its start");
        s.reopen_closed();
        assert_eq!((starts(&s), s.sel), (vec![10.0, 30.0, 50.0], Some(b)));
    }

    #[test]
    fn delete_reviews_the_next_clip_or_the_previous_after_the_last() {
        let (mut s, [a, b, c]) = three_clips();
        // The last one: the previous.
        s.select(Some(c));
        s.delete_selected();
        assert_eq!((s.sel, s.now()), (Some(b), 30.0));
        // A group from the start: the first one left.
        s.reopen_closed();
        s.select(Some(a));
        s.also = vec![b];
        s.delete_selected();
        assert_eq!((s.sel, s.now()), (Some(c), 50.0));
        // Nothing left: nothing selected, the playhead stays.
        s.delete_selected();
        assert_eq!((s.sel, s.doc.clips.len()), (None, 0));
    }

    #[test]
    fn ctrl_tab_walks_the_clips_round_and_round() {
        let (mut s, [a, b, c]) = three_clips();
        s.select(Some(a));
        s.step_clip(true);
        assert_eq!(s.sel, Some(b));
        s.step_clip(true);
        s.step_clip(true);
        assert_eq!(s.sel, Some(a), "wraps past the last");
        s.step_clip(false);
        assert_eq!(s.sel, Some(c), "and back past the first");
    }

    #[test]
    fn a_clip_never_outgrows_a_short_source() {
        let mut s = with_source(12.0);
        assert_eq!(new_clip_at(&mut s, 6.0), (0.0, 12.0));
    }

    #[test]
    fn file_uris_escape_everything_odd() {
        let u = crate::export::file_uri(Path::new("/v/My clip #1 (50%) è.mp4"));
        assert_eq!(u, "file:///v/My%20clip%20%231%20%2850%25%29%20%C3%A8.mp4");
    }
}
