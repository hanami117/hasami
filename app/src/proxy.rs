//! Playback in the sequence timeline and the grid editor: a small, quick render of the whole
//! sequence or grid (the *proxy*) made with the export's own filtergraph (`encode::Proxy`:
//! order, trims, transitions, size match, layout, length and sound modes, soundtracks),
//! played by a player of its own. One [`Preview`] per editor ([`Kind`]).
//!
//! - **Made once per state of the sequence or grid.** The file is keyed by everything that
//!   changes the picture or the sound (`Proxy::key`) and kept in `~/.cache/hasami/sequence/`
//!   or `~/.cache/hasami/grid/` (they count in the cache limit and Clear cache); the last
//!   [`KEEP`] stay, so Undo and going back to an earlier choice play at once.
//! - **"Loudest cell"** is measured before the render as the export does it (each clip's
//!   loudness, `encode::grid_follow`); the switches are kept next to the file.
//! - **Debounced and cancelled.** A change waits [`QUIET`] before ffmpeg starts; a newer change
//!   kills the run that is going (its part file is removed).
//! - **A player of its own.** Another libmpv instance with its own surface and `Live2`, so
//!   the workspace's player, its loop, filters and soundtrack preview never see the proxy. It
//!   starts with the first proxy and stops when the editor closes. Never headless (scenes
//!   may load one with [`load_headless`]).
//! - While the file is being made the preview shows stills at the playhead and the progress;
//!   Space then plays as soon as the file is ready.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hasami_core::encode::{self, PROXY_W, Proxy};
use hasami_media::{Options, Player, PlayerEvent, Seek};
use rune::NativeSurface;

use crate::preview::Live2;
use crate::state::State;

/// Proxies kept in the cache folder (the newest; older ones go).
const KEEP: usize = 8;
/// Quiet time after the last change before a render starts.
const QUIET: Duration = Duration::from_millis(350);

/// Which editor a proxy plays in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Sequence,
    Grid,
}

impl Kind {
    /// The cache folder's name.
    fn folder(self) -> &'static str {
        match self {
            Kind::Sequence => "sequence",
            Kind::Grid => "grid",
        }
    }

    /// The editor's key prefix and log name.
    pub fn prefix(self) -> &'static str {
        match self {
            Kind::Sequence => "sq",
            Kind::Grid => "gr",
        }
    }
}

/// The proxy's state, in each editor's clock (`State::seq.tl.pv`, `State::grid_ed.tl.pv`).
pub struct Preview {
    pub kind: Kind,
    /// The playhead and its timecodes for the timeline (moved by the proxy's player).
    pub live: Arc<Live2>,
    /// The proxy's frames.
    pub surface: NativeSurface,
    player: Option<Player>,
    /// The key of the proxy the timeline shows now, and its length.
    pub want: Option<String>,
    pub secs: f64,
    /// The key of the file loaded in the player.
    pub loaded: Option<String>,
    /// While the proxy is being made: how far, 0–1.
    pub progress: Option<f32>,
    /// It waits for subtitles to be copied out of a video.
    pub reading: bool,
    /// The last render failed: why.
    pub error: Option<String>,
    pub paused: bool,
    pub eof: bool,
    pub speed: f64,
    pub backward: bool,
    /// Space was pressed while the file was being made: play when it lands.
    pub play_when_ready: bool,
    /// "Loudest cell": when the sound switches to which cell, once measured.
    pub switches: Vec<(f64, usize)>,
    /// The preview's size in pixels at the last view.
    pub stage_px: Cell<Option<[u32; 2]>>,
    round: Arc<AtomicU64>,
    child: Arc<Mutex<Option<Child>>>,
}

impl Preview {
    pub fn new(kind: Kind) -> Self {
        Preview {
            kind,
            live: Arc::new(Live2::new()),
            surface: NativeSurface::new(),
            player: None,
            want: None,
            secs: 0.0,
            loaded: None,
            progress: None,
            reading: false,
            error: None,
            paused: true,
            eof: false,
            speed: 1.0,
            backward: false,
            play_when_ready: false,
            switches: vec![],
            stage_px: Cell::new(None),
            round: Arc::new(AtomicU64::new(0)),
            child: Arc::new(Mutex::new(None)),
        }
    }
}

