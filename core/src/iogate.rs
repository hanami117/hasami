//! One queue of disk work per source file. A film on a slow external disk can't be read by the
//! thumbnails, the waveform, a scene scan and the preview at once: they only slow each other
//! down. Work the user is waiting for (the thumbnails and waveform of what is on screen, "Clip
//! this scene") is *urgent*; the rest (a full scan, the waveform of the parts out of view) calls
//! [`wait_background`] and waits for the urgent work on that file to finish.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

static GATES: Mutex<Option<HashMap<PathBuf, Arc<AtomicUsize>>>> = Mutex::new(None);

fn gate(path: &Path) -> Arc<AtomicUsize> {
    let mut g = GATES.lock().unwrap_or_else(|e| e.into_inner());
    g.get_or_insert_with(HashMap::new).entry(path.to_path_buf()).or_default().clone()
}

/// Urgent work on a file is going on while this is alive.
pub struct Urgent(Arc<AtomicUsize>);

impl Drop for Urgent {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Marks urgent work on `path` until the guard is dropped.
pub fn urgent(path: &Path) -> Urgent {
    let g = gate(path);
    g.fetch_add(1, Ordering::SeqCst);
    Urgent(g)
}

/// Whether urgent work on `path` is going on.
pub fn busy(path: &Path) -> bool {
    gate(path).load(Ordering::SeqCst) > 0
}

/// Blocks while urgent work on `path` runs. False when `cancel` was set meanwhile.
pub fn wait_background(path: &Path, cancel: &AtomicBool) -> bool {
    let g = gate(path);
    while g.load(Ordering::SeqCst) > 0 {
        if cancel.load(Ordering::SeqCst) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    !cancel.load(Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_waits_for_urgent_work_on_the_same_file_only() {
        let (a, b) = (Path::new("/v/gate-a.mkv"), Path::new("/v/gate-b.mkv"));
        let cancel = AtomicBool::new(false);
        assert!(wait_background(a, &cancel));
        let u = urgent(a);
        assert!(busy(a) && !busy(b));
        assert!(wait_background(b, &cancel));
        // A cancelled wait gives up.
        let stop = AtomicBool::new(true);
        assert!(!wait_background(a, &stop));
        // It goes on once the urgent work is done.
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            drop(u);
        });
        let began = std::time::Instant::now();
        assert!(wait_background(a, &cancel));
        assert!(began.elapsed() >= Duration::from_millis(100));
        t.join().unwrap();
        assert!(!busy(a));
    }
}
