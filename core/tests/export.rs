//! Real ffmpeg exports on generated media. Skipped (with a note) when ffmpeg is missing.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::Once;
use std::time::Duration;

use hasami_core::encode::ClipJob;
use hasami_core::jobs::{self, ExportSpec, JobEvent, Output, Tools};
use hasami_core::project::Filters;
use hasami_core::targets::{self, AudioRule, Target};
use hasami_core::tools::which;

fn root() -> PathBuf {
    std::env::temp_dir().join(format!("hasami-export-it-{}", std::process::id()))
}

/// Keeps the work folders out of the user's cache.
fn setup() -> Option<Tools> {
    static ENV: Once = Once::new();
    ENV.call_once(|| {
        std::fs::create_dir_all(root().join("cache")).unwrap();
        // SAFETY: runs once, before any test reads the environment or starts a job.
        unsafe { std::env::set_var("XDG_CACHE_HOME", root().join("cache")) };
    });
    let (Some(ffmpeg), Some(ffprobe)) = (which("ffmpeg"), which("ffprobe")) else {
        eprintln!("note: ffmpeg/ffprobe not found, skipping the export test");
        return None;
    };
    static SRC: Once = Once::new();
    SRC.call_once(|| {
        generate("src.mp4", 640, 360, 6);
    });
    Some(Tools { ffmpeg, ffprobe, gifski: None })
}

fn generate(name: &str, w: u32, h: u32, secs: u32) -> PathBuf {
    let out = root().join(name);
    let status = Command::new("ffmpeg")
        .args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-f", "lavfi", "-i"])
        .arg(format!("testsrc2=size={w}x{h}:rate=30:duration={secs}"))
        .args(["-f", "lavfi", "-i"])
        .arg(format!("sine=frequency=440:sample_rate=48000:duration={secs}"))
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-crf", "20", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest"])
        .arg(&out)
        .stdin(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "generating {name}");
    out
}

/// A 6 s 640×360 30 fps clip with a tone (made by `setup`).
fn source() -> PathBuf {
    root().join("src.mp4")
}

fn clip(start: f64, end: f64) -> ClipJob {
    ClipJob {
        source: source(),
        start,
        end,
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
        soundtrack: None,
    }
}

fn target(id: &str) -> Target {
    targets::find(&targets::builtin(), id).unwrap().clone()
}

fn out_dir(name: &str) -> PathBuf {
    let d = root().join("out").join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Runs an export to the end and returns the events.
fn run(tools: Tools, spec: ExportSpec) -> Vec<JobEvent> {
    let (tx, rx) = mpsc::channel();
    let h = jobs::run_export(spec, tools, move |e| {
        let _ = tx.send(e);
    });
    let events: Vec<JobEvent> = rx.iter().collect();
    h.join();
    events
}

fn done(events: &[JobEvent]) -> Vec<Output> {
    let terminal: Vec<_> = events.iter().filter(|e| matches!(e, JobEvent::Done(_) | JobEvent::Failed { .. } | JobEvent::Cancelled)).collect();
    assert_eq!(terminal.len(), 1, "{events:?}");
    match terminal[0] {
        JobEvent::Done(o) => o.clone(),
        other => panic!("not done: {other:?}"),
    }
}

fn probe(file: &Path, entries: &str, select: Option<&str>) -> String {
    let mut c = Command::new("ffprobe");
    c.args(["-v", "error"]);
    if let Some(s) = select {
        c.args(["-select_streams", s]);
    }
    let out = c.args(["-show_entries", entries, "-of", "default=nw=1:nk=1"]).arg(file).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn duration(file: &Path) -> f64 {
    probe(file, "format=duration", None).parse().unwrap()
}

fn has_audio(file: &Path) -> bool {
    !probe(file, "stream=codec_type", Some("a")).is_empty()
}

fn export_one(id: &str, t: Target, clips: Vec<ClipJob>, sequence: bool) -> Option<Vec<Output>> {
    let tools = setup()?;
    let dir = out_dir(id);
    let events = run(tools, ExportSpec { clips, sequence, joins: Default::default(), target: t, out_dir: dir.clone(), base_name: "Test.mp4".into(), names: vec![], threads: 0, grid: None, name_by_time: false, replace: vec![], soundtrack: None });
    let outs = done(&events);
    for e in &events {
        if let JobEvent::Step(s) = e {
            eprintln!("{id}: {s}");
        }
    }
    assert!(events.iter().any(|e| matches!(e, JobEvent::Progress { .. })));
    assert!(events.iter().any(|e| matches!(e, JobEvent::Step(_))));
    for o in &outs {
        assert!(o.path.starts_with(&dir) && o.path.exists());
        assert_eq!(std::fs::metadata(&o.path).unwrap().len(), o.bytes);
    }
    // Only the outputs are left in the folder.
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), outs.len());
    Some(outs)
}

fn check_target(id: &str) {
    let t = target(id);
    let Some(outs) = export_one(id, t.clone(), vec![clip(1.0, 4.0)], false) else { return };
    assert_eq!(outs.len(), 1);
    let o = &outs[0];
    let tol = if t.container == "gif" { 0.3 } else { 0.15 };
    let d = duration(&o.path);
    assert!((d - 3.0).abs() <= tol, "{id}: duration {d}");
    if t.max_bytes > 0 {
        assert!(o.bytes <= t.max_bytes, "{id}: {} > {}", o.bytes, t.max_bytes);
    }
    let want_audio = t.audio != AudioRule::Forbidden && t.container != "gif";
    assert_eq!(has_audio(&o.path), want_audio, "{id}");
    assert_eq!(o.path.file_name().unwrap().to_string_lossy(), format!("Test-01.{}", t.container));
}

#[test]
fn discord_free() {
    check_target("discord-free");
}

#[test]
fn fourchan_tv() {
    check_target("4chan-tv");
}

#[test]
fn fourchan_gif() {
    check_target("4chan-gif");
}

#[test]
fn fourchan_wsg() {
    check_target("4chan-wsg");
}

#[test]
fn fourchan_b() {
    check_target("4chan-b");
}

fn codecs(file: &Path) -> (String, String) {
    (probe(file, "stream=codec_name", Some("v:0")), probe(file, "stream=codec_name", Some("a:0")))
}

/// Every 4chan board preset in both of its formats: WebM is VP9 (+ Opus where the board takes
/// sound), MP4 is H.264 (+ AAC), both under the board's size limit.
#[test]
fn fourchan_formats_have_the_right_codecs() {
    for id in ["4chan-tv", "4chan-gif", "4chan-wsg", "4chan-b"] {
        let t = target(id);
        let sound = t.audio != AudioRule::Forbidden;
        for (format, ext, video, audio) in [(None, "webm", "vp9", "opus"), (Some("mp4"), "mp4", "h264", "aac")] {
            let tf = t.with_format_text(format);
            let Some(outs) = export_one(&format!("{id}-{ext}"), tf.clone(), vec![clip(1.0, 4.0)], false) else { return };
            let o = &outs[0];
            assert_eq!(o.path.extension().unwrap(), ext, "{id}");
            assert!(o.bytes <= t.max_bytes, "{id} {ext}: {} > {}", o.bytes, t.max_bytes);
            let (v, a) = codecs(&o.path);
            assert_eq!(v, video, "{id} {ext}");
            assert_eq!(a, if sound { audio } else { "" }, "{id} {ext}");
            assert!((duration(&o.path) - 3.0).abs() <= 0.15, "{id} {ext}");
        }
    }
}

/// A long clip in 4chan's MP4: two-pass H.264 lands under the board's limit, counted in MiB.
#[test]
fn fourchan_mp4_fits_a_tight_budget() {
    if setup().is_none() {
        return;
    }
    let long = generate("fourchan-long.mp4", 1280, 720, 20);
    let mut t = target("4chan-b").with_format_text(Some("mp4"));
    t.max_bytes = 1 << 20;
    let c = ClipJob { source: long, start: 0.0, end: 20.0, src_width: 1280, src_height: 720, ..clip(0.0, 1.0) };
    let Some(outs) = export_one("fourchan-mp4-tight", t.clone(), vec![c], false) else { return };
    assert!(outs[0].bytes <= 1 << 20, "{}", outs[0].bytes);
    assert!(outs[0].bytes > 700_000, "far under: {}", outs[0].bytes);
    assert_eq!(codecs(&outs[0].path).0, "h264");
}

#[test]
fn webm_small() {
    check_target("webm-small");
}

#[test]
fn gif_hq() {
    check_target("gif-hq");
}

#[test]
fn mp4_best() {
    check_target("mp4-best");
}

#[test]
fn tiny_budget_fits() {
    let mut t = target("webm-small");
    t.id = "tiny".into();
    t.max_bytes = 150_000;
    let Some(outs) = export_one("tiny", t, vec![clip(1.0, 4.0)], false) else { return };
    eprintln!("tiny: {} bytes", outs[0].bytes);
    assert!(outs[0].bytes <= 150_000, "{}", outs[0].bytes);
    assert!(outs[0].bytes > 100_000, "{}", outs[0].bytes);
}