impl std::fmt::Debug for Preview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Preview").field("kind", &self.kind).field("want", &self.want).field("loaded", &self.loaded).field("progress", &self.progress).finish()
    }
}

impl Preview {
    /// The player shows the sequence as it is now.
    pub fn ready(&self) -> bool {
        self.want.is_some() && self.loaded == self.want && self.player.is_some()
    }

    pub fn playing(&self) -> bool {
        self.ready() && !self.paused
    }

    /// A player event; true when the view changes.
    fn apply(&mut self, ev: PlayerEvent) -> bool {
        match ev {
            PlayerEvent::Pause(p) => std::mem::replace(&mut self.paused, p) != p,
            PlayerEvent::Eof(e) => std::mem::replace(&mut self.eof, e) != e,
            PlayerEvent::Speed(v) => std::mem::replace(&mut self.speed, v) != v,
            PlayerEvent::Backward(b) => std::mem::replace(&mut self.backward, b) != b,
            PlayerEvent::Error(e) => {
                hasami_core::log::warn(format!("{} preview: {e}", self.kind.folder()));
                self.error = Some(e);
                self.loaded = None;
                true
            }
            _ => false,
        }
    }

    /// Stops the run that is going (if any) and forgets its result.
    fn cancel(&self) {
        self.round.fetch_add(1, Ordering::SeqCst);
        if let Some(mut c) = self.child.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    /// The editor closed: the render stops, the player goes.
    pub fn close(&mut self) {
        self.cancel();
        self.player = None;
        self.switches.clear();
        self.loaded = None;
        self.want = None;
        self.progress = None;
        self.play_when_ready = false;
        self.paused = true;
        self.live.playing.store(false, Ordering::Relaxed);
    }
}

fn dir(kind: Kind) -> PathBuf {
    hasami_core::paths::cache_dir().join(kind.folder())
}

fn stamp(p: &Path) -> String {
    std::fs::metadata(p).map(|m| format!("{}:{:?}", m.len(), m.modified().ok())).unwrap_or_default()
}

/// The editor's preview.
pub fn pv(s: &State, kind: Kind) -> &Preview {
    match kind {
        Kind::Sequence => &s.seq.tl.pv,
        Kind::Grid => &s.grid_ed.tl.pv,
    }
}

pub fn pv_mut(s: &mut State, kind: Kind) -> &mut Preview {
    match kind {
        Kind::Sequence => &mut s.seq.tl.pv,
        Kind::Grid => &mut s.grid_ed.tl.pv,
    }
}

/// The editor shows.
pub fn is_open(s: &State, kind: Kind) -> bool {
    match kind {
        Kind::Sequence => s.seq.open.is_some(),
        Kind::Grid => s.grid_ed.open.is_some(),
    }
}

/// The export's target as the editors preview it.
fn target(s: &State) -> Option<hasami_core::targets::Target> {
    let id = s.cut.export_with.clone().unwrap_or_else(|| s.doc.target.clone());
    crate::export::preset_target(s, &id)
}

/// The proxy of what the editor shows: the playing clips of the sequence (its joins and the
/// soundtrack under it), or the grid as the export makes it, with the export's target.
pub fn job(s: &State, kind: Kind) -> Option<Proxy> {
    match kind {
        Kind::Sequence => {
            let clips = s.doc.sequence();
            let ids: Vec<u64> = clips.iter().map(|c| c.id).collect();
            let jobs: Vec<encode::ClipJob> = clips.iter().filter_map(|c| crate::export::clip_job(s, c)).collect();
            if jobs.is_empty() || jobs.len() != clips.len() {
                return None;
            }
            let t = target(s)?;
            let under = if jobs.len() > 1 { s.doc.soundtrack.as_ref() } else { None };
            Proxy::new(&t, &jobs, &s.doc.joins(&ids), under, PROXY_W).ok()
        }
        Kind::Grid => {
            let (clips, g) = crate::export::grid_export(s)?;
            let t = target(s)?;
            Proxy::grid(&t, &clips, &g, s.doc.soundtrack.as_ref(), PROXY_W).ok()
        }
    }
}

/// Brings both editors' proxies in line with the project. Cheap; never blocks.
pub fn sync(s: &mut State) {
    sync_kind(s, Kind::Sequence);
    sync_kind(s, Kind::Grid);
}

/// Brings the proxy in line with what the editor shows: nothing when it is the same, the
/// cached file when there is one, else a render after a quiet moment.
fn sync_kind(s: &mut State, kind: Kind) {
    if !is_open(s, kind) {
        return;
    }
    let Some(p) = job(s, kind) else {
        let pv = pv_mut(s, kind);
        pv.cancel();
        pv.want = None;
        pv.progress = None;
        return;
    };
    let key = p.key(stamp);
    if pv(s, kind).want.as_deref() == Some(&key) {
        return;
    }
    {
        let pv = pv_mut(s, kind);
        pv.cancel();
        pv.want = Some(key.clone());
        pv.secs = p.secs;
        pv.reading = false;
        pv.error = None;
        pv.switches.clear();
        // The old file no longer shows the edit: hold it still.
        if let Some(pl) = &pv.player {
            if !pv.paused {
                pv.play_when_ready = true;
            }
            pl.set_pause(true);
        }
    }
    let file = dir(kind).join(format!("{key}.mkv"));
    if file.exists() {
        pv_mut(s, kind).progress = None;
        // Newest first for the pruning.
        if let Ok(f) = std::fs::File::options().append(true).open(&file) {
            let _ = f.set_modified(std::time::SystemTime::now());
        }
        pv_mut(s, kind).switches = read_switches(&file);
        load(s, kind, &key, &file);
        return;
    }
    if rune::is_headless() {
        // Scenes show the rendering state; tests render on their own.
        pv_mut(s, kind).progress = Some(0.0);
        return;
    }
    let (Some(app), Some(ffmpeg)) = (s.handle.clone(), s.tools.ffmpeg.clone()) else { return };
    let slot = pv_mut(s, kind);
    slot.progress = Some(0.0);
    let round = slot.round.load(Ordering::SeqCst);
    let (rounds, child) = (slot.round.clone(), slot.child.clone());
    let _ = std::thread::Builder::new().name(format!("hasami-{}-proxy", kind.prefix())).spawn(move || {
        std::thread::sleep(QUIET);
        if rounds.load(Ordering::SeqCst) != round {
            return;
        }
        let k2 = key.clone();
        let app2 = app.clone();
        let (k3, app3) = (key.clone(), app.clone());
        let made = render(&ffmpeg, kind, p, &key, round, &rounds, &child, move |f| {
            let k = k2.clone();
            app2.update_if(move |s: &mut State, tx| {
                let pv = pv_mut(s, kind);
                if pv.want.as_deref() != Some(&k) {
                    return false;
                }
                let was = pv.progress.map_or(-1, |x| (x * 100.0) as i32);
                let read = std::mem::replace(&mut pv.reading, false);
                pv.progress = Some(f);
                tx.instant();
                read || (f * 100.0) as i32 != was
            });
        }, move || {
            let k = k3.clone();
            app3.update_if(move |s: &mut State, tx| {
                let pv = pv_mut(s, kind);
                if pv.want.as_deref() != Some(&k) {
                    return false;
                }
                tx.instant();
                !std::mem::replace(&mut pv.reading, true)
            });
        });
        if rounds.load(Ordering::SeqCst) != round {
            return;
        }
        app.update(move |s: &mut State, tx| {
            tx.instant();
            if pv(s, kind).want.as_deref() != Some(&key) {
                return;
            }
            pv_mut(s, kind).progress = None;
            match made {
                Ok((file, switches)) => {
                    pv_mut(s, kind).switches = switches;
                    load(s, kind, &key, &file);
                }
                Err(e) => {
                    hasami_core::log::warn(format!("{} preview: {e}", kind.folder()));
                    pv_mut(s, kind).error = Some(e);
                }
            }
        });
    });
}

/// The "Loudest cell" switches kept next to a proxy file.
fn switches_file(file: &Path) -> PathBuf {
    file.with_extension("switches.json")
}

fn read_switches(file: &Path) -> Vec<(f64, usize)> {
    std::fs::read_to_string(switches_file(file)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// A clip's loudness curve for "Loudest cell" (`encode::loudness_args`); empty when it can't
/// be read or the run was cancelled.
fn loudness(ffmpeg: &Path, c: &encode::ClipJob, round: u64, rounds: &AtomicU64, child: &Mutex<Option<Child>>) -> Vec<(f64, f64)> {
    if !c.has_audio() || rounds.load(Ordering::SeqCst) != round {
        return vec![];
    }
    let Ok(mut ch) = Command::new(ffmpeg).args(encode::loudness_args(c)).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else { return vec![] };
    let out = ch.stdout.take();
    *child.lock().unwrap_or_else(|e| e.into_inner()) = Some(ch);
    let mut curve = encode::Curve::default();
    if let Some(o) = out {
        use std::io::BufRead;
        for line in std::io::BufReader::new(o).lines().map_while(Result::ok) {
            curve.line(&line);
        }
    }
    if let Some(mut ch) = child.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = ch.wait();
    }
    curve.points
}

/// Makes the proxy file: "Loudest cell" measured first (the first tenth of the progress),
/// then ffmpeg with the export's graph, its progress reported as it goes (`reading`: it waits
/// for subtitles to be copied out of a video first). Each run writes its
/// own part file; the rename is the claim. Returns the file and the measured switches.
#[allow(clippy::too_many_arguments)]
pub fn render(ffmpeg: &Path, kind: Kind, mut p: Proxy, key: &str, round: u64, rounds: &AtomicU64, child: &Mutex<Option<Child>>, progress: impl Fn(f32), reading: impl Fn()) -> Result<(PathBuf, Vec<(f64, usize)>), String> {
    let span = if p.needs_follow() {
        let clips = p.clips().to_vec();
        let n = clips.len().max(1);
        let curves: Vec<Vec<(f64, f64)>> = clips
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let v = loudness(ffmpeg, c, round, rounds, child);
                progress(0.1 * (i + 1) as f32 / n as f32);
                v
            })
            .collect();
        if rounds.load(Ordering::SeqCst) != round {
            return Err("cancelled".to_string());
        }
        p.follow(|j| curves.get(j).cloned().unwrap_or_default());
        (0.1, 0.9)
    } else {
        (0.0, 1.0)
    };
    let d = dir(kind);
    std::fs::create_dir_all(&d).map_err(|e| format!("Can't make {}: {e}", d.display()))?;
    let out = d.join(format!("{key}.mkv"));
    let work = d.join(format!("work-{key}-{round}"));
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let part = d.join(format!("{key}.{round}.part.mkv"));
    let r = (|| {
        let ready = hasami_core::subcache::prepare(ffmpeg, p.clips_mut(), &work, &|| rounds.load(Ordering::SeqCst) != round, &reading);
        if !ready {
            return Err("cancelled".to_string());
        }
        let args = p.args(&work, &part)?;
        let mut c = Command::new(ffmpeg).args(&args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("Can't run ffmpeg: {e}"))?;
        let stdout = c.stdout.take();
        let stderr = c.stderr.take();
        {
            let mut slot = child.lock().unwrap_or_else(|e| e.into_inner());
            if rounds.load(Ordering::SeqCst) != round {
                let _ = c.kill();
                let _ = c.wait();
                return Err("cancelled".to_string());
            }
            *slot = Some(c);
        }
        let err = std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut e) = stderr {
                let _ = std::io::Read::read_to_string(&mut e, &mut text);
            }
            text
        });
        if let Some(o) = stdout {
            use std::io::BufRead;
            for line in std::io::BufReader::new(o).lines().map_while(Result::ok) {
                if let Some(t) = hasami_core::jobs::progress_seconds(&line)
                    && p.secs > 0.0
                {
                    progress(span.0 + span.1 * (t / p.secs).clamp(0.0, 1.0) as f32);
                }
            }
        }
        let status = child.lock().unwrap_or_else(|e| e.into_inner()).take().map(|mut c| c.wait());
        let text = err.join().unwrap_or_default();
        match status {
            Some(Ok(st)) if st.success() => Ok(()),
            // Killed by a newer change.
            None => Err("cancelled".to_string()),
            _ => Err(text.lines().last().unwrap_or("ffmpeg failed").trim().to_string()),
        }
    })();
    let _ = std::fs::remove_dir_all(&work);
    if let Err(e) = r {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    let switches = p.switches().to_vec();
    if !switches.is_empty() {
        let _ = std::fs::write(switches_file(&out), serde_json::to_string(&switches).unwrap_or_default());
    }
    std::fs::rename(&part, &out).map_err(|e| e.to_string())?;
    prune(&d);
    Ok((out, switches))
}

