//! HDR sources through real exports: a generated PQ HDR10 clip (BT.2020, 10-bit, mastering data)
//! is tone mapped for SDR targets (not washed out) and kept, with its tags, by Archive HEVC with
//! "Keep HDR". Skipped (with a note) without ffmpeg, libx265 or zscale.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Once, mpsc};

use hasami_core::encode::ClipJob;
use hasami_core::jobs::{self, ExportSpec, JobEvent, Output, Tools};
use hasami_core::probe;
use hasami_core::project::Filters;
use hasami_core::targets::{self, Target};
use hasami_core::tools::which;

fn root() -> PathBuf {
    std::env::temp_dir().join(format!("hasami-hdr-it-{}", std::process::id()))
}

fn ff(args: &[&str]) -> bool {
    Command::new("ffmpeg").args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"]).args(args).current_dir(root()).stdin(Stdio::null()).status().is_ok_and(|s| s.success())
}

fn setup() -> Option<Tools> {
    let (Some(ffmpeg), Some(ffprobe)) = (which("ffmpeg"), which("ffprobe")) else {
        eprintln!("note: ffmpeg/ffprobe not found, skipping the HDR tests");
        return None;
    };
    static MEDIA: Once = Once::new();
    MEDIA.call_once(|| {
        std::fs::create_dir_all(root().join("cache")).unwrap();
        // SAFETY: runs once, before any job reads the environment.
        unsafe { std::env::set_var("XDG_CACHE_HOME", root().join("cache")) };
        // The SDR test picture put into PQ (SDR white at 100 nits) and BT.2020, as HDR10.
        let ok = ff(&[
            "-f", "lavfi", "-i", "testsrc2=s=640x360:r=30:d=3",
            "-vf", "zscale=tin=bt709:min=bt709:pin=bt709:t=smpte2084:m=bt2020nc:p=bt2020:npl=100,format=yuv420p10le",
            "-c:v", "libx265", "-preset", "ultrafast",
            "-x265-params", "log-level=error:hdr10=1:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc:master-display=G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,1):max-cll=1000,400",
            "hdr.mkv",
        ]) && ff(&["-f", "lavfi", "-i", "testsrc2=s=640x360:r=30:d=1", "-c:v", "libx264", "-preset", "ultrafast", "sdr.mp4"]);
        if !ok {
            let _ = std::fs::remove_file(root().join("hdr.mkv"));
        }
    });
    if !root().join("hdr.mkv").exists() {
        eprintln!("note: no libx265 / zscale here, skipping the HDR tests");
        return None;
    }
    Some(Tools { ffmpeg, ffprobe, gifski: None })
}

fn clip(name: &str) -> ClipJob {
    let i = probe::probe(Path::new("ffprobe"), &root().join(name)).unwrap();
    ClipJob {
        source: root().join(name),
        start: 0.5,
        end: 2.5,
        speed: 1.0,
        mute: false,
        volume: 1.0,
        src_width: i.width,
        src_height: i.height,
        src_fps: i.fps,
        src_has_audio: false,
        filters: Filters::default(),
        upscale: false,
        label: String::new(),
        audio_track: 0,
        subs: None,
        hdr: i.hdr,
        soundtrack: None,
    }
}

fn target(id: &str) -> Target {
    targets::find(&targets::builtin(), id).unwrap().clone()
}

fn run(id: &str, t: Target, c: ClipJob) -> Output {
    let tools = setup().unwrap();
    let dir = root().join("out").join(id);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (tx, rx) = mpsc::channel();
    let spec = ExportSpec { clips: vec![c], sequence: false, joins: Default::default(), target: t, out_dir: dir, base_name: "Hdr".into(), names: vec![], threads: 0, grid: None, name_by_time: false, replace: vec![], soundtrack: None };
    let h = jobs::run_export(spec, tools, move |e| {
        let _ = tx.send(e);
    });
    let events: Vec<JobEvent> = rx.iter().collect();
    h.join();
    match events.into_iter().find(|e| matches!(e, JobEvent::Done(_) | JobEvent::Failed { .. } | JobEvent::Cancelled)) {
        Some(JobEvent::Done(o)) => o[0].clone(),
        other => panic!("{id}: {other:?}"),
    }
}

