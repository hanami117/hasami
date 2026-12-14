//! Targets: export presets for a platform or a purpose (4chan /gif/, Discord, best MP4…), and
//! the size/quality plan for a clip on a target.
//!
//! How a target is encoded ([`estimate`], shared with `encode::plan` so both agree):
//!
//! - **No size limit** (`max_bytes == 0`): CRF at the target's `crf`, single pass.
//! - **Size limit, and the budget is generous**: when the budget bitrate is at least the codec's
//!   quality ceiling (bits per pixel per frame: x264 0.20, VP8 0.16, VP9 0.12), the clip is
//!   encoded single-pass at the target's CRF with the budget bitrate as a cap (`-maxrate` for
//!   x264, `-b:v` constrained quality for libvpx). A 5 s clip on a 500 MB target stays small.
//!   The export still measures the file and falls back to two-pass if it ends up too big.
//! - **Size limit, tight budget**: two-pass at the budget bitrate. If the bits per pixel are too
//!   low at full size, the size steps down a ladder (source, 1080, 720, 540, 480, 360, 240 on the
//!   short side) to the largest size that keeps ≥ 40% of the ceiling.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::optimise;
use crate::project::Resolution;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioRule {
    Required,
    #[default]
    Optional,
    Forbidden,
}

/// The video encoders Hasami drives. Each is one ffmpeg encoder with its own recipe in
/// `encode`; a target names one, and may offer others as formats.
///
/// Gif = palettegen/paletteuse, or gifski when available.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Encoder {
    Vp8,
    Vp9,
    #[default]
    X264,
    /// HEVC by libx265.
    X265,
    /// HEVC by the NVIDIA card.
    HevcNvenc,
    /// AV1 by SVT-AV1: the AV1 encoder to use by default.
    #[serde(rename = "svtav1")]
    SvtAv1,
    /// AV1 by libaom: the reference encoder, very slow.
    #[serde(rename = "aom")]
    AomAv1,
    /// AV1 by the NVIDIA card (RTX 40 and later).
    Av1Nvenc,
    Gif,
    /// H.264 by the NVIDIA card.
    H264Nvenc,
    /// VP9 profile 2 (10-bit 4:2:0): smooth gradients, anime.
    #[serde(rename = "vp9_10bit")]
    Vp910,
    /// Animated PNG: lossless colours, no sound.
    Apng,
    /// No encoding: the streams are copied (lossless cut, snapped to keyframes).
    Copy,
    /// H.264 by the Mac's media engine (VideoToolbox): the card's H.264 on macOS.
    #[serde(rename = "h264_videotoolbox")]
    H264Vt,
    /// HEVC by the Mac's media engine (VideoToolbox): the card's HEVC on macOS.
    #[serde(rename = "hevc_videotoolbox")]
    HevcVt,
}

/// What an encoder writes, whoever does the encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    Vp8,
    Vp9,
    H264,
    Hevc,
    Av1,
    Gif,
    Png,
    /// Whatever the source has.
    Source,
}

impl Encoder {
    pub const ALL: [Encoder; 15] = [
        Encoder::Vp8,
        Encoder::Vp9,
        Encoder::X264,
        Encoder::X265,
        Encoder::HevcNvenc,
        Encoder::SvtAv1,
        Encoder::AomAv1,
        Encoder::Av1Nvenc,
        Encoder::Gif,
        Encoder::H264Nvenc,
        Encoder::Vp910,
        Encoder::Apng,
        Encoder::Copy,
        Encoder::H264Vt,
        Encoder::HevcVt,
    ];

    /// A picture format without sound (GIF, APNG): RGB frames, no audio track.
    pub fn is_image(self) -> bool {
        matches!(self, Encoder::Gif | Encoder::Apng)
    }

    /// Needs no encoder from ffmpeg's list (GIF and APNG are always there; copying needs none).
    pub fn always_there(self) -> bool {
        matches!(self, Encoder::Gif | Encoder::Apng | Encoder::Copy)
    }

    /// The pixel format it encodes: 10-bit for VP9 profile 2.
    pub fn pix_fmt(self) -> &'static str {
        if self == Encoder::Vp910 { "yuv420p10le" } else { "yuv420p" }
    }

    /// "H.264", "VP9", "HEVC (NVENC)"…
    pub fn label(self) -> &'static str {
        match self {
            Encoder::Vp8 => "VP8",
            Encoder::Vp9 => "VP9",
            Encoder::X264 => "H.264",
            Encoder::X265 => "HEVC",
            Encoder::HevcNvenc => "HEVC (NVENC)",
            Encoder::SvtAv1 => "AV1",
            Encoder::AomAv1 => "AV1 (libaom)",
            Encoder::Av1Nvenc => "AV1 (NVENC)",
            Encoder::Gif => "GIF",
            Encoder::H264Nvenc => "H.264 (NVENC)",
            Encoder::Vp910 => "VP9 10-bit",
            Encoder::Apng => "APNG",
            Encoder::Copy => "Copy (lossless)",
            Encoder::H264Vt => "H.264 (Mac)",
            Encoder::HevcVt => "HEVC (Mac)",
        }
    }

    /// The name in target files and on the command line: `vp9`, `x264`, `svtav1`…
    pub fn id(self) -> &'static str {
        match self {
            Encoder::Vp8 => "vp8",
            Encoder::Vp9 => "vp9",
            Encoder::X264 => "x264",
            Encoder::X265 => "x265",
            Encoder::HevcNvenc => "hevc_nvenc",
            Encoder::SvtAv1 => "svtav1",
            Encoder::AomAv1 => "aom",
            Encoder::Av1Nvenc => "av1_nvenc",
            Encoder::Gif => "gif",
            Encoder::H264Nvenc => "h264_nvenc",
            Encoder::Vp910 => "vp9_10bit",
            Encoder::Apng => "apng",
            Encoder::Copy => "copy",
            Encoder::H264Vt => "h264_videotoolbox",
            Encoder::HevcVt => "hevc_videotoolbox",
        }
    }

    pub fn from_id(id: &str) -> Option<Encoder> {
        Encoder::ALL.into_iter().find(|e| e.id() == id)
    }

    /// The ffmpeg encoder behind it (`ffmpeg -encoders`), as passed to `-c:v`.
    pub fn ffmpeg_name(self) -> &'static str {
        match self {
            Encoder::Vp8 => "libvpx",
            Encoder::Vp9 => "libvpx-vp9",
            Encoder::X264 => "libx264",
            Encoder::X265 => "libx265",
            Encoder::HevcNvenc => "hevc_nvenc",
            Encoder::SvtAv1 => "libsvtav1",
            Encoder::AomAv1 => "libaom-av1",
            Encoder::Av1Nvenc => "av1_nvenc",
            Encoder::Gif => "gif",
            Encoder::H264Nvenc => "h264_nvenc",
            Encoder::Vp910 => "libvpx-vp9",
            Encoder::Apng => "apng",
            Encoder::Copy => "copy",
            Encoder::H264Vt => "h264_videotoolbox",
            Encoder::HevcVt => "hevc_videotoolbox",
        }
    }

    pub fn codec(self) -> Codec {
        match self {
            Encoder::Vp8 => Codec::Vp8,
            Encoder::Vp9 | Encoder::Vp910 => Codec::Vp9,
            Encoder::X264 | Encoder::H264Nvenc | Encoder::H264Vt => Codec::H264,
            Encoder::Apng => Codec::Png,
            Encoder::Copy => Codec::Source,
            Encoder::X265 | Encoder::HevcNvenc | Encoder::HevcVt => Codec::Hevc,
            Encoder::SvtAv1 | Encoder::AomAv1 | Encoder::Av1Nvenc => Codec::Av1,
            Encoder::Gif => Codec::Gif,
        }
    }

    /// Runs on the graphics card: fast, one pass only, and it has to be tried to know it works.
    pub fn is_hardware(self) -> bool {
        self.is_nvenc() || self.is_videotoolbox()
    }

    /// NVIDIA's NVENC: the only encoders the CUDA frame paths (`-hwaccel cuda`) may feed.
    pub fn is_nvenc(self) -> bool {
        matches!(self, Encoder::HevcNvenc | Encoder::Av1Nvenc | Encoder::H264Nvenc)
    }

    /// Apple's VideoToolbox (macOS).
    pub fn is_videotoolbox(self) -> bool {
        matches!(self, Encoder::H264Vt | Encoder::HevcVt)
    }

    /// The card's encoder on this system: on macOS the NVENC formats that targets offer are
    /// VideoToolbox's (AV1 has none: the format is left out). Elsewhere every encoder is itself.
    pub fn on_this_system(self) -> Option<Encoder> {
        self.on_system(cfg!(target_os = "macos"))
    }

    pub(crate) fn on_system(self, mac: bool) -> Option<Encoder> {
        if !mac {
            return Some(self);
        }
        match self {
            Encoder::H264Nvenc => Some(Encoder::H264Vt),
            Encoder::HevcNvenc => Some(Encoder::HevcVt),
            Encoder::Av1Nvenc => None,
            e => Some(e),
        }
    }

    /// Has a real two-pass mode for a bitrate target. The hardware encoders hit a bitrate in
    /// one run (with their own look-ahead pass); the export measures and retries all the same.
    pub fn two_pass(self) -> bool {
        !self.is_hardware() && !self.is_image() && self != Encoder::Copy
    }

    /// The containers this encoder can go in, the usual one first.
    pub fn containers(self) -> &'static [&'static str] {
        match self.codec() {
            Codec::Vp8 | Codec::Vp9 => &["webm"],
            Codec::H264 | Codec::Hevc => &["mp4"],
            Codec::Av1 => &["webm", "mp4"],
            Codec::Gif => &["gif"],
            Codec::Png => &["apng"],
            Codec::Source => &["mkv", "mp4"],
        }
    }

    /// The CRF values this encoder's quality scale runs between: (looks like the source, small
    /// but still fine). Used to carry a target's quality over to another encoder.
    fn crf_span(self) -> (f64, f64) {
        match self {
            Encoder::X264 => (18.0, 28.0),
            Encoder::Vp9 | Encoder::Vp910 => (24.0, 38.0),
            Encoder::H264Nvenc | Encoder::H264Vt => (19.0, 29.0),
            Encoder::Apng | Encoder::Copy => (0.0, 0.0),
            Encoder::Vp8 => (5.0, 15.0),
            Encoder::X265 => (20.0, 30.0),
            Encoder::HevcNvenc | Encoder::HevcVt => (21.0, 31.0),
            Encoder::SvtAv1 => (24.0, 40.0),
            Encoder::AomAv1 => (23.0, 37.0),
            Encoder::Av1Nvenc => (25.0, 41.0),
            Encoder::Gif => (0.0, 0.0),
        }
    }

    /// The highest CRF (or constant-quality level) the encoder takes.
    pub fn crf_max(self) -> u32 {
        match self {
            Encoder::X264 | Encoder::X265 | Encoder::HevcNvenc | Encoder::H264Nvenc | Encoder::H264Vt | Encoder::HevcVt => 51,
            Encoder::Vp8 | Encoder::Vp9 | Encoder::Vp910 | Encoder::SvtAv1 | Encoder::AomAv1 | Encoder::Av1Nvenc => 63,
            Encoder::Gif | Encoder::Apng | Encoder::Copy => u32::MAX,
        }
    }

    /// The CRF that looks about like `crf` does on `from`.
    pub fn crf_like(self, from: Encoder, crf: u32) -> u32 {
        if self == from || self.crf_span().1 == 0.0 || from.crf_span().1 == 0.0 {
            return crf.min(self.crf_max());
        }
        let ((a0, a1), (b0, b1)) = (from.crf_span(), self.crf_span());
        let x = b0 + (crf as f64 - a0) / (a1 - a0) * (b1 - b0);
        (x.round().max(0.0) as u32).min(self.crf_max())
    }

    /// The most bits per pixel per frame worth spending.
    pub fn ceiling_bpp(self) -> f64 {
        match self {
            Encoder::X264 => 0.20,
            Encoder::Vp8 => 0.16,
            Encoder::Vp9 | Encoder::Vp910 => 0.12,
            Encoder::H264Nvenc | Encoder::H264Vt => 0.24,
            Encoder::Apng | Encoder::Copy => 0.0,
            Encoder::X265 => 0.13,
            Encoder::HevcNvenc | Encoder::HevcVt => 0.16,
            Encoder::SvtAv1 | Encoder::AomAv1 => 0.10,
            Encoder::Av1Nvenc => 0.13,
            Encoder::Gif => 0.0,
        }
    }

    /// Typical bits per pixel per frame at this CRF, for estimates only.
    fn crf_bpp(self, crf: u32) -> f64 {
        let (reference, at, per_double) = match self {
            Encoder::X264 => (0.08, 23.0, 6.0),
            Encoder::Vp9 | Encoder::Vp910 => (0.05, 32.0, 7.0),
            Encoder::H264Nvenc | Encoder::H264Vt => (0.1, 23.0, 6.0),
            Encoder::Apng => (3.0, 0.0, 1.0),
            Encoder::Copy => (0.1, 0.0, 1.0),
            Encoder::Vp8 => (0.09, 10.0, 8.0),
            Encoder::X265 => (0.05, 26.0, 6.0),
            Encoder::HevcNvenc | Encoder::HevcVt => (0.065, 26.0, 6.0),
            Encoder::SvtAv1 => (0.04, 34.0, 8.0),
            Encoder::AomAv1 => (0.04, 32.0, 7.0),
            Encoder::Av1Nvenc => (0.05, 34.0, 8.0),
            Encoder::Gif => (1.2, 0.0, 1.0),
        };
        if matches!(self, Encoder::Gif | Encoder::Apng | Encoder::Copy) {
            return reference;
        }
        reference * 2f64.powf((at - crf as f64) / per_double)
    }

    /// Quality level 0..=4 for a CRF value.
    fn crf_level(self, crf: u32) -> u8 {
        let steps: [u32; 4] = match self {
            Encoder::X264 => [18, 22, 26, 30],
            Encoder::Vp9 | Encoder::Vp910 | Encoder::AomAv1 => [24, 31, 36, 42],
            Encoder::H264Nvenc | Encoder::H264Vt => [19, 23, 27, 31],
            Encoder::Apng | Encoder::Copy => return 4,
            Encoder::Vp8 => [6, 10, 16, 24],
            Encoder::X265 | Encoder::HevcNvenc | Encoder::HevcVt => [20, 24, 28, 32],
            Encoder::SvtAv1 | Encoder::Av1Nvenc => [26, 33, 40, 48],
            Encoder::Gif => return 2,
        };
        4 - steps.iter().filter(|&&s| crf > s).count() as u8
    }
}

