//! Embedded text subtitles and their fonts, pulled out of the video once into
//! `cache_dir()/subs/`.
//!
//! ffmpeg's `subtitles` filter reads the **whole** file it is given to collect the lines
//! (measured: twice over). Given the video, every pass of every export of a 2 s clip reads all of
//! it. Given a small file with the one track, it reads that. The track is copied out with its
//! own timing (counted from the file's start, as `-ss` counts), so the graph stays the same.
//!
//! - One file per source as it is (canonical path, size, modification time) and track. It is
//!   written under a temporary name and renamed, so a file that is there is whole.
//! - One extraction at a time per track: whoever needs it while it runs waits for that run.
//!   It goes on when the one waiting gives up, for the next.
//! - [`prefetch`] starts it in the background as soon as a track is picked or a source opens.
//! - The folder counts in the cache limit and Clear cache (`cache::Store`).
//! - Picture subtitles (PGS, VobSub) don't need this: they are laid over from the same input,
//!   which `-ss` and `-t` already limit to the clip.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use crate::cache::{FileId, Store};
use crate::encode::ClipJob;
use crate::tracks::{self, Attachment, SubBurn, SubKind};

/// The extractions going on, and the one asked for in the background.
#[derive(Default)]
struct Reg {
    running: HashSet<PathBuf>,
    /// Why the last run for a file failed.
    failed: HashMap<PathBuf, String>,
    /// The latest background ask: a newer one takes its place (opening one video after
    /// another must not queue a read of every one of them).
    next: Option<(PathBuf, PathBuf, SubBurn)>,
    worker: bool,
}

static REG: Mutex<Option<Reg>> = Mutex::new(None);
static DONE: Condvar = Condvar::new();
static TMP: AtomicU64 = AtomicU64::new(0);

fn lock() -> MutexGuard<'static, Option<Reg>> {
    let mut g = REG.lock().unwrap_or_else(|e| e.into_inner());
    g.get_or_insert_with(Reg::default);
    g
}

fn reg<'a>(g: &'a mut MutexGuard<'static, Option<Reg>>) -> &'a mut Reg {
    g.get_or_insert_with(Reg::default)
}

fn folder() -> PathBuf {
    Store::user().folder("subs")
}

/// The format a track is kept in: ASS and SubRip as they are; the other text formats as ASS,
/// which is what the filter turns them into anyway.
fn format(codec: &str) -> (&'static str, &'static str) {
    match codec {
        "ass" | "ssa" => ("ass", "copy"),
        "subrip" | "srt" => ("srt", "copy"),
        _ => ("ass", "ass"),
    }
}

/// Where track `nth` of a file is kept.
pub fn file_for(dir: &Path, id: &FileId, nth: u32, codec: &str) -> PathBuf {
    dir.join(format!("{:016x}-s{nth}.{}", id.hash(), format(codec).0))
}

/// Where the attached font `a` of a file is kept (a name of our own: an attachment's name
/// could hold a path).
fn font_file(dir: &Path, id: &FileId, a: &Attachment) -> PathBuf {
    let ext = a.name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).filter(|e| matches!(e.as_str(), "ttf" | "otf" | "ttc" | "otc")).unwrap_or_else(|| "ttf".into());
    dir.join(format!("{:016x}-f{}.{ext}", id.hash(), a.index))
}

/// ffmpeg argv that writes subtitle track `nth` of `source` to `out`. No `-ss`: the lines keep
/// their times.
pub fn extract_args(source: &Path, nth: u32, codec: &str, out: &Path) -> Vec<String> {
    let (muxer, how) = format(codec);
    let mut a: Vec<String> = ["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-i"].map(String::from).to_vec();
    a.push(source.to_string_lossy().into_owned());
    a.push("-map".into());
    a.push(format!("0:s:{nth}"));
    a.extend(["-c:s", how, "-f", muxer].map(String::from));
    a.push(out.to_string_lossy().into_owned());
    a
}

/// A use now: the cache drops the files used longest ago first.
fn touch(file: &Path) {
    if let Ok(f) = std::fs::File::options().append(true).open(file) {
        let _ = f.set_modified(SystemTime::now());
    }
}

fn temp(dir: &Path) -> PathBuf {
    dir.join(format!(".{}-{}.tmp", std::process::id(), TMP.fetch_add(1, Ordering::Relaxed)))
}

fn run(ffmpeg: &Path, source: &Path, nth: u32, codec: &str, out: &Path) -> Result<(), String> {
    let dir = out.parent().ok_or("no cache folder")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("Can't make {}: {e}", dir.display()))?;
    let tmp = temp(dir);
    let began = Instant::now();
    let done = Command::new(ffmpeg)
        .args(extract_args(source, nth, codec, &tmp))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("Can't run ffmpeg: {e}"))
        .and_then(|o| match o.status.success() {
            true => std::fs::rename(&tmp, out).map_err(|e| e.to_string()),
            false => Err(String::from_utf8_lossy(&o.stderr).lines().last().unwrap_or("ffmpeg failed").trim().to_string()),
        });
    match &done {
        Ok(()) => {
            crate::log::info(format!("subtitles of {} read in {:.1} s", source.display(), began.elapsed().as_secs_f64()));
            Store::user().added(out.metadata().map_or(0, |m| m.len()));
        }
        Err(_) => {
            let _ = std::fs::remove_file(&tmp);
        }
    }
    done
}