#[test]
fn impossible_budget_fails_cleanly() {
    let Some(tools) = setup() else { return };
    let mut t = target("discord-free");
    t.max_bytes = 20_000;
    let dir = out_dir("impossible");
    let events = run(tools, ExportSpec { clips: vec![clip(0.0, 5.0)], sequence: false, joins: Default::default(), target: t, out_dir: dir.clone(), base_name: "x".into(), names: vec![], threads: 0, grid: None, name_by_time: false, replace: vec![], soundtrack: None });
    match events.last() {
        Some(JobEvent::Failed { message, .. }) => assert!(message.starts_with("Too long for 20 kB"), "{message}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
}

#[test]
fn sequence_with_muted_clip() {
    let mut b = clip(2.0, 4.5);
    b.mute = true;
    let Some(outs) = export_one("sequence", target("mp4-best"), vec![clip(1.0, 4.0), b], true) else { return };
    assert_eq!(outs.len(), 1);
    let d = duration(&outs[0].path);
    assert!((d - 5.5).abs() <= 0.15, "duration {d}");
    assert!(has_audio(&outs[0].path));
    assert_eq!(outs[0].path.file_name().unwrap().to_string_lossy(), "Test – sequence.mp4");
}

#[test]
fn separate_files_per_clip() {
    let Some(outs) = export_one("separate", target("discord-free"), vec![clip(0.0, 1.0), clip(2.0, 3.5)], false) else { return };
    assert_eq!(outs.len(), 2);
    assert!((duration(&outs[1].path) - 1.5).abs() <= 0.15);
}

#[test]
fn double_speed_halves_duration() {
    let mut c = clip(1.0, 5.0);
    c.speed = 2.0;
    let Some(outs) = export_one("speed", target("discord-free"), vec![c], false) else { return };
    let d = duration(&outs[0].path);
    assert!((d - 2.0).abs() <= 0.15, "duration {d}");
    assert!(has_audio(&outs[0].path));
}

#[test]
fn cancel_mid_encode() {
    let Some(tools) = setup() else { return };
    let long = generate("long.mp4", 1280, 720, 20);
    let c = ClipJob { source: long, start: 0.0, end: 20.0, src_width: 1280, src_height: 720, ..clip(0.0, 1.0) };
    let dir = out_dir("cancel");
    let (tx, rx) = mpsc::channel();
    let spec = ExportSpec { clips: vec![c], sequence: false, joins: Default::default(), target: target("mp4-best"), out_dir: dir.clone(), base_name: "Long".into(), names: vec![], threads: 0, grid: None, name_by_time: false, replace: vec![], soundtrack: None };
    let h = jobs::run_export(spec, tools, move |e| {
        let _ = tx.send(e);
    });
    let mut events = vec![];
    loop {
        let e = rx.recv_timeout(Duration::from_secs(60)).expect("an event");
        let progressed = matches!(e, JobEvent::Progress { frac, .. } if frac > 0.0);
        let terminal = matches!(e, JobEvent::Done(_) | JobEvent::Failed { .. } | JobEvent::Cancelled);
        events.push(e);
        if progressed {
            h.cancel();
        }
        if terminal {
            break;
        }
    }
    assert_eq!(events.last(), Some(&JobEvent::Cancelled), "{events:?}");
    std::thread::sleep(Duration::from_millis(100));
    assert!(h.is_finished());
    h.join();
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "files left after cancel");
    assert!(rx.try_recv().is_err(), "events after the terminal one");
}

#[test]
fn gif_shrinks_to_fit() {
    let mut t = target("gif-hq");
    t.id = "gif-small".into();
    t.max_bytes = 400_000;
    let Some(outs) = export_one("gif-small", t, vec![clip(1.0, 4.0)], false) else { return };
    eprintln!("gif-small: {} bytes, {}x{}", outs[0].bytes, outs[0].width, outs[0].height);
    assert!(outs[0].bytes <= 400_000);
}

#[test]
fn vp8_tiny_budget_fits() {
    let mut t = target("4chan-tv").with_format_text(Some("vp8"));
    t.id = "vp8-tiny".into();
    t.max_bytes = 60_000;
    let Some(outs) = export_one("vp8-tiny", t, vec![clip(1.0, 4.0)], false) else { return };
    eprintln!("vp8-tiny: {} bytes, {}x{}", outs[0].bytes, outs[0].width, outs[0].height);
    assert!(outs[0].bytes <= 60_000);
}

#[test]
fn x264_two_pass_fits() {
    let mut t = target("discord-free");
    t.id = "x264-small".into();
    t.max_bytes = 300_000;
    let Some(outs) = export_one("x264-small", t, vec![clip(1.0, 4.0)], false) else { return };
    assert!(outs[0].bytes <= 300_000, "{}", outs[0].bytes);
    assert!(has_audio(&outs[0].path));
}

/// gifski for the tests: `$HASAMI_TEST_GIFSKI`, else the one on `PATH`.
fn gifski() -> Option<PathBuf> {
    std::env::var_os("HASAMI_TEST_GIFSKI").map(PathBuf::from).filter(|p| p.is_file()).or_else(|| which("gifski"))
}

#[test]
fn gif_by_gifski() {
    let (Some(mut tools), Some(g)) = (setup(), gifski()) else {
        eprintln!("note: gifski not found, skipping");
        return;
    };
    tools.gifski = Some(g);
    let dir = out_dir("gifski");
    let events = run(tools, ExportSpec { clips: vec![clip(1.0, 3.0)], sequence: false, joins: Default::default(), target: target("gif-hq"), out_dir: dir.clone(), base_name: "Test.mp4".into(), names: vec![], threads: 0, grid: None, name_by_time: false, replace: vec![], soundtrack: None });
    let outs = done(&events);
    assert!(events.iter().any(|e| matches!(e, JobEvent::Step(s) if s.contains("gifski"))), "{events:?}");
    let o = &outs[0];
    assert_eq!(o.path.extension().unwrap(), "gif");
    assert!((duration(&o.path) - 2.0).abs() < 0.25, "{}", duration(&o.path));
    assert_eq!(probe(&o.path, "stream=width,height", Some("v")).replace('\n', "x"), format!("{}x{}", o.width, o.height));
    // Nothing but the GIF is left behind.
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
}

#[test]
fn broken_gifski_falls_back_to_the_palette() {
    let Some(mut tools) = setup() else { return };
    let Some(f) = which("false") else { return };
    tools.gifski = Some(f);
    let dir = out_dir("gifski-broken");
    let events = run(tools, ExportSpec { clips: vec![clip(1.0, 2.0)], sequence: false, joins: Default::default(), target: target("gif-hq"), out_dir: dir, base_name: "Test.mp4".into(), names: vec![], threads: 0, grid: None, name_by_time: false, replace: vec![], soundtrack: None });
    let outs = done(&events);
    assert!((duration(&outs[0].path) - 1.0).abs() < 0.25);
}

#[test]
fn scene_cuts_are_found() {
    let Some(tools) = setup() else { return };
    // Three very different pictures, cut at 2 s and 4 s.
    let src = root().join("scenes.mp4");
    let status = Command::new("ffmpeg")
        .args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"])
        .args(["-f", "lavfi", "-i", "testsrc2=size=320x180:rate=30:duration=2"])
        .args(["-f", "lavfi", "-i", "smptebars=size=320x180:rate=30:duration=2"])
        .args(["-f", "lavfi", "-i", "color=c=navy:size=320x180:rate=30:duration=2"])
        .args(["-filter_complex", "[0:v][1:v][2:v]concat=n=3:v=1[v]", "-map", "[v]", "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"])
        .arg(&src)
        .stdin(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let mut last = 0.0f32;
    let cuts = hasami_core::analyse::scenes(&tools.ffmpeg, &src, 6.0, &cancel, |f| last = last.max(f)).unwrap().unwrap();
    assert_eq!(cuts.len(), 2, "{cuts:?}");
    assert!((cuts[0] - 2.0).abs() < 0.1 && (cuts[1] - 4.0).abs() < 0.1, "{cuts:?}");
    assert!(last > 0.5);
    // A file that isn't a video is an error, not a hang or a panic.
    let junk = root().join("junk.mp4");
    std::fs::write(&junk, b"not a video at all").unwrap();
    assert!(hasami_core::analyse::scenes(&tools.ffmpeg, &junk, 1.0, &cancel, |_| {}).is_err());
    // Cancelled before it starts: no result.
    cancel.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(hasami_core::analyse::scenes(&tools.ffmpeg, &src, 6.0, &cancel, |_| {}).unwrap(), None);
}

/// Auto size on a tight budget: a 720p clip that can't stay sharp at 720p comes out smaller,
/// at the size the estimate named, under the limit; asking for the source keeps 720p.
#[test]
fn auto_size_steps_down_on_a_tight_budget() {
    if setup().is_none() {
        return;
    }
    let long = generate("auto-720.mp4", 1280, 720, 12);
    let mut t = target("discord-free");
    t.id = "tiny-mp4".into();
    t.max_bytes = 700_000;
    let c = ClipJob { source: long, start: 0.0, end: 12.0, src_width: 1280, src_height: 720, ..clip(0.0, 1.0) };
    let est = hasami_core::encode::estimate_clips(&t, std::slice::from_ref(&c), &Default::default());
    assert!(est.height < 720, "{est:?}");
    assert!(est.size_note.contains("to stay sharp") || est.size_note.contains("smallest"), "{}", est.size_note);
    let Some(outs) = export_one("auto-size", t.clone(), vec![c.clone()], false) else { return };
    let o = &outs[0];
    assert_eq!((o.width, o.height), (est.width, est.height));
    assert!(o.bytes <= t.max_bytes, "{} > {}", o.bytes, t.max_bytes);
    let mut fixed = c;
    fixed.filters.size = Some(hasami_core::project::Resolution::Source);
    let Some(outs) = export_one("fixed-size", t.clone(), vec![fixed], false) else { return };
    assert_eq!((outs[0].width, outs[0].height), (1280, 720));
    assert!(outs[0].bytes <= t.max_bytes);
}

/// The batch runner on real files: two at once, one portrait without sound, a sized target,
/// names from the template, a file that can't be read fails alone.
#[test]
fn batch_converts_files_side_by_side() {
    use hasami_core::batch::{self, ItemEvent, Runner, Trim};
    let Some(tools) = setup() else { return };
    let wide = generate("batch-wide.mp4", 960, 540, 4);
    let tall = root().join("batch-tall.mp4");
    let st = Command::new("ffmpeg")
        .args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=360x640:rate=25:duration=3", "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"])
        .arg(&tall)
        .status()
        .unwrap();
    assert!(st.success());
    let junk = root().join("batch-junk.mkv");
    std::fs::write(&junk, b"not a video").unwrap();
    let out = root().join("batch-out");
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();
    let mut t = target("4chan-wsg");
    t.max_bytes = 400_000;
    let tasks = batch::plan(&[wide, tall, junk], &|_| vec![], Trim::First(3.0), &t, hasami_core::project::Resolution::Auto, false, &out, "{n} {name}.{ext}");
    let (tx, rx) = mpsc::channel();
    let r = Runner::new(tools, 2, move |id, e| {
        let _ = tx.send((id, e));
    });
    for (i, task) in tasks.into_iter().enumerate() {
        r.push(i as u64, task);
    }
    r.wait_idle();
    let events: Vec<(u64, ItemEvent)> = rx.try_iter().collect();
    let end = |id: u64| events.iter().rev().find(|(i, e)| *i == id && e.is_terminal()).map(|(_, e)| e.clone()).unwrap();
    for (id, name, (w, h)) in [(0, "1 batch-wide.webm", (960, 540)), (1, "2 batch-tall.webm", (360, 640))] {
        match end(id) {
            ItemEvent::Done(o) => {
                assert_eq!(o.path, out.join(name));
                assert!(o.bytes <= t.max_bytes, "{} > {}", o.bytes, t.max_bytes);
                assert_eq!((o.width, o.height), (w, h));
                assert!((o.duration - 3.0).abs() < 0.1, "{}", o.duration);
            }
            other => panic!("{name}: {other:?}"),
        }
    }
    assert!(matches!(end(2), ItemEvent::Failed { .. }));
    // Nothing half-written is left behind.
    let parts = std::fs::read_dir(&out).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".part")).count();
    assert_eq!(parts, 0);
}

