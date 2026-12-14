//! Stream copy: when a whole file already is what the target asks for (its codecs, 8-bit 4:2:0,
//! size, length, frame rate and byte limit), the export copies its streams into the target's
//! container instead of encoding it again: no quality lost, done in a moment.

use std::path::Path;
use std::process::{Command, Stdio};

use crate::encode::{self, ClipJob};
use crate::project::Resolution;
use crate::targets::{Encoder, Target};

/// What ffprobe says about a file's streams, as far as copying needs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Streams {
    pub vcodec: String,
    pub pix_fmt: String,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    /// None when the file has no sound.
    pub acodec: Option<String>,
    pub audio_channels: u32,
    pub duration: f64,
    pub bytes: u64,
}

fn parse_rate(r: &str) -> f64 {
    match r.split_once('/') {
        Some((a, b)) => {
            let (a, b) = (a.parse::<f64>().unwrap_or(0.0), b.parse::<f64>().unwrap_or(0.0));
            if b > 0.0 { a / b } else { 0.0 }
        }
        None => r.parse().unwrap_or(0.0),
    }
}

/// Reads ffprobe's JSON (`-show_streams -show_format`).
pub fn parse(json: &str) -> Option<Streams> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let streams = v.get("streams")?.as_array()?;
    let video = streams.iter().find(|s| s["codec_type"] == "video" && s["disposition"]["attached_pic"].as_i64().unwrap_or(0) == 0)?;
    let audio = streams.iter().find(|s| s["codec_type"] == "audio");
    let num = |x: &serde_json::Value| x.as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| x.as_f64());
    // A turned phone video would need its rotation carried over: not worth the risk.
    let rotated = video["side_data_list"].as_array().is_some_and(|l| l.iter().any(|d| d["rotation"].as_f64().is_some_and(|r| r != 0.0)))
        || video["tags"]["rotate"].as_str().is_some_and(|r| r != "0");
    if rotated {
        return None;
    }
    Some(Streams {
        vcodec: video["codec_name"].as_str()?.to_string(),
        pix_fmt: video["pix_fmt"].as_str().unwrap_or("").to_string(),
        width: video["width"].as_u64()? as u32,
        height: video["height"].as_u64()? as u32,
        fps: Some(parse_rate(video["avg_frame_rate"].as_str().unwrap_or("0/0")))
            .filter(|f| *f > 0.0)
            .unwrap_or_else(|| parse_rate(video["r_frame_rate"].as_str().unwrap_or("0/0"))),
        acodec: audio.and_then(|a| a["codec_name"].as_str()).map(str::to_string),
        audio_channels: audio.and_then(|a| a["channels"].as_u64()).unwrap_or(0) as u32,
        duration: num(&v["format"]["duration"]).unwrap_or(0.0),
        bytes: num(&v["format"]["size"]).unwrap_or(0.0) as u64,
    })
}

pub fn probe(ffprobe: &Path, file: &Path) -> Option<Streams> {
    let out = Command::new(ffprobe)
        .args(["-v", "error", "-of", "json", "-show_streams", "-show_format"])
        .arg(file)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse(&String::from_utf8_lossy(&out.stdout))
}

/// The ffprobe codec name the target's encoder writes.
fn codec_name(e: Encoder) -> &'static str {
    match e {
        Encoder::X264 | Encoder::H264Nvenc | Encoder::H264Vt => "h264",
        Encoder::X265 | Encoder::HevcNvenc | Encoder::HevcVt => "hevc",
        Encoder::Vp9 | Encoder::Vp910 => "vp9",
        Encoder::Apng => "apng",
        Encoder::Copy => "",
        Encoder::Vp8 => "vp8",
        Encoder::SvtAv1 | Encoder::AomAv1 | Encoder::Av1Nvenc => "av1",
        Encoder::Gif => "gif",
    }
}

/// The ffprobe name of the target's sound codec.
fn audio_name(t: &Target) -> &'static str {
    match t.audio_codec().0 {
        "aac" => "aac",
        "libvorbis" => "vorbis",
        "libopus" => "opus",
        _ => "",
    }
}

