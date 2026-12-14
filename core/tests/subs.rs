//! Sound tracks and burned-in subtitles through real exports, on generated media: an MKV with
//! two sound tracks, an ASS track (and a font attachment), an SRT track, a PGS track made here
//! byte by byte, and a VobSub track converted from it. Every subtitle is a white bar from
//! 22.0 s to 23.0 s over black, so a clip from 21 s must show it from 1.0 s to 2.0 s.
//! Skipped (with a note) when ffmpeg is missing.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Once, mpsc};

use hasami_core::encode::ClipJob;
use hasami_core::jobs::{self, ExportSpec, JobEvent, Output, Tools};
use hasami_core::probe::{self, MediaInfo};
use hasami_core::project::{Crop, Filters};
use hasami_core::targets::{self, Target};
use hasami_core::tools::which;
use hasami_core::tracks::{self, SubAsk, SubKind, SubPick, TrackAsk};

fn root() -> PathBuf {
    std::env::temp_dir().join(format!("hasami-subs-it-{}", std::process::id()))
}

fn ff(args: &[&str]) {
    let st = Command::new("ffmpeg").args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"]).args(args).current_dir(root()).stdin(Stdio::null()).status().unwrap();
    assert!(st.success(), "ffmpeg {args:?}");
}

const ASS: &str = "[Script Info]
ScriptType: v4.00+
PlayResX: 640
PlayResY: 360

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: Default,DejaVu Sans,28,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,0,0,2,10,10,10,1

