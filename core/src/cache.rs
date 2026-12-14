//! The media cache in `$XDG_CACHE_HOME/hasami/media/`: what Hasami read from a video (the
//! probe, the Library picture, the timeline's thumbnails and waveform, the scene cuts), so a
//! video opened again shows at once and a big film on a slow disk isn't read twice.
//!
//! An entry belongs to a file as it is: its canonical path, size and modification time (only a
//! `stat`, never the contents), plus the settings that change what comes out of it. Entries are
//! written atomically, carry a format version, and the oldest used go first once the cache is
//! over its limit. Safe to delete at any time.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::analyse::{Activity, FrameSig, SCENE_THRESHOLD, SIG_LEN, SceneScan};
use crate::probe::{self, MediaInfo};
use crate::sceneclip::{EdgeKind, Soft, SoftCache};

/// The entry layout. Another number: old entries are misses.
pub const FORMAT: u32 = 1;
/// The default limit, in megabytes (1 GB).
pub const DEFAULT_LIMIT_MB: u64 = 1000;
const MB: u64 = 1_000_000;
const MAGIC: &[u8; 4] = b"HSMC";
/// The folders under the cache folder that count towards the limit and that "Clear cache"
/// empties: ours, the two earlier builds wrote, the soundtrack preview's sound files, the
/// sequence and grid previews and the subtitles copied out of videos (made again when missing).
const FOLDERS: [&str; 7] = ["media", "thumbs", "waves", "soundtrack", "sequence", "grid", "subs"];
/// Bump when `ffprobe`'s reading changes. The build number is in the key too.
const PROBE_VERSION: u32 = 1;
/// Bump when scene detection finds other cuts or soft edges in the same file.
const SCENES_VERSION: u32 = 2;

static LIMIT: AtomicU64 = AtomicU64::new(DEFAULT_LIMIT_MB * MB);
static TMP: AtomicU64 = AtomicU64::new(0);
/// The size of each cache folder, once counted.
static TOTALS: Mutex<Option<HashMap<PathBuf, u64>>> = Mutex::new(None);

/// Sets the limit of the user's cache (Settings).
pub fn set_limit_mb(mb: u64) {
    LIMIT.store(mb.max(16).saturating_mul(MB), Ordering::Relaxed);
}

/// A file as it is now. Made from its metadata alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileId {
    pub path: PathBuf,
    pub size: u64,
    /// Modification time, nanoseconds since 1970.
    pub mtime: u64,
}

impl FileId {
    pub fn of(path: &Path) -> Option<FileId> {
        let path = std::fs::canonicalize(path).ok()?;
        let m = path.metadata().ok()?;
        if !m.is_file() {
            return None;
        }
        let mtime = m.modified().ok()?.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_nanos() as u64;
        Some(FileId { size: m.len(), mtime, path })
    }

    /// A short name for the file as it is.
    pub fn hash(&self) -> u64 {
        fnv(&[self.path.as_os_str().as_encoded_bytes(), &self.size.to_le_bytes(), &self.mtime.to_le_bytes()])
    }
}

#[derive(Serialize, Deserialize, PartialEq)]
struct Header {
    path: String,
    size: u64,
    mtime: u64,
    kind: String,
    params: String,
    /// Payload bytes: a cut-off file is a miss.
    len: u64,
}

