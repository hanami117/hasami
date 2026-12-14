//! The preview lands on exact frames: libmpv's SW render after an exact seek matches ffmpeg's
//! frame N better than frames N-1 and N+1. Uses a generated clip in a temp folder; skipped (with
//! a note) when ffmpeg or libmpv is missing.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use hasami_media::frames::{frame_bgra, make_test_clip, mean_abs_diff};
use hasami_media::{Options, Player, VideoFrame};

#[test]
fn exact_seek_matches_ffmpeg_frames() {
    let Some(ffmpeg) = hasami_core::tools::which("ffmpeg") else {
        eprintln!("skipped: no ffmpeg");
        return;
    };
    if let Err(e) = hasami_media::libmpv_version() {
        eprintln!("skipped: {e}");
        return;
    }
    let dir = std::env::temp_dir().join(format!("hasami-test-exact-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let clip = dir.join("clip.mp4");
    let (w, h, fps) = (320u32, 180u32, 30u32);
    make_test_clip(&ffmpeg, &clip, w, h, fps, 3.0).unwrap();

    let last: Arc<Mutex<Option<VideoFrame>>> = Arc::default();
    let l2 = last.clone();
    let player = Player::new(Options::headless(), Box::new(move |f| *l2.lock().unwrap() = Some(f)), Box::new(|_| {})).unwrap();
    let wait = Duration::from_secs(20);
    player.load_and_wait(&clip, Some(0.0), wait).unwrap();

    for n in [0u64, 1, 37, 45, 71, 88] {
        // mpv's exact seek shows the first frame whose time is at or after the target.
        player.seek_and_wait(hasami_media::player::frame_seek_time(n, fps as f64), wait).unwrap();
        let frame = last.lock().unwrap().take().expect("a frame");
        if let Ok(d) = std::env::var("HASAMI_TEST_DUMP") {
            std::fs::write(format!("{d}/mpv-{n}.bgra"), &frame.bgra).unwrap();
            std::fs::write(format!("{d}/ff-{n}.bgra"), frame_bgra(&ffmpeg, &clip, n, w, h).unwrap()).unwrap();
            eprintln!("pos {:?} est {:?}", player.get_f64("time-pos"), player.get_i64("estimated-frame-number"));
        }
        assert_eq!((frame.width, frame.height), (w, h));
        assert!(frame.bgra.chunks(4).all(|p| p[3] == 255), "alpha must be 255");
        let diff = |k: u64| mean_abs_diff(&frame.bgra, &frame_bgra(&ffmpeg, &clip, k, w, h).unwrap());
        let here = diff(n);
        let next = diff(n + 1);
        eprintln!("frame {n}: diff {here:.2}, next {next:.2}");
        assert!(here < 5.0, "frame {n}: too far from ffmpeg's ({here:.2})");
        assert!(here < next, "frame {n}: closer to the next frame ({here:.2} vs {next:.2})");
        if n > 0 {
            let prev = diff(n - 1);
            assert!(here < prev, "frame {n}: closer to the previous frame ({here:.2} vs {prev:.2})");
        }
    }
    drop(player);
    let _ = std::fs::remove_dir_all(&dir);
}
