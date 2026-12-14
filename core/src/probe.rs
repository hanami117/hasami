//! `ffprobe` JSON → [`MediaInfo`]. Blocking: call off the UI thread.

use std::path::Path;
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

/// What Hasami needs to know about a media file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MediaInfo {
    /// Seconds.
    pub duration: f64,
    /// Display size (after rotation and sample aspect).
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub vcodec: String,
    pub acodec: String,
    pub has_video: bool,
    pub has_audio: bool,
    pub channels: u32,
    pub sample_rate: u32,
    pub size_bytes: u64,
    /// Overall bit rate, bits per second (0 when unknown).
    pub bitrate: u64,
    /// How far the stored picture must turn clockwise to stand up: 0, 90, 180 or 270 (phone
    /// videos). `width` and `height` are already the turned size.
    pub rotation: u32,
    /// Every sound stream (the fields above describe the first).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub audio_tracks: Vec<crate::tracks::Track>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sub_tracks: Vec<crate::tracks::Track>,
    /// Fonts attached to the file (MKV), for ASS subtitles.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fonts: Vec<crate::tracks::Attachment>,
    /// Subtitle files next to the file with its name (`Show 03.ass`), found when probed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sidecars: Vec<std::path::PathBuf>,
    /// HDR video (PQ or HLG): how it is coded, for tone mapping or keeping it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hdr: Option<Hdr>,
}

/// An HDR picture: PQ (HDR10, Dolby Vision's base layer) or HLG.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Hdr {
    /// `smpte2084` (PQ) or `arib-std-b67` (HLG).
    pub transfer: String,
    /// Usually `bt2020`.
    pub primaries: String,
    /// Usually `bt2020nc`.
    pub matrix: String,
    pub dolby_vision: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mastering: Option<Mastering>,
    /// MaxCLL and MaxFALL, nits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub light: Option<(u32, u32)>,
}

/// SMPTE ST 2086 mastering display: CIE xy of red, green, blue and the white point, and the
/// luminance range in nits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Mastering {
    pub r: (f64, f64),
    pub g: (f64, f64),
    pub b: (f64, f64),
    pub wp: (f64, f64),
    pub max_lum: f64,
    pub min_lum: f64,
}

/// The HDR family alone, for analysis (tone mapping before scene detection, thumbnails).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HdrKind {
    /// HDR10, HDR10+, the base layer of Dolby Vision 7/8 (SMPTE ST 2084).
    Pq,
    /// Hybrid log-gamma.
    Hlg,
}

impl Hdr {
    pub fn kind(&self) -> HdrKind {
        if self.is_hlg() { HdrKind::Hlg } else { HdrKind::Pq }
    }

    pub fn is_hlg(&self) -> bool {
        self.transfer == "arib-std-b67"
    }

    /// "HDR10", "HLG", "Dolby Vision".
    pub fn label(&self) -> &'static str {
        if self.dolby_vision {
            "Dolby Vision"
        } else if self.is_hlg() {
            "HLG"
        } else {
            "HDR10"
        }
    }
}

impl Mastering {
    /// x265's `master-display`: G(x,y)B(x,y)R(x,y)WP(x,y)L(max,min) in 0.00002 and 0.0001 units.
    pub fn x265(&self) -> String {
        let c = |p: (f64, f64)| format!("({},{})", (p.0 * 50000.0).round() as u32, (p.1 * 50000.0).round() as u32);
        format!("G{}B{}R{}WP{}L({},{})", c(self.g), c(self.b), c(self.r), c(self.wp), (self.max_lum * 10000.0).round() as u64, (self.min_lum * 10000.0).round() as u64)
    }

    /// SVT-AV1's `mastering-display`: the same in plain numbers.
    pub fn svt(&self) -> String {
        let c = |p: (f64, f64)| format!("({:.4},{:.4})", p.0, p.1);
        format!("G{}B{}R{}WP{}L({},{:.4})", c(self.g), c(self.b), c(self.r), c(self.wp), self.max_lum.round(), self.min_lum)
    }
}