/// The ffmpeg encoders this machine really has (`ffmpeg -encoders`, and for the hardware ones
/// a tiny test encode: the list names them even without the card or its driver).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EncoderSet {
    names: Vec<String>,
}

impl EncoderSet {
    /// A set from encoder names (`libx265`, `hevc_nvenc`…).
    pub fn of(names: &[&str]) -> EncoderSet {
        EncoderSet { names: names.iter().map(|n| n.to_string()).collect() }
    }

    /// The encoder names in the output of `ffmpeg -encoders`: lines like
    /// ` V....D libx265              libx265 H.265 / HEVC (codec hevc)`.
    pub fn parse(listing: &str) -> EncoderSet {
        let names = listing
            .lines()
            .filter_map(|l| {
                let mut it = l.split_whitespace();
                let flags = it.next()?;
                let name = it.next()?;
                (flags.len() == 6 && flags.starts_with(['V', 'A', 'S']) && name != "=").then(|| name.to_string())
            })
            .collect();
        EncoderSet { names }
    }

    pub fn has(&self, e: Encoder) -> bool {
        e.always_there() || self.names.iter().any(|n| n == e.ffmpeg_name())
    }

    pub fn remove(&mut self, e: Encoder) {
        self.names.retain(|n| n != e.ffmpeg_name());
    }

    /// Asks `ffmpeg` what it has, and tries each hardware encoder it lists on a few black
    /// frames. Blocks for a second or so: call off the UI thread. `None` when ffmpeg did not
    /// answer.
    pub fn detect(ffmpeg: &Path) -> Option<EncoderSet> {
        use std::process::{Command, Stdio};
        let out = Command::new(ffmpeg).args(["-hide_banner", "-encoders"]).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
        let mut set = EncoderSet::parse(&String::from_utf8_lossy(&out.stdout));
        if set.names.is_empty() {
            return None;
        }
        let hardware: Vec<Encoder> = Encoder::ALL.into_iter().filter(|e| e.is_hardware() && set.has(*e)).collect();
        for e in hardware {
            let ok = Command::new(ffmpeg)
                .args(hardware_test_args(e))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|st| st.success());
            if !ok {
                crate::log::info(format!("{} is listed by ffmpeg but does not work here (no card, or an old driver)", e.ffmpeg_name()));
                set.remove(e);
            }
        }
        Some(set)
    }

    /// `t` as this machine can encode it: itself when its encoder is here, else the first of
    /// its formats that writes the same codec with an encoder that is (libaom for a missing
    /// SVT-AV1). `Err` names what is missing.
    pub fn usable(&self, t: &Target) -> Result<Target, String> {
        if self.has(t.encoder) {
            return Ok(t.clone());
        }
        let want = t.default_format();
        // The target's formats, then any encoder of the same codec (x264 for a picked
        // h264_nvenc the card can't run), the software ones first.
        let mut cands: Vec<Format> = t.all_formats().into_iter().map(|(f, _)| f).collect();
        let mut others: Vec<Encoder> = Encoder::ALL.into_iter().filter(|e| e.codec() == t.encoder.codec() && *e != t.encoder && *e != Encoder::Vp910).collect();
        others.sort_by_key(|e| e.is_hardware());
        cands.extend(others.into_iter().flat_map(|e| e.containers().iter().map(move |c| Format { encoder: e, container: c })));
        cands
            .into_iter()
            .filter(|f| f.encoder.codec() == t.encoder.codec() && self.has(f.encoder))
            // The same container first.
            .min_by_key(|f| f.container != want.container)
            .map(|f| {
                let mut u = t.clone();
                u.crf = f.encoder.crf_like(t.encoder, t.crf);
                u.encoder = f.encoder;
                if !f.encoder.containers().contains(&u.container.as_str()) {
                    u.container = f.container.to_string();
                }
                u
            })
            .ok_or_else(|| format!("This ffmpeg has no {} encoder ({})", t.encoder.label(), t.encoder.ffmpeg_name()))
    }
}

/// ffmpeg arguments that encode five small black frames with a hardware encoder to nowhere.
pub fn hardware_test_args(e: Encoder) -> Vec<String> {
    ["-hide_banner", "-nostdin", "-loglevel", "error", "-f", "lavfi", "-i", "color=c=black:s=256x144:r=30:d=0.2", "-frames:v", "5", "-c:v", e.ffmpeg_name(), "-f", "null", "-"].map(String::from).to_vec()
}

/// The sound codec for a video codec in a container: (ffmpeg encoder, label). MP4 gets AAC,
/// WebM gets Opus (Vorbis with VP8, its classic partner).
pub fn audio_codec(enc: Encoder, container: &str) -> (&'static str, &'static str) {
    match (enc, container) {
        (Encoder::Gif | Encoder::Apng, _) => ("", ""),
        (Encoder::Copy, _) => ("copy", "the source's sound"),
        (_, "mp4") => ("aac", "AAC"),
        (Encoder::Vp8, _) => ("libvorbis", "Vorbis"),
        _ => ("libopus", "Opus"),
    }
}

/// A way to write a target's file: a video encoder in a container (the sound codec follows).
/// As text: `vp9`, `x264`, or `encoder:container` when the container is not the encoder's
/// usual one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub encoder: Encoder,
    pub container: &'static str,
}

impl Format {
    pub fn parse(text: &str) -> Option<Format> {
        Format::parse_on(text, cfg!(target_os = "macos"))
    }

    /// [`Format::parse`] as on a Mac (`mac`) or elsewhere: a target file is checked as on
    /// Linux, so a card format with no Mac encoder (`av1_nvenc`) is valid, just not offered.
    pub(crate) fn parse_on(text: &str, mac: bool) -> Option<Format> {
        let text = text.trim().to_ascii_lowercase();
        let (enc, cont) = match text.split_once(':') {
            Some((e, c)) => (e, Some(c)),
            None => (text.as_str(), None),
        };
        let encoder = Encoder::from_id(enc)?.on_system(mac)?;
        let container = match cont {
            Some(c) => encoder.containers().iter().copied().find(|k| *k == c)?,
            None => encoder.containers()[0],
        };
        Some(Format { encoder, container })
    }

