//! Single frames with the ffmpeg CLI (spawned with an argv vector, never a shell). Stage 2 uses
//! them to check the preview's frames; thumbnails come later (ARCHITECTURE.md §3.5).

use std::path::Path;
use std::process::{Command, Stdio};

/// Frame number `n` (0-based, decode order = display order for our test media) of `path`,
/// scaled to `w × h`, as packed BGRA. The colour matrix is BT.709, as mpv uses for HD video.
pub fn frame_bgra(ffmpeg: &Path, path: &Path, n: u64, w: u32, h: u32) -> Result<Vec<u8>, String> {
    let vf = format!("select=eq(n\\,{n}),scale={w}:{h}:in_color_matrix=bt709:flags=bicubic,format=bgra");
    let out = Command::new(ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-i"])
        .arg(path)
        .args(["-vf", &vf, "-frames:v", "1", "-f", "rawvideo", "-"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("ffmpeg: {e}"))?;
    let want = w as usize * h as usize * 4;
    if !out.status.success() || out.stdout.len() != want {
        return Err(format!("ffmpeg gave {} bytes, wanted {want}: {}", out.stdout.len(), String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(out.stdout)
}

/// Mean absolute difference per channel (B, G, R) of two BGRA buffers, 0–255.
pub fn mean_abs_diff(a: &[u8], b: &[u8]) -> f64 {
    let n = a.len().min(b.len());
    if n == 0 {
        return f64::INFINITY;
    }
    let mut sum = 0u64;
    let mut count = 0u64;
    for (pa, pb) in a[..n].as_chunks::<4>().0.iter().zip(b[..n].as_chunks::<4>().0) {
        for c in 0..3 {
            sum += pa[c].abs_diff(pb[c]) as u64;
        }
        count += 3;
    }
    sum as f64 / count as f64
}

/// Generates a test clip with ffmpeg's `testsrc2` (moving pattern + the frame number burnt in,
/// if ffmpeg has drawtext) and a sine tone: `w × h`, `fps`, `secs` long, H.264 in MP4 tagged BT.709.
pub fn make_test_clip(ffmpeg: &Path, out: &Path, w: u32, h: u32, fps: u32, secs: f64) -> Result<(), String> {
    let mut v = format!("testsrc2=s={w}x{h}:r={fps}:d={secs}");
    // Homebrew's ffmpeg has no drawtext (no freetype): the frames still differ without numbers.
    if hasami_core::tools::has_filter(ffmpeg, "drawtext") {
        v.push_str(",drawtext=text=%{n}:fontsize=h/6:fontcolor=white:box=1:boxcolor=black:x=(w-tw)/2:y=(h-th)/2");
    }
    let a = format!("sine=f=440:d={secs}");
    let status = Command::new(ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-f", "lavfi", "-i", &v, "-f", "lavfi", "-i", &a])
        .args(["-c:v", "libx264", "-preset", "veryfast", "-g", "48", "-pix_fmt", "yuv420p"])
        .args(["-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-color_range", "tv"])
        .args(["-c:a", "aac", "-shortest"])
        .arg(out)
        .stdin(Stdio::null())
        .status()
        .map_err(|e| format!("ffmpeg: {e}"))?;
    if status.success() { Ok(()) } else { Err(format!("ffmpeg failed: {status}")) }
}