/// Mastering display and light level from a `side_data_list` (stream or frame).
fn hdr_side_data(list: &serde_json::Value, hdr: &mut Hdr) {
    for d in list.as_array().map(Vec::as_slice).unwrap_or(&[]) {
        let kind = d["side_data_type"].as_str().unwrap_or("");
        if kind.starts_with("DOVI") || kind.contains("Dolby Vision") {
            hdr.dolby_vision = true;
        } else if kind == "Mastering display metadata" && d.get("red_x").is_some() {
            let p = |k: &str| ratio(d[k].as_str().unwrap_or(""));
            hdr.mastering = Some(Mastering {
                r: (p("red_x"), p("red_y")),
                g: (p("green_x"), p("green_y")),
                b: (p("blue_x"), p("blue_y")),
                wp: (p("white_point_x"), p("white_point_y")),
                max_lum: p("max_luminance"),
                min_lum: p("min_luminance"),
            });
        } else if kind == "Content light level metadata" {
            hdr.light = Some((num(&d["max_content"]) as u32, num(&d["max_average"]) as u32));
        }
    }
}

/// The HDR facts of a video stream; None for SDR.
fn hdr_of(s: &serde_json::Value) -> Option<Hdr> {
    let mut h = Hdr {
        transfer: s["color_transfer"].as_str().unwrap_or("").to_string(),
        primaries: s["color_primaries"].as_str().unwrap_or("").to_string(),
        matrix: s["color_space"].as_str().unwrap_or("").to_string(),
        ..Default::default()
    };
    hdr_side_data(&s["side_data_list"], &mut h);
    if h.dolby_vision && h.transfer.is_empty() {
        // Dolby Vision without a tagged base layer (profile 5): PQ.
        h.transfer = "smpte2084".into();
    }
    if !matches!(h.transfer.as_str(), "smpte2084" | "arib-std-b67") {
        return None;
    }
    if h.primaries.is_empty() || h.primaries == "unknown" {
        h.primaries = "bt2020".into();
    }
    if h.matrix.is_empty() || h.matrix == "unknown" {
        h.matrix = "bt2020nc".into();
    }
    Some(h)
}

impl MediaInfo {
    /// `1080p`, `4K`, `720p`…
    pub fn res_label(&self) -> String {
        let short = self.width.min(self.height);
        match short {
            0 => String::new(),
            2160.. => "4K".into(),
            s => format!("{s}p"),
        }
    }

    /// `H.264`, `VP9`…
    pub fn vcodec_label(&self) -> String {
        codec_label(&self.vcodec)
    }

    pub fn acodec_label(&self) -> String {
        codec_label(&self.acodec)
    }
}

pub fn codec_label(c: &str) -> String {
    match c {
        "h264" => "H.264".into(),
        "hevc" => "HEVC".into(),
        "vp9" => "VP9".into(),
        "vp8" => "VP8".into(),
        "av1" => "AV1".into(),
        "mpeg4" => "MPEG-4".into(),
        "aac" => "AAC".into(),
        "opus" => "Opus".into(),
        "vorbis" => "Vorbis".into(),
        "mp3" => "MP3".into(),
        "" => String::new(),
        other => other.to_uppercase(),
    }
}

/// `84.2 MB`, `1.2 GB` (decimal, as the platforms count).
pub fn size_label(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1e9 {
        format!("{:.1} GB", b / 1e9)
    } else if b >= 1e8 {
        format!("{:.0} MB", b / 1e6)
    } else if b >= 1e6 {
        format!("{:.1} MB", b / 1e6)
    } else {
        format!("{:.0} kB", b / 1e3)
    }
}

fn ratio(s: &str) -> f64 {
    match s.split_once('/') {
        Some((a, b)) => {
            let (a, b) = (a.parse::<f64>().unwrap_or(0.0), b.parse::<f64>().unwrap_or(0.0));
            if b > 0.0 { a / b } else { 0.0 }
        }
        None => s.parse().unwrap_or(0.0),
    }
}

fn num(v: &serde_json::Value) -> f64 {
    match v {
        serde_json::Value::String(s) => s.parse().unwrap_or(0.0),
        serde_json::Value::Number(n) => n.as_f64().unwrap_or(0.0),
        _ => 0.0,
    }
}