    pub fn id(self) -> String {
        if self.container == self.encoder.containers()[0] { self.encoder.id().to_string() } else { format!("{}:{}", self.encoder.id(), self.container) }
    }

    /// "WebM · VP9 + Opus"; without the sound part when `audio` is false.
    pub fn label(self, audio: bool) -> String {
        let cont = match self.container {
            "webm" => "WebM",
            "mp4" => "MP4",
            "gif" => "GIF",
            "apng" => "APNG",
            "mkv" => "MKV",
            other => other,
        };
        if self.encoder == Encoder::Copy {
            return format!("{cont} · streams copied");
        }
        if self.encoder.is_image() {
            return cont.to_string();
        }
        let sound = audio_codec(self.encoder, self.container).1;
        if audio && !sound.is_empty() { format!("{cont} · {} + {sound}", self.encoder.label()) } else { format!("{cont} · {}", self.encoder.label()) }
    }

    /// What to know before picking it, when there is something: playback support, speed.
    pub fn caution(self) -> Option<&'static str> {
        match self.encoder {
            Encoder::Vp8 => Some("Old WebM codec: about twice the size of VP9. Only for old players."),
            Encoder::X265 => Some("Plays on phones and Safari; Discord and many embeds only offer a download."),
            Encoder::HevcNvenc => Some("HEVC: not inline on Discord or embeds. Card-made: fast, a little softer."),
            Encoder::SvtAv1 => Some("AV1 needs a browser, phone or player from about 2020 or later."),
            Encoder::AomAv1 => Some("Needs a recent player. Very slow; SVT-AV1 looks nearly the same."),
            Encoder::Av1Nvenc => Some("AV1 needs a recent player. Card-made: fast, a little softer."),
            Encoder::H264Nvenc => Some("The card encodes fast, a little softer than x264. No card: x264 does it."),
            Encoder::H264Vt => Some("The Mac's media engine is fast, a little softer than x264. Without it: x264."),
            Encoder::HevcVt => Some("HEVC: not inline on Discord or embeds. The Mac encodes fast, a little softer."),
            Encoder::Vp910 => Some("10-bit VP9 avoids banding. Some phones and old players can't play it."),
            Encoder::Apng => Some("Exact colours, large files, no sound. Chat apps may show one frame."),
            Encoder::Copy => Some("No re-encode. Cuts start at a keyframe. No crop, speed or subtitles."),
            _ => None,
        }
    }
}

/// Old target ids that became a target and a format: (old id, target, format).
const ALIASES: [(&str, &str, Option<&str>); 4] = [
    ("4chan-gif-vp9", "4chan-gif", None),
    ("4chan-gif-vp8", "4chan-gif", Some("vp8")),
    // "AV1 small" had no size limit: it became Archive AV1 (WebM was its format).
    ("av1-small", "archive-av1", Some("svtav1")),
    // /b/ and /bant/ have the same limits: one preset for both.
    ("4chan-bant", "4chan-b", None),
];

/// The target id (and the format, if the old id meant one) for an id from an older project,
/// settings file or script.
pub fn canonical(id: &str) -> (&str, Option<&'static str>) {
    match ALIASES.iter().find(|a| a.0 == id) {
        Some((_, new, format)) => (new, *format),
        None => (id, None),
    }
}

/// How hard the "Archive" target's x265 works: a preset and a CRF.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveLevel {
    /// Preset medium, CRF 26.
    #[default]
    Standard,
    /// Preset slow, CRF 25.
    High,
    /// Preset veryslow, CRF 24.
    VeryHigh,
    /// Preset placebo, CRF 23.
    Max,
}

impl ArchiveLevel {
    pub const ALL: [ArchiveLevel; 4] = [ArchiveLevel::Standard, ArchiveLevel::High, ArchiveLevel::VeryHigh, ArchiveLevel::Max];

    pub fn label(self) -> &'static str {
        match self {
            ArchiveLevel::Standard => "Standard",
            ArchiveLevel::High => "High",
            ArchiveLevel::VeryHigh => "Very high",
            ArchiveLevel::Max => "Max",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            ArchiveLevel::Standard => "standard",
            ArchiveLevel::High => "high",
            ArchiveLevel::VeryHigh => "very-high",
            ArchiveLevel::Max => "max",
        }
    }

    pub fn from_id(id: &str) -> Option<ArchiveLevel> {
        let id = id.trim().to_ascii_lowercase().replace([' ', '_'], "-");
        ArchiveLevel::ALL.into_iter().find(|l| l.id() == id)
    }

    /// The x265 preset.
    pub fn preset(self) -> &'static str {
        match self {
            ArchiveLevel::Standard => "medium",
            ArchiveLevel::High => "slow",
            ArchiveLevel::VeryHigh => "veryslow",
            ArchiveLevel::Max => "placebo",
        }
    }

    pub fn crf(self) -> u32 {
        match self {
            ArchiveLevel::Standard => 26,
            ArchiveLevel::High => 25,
            ArchiveLevel::VeryHigh => 24,
            ArchiveLevel::Max => 23,
        }
    }

    /// A line for the picker: "preset slow · CRF 25".
    pub fn detail(self) -> String {
        format!("x265 preset {} · CRF {}", self.preset(), self.crf())
    }

    /// SVT-AV1's preset and CRF at this level.
    pub fn svt(self) -> (u32, u32) {
        match self {
            ArchiveLevel::Standard => (6, 30),
            ArchiveLevel::High => (4, 28),
            ArchiveLevel::VeryHigh => (3, 26),
            ArchiveLevel::Max => (2, 24),
        }
    }

    /// AV1 on the card: its constant QP at this level (preset p7).
    pub fn nvenc_qp(self) -> u32 {
        match self {
            ArchiveLevel::Standard => 25,
            ArchiveLevel::High => 23,
            ArchiveLevel::VeryHigh => 21,
            ArchiveLevel::Max => 19,
        }
    }

    /// The picker's line for `enc`.
    pub fn detail_for(self, enc: Encoder) -> String {
        match enc {
            Encoder::SvtAv1 => format!("SVT-AV1 preset {} · CRF {}", self.svt().0, self.svt().1),
            Encoder::Av1Nvenc => format!("AV1 on the card · preset p7 · QP {}", self.nvenc_qp()),
            _ => self.detail(),
        }
    }

    /// Offered only behind "More": far slower for little gain.
    pub fn hidden(self) -> bool {
        self == ArchiveLevel::Max
    }

    /// Seconds of encoding per second of 1080p video on a desktop CPU (12 threads), roughly.
    /// Placebo: a 1:27 1080p clip took 25 min (17×).
    pub fn work_per_sec(self) -> f64 {
        match self {
            ArchiveLevel::Standard => 0.6,
            ArchiveLevel::High => 1.5,
            ArchiveLevel::VeryHigh => 5.0,
            ArchiveLevel::Max => 17.0,
        }
    }

    /// What the level costs, for the slow ones: "Very slow: little gain over High".
    pub fn slowness(self) -> Option<&'static str> {
        match self {
            ArchiveLevel::VeryHigh => Some("Slow: about 3× High, a small gain"),
            ArchiveLevel::Max => Some("Very slow: about 3× Very high, little gain over it"),
            _ => None,
        }
    }

    /// About how long an export of `secs` seconds at `w`×`h` takes at this level.
    pub fn eta(self, secs: f64, w: u32, h: u32) -> f64 {
        self.work_per_sec() * secs.max(0.0) * (w as f64 * h as f64 / (1920.0 * 1080.0)).max(0.05)
    }
}

/// The choices of a target with `archive = true` (Archive HEVC), kept in the settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ArchiveOpts {
    /// Quality of the CPU encode (the card's encoders have their own fixed recipe).
    pub level: ArchiveLevel,
    /// x265 `-tune animation`.
    pub animation: bool,
    /// Scale to fit and pad with black to 16:9 (9:16 for a tall picture).
    pub pad: bool,
    /// Two passes with a bitrate ceiling (x265 only; slower, a little better).
    pub two_pass: bool,
    /// An HDR source stays HDR (10-bit, its colours and mastering data); off: tone mapped to SDR
    /// like every other target. No effect on SDR sources.
    pub keep_hdr: bool,
}

impl Default for ArchiveOpts {
    fn default() -> Self {
        ArchiveOpts { level: ArchiveLevel::Standard, animation: false, pad: false, two_pass: false, keep_hdr: true }
    }
}

/// The 16:9 canvas (9:16 for a tall picture) that holds a `w`×`h` picture without scaling it:
/// the picture is centred and the rest is black. Even sizes.
pub fn pad_canvas(w: u32, h: u32) -> (u32, u32) {
    let (w, h) = (w.max(2), h.max(2));
    let even_up = |x: f64| (x / 2.0).ceil() as u32 * 2;
    if w >= h {
        // Landscape: 16 wide for 9 tall.
        if w as u64 * 9 >= h as u64 * 16 { (w, even_up(w as f64 * 9.0 / 16.0).max(h)) } else { (even_up(h as f64 * 16.0 / 9.0).max(w), h) }
    } else if h as u64 * 9 >= w as u64 * 16 {
        (even_up(h as f64 * 9.0 / 16.0).max(w), h)
    } else {
        (w, even_up(w as f64 * 16.0 / 9.0).max(h))
    }
}

