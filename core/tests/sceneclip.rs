//! "Clip this scene" on generated media: hard cuts, a long scene with pauses in the sound.
//! Skipped (with a note) when ffmpeg is missing.
//!
//! The bench (`HASAMI_BENCH_4K=1 cargo test --release -p hasami-core --test sceneclip -- --nocapture bench`)
//! makes a 10 min 4K file in the temp folder and times the local scan against the full scan.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use hasami_core::analyse::{self, ScanOpts};
use hasami_core::sceneclip::{self, EdgeKind, Known, Why};
use hasami_core::tools::which;

fn root() -> PathBuf {
    let d = std::env::temp_dir().join(format!("hasami-sceneclip-it-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn ffmpeg(args: &[&str]) {
    let st = Command::new("ffmpeg").args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"]).args(args).stdin(Stdio::null()).status().unwrap();
    assert!(st.success(), "ffmpeg {args:?}");
}

/// 160 s, 320×180, 25 fps, four scenes of many shots each:
/// - 0–20 s: testsrc2 and its mirror image, switching every 1.5 s (13 cuts, one look);
/// - 20–45 s: smptebars and its mirror, every 2 s, with a two-frame white flash at 33 s;
/// - 45–145 s: testsrc, one long shot;
/// - 145–160 s: rgbtestsrc and its mirror, every 1 s.
///
/// A tone all the way, silent around each scene change (0.3 s each side) and at 80.0–81.5 s
/// and 115.0–116.5 s inside the long shot.
fn four_scenes(dir: &Path) -> PathBuf {
    let out = dir.join("four.mp4");
    let shots = |src: &str, secs: u32, every: f64, extra: &str| format!("{src}=size=320x180:rate=25:duration={secs},split[x{src}][y{src}];[y{src}]hflip[f{src}];[x{src}][f{src}]blend=all_expr='if(mod(floor(T/{every}),2),B,A)'{extra}[{src}]");
    let fc = [
        shots("testsrc2", 20, 1.5, ""),
        shots("smptebars", 25, 2.0, ",drawbox=enable='between(t\\,13\\,13.07)':c=white:t=fill"),
        "testsrc=size=320x180:rate=25:duration=100[testsrc]".to_string(),
        shots("rgbtestsrc", 15, 1.0, ""),
        "[testsrc2][smptebars][testsrc][rgbtestsrc]concat=n=4:v=1,format=yuv420p[v]".to_string(),
    ]
    .join(";");
    let quiet = [(19.7, 20.3), (44.7, 45.3), (80.0, 81.5), (115.0, 116.5), (144.7, 145.3)].iter().map(|(a, b)| format!("*not(between(t\\,{a}\\,{b}))")).collect::<String>();
    let tone = format!("aevalsrc=0.4*sin(2*PI*440*t){quiet}:s=48000:d=160");
    ffmpeg(&[
        "-f", "lavfi", "-i", &tone, "-filter_complex", &fc, "-map", "[v]", "-map", "0:a",
        "-c:v", "libx264", "-preset", "ultrafast", "-g", "50", "-c:a", "aac", "-shortest", out.to_str().unwrap(),
    ]);
    out
}

#[test]
fn g_groups_shots_into_scenes_and_soft_cuts_long_ones() {
    let Some(ff) = which("ffmpeg") else {
        eprintln!("note: ffmpeg not found, skipping the scene clip test");
        return;
    };
    let file = four_scenes(&root());
    let (dur, max, min) = (160.0, 60.0, 10.0);
    let cancel = AtomicBool::new(false);
    let opts = ScanOpts { gpu: false, jobs: 2 };
    let mut known = Known::default();
    let g = |known: &mut Known, t: f64, whole: bool| {
        let f = sceneclip::find_scene(&ff, &file, t, dur, min, true, known, opts, &cancel, &mut |_| {}).unwrap().unwrap();
        known.merge(&f);
        (sceneclip::decide(known, t, dur, min, max, whole).expect("settled after the scan"), f.read)
    };
    let near = |a: f64, b: f64, tol: f64| (a - b).abs() <= tol;

    // Many quick shots of one look, then silence and a new look: the scene is 0–20, not a shot.
    let (p, read) = g(&mut known, 10.0, false);
    assert_eq!(p.why, Why::Whole, "{p:?}");
    assert!(near(p.range.0, 0.0, 0.05) && near(p.range.1, 20.0, 0.1), "{p:?}");
    assert!(read <= 60.5, "read {read}");
    // The raw detector sees every switch; the shots are there, short, and weak as scene ends.
    let st = sceneclip::scene_state(&known, 10.0, dur, min).unwrap();
    let inner: Vec<_> = st.cuts.iter().filter(|c| c.at > 1.0 && c.at < 19.0).collect();
    assert!(inner.len() >= 10, "{:?}", st.cuts);
    assert!(inner.iter().all(|c| c.strength < sceneclip::SCENE_BREAK), "{inner:?}");
    // The flash at 33 s fires the raw detector, and is no cut at all.
    assert!(known.soft.frames.iter().filter(|f| (f.t - 33.05).abs() < 0.2 && f64::from(f.score) >= analyse::SCENE_THRESHOLD).count() >= 2);
    assert!(!st.cuts.iter().any(|c| (c.at - 33.0).abs() < 0.3), "{:?}", st.cuts);
    assert!(!known.cuts.iter().any(|c| (c - 33.0).abs() < 0.3), "{:?}", known.cuts);

    // The second scene, whole; Shift+G the same.
    let (p, _) = g(&mut known, 30.0, false);
    assert!(near(p.range.0, 20.0, 0.1) && near(p.range.1, 45.0, 0.1) && p.why == Why::Whole, "{p:?}");
    let (p, _) = g(&mut known, 30.0, true);
    assert!(near(p.range.0, 20.0, 0.1) && near(p.range.1, 45.0, 0.1) && p.why == Why::Uncapped, "{p:?}");

    // The 100 s shot: cut at the two pauses, inside min..max, holding the playhead.
    let (p, _) = g(&mut known, 100.0, false);
    assert!(near(p.scene.0, 45.0, 0.1) && near(p.scene.1, 145.0, 0.1), "{p:?}");
    assert_eq!(p.why, Why::Soft { start: EdgeKind::Pause, end: EdgeKind::Pause }, "{p:?} {:?}", known.soft.edges);
    assert!(near(p.range.0, 81.25, 0.2) && near(p.range.1, 115.25, 0.2), "{p:?}");
    assert!(p.len() >= min && p.len() <= max);
    // Shift+G there: all 100 s.
    let (p, _) = g(&mut known, 100.0, true);
    assert!(near(p.range.0, 45.0, 0.1) && near(p.range.1, 145.0, 0.1), "{p:?}");

    // Pressed again in the same scene: nothing to read.
    let (_, read) = g(&mut known, 101.0, false);
    assert_eq!(read, 0.0);
    // The last scene: 15 s of one-second shots, to the end.
    let (p, _) = g(&mut known, 150.0, false);
    assert!(near(p.range.0, 145.0, 0.1) && near(p.range.1, 160.0, 0.1), "{p:?}");

    // The local cuts are the full scan's cuts (read the rest first).
    let rest = sceneclip::missing(&known.ranges, (0.0, dur));
    if !rest.is_empty() {
        known.merge(&sceneclip::scan_stretches(&ff, &file, &rest, true, opts, &cancel, &mut |_| {}).unwrap().unwrap());
    }
    let full = analyse::scan_scenes(&ff, &file, (0.0, dur), opts, &cancel, |_| {}).unwrap().unwrap();
    assert!(!full.cuts.iter().any(|c| (c - 33.0).abs() < 0.3), "{:?}", full.cuts);
    assert_eq!(full.cuts.len(), known.cuts.len(), "{:?} vs {:?}", full.cuts, known.cuts);
    for (a, b) in full.cuts.iter().zip(&known.cuts) {
        assert!(near(*a, *b, 0.05), "{:?} vs {:?}", full.cuts, known.cuts);
    }
}

/// Times G against the full scan on a generated 10 min 4K file (H.264). Opt-in: it makes a
/// ~1 GB file.
#[test]
fn bench_local_against_full() {
    if std::env::var("HASAMI_BENCH_4K").is_err() {
        return;
    }
    let Some(ff) = which("ffmpeg") else { return };
    let dir = std::env::temp_dir().join("hasami-bench-4k");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("ten-4k.mp4");
    if !file.exists() {
        // One minute in four shots, then copied ten times (the joins are cuts too).
        let part = dir.join("part.mp4");
        let v = |src: &str| format!("{src}=size=3840x2160:rate=30:duration=15");
        ffmpeg(&[
            "-f", "lavfi", "-i", &v("testsrc2"), "-f", "lavfi", "-i", &v("testsrc"), "-f", "lavfi", "-i", &v("rgbtestsrc"), "-f", "lavfi", "-i", &v("smptehdbars"),
            "-f", "lavfi", "-i", "sine=frequency=330:sample_rate=48000:duration=60",
            "-filter_complex", "[0:v][1:v][2:v][3:v]concat=n=4:v=1[v]", "-map", "[v]", "-map", "4:a",
            "-c:v", "libx264", "-preset", "ultrafast", "-crf", "23", "-g", "60", "-pix_fmt", "yuv420p", "-c:a", "aac", part.to_str().unwrap(),
        ]);
        let list = dir.join("list.txt");
        std::fs::write(&list, "file 'part.mp4'\n".repeat(10)).unwrap();
        ffmpeg(&["-f", "concat", "-safe", "0", "-i", list.to_str().unwrap(), "-c", "copy", file.to_str().unwrap()]);
    }
    let dur = 600.0;
    let cancel = AtomicBool::new(false);
    for t in [307.0, 322.0] {
        let t0 = Instant::now();
        let f = sceneclip::find_scene(&ff, &file, t, dur, 10.0, true, &Known::default(), ScanOpts::default(), &cancel, &mut |_| {}).unwrap().unwrap();
        let mut k = Known::default();
        k.merge(&f);
        println!("G at {t} s, nothing known: {:.2} s, read {:.0} s of the source, scene {:?}", t0.elapsed().as_secs_f64(), f.read, sceneclip::scene_known(&k.cuts, &k.ranges, t, dur));
    }
    let t0 = Instant::now();
    let full = analyse::scan_scenes(&ff, &file, (0.0, dur), ScanOpts::default(), &cancel, |_| {}).unwrap().unwrap();
    println!("full scan (the old G): {:.2} s, {} cuts", t0.elapsed().as_secs_f64(), full.cuts.len());
}

/// 700 s of one shot (no cut, 160×90): G stops 5 minutes each side of the playhead, with one
/// progress that never goes back and a band that only grows.
#[test]
fn g_stops_at_the_cap_with_one_steady_progress() {
    let Some(ff) = which("ffmpeg") else {
        eprintln!("note: ffmpeg not found, skipping the cap test");
        return;
    };
    let dir = root();
    let file = dir.join("oneshot.mp4");
    ffmpeg(&["-f", "lavfi", "-i", "testsrc=size=160x90:rate=10:duration=700", "-c:v", "libx264", "-preset", "ultrafast", "-g", "50", "-pix_fmt", "yuv420p", file.to_str().unwrap()]);
    let (dur, t) = (700.0, 350.0);
    let cancel = AtomicBool::new(false);
    let opts = ScanOpts { gpu: false, jobs: 0 };
    let (mut windows, mut progress) = (Vec::new(), Vec::<f32>::new());
    let f = sceneclip::find_scene_with(&ff, &file, t, dur, 10.0, false, &Known::default(), opts, &cancel, &mut |w| windows.push(w), &mut |p| progress.push(p)).unwrap().unwrap();
    assert!(f.cuts.is_empty());
    // The band grew 15 → 45 → 135 → 300 s each side, and stopped there.
    assert_eq!(windows, vec![(335.0, 365.0), (305.0, 395.0), (215.0, 485.0), (50.0, 650.0)]);
    assert!(progress.windows(2).all(|w| w[1] >= w[0]), "progress went back: {progress:?}");
    assert!(*progress.last().unwrap() >= 0.99 && progress[0] < 0.01, "{progress:?}");
    let mut k = Known::default();
    k.merge(&f);
    assert_eq!(sceneclip::scene_known(&k.cuts, &k.ranges, t, dur), None);
    let (scene, capped) = sceneclip::scene_or_capped(&k.cuts, &k.ranges, t, dur, sceneclip::LOCAL_CAP).unwrap();
    assert!(capped && (scene.0 - 50.0).abs() < 0.01 && (scene.1 - 650.0).abs() < 0.01, "{scene:?}");
    // Asked again, nothing more is read.
    let again = sceneclip::find_scene(&ff, &file, t, dur, 10.0, false, &k, opts, &cancel, &mut |_| {}).unwrap().unwrap();
    assert_eq!(again.read, 0.0);
    let pick = sceneclip::no_cut_clip(scene, t, 60.0);
    assert_eq!((pick.range, pick.why), ((320.0, 380.0), Why::NoCut));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Calibration on a real file, opt-in: `HASAMI_SCENE_FILE=<video> HASAMI_SCENE_AT=640,666
/// HASAMI_SCENE_SPAN=640,690 cargo test --release -p hasami-core --test sceneclip -- --nocapture calibrate`.
/// Prints the raw and kept cuts in the span, their strengths, and the clips G and Shift+G make
/// at each playhead (nothing known before each).
#[test]
fn calibrate_on_a_real_file() {
    let (Ok(file), Some(ff)) = (std::env::var("HASAMI_SCENE_FILE"), which("ffmpeg")) else { return };
    let file = PathBuf::from(file);
    let nums = |k: &str| -> Vec<f64> { std::env::var(k).unwrap_or_default().split(',').filter_map(|x| x.trim().parse().ok()).collect() };
    let dur = hasami_core::probe::probe(&which("ffprobe").unwrap(), &file).map(|i| i.duration).unwrap_or(3600.0);
    let cancel = AtomicBool::new(false);
    let opts = ScanOpts { gpu: false, jobs: 4 };
    let (min, max) = (sceneclip::DEFAULT_MIN, sceneclip::DEFAULT_MAX);
    if let [a, b] = nums("HASAMI_SCENE_SPAN")[..] {
        let f = sceneclip::scan_stretches(&ff, &file, &[(a, b)], true, opts, &cancel, &mut |_| {}).unwrap().unwrap();
        let raw = f.frames.iter().filter(|x| f64::from(x.score) >= analyse::SCENE_THRESHOLD).count();
        println!("{a}–{b} s: {raw} raw cut(s), {} kept: {:?}", f.cuts.len(), f.cuts.iter().map(|c| format!("{c:.2}")).collect::<Vec<_>>());
    }
    for t in nums("HASAMI_SCENE_AT") {
        let t0 = Instant::now();
        let mut k = Known::default();
        let f = sceneclip::find_scene(&ff, &file, t, dur, min, true, &k, opts, &cancel, &mut |_| {}).unwrap().unwrap();
        k.merge(&f);
        let st = sceneclip::scene_state(&k, t, dur, min).unwrap();
        let g = sceneclip::decide(&k, t, dur, min, max, false).unwrap();
        let sg = sceneclip::decide(&k, t, dur, min, max, true).unwrap();
        println!("G at {t}: read {:.0} s in {:.1} s; scene {:.2}–{:.2}; G {:.2}–{:.2} ({:.1} s, {:?}); Shift+G {:.2}–{:.2} ({:.1} s)", f.read, t0.elapsed().as_secs_f64(), g.scene.0, g.scene.1, g.range.0, g.range.1, g.len(), g.why, sg.range.0, sg.range.1, sg.len());
        for c in st.cuts.iter().filter(|c| (c.at - t).abs() < 40.0) {
            println!("    cut {:.2}–{:.2} strength {:.2}{}", c.at, c.end, c.strength, if c.settled { "" } else { " (open)" });
        }
    }
}