/// Parses `ffprobe -of json -show_format -show_streams` output.
pub fn parse(json: &str) -> Result<MediaInfo, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("ffprobe output: {e}"))?;
    let mut info = MediaInfo::default();
    let fmt = &v["format"];
    info.duration = num(&fmt["duration"]);
    info.size_bytes = num(&fmt["size"]) as u64;
    info.bitrate = num(&fmt["bit_rate"]) as u64;
    for s in v["streams"].as_array().map(Vec::as_slice).unwrap_or(&[]) {
        let kind = s["codec_type"].as_str().unwrap_or("");
        let attached = s["disposition"]["attached_pic"].as_i64().unwrap_or(0) == 1;
        if kind == "video" && !info.has_video && !attached {
            info.has_video = true;
            info.vcodec = s["codec_name"].as_str().unwrap_or("").to_string();
            let (mut w, mut h) = (num(&s["width"]) as u32, num(&s["height"]) as u32);
            if let Some((a, b)) = s["sample_aspect_ratio"].as_str().and_then(|r| r.split_once(':')) {
                let (a, b) = (a.parse::<f64>().unwrap_or(1.0), b.parse::<f64>().unwrap_or(1.0));
                if a > 0.0 && b > 0.0 && (a / b - 1.0).abs() > 0.01 {
                    w = ((w as f64 * a / b).round() as u32) & !1;
                }
            }
            // ffprobe's display matrix `rotation` is counter-clockwise; the old `rotate` tag is
            // clockwise.
            let rot = s["side_data_list"]
                .as_array()
                .and_then(|l| l.iter().find_map(|d| d["rotation"].as_f64()))
                .map(|r| -r)
                .or_else(|| s["tags"]["rotate"].as_str().and_then(|r| r.parse().ok()))
                .unwrap_or(0.0);
            info.rotation = (((rot / 90.0).round() as i64 * 90).rem_euclid(360)) as u32;
            if info.rotation % 180 == 90 {
                std::mem::swap(&mut w, &mut h);
            }
            info.width = w;
            info.height = h;
            info.hdr = hdr_of(s);
            let fps = ratio(s["avg_frame_rate"].as_str().unwrap_or(""));
            info.fps = if fps > 0.0 { fps } else { ratio(s["r_frame_rate"].as_str().unwrap_or("")) };
            if info.duration <= 0.0 {
                info.duration = num(&s["duration"]);
            }
        }
        if kind == "audio" {
            let n = info.audio_tracks.len() as u32;
            info.audio_tracks.push(crate::tracks::track_from_json(s, n));
        } else if kind == "subtitle" {
            let n = info.sub_tracks.len() as u32;
            info.sub_tracks.push(crate::tracks::track_from_json(s, n));
        } else if kind == "attachment"
            && let Some(f) = crate::tracks::font_from_json(s)
        {
            info.fonts.push(f);
        }
        if kind == "audio" && !info.has_audio {
            info.has_audio = true;
            info.acodec = s["codec_name"].as_str().unwrap_or("").to_string();
            info.channels = num(&s["channels"]) as u32;
            info.sample_rate = num(&s["sample_rate"]) as u32;
        }
    }
    if !info.has_video && !info.has_audio {
        return Err("No video or audio in this file.".into());
    }
    Ok(info)
}