/// NVENC's rate recipe of the Archive target, by the shorter side of the picture: (average,
/// peak, buffer) in bits per second. 8 / 16 / 32 Mb/s up to 1080p, 10 / 20 / 40 above.
pub fn archive_nvenc_rate(w: u32, h: u32) -> (u64, u64, u64) {
    if w.min(h) <= 1080 { (8_000_000, 16_000_000, 32_000_000) } else { (10_000_000, 20_000_000, 40_000_000) }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Target {
    /// "discord-free"
    pub id: String,
    /// "Discord"
    pub name: String,
    /// "Free · 20 MB"
    pub variant: String,
    /// "share" | "4chan" | "small" | "keep" | "animated" (see [`GROUPS`]).
    pub group: String,
    /// Short letters for the UI badge: "D", "4c", "T", or "@film" / "@bolt" / "@loop".
    pub badge: String,
    /// "#7983f5"
    pub color: String,
    /// "2026-12", or "unverified".
    pub verified: String,
    /// 0 = no size limit (quality/CRF mode).
    pub max_bytes: u64,
    /// Seconds, 0 = none.
    pub max_duration: f64,
    /// Cap on the longer side, 0 = none.
    pub max_dim: u32,
    /// 0 = none.
    pub max_fps: f64,
    pub audio: AudioRule,
    pub encoder: Encoder,
    /// "webm" | "mp4" | "gif"
    pub container: String,
    /// kb/s (0 with Forbidden).
    pub audio_bitrate: u32,
    /// 1 or 2.
    pub audio_channels: u32,
    /// Used when max_bytes == 0, or as the quality ceiling when sized.
    pub crf: u32,
    pub notes: String,
    /// The other formats the platform takes, as [`Format`] text (`x264`): the user picks one
    /// in the Export sheet or on the Convert page. The target's own encoder is always first.
    pub formats: Vec<String>,
    /// Formats that work but are rarely the right choice (VP8): offered under "More".
    pub more_formats: Vec<String>,
    /// A 4chan board (`tv`): the size, length and sound limits follow the board's live
    /// settings (`fourchan`).
    pub board: String,
    /// The Archive recipe: its quality levels, `-tune animation`, 16:9 pad,
    /// the NVENC rates and the all-GPU path. Only for targets that say `archive = true`.
    pub archive: bool,
    /// Made to play in every browser (H.264 8-bit, BT.709): checked with ffprobe after export.
    pub web: bool,
    /// x264's preset ("slow" when empty).
    pub x264_preset: String,
    /// NVENC's preset ("p6" when empty).
    pub nvenc_preset: String,
    /// `variant` as written in the file, with `{limit}` for the size limit.
    #[serde(skip)]
    pub variant_tpl: String,
    /// The choices made for an `archive` target (see [`Target::with_archive`]).
    #[serde(skip)]
    pub opts: ArchiveOpts,
    /// Decode and scale on the CPU even for NVENC (the card path failed, or is not wanted).
    #[serde(skip)]
    pub cpu_frames: bool,
}

impl Target {
    /// The format the target has when none is picked.
    pub fn default_format(&self) -> Format {
        let container = self.encoder.containers().iter().copied().find(|c| *c == self.container).unwrap_or(self.encoder.containers()[0]);
        Format { encoder: self.encoder, container }
    }

    /// Every format the target offers, its own first; the flag marks the "More" ones.
    pub fn all_formats(&self) -> Vec<(Format, bool)> {
        let mut out = vec![(self.default_format(), false)];
        for (list, more) in [(&self.formats, false), (&self.more_formats, true)] {
            for f in list.iter().filter_map(|f| Format::parse(f)) {
                if !out.iter().any(|(o, _)| *o == f) {
                    out.push((f, more));
                }
            }
        }
        out
    }

    /// A format of this target by its text (`x264`, `vp9`, `svtav1:mp4`) or by its container
    /// alone (`mp4`: the first format in that container).
    pub fn find_format(&self, text: &str) -> Option<Format> {
        let text = text.trim().to_ascii_lowercase();
        let all = self.all_formats();
        let parsed = Format::parse(&text);
        all.iter().map(|(f, _)| *f).find(|f| Some(*f) == parsed).or_else(|| all.iter().map(|(f, _)| *f).find(|f| f.container == text))
    }

    /// This target written as `f`: the encoder, the container and the matching quality.
    /// Limits, sound rule and names stay.
    pub fn with_format(&self, f: Format) -> Target {
        if f == self.default_format() {
            return self.clone();
        }
        let mut t = self.clone();
        t.crf = f.encoder.crf_like(self.encoder, self.crf);
        t.encoder = f.encoder;
        t.container = f.container.to_string();
        t
    }

    /// This target with the format `text` names, when it offers it (else as it is).
    pub fn with_format_text(&self, text: Option<&str>) -> Target {
        match text.and_then(|x| self.find_format(x)) {
            Some(f) => self.with_format(f),
            None => self.clone(),
        }
    }

    /// This target with the Archive choices applied: x265 takes the level's CRF, AV1 NVENC
    /// its fixed QP. Anything that is not an `archive` target comes back as it is.
    pub fn with_archive(&self, o: ArchiveOpts) -> Target {
        if !self.archive {
            return self.clone();
        }
        let mut t = self.clone();
        t.opts = o;
        match t.encoder {
            Encoder::X265 => t.crf = o.level.crf(),
            Encoder::SvtAv1 => t.crf = o.level.svt().1,
            Encoder::Av1Nvenc => t.crf = o.level.nvenc_qp(),
            _ => {}
        }
        t
    }

    /// x265 runs two passes: chosen, on the CPU encoder, with no size limit (a
    /// sized target has its own two-pass).
    pub fn archive_two_pass(&self) -> bool {
        self.archive && self.opts.two_pass && self.encoder == Encoder::X265 && self.max_bytes == 0
    }

    /// This target with the user's own size limit (None: as it is). A lossless cut has none.
    pub fn with_limit(&self, bytes: Option<u64>) -> Target {
        let mut t = self.clone();
        if let Some(b) = bytes.filter(|_| self.encoder != Encoder::Copy) {
            t.max_bytes = b;
            t.variant = format!("{} · your limit", limit_label(&t));
            t.variant_tpl = t.variant.clone();
        }
        t
    }

    /// The sound codec of this target: (ffmpeg encoder, label).
    pub fn audio_codec(&self) -> (&'static str, &'static str) {
        audio_codec(self.encoder, &self.container)
    }

    /// Fills `variant` from its template: `{limit}` → "4 MiB", `{sound}` → "sound" or
    /// "no sound", `{length}` → "5 min" (they follow a 4chan board's live limits).
    pub fn render_variant(&mut self) {
        if !self.variant_tpl.contains('{') {
            return;
        }
        let sound = if self.audio == AudioRule::Forbidden { "no sound" } else { "sound" };
        let d = self.max_duration.round() as u64;
        let length = if d == 0 {
            "any length".to_string()
        } else if d.is_multiple_of(60) {
            format!("{} min", d / 60)
        } else {
            format!("{d} s")
        };
        self.variant = self.variant_tpl.replace("{limit}", &limit_label(self)).replace("{sound}", sound).replace("{length}", &length);
    }
}

#[derive(Deserialize)]
struct File {
    schema: u32,
    #[serde(default)]
    target: Vec<Target>,
}

/// The target groups, in the order the UI shows them, with their titles.
pub const GROUPS: [(&str, &str); 5] = [("share", "Share"), ("4chan", "4chan"), ("small", "Small files"), ("keep", "Keep"), ("animated", "Animated")];

/// A group from a targets file; the names before the 2026-12 regroup still read.
fn group_id(g: &str) -> &str {
    match g {
        "chat" => "share",
        "imageboard" => "4chan",
        "file" | "" => "keep",
        g => g,
    }
}

const BUILTIN: &str = include_str!("../../data/targets.toml");

/// The built-in targets, in file order.
pub fn builtin() -> Vec<Target> {
    parse(BUILTIN).expect("data/targets.toml is valid")
}

/// A targets file: `schema = 1` and `[[target]]` tables.
pub fn parse(toml_text: &str) -> Result<Vec<Target>, String> {
    let file: File = toml::from_str(toml_text).map_err(|e| format!("Not a targets file: {}", e.message()))?;
    if file.schema != 1 {
        return Err(format!("Unknown targets schema {}", file.schema));
    }
    let mut list = file.target;
    for t in &mut list {
        check(t)?;
        t.group = group_id(&t.group).to_string();
        t.variant_tpl = t.variant.clone();
        t.render_variant();
    }
    Ok(list)
}

fn check(t: &Target) -> Result<(), String> {
    let id = &t.id;
    if id.is_empty() {
        return Err("A target has no id".into());
    }
    let ok = t.encoder.containers();
    if !ok.contains(&t.container.as_str()) {
        return Err(format!("Target {id}: {} needs the {} container", t.encoder.label(), ok.join(" or ")));
    }
    if let Some(bad) = t.formats.iter().chain(&t.more_formats).find(|f| Format::parse_on(f, false).is_none()) {
        return Err(format!("Target {id}: {bad} is not a format (vp9, x264, vp8…)"));
    }
    if !(1..=2).contains(&t.audio_channels) && t.audio != AudioRule::Forbidden {
        return Err(format!("Target {id}: audio_channels must be 1 or 2"));
    }
    if t.audio != AudioRule::Forbidden && t.encoder != Encoder::Gif && t.audio_bitrate == 0 {
        return Err(format!("Target {id}: audio_bitrate is 0 but audio is allowed"));
    }
    if t.crf > t.encoder.crf_max() {
        return Err(format!("Target {id}: crf {} is out of range", t.crf));
    }
    if t.max_duration < 0.0 || t.max_fps < 0.0 {
        return Err(format!("Target {id}: limits can't be negative"));
    }
    Ok(())
}

/// Built-ins plus the user's `targets/*.toml` under `config_dir`; a user target with the same
/// id replaces the built-in in place. Broken user files are skipped. The 4chan targets take
/// the board limits last fetched, when there are any in the cache ([`crate::fourchan`]).
pub fn load(config_dir: &Path) -> Vec<Target> {
    let mut all = load_files(config_dir);
    if let Some(limits) = crate::fourchan::load_cache(&crate::fourchan::cache_path()) {
        crate::fourchan::apply(&mut all, &limits);
    }
    all
}

fn load_files(config_dir: &Path) -> Vec<Target> {
    let mut all = builtin();
    let mut files: Vec<_> = std::fs::read_dir(config_dir.join("targets"))
        .map(|rd| rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|x| x == "toml")).collect())
        .unwrap_or_default();
    files.sort();
    for f in files {
        let Ok(text) = std::fs::read_to_string(&f) else { continue };
        let Ok(list) = parse(&text) else { continue };
        for t in list {
            match all.iter_mut().find(|o| o.id == t.id) {
                Some(slot) => *slot = t,
                None => all.push(t),
            }
        }
    }
    all
}

/// The target `id` (an id from before a rename finds its new target).
pub fn find<'a>(all: &'a [Target], id: &str) -> Option<&'a Target> {
    let id = canonical(id).0;
    all.iter().find(|t| t.id == id)
}