[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Dialogue: 0,0:00:22.00,0:00:23.00,Default,,0,0,0,,{\\an7\\pos(0,260)\\p1}m 0 0 l 640 0 640 100 0 100
";

/// A text line big enough to light the bottom of the picture.
const SRT: &str = "1\n00:00:22,000 --> 00:00:23,000\n\u{2588}\u{2588}\u{2588}\u{2588}\u{2588}\u{2588}\u{2588}\u{2588}\u{2588}\u{2588}\n";

/// A PGS stream (`.sup`): a white bar 640×100 at the bottom of a 640×360 canvas, shown from 22 s
/// to 23 s. Segments: presentation, window, palette, object (run-length coded), end.
fn pgs() -> Vec<u8> {
    fn seg(t: f64, kind: u8, data: &[u8]) -> Vec<u8> {
        let mut v = b"PG".to_vec();
        v.extend(((t * 90000.0) as u32).to_be_bytes());
        v.extend(0u32.to_be_bytes());
        v.push(kind);
        v.extend((data.len() as u16).to_be_bytes());
        v.extend(data);
        v
    }
    let (cw, ch, w, h, x, y) = (640u16, 360u16, 640u16, 100u16, 0u16, 250u16);
    let pcs = |num: u16, state: u8, objects: bool| {
        let mut d = vec![];
        d.extend(cw.to_be_bytes());
        d.extend(ch.to_be_bytes());
        d.push(0x10);
        d.extend(num.to_be_bytes());
        d.extend([state, 0, 0, u8::from(objects)]);
        if objects {
            d.extend(0u16.to_be_bytes());
            d.extend([0, 0]);
            d.extend(x.to_be_bytes());
            d.extend(y.to_be_bytes());
        }
        d
    };
    let mut wds = vec![1, 0];
    for v in [x, y, w, h] {
        wds.extend(v.to_be_bytes());
    }
    let pds = vec![0, 0, 1, 235, 128, 128, 255];
    let mut rle = vec![];
    for _ in 0..h {
        rle.extend([0, 0xC0 | (w >> 8) as u8, (w & 0xFF) as u8, 1, 0, 0]);
    }
    let mut ods = vec![0, 0, 0, 0xC0];
    ods.extend(&((rle.len() + 4) as u32).to_be_bytes()[1..]);
    ods.extend(w.to_be_bytes());
    ods.extend(h.to_be_bytes());
    ods.extend(&rle);
    let mut out = vec![];
    out.extend(seg(22.0, 0x16, &pcs(0, 0x80, true)));
    out.extend(seg(22.0, 0x17, &wds));
    out.extend(seg(22.0, 0x14, &pds));
    out.extend(seg(22.0, 0x15, &ods));
    out.extend(seg(22.0, 0x80, &[]));
    out.extend(seg(23.0, 0x16, &pcs(1, 0, false)));
    out.extend(seg(23.0, 0x17, &wds));
    out.extend(seg(23.0, 0x80, &[]));
    out
}

fn font() -> Option<PathBuf> {
    let out = Command::new("fc-match").args(["-f", "%{file}", "DejaVu Sans"]).output().ok()?;
    let p = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    p.is_file().then_some(p)
}

fn setup() -> Option<Tools> {
    let (Some(ffmpeg), Some(ffprobe)) = (which("ffmpeg"), which("ffprobe")) else {
        eprintln!("note: ffmpeg/ffprobe not found, skipping the subtitle tests");
        return None;
    };
    static MEDIA: Once = Once::new();
    MEDIA.call_once(|| {
        std::fs::create_dir_all(root().join("cache")).unwrap();
        // SAFETY: runs once, before any job reads the environment.
        unsafe { std::env::set_var("XDG_CACHE_HOME", root().join("cache")) };
        std::fs::write(root().join("s.ass"), ASS).unwrap();
        std::fs::write(root().join("s.srt"), SRT).unwrap();
        std::fs::write(root().join("s.sup"), pgs()).unwrap();
        // Black picture; sound 0 silent, sound 1 a tone.
        let mut a: Vec<String> = [
            "-f", "lavfi", "-i", "color=c=black:s=640x360:r=30:d=26", "-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo", "-f", "lavfi", "-i", "sine=f=440:r=48000:d=26",
            "-i", "s.ass", "-i", "s.srt", "-copyts", "-i", "s.sup",
            "-map", "0", "-map", "1", "-map", "2", "-map", "3", "-map", "4", "-map", "5", "-t", "26",
            "-c:v", "libx264", "-preset", "ultrafast", "-c:a", "aac", "-c:s", "copy",
            "-metadata:s:a:0", "language=jpn", "-metadata:s:a:1", "language=eng",
            "-metadata:s:s:0", "language=eng", "-metadata:s:s:0", "title=Signs & Songs", "-disposition:s:0", "forced",
            "-metadata:s:s:1", "language=ita", "-metadata:s:s:2", "language=eng",
        ].map(String::from).to_vec();
        if let Some(f) = font() {
            a.extend(["-attach".into(), f.to_string_lossy().into_owned(), "-metadata:s:t".into(), "mimetype=application/x-truetype-font".into()]);
        }
        a.push("ep 01.mkv".into());
        ff(&a.iter().map(String::as_str).collect::<Vec<_>>());
        // VobSub: the PGS pictures as DVD subtitles.
        ff(&["-f", "lavfi", "-i", "color=c=black:s=640x360:r=30:d=26", "-copyts", "-i", "s.sup", "-map", "0", "-map", "1", "-t", "26", "-c:v", "libx264", "-preset", "ultrafast", "-c:s", "dvdsub", "dvd.mkv"]);
        // An SRT next to a plain file of the same name.
        ff(&["-f", "lavfi", "-i", "color=c=black:s=640x360:r=30:d=26", "-c:v", "libx264", "-preset", "ultrafast", "it's: a, [film].mp4"]);
        std::fs::write(root().join("it's: a, [film].en.srt"), SRT).unwrap();
        // ffmpeg that writes down what it was asked, to count the extractions.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let script = format!("#!/bin/sh\necho \"$*\" >> '{}'\nexec ffmpeg \"$@\"\n", root().join("ffmpeg.log").display());
            std::fs::write(root().join("ffmpeg-logged"), script).unwrap();
            std::fs::set_permissions(root().join("ffmpeg-logged"), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    });
    Some(Tools { ffmpeg, ffprobe, gifski: None })
}

/// Text subtitles need ffmpeg's `subtitles` filter (libass), which Homebrew's ffmpeg lacks.
fn text_subs() -> bool {
    let ok = setup().is_some() && hasami_core::tools::has_filter(&which("ffmpeg").unwrap(), "subtitles");
    if !ok {
        eprintln!("note: no ffmpeg with the subtitles filter (libass), skipping");
    }
    ok
}

fn info(name: &str) -> MediaInfo {
    probe::probe(Path::new("ffprobe"), &root().join(name)).unwrap()
}

fn job(name: &str, start: f64, end: f64, ask: TrackAsk) -> ClipJob {
    let i = info(name);
    let (audio_track, subs) = tracks::resolve(&ask, &i);
    ClipJob {
        source: root().join(name),
        start,
        end,
        speed: 1.0,
        mute: false,
        volume: 1.0,
        src_width: i.width,
        src_height: i.height,
        src_fps: i.fps,
        src_has_audio: i.has_audio,
        filters: Filters::default(),
        upscale: false,
        label: String::new(),
        audio_track,
        subs,
        hdr: i.hdr.clone(),
        soundtrack: None,
    }
}

fn ask(subs: SubAsk) -> TrackAsk {
    TrackAsk { subs, ..Default::default() }
}

fn target(id: &str) -> Target {
    targets::find(&targets::builtin(), id).unwrap().clone()
}

fn export(id: &str, t: Target, clips: Vec<ClipJob>) -> Output {
    export_with(setup().unwrap(), id, t, clips).0
}

/// The output, and the steps the job named.
fn export_with(tools: Tools, id: &str, t: Target, clips: Vec<ClipJob>) -> (Output, Vec<String>) {
    let dir = root().join("out").join(id);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (tx, rx) = mpsc::channel();
    let h = jobs::run_export(
        ExportSpec { clips, sequence: false, joins: Default::default(), target: t, out_dir: dir, base_name: "Subs".into(), names: vec![], threads: 0, grid: None, name_by_time: false, replace: vec![], soundtrack: None },
        tools,
        move |e| {
            let _ = tx.send(e);
        },
    );
    let events: Vec<JobEvent> = rx.iter().collect();
    h.join();
    match events.iter().find(|e| matches!(e, JobEvent::Done(_) | JobEvent::Failed { .. } | JobEvent::Cancelled)) {
        Some(JobEvent::Done(o)) => (o[0].clone(), events.iter().filter_map(|e| if let JobEvent::Step(s) = e { Some(s.clone()) } else { None }).collect()),
        other => panic!("{id}: {other:?}"),
    }
}

/// Tools whose ffmpeg logs its arguments.
#[cfg(unix)]
fn logged() -> Tools {
    Tools { ffmpeg: root().join("ffmpeg-logged"), ..setup().unwrap() }
}

/// The logged runs that name `file` and hold `what`.
#[cfg(unix)]
fn runs(file: &str, what: &str) -> usize {
    std::fs::read_to_string(root().join("ffmpeg.log")).unwrap_or_default().lines().filter(|l| l.contains(file) && l.contains(what)).count()
}

/// Every frame of `source` from 21 s for 3 s with the burn `b`, as the export's graph draws it.
fn frames(source: &Path, b: &tracks::SubBurn, work: &Path) -> String {
    let graph = format!("[0:v:0]setpts=PTS-STARTPTS+21/TB,{},setpts=PTS-STARTPTS[v]", tracks::subtitles_filter(b, source, work));
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-ss", "21", "-t", "3", "-i"])
        .arg(source)
        .args(["-filter_complex", &graph, "-map", "[v]", "-f", "framemd5", "-"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The copied-out track draws exactly what the video's own track drew, for ASS (with its
/// fonts) and SubRip.
#[test]
fn the_cached_track_draws_the_same_frames() {
    if !text_subs() {
        return;
    }
    let ffmpeg = setup().unwrap().ffmpeg;
    for nth in [0, 1] {
        let work = root().join(format!("same-{nth}"));
        std::fs::create_dir_all(&work).unwrap();
        let mut clips = vec![job("ep 01.mkv", 21.0, 24.0, ask(SubAsk::Index(nth)))];
        let old = clips[0].subs.clone().unwrap();
        assert!(hasami_core::subcache::prepare(&ffmpeg, &mut clips, &work, &|| false, &|| {}));
        let new = clips[0].subs.clone().unwrap();
        let file = new.file.clone().unwrap();
        assert!(new.stream.is_none() && file.starts_with(&work) && file.metadata().unwrap().len() < 10_000, "{new:?}");
        let f = tracks::subtitles_filter(&new, &clips[0].source, &work);
        assert!(f.contains(&format!("subs0.{}", if nth == 0 { "ass" } else { "srt" })) && !f.contains(":si=") && !f.contains("ep 01"), "{f}");
        // The old way still reads the fonts from the same folder.
        assert_eq!(frames(&clips[0].source, &old, &work), frames(&clips[0].source, &new, &work), "track {nth}");
    }
    // The cache holds it, counts it and Clear cache empties it.
    let store = hasami_core::cache::Store::at(hasami_core::paths::cache_dir(), u64::MAX);
    assert!(std::fs::read_dir(store.folder("subs")).unwrap().count() > 0 && store.size() > 0);
}

/// Exports of one video read its track (and dump its fonts) once, also two at the same time.
#[cfg(unix)]
#[test]
fn a_track_is_read_once() {
    if !text_subs() {
        return;
    }
    std::fs::copy(root().join("ep 01.mkv"), root().join("once.mkv")).unwrap();
    let clip = || job("once.mkv", 21.0, 24.0, ask(SubAsk::Index(0)));
    let both: Vec<_> = ["once-a", "once-b"].map(|id| std::thread::spawn(move || export_with(logged(), id, target("mp4-best"), vec![job("once.mkv", 21.0, 24.0, ask(SubAsk::Index(0)))]))).into_iter().map(|t| t.join().unwrap()).collect();
    assert!(both.iter().any(|(_, steps)| steps.iter().any(|s| s == "Reading subtitles…")), "{both:?}");
    assert_eq!(runs("once.mkv", "-map 0:s:0"), 1);
    let dumps = runs("once.mkv", "-dump_attachment");
    let (o, steps) = export_with(logged(), "once-c", target("mp4-best"), vec![clip()]);
    check_timing("once-c", &o.path, BOTTOM);
    assert!(!steps.iter().any(|s| s == "Reading subtitles…"), "{steps:?}");
    assert_eq!(runs("once.mkv", "-map 0:s:0"), 1);
    assert_eq!(runs("once.mkv", "-dump_attachment"), dumps, "the fonts are cached too");
    // The filter never reads the video's track.
    assert_eq!(runs("once.mkv", ":si="), 0);
    // A changed file is read again.
    std::fs::File::options().append(true).open(root().join("once.mkv")).unwrap().set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(60)).unwrap();
    export_with(logged(), "once-d", target("mp4-best"), vec![clip()]);
    assert_eq!(runs("once.mkv", "-map 0:s:0"), 2);
}

/// Started in the background: the file is there before any export asks.
#[cfg(unix)]
#[test]
fn prefetch_reads_ahead() {
    if !text_subs() {
        return;
    }
    std::fs::copy(root().join("ep 01.mkv"), root().join("ahead.mkv")).unwrap();
    let c = job("ahead.mkv", 21.0, 24.0, ask(SubAsk::Index(0)));
    hasami_core::subcache::prefetch(&logged().ffmpeg, &c.source, c.subs.as_ref().unwrap());
    let began = std::time::Instant::now();
    while runs("ahead.mkv", "-map 0:s:0") == 0 {
        assert!(began.elapsed().as_secs() < 30, "nothing was read");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    export_with(logged(), "ahead", target("mp4-best"), vec![c]);
    assert_eq!(runs("ahead.mkv", "-map 0:s:0"), 1);
}

/// A file whose timestamps don't start at 0: the lines are counted from its start, like `-ss`.
#[test]
fn timestamps_that_do_not_start_at_zero() {
    if !text_subs() {
        return;
    }
    ff(&["-f", "lavfi", "-i", "color=c=black:s=640x360:r=30:d=26", "-i", "s.ass", "-map", "0", "-map", "1", "-t", "26", "-c:v", "libx264", "-preset", "ultrafast", "-c:s", "copy", "-output_ts_offset", "100", "late.mkv"]);
    let o = export("late", target("mp4-best"), vec![job("late.mkv", 21.0, 24.0, ask(SubAsk::Index(0)))]);
    check_timing("late", &o.path, BOTTOM);
}

/// MP4's text subtitles are kept as ASS; a track with no line at all draws nothing.
#[test]
fn mp4_text_and_an_empty_track() {
    if !text_subs() {
        return;
    }
    ff(&["-f", "lavfi", "-i", "color=c=black:s=640x360:r=30:d=26", "-i", "s.srt", "-map", "0", "-map", "1", "-t", "26", "-c:v", "libx264", "-preset", "ultrafast", "-c:s", "mov_text", "text.mp4"]);
    let c = job("text.mp4", 21.0, 24.0, ask(SubAsk::Index(0)));
    assert_eq!(c.subs.as_ref().unwrap().codec, "mov_text");
    let o = export("mov-text", target("mp4-best"), vec![c]);
    check_timing_at("mov-text", &o.path, BOTTOM, 4);
    // Every line is after the cut: the track is empty.
    ff(&["-f", "lavfi", "-i", "color=c=black:s=640x360:r=30:d=3", "-i", "s.srt", "-map", "0", "-map", "1", "-t", "3", "-c:v", "libx264", "-preset", "ultrafast", "-c:s", "srt", "bare.mkv"]);
    let c = job("bare.mkv", 0.0, 2.0, ask(SubAsk::Index(0)));
    assert!(c.subs.is_some());
    let o = export("bare", target("mp4-best"), vec![c]);
    assert!(light(&o.path, 1.0, BOTTOM) < 2);
}

/// The mean brightness (0–255) of a band of the picture at `t` seconds: `band` is (top, height)
/// as fractions of the height.
fn light(file: &Path, t: f64, band: (f64, f64)) -> u8 {
    let vf = format!("crop=iw:ih*{}:0:ih*{},scale=1:1:flags=area,format=gray", band.1, band.0);
    let out = Command::new("ffmpeg").args(["-v", "error", "-ss", &t.to_string()]).arg("-i").arg(file).args(["-frames:v", "1", "-vf", &vf, "-f", "rawvideo", "-"]).output().unwrap();
    out.stdout.first().copied().unwrap_or(0)
}

const BOTTOM: (f64, f64) = (0.72, 0.25);

/// Off before 1.0 s and after 2.0 s of a clip from 21 s, on between.
fn check_timing(id: &str, out: &Path, band: (f64, f64)) {
    check_timing_at(id, out, band, 60);
}

/// As [`check_timing`], for a line of text (a thinner light than a bar).
fn check_timing_at(id: &str, out: &Path, band: (f64, f64), on_above: u8) {
    for (t, on) in [(0.5, false), (0.9, false), (1.1, true), (1.5, true), (1.9, true), (2.5, false)] {
        let l = light(out, t, band);
        assert_eq!(l > on_above, on, "{id}: at {t} s the band is {l}");
    }
}

#[test]
fn ass_track_with_fonts_keeps_the_source_clock() {
    if !text_subs() {
        return;
    }
    let c = job("ep 01.mkv", 21.0, 24.0, ask(SubAsk::Index(0)));
    let b = c.subs.as_ref().unwrap();
    assert_eq!(b.kind, SubKind::Ass);
    assert_eq!(!b.fonts.is_empty(), font().is_some());
    let o = export("ass", target("mp4-best"), vec![c]);
    check_timing("ass", &o.path, BOTTOM);
}

#[test]
fn forced_track_is_proposed() {
    if setup().is_none() {
        return;
    }
    let i = info("ep 01.mkv");
    assert_eq!(i.sub_tracks.len(), 3);
    assert_eq!(i.audio_tracks.len(), 2);
    let (pick, why) = tracks::pick_subs(&i.sub_tracks, &i.sidecars, None, None);
    assert_eq!((pick, why), (SubPick::Track(0), tracks::SubWhy::Forced));
}

#[test]
fn srt_sidecar_with_odd_name() {
    if !text_subs() {
        return;
    }
    let i = info("it's: a, [film].mp4");
    assert_eq!(i.sidecars.len(), 1, "{:?}", i.sidecars);
    let side = i.sidecars[0].clone();
    let c = job("it's: a, [film].mp4", 21.0, 24.0, ask(SubAsk::Pick(SubPick::File(side))));
    assert_eq!(c.subs.as_ref().unwrap().kind, SubKind::Text);
    let o = export("srt", target("mp4-best"), vec![c]);
    check_timing_at("srt", &o.path, BOTTOM, 4);
}

#[test]
fn srt_track_on_top() {
    if !text_subs() {
        return;
    }
    let mut a = ask(SubAsk::Lang("it".into()));
    a.style.top = true;
    let c = job("ep 01.mkv", 21.0, 24.0, a);
    assert_eq!(c.subs.as_ref().unwrap().stream, Some(1));
    let o = export("srt-top", target("mp4-best"), vec![c]);
    check_timing_at("srt-top", &o.path, (0.0, 0.25), 4);
    assert!(light(&o.path, 1.5, BOTTOM) < 2);
}

#[test]
fn pgs_track_overlays_in_time() {
    if setup().is_none() {
        return;
    }
    let c = job("ep 01.mkv", 21.0, 24.0, ask(SubAsk::Index(2)));
    assert_eq!(c.subs.as_ref().unwrap().kind, SubKind::Image);
    let o = export("pgs", target("mp4-best"), vec![c]);
    check_timing("pgs", &o.path, BOTTOM);
}

/// The bottom quarter cropped away (black bars): the picture subtitles are fitted inside the
/// cropped picture, not cut off.
#[test]
fn pgs_stays_inside_a_crop() {
    if setup().is_none() {
        return;
    }
    let mut c = job("ep 01.mkv", 21.0, 24.0, ask(SubAsk::Index(2)));
    c.filters.crop = Some(Crop { x: 0.0, y: 0.0, w: 1.0, h: 0.7 });
    let o = export("pgs-crop", target("mp4-best"), vec![c]);
    check_timing("pgs-crop", &o.path, (0.8, 0.2));
}

#[test]
fn vobsub_track_overlays() {
    if setup().is_none() {
        return;
    }
    let c = job("dvd.mkv", 21.0, 24.0, ask(SubAsk::Index(0)));
    assert_eq!(c.subs.as_ref().unwrap().kind, SubKind::Image);
    let o = export("vobsub", target("mp4-best"), vec![c]);
    // The converted stream has no clear event: only the start is checked.
    assert!(light(&o.path, 0.5, BOTTOM) < 20);
    assert!(light(&o.path, 1.5, BOTTOM) > 60);
}

/// A tight size limit: two passes over the mezzanine, which must carry the subtitles, and at
/// half speed the lines stay on the source's clock (22–23 s of source = 2–4 s of output).
#[test]
fn mezzanine_and_speed_keep_the_subtitles() {
    if !text_subs() {
        return;
    }
    let mut t = target("discord-free");
    t.max_bytes = 120_000;
    let mut c = job("ep 01.mkv", 21.0, 24.0, ask(SubAsk::Index(0)));
    c.speed = 0.5;
    let o = export("mezz", t, vec![c]);
    assert!(o.bytes <= 120_000);
    for (at, on) in [(1.5, false), (2.5, true), (3.5, true), (4.5, false)] {
        assert_eq!(light(&o.path, at, BOTTOM) > 60, on, "at {at}");
    }
}

/// The second sound track (the tone) is the one exported.
#[test]
fn second_sound_track() {
    if setup().is_none() {
        return;
    }
    let level = |c: ClipJob, id: &str| {
        let o = export(id, target("mp4-best"), vec![c]);
        let out = Command::new("ffmpeg").args(["-v", "info", "-i"]).arg(&o.path).args(["-af", "volumedetect", "-vn", "-f", "null", "-"]).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        err.lines().find_map(|l| l.split("max_volume:").nth(1)).and_then(|v| v.trim().trim_end_matches(" dB").parse::<f64>().ok()).unwrap_or(-91.0)
    };
    let first = level(job("ep 01.mkv", 1.0, 3.0, ask(SubAsk::Off)), "audio0");
    let a = TrackAsk { audio: Some(1), subs: SubAsk::Off, ..Default::default() };
    let second = level(job("ep 01.mkv", 1.0, 3.0, a), "audio1");
    assert!(first < -60.0 && second > -30.0, "{first} {second}");
}
