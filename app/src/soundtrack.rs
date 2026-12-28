//! Soundtracks: an external sound file under a clip (`Clip::soundtrack`), or under a whole
//! sequence or grid (`Project::soundtrack`). Picking, editing and removing them, and hearing
//! them in the preview.
//!
//! The preview can't mix two sounds live: mpv's `lavfi-complex` loses its second input after
//! every seek (mpv 0.42), and an external file can't be offset on its own. So the clip's
//! finished sound (its own and the soundtrack, through the export's own filters) is written
//! once to a FLAC in the cache, on a thread, a quarter second after the last change. mpv then
//! plays it as an external track built as an EDL on the source's clock: silence up to the
//! clip, the clip's sound, silence after it. A speed change is undone in that file, since mpv
//! plays the clip at its speed. Outside the selected clip the preview is silent.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use hasami_core::encode::{self, ClipJob};
use hasami_core::project::{DubMode, Soundtrack};
use rune::Tx;

use crate::state::{State, ToastKind};

/// Where a soundtrack goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Clip(u64),
    /// Under the sequence or the grid.
    Whole,
}

/// The extensions the dialog offers besides the MIME types: sound files and videos.
const EXT: [&str; 22] = ["mp3", "m4a", "aac", "opus", "ogg", "oga", "flac", "wav", "wma", "aiff", "aif", "mka", "mp4", "mkv", "webm", "mov", "m4v", "avi", "ts", "flv", "mpg", "ogv"];

/// The scope the open dialog picks for (`pick::Then` takes no captures).
static PICKING: Mutex<Option<Scope>> = Mutex::new(None);

/// The soundtrack at `scope`.
pub fn get(s: &State, scope: Scope) -> Option<&Soundtrack> {
    match scope {
        Scope::Clip(id) => s.doc.clip(id)?.soundtrack.as_ref(),
        Scope::Whole => s.doc.soundtrack.as_ref(),
    }
}

/// Opens the file dialog for `scope`'s soundtrack ("Add soundtrack…" / "Change…").
pub fn pick(s: &mut State, tx: &mut Tx, scope: Scope) {
    *PICKING.lock().unwrap_or_else(|e| e.into_inner()) = Some(scope);
    let ask = crate::pick::Ask::files("Pick a soundtrack").one().media("Sound and video", &EXT).filter("All files", &["*"]);
    crate::pick::open(s, tx, ask, |s, paths| {
        let scope = PICKING.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let (Some(scope), Some(p)) = (scope, paths.into_iter().next()) {
            set_file(s, scope, p);
        }
    });
}

/// Puts `path` under `scope`: a new soundtrack with the defaults, or the file changed and its
/// settings kept. Then checks on a thread that the file has sound.
pub fn set_file(s: &mut State, scope: Scope, path: PathBuf) {
    let kept = get(s, scope).cloned();
    let st = match kept {
        Some(old) => Soundtrack { path: path.clone(), track: 0, ..old },
        None => Soundtrack::new(path.clone()),
    };
    let name = st.name();
    edit(s, scope, |slot| *slot = Some(st));
    s.toast(ToastKind::Ok, "Soundtrack added", format!("{name} · {}", where_label(scope)));
    check_sound(s, scope, path);
}

fn where_label(scope: Scope) -> &'static str {
    match scope {
        Scope::Clip(_) => "under this clip",
        Scope::Whole => "under the whole file",
    }
}

/// A file without sound can't be a soundtrack: probed off the UI thread, and taken away again
/// with a message when it has none.
fn check_sound(s: &State, scope: Scope, path: PathBuf) {
    let (Some(app), Some(ffprobe)) = (s.handle.clone(), s.tools.ffprobe.clone()) else { return };
    if rune::is_headless() {
        return;
    }
    let _ = std::thread::Builder::new().name("hasami-st-probe".into()).spawn(move || {
        let silent = match hasami_core::probe::probe(&ffprobe, &path) {
            Ok(i) => !i.has_audio,
            Err(e) => {
                hasami_core::log::warn(format!("soundtrack: can't read {}: {e}", path.display()));
                true
            }
        };
        if !silent {
            return;
        }
        app.update(move |s: &mut State, tx| {
            tx.instant();
            if get(s, scope).is_some_and(|st| st.path == path) {
                edit(s, scope, |slot| *slot = None);
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                s.toast(ToastKind::Info, "No sound in that file", format!("{name} can't be a soundtrack: pick a file with sound."));
            }
        });
    });
}