pub struct EstimateInput {
    /// Output seconds, after speed.
    pub duration: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    /// The source has audio and the clip is not muted.
    pub has_audio: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Estimate {
    /// Predicted output size.
    pub bytes: u64,
    /// What will be encoded (after max_dim / max_fps, even numbers, and any automatic downscale).
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub video_kbps: u32,
    pub audio_kbps: u32,
    /// 0..=4 quality meter.
    pub level: u8,
    /// "poor" | "ok" | "good" | "great" | "best"
    pub quality: &'static str,
    /// "Too long for this target: try ≤ 18 s" or "Over the 120 s limit".
    pub warn: Option<String>,
    /// "H.264 · 3.8 Mb/s · AAC 128k" / "VP9 · CRF 30 · Opus 96k"
    pub detail: String,
    /// True when a byte budget drives the bitrate (two-pass bitrate mode).
    pub sized: bool,
    /// Why the output has this size: "720p to stay sharp in 10 MB", "Source size".
    pub size_note: String,
}

const QUALITY: [&str; 5] = ["poor", "ok", "good", "great", "best"];
/// Short sides Auto tries below the picture's own, largest first.
const LADDER: [u32; 8] = [2160, 1440, 1080, 720, 540, 480, 360, 240];
/// The quality floor Auto keeps, as a share of the codec's quality ceiling at 720p.
const DOWNSCALE_FLOOR: f64 = 0.30;
/// The frame size the floor is set at (1280 × 720).
const REF_PIXELS: f64 = 921_600.0;
/// Long sides Auto tries for a GIF on a size budget, and the frame rates (each size at every
/// rate before the next size: a GIF at 10 fps still reads well).
const GIF_SIDES: [u32; 5] = [640, 480, 400, 320, 240];
const GIF_RATES: [f64; 3] = [15.0, 12.0, 10.0];

/// What the user asked for the output size (the clip's own, or the export's).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SizeAsk {
    pub res: Resolution,
    pub upscale: bool,
}

/// The encode plan behind an estimate (crate-internal; `encode::plan` uses it too).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Layout {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    /// 0 = CRF mode.
    pub video_bps: u64,
    /// Bitrate cap in CRF mode (0 = none).
    pub cap_bps: u64,
    pub audio_kbps: u32,
    pub crf: u32,
    pub level: u8,
    pub bytes: u64,
    pub warn: Option<String>,
    /// Why the output has this size: "720p to stay sharp in 10 MB".
    pub size_note: String,
    /// With "Pad to 16:9": the picture's own size inside the canvas (`width`×`height`).
    pub content: Option<(u32, u32)>,
}

fn even(x: f64) -> u32 {
    (((x / 2.0).round() as u32) * 2).max(2)
}

/// `w × h` scaled so the longer side is at most `cap` (0 = none), never up, even numbers.
pub fn fit_long_side(w: u32, h: u32, cap: u32) -> (u32, u32) {
    let (w, h) = (w.max(2), h.max(2));
    let long = w.max(h);
    if cap > 0 && long > cap {
        let f = cap as f64 / long as f64;
        (even(w as f64 * f), even(h as f64 * f))
    } else {
        (even(w as f64), even(h as f64))
    }
}

/// `w × h` scaled so the shorter side is `short`, even numbers.
fn with_short_side(w: u32, h: u32, short: u32) -> (u32, u32) {
    let f = short as f64 / w.min(h).max(1) as f64;
    (even(w as f64 * f), even(h as f64 * f))
}

/// "720p" for the usual sizes, else "1000×562".
pub fn size_name(w: u32, h: u32) -> String {
    let short = w.min(h);
    if LADDER.contains(&short) { format!("{short}p") } else { format!("{w}×{h}") }
}

/// The least video bits per second that still look sharp at `w × h` and `fps`: a share of the
/// codec's ceiling, needing fewer bits per pixel on bigger frames (bitrate grows with the
/// pixel count to the power 0.75, the usual rule of thumb).
pub fn quality_floor_bps(enc: Encoder, w: u32, h: u32, fps: f64) -> f64 {
    let px = (w as f64 * h as f64).max(1.0);
    DOWNSCALE_FLOOR * enc.ceiling_bpp() * px * fps * (REF_PIXELS / px).powf(0.25)
}

/// The largest size from `w × h` down the ladder whose budget stays above the quality floor,
/// and whether it was found (else the smallest).
pub fn auto_size(enc: Encoder, w: u32, h: u32, fps: f64, budget_bps: u64) -> ((u32, u32), bool) {
    let mut sizes = vec![(w, h)];
    sizes.extend(LADDER.iter().filter(|&&s| s < w.min(h)).map(|&s| with_short_side(w, h, s)));
    match sizes.iter().copied().find(|&(w, h)| budget_bps as f64 >= quality_floor_bps(enc, w, h, fps)) {
        Some(p) => (p, true),
        None => (*sizes.last().unwrap_or(&(w, h)), false),
    }
}

/// Output audio bitrate for a target and whether the material has sound.
pub fn audio_kbps_for(t: &Target, has_audio: bool) -> u32 {
    if t.encoder == Encoder::Gif {
        return 0;
    }
    match t.audio {
        AudioRule::Forbidden => 0,
        AudioRule::Required => t.audio_bitrate,
        AudioRule::Optional if has_audio => t.audio_bitrate,
        AudioRule::Optional => 0,
    }
}

/// On a tight budget the sound steps down (96, 64, 48, 32 kb/s) until it takes at most a
/// third of it, so a long clip still gets a picture instead of "too long".
pub fn fit_audio(t: &Target, duration: f64, kbps: u32) -> u32 {
    if kbps == 0 || t.max_bytes == 0 || duration <= 0.0 {
        return kbps;
    }
    let fits = |k: u32| optimise::video_bitrate(t.max_bytes, duration, k, &t.container) >= 2 * k as u64 * 1000;
    [kbps, 96, 64, 48, 32].into_iter().filter(|&k| k <= kbps).find(|&k| fits(k)).unwrap_or(kbps.min(32))
}

/// Output frame rate: the material's, capped by the target. `fps ≤ 0` counts as 30.
pub fn fps_for(t: &Target, fps: f64) -> f64 {
    let fps = if fps > 0.0 { fps } else { 30.0 };
    if t.max_fps > 0.0 { fps.min(t.max_fps) } else { fps }
}

/// True when a byte limit is a whole number of MiB (4chan counts in MiB: 4 MiB = 4 194 304).
/// A size limit as typed: "8", "8 MB", "7.5 MiB", "500 kB", "1.5 GB". A bare number is in MB,
/// or MiB with `mib`. `Ok(None)` for an empty field or "none" (the target's own limit).
pub fn parse_limit(text: &str, mib: bool) -> Result<Option<u64>, String> {
    let t = text.trim().to_ascii_lowercase().replace(',', ".");
    if t.is_empty() || t == "none" || t == "auto" {
        return Ok(None);
    }
    let split = t.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(t.len());
    let (num, unit) = (t[..split].trim(), t[split..].trim());
    let v: f64 = num.parse().map_err(|_| format!("{text} is not a size: try 8 MB or 4 MiB"))?;
    let k = match unit {
        "" if mib => 1024.0 * 1024.0,
        "" | "m" | "mb" => 1e6,
        "mib" | "mi" => 1024.0 * 1024.0,
        "k" | "kb" => 1e3,
        "kib" | "ki" => 1024.0,
        "g" | "gb" => 1e9,
        "gib" | "gi" => 1024.0 * 1024.0 * 1024.0,
        _ => return Err(format!("{unit} is not a unit: use MB, MiB, kB or GB")),
    };
    let bytes = (v * k).floor();
    if !(50_000.0..=100e9).contains(&bytes) {
        return Err("A limit between 50 kB and 100 GB, please".into());
    }
    Ok(Some(bytes as u64))
}

/// "8 MB", "4 MiB": a limit as the field shows it again.
pub fn limit_text(bytes: u64) -> String {
    if is_mib(bytes) || (bytes.is_multiple_of(1024) && !bytes.is_multiple_of(1000)) {
        crate::encode::trim_num(bytes as f64 / (1024.0 * 1024.0)) + " MiB"
    } else {
        crate::encode::trim_num(bytes as f64 / 1e6) + " MB"
    }
}

pub fn is_mib(bytes: u64) -> bool {
    bytes > 0 && bytes.is_multiple_of(1024 * 1024) && !bytes.is_multiple_of(1_000_000) && bytes < 1 << 30
}

/// A file size in the unit its limit is counted in: "3.72 MiB" under a MiB limit, else the
/// usual decimal "3.9 MB".
pub fn size_for_limit(bytes: u64, limit: u64) -> String {
    if is_mib(limit) { format!("{:.2} MiB", bytes as f64 / (1024.0 * 1024.0)) } else { crate::probe::size_label(bytes) }
}

/// The target's size limit: "10 MB", "4 MiB" (4chan counts in MiB), "2 GB", "no limit".
pub fn limit_label(t: &Target) -> String {
    let b = t.max_bytes;
    if b == 0 {
        "no limit".to_string()
    } else if is_mib(b) {
        format!("{} MiB", b >> 20)
    } else if b >= 1_000_000_000 {
        format!("{} GB", fmt_num((b as f64 / 1e8).round() / 10.0))
    } else if b.is_multiple_of(1_000_000) {
        format!("{} MB", b / 1_000_000)
    } else {
        format!("{} MB", fmt_num((b as f64 / 1e5).round() / 10.0))
    }
}