/// Clips of two files as one sequence (crossfaded, the silent portrait one letterboxed) and as
/// a side-by-side grid: real files, the expected size and length, sound all along.
#[test]
fn two_sources_merge_into_one_file() {
    let Some(tools) = setup() else { return };
    let tall = root().join("merge-tall.mp4");
    let st = Command::new("ffmpeg")
        .args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=360x640:rate=25:duration=3", "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"])
        .arg(&tall)
        .status()
        .unwrap();
    assert!(st.success());
    let a = clip(1.0, 4.0);
    let b = ClipJob { source: tall, start: 0.0, end: 2.0, src_width: 360, src_height: 640, src_fps: 25.0, src_has_audio: false, ..clip(0.0, 1.0) };
    let t = target("discord-free");
    for (grid, (w, h), len) in [(None, (640, 360), 4.5), (Some(hasami_core::grid::GridSpec::simple(hasami_core::grid::Preset::SideBySide, 2)), (1280, 360), 3.0)] {
        let dir = out_dir(if grid.is_some() { "merge-grid" } else { "merge-seq" });
        let spec = ExportSpec { clips: vec![a.clone(), b.clone()], sequence: grid.is_none(), joins: hasami_core::sequence::Joins::fade(0.5), target: t.clone(), out_dir: dir, base_name: "Two.mp4".into(), names: vec![], threads: 2, grid: grid.clone(), name_by_time: false, replace: vec![], soundtrack: None };
        let outs = done(&run(tools.clone(), spec));
        assert_eq!(outs.len(), 1);
        let o = &outs[0];
        assert_eq!((o.width, o.height), (w, h), "{grid:?}");
        assert!((o.duration - len).abs() < 0.1, "{grid:?}: {}", o.duration);
        let audio = probe(&o.path, "stream=duration", Some("a:0"));
        let secs: f64 = audio.trim().parse().unwrap_or(0.0);
        assert!((secs - len).abs() < 0.15, "{grid:?}: sound {secs}");
    }
}

/// Grids of the editor through real exports: a layout of the user's own with a gap, a pad
/// colour, a cell playing two clips in a row, each length mode and each audio mode.
#[test]
fn grid_layouts_lengths_and_sound() {
    use hasami_core::grid::{Audio, Dir, Fit, GridLayout, GridSpec, Length, Preset};
    let Some(tools) = setup() else { return };
    // Cell 0: 4 s; cell 1: 1 s then 1 s; cell 2: 3 s, quieter.
    let clips = vec![clip(0.0, 4.0), clip(0.0, 1.0), clip(2.0, 3.0), ClipJob { volume: 0.2, ..clip(1.0, 4.0) }];
    let mut layout = GridLayout::preset(Preset::Feature);
    layout.gap = 8;
    layout.pad = 0xffffff;
    layout.fit = Fit::Fill;
    // Each cell's sound from its side (`stereotools` must take it).
    layout.pan = true;
    let cells = vec![vec![0], vec![1, 2], vec![3]];
    let t = target("discord-free");
    for (length, audio, len) in [
        (Length::Longest, Audio::Mix, 4.0),
        (Length::Shortest, Audio::Normalise, 2.0),
        (Length::Loop, Audio::Loudest, 4.0),
        (Length::Loop, Audio::Cell(2), 4.0),
        (Length::Longest, Audio::Largest, 4.0),
    ] {
        let id = format!("grid-{length:?}-{audio:?}");
        let g = GridSpec { layout: GridLayout { length, audio, ..layout.clone() }, cells: cells.clone(), follow: vec![] };
        let spec = ExportSpec { clips: clips.clone(), sequence: false, joins: Default::default(), target: t.clone(), out_dir: out_dir(&id), base_name: "Grid.mp4".into(), names: vec![], threads: 2, grid: Some(g), name_by_time: false, replace: vec![], soundtrack: None };
        let outs = done(&run(tools.clone(), spec));
        assert_eq!(outs.len(), 1, "{id}");
        let o = &outs[0];
        assert!(o.width.is_multiple_of(2) && o.height.is_multiple_of(2) && o.width > o.height, "{id}: {}x{}", o.width, o.height);
        assert!((o.duration - len).abs() < 0.12, "{id}: {}", o.duration);
        let secs: f64 = probe(&o.path, "stream=duration", Some("a:0")).trim().parse().unwrap_or(0.0);
        assert!((secs - len).abs() < 0.15, "{id}: sound {secs}");
    }
    // Nested splits: a 2 × 2 whose last cell is split again, one clip per cell, the rest pad.
    let mut nested = GridLayout::preset(Preset::Four);
    nested.split(3, Dir::Column);
    nested.aspect = hasami_core::grid::Aspect::Square;
    let g = GridSpec { layout: nested, cells: vec![vec![0], vec![1], vec![], vec![3], vec![2]], follow: vec![] };
    let spec = ExportSpec { clips: clips.clone(), sequence: false, joins: Default::default(), target: t, out_dir: out_dir("grid-nested"), base_name: "Grid.mp4".into(), names: vec![], threads: 2, grid: Some(g), name_by_time: false, replace: vec![], soundtrack: None };
    let o = &done(&run(tools, spec))[0];
    assert!((o.width as i64 - o.height as i64).abs() <= 2, "square: {}x{}", o.width, o.height);
}