/// One undo step on `scope`'s soundtrack slot.
pub fn edit(s: &mut State, scope: Scope, f: impl FnOnce(&mut Option<Soundtrack>)) {
    s.edit(|d| match scope {
        Scope::Clip(id) => {
            if let Some(c) = d.clip_mut(id) {
                f(&mut c.soundtrack)
            }
        }
        Scope::Whole => f(&mut d.soundtrack),
    });
    s.apply_preview_filters();
}

/// Changes the soundtrack at `scope`, if there is one.
pub fn tweak(s: &mut State, scope: Scope, f: impl FnOnce(&mut Soundtrack)) {
    edit(s, scope, |slot| {
        if let Some(st) = slot {
            f(st)
        }
    });
}

/// Changes it without an undo step of its own: inside a slider's drag (`gesture_begin`).
pub fn tweak_live(s: &mut State, scope: Scope, f: impl FnOnce(&mut Soundtrack)) {
    let slot = match scope {
        Scope::Clip(id) => s.doc.clip_mut(id).and_then(|c| c.soundtrack.as_mut()),
        Scope::Whole => s.doc.soundtrack.as_mut(),
    };
    if let Some(st) = slot {
        f(st);
    }
}

pub fn remove(s: &mut State, scope: Scope) {
    if get(s, scope).is_none() {
        return;
    }
    edit(s, scope, |slot| *slot = None);
    s.toast_undo(ToastKind::Info, "Soundtrack removed", where_label(scope));
}

/// The preset makes no sound (a GIF, a target without audio): a soundtrack is left out.
pub fn dropped_by(t: &hasami_core::targets::Target) -> bool {
    !encode::takes_sound(t)
}

/// "song.mp3 · Replace" for the folded section.
pub fn summary(st: &Soundtrack) -> String {
    match st.mode {
        DubMode::Replace => format!("{} · Replace", st.name()),
        DubMode::Mix => format!("{} · Mix", st.name()),
    }
}

// ── The preview ─────────────────────────────────────────────────────────────────────────

/// What the preview plays of soundtracks.
#[derive(Default)]
pub struct Preview {
    /// The sound now selected in the player (its key), and its mpv track id.
    shown: Option<(String, i64)>,
    /// The sound being made.
    wanted: Option<String>,
}

static PREVIEW: Mutex<Preview> = Mutex::new(Preview { shown: None, wanted: None });
static GENERATION: AtomicU64 = AtomicU64::new(0);

fn preview() -> std::sync::MutexGuard<'static, Preview> {
    PREVIEW.lock().unwrap_or_else(|e| e.into_inner())
}

/// The player's own sound is back (a new file, a track picked): ours is no longer selected.
/// A file being made still comes in when it is ready.
pub fn forget() {
    preview().shown = None;
}

/// The preview plays a soundtrack's mix now: the clip's volume is in it.
pub fn active() -> bool {
    preview().shown.is_some()
}

/// The clip whose sound the preview should play, as an export job, and the source's length.
fn wanted_job(s: &State) -> Option<(ClipJob, f64)> {
    let c = s.sel_clip().filter(|c| Some(c.source) == s.cur && c.soundtrack.is_some())?;
    let job = crate::export::clip_job(s, c)?;
    let dur = s.doc.source(c.source).map_or(0.0, |x| x.duration()).max(s.dur()).max(c.end);
    Some((job, dur))
}

/// The cache key of a clip's preview sound: only what changes the sound.
fn key(j: &ClipJob, dur: f64) -> String {
    let mut h = DefaultHasher::new();
    let st = j.soundtrack.as_ref();
    let stamp = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    format!(
        "{:?}|{:?}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{:?}|{:?}|{:?}",
        j.source,
        stamp(&j.source),
        j.start,
        j.end,
        j.speed,
        j.mute,
        j.volume,
        j.audio_track,
        j.src_has_audio,
        j.filters.fade_in,
        j.filters.fade_out,
        st,
        st.and_then(|s| stamp(&s.path)),
        dur.round() as u64,
    )
    .hash(&mut h);
    format!("{:016x}", h.finish())
}

fn dir() -> PathBuf {
    hasami_core::paths::cache_dir().join("soundtrack")
}

/// Seconds of the silent file the EDL repeats.
const SILENCE_SECS: f64 = 600.0;