pub(crate) fn layout(t: &Target, i: &EstimateInput, ask: SizeAsk) -> Layout {
    let duration = i.duration.max(0.0);
    let fps = fps_for(t, i.fps);
    let (pw, ph) = if i.width == 0 || i.height == 0 { (1280, 720) } else { (i.width, i.height) };
    let (aw, ah) = ask.res.apply(pw, ph, ask.upscale);
    let (w, h) = fit_long_side(aw, ah, t.max_dim);
    let auto = ask.res == Resolution::Auto;
    let chosen = if auto { String::new() } else { ask.res.label() };
    let mut size_note = if (w, h) != (aw, ah) {
        format!("{}: {} takes up to {} px", size_name(w, h), t.name, t.max_dim)
    } else if !auto && ask.res != Resolution::Source && (aw, ah) == fit_long_side(pw, ph, 0) && ask.res.apply(pw, ph, true) != (aw, ah) {
        format!("Source size: {chosen} would scale it up")
    } else if auto {
        "Source size".to_string()
    } else {
        format!("{}, as chosen", size_name(w, h))
    };
    let audio_kbps = fit_audio(t, duration, audio_kbps_for(t, i.has_audio));
    let enc = t.encoder;
    let crf_bytes = |w: u32, h: u32, fps: f64, cap_bps: u64| {
        let mut bps = enc.crf_bpp(t.crf) * w as f64 * h as f64 * fps;
        if cap_bps > 0 {
            bps = bps.min(cap_bps as f64);
        }
        optimise::predict_bytes(bps as u64, audio_kbps, duration, &t.container)
    };
    let mut out = Layout {
        width: w,
        height: h,
        fps,
        video_bps: 0,
        cap_bps: 0,
        audio_kbps,
        crf: t.crf,
        level: enc.crf_level(t.crf),
        bytes: crf_bytes(w, h, fps, 0),
        warn: None,
        size_note: String::new(),
        content: None,
    };
    let limit = if t.max_bytes > 0 { limit_label(t) } else { String::new() };

    if t.max_bytes > 0 && enc == Encoder::Gif && auto {
        // A GIF has no bitrate to aim at: the largest size, then the highest frame rate, whose
        // estimate fits.
        let budget = t.max_bytes as f64 * optimise::AIM;
        let long = w.max(h);
        let mut sides: Vec<u32> = vec![long];
        sides.extend(GIF_SIDES.iter().copied().filter(|&s| s < long));
        let mut rates: Vec<f64> = vec![fps];
        rates.extend(GIF_RATES.iter().copied().filter(|&r| r < fps - 0.01));
        let tries: Vec<((u32, u32), f64)> = sides.iter().flat_map(|&s| rates.iter().map(move |&r| (fit_long_side(w, h, s), r))).collect();
        let fit = tries.iter().copied().find(|&((w, h), r)| (crf_bytes(w, h, r, 0) as f64) <= budget);
        let ((gw, gh), gr) = fit.unwrap_or(*tries.last().unwrap_or(&((w, h), fps)));
        (out.width, out.height, out.fps) = (gw, gh, gr);
        out.bytes = crf_bytes(gw, gh, gr, 0);
        size_note = match fit {
            Some(_) if (gw, gh) == (w, h) && (gr - rates[0]).abs() < 0.01 => format!("Full size fits in {limit}"),
            Some(_) => format!("{gw}×{gh} at {} fps to fit {limit}", fmt_num(gr)),
            None => format!("{gw}×{gh} at {} fps: the smallest, still too big", fmt_num(gr)),
        };
        if fit.is_none() {
            out.warn = Some("Too long for this target".into());
        }
    } else if t.max_bytes > 0 && enc != Encoder::Gif {
        let budget = optimise::video_bitrate(t.max_bytes, duration, audio_kbps, &t.container);
        let ceiling = |w: u32, h: u32| enc.ceiling_bpp() * w as f64 * h as f64 * fps;
        if budget as f64 >= ceiling(w, h) {
            out.cap_bps = budget;
            out.bytes = crf_bytes(w, h, fps, budget);
            if auto && size_note == "Source size" {
                size_note = format!("Full size: {limit} is plenty");
            }
        } else {
            let pick = if auto {
                let (p, found) = auto_size(enc, w, h, fps, budget);
                if size_note == "Source size" || p != (w, h) {
                    size_note = match (found, p == (w, h)) {
                        (true, true) => format!("Full size stays sharp in {limit}"),
                        (true, false) => format!("{} to stay sharp in {limit}", size_name(p.0, p.1)),
                        (false, _) => format!("{}, the smallest: still soft in {limit}", size_name(p.0, p.1)),
                    };
                }
                p
            } else {
                (w, h)
            };
            let r = budget as f64 / ceiling(pick.0, pick.1);
            out.width = pick.0;
            out.height = pick.1;
            out.video_bps = budget.max(1);
            out.level = match r {
                r if r >= 0.75 => 3,
                r if r >= 0.45 => 2,
                r if r >= 0.25 => 1,
                _ => 0,
            };
            out.bytes = optimise::predict_bytes(out.video_bps, audio_kbps, duration, &t.container);
            if out.level == 0 {
                // How long fits at a decent quality (good) at 360p, or the source if smaller.
                let (rw, rh) = if w.min(h) > 360 { with_short_side(w, h, 360) } else { (w, h) };
                let need = (0.45 * ceiling(rw, rh)) as u64;
                let secs = optimise::max_duration_for(t.max_bytes, need, audio_kbps, &t.container).floor();
                out.warn = Some(if secs >= 1.0 {
                    format!("Too long for this target: try ≤ {secs} s")
                } else {
                    "Too long for this target".to_string()
                });
            }
        }
        out.bytes = out.bytes.min(t.max_bytes);
    }
    out.size_note = size_note;
    if t.archive {
        if matches!(enc, Encoder::HevcNvenc | Encoder::HevcVt) {
            let (b, ..) = archive_nvenc_rate(out.width, out.height);
            out.bytes = optimise::predict_bytes(b, audio_kbps, duration, &t.container);
        }
        if t.opts.pad {
            let (cw, ch) = pad_canvas(out.width, out.height);
            if (cw, ch) != (out.width, out.height) {
                out.content = Some((out.width, out.height));
                (out.width, out.height) = (cw, ch);
                out.size_note = format!("{cw}×{ch}: {}×{} on black", out.content.unwrap().0, out.content.unwrap().1);
            }
        }
    }
    if crate::duration::over(t.max_duration, duration) {
        out.warn = Some(format!("Over the {} s limit", fmt_num(t.max_duration)));
    }
    out
}

fn fmt_num(x: f64) -> String {
    if (x - x.round()).abs() < 1e-9 { format!("{}", x.round() as i64) } else { format!("{x:.1}") }
}

fn rate_label(bps: u64) -> String {
    if bps >= 1_000_000 { format!("{:.1} Mb/s", bps as f64 / 1e6) } else { format!("{} kb/s", (bps as f64 / 1000.0).round() as u64) }
}

/// The size, quality and encoder settings a clip gets on a target (automatic size). Pure and
/// fast; the encoder uses the same plan.
pub fn estimate(t: &Target, i: &EstimateInput) -> Estimate {
    estimate_with(t, i, SizeAsk::default())
}