#[derive(Debug)]
enum Miss {
    Cancelled,
    Failed(String),
}

/// The cache file of track `nth`: there already, or waited for (`waiting` is called once),
/// starting the extraction when none is running.
fn track(ffmpeg: &Path, source: &Path, nth: u32, codec: &str, cancelled: &dyn Fn() -> bool, waiting: &dyn Fn()) -> Result<PathBuf, Miss> {
    let id = FileId::of(source).ok_or_else(|| Miss::Failed("the file can't be read".into()))?;
    let out = file_for(&folder(), &id, nth, codec);
    let mut g = lock();
    // A failure of an earlier export is tried again.
    reg(&mut g).failed.remove(&out);
    let mut told = false;
    loop {
        if reg(&mut g).running.contains(&out) {
            if cancelled() {
                return Err(Miss::Cancelled);
            }
            if !told {
                told = true;
                drop(g);
                waiting();
                g = lock();
                continue;
            }
            g = DONE.wait_timeout(g, Duration::from_millis(100)).unwrap_or_else(|e| e.into_inner()).0;
            continue;
        }
        if out.is_file() {
            drop(g);
            touch(&out);
            return Ok(out);
        }
        if let Some(e) = reg(&mut g).failed.get(&out) {
            return Err(Miss::Failed(e.clone()));
        }
        // A thread of its own: it finishes even if this caller gives up.
        let (ffmpeg, source, codec, file) = (ffmpeg.to_path_buf(), source.to_path_buf(), codec.to_string(), out.clone());
        reg(&mut g).running.insert(out.clone());
        let spawned = std::thread::Builder::new().name("hasami-subs".into()).spawn(move || {
            let done = run(&ffmpeg, &source, nth, &codec, &file);
            let mut g = lock();
            reg(&mut g).running.remove(&file);
            if let Err(e) = done {
                reg(&mut g).failed.insert(file, e);
            }
            drop(g);
            DONE.notify_all();
        });
        if let Err(e) = spawned {
            reg(&mut g).running.remove(&out);
            return Err(Miss::Failed(e.to_string()));
        }
    }
}

/// The attached fonts of `source` in the cache, extracted when one is missing. A font that
/// can't be extracted is left out: libass then uses a system font.
fn fonts(ffmpeg: &Path, source: &Path, list: &[Attachment]) -> Vec<PathBuf> {
    let Some(id) = FileId::of(source) else { return vec![] };
    let dir = folder();
    let files: Vec<PathBuf> = list.iter().map(|a| font_file(&dir, &id, a)).collect();
    let missing: Vec<(&Attachment, &PathBuf, PathBuf)> = list.iter().zip(&files).filter(|(_, f)| !f.is_file()).map(|(a, f)| (a, f, temp(&dir))).collect();
    if !missing.is_empty() && std::fs::create_dir_all(&dir).is_ok() {
        let dumps: Vec<(u32, &Path)> = missing.iter().map(|(a, _, tmp)| (a.index, tmp.as_path())).collect();
        let ok = Command::new(ffmpeg)
            .args(tracks::extract_fonts_args(source, &dumps))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        let mut added = 0;
        for (_, file, tmp) in &missing {
            if ok && std::fs::rename(tmp, file).is_ok() {
                added += file.metadata().map_or(0, |m| m.len());
            } else {
                let _ = std::fs::remove_file(tmp);
            }
        }
        if !ok {
            crate::log::warn(format!("fonts of {} could not be extracted; subtitles use system fonts", source.display()));
        }
        Store::user().added(added);
    }
    files.into_iter().filter(|f| f.is_file()).inspect(|f| touch(f)).collect()
}

/// The cache file in the work folder, so Clear cache can't take it from under ffmpeg.
fn bring(file: &Path, here: &Path) -> std::io::Result<()> {
    let _ = std::fs::remove_file(here);
    std::fs::hard_link(file, here).or_else(|_| std::fs::copy(file, here).map(drop))
}