/// (mean luma, mean saturation) of the first frame, 8-bit scale.
fn stats(file: &Path) -> (f64, f64) {
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(file)
        .args(["-vf", "format=yuv420p,signalstats,metadata=print:file=-", "-frames:v", "1", "-f", "null", "-"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let get = |k: &str| text.lines().find_map(|l| l.strip_prefix(&format!("lavfi.signalstats.{k}="))).and_then(|v| v.trim().parse().ok()).unwrap_or(-1.0);
    (get("YAVG"), get("SATAVG"))
}

fn probe_v(file: &Path, entries: &str) -> String {
    let out = Command::new("ffprobe").args(["-v", "error", "-select_streams", "v:0", "-show_entries", entries, "-of", "default=nw=1"]).arg(file).output().unwrap();
    String::from_utf8_lossy(&out.stdout).to_string()
}

#[test]
fn probe_finds_hdr10() {
    if setup().is_none() {
        return;
    }
    let i = probe::probe(Path::new("ffprobe"), &root().join("hdr.mkv")).unwrap();
    let h = i.hdr.expect("HDR");
    assert_eq!((h.transfer.as_str(), h.primaries.as_str(), h.label()), ("smpte2084", "bt2020", "HDR10"));
    let m = h.mastering.expect("mastering display");
    assert_eq!(m.x265(), "G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,1)");
    assert_eq!(h.light, Some((1000, 400)));
    assert!(probe::probe(Path::new("ffprobe"), &root().join("sdr.mp4")).unwrap().hdr.is_none());
}

/// An SDR target tone maps: colours and contrast like the SDR picture, not the grey, washed
/// out look of PQ taken as BT.709. A size-limited export goes through the mezzanine.
#[test]
fn sdr_targets_tone_map() {
    if setup().is_none() {
        return;
    }
    let (ry, rs) = stats(&root().join("sdr.mp4"));
    let mut naive = clip("hdr.mkv");
    naive.hdr = None;
    let (ny, ns) = stats(&run("naive", target("mp4-best"), naive).path);
    for (id, t) in [("best", target("mp4-best")), ("small", target("webm-small").with_limit(Some(150_000)))] {
        let o = run(id, t, clip("hdr.mkv"));
        let (y, s) = stats(&o.path);
        eprintln!("{id}: Y {y:.0} sat {s:.0} (SDR {ry:.0}/{rs:.0}, washed out {ny:.0}/{ns:.0})");
        assert!(s > ns * 2.0 && s > rs * 0.4, "{id}: saturation {s} (washed out {ns}, SDR {rs})");
        assert!((50.0..=170.0).contains(&y), "{id}: luma {y}");
        let p = probe_v(&o.path, "stream=pix_fmt,color_transfer,color_primaries,color_space");
        assert!(p.contains("pix_fmt=yuv420p\n") && p.contains("color_transfer=bt709") && p.contains("color_primaries=bt709"), "{id}: {p}");
    }
}

/// Archive HEVC keeps HDR10: 10-bit, BT.2020 PQ tags and the mastering data in the stream.
#[test]
fn archive_keeps_hdr() {
    if setup().is_none() {
        return;
    }
    let t = target("archive-hevc");
    assert!(t.opts.keep_hdr);
    let o = run("keep", t.clone(), clip("hdr.mkv"));
    let p = probe_v(&o.path, "stream=pix_fmt,color_transfer,color_primaries,color_space");
    for want in ["pix_fmt=yuv420p10le", "color_transfer=smpte2084", "color_primaries=bt2020", "color_space=bt2020nc"] {
        assert!(p.contains(want), "{want} in {p}");
    }
    let i = probe::probe(Path::new("ffprobe"), &o.path).unwrap();
    let h = i.hdr.expect("still HDR");
    assert_eq!(h.light, Some((1000, 400)));
    assert!(h.mastering.is_some());
    // Off: tone mapped like the others.
    let mut off = t;
    off.opts.keep_hdr = false;
    let o = run("keep-off", off, clip("hdr.mkv"));
    let p = probe_v(&o.path, "stream=pix_fmt,color_transfer,color_primaries,color_space");
    assert!(p.contains("pix_fmt=yuv420p\n") && p.contains("color_transfer=bt709") && p.contains("color_space=bt709"), "{p}");
}

/// Keep HDR on the card: HEVC NVENC main10 with the BT.2020 PQ tags; only where it works.
#[test]
fn archive_keeps_hdr_on_the_card() {
    let Some(tools) = setup() else { return };
    let Some(set) = targets::EncoderSet::detect(&tools.ffmpeg) else { return };
    for (fmt, enc) in [("hevc_nvenc", targets::Encoder::HevcNvenc), ("av1_nvenc:mp4", targets::Encoder::Av1Nvenc)] {
        if !set.has(enc) {
            eprintln!("note: {} doesn't work here, skipping", enc.ffmpeg_name());
            continue;
        }
        let t = target("archive-hevc").with_format_text(Some(fmt)).with_archive(Default::default());
        let o = run(&format!("keep-{fmt}"), t, clip("hdr.mkv"));
        let p = probe_v(&o.path, "stream=codec_name,profile,pix_fmt,color_transfer,color_primaries");
        eprintln!("{fmt}: {}", p.replace('\n', " "));
        for want in ["pix_fmt=yuv420p10le", "color_transfer=smpte2084", "color_primaries=bt2020"] {
            assert!(p.contains(want), "{fmt}: {want} in {p}");
        }
    }
}

fn web_ok(id: &str, o: &Output) {
    let p = probe_v(&o.path, "stream=codec_name,pix_fmt,color_transfer,color_primaries,color_space");
    for want in ["codec_name=h264", "pix_fmt=yuv420p\n", "color_transfer=bt709", "color_primaries=bt709", "color_space=bt709"] {
        assert!(p.contains(want), "{id}: {want} in {p}");
    }
    assert_eq!(o.warning, None, "{id}");
    // Fast start: the index comes before the media data.
    let head = std::fs::read(&o.path).unwrap();
    let at = |tag: &[u8]| head.windows(4).position(|w| w == tag).unwrap();
    assert!(at(b"moov") < at(b"mdat"), "{id}: moov after mdat");
}

/// The Web preset: H.264 8-bit BT.709 with AAC and fast start, from SDR and from PQ HDR (tone
/// mapped), on the CPU and, where it works, on the card.
#[test]
fn web_plays_everywhere() {
    let Some(tools) = setup() else { return };
    let web = target("web");
    assert!(web.web && web.crf == 20 && web.audio_bitrate == 192);
    web_ok("web-sdr", &run("web-sdr", web.clone(), clip("sdr.mp4")));
    let o = run("web-hdr", web.clone(), clip("hdr.mkv"));
    web_ok("web-hdr", &o);
    assert!(stats(&o.path).1 > 45.0, "tone mapped: {:?}", stats(&o.path));
    let set = targets::EncoderSet::detect(&tools.ffmpeg);
    if set.is_some_and(|s| s.has(targets::Encoder::H264Nvenc)) {
        let nv = web.with_format_text(Some("h264_nvenc"));
        assert_eq!(nv.encoder, targets::Encoder::H264Nvenc);
        web_ok("web-nvenc-hdr", &run("web-nvenc-hdr", nv.clone(), clip("hdr.mkv")));
        web_ok("web-nvenc-sdr", &run("web-nvenc-sdr", nv, clip("sdr.mp4")));
    } else {
        eprintln!("note: h264_nvenc doesn't work here, skipping the card's Web export");
    }
}

/// A Web export that came out as something browsers may not play says so.
#[test]
fn web_check_warns() {
    if setup().is_none() {
        return;
    }
    let mut t = target("web");
    t.encoder = targets::Encoder::X265;
    let o = run("web-bad", t, clip("sdr.mp4"));
    let w = o.warning.expect("a warning");
    assert!(w.contains("hevc") && w.contains("not H.264"), "{w}");
}

/// An HDR clip beside an SDR one in a grid is tone mapped like a clip alone: colours, not
/// the washed out look, and an SDR BT.709 file.
#[test]
fn grids_tone_map_hdr_cells() {
    let Some(tools) = setup() else { return };
    use hasami_core::grid::{GridSpec, Preset};
    let dir = root().join("out").join("grid");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let hdr = clip("hdr.mkv");
    let sdr = ClipJob { start: 0.0, end: 1.0, ..clip("sdr.mp4") };
    let spec = ExportSpec {
        clips: vec![hdr, sdr],
        sequence: false,
        joins: Default::default(),
        target: target("mp4-best"),
        out_dir: dir,
        base_name: "Hdr".into(),
        names: vec![],
        threads: 0,
        grid: Some(GridSpec::simple(Preset::SideBySide, 2)),
        name_by_time: false,
        replace: vec![],
        soundtrack: None,
    };
    let (tx, rx) = mpsc::channel();
    let h = jobs::run_export(spec, tools, move |e| {
        let _ = tx.send(e);
    });
    let events: Vec<JobEvent> = rx.iter().collect();
    h.join();
    let o = match events.into_iter().find(|e| matches!(e, JobEvent::Done(_) | JobEvent::Failed { .. })) {
        Some(JobEvent::Done(o)) => o[0].clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!((o.width, o.height), (1280, 360));
    let (y, s) = stats(&o.path);
    assert!(s > 45.0 && (50.0..=170.0).contains(&y), "Y {y} sat {s}");
    let p = probe_v(&o.path, "stream=pix_fmt,color_transfer,color_primaries");
    assert!(p.contains("pix_fmt=yuv420p\n") && p.contains("color_transfer=bt709"), "{p}");
}