/// "Loudest cell" follows the sound: two clips whose tone moves from one to the other half
/// way give a grid that is heard in both halves (it switched cells), not one gone quiet.
#[test]
fn grid_follows_the_loudest_cell() {
    use hasami_core::encode::{self, Curve};
    use hasami_core::grid::{Audio, GridLayout, GridSpec, Preset};
    let Some(tools) = setup() else { return };
    let tone = |name: &str, first: bool| {
        let out = root().join(name);
        let mute = if first { "gte(t,2)" } else { "lt(t,2)" };
        let st = Command::new("ffmpeg")
            .args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=320x180:rate=30:duration=4", "-f", "lavfi", "-i", "sine=frequency=330:sample_rate=48000:duration=4"])
            .args(["-af", &format!("volume=enable='{mute}':volume=0"), "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest"])
            .arg(&out)
            .status()
            .unwrap();
        assert!(st.success());
        ClipJob { source: out, src_width: 320, src_height: 180, ..clip(0.0, 4.0) }
    };
    let clips = vec![tone("loud-first.mp4", true), tone("loud-last.mp4", false)];
    let mut layout = GridLayout::preset(Preset::SideBySide);
    layout.audio = Audio::Loudest;
    let g = GridSpec { layout, cells: vec![vec![0], vec![1]], follow: vec![] };
    let measure = |c: &ClipJob| {
        let out = Command::new("ffmpeg").args(encode::loudness_args(c)).output().unwrap();
        let mut curve = Curve::default();
        for l in String::from_utf8_lossy(&out.stdout).lines() {
            curve.line(l);
        }
        curve.points
    };
    assert_eq!(encode::grid_follow(&clips, &g, |j| measure(&clips[j])).follow.iter().map(|f| f.1).collect::<Vec<_>>(), vec![0, 1]);
    let spec = ExportSpec { clips, sequence: false, joins: Default::default(), target: target("discord-free"), out_dir: out_dir("grid-loudest"), base_name: "Grid.mp4".into(), names: vec![], threads: 2, grid: Some(g), name_by_time: false, replace: vec![], soundtrack: None };
    let o = &done(&run(tools, spec))[0];
    assert!((o.duration - 4.0).abs() < 0.12, "{}", o.duration);
    // The output's loudness at 1 s and at 3 s.
    let c = ClipJob { source: o.path.clone(), ..clip(0.0, 4.0) };
    let out = Command::new("ffmpeg").args(encode::loudness_args(&c)).output().unwrap();
    let mut curve = Curve::default();
    for l in String::from_utf8_lossy(&out.stdout).lines() {
        curve.line(l);
    }
    let at = |t: f64| curve.points.iter().find(|p| p.0 >= t).map_or(-200.0, |p| p.1);
    assert!(at(1.0) > -35.0 && at(3.2) > -35.0, "1 s: {} LUFS, 3.2 s: {} LUFS", at(1.0), at(3.2));
}

/// A grid on a size-limited target fits the limit, as clips do.
#[test]
fn grid_fits_a_size_limit() {
    use hasami_core::grid::{GridSpec, Preset};
    let Some(tools) = setup() else { return };
    let t = target("discord-free").with_limit(Some(700_000));
    let clips = vec![clip(0.0, 5.0), clip(1.0, 6.0), clip(0.5, 5.5), clip(0.0, 4.0)];
    let spec = ExportSpec { clips, sequence: false, joins: Default::default(), target: t, out_dir: out_dir("grid-sized"), base_name: "Grid.mp4".into(), names: vec![], threads: 0, grid: Some(GridSpec::simple(Preset::Four, 4)), name_by_time: false, replace: vec![], soundtrack: None };
    let o = &done(&run(tools, spec))[0];
    assert!(o.bytes <= 700_000, "{} bytes", o.bytes);
    assert!(o.bytes > 350_000, "uses the budget: {} bytes", o.bytes);
}

// ── Archive HEVC ────────────────────────────────────────────────────────────────────────

use hasami_core::project::Resolution;
use hasami_core::targets::{ArchiveLevel, ArchiveOpts, Encoder, EncoderSet};

fn archive(format: Option<&str>, o: ArchiveOpts) -> Target {
    // AV1 on the card is a format of Archive AV1; Archive HEVC offers HEVC only.
    let id = if format.is_some_and(|f| f.starts_with("av1")) { "archive-av1" } else { "archive-hevc" };
    target(id).with_format_text(format).with_archive(o)
}

/// The encoders this machine really has (the card ones are tried on a few frames).
fn have(e: Encoder) -> bool {
    static SET: std::sync::OnceLock<Option<EncoderSet>> = std::sync::OnceLock::new();
    let set = SET.get_or_init(|| which("ffmpeg").and_then(|f| EncoderSet::detect(&f)));
    let ok = set.as_ref().is_some_and(|s| s.has(e));
    if !ok {
        eprintln!("note: no working {} here, skipping", e.ffmpeg_name());
    }
    ok
}

fn dims(file: &Path) -> (u32, u32) {
    let s = probe(file, "stream=width,height", Some("v:0"));
    let mut it = s.lines().map(|x| x.parse::<u32>().unwrap());
    (it.next().unwrap(), it.next().unwrap())
}

fn tag(file: &Path) -> String {
    probe(file, "stream=codec_tag_string", Some("v:0"))
}

fn check_archive(id: &str, t: Target, clips: Vec<ClipJob>, video: &str, hvc1: bool) -> Option<Output> {
    let outs = export_one(id, t, clips, false)?;
    let o = outs[0].clone();
    assert_eq!(o.path.extension().unwrap(), "mp4", "{id}");
    let (v, a) = codecs(&o.path);
    assert_eq!((v.as_str(), a.as_str()), (video, "aac"), "{id}");
    assert_eq!(tag(&o.path) == "hvc1", hvc1, "{id}: tag {}", tag(&o.path));
    assert!((duration(&o.path) - 3.0).abs() <= 0.2, "{id}: {}", duration(&o.path));
    Some(o)
}

#[test]
fn archive_x265_standard() {
    let Some(o) = check_archive("archive-std", archive(None, ArchiveOpts::default()), vec![clip(1.0, 4.0)], "hevc", true) else { return };
    assert_eq!((o.width, o.height), (640, 360));
    assert_eq!(dims(&o.path), (640, 360));
    assert_eq!(probe(&o.path, "stream=channels,bit_rate", Some("a:0")).lines().next().unwrap(), "2");
}

#[test]
fn archive_x265_animation_and_levels() {
    let o = ArchiveOpts { animation: true, level: ArchiveLevel::High, ..Default::default() };
    check_archive("archive-anim", archive(None, o), vec![clip(1.0, 4.0)], "hevc", true);
}

#[test]
fn archive_x265_two_pass() {
    let o = ArchiveOpts { two_pass: true, ..Default::default() };
    let Some(tools) = setup() else { return };
    let dir = out_dir("archive-2p");
    let events = run(tools, ExportSpec { clips: vec![clip(1.0, 4.0)], sequence: false, joins: Default::default(), target: archive(None, o), out_dir: dir.clone(), base_name: "Test.mp4".into(), names: vec![], threads: 0, grid: None, name_by_time: false, replace: vec![], soundtrack: None });
    let outs = done(&events);
    let steps: Vec<String> = events.iter().filter_map(|e| if let JobEvent::Step(s) = e { Some(s.clone()) } else { None }).collect();
    assert!(steps.iter().any(|s| s.ends_with("pass 1")) && steps.iter().any(|s| s.ends_with("pass 2")), "{steps:?}");
    assert_eq!(codecs(&outs[0].path), ("hevc".into(), "aac".into()));
    assert_eq!(tag(&outs[0].path), "hvc1");
    // No pass log is left behind in the output folder.
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
}

#[test]
fn archive_nvenc_hevc() {
    if !have(Encoder::HevcNvenc) {
        return;
    }
    let Some(o) = check_archive("archive-nv-hevc", archive(Some("hevc_nvenc"), ArchiveOpts::default()), vec![clip(1.0, 4.0)], "hevc", true) else { return };
    assert_eq!(dims(&o.path), (640, 360));
}

#[test]
fn archive_nvenc_av1() {
    if !have(Encoder::Av1Nvenc) {
        return;
    }
    let Some(o) = check_archive("archive-nv-av1", archive(Some("av1_nvenc:mp4"), ArchiveOpts::default()), vec![clip(1.0, 4.0)], "av1", false) else { return };
    assert_eq!(dims(&o.path), (640, 360));
}

/// The all-GPU path with a resize: ffmpeg is run on exactly the arguments Hasami builds, so a
/// silent fall back to the CPU can't hide in the job runner.
#[test]
fn archive_gpu_path_resizes_on_the_card() {
    if !have(Encoder::HevcNvenc) || setup().is_none() {
        return;
    }
    let mut c = clip(1.0, 4.0);
    c.filters = Filters { size: Some(Resolution::Short(180)), ..Filters::default() };
    for format in ["hevc_nvenc", "av1_nvenc:mp4"] {
        if format.starts_with("av1") && !have(Encoder::Av1Nvenc) {
            continue;
        }
        let t = archive(Some(format), ArchiveOpts::default());
        assert!(hasami_core::encode::gpu_path(&t, std::slice::from_ref(&c)));
        let plan = hasami_core::encode::plan(&t, std::slice::from_ref(&c), &Default::default());
        assert_eq!((plan.width, plan.height), (320, 180));
        let work = out_dir(&format!("gpu-work-{}", &format[..4]));
        let out = work.join("o.mp4");
        let args = hasami_core::encode::ffmpeg_args(&t, std::slice::from_ref(&c), &Default::default(), &plan, 0, &work, &out, None).unwrap();
        assert!(args.iter().any(|a| a == "-hwaccel"));
        let res = Command::new("ffmpeg").args(&args).stdin(Stdio::null()).stdout(Stdio::null()).output().unwrap();
        assert!(res.status.success(), "{format}: {}", String::from_utf8_lossy(&res.stderr));
        assert_eq!(dims(&out), (320, 180), "{format}");
        assert!((duration(&out) - 3.0).abs() <= 0.2);
    }
}