/// Brings the preview's sound in line with the selected clip: makes its file when needed
/// (on a thread), selects it, or gives the player its own sound back. Cheap when nothing
/// changed; never blocks.
pub fn sync_preview(s: &State) {
    if rune::is_headless() || s.loading {
        return;
    }
    let (Some(player), Some(app), Some(ffmpeg)) = (&s.player, s.handle.clone(), s.tools.ffmpeg.clone()) else { return };
    let want = wanted_job(s);
    let k = want.as_ref().map(|(j, d)| key(j, *d));
    {
        let mut p = preview();
        let shown = p.shown.as_ref().map(|x| x.0.clone());
        if k == shown {
            p.wanted = None;
            return;
        }
        if k.is_none() {
            // Back to the source's own sound.
            if let Some((_, id)) = p.shown.take() {
                let _ = player.command(&["audio-remove", &id.to_string()]);
            }
            p.wanted = None;
            drop(p);
            crate::tracks::apply_player(s, true);
            return;
        }
        if p.wanted == k {
            return;
        }
        p.wanted = k.clone();
    }
    let (Some((job, dur)), Some(k)) = (want, k) else { return };
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let _ = std::thread::Builder::new().name("hasami-st-preview".into()).spawn(move || {
        // A quarter second of quiet first: a drag makes one file, not fifty.
        std::thread::sleep(Duration::from_millis(250));
        if GENERATION.load(Ordering::SeqCst) != generation {
            return;
        }
        let made = make(&ffmpeg, &job, &k, generation);
        app.update(move |s: &mut State, tx| {
            if preview().wanted.as_deref() != Some(&k) || s.loading {
                return;
            }
            match made {
                Ok(file) => {
                    show(s, &k, &edl(&file, &job, dur));
                    s.apply_loop();
                }
                Err(e) => {
                    preview().wanted = None;
                    hasami_core::log::warn(format!("soundtrack preview: {e}"));
                    tx.instant();
                    s.toast(ToastKind::Info, "The preview can't play the soundtrack", e);
                }
            }
        });
    });
}

/// Makes (or finds) the preview file of `job`'s sound and the silent file. Each run writes
/// its own part files (`n`), so two runs never write one file; the rename is the claim.
fn make(ffmpeg: &Path, job: &ClipJob, k: &str, n: u64) -> Result<PathBuf, String> {
    let d = dir();
    std::fs::create_dir_all(&d).map_err(|e| format!("Can't make {}: {e}", d.display()))?;
    let silence = d.join("silence.flac");
    if !silence.exists() {
        let part = d.join(format!("silence.{n}.part.flac"));
        run(ffmpeg, &encode::silence_args(SILENCE_SECS, &part))?;
        std::fs::rename(&part, &silence).map_err(|e| e.to_string())?;
    }
    let out = d.join(format!("{k}.flac"));
    if out.exists() {
        return Ok(out);
    }
    let work = d.join(format!("work-{k}-{n}"));
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let part = d.join(format!("{k}.{n}.part.flac"));
    let r = encode::preview_audio_args(job, &work, &part).and_then(|a| run(ffmpeg, &a));
    let _ = std::fs::remove_dir_all(&work);
    r?;
    std::fs::rename(&part, &out).map_err(|e| e.to_string())?;
    Ok(out)
}