/// True when `clips` (one clip of a whole file whose streams are `s`) can be copied as it is
/// for `t`: same codecs, 8-bit 4:2:0, within every limit of the target, nothing to filter.
pub fn copy_ok(t: &Target, clips: &[ClipJob], s: &Streams) -> bool {
    let [c] = clips else { return false };
    let whole = c.start <= 0.05 && (s.duration - c.end).abs() <= 0.1 && s.duration > 0.0;
    let plain = encode::video_filters(c).is_empty()
        && encode::audio_filters(c).is_empty()
        && matches!(c.filters.size, None | Some(Resolution::Auto) | Some(Resolution::Source))
        && !c.mute
        && c.subs.is_none()
        && c.soundtrack.is_none()
        && c.hdr.is_none()
        && c.audio_track == 0;
    let sound = match (&s.acodec, crate::targets::audio_kbps_for(t, c.src_has_audio)) {
        // The target wants sound and the file has the right kind (mono targets take stereo
        // only when they don't say mono).
        (Some(a), k) if k > 0 => a == audio_name(t) && s.audio_channels <= t.audio_channels.max(1),
        // Sound forbidden: a silent file only.
        (Some(_), _) => false,
        (None, _) => !matches!(t.audio, crate::targets::AudioRule::Required),
    };
    t.max_bytes > 0
        && !t.archive
        && !t.encoder.is_image()
        && !matches!(t.encoder, Encoder::Copy | Encoder::Vp910)
        && whole
        && plain
        && sound
        && s.vcodec == codec_name(t.encoder)
        && s.pix_fmt == "yuv420p"
        && s.bytes > 0
        && s.bytes <= t.max_bytes
        && (t.max_dim == 0 || s.width.max(s.height) <= t.max_dim)
        && (t.max_fps <= 0.0 || s.fps <= t.max_fps + 0.01)
        && (t.max_duration <= 0.0 || s.duration <= t.max_duration + 0.01)
}

/// ffmpeg argv that copies the first picture and sound streams of `src` into `out` in the
/// target's container (no metadata, `faststart` and the `hvc1` tag for MP4).
pub fn copy_args(t: &Target, src: &Path, with_audio: bool, out: &Path) -> Vec<String> {
    let mut a: Vec<String> = ["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-nostats", "-progress", "pipe:1", "-i"].map(String::from).to_vec();
    a.push(src.to_string_lossy().into_owned());
    a.extend(["-map", "0:v:0"].map(String::from));
    if with_audio {
        a.extend(["-map", "0:a:0"].map(String::from));
    }
    a.extend(["-c", "copy", "-map_metadata", "-1", "-map_chapters", "-1", "-sn", "-dn"].map(String::from));
    if t.container == "mp4" {
        if codec_name(t.encoder) == "hevc" {
            a.extend(["-tag:v", "hvc1"].map(String::from));
        }
        a.extend(["-movflags", "+faststart"].map(String::from));
    }
    a.extend(["-f".to_string(), t.container.clone(), out.to_string_lossy().into_owned()]);
    a
}

/// ffmpeg argv for a lossless cut: the clip's picture, its sound track and (MKV) its subtitle
/// tracks copied from the keyframe at or before `start` for `len` seconds.
pub fn cut_args(t: &Target, c: &ClipJob, out: &Path) -> Vec<String> {
    let mut a: Vec<String> = ["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-nostats", "-progress", "pipe:1"].map(String::from).to_vec();
    a.extend(["-ss".into(), format!("{:.6}", c.start.max(0.0)), "-t".into(), format!("{:.6}", c.src_len()), "-i".into(), c.source.to_string_lossy().into_owned()]);
    a.extend(["-map", "0:v:0"].map(String::from));
    if c.has_audio() {
        a.extend(["-map".to_string(), format!("0:a:{}?", c.audio_track)]);
    }
    if t.container == "mkv" {
        // Subtitles and fonts go along in MKV.
        a.extend(["-map", "0:s?", "-map", "0:t?"].map(String::from));
    }
    a.extend(["-c", "copy", "-avoid_negative_ts", "make_zero", "-map_chapters", "-1"].map(String::from));
    if t.container == "mp4" {
        a.extend(["-movflags", "+faststart"].map(String::from));
    }
    let fmt = if t.container == "mkv" { "matroska" } else { t.container.as_str() };
    a.extend(["-f".to_string(), fmt.to_string(), out.to_string_lossy().into_owned()]);
    a
}