/// A source the card can't decode (4:4:4): the all-GPU run fails, the export tries again on
/// the CPU and still finishes with the same picture size.
#[test]
fn archive_gpu_path_falls_back_to_the_cpu() {
    if !have(Encoder::HevcNvenc) || setup().is_none() {
        return;
    }
    let src = root().join("yuv444.mp4");
    let st = Command::new("ffmpeg")
        .args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=30:duration=4", "-f", "lavfi", "-i", "sine=duration=4", "-pix_fmt", "yuv444p", "-c:v", "libx264", "-preset", "ultrafast", "-c:a", "aac", "-shortest"])
        .arg(&src)
        .stdin(Stdio::null())
        .status()
        .unwrap();
    assert!(st.success());
    let c = ClipJob { source: src, ..clip(0.5, 3.5) };
    let t = archive(Some("hevc_nvenc"), ArchiveOpts::default());
    // The card can't take it by itself…
    let work = out_dir("gpu-444-work");
    let plan = hasami_core::encode::plan(&t, std::slice::from_ref(&c), &Default::default());
    let args = hasami_core::encode::ffmpeg_args(&t, std::slice::from_ref(&c), &Default::default(), &plan, 0, &work, &work.join("o.mp4"), None).unwrap();
    let direct = Command::new("ffmpeg").args(&args).stdin(Stdio::null()).stdout(Stdio::null()).output().unwrap();
    if direct.status.success() {
        eprintln!("note: this card decodes 4:4:4, nothing to fall back from");
        return;
    }
    // …and the export gets there anyway.
    let o = check_archive("archive-fallback", t, vec![c], "hevc", true).unwrap();
    assert_eq!(dims(&o.path), (640, 360));
}

#[test]
fn archive_pad_to_16_9() {
    if setup().is_none() {
        return;
    }
    let square = generate("pad-4x3.mp4", 640, 480, 4);
    let c = ClipJob { source: square, src_width: 640, src_height: 480, ..clip(0.5, 3.5) };
    let o = ArchiveOpts { pad: true, ..Default::default() };
    let Some(out) = check_archive("archive-pad", archive(None, o), vec![c.clone()], "hevc", true) else { return };
    // 4:3 640×480 on a 16:9 canvas of the same height.
    assert_eq!(dims(&out.path), (854, 480));
    assert_eq!((out.width, out.height), (854, 480));
    // With the card too (pad needs the CPU path: frames come back to system memory).
    if have(Encoder::HevcNvenc) {
        let out = check_archive("archive-pad-nv", archive(Some("hevc_nvenc"), o), vec![c], "hevc", true).unwrap();
        assert_eq!(dims(&out.path), (854, 480));
    }
}

// ── Scene detection ─────────────────────────────────────────────────────────────────────

use hasami_core::analyse::{self, ScanOpts};
use std::sync::atomic::AtomicBool;

fn cancel() -> AtomicBool {
    AtomicBool::new(false)
}

/// Times a scan of the file named by `HASAMI_BENCH_FILE` in three ways (the CPU alone, four CPU
/// workers, the CPU and the card side by side): `cargo test -p hasami-core --test export bench_scene_scan --release --
/// --ignored --nocapture`.
#[test]
#[ignore = "a measurement, not a test"]
fn bench_scene_scan() {
    let Some(file) = std::env::var_os("HASAMI_BENCH_FILE").map(PathBuf::from) else { return };
    let Some(tools) = setup() else { return };
    let dur: f64 = probe(&file, "format=duration", None).parse().unwrap();
    for (name, opts) in [
        ("CPU, one chunk", ScanOpts { gpu: false, jobs: 1 }),
        ("CPU, 4 workers", ScanOpts { gpu: false, jobs: 4 }),
        ("CPU + card (default)", ScanOpts { gpu: true, jobs: 0 }),
    ] {
        let t = std::time::Instant::now();
        let scan = analyse::scan_scenes(&tools.ffmpeg, &file, (0.0, dur), opts, &cancel(), |_| {}).unwrap().unwrap();
        eprintln!("{name:24} {:6.2} s  chunks {}  cuts {:?}", t.elapsed().as_secs_f64(), opts.chunks_for(dur), scan.cuts.iter().map(|c| (c * 100.0).round() / 100.0).collect::<Vec<_>>());
    }
}

/// A video made of different pictures one after another (`(lavfi source, seconds)`), at
/// `w`×`h`, `rate` fps, `pix_fmt`: the cuts are where the pictures change.
fn patterns(name: &str, w: u32, h: u32, rate: u32, pix_fmt: &str, parts: &[(&str, u32)]) -> PathBuf {
    // Tests run side by side: the first to need a file makes it, the others wait for it.
    static MAKING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one_at_a_time = MAKING.lock().unwrap_or_else(|e| e.into_inner());
    let out = root().join(name);
    if out.exists() {
        return out;
    }
    let mut c = Command::new("ffmpeg");
    c.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"]);
    for (src, secs) in parts {
        let sep = if src.contains('=') { ':' } else { '=' };
        c.args(["-f", "lavfi", "-i"]).arg(format!("{src}{sep}size={w}x{h}:rate={rate}:duration={secs}"));
    }
    let ins: String = (0..parts.len()).map(|i| format!("[{i}:v]")).collect();
    let tmp = root().join(format!("making-{name}"));
    let st = c
        .args(["-filter_complex", &format!("{ins}concat=n={}:v=1[v]", parts.len()), "-map", "[v]", "-c:v", "libx264", "-preset", "ultrafast", "-g", "30", "-pix_fmt", pix_fmt, "-f", "mp4"])
        .arg(&tmp)
        .stdin(Stdio::null())
        .status()
        .unwrap();
    assert!(st.success(), "generating {name}");
    std::fs::rename(tmp, &out).unwrap();
    out
}

fn near(got: &[f64], want: &[f64], tol: f64) {
    assert_eq!(got.len(), want.len(), "{got:?} vs {want:?}");
    for (g, w) in got.iter().zip(want) {
        assert!((g - w).abs() <= tol, "{got:?} vs {want:?}");
    }
}

/// Five different pictures of 30 s: cuts at 30, 60, 90 and 120 s.
fn long_scenes() -> PathBuf {
    patterns("long-scenes.mp4", 320, 180, 10, "yuv420p", &[("testsrc2", 30), ("smptebars", 30), ("color=c=navy", 30), ("rgbtestsrc", 30), ("testsrc", 30)])
}

#[test]
fn scene_scan_inside_a_range_gives_absolute_times() {
    let Some(tools) = setup() else { return };
    let src = patterns("short-scenes.mp4", 320, 180, 30, "yuv420p", &[("testsrc2", 2), ("smptebars", 2), ("color=c=navy", 2)]);
    let scan = |a: f64, b: f64| analyse::scan_scenes(&tools.ffmpeg, &src, (a, b), ScanOpts::default(), &cancel(), |_| {}).unwrap().unwrap();
    near(&scan(0.0, 6.0).cuts, &[2.0, 4.0], 0.1);
    // Only inside: the cut at 2 s is outside, the one at 4 s is found at 4 s, not at 1.5 s.
    let s = scan(2.5, 6.0);
    near(&s.cuts, &[4.0], 0.1);
    assert_eq!(s.range, (2.5, 6.0));
    near(&scan(0.0, 3.0).cuts, &[2.0], 0.1);
    near(&scan(1.0, 5.0).cuts, &[2.0, 4.0], 0.1);
    // A range inside one scene: no cut, and the frame at its start is not one.
    assert!(scan(2.2, 3.8).cuts.is_empty());
    // The activity covers the range from its start.
    assert!((scan(1.0, 5.0).activity.start - 1.0).abs() < 1e-9);
}

#[test]
fn long_scenes_scan_the_same_in_chunks_and_on_the_card() {
    let Some(tools) = setup() else { return };
    let src = long_scenes();
    let want = [30.0, 60.0, 90.0, 120.0];
    let one = analyse::scan_scenes(&tools.ffmpeg, &src, (0.0, 150.0), ScanOpts { gpu: false, jobs: 1 }, &cancel(), |_| {}).unwrap().unwrap();
    near(&one.cuts, &want, 0.15);
    // Chunks of 30 s: every boundary is exactly on a cut, which must show once, not twice or never.
    for opts in [ScanOpts { gpu: false, jobs: 3 }, ScanOpts { gpu: false, jobs: 2 }, ScanOpts::default()] {
        // (The default also uses the card, unless another test just found it can't decode; on
        // a Mac it has no card and one worker, so one chunk.)
        if !opts.gpu && opts.jobs > 1 {
            assert_eq!(opts.chunks_for(150.0), 5);
        }
        let mut last = 0.0f32;
        let mut seen = 0;
        let many = analyse::scan_scenes(&tools.ffmpeg, &src, (0.0, 150.0), opts, &cancel(), |f| {
            assert!((-1e-6..=1.0 + 1e-6).contains(&f));
            seen += 1;
            last = f;
        })
        .unwrap()
        .unwrap();
        assert_eq!(many.cuts, one.cuts, "{opts:?}");
        assert!(seen > 0 && last > 0.9, "progress {opts:?}: {seen} updates, last {last}");
        assert_eq!(many.activity.bins.len(), one.activity.bins.len());
    }
    // A range whose chunks don't start on a cut, over three chunks.
    let part = analyse::scan_scenes(&tools.ffmpeg, &src, (10.0, 140.0), ScanOpts { gpu: false, jobs: 3 }, &cancel(), |_| {}).unwrap().unwrap();
    near(&part.cuts, &want, 0.15);
    let part = analyse::scan_scenes(&tools.ffmpeg, &src, (40.0, 100.0), ScanOpts { gpu: false, jobs: 1 }, &cancel(), |_| {}).unwrap().unwrap();
    near(&part.cuts, &[60.0, 90.0], 0.15);
}