/// Gets every clip's subtitles ready in the work folder before ffmpeg runs: the fonts into
/// `tracks::fonts_dir`, and an embedded text track as a file of its own (the clip's burn then
/// names that file instead of the video). `waiting` is called once if a track is still being
/// read. A track that can't be extracted is burned from the video, as before. False when
/// `cancelled` said so.
pub fn prepare(ffmpeg: &Path, clips: &mut [ClipJob], work_dir: &Path, cancelled: &dyn Fn() -> bool, waiting: &dyn Fn()) -> bool {
    let fonts_dir = tracks::fonts_dir(work_dir);
    // The fonts of an earlier output out.
    let _ = std::fs::remove_dir_all(&fonts_dir);
    let told = AtomicBool::new(false);
    let waiting = || {
        if !told.swap(true, Ordering::Relaxed) {
            waiting();
        }
    };
    for (i, c) in clips.iter_mut().enumerate() {
        let Some(b) = c.subs.as_mut().filter(|b| b.kind != SubKind::Image) else { continue };
        if !b.fonts.is_empty() && std::fs::create_dir_all(&fonts_dir).is_ok() {
            for f in fonts(ffmpeg, &c.source, &b.fonts) {
                // Named after the file and the attachment: clips of one video share them.
                if let Some(name) = f.file_name() {
                    let _ = bring(&f, &fonts_dir.join(name));
                }
            }
        }
        let (None, Some(nth)) = (&b.file, b.stream) else { continue };
        let here = work_dir.join(format!("subs{i}.{}", format(&b.codec).0));
        let got = track(ffmpeg, &c.source, nth, &b.codec, cancelled, &waiting).and_then(|f| bring(&f, &here).map_err(|e| Miss::Failed(e.to_string())));
        match got {
            // A track without a line gives an empty SubRip file, which the filter can't open.
            Ok(()) if here.metadata().is_ok_and(|m| m.len() == 0) => c.subs = None,
            Ok(()) => {
                b.file = Some(here);
                b.stream = None;
            }
            Err(Miss::Cancelled) => return false,
            Err(Miss::Failed(e)) => crate::log::warn(format!("subtitles of {} not extracted ({e}); reading them from the video", c.source.display())),
        }
    }
    !cancelled()
}

/// Starts reading a burn's track and fonts in the background, so the export doesn't wait.
/// Nothing to do for picture subtitles. Returns at once.
pub fn prefetch(ffmpeg: &Path, source: &Path, burn: &SubBurn) {
    if burn.kind == SubKind::Image || (burn.fonts.is_empty() && burn.file.is_some()) {
        return;
    }
    let mut g = lock();
    let r = reg(&mut g);
    r.next = Some((ffmpeg.to_path_buf(), source.to_path_buf(), burn.clone()));
    if r.worker {
        return;
    }
    r.worker = std::thread::Builder::new()
        .name("hasami-subs-next".into())
        .spawn(|| {
            loop {
                // A moment for the open source's thumbnails to start, and for a run of picks or
                // opened videos to settle on the last one.
                std::thread::sleep(Duration::from_secs(1));
                let mut g = lock();
                let Some((ffmpeg, source, b)) = reg(&mut g).next.take() else {
                    reg(&mut g).worker = false;
                    return;
                };
                drop(g);
                // The thumbnails and waveform on screen first (`iogate`).
                let never = AtomicBool::new(false);
                crate::iogate::wait_background(&source, &never);
                if !b.fonts.is_empty() {
                    fonts(&ffmpeg, &source, &b.fonts);
                }
                if let (None, Some(nth)) = (&b.file, b.stream)
                    && let Err(Miss::Failed(e)) = track(&ffmpeg, &source, nth, &b.codec, &|| false, &|| {})
                {
                    crate::log::warn(format!("subtitles of {} not extracted: {e}", source.display()));
                }
            }
        })
        .is_ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(path: &str, size: u64, mtime: u64) -> FileId {
        FileId { path: path.into(), size, mtime }
    }

    #[test]
    fn a_cache_file_belongs_to_the_file_as_it_is_and_the_track() {
        let dir = Path::new("/c/subs");
        let a = file_for(dir, &id("/v/ep.mkv", 10, 20), 0, "ass");
        assert_eq!(a, file_for(dir, &id("/v/ep.mkv", 10, 20), 0, "ass"));
        assert!(a.starts_with(dir) && a.to_string_lossy().ends_with("-s0.ass"), "{a:?}");
        for other in [
            file_for(dir, &id("/v/ep2.mkv", 10, 20), 0, "ass"),
            file_for(dir, &id("/v/ep.mkv", 11, 20), 0, "ass"),
            file_for(dir, &id("/v/ep.mkv", 10, 21), 0, "ass"),
            file_for(dir, &id("/v/ep.mkv", 10, 20), 1, "ass"),
        ] {
            assert_ne!(a, other);
        }
        assert!(file_for(dir, &id("/v/ep.mkv", 10, 20), 2, "subrip").to_string_lossy().ends_with("-s2.srt"));
        assert!(file_for(dir, &id("/v/ep.mp4", 10, 20), 0, "mov_text").to_string_lossy().ends_with("-s0.ass"));
    }

    #[test]
    fn extraction_keeps_the_times_and_converts_only_when_needed() {
        let a = extract_args(Path::new("/v/ep.mkv"), 1, "ass", Path::new("/c/t"));
        assert!(a.windows(2).any(|w| w == ["-map", "0:s:1"]) && a.windows(2).any(|w| w == ["-c:s", "copy"]) && a.windows(2).any(|w| w == ["-f", "ass"]));
        assert!(!a.iter().any(|x| x == "-ss" || x == "-t"));
        assert!(extract_args(Path::new("/v/ep.mkv"), 0, "subrip", Path::new("/c/t")).windows(2).any(|w| w == ["-f", "srt"]));
        assert!(extract_args(Path::new("/v/ep.mp4"), 0, "mov_text", Path::new("/c/t")).windows(2).any(|w| w == ["-c:s", "ass"]));
    }
}
