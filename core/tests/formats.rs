//! The export essentials through real exports on generated media: H.264 NVENC (when this
//! machine's card can), VP9 10-bit, APNG, the lossless cut and a typed size limit. Skipped (with
//! a note) when ffmpeg is missing.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Once, mpsc};

use hasami_core::encode::ClipJob;
use hasami_core::jobs::{self, ExportSpec, JobEvent, Output, Tools};
use hasami_core::project::{Crop, Filters};
use hasami_core::targets::{self, Encoder, EncoderSet, Target};
use hasami_core::tools::which;

fn root() -> PathBuf {
    std::env::temp_dir().join(format!("hasami-formats-it-{}", std::process::id()))
}

fn setup() -> Option<Tools> {
    let (Some(ffmpeg), Some(ffprobe)) = (which("ffmpeg"), which("ffprobe")) else {
        eprintln!("note: ffmpeg/ffprobe not found, skipping the format tests");
        return None;
    };
    static MEDIA: Once = Once::new();
    MEDIA.call_once(|| {
        std::fs::create_dir_all(root().join("cache")).unwrap();
        // SAFETY: runs once, before any job reads the environment.
        unsafe { std::env::set_var("XDG_CACHE_HOME", root().join("cache")) };
        // A keyframe every second: a lossless cut from 2.5 s starts at 2.0 s.
        let st = Command::new("ffmpeg")
            .args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=30:duration=6", "-f", "lavfi", "-i", "sine=f=440:r=48000:d=6"])
            .args(["-c:v", "libx264", "-preset", "ultrafast", "-g", "30", "-keyint_min", "30", "-sc_threshold", "0", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest"])
            .arg(root().join("src.mp4"))
            .stdin(Stdio::null())
            .status()
            .unwrap();
        assert!(st.success());
    });
    Some(Tools { ffmpeg, ffprobe, gifski: None })
}

fn clip(start: f64, end: f64) -> ClipJob {
    ClipJob {
        source: root().join("src.mp4"),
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

fn run(id: &str, t: Target, clips: Vec<ClipJob>) -> Result<Output, String> {
    let tools = setup().unwrap();
    let dir = root().join("out").join(id);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (tx, rx) = mpsc::channel();
    let spec = ExportSpec { clips, sequence: false, joins: Default::default(), target: t, out_dir: dir, base_name: "Fmt".into(), names: vec![], threads: 0, grid: None, name_by_time: false, replace: vec![], soundtrack: None };
    let h = jobs::run_export(spec, tools, move |e| {
        let _ = tx.send(e);
    });
    let events: Vec<JobEvent> = rx.iter().collect();
    h.join();
    match events.into_iter().find(|e| matches!(e, JobEvent::Done(_) | JobEvent::Failed { .. } | JobEvent::Cancelled)) {
        Some(JobEvent::Done(o)) => Ok(o[0].clone()),
        Some(JobEvent::Failed { message, .. }) => Err(message),
        other => panic!("{id}: {other:?}"),
    }
}

fn probe(file: &Path, entries: &str, select: &str) -> String {
    let out = Command::new("ffprobe").args(["-v", "error", "-select_streams", select, "-show_entries", entries, "-of", "default=nw=1:nk=1"]).arg(file).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn duration(file: &Path) -> f64 {
    let out = Command::new("ffprobe").args(["-v", "error", "-show_entries", "format=duration", "-of", "default=nw=1:nk=1"]).arg(file).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}

#[test]
fn vp9_ten_bit() {
    if setup().is_none() {
        return;
    }
    let t = target("webm-small").with_format_text(Some("vp9_10bit"));
    assert_eq!(t.encoder, Encoder::Vp910);
    let o = run("vp9-10", t, vec![clip(1.0, 3.0)]).unwrap();
    assert_eq!(probe(&o.path, "stream=codec_name,pix_fmt,profile", "v:0").lines().collect::<Vec<_>>(), ["vp9", "Profile 2", "yuv420p10le"]);
    assert!(o.bytes <= 3_000_000);
}

#[test]
fn apng() {
    if setup().is_none() {
        return;
    }
    let o = run("apng", target("apng"), vec![clip(1.0, 2.0)]).unwrap();
    assert_eq!(o.path.extension().unwrap(), "apng");
    assert_eq!(probe(&o.path, "stream=codec_name", "v:0"), "apng");
    assert!(probe(&o.path, "stream=codec_type", "a").is_empty());
    assert_eq!((o.width, o.height), (480, 270));
}

/// A cut from 2.5 s copies from the keyframe at 2.0 s: the file is a little longer, nothing is
/// encoded (same codec, same size), and the sound comes along.
#[test]
fn lossless_cut() {
    if setup().is_none() {
        return;
    }
    let o = run("cut", target("lossless-cut"), vec![clip(2.5, 4.5)]).unwrap();
    assert_eq!(o.path.extension().unwrap(), "mkv");
    assert_eq!(probe(&o.path, "stream=codec_name", "v:0"), "h264");
    assert_eq!(probe(&o.path, "stream=codec_name", "a:0"), "aac");
    let d = duration(&o.path);
    assert!((2.0..=2.7).contains(&d), "{d}");
    let mp4 = run("cut-mp4", target("lossless-cut").with_format_text(Some("copy:mp4")), vec![clip(2.0, 4.0)]).unwrap();
    assert_eq!(mp4.path.extension().unwrap(), "mp4");
    // A crop can't be copied: a clear refusal.
    let mut c = clip(1.0, 2.0);
    c.filters.crop = Some(Crop { x: 0.0, y: 0.0, w: 0.5, h: 0.5 });
    let e = run("cut-crop", target("lossless-cut"), vec![c]).unwrap_err();
    assert!(e.contains("lossless cut"), "{e}");
}

#[test]
fn typed_limit_is_kept() {
    if setup().is_none() {
        return;
    }
    let t = target("mp4-best").with_limit(Some(200_000));
    let o = run("limit", t, vec![clip(0.0, 5.0)]).unwrap();
    assert!(o.bytes <= 200_000 && o.bytes > 120_000, "{}", o.bytes);
}

/// H.264 on the card (NVENC, or VideoToolbox on a Mac), sized like the others; only where
/// ffmpeg's encoder works.
#[test]
fn h264_nvenc() {
    let Some(tools) = setup() else { return };
    let Some(set) = EncoderSet::detect(&tools.ffmpeg) else { return };
    let t = target("discord-free").with_format_text(Some("h264_nvenc"));
    let card = Encoder::H264Nvenc.on_this_system().unwrap();
    assert_eq!(t.encoder, card);
    if !set.has(card) {
        // The CPU stands in: the same codec from x264.
        assert_eq!(set.usable(&t).unwrap().encoder, Encoder::X264);
        eprintln!("note: {} doesn't work here, skipping the encode", card.ffmpeg_name());
        return;
    }
    let mut t = t;
    t.max_bytes = 400_000;
    let o = run("nvenc", t, vec![clip(0.0, 5.0)]).unwrap();
    assert_eq!(probe(&o.path, "stream=codec_name", "v:0"), "h264");
    assert!(o.bytes <= 400_000, "{}", o.bytes);
}

/// Archive AV1 at a level (SVT-AV1, MP4 by default, WebM as a format) and the sized AV1 small.
#[test]
fn av1_archive_and_small() {
    if setup().is_none() {
        return;
    }
    let opts = targets::ArchiveOpts { level: targets::ArchiveLevel::High, ..Default::default() };
    let a = target("archive-av1").with_archive(opts);
    assert_eq!(a.crf, 28);
    let o = run("archive-av1", a.clone(), vec![clip(1.0, 3.0)]).unwrap();
    assert_eq!((o.path.extension().unwrap().to_str(), probe(&o.path, "stream=codec_name", "v:0").as_str()), (Some("mp4"), "av1"));
    let w = run("archive-av1-webm", target("archive-av1").with_format_text(Some("svtav1")).with_archive(opts), vec![clip(1.0, 3.0)]).unwrap();
    assert_eq!(w.path.extension().unwrap(), "webm");
    let mut small = target("av1-10mb");
    assert_eq!(small.max_bytes, 10_000_000);
    small.max_bytes = 250_000;
    let s = run("av1-small", small, vec![clip(0.0, 5.0)]).unwrap();
    assert!(s.bytes <= 250_000, "{}", s.bytes);
    assert_eq!(probe(&s.path, "stream=codec_name", "v:0"), "av1");
}

/// HEVC and AV1 on the card, sized (Discord) and in the Archive recipe; only where they work.
#[test]
fn hevc_and_av1_nvenc() {
    let Some(tools) = setup() else { return };
    let Some(set) = EncoderSet::detect(&tools.ffmpeg) else { return };
    for (enc, fmt, codec) in [(Encoder::HevcNvenc, "hevc_nvenc", "hevc"), (Encoder::Av1Nvenc, "av1_nvenc:mp4", "av1")] {
        if !set.has(enc) {
            eprintln!("note: {} doesn't work here, skipping", enc.ffmpeg_name());
            continue;
        }
        let mut t = target("av1-10mb").with_format_text(Some(fmt));
        if enc == Encoder::HevcNvenc {
            t = target("discord-free").with_format_text(Some(fmt));
        }
        assert_eq!(t.encoder, enc);
        t.max_bytes = 400_000;
        let o = run(&format!("sized-{}", enc.id()), t, vec![clip(0.0, 5.0)]).unwrap();
        assert_eq!(probe(&o.path, "stream=codec_name", "v:0"), codec);
        assert!(o.bytes <= 400_000, "{}: {}", enc.id(), o.bytes);
        let a = target(if codec == "av1" { "archive-av1" } else { "archive-hevc" }).with_format_text(Some(fmt)).with_archive(Default::default());
        let o = run(&format!("archive-{}", enc.id()), a, vec![clip(1.0, 3.0)]).unwrap();
        assert_eq!(probe(&o.path, "stream=codec_name", "v:0"), codec);
    }
}

/// Every SDR video says BT.709, on the CPU and on the card's all-GPU Archive path.
#[test]
fn sdr_outputs_are_tagged_bt709() {
    let Some(tools) = setup() else { return };
    let mut cases = vec![("tag-x264", target("discord-free")), ("tag-vp9", target("webm-small")), ("tag-x265", target("archive-hevc").with_archive(Default::default()))];
    if EncoderSet::detect(&tools.ffmpeg).is_some_and(|s| s.has(Encoder::HevcNvenc)) {
        cases.push(("tag-gpu", target("archive-hevc").with_format_text(Some("hevc_nvenc")).with_archive(Default::default())));
    }
    for (id, t) in cases {
        let o = run(id, t, vec![clip(1.0, 2.0)]).unwrap();
        let p = probe(&o.path, "stream=color_primaries,color_transfer,color_space", "v:0");
        assert_eq!(p.lines().collect::<Vec<_>>(), ["bt709", "bt709", "bt709"], "{id}");
    }
}