/// A source the card can't decode (4:4:4) in a long file: the card's chunk fails, the CPU takes
/// everything, the answer is the same.
#[test]
fn a_card_that_cannot_decode_leaves_the_scan_to_the_cpu() {
    let Some(tools) = setup() else { return };
    let src = patterns("long-444.mp4", 160, 90, 10, "yuv444p", &[("testsrc2", 45), ("smptebars", 45), ("color=c=navy", 45)]);
    let got = analyse::scan_scenes(&tools.ffmpeg, &src, (0.0, 135.0), ScanOpts::default(), &cancel(), |_| {}).unwrap().unwrap();
    near(&got.cuts, &[45.0, 90.0], 0.15);
}

#[test]
fn a_broken_file_and_a_cancel_stop_a_chunked_scan() {
    let Some(tools) = setup() else { return };
    let junk = root().join("junk-long.mp4");
    std::fs::write(&junk, b"not a video at all").unwrap();
    let opts = ScanOpts { gpu: false, jobs: 2 };
    assert!(analyse::scan_scenes(&tools.ffmpeg, &junk, (0.0, 600.0), opts, &cancel(), |_| {}).is_err());
    let stop = AtomicBool::new(true);
    assert_eq!(analyse::scan_scenes(&tools.ffmpeg, &long_scenes(), (0.0, 150.0), opts, &stop, |_| {}).unwrap(), None);
}

#[test]
fn scene_clips_follow_the_scenes_and_the_clip_length() {
    let Some(tools) = setup() else { return };
    let src = long_scenes();
    let scan = analyse::scan_scenes(&tools.ffmpeg, &src, (0.0, 150.0), ScanOpts::default(), &cancel(), |_| {}).unwrap().unwrap();
    // Clip length 20 s: each 30 s scene gives one 20 s clip, inside it.
    let clips = analyse::scene_clips(&scan.cuts, (0.0, 150.0), Some(&scan.activity), 20.0);
    assert_eq!(clips.len(), 5, "{clips:?}");
    for (i, (a, b)) in clips.iter().enumerate() {
        assert!((b - a - 20.0).abs() < 1e-6, "{clips:?}");
        assert!(*a >= i as f64 * 30.0 - 0.2 && *b <= (i + 1) as f64 * 30.0 + 0.2, "{clips:?}");
    }
    // Clip length 60 s: whole scenes (30 s).
    let whole = analyse::scene_clips(&scan.cuts, (0.0, 150.0), Some(&scan.activity), 60.0);
    assert_eq!(whole.len(), 5);
    assert!(whole.iter().all(|(a, b)| (b - a - 30.0).abs() < 0.2), "{whole:?}");
    // Only inside 40–100: its two edges are scene edges too.
    let inside = analyse::scene_clips(&scan.cuts, (40.0, 100.0), Some(&scan.activity), 60.0);
    assert_eq!(inside.len(), 3, "{inside:?}");
    assert!((inside[0].0 - 40.0).abs() < 1e-6 && (inside[2].1 - 100.0).abs() < 1e-6);
}

/// A still picture, then a moving one, then a still one: the activity tells them apart.
#[test]
fn activity_tells_a_busy_scene_from_a_still_one() {
    let Some(tools) = setup() else { return };
    let src = patterns("busy-still.mp4", 320, 180, 10, "yuv420p", &[("color=c=0x303030", 20), ("testsrc2", 20), ("color=c=0x303030", 20)]);
    let scan = analyse::scan_scenes(&tools.ffmpeg, &src, (0.0, 60.0), ScanOpts::default(), &cancel(), |_| {}).unwrap().unwrap();
    near(&scan.cuts, &[20.0, 40.0], 0.15);
    let (still, busy) = (scan.activity.mean(2.0, 18.0), scan.activity.mean(22.0, 38.0));
    assert!(busy > still * 5.0 + 0.5, "still {still}, busy {busy}");
}

#[test]
fn representative_centres_come_one_per_three_clip_lengths() {
    let Some(tools) = setup() else { return };
    let src = long_scenes();
    // Clip length 10 s at 10 fps: a pick from every 300 frames, 30 s of footage.
    let c = analyse::representative_centres(&tools.ffmpeg, &src, (0.0, 150.0), 10.0, 10.0, ScanOpts::default(), &cancel(), |_| {}).unwrap().unwrap();
    assert_eq!(c.len(), 5, "{c:?}");
    for (k, t) in c.iter().enumerate() {
        assert!(*t >= k as f64 * 30.0 - 0.01 && *t <= (k + 1) as f64 * 30.0 + 0.01, "{c:?}");
    }
    let clips = analyse::centre_clips(&c, (0.0, 150.0), 10.0);
    assert_eq!(clips.len(), 5);
    assert!(clips.iter().all(|(a, b)| (b - a - 10.0).abs() < 1e-6 && *a >= 0.0 && *b <= 150.0), "{clips:?}");
    // Only inside 30–90: the picks are from that part, with times in the whole file.
    let c = analyse::representative_centres(&tools.ffmpeg, &src, (30.0, 90.0), 10.0, 10.0, ScanOpts::default(), &cancel(), |_| {}).unwrap().unwrap();
    assert_eq!(c.len(), 2, "{c:?}");
    assert!(c.iter().all(|t| *t >= 30.0 && *t <= 90.0), "{c:?}");
    // Cancelled before it starts.
    let stop = AtomicBool::new(true);
    assert_eq!(analyse::representative_centres(&tools.ffmpeg, &src, (0.0, 150.0), 10.0, 10.0, ScanOpts::default(), &stop, |_| {}).unwrap(), None);
}

#[test]
fn existing_files_are_kept_unless_named_for_replacing_and_sources_never_go() {
    let Some(tools) = setup() else { return };
    let dir = out_dir("replace");
    std::fs::create_dir_all(&dir).unwrap();
    let t = target("discord-free");
    let spec = |replace: Vec<String>, clips: Vec<ClipJob>| ExportSpec { clips, sequence: false, joins: Default::default(), target: t.clone(), out_dir: dir.clone(), base_name: "Test".into(), names: vec![], threads: 0, grid: None, name_by_time: false, replace, soundtrack: None };
    let old = dir.join("Test-01.mp4");
    std::fs::write(&old, b"old").unwrap();
    // Not asked to replace: the old file stays, the new one gets a number.
    let outs = done(&run(tools.clone(), spec(vec![], vec![clip(1.0, 2.0)])));
    assert_eq!(outs[0].path, dir.join("Test-01 (2).mp4"));
    assert_eq!(std::fs::read(&old).unwrap(), b"old");
    // Asked to: replaced.
    let outs = done(&run(tools.clone(), spec(vec!["Test-01.mp4".into()], vec![clip(1.0, 2.0)])));
    assert_eq!(outs[0].path, old);
    assert!(std::fs::metadata(&old).unwrap().len() > 100);
    // A file that is the clip's own source is kept even then.
    let source = dir.join("Test-01 (3).mp4");
    std::fs::copy(&old, &source).unwrap();
    let size = std::fs::metadata(&source).unwrap().len();
    let c = ClipJob { source: source.clone(), ..clip(0.0, 0.5) };
    let mut sp = spec(vec!["Test-01 (3).mp4".into()], vec![c]);
    sp.names = vec!["Test-01 (3).mp4".into()];
    let outs = done(&run(tools.clone(), sp));
    assert_ne!(outs[0].path, source);
    assert_eq!(std::fs::metadata(&source).unwrap().len(), size);
}

#[test]
fn two_clips_called_alike_get_two_names() {
    let a = ClipJob { label: "Jump".into(), ..clip(1.0, 2.0) };
    let b = ClipJob { label: "jump".into(), ..clip(3.0, 4.0) };
    let spec = ExportSpec { clips: vec![a, b], sequence: false, joins: Default::default(), target: target("discord-free"), out_dir: PathBuf::from("/nowhere"), base_name: "Test".into(), names: vec![], threads: 0, grid: None, name_by_time: false, replace: vec![], soundtrack: None };
    assert_eq!(jobs::output_names(&spec), ["Test – Jump.mp4", "Test – jump (2).mp4"]);
}