/// Why a clip can't be cut losslessly, when it can't.
pub fn cut_refusal(clips: &[ClipJob], sequence: bool, grid: bool) -> Option<String> {
    if sequence || grid {
        return Some("A lossless cut makes one file per clip: pick Separate files, or another target to join them".into());
    }
    let c = clips.iter().find(|c| !encode::video_filters(c).is_empty() || c.subs.is_some() || (c.volume - 1.0).abs() > 1e-6 || c.mute || c.soundtrack.is_some())?;
    let what = if c.subs.is_some() {
        "burn subtitles"
    } else if c.soundtrack.is_some() {
        "add a soundtrack"
    } else {
        "crop, turn, change speed, fade or change the sound"
    };
    Some(format!("A lossless cut copies the streams and can't {what}: pick another target for this clip"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Filters;
    use crate::targets::{builtin, find};
    use std::path::PathBuf;

    const PROBE: &str = r#"{"streams":[
        {"codec_type":"video","codec_name":"h264","pix_fmt":"yuv420p","width":1920,"height":1080,"avg_frame_rate":"30/1","r_frame_rate":"30/1","disposition":{"attached_pic":0}},
        {"codec_type":"audio","codec_name":"aac","channels":2}],
        "format":{"duration":"10.000000","size":"7500000"}}"#;

    fn whole() -> ClipJob {
        ClipJob {
            source: PathBuf::from("/media/in.mp4"),
            start: 0.0,
            end: 10.0,
            speed: 1.0,
            mute: false,
            volume: 1.0,
            src_width: 1920,
            src_height: 1080,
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

    #[test]
    fn parses_ffprobe() {
        let s = parse(PROBE).unwrap();
        assert_eq!((s.vcodec.as_str(), s.pix_fmt.as_str(), s.width, s.height), ("h264", "yuv420p", 1920, 1080));
        assert_eq!((s.acodec.as_deref(), s.audio_channels, s.bytes), (Some("aac"), 2, 7_500_000));
        assert!((s.fps - 30.0).abs() < 1e-9 && (s.duration - 10.0).abs() < 1e-9);
        // A turned phone video is never copied.
        let turned = PROBE.replace(r#""disposition""#, r#""side_data_list":[{"rotation":-90}],"disposition""#);
        assert_eq!(parse(&turned), None);
    }

    #[test]
    fn copies_only_what_already_fits() {
        let d = find(&builtin(), "discord-free").unwrap().clone();
        let s = parse(PROBE).unwrap();
        assert!(copy_ok(&d, &[whole()], &s));
        // Part of the file, a filter, muted, another size: encode.
        assert!(!copy_ok(&d, &[ClipJob { start: 1.0, ..whole() }], &s));
        assert!(!copy_ok(&d, &[ClipJob { end: 8.0, ..whole() }], &s));
        let mut f = whole();
        f.filters.hflip = true;
        assert!(!copy_ok(&d, &[f], &s));
        assert!(!copy_ok(&d, &[ClipJob { mute: true, ..whole() }], &s));
        let mut f = whole();
        f.filters.size = Some(Resolution::Short(720));
        assert!(!copy_ok(&d, &[f], &s));
        assert!(!copy_ok(&d, &[whole(), whole()], &s));
        // Too big, 10-bit, another codec, another format of the target, over a limit.
        assert!(!copy_ok(&d, &[whole()], &Streams { bytes: 10_000_001, ..s.clone() }));
        assert!(!copy_ok(&d, &[whole()], &Streams { pix_fmt: "yuv420p10le".into(), ..s.clone() }));
        assert!(!copy_ok(&d, &[whole()], &Streams { vcodec: "hevc".into(), ..s.clone() }));
        assert!(!copy_ok(&d, &[whole()], &Streams { acodec: Some("opus".into()), ..s.clone() }));
        assert!(!copy_ok(&d.with_format_text(Some("x265")), &[whole()], &s));
        assert!(!copy_ok(&d, &[whole()], &Streams { width: 3840, height: 2160, ..s.clone() }));
        assert!(!copy_ok(&d, &[whole()], &Streams { fps: 120.0, ..s.clone() }));
        // No limit: the user asked for an encode at a quality.
        let best = find(&builtin(), "mp4-best").unwrap().clone();
        assert!(!copy_ok(&best, &[whole()], &s));
        // 4chan /gif/ as WebM: VP9 + Opus, mono at most.
        let g = find(&builtin(), "4chan-gif").unwrap().clone();
        let webm = Streams { vcodec: "vp9".into(), acodec: Some("opus".into()), audio_channels: 1, bytes: 3_000_000, ..s.clone() };
        assert!(copy_ok(&g, &[whole()], &webm));
        assert!(!copy_ok(&g, &[whole()], &Streams { audio_channels: 2, ..webm.clone() }));
        let silent = Streams { acodec: None, audio_channels: 0, ..webm };
        assert!(copy_ok(&g, &[ClipJob { src_has_audio: false, ..whole() }], &silent));
    }

    #[test]
    fn copy_argv() {
        let d = find(&builtin(), "discord-free").unwrap().clone();
        let a = copy_args(&d, Path::new("/media/in.mp4"), true, Path::new("/out/x.part"));
        let j = a.join(" ");
        assert!(j.contains("-i /media/in.mp4 -map 0:v:0 -map 0:a:0 -c copy"), "{j}");
        assert!(j.ends_with("-movflags +faststart -f mp4 /out/x.part"), "{j}");
        let h = copy_args(&d.with_format_text(Some("x265")), Path::new("/media/in.mp4"), false, Path::new("/out/x.part"));
        assert!(h.join(" ").contains("-tag:v hvc1") && !h.iter().any(|x| x == "0:a:0"));
    }
}