fn fnv(parts: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in parts {
        for b in p.iter().chain(&[0u8]) {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h
}

/// One cache folder and its limit.
#[derive(Clone, Debug)]
pub struct Store {
    root: PathBuf,
    limit: u64,
}

impl Store {
    /// The user's cache, with the limit from Settings.
    pub fn user() -> Store {
        Store { root: crate::paths::cache_dir(), limit: LIMIT.load(Ordering::Relaxed) }
    }

    /// A cache in `root` holding at most `limit` bytes.
    pub fn at(root: impl Into<PathBuf>, limit: u64) -> Store {
        Store { root: root.into(), limit }
    }

    fn file(&self, id: &FileId, kind: &str, params: &str) -> PathBuf {
        let file = id.hash();
        self.root.join("media").join(format!("{file:016x}-{kind}-{:08x}.hsc", fnv(&[params.as_bytes()]) as u32))
    }

    fn header(id: &FileId, kind: &str, params: &str, len: u64) -> Header {
        Header { path: id.path.to_string_lossy().into_owned(), size: id.size, mtime: id.mtime, kind: kind.into(), params: params.into(), len }
    }

    /// The entry, if it is there, whole and made for exactly this file and these settings. A
    /// hit counts as a use.
    pub fn get(&self, id: &FileId, kind: &str, params: &str) -> Option<Vec<u8>> {
        let file = self.file(id, kind, params);
        let mut all = std::fs::read(&file).ok()?;
        let start = (|| {
            if all.get(..4)? != MAGIC || u32::from_le_bytes(all.get(4..8)?.try_into().ok()?) != FORMAT {
                return None;
            }
            let n = u32::from_le_bytes(all.get(8..12)?.try_into().ok()?) as usize;
            let h: Header = serde_json::from_slice(all.get(12..12usize.checked_add(n)?)?).ok()?;
            let start = 12 + n;
            (h == Self::header(id, kind, params, (all.len() - start) as u64)).then_some(start)
        })();
        let Some(start) = start else {
            let _ = std::fs::remove_file(&file);
            self.forget_total();
            return None;
        };
        if let Ok(f) = std::fs::File::options().write(true).open(&file) {
            let _ = f.set_modified(SystemTime::now());
        }
        all.drain(..start);
        Some(all)
    }

    /// Writes an entry (a temporary file, then a rename), then makes room if the cache is over
    /// its limit. Failures only cost the next start some work.
    pub fn put(&self, id: &FileId, kind: &str, params: &str, payload: &[u8]) {
        if payload.len() as u64 > self.limit {
            return;
        }
        let file = self.file(id, kind, params);
        let Some(dir) = file.parent() else { return };
        let Ok(head) = serde_json::to_vec(&Self::header(id, kind, params, payload.len() as u64)) else { return };
        let tmp = dir.join(format!(".{}-{}.tmp", process::id(), TMP.fetch_add(1, Ordering::Relaxed)));
        let old = file.metadata().map_or(0, |m| m.len());
        let written = std::fs::create_dir_all(dir)
            .and_then(|()| {
                let mut f = std::fs::File::create(&tmp)?;
                f.write_all(MAGIC)?;
                f.write_all(&FORMAT.to_le_bytes())?;
                f.write_all(&(head.len() as u32).to_le_bytes())?;
                f.write_all(&head)?;
                f.write_all(payload)
            })
            .and_then(|()| std::fs::rename(&tmp, &file));
        if let Err(e) = written {
            let _ = std::fs::remove_file(&tmp);
            crate::log::warn(format!("cache: {} not written: {e}", file.display()));
            return;
        }
        let new = (12 + head.len() + payload.len()) as u64;
        self.count(new, old);
    }

    /// One of the cache's folders, for files that tools write themselves (see `FOLDERS`).
    pub fn folder(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    /// `bytes` were written into one of the folders: makes room if the cache is over its limit.
    pub fn added(&self, bytes: u64) {
        self.count(bytes, 0);
    }

    fn count(&self, new: u64, old: u64) {
        let over = {
            let mut t = TOTALS.lock().unwrap_or_else(|e| e.into_inner());
            let t = t.get_or_insert_with(HashMap::new);
            let total = match t.get(&self.root) {
                Some(n) => (n + new).saturating_sub(old),
                None => self.size(),
            };
            t.insert(self.root.clone(), total);
            total > self.limit
        };
        if over {
            self.trim();
        }
    }

    fn forget_total(&self) {
        if let Some(t) = TOTALS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            t.remove(&self.root);
        }
    }

    /// Every file of the cache: `(last used, bytes, path)`.
    fn files(&self) -> Vec<(SystemTime, u64, PathBuf)> {
        let mut out = Vec::new();
        for f in FOLDERS {
            let Ok(read) = std::fs::read_dir(self.root.join(f)) else { continue };
            for e in read.flatten() {
                if let Ok(m) = e.metadata()
                    && m.is_file()
                {
                    out.push((m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len(), e.path()));
                }
            }
        }
        out
    }

    /// Bytes in the cache.
    pub fn size(&self) -> u64 {
        self.files().iter().map(|f| f.1).sum()
    }

    /// Removes the least recently used entries until the cache is a tenth under its limit.
    pub fn trim(&self) {
        let mut files = self.files();
        let mut total: u64 = files.iter().map(|f| f.1).sum();
        // A temporary file left by a crash.
        let stale = SystemTime::now() - Duration::from_secs(3600);
        files.retain(|(at, len, p)| {
            let dead = p.extension().is_some_and(|e| e == "tmp") && *at < stale;
            if dead && std::fs::remove_file(p).is_ok() {
                total -= len;
            }
            !dead
        });
        if total > self.limit {
            files.sort();
            let target = self.limit / 10 * 9;
            for (_, len, p) in files {
                if total <= target {
                    break;
                }
                if std::fs::remove_file(&p).is_ok() {
                    total -= len;
                }
            }
        }
        TOTALS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(self.root.clone(), total);
    }

    /// Empties the cache; returns the bytes freed. Other files in the cache folder (work files,
    /// board limits, remembered tracks) stay.
    pub fn clear(&self) -> u64 {
        let freed = self.files().into_iter().filter(|(_, _, p)| std::fs::remove_file(p).is_ok()).map(|f| f.1).sum();
        self.forget_total();
        freed
    }

    // ── What is kept ────────────────────────────────────────────────────────────────────

    /// [`probe::probe`], remembered. Subtitle files next to the video are looked for again
    /// (one can be added without the video changing).
    pub fn probe(&self, ffprobe: &Path, path: &Path) -> Result<MediaInfo, String> {
        let id = FileId::of(path);
        let params = format!("v{PROBE_VERSION} build{}", crate::BUILD.trim());
        if let Some(id) = &id
            && let Some(mut info) = self.get(id, "probe", &params).and_then(|b| serde_json::from_slice::<MediaInfo>(&b).ok())
        {
            info.sidecars = crate::tracks::sidecars(path);
            return Ok(info);
        }
        let info = probe::probe(ffprobe, path)?;
        if let Some(id) = &id
            && let Ok(json) = serde_json::to_vec(&info)
        {
            self.put(id, "probe", &params, &json);
        }
        Ok(info)
    }

    fn scenes_params() -> String {
        format!("v{SCENES_VERSION} thr{SCENE_THRESHOLD}")
    }

    /// The scene cuts known of `path`.
    pub fn scenes(&self, path: &Path) -> Option<SceneMemory> {
        let id = FileId::of(path)?;
        let bytes = self.get(&id, "scenes", &Self::scenes_params())?;
        serde_json::from_slice::<SceneFile>(&bytes).ok().map(SceneFile::into_memory)
    }

    /// Remembers the scene cuts of the file `id` (taken before it was read).
    pub fn put_scenes(&self, id: &FileId, memory: &SceneMemory) {
        if let Ok(json) = serde_json::to_vec(&SceneFile::from_memory(memory)) {
            self.put(id, "scenes", &Self::scenes_params(), &json);
        }
    }
}

/// What the scene searches learnt about one file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SceneMemory {
    /// Hard cuts.
    pub cuts: Vec<f64>,
    /// Where `cuts` is complete.
    pub ranges: Vec<(f64, f64)>,
    /// Pauses and camera moves ("Clip this scene").
    pub soft: SoftCache,
    /// The last scene scan, with how busy each moment was ("Clips from scenes").
    pub scan: Option<SceneScan>,
}

#[derive(Serialize, Deserialize)]
struct SceneFile {
    cuts: Vec<f64>,
    ranges: Vec<(f64, f64)>,
    soft_ranges: Vec<(f64, f64)>,
    /// `(start, end, strength, kind)`.
    soft: Vec<(f64, f64, f32, u8)>,
    /// Every frame's `(time, score, look)`, and the sound's level: what `G` groups shots by.
    frames: Vec<(f64, f32, [f32; SIG_LEN])>,
    levels: Vec<(f64, f32)>,
    scan: Option<ScanFile>,
}

#[derive(Serialize, Deserialize)]
struct ScanFile {
    range: (f64, f64),
    cuts: Vec<f64>,
    activity_start: f64,
    activity: Vec<f32>,
}

const KINDS: [EdgeKind; 6] = [EdgeKind::Cut, EdgeKind::Change, EdgeKind::Pause, EdgeKind::Dip, EdgeKind::Free, EdgeKind::Shot];

impl SceneFile {
    fn from_memory(m: &SceneMemory) -> SceneFile {
        SceneFile {
            cuts: m.cuts.clone(),
            ranges: m.ranges.clone(),
            soft_ranges: m.soft.ranges.clone(),
            soft: m.soft.edges.iter().map(|e| (e.start, e.end, e.strength, KINDS.iter().position(|k| *k == e.kind).unwrap_or(4) as u8)).collect(),
            frames: m.soft.frames.iter().map(|f| (f.t, f.score, f.sig)).collect(),
            levels: m.soft.levels.clone(),
            scan: m.scan.as_ref().map(|s| ScanFile { range: s.range, cuts: s.cuts.clone(), activity_start: s.activity.start, activity: s.activity.bins.clone() }),
        }
    }

    fn into_memory(self) -> SceneMemory {
        let edges = self.soft.into_iter().map(|(start, end, strength, k)| Soft { start, end, strength, kind: KINDS.get(k as usize).copied().unwrap_or(EdgeKind::Free) }).collect();
        SceneMemory {
            cuts: self.cuts,
            ranges: self.ranges,
            soft: SoftCache { ranges: self.soft_ranges, edges, frames: self.frames.into_iter().map(|(t, score, sig)| FrameSig { t, score, sig }).collect(), levels: self.levels },
            scan: self.scan.map(|s| SceneScan { range: s.range, cuts: s.cuts, activity: Activity { start: s.activity_start, bins: s.activity } }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hasami-cache-{tag}-{}", process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn set_time(file: &Path, secs_ago: u64) {
        let f = std::fs::File::options().write(true).open(file).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(secs_ago)).unwrap();
    }

    #[test]
    fn a_hit_needs_the_same_file_and_settings() {
        let d = scratch("hit");
        let video = d.join("v.mp4");
        std::fs::write(&video, b"one").unwrap();
        set_time(&video, 1000);
        let store = Store::at(d.join("cache"), 10 * MB);
        let id = FileId::of(&video).unwrap();
        assert_eq!(store.get(&id, "strip", "a"), None);
        store.put(&id, "strip", "a", b"pictures");
        assert_eq!(store.get(&id, "strip", "a").as_deref(), Some(&b"pictures"[..]));
        // Other settings, another kind: misses.
        assert_eq!(store.get(&id, "strip", "b"), None);
        assert_eq!(store.get(&id, "wave", "a"), None);
        // Another path to the same file is the same file.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&video, d.join("link.mp4")).unwrap();
            assert_eq!(FileId::of(&d.join("link.mp4")), Some(id.clone()));
        }
        // The same size, another modification time: a miss.
        set_time(&video, 10);
        let touched = FileId::of(&video).unwrap();
        assert!(touched.size == id.size && touched.mtime != id.mtime);
        assert_eq!(store.get(&touched, "strip", "a"), None);
        // Another size: a miss.
        std::fs::write(&video, b"longer").unwrap();
        assert_eq!(store.get(&FileId::of(&video).unwrap(), "strip", "a"), None);
        assert_eq!(FileId::of(&d.join("gone.mp4")), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_damaged_or_older_entry_is_a_miss_and_goes() {
        let d = scratch("bad");
        let video = d.join("v.mp4");
        std::fs::write(&video, b"x").unwrap();
        let store = Store::at(d.join("cache"), 10 * MB);
        let id = FileId::of(&video).unwrap();
        for damage in [0usize, 1] {
            store.put(&id, "wave", "a", &[7; 100]);
            let file = store.file(&id, "wave", "a");
            let mut bytes = std::fs::read(&file).unwrap();
            if damage == 0 {
                bytes.truncate(bytes.len() - 1);
            } else {
                bytes[4] = 99;
            }
            std::fs::write(&file, bytes).unwrap();
            assert_eq!(store.get(&id, "wave", "a"), None);
            assert!(!file.exists());
        }
        // Nothing temporary is left behind.
        assert!(std::fs::read_dir(d.join("cache/media")).unwrap().flatten().all(|e| e.path().extension().is_none_or(|x| x != "tmp")));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_least_recently_used_go_first_and_clear_empties_only_the_cache() {
        let d = scratch("lru");
        let video = d.join("v.mp4");
        std::fs::write(&video, b"x").unwrap();
        let root = d.join("cache");
        let store = Store::at(&root, 3500);
        let id = FileId::of(&video).unwrap();
        // Three entries of about 1 kB each (header included) fit; a fourth doesn't.
        for (i, name) in ["a", "b", "c"].iter().enumerate() {
            store.put(&id, "strip", name, &[1; 800]);
            set_time(&store.file(&id, "strip", name), 300 - i as u64 * 100);
        }
        // "a" is the oldest, but reading it makes it the newest.
        assert!(store.get(&id, "strip", "a").is_some());
        store.put(&id, "strip", "d", &[1; 800]);
        assert!(store.get(&id, "strip", "b").is_none(), "the least recently used went");
        assert!(store.get(&id, "strip", "a").is_some() && store.get(&id, "strip", "d").is_some());
        assert!(store.size() <= 3500);
        // An entry over the whole limit is not kept.
        store.put(&id, "strip", "huge", &[0; 5000]);
        assert!(store.get(&id, "strip", "huge").is_none());
        // Old builds' files count and go too; other files in the folder stay.
        std::fs::create_dir_all(root.join("waves")).unwrap();
        std::fs::write(root.join("waves/old.u8"), [0; 100]).unwrap();
        std::fs::write(root.join("tracks.json"), b"{}").unwrap();
        let size = store.size();
        assert_eq!(store.clear(), size);
        assert_eq!(store.size(), 0);
        assert!(root.join("tracks.json").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn scene_cuts_come_back_and_the_probe_needs_no_second_look() {
        let d = scratch("scenes");
        let video = d.join("v.mp4");
        std::fs::write(&video, b"x").unwrap();
        let store = Store::at(d.join("cache"), 10 * MB);
        let memory = SceneMemory {
            cuts: vec![1.5, 9.0],
            ranges: vec![(0.0, 20.0)],
            soft: SoftCache {
                ranges: vec![(0.0, 5.0)],
                edges: vec![Soft { start: 2.0, end: 1.8, strength: 0.5, kind: EdgeKind::Pause }, Soft { start: 3.0, end: 3.0, strength: 0.2, kind: EdgeKind::Shot }],
                frames: vec![FrameSig { t: 0.5, score: 1.5, sig: [0.25; SIG_LEN] }],
                levels: vec![(0.5, -120.0)],
            },
            scan: Some(SceneScan { range: (0.0, 20.0), cuts: vec![1.5, 9.0], activity: Activity { start: 0.0, bins: vec![0.5, 1.0] } }),
        };
        assert_eq!(store.scenes(&video), None);
        store.put_scenes(&FileId::of(&video).unwrap(), &memory);
        assert_eq!(store.scenes(&video), Some(memory));
        // A remembered probe answers with an ffprobe that doesn't exist.
        let id = FileId::of(&video).unwrap();
        let info = MediaInfo { duration: 12.0, width: 640, height: 360, has_video: true, ..Default::default() };
        let params = format!("v{PROBE_VERSION} build{}", crate::BUILD.trim());
        store.put(&id, "probe", &params, &serde_json::to_vec(&info).unwrap());
        assert_eq!(store.probe(Path::new("/nonexistent/ffprobe"), &video), Ok(info));
        std::fs::write(&video, b"changed").unwrap();
        assert!(store.probe(Path::new("/nonexistent/ffprobe"), &video).is_err());
        assert_eq!(store.scenes(&video), None);
        let _ = std::fs::remove_dir_all(&d);
    }
}