/// Several clips made at once (`speed` parallel): every file in its place and order, progress
/// that only grows, and a cancel that stops them all and leaves no temp file.
#[test]
fn parallel_outputs_and_cancel() {
    let Some(tools) = setup() else { return };
    // Also the default on most machines; set here so the test runs the parallel path anywhere.
    hasami_core::speed::set(hasami_core::speed::SpeedOptions { parallel: 3, ..Default::default() });
    let clips: Vec<ClipJob> = (0..4).map(|i| clip(i as f64, i as f64 + 1.5)).collect();
    let dir = out_dir("parallel");
    let spec = ExportSpec { clips: clips.clone(), sequence: false, joins: Default::default(), target: target("4chan-gif"), out_dir: dir.clone(), base_name: "Par.mp4".into(), names: vec![], threads: 0, grid: None, name_by_time: false, replace: vec![], soundtrack: None };
    let events = run(tools.clone(), spec.clone());
    let outs = done(&events);
    let names: Vec<String> = outs.iter().map(|o| o.path.file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert_eq!(names, ["Par-01.webm", "Par-02.webm", "Par-03.webm", "Par-04.webm"]);
    for o in &outs {
        assert!((duration(&o.path) - 1.5).abs() <= 0.15 && o.bytes <= spec.target.max_bytes);
    }
    let fracs: Vec<f32> = events.iter().filter_map(|e| if let JobEvent::Progress { frac, .. } = e { Some(*frac) } else { None }).collect();
    assert!(fracs.windows(2).all(|w| w[0] <= w[1]), "{fracs:?}");
    let items: Vec<usize> = events.iter().filter_map(|e| if let JobEvent::Item(i) = e { Some(*i) } else { None }).collect();
    assert!(items.first() == Some(&0) && items.windows(2).all(|w| w[0] < w[1]), "{items:?}");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 4);

    // Cancel while they run.
    let long = generate("long-par.mp4", 1280, 720, 12);
    let clips: Vec<ClipJob> = (0..4).map(|i| ClipJob { source: long.clone(), start: i as f64 * 2.0, end: i as f64 * 2.0 + 6.0, src_width: 1280, src_height: 720, ..clip(0.0, 1.0) }).collect();
    let dir = out_dir("parallel-cancel");
    let (tx, rx) = mpsc::channel();
    let h = jobs::run_export(ExportSpec { clips, out_dir: dir.clone(), ..spec }, tools, move |e| {
        let _ = tx.send(e);
    });
    loop {
        let e = rx.recv_timeout(Duration::from_secs(60)).expect("an event");
        if matches!(e, JobEvent::Progress { frac, .. } if frac > 0.0) {
            h.cancel();
        }
        if matches!(e, JobEvent::Done(_) | JobEvent::Failed { .. }) {
            panic!("not cancelled: {e:?}");
        }
        if e == JobEvent::Cancelled {
            break;
        }
    }
    h.join();
    let left: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert!(left.iter().all(|n| !n.starts_with('.')), "temp files left: {left:?}");
}

/// A 2 s 1 kHz tone, the soundtrack of the tests below (the source's tone is 440 Hz).
fn song() -> PathBuf {
    static SONG: Once = Once::new();
    let out = root().join("song.flac");
    SONG.call_once(|| {
        let status = Command::new("ffmpeg")
            .args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=1000:sample_rate=44100:duration=2"])
            .arg(&out)
            .stdin(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "generating the song");
    });
    out
}

/// The loudness (RMS dB) of one tone in `file` over each half second: the band around `hz`.
fn band(file: &Path, hz: u32) -> Vec<f64> {
    let af = format!("bandpass=f={hz}:width_type=q:w=8,aresample=48000,asetnsamples=n=24000,astats=metadata=1:reset=1,ametadata=mode=print:key=lavfi.astats.Overall.RMS_level:file=-");
    let out = Command::new("ffmpeg").args(["-hide_banner", "-nostdin", "-v", "error", "-i"]).arg(file).args(["-map", "0:a:0", "-af", &af, "-f", "null", "-"]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.split("RMS_level=").nth(1)).map(|v| v.trim().parse::<f64>().unwrap_or(-200.0)).collect()
}

fn loud(v: f64) -> bool {
    v > -40.0
}

/// Soundtracks through real exports: Replace drops the source's tone, a short file stops
/// (or loops), the delay and the offset place it, Mix keeps both, and a sequence gets one
/// under it all.
#[test]
fn soundtracks_replace_mix_loop_and_under() {
    use hasami_core::project::{DubMode, Soundtrack};
    let Some(tools) = setup() else { return };
    let t = target("discord-free");
    let st = |mode: DubMode| Soundtrack { mode, fade_out: 0.0, ..Soundtrack::new(song()) };
    let export = |id: &str, clips: Vec<ClipJob>, sequence: bool, under: Option<Soundtrack>| {
        let spec = ExportSpec { clips, sequence, joins: Default::default(), target: t.clone(), out_dir: out_dir(id), base_name: "Song.mp4".into(), names: vec![], threads: 2, grid: None, name_by_time: false, replace: vec![], soundtrack: under };
        let outs = done(&run(tools.clone(), spec));
        assert_eq!(outs.len(), 1);
        outs[0].path.clone()
    };
    let with = |s: Soundtrack| ClipJob { soundtrack: Some(s), ..clip(0.0, 5.0) };

    // Replace, 2 s song under a 5 s clip: song, then silence; no 440 Hz anywhere.
    let f = export("st-replace", vec![with(st(DubMode::Replace))], false, None);
    assert!((duration(&f) - 5.0).abs() < 0.15, "{}", duration(&f));
    let (hi, lo) = (band(&f, 1000), band(&f, 440));
    assert!(hi[..3].iter().all(|v| loud(*v)) && hi[5..].iter().all(|v| !loud(*v)), "1 kHz {hi:?}");
    assert!(lo.iter().all(|v| !loud(*v)), "440 Hz {lo:?}");

    // Looped: heard to the end.
    let f = export("st-loop", vec![with(Soundtrack { repeat: true, ..st(DubMode::Replace) })], false, None);
    let hi = band(&f, 1000);
    assert!(hi[..9].iter().all(|v| loud(*v)), "looped {hi:?}");

    // A 2 s delay and 1 s into the file: silence, then 1 s of song, then silence.
    let f = export("st-delay", vec![with(Soundtrack { delay: 2.0, offset: 1.0, ..st(DubMode::Replace) })], false, None);
    let hi = band(&f, 1000);
    assert!(hi[..3].iter().all(|v| !loud(*v)) && hi[4..6].iter().all(|v| loud(*v)) && hi[7..].iter().all(|v| !loud(*v)), "delayed {hi:?}");

    // Mix: both tones while the song plays.
    let f = export("st-mix", vec![with(st(DubMode::Mix))], false, None);
    let (hi, lo) = (band(&f, 1000), band(&f, 440));
    assert!(hi[..3].iter().all(|v| loud(*v)) && lo.iter().take(9).all(|v| loud(*v)), "mix {hi:?} {lo:?}");

    // A sequence of two silent-source clips with the song under it: sound all along.
    let quiet = ClipJob { mute: true, ..clip(0.0, 2.0) };
    let f = export("st-under", vec![quiet.clone(), quiet], true, Some(Soundtrack { repeat: true, ..st(DubMode::Replace) }));
    assert!(has_audio(&f) && (duration(&f) - 4.0).abs() < 0.15);
    let hi = band(&f, 1000);
    assert!(hi[..7].iter().all(|v| loud(*v)), "under {hi:?}");
}

/// The preview's sound file: the clip's finished sound on the source's clock (a 2× clip of 4 s
/// of source gives 4 s), FLAC 48 kHz stereo like the silent file it is joined with.
#[test]
fn soundtrack_preview_sound_file() {
    use hasami_core::encode::{preview_audio_args, silence_args};
    use hasami_core::project::{DubMode, Soundtrack};
    let Some(tools) = setup() else { return };
    let dir = out_dir("st-preview");
    let c = ClipJob { speed: 2.0, soundtrack: Some(Soundtrack { mode: DubMode::Mix, repeat: true, ..Soundtrack::new(song()) }), ..clip(1.0, 5.0) };
    let out = dir.join("p.flac");
    let a = preview_audio_args(&c, &dir, &out).unwrap();
    assert!(Command::new(&tools.ffmpeg).args(&a).status().unwrap().success());
    assert!((duration(&out) - 4.0).abs() < 0.1, "{}", duration(&out));
    let z = dir.join("z.flac");
    assert!(Command::new(&tools.ffmpeg).args(silence_args(3.0, &z)).status().unwrap().success());
    for f in [&out, &z] {
        assert_eq!(probe(f, "stream=codec_name,sample_rate,channels", Some("a")), "flac\n48000\n2");
    }
    let hi = band(&out, 1000);
    assert!(hi.iter().take(7).all(|v| loud(*v)), "{hi:?}");
}

