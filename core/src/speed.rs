//! Export speed switches, shared by every export of the process. The app sets them from its
//! settings; `HASAMI_ENCODE_*` variables override them (the benchmark in `scripts/bench/` turns
//! each one off to measure it). Measured in `docs/perf/encode-bench.md`.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::targets::Encoder;

/// In `config.toml` as `[speed]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpeedOptions {
    /// Sized two-pass exports first write the cut, filtered and scaled picture once to a
    /// lossless work file (the mezzanine); pass 1, pass 2 and retries read that small file
    /// instead of decoding and scaling the source again.
    pub mezzanine: bool,
    /// Decode the source on the graphics card (NVDEC) for the mezzanine, with the CPU as the
    /// fallback.
    pub gpu_decode: bool,
    /// A whole file that already fits the target (codecs, size, limits) is copied, not
    /// encoded again.
    pub stream_copy: bool,
    /// Outputs of one export made at once: 0 = by the encoder and the cores, 1 = one at a time.
    pub parallel: usize,
    /// Learn from finished encodes how each encoder lands against its bitrate, and aim the
    /// first attempt with it (`ratemodel`).
    pub learn: bool,
}

impl Default for SpeedOptions {
    fn default() -> Self {
        SpeedOptions { mezzanine: true, gpu_decode: true, stream_copy: true, parallel: 0, learn: true }
    }
}

static OPTS: Mutex<Option<SpeedOptions>> = Mutex::new(None);

/// The app's choice (from its settings).
pub fn set(o: SpeedOptions) {
    *OPTS.lock().unwrap_or_else(|e| e.into_inner()) = Some(o);
}

fn env_flag(name: &str) -> Option<bool> {
    match std::env::var(name).ok()?.trim() {
        "0" | "off" | "false" | "no" => Some(false),
        "1" | "on" | "true" | "yes" => Some(true),
        _ => None,
    }
}

/// The switches in force: the app's choice (else the defaults), then the environment.
pub fn options() -> SpeedOptions {
    let mut o = OPTS.lock().unwrap_or_else(|e| e.into_inner()).unwrap_or_default();
    if let Some(v) = env_flag("HASAMI_ENCODE_MEZZ") {
        o.mezzanine = v;
    }
    if let Some(v) = env_flag("HASAMI_ENCODE_NVDEC") {
        o.gpu_decode = v;
    }
    if let Some(v) = env_flag("HASAMI_ENCODE_COPY") {
        o.stream_copy = v;
    }
    if let Some(v) = env_flag("HASAMI_ENCODE_LEARN") {
        o.learn = v;
    }
    if let Ok(v) = std::env::var("HASAMI_ENCODE_PARALLEL") {
        match v.trim() {
            "off" | "no" | "false" => o.parallel = 1,
            "auto" => o.parallel = 0,
            n => o.parallel = n.parse().unwrap_or(o.parallel),
        }
    }
    o
}

pub fn cores() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get())
}

/// How many outputs of one export to make at once: no single encoder keeps 12 threads busy
/// on a clip-sized picture, so two side by side nearly halve the time.
pub fn parallel_outputs(enc: Encoder, outputs: usize) -> usize {
    parallel_for(options().parallel, enc, outputs, cores())
}

pub fn parallel_for(choice: usize, enc: Encoder, outputs: usize, cores: usize) -> usize {
    if outputs < 2 {
        return 1;
    }
    let n = match choice {
        // One per 6 threads: VP9 at 720p keeps ~5 busy, x264 ~9. Measured on 12 threads, 10
        // VP9 clips: 2 at once 320 s, 3 at once 329 s, one at a time 687 s.
        0 => {
            let _ = enc;
            (cores / 6).clamp(1, 4)
        }
        n => n.min(8),
    };
    n.min(outputs).max(1)
}

/// ffmpeg threads for each of `par` jobs sharing the machine (0 = ffmpeg's own choice).
pub fn threads_each(par: usize) -> u32 {
    if par <= 1 { 0 } else { (cores() / par).max(1) as u32 }
}

/// NVDEC failed once (no NVIDIA card, no driver, a codec it can't decode): the rest of this
/// run decodes on the CPU without trying again.
static NO_NVDEC: AtomicBool = AtomicBool::new(false);

/// GPU decoding is wanted and has not failed yet. Never on macOS (no CUDA there).
pub fn nvdec_usable() -> bool {
    !cfg!(target_os = "macos") && options().gpu_decode && !NO_NVDEC.load(Ordering::Relaxed)
}

pub fn nvdec_failed() {
    NO_NVDEC.store(true, Ordering::Relaxed);
}

/// Free bytes on the file system of `dir` (None when unknown).
pub fn free_bytes(dir: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
        // SAFETY: statvfs fills the struct we pass for a NUL-terminated path.
        unsafe {
            let mut s: libc::statvfs = std::mem::zeroed();
            if libc::statvfs(c.as_ptr(), &mut s) != 0 {
                return None;
            }
            #[allow(clippy::unnecessary_cast)]
            Some(s.f_bavail as u64 * s.f_frsize as u64)
        }
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outputs_at_once() {
        // One output, or "one at a time": one.
        assert_eq!(parallel_for(0, Encoder::Vp9, 1, 12), 1);
        assert_eq!(parallel_for(1, Encoder::Vp9, 10, 12), 1);
        // Auto: one per 6 threads, at most 4.
        assert_eq!(parallel_for(0, Encoder::Vp9, 10, 12), 2);
        assert_eq!(parallel_for(0, Encoder::X264, 10, 12), 2);
        assert_eq!(parallel_for(0, Encoder::Vp9, 10, 4), 1);
        assert_eq!(parallel_for(0, Encoder::Vp9, 10, 64), 4);
        // A number is taken as it is, up to 8 and the outputs.
        assert_eq!(parallel_for(5, Encoder::X264, 3, 12), 3);
        assert_eq!(parallel_for(20, Encoder::X264, 30, 12), 8);
    }
}
