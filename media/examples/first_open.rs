//! How long the first open of a file takes: thumbnails and waveform as the app makes them, into
//! a scratch cache that starts empty (the file is only read).
//!
//! ```sh
//! cargo run --release -p hasami-media --example first_open -- FILE [--no-wave] [--wave-secs N]
//! ```
//! Times are from the start of the run. `coarse` is when every 8th thumbnail is there (the
//! timeline shows pictures from end to end), `view` when the waveform around the start is.
//! `--wave-secs` stops the waveform early.
//! To read from the disk again, drop the file's pages first: `dd if=FILE iflag=nocache count=0`.

use std::path::{Path, PathBuf};
use std::time::Instant;

use hasami_media::thumbs::{self, Strip};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let file = PathBuf::from(args.first().expect("usage: first_open FILE [--no-wave] [--wave-secs N]"));
    let limit: f64 = args.iter().position(|a| a == "--wave-secs").and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(f64::MAX);
    let cache = std::env::temp_dir().join(format!("hasami-first-open-{}", std::process::id()));
    // SAFETY: before any other thread exists.
    unsafe { std::env::set_var("XDG_CACHE_HOME", &cache) };
    let (ffmpeg, ffprobe) = (Path::new("ffmpeg"), Path::new("ffprobe"));

    let t0 = Instant::now();
    let info = hasami_core::probe::probe(ffprobe, &file).expect("probe");
    hasami_core::analyse::set_hdr(&file, info.hdr.as_ref().map(|h| h.kind()));
    println!("{} {}x{} {:.0} s {:.1} GB, probe {:.2} s", info.vcodec, info.width, info.height, info.duration, info.size_bytes as f64 / 1e9, t0.elapsed().as_secs_f64());

    // The app's order: the strip coarse, then the waveform of the view, then the rest of the
    // strip, then the rest of the waveform.
    let began = Instant::now();
    let at = || began.elapsed().as_secs_f64();
    let wave = !args.iter().any(|a| a == "--no-wave") && info.has_audio;
    let view = (-300.0, 300.0);
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let urgent = thumbs::wave_order(info.duration, view).iter().filter(|p| p.1).count();
    let wave_view = std::cell::Cell::new(None);
    let wave_pass = |view_only: bool| {
        let (mut pieces, mut seen) = (0usize, None);
        let on_piece = |_: usize, _: &[u8]| {
            pieces += 1;
            if pieces == urgent {
                seen = Some(at());
            }
            at() < limit
        };
        let _ = if view_only { thumbs::waveform_view(ffmpeg, &file, info.duration, view, &cancel, on_piece) } else { thumbs::waveform_pieces(ffmpeg, &file, info.duration, view, &cancel, on_piece) };
        if view_only {
            wave_view.set(seen);
        }
        pieces
    };
    if !args.iter().any(|a| a == "--no-thumbs") {
        let strip = Strip::for_video(info.duration, info.width, info.height);
        let mut have = vec![false; strip.count];
        let (mut first, mut coarse) = (None, None);
        let mut staged = false;
        thumbs::thumbnails_staged(
            ffmpeg,
            &file,
            &strip,
            &info,
            || {
                staged = true;
                if wave {
                    wave_pass(true);
                }
            },
            |i, _| {
                have[i] = true;
                first.get_or_insert(at());
                if coarse.is_none() && have.iter().step_by(8).all(|h| *h) {
                    coarse = Some(at());
                }
                true
            },
        )
        .expect("thumbnails");
        println!("thumbnails: {} of step {} s; first {:.2} s, coarse {:.2} s, all {:.2} s{}", strip.count, strip.step, first.unwrap_or(0.0), coarse.unwrap_or(0.0), at(), if staged { " (waveform of the view in between)" } else { "" });
    }
    if wave {
        if wave_view.get().is_none() {
            wave_pass(true);
        }
        let pieces = wave_pass(false);
        println!("waveform: view at {:.2} s, {pieces} pieces, done {:.2} s", wave_view.get().unwrap_or(0.0), at());
    }
    let _ = std::fs::remove_dir_all(cache);
}