/// [`estimate`] with an output size asked for, exactly as `encode::plan` sees it.
pub fn estimate_with(t: &Target, i: &EstimateInput, ask: SizeAsk) -> Estimate {
    let l = layout(t, i, ask);
    let enc = t.encoder;
    let mut parts = vec![enc.label().to_string()];
    if enc == Encoder::Gif {
        parts.push(format!("{} fps", fmt_num((l.fps * 100.0).round() / 100.0)));
    } else if t.archive && matches!(enc, Encoder::HevcNvenc | Encoder::HevcVt) {
        parts.push(format!("{} VBR", rate_label(archive_nvenc_rate(l.width, l.height).0)));
    } else if t.archive && enc == Encoder::Av1Nvenc {
        parts.push("QP 25".into());
    } else if l.video_bps > 0 {
        parts.push(rate_label(l.video_bps));
    } else {
        parts.push(format!("CRF {}", l.crf));
    }
    if enc != Encoder::Gif {
        parts.push(if l.audio_kbps > 0 { format!("{} {}k", t.audio_codec().1, l.audio_kbps) } else { "no sound".into() });
    }
    let video_kbps = if l.video_bps > 0 {
        (l.video_bps / 1000) as u32
    } else {
        let bits = l.bytes as f64 * 8.0 / i.duration.max(0.001) - l.audio_kbps as f64 * 1000.0;
        (bits.max(0.0) / 1000.0) as u32
    };
    Estimate {
        bytes: l.bytes,
        width: l.width,
        height: l.height,
        fps: l.fps,
        video_kbps,
        audio_kbps: l.audio_kbps,
        level: l.level,
        quality: QUALITY[l.level as usize],
        warn: l.warn,
        detail: parts.join(" · "),
        sized: l.video_bps > 0,
        size_note: l.size_note,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn slow_levels_say_so() {
        assert!(ArchiveLevel::Max.hidden() && !ArchiveLevel::VeryHigh.hidden());
        assert!(ArchiveLevel::Standard.slowness().is_none() && ArchiveLevel::Max.slowness().is_some());
        // A measured placebo run: 87 s of 1080p took about 25 minutes.
        let m = ArchiveLevel::Max.eta(87.0, 1920, 1080) / 60.0;
        assert!((20.0..=30.0).contains(&m), "{m}");
    }

    #[test]
    fn typed_limits() {
        assert_eq!(parse_limit("8", false), Ok(Some(8_000_000)));
        assert_eq!(parse_limit("8", true), Ok(Some(8 << 20)));
        assert_eq!(parse_limit("7,5 MiB", false), Ok(Some(7_864_320)));
        assert_eq!(parse_limit(" 500 kB ", false), Ok(Some(500_000)));
        assert_eq!(parse_limit("1.5GB", false), Ok(Some(1_500_000_000)));
        assert_eq!(parse_limit("", false), Ok(None));
        assert!(parse_limit("8 parsecs", false).is_err() && parse_limit("x", false).is_err() && parse_limit("1 kB", false).is_err());
        assert_eq!(limit_text(8 << 20), "8 MiB");
        assert_eq!(limit_text(7_500_000), "7.5 MB");
        let t = find(&builtin(), "mp4-best").unwrap().with_limit(Some(8_000_000));
        assert_eq!((t.max_bytes, t.variant.as_str()), (8_000_000, "8 MB · your limit"));
        assert_eq!(find(&builtin(), "lossless-cut").unwrap().with_limit(Some(8_000_000)).max_bytes, 0);
    }

    use super::*;

    const IDS: [&str; 10] = [
        "4chan-tv",
        "4chan-gif",
        "4chan-wsg",
        "4chan-b",
        "discord-free",
        "discord-nitro",
        "telegram",
        "mp4-best",
        "webm-small",
        "gif-hq",
    ];

    #[test]
    fn encoders_this_ffmpeg_has() {
        let listing = "Encoders:\n V..... = Video\n ------\n V....D libx264              libx264 H.264\n V....D libaom-av1           libaom AV1 (codec av1)\n A....D aac                  AAC\n";
        let set = EncoderSet::parse(listing);
        assert!(set.has(Encoder::X264) && set.has(Encoder::AomAv1) && set.has(Encoder::Gif));
        assert!(!set.has(Encoder::SvtAv1) && !set.has(Encoder::X265));
        let all = builtin();
        // No SVT-AV1: the AV1 preset falls back to libaom in the same container.
        let av1 = find(&all, "archive-av1").unwrap();
        let u = set.usable(av1).unwrap();
        assert_eq!((u.encoder, u.container.as_str()), (Encoder::AomAv1, "mp4"));
        let webm = av1.with_format_text(Some("svtav1"));
        assert_eq!(set.usable(&webm).unwrap().container, "webm");
        // No HEVC at all: an error that names the encoder.
        let hevc = find(&all, "hevc-small").unwrap();
        assert!(set.usable(hevc).unwrap_err().contains("libx265"));
        // What it has is used as it is.
        let d = find(&all, "discord-free").unwrap();
        assert_eq!(&set.usable(d).unwrap(), d);
    }

    #[test]
    fn builtins_parse_and_are_sane() {
        let all = builtin();
        for id in IDS {
            let t = find(&all, id).unwrap_or_else(|| panic!("missing {id}"));
            assert!(!t.name.is_empty() && !t.variant.is_empty() && !t.badge.is_empty(), "{id}");
            assert!(GROUPS.iter().any(|g| g.0 == t.group), "{id}");
            assert!(t.color.starts_with('#') && t.color.len() == 7, "{id}");
            assert!(t.verified == "unverified" || (t.verified.len() == 7 && t.verified.as_bytes()[4] == b'-'), "{id}");
            if t.audio == AudioRule::Forbidden {
                assert_eq!(t.audio_bitrate, 0, "{id}");
            }
        }
        let ids: Vec<_> = all.iter().map(|t| t.id.as_str()).collect();
        let mut dedup = ids.clone();
        dedup.sort();
        dedup.dedup();
        assert_eq!(ids.len(), dedup.len(), "duplicate ids");
        let tv = find(&all, "4chan-tv").unwrap();
        assert_eq!((tv.encoder, tv.audio, tv.max_duration), (Encoder::Vp9, AudioRule::Forbidden, 120.0));
        assert_eq!(find(&all, "4chan-wsg").unwrap().max_bytes, 6 * 1024 * 1024);
        // No preset is VP8 any more: it is only a "More" format.
        assert!(all.iter().all(|t| t.encoder != Encoder::Vp8));
        for t in all.iter().filter(|t| t.group == "4chan") {
            assert!(!t.board.is_empty() && t.verified != "unverified", "{}", t.id);
            assert_eq!((t.encoder, t.container.as_str()), (Encoder::Vp9, "webm"), "{}", t.id);
            let f: Vec<(String, bool)> = t.all_formats().iter().map(|(f, more)| (f.id(), *more)).collect();
            assert_eq!(f, [("vp9".to_string(), false), ("x264".to_string(), false), ("vp8".to_string(), true)], "{}", t.id);
            assert!(t.variant.contains("MiB") && !t.variant.contains('{'), "{}", t.variant);
        }
        assert_eq!(find(&all, "4chan-b").unwrap().variant, "2 MiB · no sound");
        // The old /bant/ preset is the /b/ one (same limits).
        assert_eq!(find(&all, "4chan-bant").unwrap().id, "4chan-b");
        assert_eq!(find(&all, "4chan-tv").unwrap().variant, "most boards · 4 MiB · no sound");
        assert_eq!(find(&all, "4chan-gif").unwrap().variant, "4 MiB · sound · 5 min");
        // Groups come in their order, and the file keeps them together.
        let order: Vec<usize> = all.iter().map(|t| GROUPS.iter().position(|g| g.0 == t.group).unwrap()).collect();
        assert!(order.windows(2).all(|w| w[0] <= w[1]), "{order:?}");
        // Archive HEVC offers no AV1 format; Archive AV1 does.
        assert!(find(&all, "archive-hevc").unwrap().all_formats().iter().all(|(f, _)| f.encoder.codec() == Codec::Hevc));
        assert_eq!(group_id("imageboard"), "4chan");
        assert_eq!(find(&all, "gif-hq").unwrap().container, "gif");
        assert_eq!(find(&all, "mp4-best").unwrap().max_bytes, 0);
    }

    /// On macOS the card's formats are VideoToolbox's; AV1 on the card has no Mac twin.
    #[test]
    fn card_formats_on_a_mac() {
        assert_eq!(Encoder::H264Nvenc.on_system(true), Some(Encoder::H264Vt));
        assert_eq!(Encoder::HevcNvenc.on_system(true), Some(Encoder::HevcVt));
        assert_eq!(Encoder::Av1Nvenc.on_system(true), None);
        assert_eq!(Encoder::X264.on_system(true), Some(Encoder::X264));
        assert!(Encoder::ALL.iter().all(|e| e.on_system(false) == Some(*e) && Encoder::from_id(e.id()) == Some(*e)));
        assert!(Encoder::H264Vt.is_hardware() && !Encoder::H264Vt.is_nvenc() && !Encoder::HevcVt.two_pass());
        assert_eq!((Encoder::HevcVt.codec(), Encoder::HevcVt.containers()), (Codec::Hevc, &["mp4"][..]));
        let set = EncoderSet::of(&["libx264", "h264_videotoolbox"]);
        assert!(set.has(Encoder::H264Vt) && !set.has(Encoder::HevcVt));
        // A target that offers AV1 on the card still loads on a Mac, without that format.
        assert_eq!(Format::parse_on("av1_nvenc:mp4", true), None);
        assert!(Format::parse_on("av1_nvenc:mp4", false).is_some());
        assert!(find(&builtin(), "av1-10mb").unwrap().all_formats().iter().all(|(f, _)| f.encoder.on_this_system() == Some(f.encoder)));
    }

    #[test]
    #[cfg_attr(target_os = "macos", ignore = "the NVENC formats are VideoToolbox's on macOS")]
    fn formats_of_a_target() {
        let all = builtin();
        let gif = find(&all, "4chan-gif").unwrap();
        // MP4 on 4chan is H.264 + AAC, with the board's limits and sound rule.
        let mp4 = gif.with_format(gif.find_format("mp4").unwrap());
        assert_eq!((mp4.encoder, mp4.container.as_str(), mp4.audio_codec().0), (Encoder::X264, "mp4", "aac"));
        assert_eq!((mp4.max_bytes, mp4.max_duration, mp4.audio, mp4.id.as_str()), (gif.max_bytes, gif.max_duration, gif.audio, "4chan-gif"));
        // The quality carries over: VP9 31 is about H.264 23, and VP8 10.
        assert_eq!(mp4.crf, 23);
        let vp8 = gif.with_format_text(Some("vp8"));
        assert_eq!((vp8.encoder, vp8.crf, vp8.audio_codec().0), (Encoder::Vp8, 10, "libvorbis"));
        assert_eq!(gif.audio_codec().0, "libopus");
        assert_eq!(gif.find_format("x264"), gif.find_format("MP4"));
        assert_eq!(gif.find_format("webm"), Some(gif.default_format()));
        assert_eq!(gif.find_format("gif"), None);
        // A format the target does not offer leaves it as it is.
        assert_eq!(&gif.with_format_text(Some("gif")), gif);
        assert_eq!(&gif.with_format_text(None), gif);
        // Labels: sound only where the board takes it.
        assert_eq!(gif.default_format().label(true), "WebM · VP9 + Opus");
        assert_eq!(mp4.default_format().label(true), "MP4 · H.264 + AAC");
        assert_eq!(mp4.default_format().label(false), "MP4 · H.264");
        assert_eq!(Format::parse("x264:webm"), None);
        assert_eq!(Format::parse("vp9").unwrap().id(), "vp9");
        // /tv/ as MP4 has no sound either.
        let tv = find(&all, "4chan-tv").unwrap().with_format_text(Some("mp4"));
        let e = estimate(&tv, &input(10.0, 1280, 720, true));
        assert_eq!(e.audio_kbps, 0);
        assert!(e.detail.starts_with("H.264") && e.detail.ends_with("no sound"), "{}", e.detail);
        // Discord offers H.264 on the card, HEVC and AV1 only under "More"; one-format targets show no choice.
        let d = find(&all, "discord-free").unwrap().all_formats();
        assert_eq!(d.iter().map(|(f, more)| (f.id(), *more)).collect::<Vec<_>>(), [("x264".to_string(), false), ("h264_nvenc".to_string(), true), ("x265".to_string(), true), ("hevc_nvenc".to_string(), true), ("svtav1:mp4".to_string(), true)]);
        assert!(all.iter().any(|t| t.all_formats().len() == 1));
    }

    #[test]
    fn old_ids_find_their_target() {
        let all = builtin();
        assert_eq!(find(&all, "4chan-gif-vp9").map(|t| t.id.as_str()), Some("4chan-gif"));
        assert_eq!(canonical("4chan-gif-vp8"), ("4chan-gif", Some("vp8")));
        assert_eq!(canonical("discord-free"), ("discord-free", None));
        assert_eq!(canonical("av1-small"), ("archive-av1", Some("svtav1")));
    }

    #[test]
    fn limits_in_their_own_unit() {
        let all = builtin();
        assert_eq!(limit_label(find(&all, "4chan-wsg").unwrap()), "6 MiB");
        assert_eq!(limit_label(find(&all, "discord-free").unwrap()), "10 MB");
        assert_eq!(limit_label(find(&all, "mp4-best").unwrap()), "no limit");
        assert_eq!(size_for_limit(3_900_000, 4 << 20), "3.72 MiB");
        assert_eq!(size_for_limit(3_900_000, 10_000_000), "3.9 MB");
        assert!(is_mib(4 << 20) && !is_mib(10_000_000) && !is_mib(0));
    }

    #[test]
    fn parse_rejects_bad_files() {
        assert!(parse("schema = 2").is_err());
        assert!(parse("nope").is_err());
        assert_eq!(parse("schema = 1").unwrap(), vec![]);
        let bad = "schema = 1\n[[target]]\nid = \"x\"\nencoder = \"vp9\"\ncontainer = \"mp4\"\naudio = \"forbidden\"";
        assert!(parse(bad).unwrap_err().contains("webm"));
        let bad = "schema = 1\n[[target]]\nid = \"x\"\nencoder = \"vp9\"\ncontainer = \"webm\"\naudio = \"forbidden\"\nformats = [\"h265\"]";
        assert!(parse(bad).unwrap_err().contains("not a format"));
        let ok = "schema = 1\n[[target]]\nid = \"x\"\nencoder = \"vp9\"\ncontainer = \"webm\"\naudio = \"forbidden\"\nmax_bytes = 150000";
        assert_eq!(parse(ok).unwrap()[0].max_bytes, 150_000);
    }

    #[test]
    fn user_files_override_and_add() {
        let dir = std::env::temp_dir().join(format!("hasami-targets-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("targets")).unwrap();
        let text = "schema = 1\n[[target]]\nid = \"discord-free\"\nname = \"Mine\"\nencoder = \"x264\"\ncontainer = \"mp4\"\naudio_bitrate = 96\naudio_channels = 2\n\n[[target]]\nid = \"tiny\"\nencoder = \"vp9\"\ncontainer = \"webm\"\naudio = \"forbidden\"\n";
        std::fs::write(dir.join("targets/a.toml"), text).unwrap();
        std::fs::write(dir.join("targets/broken.toml"), "schema = [").unwrap();
        let all = load(&dir);
        assert_eq!(all.len(), builtin().len() + 1);
        assert_eq!(find(&all, "discord-free").unwrap().name, "Mine");
        assert_eq!(all.iter().position(|t| t.id == "discord-free"), builtin().iter().position(|t| t.id == "discord-free"));
        assert!(find(&all, "tiny").is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn input(duration: f64, w: u32, h: u32, has_audio: bool) -> EstimateInput {
        EstimateInput { duration, width: w, height: h, fps: 30.0, has_audio }
    }

    #[test]
    fn short_clip_on_discord_is_great_at_source_size() {
        let all = builtin();
        let e = estimate(find(&all, "discord-free").unwrap(), &input(5.0, 1920, 1080, true));
        assert_eq!((e.width, e.height), (1920, 1080));
        assert!(e.level >= 3, "{e:?}");
        assert!(!e.sized);
        assert!(e.bytes < 20_000_000);
        assert_eq!(e.audio_kbps, 128);
        assert_eq!(e.warn, None);
        assert_eq!(e.detail, "H.264 · CRF 21 · AAC 128k");
    }

    #[test]
    fn long_clip_on_small_target_downscales_and_warns() {
        let all = builtin();
        let t = find(&all, "webm-small").unwrap();
        let e = estimate(t, &input(300.0, 1920, 1080, true));
        assert!(e.sized);
        assert!(e.height < 720, "{e:?}");
        assert!(e.width.is_multiple_of(2) && e.height.is_multiple_of(2));
        assert!(e.bytes <= t.max_bytes);
        assert!(e.warn.as_deref().is_some_and(|w| w.starts_with("Too long for this target: try ≤")), "{e:?}");
        assert_eq!(e.level, 0);
        assert_eq!(e.quality, "poor");
        // The sound steps down to leave the picture some room.
        assert!(e.detail.starts_with("VP9 · ") && e.detail.ends_with("Opus 32k"), "{}", e.detail);
    }

    #[test]
    fn audio_steps_down_on_a_tight_budget() {
        let d = find(&builtin(), "discord-free").unwrap().clone();
        assert_eq!(fit_audio(&d, 30.0, 128), 128);
        // Ten minutes in 10 MB: 128 kb/s of sound alone is almost all of it.
        let k = fit_audio(&d, 600.0, 128);
        assert!((32..128).contains(&k), "{k}");
        assert!(optimise::video_bitrate(d.max_bytes, 600.0, k, &d.container) >= 2 * k as u64 * 1000);
        assert_eq!(fit_audio(&d, 6000.0, 128), 32);
        let e = estimate_with(&d, &EstimateInput { duration: 600.0, width: 1280, height: 720, fps: 30.0, has_audio: true }, SizeAsk::default());
        assert_eq!(e.audio_kbps, k);
    }

    #[test]
    fn over_max_duration_warns() {
        let all = builtin();
        let e = estimate(find(&all, "4chan-tv").unwrap(), &input(150.0, 1280, 720, true));
        assert_eq!(e.warn.as_deref(), Some("Over the 120 s limit"));
    }

    #[test]
    fn forbidden_audio_and_caps() {
        let all = builtin();
        let e = estimate(find(&all, "4chan-tv").unwrap(), &input(10.0, 1280, 720, true));
        assert_eq!(e.audio_kbps, 0);
        assert!(e.detail.ends_with("no sound"));
        let g = estimate(find(&all, "gif-hq").unwrap(), &EstimateInput { duration: 3.0, width: 1920, height: 1080, fps: 60.0, has_audio: true });
        assert_eq!((g.width, g.height, g.fps, g.audio_kbps), (480, 270, 15.0, 0));
        assert_eq!(g.detail, "GIF · 15 fps");
        // A clip's own cap wins when smaller.
        let c = estimate_with(find(&all, "mp4-best").unwrap(), &input(3.0, 1920, 1080, false), SizeAsk { res: Resolution::Short(720), upscale: false });
        assert_eq!((c.width, c.height, c.audio_kbps), (1280, 720, 0));
        // Odd sizes become even.
        let o = estimate(find(&all, "mp4-best").unwrap(), &input(3.0, 641, 359, false));
        assert!(o.width.is_multiple_of(2) && o.height.is_multiple_of(2));
    }

    #[test]
    fn mid_budget_uses_two_pass_at_source_size() {
        let all = builtin();
        let t = find(&all, "4chan-gif").unwrap();
        let e = estimate(t, &input(30.0, 1280, 720, true));
        assert!(e.sized);
        assert!(e.bytes <= t.max_bytes && e.bytes as f64 > 0.9 * t.max_bytes as f64);
        assert!(e.detail.contains("Mb/s") || e.detail.contains("kb/s"));
    }

    #[test]
    fn auto_size_keeps_the_largest_sharp_size() {
        let all = builtin();
        let d = find(&all, "discord-free").unwrap();
        let at = |secs: f64| estimate(d, &input(secs, 1920, 1080, true));
        // Short: full size, the budget is plenty.
        let e = at(5.0);
        assert_eq!((e.width, e.height), (1920, 1080));
        assert_eq!(e.size_note, "Full size: 10 MB is plenty");
        let mut gb = d.clone();
        gb.max_bytes = 2_000_000_000;
        assert_eq!(limit_label(&gb), "2 GB");
        gb.max_bytes = 3_500_000;
        assert_eq!(limit_label(&gb), "3.5 MB");
        // Longer clips step down the ladder, and say why.
        let e = at(30.0);
        assert_eq!((e.width, e.height), (1280, 720), "{e:?}");
        assert_eq!(e.size_note, "720p to stay sharp in 10 MB");
        let e = at(60.0);
        assert_eq!((e.width, e.height), (960, 540), "{e:?}");
        let e = at(180.0);
        assert!(e.height <= 360, "{e:?}");
        // The size never grows as the clip gets longer, and the floor holds where it can.
        let mut last = u32::MAX;
        for secs in [2.0, 10.0, 20.0, 40.0, 80.0, 160.0, 320.0, 640.0] {
            let e = at(secs);
            assert!(e.height <= last, "{secs}: {e:?}");
            last = e.height;
            assert!(e.bytes <= d.max_bytes);
            if !e.size_note.contains("smallest") && e.sized {
                assert!(e.video_kbps as f64 * 1000.0 >= quality_floor_bps(d.encoder, e.width, e.height, e.fps) * 0.999, "{secs}: {e:?}");
            }
        }
        // Vertical video steps down by its shorter side too.
        let v = estimate(d, &input(30.0, 1080, 1920, true));
        assert_eq!((v.width, v.height), (720, 1280));
        // A fixed size is kept, even when it will look soft.
        let f = estimate_with(d, &input(60.0, 1920, 1080, true), SizeAsk { res: Resolution::Short(1080), upscale: false });
        assert_eq!((f.width, f.height), (1920, 1080));
        assert_eq!(f.size_note, "1080p, as chosen");
        assert!(f.level < at(60.0).level || f.level <= 1, "{f:?}");
        // Never up, unless allowed; the target's own cap always wins.
        let u = estimate_with(d, &input(5.0, 1280, 720, true), SizeAsk { res: Resolution::Short(1080), upscale: false });
        assert_eq!((u.width, u.height), (1280, 720));
        assert_eq!(u.size_note, "Source size: 1080p would scale it up");
        let u = estimate_with(d, &input(5.0, 1280, 720, true), SizeAsk { res: Resolution::Short(1080), upscale: true });
        assert_eq!((u.width, u.height), (1920, 1080));
        let k = estimate_with(d, &input(5.0, 3840, 2160, true), SizeAsk { res: Resolution::Source, upscale: false });
        assert_eq!((k.width, k.height), (1920, 1080));
        assert_eq!(k.size_note, "1080p: Discord takes up to 1920 px");
        // Without a size budget Auto is the source.
        let b = estimate(find(&all, "mp4-best").unwrap(), &input(600.0, 1920, 1080, true));
        assert_eq!((b.width, b.height, b.size_note.as_str()), (1920, 1080, "Source size"));
    }

    #[test]
    fn auto_size_for_a_gif_on_a_budget_lowers_size_then_fps() {
        let mut g = find(&builtin(), "gif-hq").unwrap().clone();
        g.max_bytes = 2_000_000;
        let e = estimate(&g, &EstimateInput { duration: 2.0, width: 1920, height: 1080, fps: 30.0, has_audio: false });
        assert_eq!((e.width, e.height, e.fps), (480, 270, 15.0));
        assert_eq!(e.size_note, "Full size fits in 2 MB");
        let e = estimate(&g, &EstimateInput { duration: 8.0, width: 1920, height: 1080, fps: 30.0, has_audio: false });
        // The frame rate goes first (a GIF at 12 or 10 fps still reads well), then the size.
        assert!((e.width, e.fps) == (480, 12.0) && e.bytes <= g.max_bytes, "{e:?}");
        let e = estimate(&g, &EstimateInput { duration: 14.0, width: 1920, height: 1080, fps: 30.0, has_audio: false });
        assert!(e.width < 480 && e.bytes <= g.max_bytes, "{e:?}");
        assert!(e.size_note.ends_with("to fit 2 MB"), "{}", e.size_note);
        let e = estimate(&g, &EstimateInput { duration: 120.0, width: 1920, height: 1080, fps: 30.0, has_audio: false });
        assert_eq!((e.width, e.fps), (240, 10.0));
        assert!(e.warn.is_some());
    }

    #[test]
    fn estimate_is_fast() {
        let all = builtin();
        let t = find(&all, "webm-small").unwrap();
        let start = std::time::Instant::now();
        for i in 0..1000 {
            let _ = estimate(t, &input(1.0 + i as f64, 1920, 1080, true));
        }
        assert!(start.elapsed().as_millis() < 200);
    }
}