/// The mean brightness (Y, 0–255) of the left 32 pixels of the frame at `t`: black bars read
/// about 16.
fn left_luma(file: &Path, t: f64) -> f64 {
    let out = Command::new("ffmpeg")
        .args(["-hide_banner", "-nostdin", "-v", "error", "-ss", &t.to_string(), "-i"])
        .arg(file)
        .args(["-frames:v", "1", "-vf", "crop=32:ih:0:0,signalstats,metadata=mode=print:key=lavfi.signalstats.YAVG:file=-", "-f", "null", "-"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.split("YAVG=").nth(1)).filter_map(|v| v.trim().parse().ok()).next().unwrap_or(-1.0)
}

/// Sequences through real exports: every transition (and Cut) gives the right length with
/// the sound as long as the picture, a cut between two transitions, a length clamped to a
/// short clip, Crop and Blur fill without black bars, and a soundtrack under a sequence with
/// transitions.
#[test]
fn sequence_transitions_cuts_and_size_match() {
    use hasami_core::project::{DubMode, Soundtrack};
    use hasami_core::sequence::{Joins, SizeMatch, Transition};
    let Some(tools) = setup() else { return };
    let tall = root().join("seq-tall.mp4");
    let st = Command::new("ffmpeg")
        .args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=360x640:rate=25:duration=3", "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"])
        .arg(&tall)
        .status()
        .unwrap();
    assert!(st.success());
    let portrait = |a: f64, b: f64| ClipJob { source: tall.clone(), start: a, end: b, src_width: 360, src_height: 640, src_fps: 25.0, src_has_audio: false, ..clip(0.0, 1.0) };
    let t = target("mp4-best");
    let export = |id: &str, clips: Vec<ClipJob>, joins: Joins, under: Option<Soundtrack>| {
        let spec = ExportSpec { clips, sequence: true, joins, target: t.clone(), out_dir: out_dir(id), base_name: "Seq.mp4".into(), names: vec![], threads: 2, grid: None, name_by_time: false, replace: vec![], soundtrack: under };
        let outs = done(&run(tools.clone(), spec));
        assert_eq!(outs.len(), 1, "{id}");
        outs[0].clone()
    };
    let sound_len = |f: &Path| probe(f, "stream=duration", Some("a:0")).trim().parse::<f64>().unwrap_or(0.0);

    // Every style: 1.5 s + 1.5 s, 0.5 s of transition (a cut: none).
    for tr in Transition::ALL {
        let o = export(&format!("seq-{tr:?}"), vec![clip(0.0, 1.5), clip(2.0, 3.5)], Joins::with(tr, 0.5), None);
        let want = if tr == Transition::Cut { 3.0 } else { 2.5 };
        assert!((o.duration - want).abs() < 0.1, "{tr:?}: {}", o.duration);
        assert!((sound_len(&o.path) - want).abs() < 0.15, "{tr:?}: sound {}", sound_len(&o.path));
        assert_eq!((o.width, o.height), (640, 360));
    }

    // Wipe, a cut, then a zoom of its own; the 1 s portrait clip clamps its joins to 0.5 s.
    let mut j = Joins::with(Transition::WipeLeft, 2.0);
    j.each = vec![None, Some(Transition::Cut), Some(Transition::ZoomIn)];
    let clips = vec![clip(0.0, 3.0), portrait(0.0, 1.0), clip(1.0, 4.0), clip(2.0, 5.0)];
    let o = export("seq-mixed", clips, j, None);
    // 3 + 1 + 3 + 3, less 0.5 (wipe, clamped) and 1.5 (zoom: half of 3 s).
    assert!((o.duration - 8.0).abs() < 0.1, "{}", o.duration);
    assert!((sound_len(&o.path) - 8.0).abs() < 0.15, "sound {}", sound_len(&o.path));

    // The portrait clip in the middle: black bars with Fit, picture with Crop and Blur fill.
    let mut lumas = vec![];
    for fit in SizeMatch::ALL {
        let mut j = Joins::cut();
        j.fit = fit;
        let o = export(&format!("seq-fit-{fit:?}"), vec![clip(0.0, 1.0), portrait(0.0, 2.0), clip(1.0, 2.0)], j, None);
        assert!((o.duration - 4.0).abs() < 0.1, "{fit:?}: {}", o.duration);
        assert_eq!((o.width, o.height), (640, 360));
        lumas.push(left_luma(&o.path, 2.0));
    }
    assert!(lumas[0] < 20.0, "Fit has bars: {lumas:?}");
    assert!(lumas[1] > 30.0 && lumas[2] > 30.0, "Crop and Blur fill have none: {lumas:?}");

    // A soundtrack under a sequence with transitions: as long as the sequence, heard all along.
    let quiet = ClipJob { mute: true, ..clip(0.0, 2.0) };
    let under = Soundtrack { mode: DubMode::Replace, repeat: true, fade_out: 0.0, ..Soundtrack::new(song()) };
    let o = export("seq-under", vec![quiet.clone(), quiet.clone(), quiet], Joins::with(Transition::FadeBlack, 0.5), Some(under));
    assert!((o.duration - 5.0).abs() < 0.1, "{}", o.duration);
    let hi = band(&o.path, 1000);
    assert!(hi[..9].iter().all(|v| loud(*v)), "under {hi:?}");
}

/// The sequence preview (proxy): the export's graph at 640 px, with the export's length and
/// sound (a soundtrack under it, transitions, a portrait clip in Blur fill), in Matroska.
#[test]
fn sequence_proxy_renders_like_the_export() {
    use hasami_core::encode::{PROXY_W, Proxy};
    use hasami_core::project::{DubMode, Soundtrack};
    use hasami_core::sequence::{Joins, SizeMatch, Transition};
    let Some(tools) = setup() else { return };
    let dir = out_dir("seq-proxy");
    let big = generate("proxy-big.mp4", 1280, 720, 4);
    let wide = |a: f64, b: f64| ClipJob { source: big.clone(), src_width: 1280, src_height: 720, ..clip(a, b) };
    let mut j = Joins::with(Transition::SlideLeft, 0.5);
    j.fit = SizeMatch::Blur;
    j.each = vec![None, Some(Transition::Cut)];
    let under = Soundtrack { mode: DubMode::Mix, repeat: true, ..Soundtrack::new(song()) };
    let clips = vec![wide(0.0, 2.0), clip(1.0, 3.0), wide(1.0, 3.0)];
    let p = Proxy::new(&target("mp4-best"), &clips, &j, Some(&under), PROXY_W).unwrap();
    assert_eq!(p.size(), (640, 360));
    assert!((p.secs - 5.5).abs() < 1e-9);
    let out = dir.join("proxy.mkv");
    let a = p.args(&dir, &out).unwrap();
    let graph = std::fs::read_to_string(dir.join("graph.txt")).unwrap();
    assert!(graph.contains("xfade=transition=slideleft") && graph.contains("boxblur"), "{graph}");
    let st = Command::new(&tools.ffmpeg).args(&a).stdout(Stdio::null()).status().unwrap();
    assert!(st.success());
    assert!((duration(&out) - 5.5).abs() < 0.15, "{}", duration(&out));
    assert_eq!(probe(&out, "stream=width,height", Some("v:0")), "640\n360");
    assert!(has_audio(&out));
    // A GIF target has no sound: neither has its preview.
    let g = Proxy::new(&target("gif-hq"), &clips, &j, Some(&under), PROXY_W).unwrap();
    assert!(!g.has_audio());
}

#[test]
fn grid_proxy_renders_like_the_export() {
    use hasami_core::encode::{PROXY_W, Proxy};
    use hasami_core::grid::{Audio, GridSpec, Length, Preset};
    use hasami_core::project::{DubMode, Soundtrack};
    let Some(tools) = setup() else { return };
    let dir = out_dir("grid-proxy");
    let big = generate("grid-proxy-big.mp4", 1280, 720, 4);
    let wide = |a: f64, b: f64| ClipJob { source: big.clone(), src_width: 1280, src_height: 720, ..clip(a, b) };
    // Three cells of 2 s, 1 s + 1.5 s, and 3 s; one cell empty; the shorter ones loop.
    let clips = vec![wide(0.0, 2.0), clip(1.0, 2.0), clip(2.0, 3.5), wide(0.5, 3.5)];
    let mut g = GridSpec::simple(Preset::Four, 0);
    g.cells = vec![vec![0], vec![1, 2], vec![3], vec![]];
    g.layout.length = Length::Loop;
    g.layout.gap = 8;
    g.layout.audio = Audio::Mix;
    g.layout.pan = true;
    let under = Soundtrack { mode: DubMode::Mix, repeat: true, ..Soundtrack::new(song()) };
    let p = Proxy::grid(&target("mp4-best"), &clips, &g, Some(&under), PROXY_W).unwrap();
    assert!((p.secs - 3.0).abs() < 1e-9, "{}", p.secs);
    let (w, h) = p.size();
    assert!(w <= PROXY_W && w % 2 == 0 && h % 2 == 0, "{w}x{h}");
    let out = dir.join("grid-proxy.mkv");
    let a = p.args(&dir, &out).unwrap();
    let graph = std::fs::read_to_string(dir.join("graph.txt")).unwrap();
    assert!(graph.contains("xstack=inputs=4") && graph.contains("loop=loop=-1") && graph.contains("stereotools"), "{graph}");
    let st = Command::new(&tools.ffmpeg).args(&a).stdout(Stdio::null()).status().unwrap();
    assert!(st.success());
    assert!((duration(&out) - 3.0).abs() < 0.15, "{}", duration(&out));
    assert_eq!(probe(&out, "stream=width,height", Some("v:0")), format!("{w}\n{h}"));
    assert!(has_audio(&out));
    // End on shortest: the grid lasts the shortest cell.
    g.layout.length = Length::Shortest;
    let p = Proxy::grid(&target("mp4-best"), &clips, &g, None, PROXY_W).unwrap();
    let out = dir.join("grid-short.mkv");
    let a = p.args(&dir, &out).unwrap();
    assert!(Command::new(&tools.ffmpeg).args(&a).stdout(Stdio::null()).status().unwrap().success());
    assert!((duration(&out) - 2.0).abs() < 0.15, "{}", duration(&out));
}