/// Keeps the newest [`KEEP`] proxies.
fn prune(d: &Path) {
    let Ok(rd) = std::fs::read_dir(d) else { return };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = rd
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "mkv") && !e.file_name().to_string_lossy().contains(".part"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    for (_, p) in files.into_iter().skip(KEEP) {
        let _ = std::fs::remove_file(switches_file(&p));
        let _ = std::fs::remove_file(p);
    }
}

/// Loads the proxy `file` (key `key`) in the editor's player at the playhead, starting the
/// player first if needed.
fn load(s: &mut State, kind: Kind, key: &str, file: &Path) {
    if rune::is_headless() {
        return;
    }
    if pv(s, kind).player.is_none() {
        let Some(app) = s.handle.clone() else { return };
        let live = pv(s, kind).live.clone();
        let events: hasami_media::EventSink = Box::new(move |ev: PlayerEvent| match &ev {
            PlayerEvent::Time(t) => {
                live.on_time(*t);
                if live.page.swap(false, Ordering::Relaxed) {
                    let t = *t;
                    app.update_if(move |s: &mut State, tx| {
                        tx.instant();
                        crate::ui::tlkit::follow(s, kind, t)
                    });
                }
            }
            _ => {
                match &ev {
                    PlayerEvent::Duration(d) => live.set_duration(*d),
                    PlayerEvent::Fps(f) => live.set_fps(*f),
                    PlayerEvent::Pause(p) => live.playing.store(!*p, Ordering::Relaxed),
                    PlayerEvent::Restart if live.releasing.swap(false, Ordering::Relaxed) => live.scrubbing.store(false, Ordering::Relaxed),
                    _ => {}
                }
                let ev = ev.clone();
                app.update_if(move |s: &mut State, tx| {
                    tx.instant();
                    pv_mut(s, kind).apply(ev)
                });
            }
        });
        let pvr = pv(s, kind);
        let frames = crate::preview::frame_sink(pvr.surface.clone(), pvr.live.clone());
        let mut opts = Options::default();
        if s.x.settings.hwdec && std::env::var_os("HASAMI_HWDEC").is_none() {
            opts.hwdec = "auto-copy".into();
        }
        match Player::new(opts, frames, events) {
            Ok(p) => pv_mut(s, kind).player = Some(p),
            Err(e) => {
                pv_mut(s, kind).error = Some(format!("The preview can't start: {e}"));
                return;
            }
        }
    }
    let muted = s.muted;
    let pv = pv_mut(s, kind);
    play_file(pv, key, file, muted);
}

