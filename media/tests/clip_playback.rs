//! The preview plays a clip as the export will: mpv takes the clip's speed (keeping the
//! pitch), its volume up to 200%, an A–B loop and a crop filter, and a file that is not a
//! video is an error, never a hang. Silent (`ao=null`); skipped when ffmpeg or libmpv is missing.

use std::time::{Duration, Instant};

use hasami_media::frames::make_test_clip;
use hasami_media::{Options, Player};

fn player() -> Option<(Player, std::path::PathBuf, std::path::PathBuf)> {
    let Some(ffmpeg) = hasami_core::tools::which("ffmpeg") else {
        eprintln!("skipped: no ffmpeg");
        return None;
    };
    if let Err(e) = hasami_media::libmpv_version() {
        eprintln!("skipped: {e}");
        return None;
    }
    let dir = std::env::temp_dir().join(format!("hasami-test-playback-{}-{:?}", std::process::id(), std::thread::current().id()));
    std::fs::create_dir_all(&dir).unwrap();
    let clip = dir.join("clip.mp4");
    make_test_clip(&ffmpeg, &clip, 320, 180, 30, 3.0).unwrap();
    let p = Player::new(Options::headless(), Box::new(|_| {}), Box::new(|_| {})).unwrap();
    Some((p, clip, dir))
}

/// Async property sets land in order; wait until a read sees the last one.
fn settled(p: &Player, name: &str, want: f64) -> bool {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        if p.get_f64(name).is_some_and(|v| (v - want).abs() < 1e-6) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

#[test]
fn clip_speed_volume_loop_and_crop() {
    let Some((p, clip, dir)) = player() else { return };
    let wait = Duration::from_secs(20);
    p.load_and_wait(&clip, Some(0.0), wait).unwrap();
    p.set_speed(1.5);
    assert!(settled(&p, "speed", 1.5));
    p.set_prop("volume", "140");
    assert!(settled(&p, "volume", 140.0), "volume-max must allow 140%");
    p.set_prop("ab-loop-a", "0.500000");
    p.set_prop("ab-loop-b", "1.500000");
    assert!(settled(&p, "ab-loop-b", 1.5));
    // The same filter string the app builds for a centred square crop.
    p.set_prop("vf", "lavfi=[crop=iw*0.56250:ih*1.00000:iw*0.21875:ih*0.00000]");
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end && p.get_i64("dwidth") != Some(180) {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!((p.get_i64("dwidth"), p.get_i64("dheight")), (Some(180), Some(180)));
    p.set_prop("vf", "");
    p.seek_and_wait(1.0, wait).unwrap();
    drop(p);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_file_that_is_not_a_video_is_an_error() {
    let Some((p, _, dir)) = player() else { return };
    let junk = dir.join("junk.mp4");
    std::fs::write(&junk, b"not a video\n".repeat(100)).unwrap();
    let t0 = Instant::now();
    let err = p.load_and_wait(&junk, Some(0.0), Duration::from_secs(20)).unwrap_err();
    assert!(t0.elapsed() < Duration::from_secs(10), "it must fail fast, not time out");
    assert!(err.contains("mpv could not open it"), "{err}");
    // A missing file too.
    assert!(p.load_and_wait(&dir.join("gone.mp4"), None, Duration::from_secs(20)).is_err());
    // And the player still works afterwards.
    let ffmpeg = hasami_core::tools::which("ffmpeg").unwrap();
    let ok = dir.join("ok.mp4");
    make_test_clip(&ffmpeg, &ok, 320, 180, 30, 1.0).unwrap();
    p.load_and_wait(&ok, Some(0.0), Duration::from_secs(20)).unwrap();
    drop(p);
    let _ = std::fs::remove_dir_all(&dir);
}