/// Runs ffprobe on `path`.
pub fn probe(ffprobe: &Path, path: &Path) -> Result<MediaInfo, String> {
    let out = Command::new(ffprobe)
        .args(["-v", "error", "-of", "json", "-show_format", "-show_streams"])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("ffprobe: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let line = err.lines().last().unwrap_or("unknown error").trim();
        // ffprobe says "PATH: reason": the reason is enough, the card already names the file.
        let reason = line.rsplit_once(": ").map_or(line, |(_, r)| r);
        return Err(format!("Unreadable: {}", reason.to_lowercase()));
    }
    let mut info = parse(&String::from_utf8_lossy(&out.stdout))?;
    if info.size_bytes == 0 {
        info.size_bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    }
    info.sidecars = crate::tracks::sidecars(path);
    // HEVC keeps the mastering display in the stream itself: read the first frame for it.
    if let Some(h) = info.hdr.as_mut().filter(|h| h.mastering.is_none() && !h.is_hlg())
        && let Ok(out) = Command::new(ffprobe)
            .args(["-v", "error", "-select_streams", "v:0", "-read_intervals", "%+#1", "-show_frames", "-show_entries", "frame=side_data_list", "-of", "json"])
            .arg(path)
            .stdin(Stdio::null())
            .output()
        && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&out.stdout)
        && let Some(f) = v["frames"].get(0)
    {
        hdr_side_data(&f["side_data_list"], h);
    }
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ffprobe_json() {
        let j = r#"{"streams":[
            {"codec_type":"video","codec_name":"h264","width":1920,"height":1080,"avg_frame_rate":"30000/1001","r_frame_rate":"30/1","disposition":{"attached_pic":0}},
            {"codec_type":"audio","codec_name":"aac","channels":2,"sample_rate":"48000"}],
            "format":{"duration":"60.5","size":"84200000","bit_rate":"11000000"}}"#;
        let i = parse(j).unwrap();
        assert_eq!((i.width, i.height), (1920, 1080));
        assert!((i.fps - 29.97).abs() < 0.01);
        assert_eq!(i.vcodec_label(), "H.264");
        assert_eq!(i.res_label(), "1080p");
        assert!(i.has_audio && i.channels == 2 && i.sample_rate == 48000);
        assert_eq!(i.duration, 60.5);
        assert_eq!(size_label(i.size_bytes), "84.2 MB");
    }

    #[test]
    fn lists_tracks_and_fonts() {
        let j = r#"{"streams":[
            {"index":0,"codec_type":"video","codec_name":"h264","width":1920,"height":1080,"avg_frame_rate":"24/1"},
            {"index":1,"codec_type":"audio","codec_name":"aac","channels":2,"sample_rate":"48000","tags":{"language":"jpn"},"disposition":{"default":1}},
            {"index":2,"codec_type":"audio","codec_name":"ac3","channels":6,"tags":{"language":"eng","title":"Commentary"}},
            {"index":3,"codec_type":"subtitle","codec_name":"ass","tags":{"language":"eng","title":"Signs"},"disposition":{"forced":1}},
            {"index":4,"codec_type":"subtitle","codec_name":"hdmv_pgs_subtitle","tags":{"LANGUAGE":"ita"}},
            {"index":5,"codec_type":"attachment","codec_name":"ttf","tags":{"filename":"Font.ttf","mimetype":"application/x-truetype-font"}},
            {"index":6,"codec_type":"attachment","tags":{"filename":"cover.jpg","mimetype":"image/jpeg"}}],
            "format":{"duration":"1420"}}"#;
        let i = parse(j).unwrap();
        assert_eq!((i.acodec.as_str(), i.channels), ("aac", 2));
        assert_eq!(i.audio_tracks.len(), 2);
        assert_eq!((i.audio_tracks[1].nth, i.audio_tracks[1].index, i.audio_tracks[1].channels), (1, 2, 6));
        assert!(i.audio_tracks[0].default && i.audio_tracks[0].lang == "jpn");
        assert_eq!(i.sub_tracks.len(), 2);
        assert!(i.sub_tracks[0].forced && i.sub_tracks[0].title == "Signs");
        assert_eq!((i.sub_tracks[1].nth, i.sub_tracks[1].lang.as_str()), (1, "ita"));
        assert_eq!(i.fonts, vec![crate::tracks::Attachment { index: 5, name: "Font.ttf".into() }]);
    }

    #[test]
    fn rotation_swaps_and_no_streams_fails() {
        let j = r#"{"streams":[{"codec_type":"video","codec_name":"hevc","width":1920,"height":1080,"avg_frame_rate":"60/1","side_data_list":[{"rotation":-90}]}],"format":{"duration":"3"}}"#;
        let i = parse(j).unwrap();
        assert_eq!((i.width, i.height), (1080, 1920));
        assert_eq!(i.rotation, 90);
        // ffprobe's +90 (counter-clockwise) needs a 270° clockwise turn.
        let i = parse(&j.replace("-90", "90")).unwrap();
        assert_eq!(((i.width, i.height), i.rotation), ((1080, 1920), 270));
        let i = parse(&j.replace("-90", "180")).unwrap();
        assert_eq!(((i.width, i.height), i.rotation), ((1920, 1080), 180));
        let tag = r#"{"streams":[{"codec_type":"video","width":1920,"height":1080,"tags":{"rotate":"90"}}],"format":{"duration":"3"}}"#;
        let i = parse(tag).unwrap();
        assert_eq!(((i.width, i.height), i.rotation), ((1080, 1920), 90));
        assert!(parse(r#"{"streams":[],"format":{}}"#).is_err());
    }
}