/// Loads `file` in the preview's player at the playhead.
fn play_file(pv: &mut Preview, key: &str, file: &Path, muted: bool) {
    let Some(pl) = &pv.player else { return };
    if let Some([w, h]) = pv.stage_px.get() {
        pl.set_box(w, h);
    }
    pl.set_prop("mute", if muted { "yes" } else { "no" });
    let at = pv.live.time().clamp(0.0, pv.secs.max(0.0));
    let paused = !std::mem::take(&mut pv.play_when_ready);
    match pl.load(file, Some(at), paused) {
        Ok(()) => {
            pv.loaded = Some(key.to_string());
            pv.paused = paused;
            pv.eof = false;
            pv.live.set_duration(pv.secs);
        }
        Err(e) => pv.error = Some(e),
    }
}

/// Scenes: renders the editor's proxy now (blocking) and shows it paused at `at` in a silent
/// headless player, so a snapshot shows the real preview.
pub fn load_headless(s: &mut State, kind: Kind, at: f64) -> Result<(), String> {
    let ffmpeg = s.tools.ffmpeg.clone().ok_or("no ffmpeg")?;
    let p = job(s, kind).ok_or("nothing to preview")?;
    let key = p.key(stamp);
    let secs = p.secs;
    let file = dir(kind).join(format!("{key}.mkv"));
    let switches = if file.exists() {
        read_switches(&file)
    } else {
        let (round, child) = (AtomicU64::new(0), Mutex::new(None));
        render(&ffmpeg, kind, p, &key, 0, &round, &child, |_| {}, || {})?.1
    };
    let pv = pv_mut(s, kind);
    pv.cancel();
    let player = crate::preview::start_headless(&pv.surface, &pv.live)?;
    player.set_box(960, 540);
    pv.player = Some(player);
    pv.want = Some(key.clone());
    pv.secs = secs;
    pv.progress = None;
    pv.error = None;
    pv.switches = switches;
    pv.live.show(at);
    let pl = pv.player.as_ref().ok_or("no player")?;
    pl.set_prop("mute", "yes");
    pl.load_and_wait(&file, Some(at), std::time::Duration::from_secs(10))?;
    pv.loaded = Some(key);
    pv.paused = true;
    pv.eof = false;
    pv.live.set_duration(secs);
    Ok(())
}