fn run(ffmpeg: &Path, args: &[String]) -> Result<(), String> {
    let out = std::process::Command::new(ffmpeg).args(args).stdin(std::process::Stdio::null()).output().map_err(|e| format!("Can't run ffmpeg: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(err.lines().last().unwrap_or("ffmpeg failed").trim().to_string())
    }
}

/// One EDL entry: the path with its length in front, so commas in names are safe.
fn seg(p: &Path, start: f64, len: f64) -> String {
    let p = p.to_string_lossy();
    format!("%{}%{p},start={start:.6},length={len:.6}", p.len())
}

/// Silence of `secs` seconds: the silent file repeated.
fn silence(out: &mut Vec<String>, file: &Path, mut secs: f64) {
    while secs > 0.001 {
        let n = secs.min(SILENCE_SECS);
        out.push(seg(file, 0.0, n));
        secs -= n;
    }
}

/// The preview track on the source's clock: silence to the clip, its sound, silence after.
fn edl(file: &Path, job: &ClipJob, dur: f64) -> String {
    let quiet = dir().join("silence.flac");
    let mut parts = vec![];
    silence(&mut parts, &quiet, job.start.max(0.0));
    parts.push(seg(file, 0.0, job.src_len()));
    silence(&mut parts, &quiet, (dur - job.end).max(1.0));
    format!("edl://{}", parts.join(";"))
}

/// Adds the track to the player and selects it, dropping the one shown before.
fn show(s: &State, k: &str, url: &str) {
    let Some(player) = &s.player else { return };
    let mut p = preview();
    if let Some((_, id)) = p.shown.take() {
        let _ = player.command(&["audio-remove", &id.to_string()]);
    }
    p.wanted = None;
    match player.command(&["audio-add", url, "select", "Soundtrack"]) {
        Ok(()) => {
            let id = player.get_i64("aid").unwrap_or(0);
            p.shown = Some((k.to_string(), id));
        }
        Err(e) => hasami_core::log::warn(format!("soundtrack preview: mpv refused the track: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hasami_core::project::Filters;

    fn job() -> ClipJob {
        ClipJob {
            source: PathBuf::from("/v/a.mp4"),
            start: 700.0,
            end: 705.0,
            speed: 1.0,
            mute: false,
            volume: 1.0,
            src_width: 640,
            src_height: 360,
            src_fps: 30.0,
            src_has_audio: true,
            filters: Filters::default(),
            upscale: false,
            label: String::new(),
            audio_track: 0,
            subs: None,
            hdr: None,
            soundtrack: Some(Soundtrack::new(PathBuf::from("/m/song, live.flac"))),
        }
    }

    #[test]
    fn the_preview_track_sits_on_the_source_clock() {
        let e = edl(Path::new("/c/k.flac"), &job(), 1000.0);
        let parts: Vec<&str> = e.trim_start_matches("edl://").split(';').collect();
        // 700 s of silence in 600 s pieces, the clip's 5 s, the 295 s left.
        assert_eq!(parts.len(), 4, "{e}");
        assert!(parts[0].ends_with("silence.flac,start=0.000000,length=600.000000"), "{e}");
        assert!(parts[1].ends_with("silence.flac,start=0.000000,length=100.000000"), "{e}");
        assert_eq!(parts[2], "%9%/c/k.flac,start=0.000000,length=5.000000");
        assert!(parts[3].ends_with("length=295.000000"), "{e}");
    }

    #[test]
    fn the_key_follows_only_the_sound() {
        let a = job();
        let k = key(&a, 1000.0);
        assert_eq!(k, key(&ClipJob { label: "x".into(), src_width: 1920, ..a.clone() }, 1000.0));
        assert_ne!(k, key(&ClipJob { volume: 0.5, ..a.clone() }, 1000.0));
        let mut b = a.clone();
        b.soundtrack.as_mut().unwrap().balance = 0.2;
        assert_ne!(k, key(&b, 1000.0));
    }
}

/// Headless scenes (`--scene soundtrack…`). The files are names only: nothing is read.
pub mod scenes {
    use super::*;

    fn song() -> Soundtrack {
        Soundtrack::new(PathBuf::from("/demo/Music/Night drive (instrumental).flac"))
    }

    /// The inspector's Soundtrack section on a clip: Mix towards the song, 32.5 s into the
    /// file, a 1 s delay, looped, under a clip at 1.5×.
    pub fn inspector(s: &mut State) {
        let Some(id) = crate::scenes::clips(s) else { return };
        if let Some(c) = s.doc.clip_mut(id) {
            c.speed = 1.5;
            c.soundtrack = Some(Soundtrack { mode: DubMode::Mix, balance: 0.65, offset: 32.5, delay: 1.0, repeat: true, ..song() });
        }
        s.x.settings.closed_sections = vec!["frame".into(), "output".into(), "tools".into()];
        s.sync_fields();
    }

    /// A clip without one: "Add soundtrack…".
    pub fn add(s: &mut State) {
        if crate::scenes::clips(s).is_some() {
            s.x.settings.closed_sections = vec!["sound".into(), "frame".into(), "output".into()];
        }
    }

    /// The clip's right-click menu with a soundtrack: Change and Remove.
    pub fn menu(s: &mut State) {
        let Some(id) = crate::scenes::clips(s) else { return };
        if let Some(c) = s.doc.clip_mut(id) {
            c.soundtrack = Some(song());
        }
        s.sync_fields();
        crate::ui::timeline_menu::open(s, rune::PointerPress { x: 560.0, y: 420.0 }, 18.0, Some(id));
    }

    /// The export review with a soundtrack on a GIF clip: left out, and said so.
    pub fn review(s: &mut State) {
        crate::review::scenes::review(s);
        let ids: Vec<u64> = s.doc.clips.iter().map(|c| c.id).collect();
        for i in [0, 2] {
            s.doc.clips[i].soundtrack = Some(song());
        }
        s.review_show(ids[2]);
    }

    /// One sequence with a soundtrack under it, mixed.
    pub fn sequence(s: &mut State) {
        crate::review::scenes::sequence(s);
        s.doc.soundtrack = Some(Soundtrack { mode: DubMode::Mix, balance: 0.7, repeat: true, ..song() });
    }

    /// The same on a GIF default: the soundtrack is left out.
    pub fn sequence_gif(s: &mut State) {
        sequence(s);
        s.doc.target = "gif-hq".into();
        s.x.pick_target("gif-hq");
    }
}