// ── Transport ───────────────────────────────────────────────────────────────────────────

/// Space: play or pause; while the file is being made, play when it lands.
pub fn toggle_play(s: &mut State, kind: Kind) {
    let pv = pv_mut(s, kind);
    if !pv.ready() {
        pv.play_when_ready = !pv.play_when_ready;
        return;
    }
    let Some(p) = &pv.player else { return };
    if pv.eof && pv.paused {
        p.seek(0.0, Seek::Exact);
    }
    if pv.backward || (pv.speed - 1.0).abs() > 1e-6 {
        p.set_backward(false);
        p.set_speed(1.0);
    }
    p.toggle_pause();
}

/// K: stop at normal speed.
pub fn stop(s: &mut State, kind: Kind) {
    let pv = pv_mut(s, kind);
    pv.play_when_ready = false;
    let Some(p) = pv.player.as_ref().filter(|_| pv.ready()) else { return };
    p.set_pause(true);
    p.set_speed(1.0);
    p.set_backward(false);
}

/// L and J: play forward or back; again doubles the speed (up to 8×).
pub fn shuttle(s: &mut State, kind: Kind, backward: bool) {
    let pv = pv(s, kind);
    let Some(p) = pv.player.as_ref().filter(|_| pv.ready()) else { return };
    let same = !pv.paused && pv.backward == backward;
    let speed = if same { (pv.speed * 2.0).min(8.0) } else { 1.0 };
    if pv.backward != backward {
        p.set_backward(backward);
    }
    p.set_speed(speed);
    p.set_pause(false);
}

/// A frame forward or back.
pub fn frame_step(s: &mut State, kind: Kind, forward: bool) {
    let pv = pv(s, kind);
    let Some(p) = pv.player.as_ref().filter(|_| pv.ready()) else { return };
    if forward { p.frame_step() } else { p.frame_back_step() }
}

/// Puts the playhead at `t` (the editor's seconds): the picture follows when the file is
/// loaded. `exact` on release; keyframes while dragging.
pub fn seek(s: &mut State, kind: Kind, t: f64, exact: bool) {
    let pv = pv(s, kind);
    let t = t.clamp(0.0, pv.secs.max(0.0));
    pv.live.show(t);
    if let Some(p) = pv.player.as_ref().filter(|_| pv.ready()) {
        p.seek(t, if exact { Seek::Exact } else { Seek::Keyframe });
    }
}

/// The preview's on-screen size in pixels (the player renders at it).
pub fn set_box(s: &State, kind: Kind, w: u32, h: u32) {
    let pv = pv(s, kind);
    if pv.stage_px.get() != Some([w, h]) {
        pv.stage_px.set(Some([w, h]));
        if let Some(p) = &pv.player {
            p.set_box(w, h);
        }
    }
}

pub fn set_mute(s: &State, kind: Kind) {
    if let Some(p) = &pv(s, kind).player {
        p.set_prop("mute", if s.muted { "yes" } else { "no" });
    }
}
