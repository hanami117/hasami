//! The ffmpeg command builder: one clip, or several clips joined into one file, encoded for a
//! target. Pure: it only writes the filtergraph script into the work folder.
//!
//! Cuts use input seeking (`-ss START -t LEN -i SRC`), which is frame-accurate when re-encoding.
//! Each clip's chain is: reset timestamps, crop, rotate/flip, speed, fps, fades, then scale to
//! the plan size (letterboxed for sequences), the plan fps, and the pixel format. Clips without
//! sound get silence (`anullsrc`) when the output has audio, so `concat` lines up.
//!
//! A soundtrack ([`Soundtrack`]) is one more input after the clips (`-stream_loop -1` to
//! loop, `-ss` for its offset): per clip it replaces or mixes into the clip's sound, and
//! one under a whole sequence or grid (`under`) does the same to the joined sound. It is
//! never sped up or slowed down with the clip.
//!
//! The graph goes in a script file passed with `-/filter_complex FILE` (ffmpeg ≥ 7; the old
//! `-filter_complex_script` is gone in ffmpeg 8+).

use std::path::{Path, PathBuf};

use crate::grid::{self, Audio, GridSpec, Length};
use crate::project::{DubMode, Filters, Soundtrack};
use crate::sequence::{Joins, SizeMatch};
use crate::probe::Hdr;
use crate::tracks::{SubBurn, SubKind};
use crate::targets::{self, Encoder, EstimateInput, Target};

#[derive(Clone, Debug, PartialEq)]
pub struct ClipJob {
    pub source: PathBuf,
    /// Seconds of the source.
    pub start: f64,
    pub end: f64,
    pub speed: f64,
    pub mute: bool,
    pub volume: f64,
    pub src_width: u32,
    pub src_height: u32,
    pub src_fps: f64,
    pub src_has_audio: bool,
    /// `filters.size` is the size this clip is exported at (the app puts the export's there
    /// when the clip has none of its own); `upscale` lets it go above the picture's size.
    pub filters: Filters,
    pub upscale: bool,
    /// For the file name.
    pub label: String,
    /// The sound track used (`a:N`).
    pub audio_track: u32,
    /// Subtitles drawn into the picture.
    pub subs: Option<SubBurn>,
    /// The source is HDR: tone mapped to SDR, unless the target keeps it ([`kept_hdr`]).
    pub hdr: Option<Hdr>,
    /// An external sound under this clip.
    pub soundtrack: Option<Soundtrack>,
}

impl ClipJob {
    fn speed(&self) -> f64 {
        if self.speed > 0.0 { self.speed } else { 1.0 }
    }

    /// Source seconds.
    pub fn src_len(&self) -> f64 {
        (self.end - self.start).max(0.0)
    }

    /// Output seconds (after speed).
    pub fn out_len(&self) -> f64 {
        self.src_len() / self.speed().max(0.01)
    }

    /// The crop in pixels: (w, h, x, y), even sizes. `None` when not cropped.
    pub fn crop_px(&self) -> Option<(u32, u32, u32, u32)> {
        let c = self.filters.crop.filter(|c| !c.is_full())?.clamped();
        let (sw, sh) = (self.src_width.max(2) as f64, self.src_height.max(2) as f64);
        let w = ((c.w * sw / 2.0).round() as u32 * 2).clamp(2, sw as u32 & !1);
        let h = ((c.h * sh / 2.0).round() as u32 * 2).clamp(2, sh as u32 & !1);
        let x = ((c.x * sw).round() as u32).min(sw as u32 - w);
        let y = ((c.y * sh).round() as u32).min(sh as u32 - h);
        Some((w, h, x, y))
    }

    /// After crop and rotate, before target scaling.
    pub fn out_size(&self) -> (u32, u32) {
        let (w, h) = match self.crop_px() {
            Some((w, h, _, _)) => (w, h),
            None => (self.src_width, self.src_height),
        };
        if matches!(self.filters.rotate % 360, 90 | 270) { (h, w) } else { (w, h) }
    }

    /// The source has sound and the clip is not muted.
    pub fn has_audio(&self) -> bool {
        self.src_has_audio && !self.mute
    }

    /// Something is heard in this clip: its own sound or a soundtrack.
    pub fn heard(&self) -> bool {
        self.has_audio() || self.soundtrack.is_some()
    }

    /// The clip's own sound reaches the output (a soundtrack in Replace drops it).
    fn own_heard(&self) -> bool {
        self.has_audio() && self.soundtrack.as_ref().is_none_or(|st| st.mode == DubMode::Mix)
    }

    /// Frames per second after the clip's own fps filter.
    pub fn fps(&self) -> f64 {
        match self.filters.fps {
            Some(f) if f > 0.0 => f,
            _ if self.src_fps > 0.0 => self.src_fps,
            _ => 30.0,
        }
    }
}

/// Up to 2 decimals, no trailing zeros: `7.5`, `8`.
pub fn trim_num(x: f64) -> String {
    num((x * 100.0).round() / 100.0)
}

/// A number for ffmpeg: up to 6 decimals, no trailing zeros.
fn num(x: f64) -> String {
    let s = format!("{x:.6}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.to_string() }
}

/// A frame rate, exact for the NTSC rates (29.97 → 30000/1001).
fn fps_str(f: f64) -> String {
    for base in [24.0, 30.0, 48.0, 60.0, 120.0] {
        if (f - base * 1000.0 / 1001.0).abs() < 0.005 {
            return format!("{}/1001", base as u32 * 1000);
        }
    }
    num((f * 1000.0).round() / 1000.0)
}

/// The video filter chain for one clip WITHOUT trimming and target scaling: crop,
/// transpose/flip, setpts for speed, fps, fades. Also used by the app to preview filters in mpv
/// (lavfi syntax). Empty string when nothing to do.
pub fn video_filters(c: &ClipJob) -> String {
    [video_geometry(c), video_timing(c)].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(",")
}

/// The part of [`video_filters`] that shapes the picture: crop, turn, mirrors.
pub fn video_geometry(c: &ClipJob) -> String {
    let f = &c.filters;
    let mut v: Vec<String> = vec![];
    if let Some((w, h, x, y)) = c.crop_px() {
        v.push(format!("crop={w}:{h}:{x}:{y}"));
    }
    match f.rotate % 360 {
        90 => v.push("transpose=clock".into()),
        180 => v.push("hflip,vflip".into()),
        270 => v.push("transpose=cclock".into()),
        _ => {}
    }
    if f.hflip {
        v.push("hflip".into());
    }
    if f.vflip {
        v.push("vflip".into());
    }
    v.join(",")
}

/// The part of [`video_filters`] that works on time: speed, frame rate, fades.
pub fn video_timing(c: &ClipJob) -> String {
    let f = &c.filters;
    let mut v: Vec<String> = vec![];
    let speed = c.speed();
    if (speed - 1.0).abs() > 1e-6 {
        v.push(format!("setpts=PTS/{}", num(speed)));
    }
    match f.fps {
        Some(fps) if fps > 0.0 => v.push(format!("fps={}", fps_str(fps))),
        _ if (speed - 1.0).abs() > 1e-6 && c.src_fps > 0.0 => v.push(format!("fps={}", fps_str(c.src_fps))),
        _ => {}
    }
    let len = c.out_len();
    if f.fade_in > 0.0 {
        v.push(format!("fade=t=in:st=0:d={}", num(f.fade_in.min(len))));
    }
    if f.fade_out > 0.0 {
        let d = f.fade_out.min(len);
        v.push(format!("fade=t=out:st={}:d={}", num(len - d), num(d)));
    }
    v.join(",")
}

/// `atempo` steps for a speed: each in 0.5–2 (0.25 → 0.5, 0.5).
fn atempo(speed: f64) -> Vec<String> {
    let mut s = speed.clamp(0.25, 4.0);
    let mut out = vec![];
    while s < 0.5 - 1e-9 {
        out.push("atempo=0.5".to_string());
        s /= 0.5;
    }
    while s > 2.0 + 1e-9 {
        out.push("atempo=2".to_string());
        s /= 2.0;
    }
    if (s - 1.0).abs() > 1e-6 {
        out.push(format!("atempo={}", num(s)));
    }
    out
}

/// The audio filter chain for one clip: atempo for speed (0.25–4×), volume, fades. Empty
/// string when nothing to do.
pub fn audio_filters(c: &ClipJob) -> String {
    let f = &c.filters;
    let mut a = atempo(c.speed());
    if c.volume >= 0.0 && (c.volume - 1.0).abs() > 1e-6 {
        a.push(format!("volume={}", num(c.volume)));
    }
    let len = c.out_len();
    if f.fade_in > 0.0 {
        a.push(format!("afade=t=in:st=0:d={}", num(f.fade_in.min(len))));
    }
    if f.fade_out > 0.0 {
        let d = f.fade_out.min(len);
        a.push(format!("afade=t=out:st={}:d={}", num(len - d), num(d)));
    }
    a.join(",")
}

/// The target writes sound at all: never a GIF or an APNG, nor a target that forbids it. A
/// soundtrack is left out of the others.
pub fn takes_sound(t: &Target) -> bool {
    !t.encoder.is_image() && targets::audio_kbps_for(t, true) > 0
}

/// `aformat` to the graph's common sound: 48 kHz float, the target's channels.
fn aformat(layout: &str) -> String {
    format!("aformat=sample_fmts=fltp:sample_rates=48000:channel_layouts={layout}")
}

/// The argv that reads a soundtrack: looped when asked (each round from the file's start),
/// from its offset. The graph cuts it to length, so it has no `-t`.
pub fn soundtrack_input(st: &Soundtrack) -> Vec<String> {
    let mut a = vec![];
    if st.repeat {
        a.extend([s("-stream_loop"), s("-1")]);
    }
    if st.offset > 0.0 {
        a.extend([s("-ss"), num(st.offset)]);
    }
    a.extend([s("-i"), st.path.to_string_lossy().into_owned()]);
    a
}

/// The soundtracks an argv reads after its clip inputs, in order: each input clip's own,
/// then the one under the whole output.
fn soundtracks<'a>(inputs: &'a [ClipJob], under: Option<&'a Soundtrack>) -> Vec<&'a Soundtrack> {
    inputs.iter().filter_map(|c| c.soundtrack.as_ref()).chain(under).collect()
}

/// The input index of input clip `k`'s soundtrack ([`soundtracks`]' order).
fn soundtrack_at(inputs: &[ClipJob], k: usize) -> usize {
    inputs.len() + inputs[..k].iter().filter(|c| c.soundtrack.is_some()).count()
}

/// The input index of the soundtrack under the whole output.
fn under_at(inputs: &[ClipJob]) -> usize {
    inputs.len() + inputs.iter().filter(|c| c.soundtrack.is_some()).count()
}

/// The soundtrack read from input `n`, `len` output seconds long: from its start (the input
/// is already at its offset), its volume times its mix weight, its delay, silence after its
/// end, then the fades.
fn soundtrack_chain(n: usize, st: &Soundtrack, len: f64, fade_in: f64, fade_out: f64, layout: &str) -> String {
    let mut a = vec![format!("[{n}:a:{}]asetpts=PTS-STARTPTS", st.track), "aresample=48000".into(), aformat(layout)];
    let gain = st.volume.max(0.0) * st.weights().1;
    if (gain - 1.0).abs() > 1e-6 {
        a.push(format!("volume={}", num(gain)));
    }
    if st.delay > 0.0 {
        a.push(format!("adelay=delays={}:all=1", (st.delay * 1000.0).round() as u64));
    }
    a.push(format!("apad,atrim=duration={}", num(len)));
    if fade_in > 0.0 {
        a.push(format!("afade=t=in:st=0:d={}", num(fade_in.min(len))));
    }
    if fade_out > 0.0 {
        let d = fade_out.min(len);
        a.push(format!("afade=t=out:st={}:d={}", num(len - d), num(d)));
    }
    a.join(",")
}

/// The format of the preview's sound files ([`preview_audio_args`], [`silence_args`]): one
/// format, so mpv can join them in one EDL track.
const PREVIEW_AUDIO: [&str; 8] = ["-c:a", "flac", "-sample_fmt", "s16", "-ar", "48000", "-ac", "2"];

/// ffmpeg argv that writes the clip's finished sound (its own and its soundtrack, as the
/// export makes it) for the preview, on the source's clock: stretched back by the clip's
/// speed, since mpv plays the clip at that speed. The graph goes to `work_dir/preview-audio.txt`.
pub fn preview_audio_args(c: &ClipJob, work_dir: &Path, out: &Path) -> Result<Vec<String>, String> {
    let inputs = std::slice::from_ref(c);
    let mut lines = clip_audio(inputs, 0, "stereo", "mixed");
    let back = atempo(1.0 / c.speed());
    lines.push(if back.is_empty() { "[mixed]anull[pa]".into() } else { format!("[mixed]{}[pa]", back.join(",")) });
    let script = work_dir.join("preview-audio.txt");
    std::fs::write(&script, lines.join(";\n") + "\n").map_err(|e| format!("Can't write the filter script: {e}"))?;
    let mut a: Vec<String> = ["-hide_banner", "-nostdin", "-loglevel", "error", "-y"].map(s).to_vec();
    a.extend([s("-ss"), num(c.start.max(0.0)), s("-t"), num(c.src_len()), s("-i"), c.source.to_string_lossy().into_owned()]);
    for st in soundtracks(inputs, None) {
        a.extend(soundtrack_input(st));
    }
    a.extend([s("-/filter_complex"), script.to_string_lossy().into_owned(), s("-map"), s("[pa]"), s("-vn")]);
    a.extend(PREVIEW_AUDIO.map(s));
    a.extend([s("-f"), s("flac"), out.to_string_lossy().into_owned()]);
    Ok(a)
}

/// ffmpeg argv that writes `secs` of silence in the preview's sound format.
pub fn silence_args(secs: f64, out: &Path) -> Vec<String> {
    let mut a: Vec<String> = ["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo", "-t"].map(s).to_vec();
    a.push(num(secs));
    a.extend(PREVIEW_AUDIO.map(s));
    a.extend([s("-f"), s("flac"), out.to_string_lossy().into_owned()]);
    a
}

/// `[x][y]` mixed at full level, kept under 0 dBFS, exactly `len` seconds, into `[out]`.
fn mix2(x: &str, y: &str, len: f64, out: &str) -> String {
    format!("[{x}][{y}]amix=inputs=2:duration=longest:dropout_transition=0:normalize=0,alimiter=limit=0.95:level=0,apad,atrim=duration={}[{out}]", num(len))
}

/// The lines that make input clip `k`'s sound `[out]`, `c.out_len()` seconds: its own sound
/// (speed, volume, fades), its soundtrack (read from [`soundtrack_at`]), both mixed, or silence.
fn clip_audio(inputs: &[ClipJob], k: usize, layout: &str, out: &str) -> Vec<String> {
    let c = &inputs[k];
    let len = c.out_len();
    let own = |label: &str, gain: f64| {
        let mut a = vec!["asetpts=PTS-STARTPTS".to_string()];
        let f = audio_filters(c);
        if !f.is_empty() {
            a.push(f);
        }
        if (gain - 1.0).abs() > 1e-6 {
            a.push(format!("volume={}", num(gain)));
        }
        a.extend(["aresample=48000".into(), aformat(layout), format!("apad,atrim=duration={}", num(len))]);
        format!("[{k}:a:{}]{}[{label}]", c.audio_track, a.join(","))
    };
    let Some(st) = &c.soundtrack else {
        return vec![if c.has_audio() { own(out, 1.0) } else { format!("anullsrc=r=48000:cl={layout},atrim=duration={},{}[{out}]", num(len), aformat(layout)) }];
    };
    let chain = soundtrack_chain(soundtrack_at(inputs, k), st, len, c.filters.fade_in, c.filters.fade_out.max(st.fade_out), layout);
    if !c.own_heard() {
        return vec![format!("{chain}[{out}]")];
    }
    let (wo, _) = st.weights();
    vec![own(&format!("{out}o"), wo), format!("{chain}[{out}s]"), mix2(&format!("{out}o"), &format!("{out}s"), len, out)]
}

/// The lines that put the soundtrack under the whole output: `[from]` (the joined sound,
/// `len` seconds) and the soundtrack at input `n`, mixed or replaced, into `[aout]`.
fn under_audio(from: &str, st: &Soundtrack, n: usize, len: f64, layout: &str) -> Vec<String> {
    let chain = soundtrack_chain(n, st, len, 0.0, st.fade_out, layout);
    match st.mode {
        // The joined sound is dropped (a graph's outputs must all lead somewhere).
        DubMode::Replace => vec![format!("[{from}]anullsink"), format!("{chain}[aout]")],
        DubMode::Mix => {
            let (wo, _) = st.weights();
            vec![format!("[{from}]volume={}[{from}o]", num(wo)), format!("{chain}[{from}s]"), mix2(&format!("{from}o"), &format!("{from}s"), len, "aout")]
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct EncodePlan {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    /// 0 = CRF mode.
    pub video_bps: u64,
    /// 0 = no audio.
    pub audio_kbps: u32,
    pub crf: u32,
    /// With "Pad to 16:9": the picture's own size inside the `width`×`height` canvas.
    pub content: Option<(u32, u32)>,
}

/// An export that decodes, scales and encodes on the graphics card, with no frame ever in
/// system memory: the Archive target on NVENC, one clip, nothing that needs CPU filters (crop,
/// turn, mirror, speed, frame rate, fades, pad). It is also off after the card path failed once
/// (`Target::cpu_frames`).
pub fn gpu_path(t: &Target, clips: &[ClipJob]) -> bool {
    t.archive && t.encoder.is_nvenc() && !t.cpu_frames && !t.opts.pad && clips.len() == 1 && video_filters(&clips[0]).is_empty() && clips[0].subs.is_none() && clips[0].hdr.is_none()
}

fn out_lens(clips: &[ClipJob]) -> Vec<f64> {
    clips.iter().map(ClipJob::out_len).collect()
}

/// The seconds of each join between these clips ([`Joins::secs`]: 0 for a cut).
pub fn join_secs(clips: &[ClipJob], j: &Joins) -> Vec<f64> {
    j.secs(&out_lens(clips))
}

/// Output seconds of clips joined in order: every transition overlaps its two clips, so the
/// sequence is shorter than its clips by the transitions' seconds.
pub fn sequence_len(clips: &[ClipJob], j: &Joins) -> f64 {
    j.total(&out_lens(clips))
}

/// What `targets::estimate` needs for these clips (the first clip's size, the highest fps).
pub fn estimate_input(clips: &[ClipJob], j: &Joins) -> EstimateInput {
    estimate_input_under(clips, j, None)
}

/// [`estimate_input`] with a soundtrack under the whole output (it gives a silent sequence
/// sound).
pub fn estimate_input_under(clips: &[ClipJob], j: &Joins, under: Option<&Soundtrack>) -> EstimateInput {
    let (width, height) = clips.first().map_or((0, 0), ClipJob::out_size);
    EstimateInput {
        duration: sequence_len(clips, j),
        width,
        height,
        fps: clips.iter().map(ClipJob::fps).fold(0.0, f64::max),
        has_audio: under.is_some() || clips.iter().any(ClipJob::heard),
    }
}

/// The output size asked for these clips: the first clip's (a sequence has one size), Auto
/// when it has none.
fn size_ask(clips: &[ClipJob]) -> targets::SizeAsk {
    clips.first().map_or_else(Default::default, |c| targets::SizeAsk { res: c.filters.size.unwrap_or_default(), upscale: c.upscale })
}

/// The estimate for exactly these clips: the same numbers `plan` uses.
pub fn estimate_clips(t: &Target, clips: &[ClipJob], j: &Joins) -> targets::Estimate {
    estimate_clips_under(t, clips, j, None)
}

/// [`estimate_clips`] with a soundtrack under the whole output.
pub fn estimate_clips_under(t: &Target, clips: &[ClipJob], j: &Joins, under: Option<&Soundtrack>) -> targets::Estimate {
    targets::estimate_with(t, &estimate_input_under(clips, j, under), size_ask(clips))
}

pub fn plan(t: &Target, clips: &[ClipJob], j: &Joins) -> EncodePlan {
    plan_under(t, clips, j, None)
}

/// [`plan`] with a soundtrack under the whole output.
pub fn plan_under(t: &Target, clips: &[ClipJob], j: &Joins, under: Option<&Soundtrack>) -> EncodePlan {
    let l = targets::layout(t, &estimate_input_under(clips, j, under), size_ask(clips));
    EncodePlan { width: l.width, height: l.height, fps: l.fps, video_bps: l.video_bps, audio_kbps: l.audio_kbps, crf: l.crf, content: l.content }
}

/// Where a graph's frames are decoded and scaled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Frames {
    /// Decoded, filtered and scaled on the CPU.
    Cpu,
    /// The all-GPU Archive path: frames never leave the card (NVENC reads them there).
    Card,
    /// Decoded and scaled down on the card (NVDEC, `scale_cuda`), then brought to system
    /// memory for the CPU filters: the mezzanine of a plain clip.
    CardScale,
}

/// The HDR an export keeps: an Archive target with "Keep HDR" on an encoder that writes
/// 10-bit, and an HDR first clip. Everything else is tone mapped to SDR (BT.709).
pub fn kept_hdr(t: &Target, clips: &[ClipJob]) -> Option<Hdr> {
    let enc_ok = matches!(t.encoder, Encoder::X265 | Encoder::SvtAv1 | Encoder::AomAv1 | Encoder::HevcNvenc | Encoder::Av1Nvenc | Encoder::HevcVt);
    if !(t.archive && t.opts.keep_hdr && enc_ok) {
        return None;
    }
    clips.first()?.hdr.clone()
}

/// `-color_primaries bt709 -color_trc bt709 -colorspace bt709`: an SDR output's colours.
pub fn sdr_tags() -> Vec<String> {
    ["-color_primaries", "bt709", "-color_trc", "bt709", "-colorspace", "bt709"].map(String::from).to_vec()
}

/// The pixel format of the output: 10-bit when HDR is kept.
pub fn out_pix_fmt(t: &Target, clips: &[ClipJob]) -> &'static str {
    if kept_hdr(t, clips).is_some() { "yuv420p10le" } else { t.encoder.pix_fmt() }
}

/// HDR (PQ or HLG, BT.2020) to SDR BT.709: to linear light (100 nits reference white), the
/// primaries in float RGB, Hable's curve without desaturation, back to BT.709 limited range.
pub fn tonemap_filter(h: &Hdr) -> String {
    let tin = if h.is_hlg() { "arib-std-b67" } else { "smpte2084" };
    let pin = if h.primaries == "bt709" { "bt709" } else { "bt2020" };
    let min = if h.matrix == "bt2020c" { "bt2020c" } else { "bt2020nc" };
    format!("zscale=tin={tin}:min={min}:pin={pin}:rin=tv:t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,tonemap=tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv,format=yuv420p")
}

/// The start of clip `i`'s video chain: lines that come before it, its input pads, and its
/// first filters (timestamps from 0, crop / turn / mirror, subtitles, speed, fps, fades).
///
/// Subtitles go after the crop and the turn, so they land inside the final picture and stand
/// upright, and before the speed change, so they follow the source's clock: text and ASS by
/// libass with the frames' timestamps moved back to the source's (`-ss` starts them at 0), so
/// a clip from 22:04 shows the lines of 22:04; pictures (PGS, VobSub) from the same input,
/// which `-ss` cut along with the video, laid over the bottom of the picture (whole: the
/// subtitle canvas is fitted inside a cropped or turned picture).
///
/// An HDR clip going to SDR (`tm`) is tone mapped right after the crop and turn, and before
/// the subtitles (their colours stay as made); `prescale` first brings it to the output size,
/// so the float tone mapping works on small frames.
fn clip_head(i: usize, c: &ClipJob, work_dir: &Path, tm: bool, prescale: Option<(u32, u32)>) -> (Vec<String>, String, Vec<String>) {
    let mut geo = video_geometry(c);
    if tm && let Some(h) = &c.hdr {
        let mut parts: Vec<String> = vec![];
        if !geo.is_empty() {
            parts.push(geo.clone());
        }
        if let Some((w, h)) = prescale {
            parts.push(format!("scale={w}:{h}:flags=lanczos"));
        }
        parts.push(tonemap_filter(h));
        geo = parts.join(",");
    }
    let timing = video_timing(c);
    let mut v = vec![];
    let mut pre = vec![];
    let input;
    match &c.subs {
        None => {
            input = format!("[{i}:v:0]");
            v.push("setpts=PTS-STARTPTS".to_string());
            v.extend([geo, timing].into_iter().filter(|x| !x.is_empty()));
            return (pre, input, v);
        }
        Some(b) if b.kind == SubKind::Image => {
            let n = b.stream.unwrap_or(0);
            let (ow, oh) = prescale.unwrap_or_else(|| c.out_size());
            let (sw, sh) = (c.src_width.max(2), c.src_height.max(2));
            let mut sub = format!("[{i}:s:{n}]scale={sw}:{sh}");
            if !geo.is_empty() {
                sub.push_str(&format!(",scale={ow}:{oh}:force_original_aspect_ratio=decrease"));
            }
            pre.push(format!("{sub}[sub{i}]"));
            pre.push(format!("[{i}:v:0]{}[geo{i}]", if geo.is_empty() { "null" } else { &geo }));
            input = format!("[geo{i}][sub{i}]");
            v.push("overlay=x=(W-w)/2:y=H-h:eof_action=pass:format=auto".to_string());
            v.push("setpts=PTS-STARTPTS".to_string());
        }
        Some(b) => {
            input = format!("[{i}:v:0]");
            v.push(format!("setpts=PTS-STARTPTS+{}/TB", num(c.start.max(0.0))));
            if !geo.is_empty() {
                v.push(geo);
            }
            v.push(crate::tracks::subtitles_filter(b, &c.source, work_dir));
            v.push("setpts=PTS-STARTPTS".to_string());
        }
    }
    if !timing.is_empty() {
        v.push(timing);
    }
    (pre, input, v)
}

/// The filtergraph for a pass. Outputs `[vout]` and, with audio, `[aout]`.
#[allow(clippy::too_many_arguments)]
fn graph(t: &Target, clips: &[ClipJob], j: &Joins, p: &EncodePlan, with_audio: bool, frames: bool, dec: Frames, work_dir: &Path, under: Option<&Soundtrack>) -> String {
    let gpu = dec == Frames::Card;
    let kept = kept_hdr(t, clips);
    let (w, h) = (p.width, p.height);
    let seq = clips.len() > 1;
    let mixed = seq && mixed_joins(clips, j);
    let layout = if t.audio_channels == 1 { "mono" } else { "stereo" };
    // The joined sound, before a soundtrack under it.
    let a_end = if under.is_some() { "amain" } else { "aout" };
    let mut lines = vec![];
    for (i, c) in clips.iter().enumerate() {
        let tm = c.hdr.is_some() && kept.is_none();
        // Tone mapping works in float: on the output size when the clip goes there as it is.
        let small = (w as u64 * h as u64) < { let (a, b) = c.out_size(); a as u64 * b as u64 };
        let prescale = (tm && !seq && !gpu && dec == Frames::Cpu && p.content.is_none() && small).then_some((w, h));
        let (pre, input, mut v) = clip_head(i, c, work_dir, tm, prescale);
        lines.extend(pre);
        if dec == Frames::CardScale {
            // To the output size on the card (so only small frames cross the bus), 8-bit.
            // (Never with subtitles: `mezz_card_scale_ok`.)
            v.insert(1, format!("scale_cuda={w}:{h}:interp_algo=lanczos:format=yuv420p,hwdownload,format=yuv420p"));
        }
        if gpu {
            // Frames stay on the card: scale there and hand NVENC 8-bit NV12.
            v.push(format!("scale_cuda={w}:{h}:format=nv12:interp_algo=lanczos"));
        } else if seq {
            v.push(size_match(j.fit, w, h, i));
        } else if let Some((cw, ch)) = p.content {
            // Pad to 16:9: the picture at its own size, centred on black.
            v.push(format!("scale={cw}:{ch}:flags=lanczos,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:color=black"));
        } else {
            v.push(format!("scale={w}:{h}:flags=lanczos"));
        }
        v.push(format!("fps={}", fps_str(p.fps)));
        // Never longer than the clip: a gap in the timestamps (VFR, a broken file) would
        // otherwise be filled with repeated frames up to the next frame past the cut.
        v.push(format!("trim=duration={}", num(c.out_len())));
        v.push("setsar=1".into());
        if !t.encoder.is_image() && !gpu {
            v.push(format!("format={}", out_pix_fmt(t, clips)));
        }
        if seq && mixed {
            v.push("settb=AVTB".into());
        }
        let vl = if seq { format!("v{i}") } else { "vmain".into() };
        lines.push(format!("{input}{}[{vl}]", v.join(",")));
        if with_audio {
            let al = if seq { format!("a{i}") } else { a_end.into() };
            lines.extend(clip_audio(clips, i, layout, &al));
        }
    }
    if seq {
        lines.extend(join_lines(clips, j, with_audio, a_end));
    }
    if with_audio && let Some(st) = under {
        lines.extend(under_audio(a_end, st, under_at(clips), sequence_len(clips, j), layout));
    }
    if frames {
        // Frames for gifski, which makes its own palettes.
        lines.push("[vmain]format=rgb24[vout]".into());
    } else {
        lines.push(final_link(t, kept.as_ref()));
    }
    lines.join(";\n") + "\n"
}

/// A sequence clip brought to the `w`×`h` picture: whole with black bars (Fit), filling it
/// with the edges cut (Crop), or whole over a blurred, enlarged copy of itself (Blur fill).
/// The blur is made on a quarter-size copy (cheap) and scaled back up. The text goes in the
/// middle of clip `i`'s chain: Blur's own branches are separate lines inside it.
fn size_match(fit: SizeMatch, w: u32, h: u32, i: usize) -> String {
    match fit {
        SizeMatch::Fit => format!("scale={w}:{h}:force_original_aspect_ratio=decrease:force_divisible_by=2:flags=lanczos,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2"),
        SizeMatch::Crop => format!("scale={w}:{h}:force_original_aspect_ratio=increase:flags=lanczos,crop={w}:{h}"),
        SizeMatch::Blur => {
            let even = |x: u32| (x / 2 * 2).max(16);
            let (bw, bh) = (even(w / 4), even(h / 4));
            let r = (bw.min(bh) / 8).max(2);
            format!(
                "split[bg{i}][fg{i}];\n[bg{i}]scale={bw}:{bh}:force_original_aspect_ratio=increase,crop={bw}:{bh},boxblur={r}:2,scale={w}:{h}:flags=bilinear[bb{i}];\n[fg{i}]scale={w}:{h}:force_original_aspect_ratio=decrease:force_divisible_by=2:flags=lanczos[ff{i}];\n[bb{i}][ff{i}]overlay=(W-w)/2:(H-h)/2:format=auto"
            )
        }
    }
}

/// The lines that join a sequence's clips `[v0]`…`[vN]` (and `[a0]`… with sound) into
/// `[vmain]` and `[a_end]`: one `concat` when every join is a cut; else a chain, two clips at a
/// time, each join an `xfade` of its style with an `acrossfade` of the same seconds (so the
/// sound changes with the picture), or a two-clip `concat` for a cut. An `xfade` starts its
/// seconds before the end of what is joined so far.
fn join_lines(clips: &[ClipJob], j: &Joins, with_audio: bool, a_end: &str) -> Vec<String> {
    let n = clips.len();
    let lens = out_lens(clips);
    let secs = j.secs(&lens);
    let made = j.made(&lens);
    let mut lines = vec![];
    if secs.iter().all(|d| *d <= 0.0) {
        let ins: String = (0..n).map(|i| if with_audio { format!("[v{i}][a{i}]") } else { format!("[v{i}]") }).collect();
        let outs = if with_audio { format!("[vmain][{a_end}]") } else { "[vmain]".into() };
        lines.push(format!("{ins}concat=n={n}:v=1:a={}{outs}", u8::from(with_audio)));
        return lines;
    }
    let (mut vp, mut ap) = ("v0".to_string(), "a0".to_string());
    // Output seconds joined so far.
    let mut at = lens[0];
    for i in 1..n {
        let d = secs[i - 1];
        let last = i == n - 1;
        let vo = if last { "vmain".to_string() } else { format!("x{i}") };
        let ao = if last { a_end.to_string() } else { format!("y{i}") };
        match made[i - 1].xfade() {
            Some(style) if d > 0.0 => {
                lines.push(format!("[{vp}][v{i}]xfade=transition={style}:duration={}:offset={}[{vo}]", num(d), num(at - d)));
                if with_audio {
                    lines.push(format!("[{ap}][a{i}]acrossfade=d={}[{ao}]", num(d)));
                }
            }
            _ => {
                // A straight cut (every clip is on ffmpeg's base time base then:
                // `mixed_joins`, as concat's output is and xfade wants both sides equal).
                lines.push(format!("[{vp}][v{i}]concat=n=2:v=1:a=0[{vo}]"));
                if with_audio {
                    lines.push(format!("[{ap}][a{i}]concat=n=2:v=0:a=1[{ao}]"));
                }
            }
        }
        at += lens[i] - d;
        vp = vo;
        ap = ao;
    }
    lines
}

/// Cuts and transitions both join this sequence: concat gives ffmpeg's base time base, which
/// xfade must find on both sides, so every clip goes to it (`settb=AVTB`).
fn mixed_joins(clips: &[ClipJob], j: &Joins) -> bool {
    let secs = join_secs(clips, j);
    secs.iter().any(|d| *d > 0.0) && secs.iter().any(|d| *d <= 0.0)
}

/// `[vmain]` to `[vout]`: GIF palettes, APNG's RGB, else as it is.
///
/// Video frames get their colour tags here: the encoder writes what the frames say, so a
/// source's HDR or unknown tags would otherwise reach the file.
fn final_link(t: &Target, kept: Option<&Hdr>) -> String {
    match (t.encoder, kept) {
        (Encoder::Gif, _) => "[vmain]split[ga][gb];[ga]palettegen=stats_mode=diff[gp];[gb][gp]paletteuse=dither=sierra2_4a[vout]".into(),
        (Encoder::Apng, _) => "[vmain]format=rgb24[vout]".into(),
        (_, Some(h)) => format!("[vmain]setparams=color_primaries=bt2020:color_trc={}:colorspace=bt2020nc[vout]", h.transfer),
        (_, None) => "[vmain]setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709[vout]".into(),
    }
}

// ── Grids: clips side by side, playing together ─────────────────────────────────────────

/// Output seconds of a cell: its clips one after another.
fn cell_len(clips: &[ClipJob], cell: &[usize]) -> f64 {
    cell.iter().filter_map(|&i| clips.get(i)).map(ClipJob::out_len).sum()
}

/// Output seconds of a grid: the longest cell, or the shortest one that has clips.
pub fn grid_len(clips: &[ClipJob], g: &GridSpec) -> f64 {
    let lens: Vec<f64> = g.cells.iter().filter(|c| !c.is_empty()).map(|c| cell_len(clips, c)).collect();
    match g.layout.length {
        _ if lens.is_empty() => 0.0,
        Length::Shortest => lens.iter().copied().fold(f64::INFINITY, f64::min),
        Length::Longest | Length::Loop => lens.iter().copied().fold(0.0, f64::max),
    }
}

/// What `targets` sizes for a grid: the layout with every cell at the export's first clip's
/// size (as the fixed grids had it: a 2 × 2 of 640×360 clips is 1280×720), shaped by the
/// weights and the aspect option, never more pixels than the cells' clips have.
pub fn grid_input(clips: &[ClipJob], g: &GridSpec) -> EstimateInput {
    let first = clips.first().map_or((640, 360), ClipJob::out_size);
    let size = |_| (first.0.max(2) as f64, first.1.max(2) as f64);
    let (w, h) = g.layout.natural_size(&size);
    // As many pixels as the cells' clips at their own size: nested cells don't blow the
    // picture up (a 2 × 2 of 640×360 clips stays 1280×720).
    let cells = g.layout.cell_count().max(1) as f64;
    let k = ((cells * size(0).0 * size(0).1) / (w * h).max(1.0)).sqrt().min(1.0);
    let (w, h) = (w * k, h * k);
    EstimateInput {
        duration: grid_len(clips, g),
        width: w.round() as u32,
        height: h.round() as u32,
        fps: clips.iter().map(ClipJob::fps).fold(0.0, f64::max),
        has_audio: grid_cells_with_sound(clips, g).next().is_some(),
    }
}

pub fn grid_estimate(t: &Target, clips: &[ClipJob], g: &GridSpec) -> targets::Estimate {
    grid_estimate_under(t, clips, g, None)
}

/// [`grid_estimate`] with a soundtrack under the whole grid.
pub fn grid_estimate_under(t: &Target, clips: &[ClipJob], g: &GridSpec, under: Option<&Soundtrack>) -> targets::Estimate {
    let mut i = grid_input(clips, g);
    i.has_audio |= under.is_some();
    targets::estimate_with(t, &i, size_ask(clips))
}

/// The plan for a grid: the whole picture fits the target, an even size.
pub fn grid_plan(t: &Target, clips: &[ClipJob], g: &GridSpec) -> EncodePlan {
    grid_plan_under(t, clips, g, None)
}

/// [`grid_plan`] with a soundtrack under the whole grid.
pub fn grid_plan_under(t: &Target, clips: &[ClipJob], g: &GridSpec, under: Option<&Soundtrack>) -> EncodePlan {
    let mut i = grid_input(clips, g);
    i.has_audio |= under.is_some();
    let l = targets::layout(t, &i, size_ask(clips));
    EncodePlan { width: even(l.width), height: even(l.height), fps: l.fps, video_bps: l.video_bps, audio_kbps: l.audio_kbps, crf: l.crf, content: None }
}

fn even(x: u32) -> u32 {
    (x / 2 * 2).max(2)
}

/// The cells that have sound (a clip with sound or a soundtrack in them).
fn grid_cells_with_sound<'a>(clips: &'a [ClipJob], g: &'a GridSpec) -> impl Iterator<Item = usize> + 'a {
    g.cells.iter().enumerate().filter(|(_, c)| c.iter().any(|&j| clips.get(j).is_some_and(ClipJob::heard))).map(|(i, _)| i)
}

/// The cells whose sound is heard, in cell order. Loudest not measured yet: the largest.
fn grid_heard(clips: &[ClipJob], g: &GridSpec, px: &[grid::Px]) -> Vec<usize> {
    let sound: Vec<usize> = grid_cells_with_sound(clips, g).collect();
    // Cells within 2 % of the largest count as as large (rounding): the first of them.
    let area = |i: usize| px.get(i).map_or(0.0, |p| p.w as f64 * p.h as f64);
    let most = sound.iter().map(|&i| area(i)).fold(0.0, f64::max);
    let largest = || sound.iter().copied().find(|&i| area(i) >= most * 0.98).into_iter().collect();
    match g.layout.audio {
        Audio::Mix | Audio::Normalise => sound,
        Audio::Cell(i) => sound.into_iter().filter(|&s| s == i).collect(),
        Audio::Loudest if !g.follow.is_empty() => {
            let mut v: Vec<usize> = g.follow.iter().map(|f| f.1).filter(|c| sound.contains(c)).collect();
            v.sort_unstable();
            v.dedup();
            v
        }
        Audio::Largest | Audio::Loudest => largest(),
    }
}

/// Where "Place sound by cell" puts a cell's sound: its centre across the picture, from -0.8
/// (left) to 0.8 (right), so no cell is only in one ear. Rounded to hundredths.
fn cell_balance(r: &grid::Px, width: u32) -> f64 {
    let b = ((r.x as f64 + r.w as f64 / 2.0) / width.max(1) as f64 - 0.5) * 1.6;
    (b * 100.0).round() / 100.0
}

/// One cell's sound as the export makes it (for the grid editor's lanes).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CellSound {
    /// A clip in the cell has sound.
    pub sound: bool,
    /// The export hears it ("Loudest cell" not measured: the largest cell).
    pub heard: bool,
    /// "Place sound by cell": where it sits, -0.8 (left) to 0.8 (right).
    pub balance: Option<f64>,
}

/// Each cell's sound for exporting `clips` as `g` to `t` (with `under` below): none at all
/// when the target has no sound.
pub fn grid_sound(t: &Target, clips: &[ClipJob], g: &GridSpec, under: Option<&Soundtrack>) -> Vec<CellSound> {
    let p = grid_plan_under(t, clips, g, under);
    let with_audio = p.audio_kbps > 0 && !t.encoder.is_image();
    let px = g.layout.cells_px(p.width, p.height);
    let heard = if with_audio { grid_heard(clips, g, &px) } else { vec![] };
    let sound: Vec<usize> = grid_cells_with_sound(clips, g).collect();
    let pan = g.layout.pan && t.audio_channels != 1 && heard.len() > 1;
    px.iter()
        .enumerate()
        .map(|(i, r)| CellSound { sound: sound.contains(&i), heard: heard.contains(&i), balance: (pan && heard.contains(&i)).then(|| cell_balance(r, p.width)) })
        .collect()
}

/// Frames a looping cell may keep in memory before it reads its clips again instead.
const LOOP_BUDGET_BYTES: f64 = 256.0 * 1024.0 * 1024.0;

/// How cell `i` plays: the inputs it reads in order (indices into the argv's inputs) and
/// whether the `loop` filter repeats them. Loops of long clips read their clips again
/// (inputs added after the export's own, in `extra`), short ones loop in memory.
fn grid_plays(clips: &[ClipJob], g: &GridSpec, i: usize, cell: grid::Px, p: &EncodePlan, total: f64, extra: &mut Vec<ClipJob>) -> (Vec<usize>, bool) {
    let own: Vec<usize> = g.cells[i].iter().copied().filter(|&j| j < clips.len()).collect();
    let len = cell_len(clips, &own);
    if g.layout.length != Length::Loop || len <= 0.0 || len + 0.001 >= total {
        return (own, false);
    }
    let bytes = cell.w as f64 * cell.h as f64 * 3.0 * len * p.fps.max(1.0);
    if bytes <= LOOP_BUDGET_BYTES {
        return (own, true);
    }
    let times = (total / len).ceil() as usize;
    let mut plays = own.clone();
    for _ in 1..times {
        for &j in &own {
            extra.push(clips[j].clone());
            plays.push(clips.len() + extra.len() - 1);
        }
    }
    (plays, false)
}

/// The filtergraph of a grid and the inputs it reads (the export's clips, then clips read
/// again by long loops). Each clip is fitted or cut into its cell; a cell's clips play in
/// order; cells end, hold, or loop as the length mode says; empty cells and gaps are the pad
/// colour. The sound comes from the cells the audio mode picks.
fn grid_graph(t: &Target, clips: &[ClipJob], g: &GridSpec, p: &EncodePlan, with_audio: bool, work_dir: &Path, under: Option<&Soundtrack>) -> (String, Vec<ClipJob>) {
    let total = grid_len(clips, g);
    let layout = if t.audio_channels == 1 { "mono" } else { "stereo" };
    let fmt = if t.encoder.is_image() { "rgb24" } else { out_pix_fmt(t, clips) };
    let kept = kept_hdr(t, clips);
    let pad = g.layout.pad_hex();
    let px = g.layout.cells_px(p.width, p.height);
    let heard = if with_audio { grid_heard(clips, g, &px) } else { vec![] };
    let fps = fps_str(p.fps);
    let mut extra = vec![];
    // What each cell plays, first: the soundtracks' inputs come after all the clips'.
    let cell_plays: Vec<(Vec<usize>, bool)> = px.iter().enumerate().map(|(i, r)| if i < g.cells.len() { grid_plays(clips, g, i, *r, p, total, &mut extra) } else { (vec![], false) }).collect();
    let mut inputs = clips.to_vec();
    inputs.extend(extra);
    let a_end = if under.is_some() { "amain" } else { "aout" };
    let mut lines = vec![];
    for (i, r) in px.iter().enumerate() {
        let (cw, ch) = (r.w, r.h);
        let (plays, in_memory) = (&cell_plays[i].0, cell_plays[i].1);
        if plays.is_empty() {
            lines.push(format!("color=c={pad}:s={cw}x{ch}:r={fps}:d={},setsar=1,format={fmt}[c{i}]", num(total.max(0.04))));
            continue;
        }
        let all: Vec<&ClipJob> = plays.iter().map(|&k| &inputs[k]).collect();
        let len: f64 = all.iter().map(|c| c.out_len()).sum();
        let mut parts = vec![];
        let mut aparts = vec![];
        for (n, (&k, c)) in plays.iter().zip(&all).enumerate() {
            let (pre, input, mut v) = clip_head(k, c, work_dir, c.hdr.is_some() && kept.is_none(), None);
            lines.extend(pre);
            v.push(match g.layout.fit {
                grid::Fit::Fit => format!("scale={cw}:{ch}:force_original_aspect_ratio=decrease:force_divisible_by=2:flags=lanczos,pad={cw}:{ch}:(ow-iw)/2:(oh-ih)/2:color={pad}"),
                grid::Fit::Fill => format!("scale={cw}:{ch}:force_original_aspect_ratio=increase:flags=lanczos,crop={cw}:{ch}"),
            });
            v.push(format!("fps={fps}"));
            v.push(format!("trim=duration={}", num(c.out_len())));
            v.push("setsar=1".into());
            v.push(format!("format={fmt}"));
            let label = if plays.len() == 1 { format!("c{i}v") } else { format!("c{i}p{n}") };
            lines.push(format!("{input}{}[{label}]", v.join(",")));
            parts.push(format!("[{label}]"));
            if heard.contains(&i) {
                let alabel = if plays.len() == 1 { format!("d{i}a") } else { format!("d{i}p{n}") };
                lines.extend(clip_audio(&inputs, k, layout, &alabel));
                aparts.push(format!("[{alabel}]"));
            }
        }
        if parts.len() > 1 {
            lines.push(format!("{}concat=n={}:v=1:a=0[c{i}v]", parts.join(""), parts.len()));
        }
        if aparts.len() > 1 {
            lines.push(format!("{}concat=n={}:v=0:a=1[d{i}a]", aparts.join(""), aparts.len()));
        }
        // To the grid's length.
        let frames = (len * p.fps).round().max(1.0) as u64;
        let tail = match g.layout.length {
            Length::Longest if total - len > 0.001 => format!("tpad=stop_mode=clone:stop_duration={}", num(total - len)),
            Length::Loop if in_memory => format!("loop=loop=-1:size={frames}:start=0,setpts=N/FRAME_RATE/TB,trim=duration={}", num(total)),
            _ => format!("trim=duration={}", num(total)),
        };
        lines.push(format!("[c{i}v]{tail}[c{i}]"));
        if heard.contains(&i) {
            let samples = (len * 48000.0).round().max(1.0) as u64;
            let atail = match g.layout.length {
                Length::Loop if in_memory => format!("aloop=loop=-1:size={samples}:start=0,asetpts=N/SR/TB,atrim=duration={}", num(total)),
                _ => format!("apad,atrim=duration={}", num(total)),
            };
            let norm = if g.layout.audio == Audio::Normalise {
                format!("loudnorm=I=-16:TP=-1.5:LRA=11,aresample=48000,aformat=sample_fmts=fltp:sample_rates=48000:channel_layouts={layout},")
            } else {
                String::new()
            };
            // "Loudest cell": heard while it is the loudest.
            let gain = if g.layout.audio == Audio::Loudest && heard.len() > 1 { format!(",volume=eval=frame:volume='{}'", follow_expr(&g.follow, i)) } else { String::new() };
            // Placed by where the cell is: its centre across the picture, kept off the edges.
            let pan = if g.layout.pan && layout == "stereo" && heard.len() > 1 {
                format!(",stereotools=balance_out={}", num(cell_balance(r, p.width)))
            } else {
                String::new()
            };
            lines.push(format!("[d{i}a]{norm}{atail}{gain}{pan}[a{i}]"));
        }
    }
    let n = px.len();
    if n == 1 {
        lines.push(format!("[c0]pad={}:{}:0:0:color={pad}[vmain]", p.width, p.height));
    } else {
        let pos: Vec<String> = px.iter().map(|r| format!("{}_{}", r.x, r.y)).collect();
        let ins: String = (0..n).map(|i| format!("[c{i}]")).collect();
        lines.push(format!("{ins}xstack=inputs={n}:layout={}:fill={pad}[vmain]", pos.join("|")));
    }
    if with_audio {
        let mix: Vec<String> = heard.iter().map(|i| format!("[a{i}]")).collect();
        match mix.len() {
            0 => lines.push(format!("anullsrc=r=48000:cl={layout},atrim=duration={}[{a_end}]", num(total))),
            1 => lines.push(format!("{}anull[{a_end}]", mix[0])),
            k => {
                // Uncorrelated sounds add up in power: level them back by √k when normalised.
                let lvl = if g.layout.audio == Audio::Normalise { format!("volume={},", num((1.0 / (k as f64).sqrt() * 1000.0).round() / 1000.0)) } else { String::new() };
                lines.push(format!("{}amix=inputs={k}:duration=longest:dropout_transition=0:normalize=0,{lvl}alimiter=limit=0.95,apad,atrim=duration={}[{a_end}]", mix.join(""), num(total)));
            }
        }
        if let Some(st) = under {
            lines.extend(under_audio(a_end, st, under_at(&inputs), total, layout));
        }
    }
    lines.push(final_link(t, kept.as_ref()));
    (lines.join(";\n") + "\n", inputs)
}

/// ffmpeg argv for one pass of a grid (as [`ffmpeg_args`]).
#[allow(clippy::too_many_arguments)]
pub fn grid_args(t: &Target, clips: &[ClipJob], g: &GridSpec, plan: &EncodePlan, pass: u8, work_dir: &Path, out: &Path, under: Option<&Soundtrack>) -> Result<Vec<String>, String> {
    let with_audio = plan.audio_kbps > 0 && pass != 1 && !t.encoder.is_image();
    let (text, inputs) = grid_graph(t, clips, g, plan, with_audio, work_dir, under);
    build_args(t, &inputs, plan, pass, work_dir, out, text, grid_len(clips, g), false, under)
}

/// ffmpeg argv that measures a clip's loudness over time: the momentary loudness (EBU R128,
/// 400 ms windows) every 100 ms, printed on stdout for [`Curve`]. Only the sound is read.
pub fn loudness_args(c: &ClipJob) -> Vec<String> {
    let mut a: Vec<String> = ["-hide_banner", "-nostdin", "-nostats", "-loglevel", "error"].map(s).to_vec();
    a.extend([s("-ss"), num(c.start.max(0.0)), s("-t"), num(c.src_len()), s("-i"), c.source.to_string_lossy().into_owned()]);
    a.extend([s("-map"), format!("0:a:{}", c.audio_track), s("-vn"), s("-sn")]);
    a.extend([s("-af"), s("ebur128=metadata=1,ametadata=mode=print:key=lavfi.r128.M:file=-"), s("-f"), s("null"), s("-")]);
    a
}

/// A loudness curve read from [`loudness_args`]' output, line by line: (seconds from the
/// clip's start in the source, LUFS).
#[derive(Debug, Default)]
pub struct Curve {
    at: Option<f64>,
    first: Option<f64>,
    pub points: Vec<(f64, f64)>,
}

impl Curve {
    pub fn line(&mut self, l: &str) {
        if let Some(rest) = l.split("pts_time:").nth(1) {
            self.at = rest.split_whitespace().next().and_then(|v| v.parse().ok());
        } else if let Some(v) = l.trim().strip_prefix("lavfi.r128.M=")
            && let (Some(t), Ok(m)) = (self.at, v.trim().parse::<f64>())
        {
            let first = *self.first.get_or_insert(t);
            self.points.push((t - first, m));
        }
    }
}

/// Seconds the loudest cell is judged over.
const FOLLOW_STEP: f64 = 0.5;
/// How much louder (dB) another cell must be to take over, and for how many steps in a row.
const FOLLOW_MARGIN: f64 = 3.0;
const FOLLOW_STEPS: usize = 3;
/// Below this (LUFS) a cell counts as silent.
const SILENT: f64 = -70.0;

/// The grid with "Loudest cell" settled: when the sound switches to which cell, from each
/// clip's loudness curve (`curve`: index into `clips` → [`Curve::points`]; called once per
/// clip). A cell takes over when it has been 3 dB louder than the one playing for 1.5 s, or at
/// once when that one goes quiet. Other modes as they are.
pub fn grid_follow(clips: &[ClipJob], g: &GridSpec, curve: impl Fn(usize) -> Vec<(f64, f64)>) -> GridSpec {
    let mut out = g.clone();
    out.follow.clear();
    if g.layout.audio != Audio::Loudest {
        return out;
    }
    let total = grid_len(clips, g);
    let mut curves: Vec<Option<Vec<(f64, f64)>>> = vec![None; clips.len()];
    for cell in &g.cells {
        for &j in cell {
            if j < clips.len() && curves[j].is_none() && clips[j].has_audio() {
                curves[j] = Some(curve(j));
            }
        }
    }
    let steps = (total / FOLLOW_STEP).ceil().max(1.0) as usize;
    // The loudness of cell `i` over step `k`.
    let level = |i: usize, k: usize| -> f64 {
        let cell = &g.cells[i];
        let len = cell_len(clips, cell);
        if len <= 0.0 {
            return f64::NEG_INFINITY;
        }
        let t = k as f64 * FOLLOW_STEP;
        let local = if g.layout.length == Length::Loop { t % len } else { t };
        if local >= len {
            return f64::NEG_INFINITY;
        }
        let mut at = 0.0;
        for &j in cell {
            let Some(c) = clips.get(j) else { continue };
            let l = c.out_len();
            if local < at + l {
                let Some(points) = curves.get(j).and_then(|c| c.as_ref()) else { return f64::NEG_INFINITY };
                let sp = c.src_len() / l.max(1e-6);
                let (a, b) = ((local - at) * sp, (local - at + FOLLOW_STEP) * sp);
                // Digital silence reads as `-inf` or `nan`.
                let v: Vec<f64> = points.iter().filter(|(pt, _)| *pt >= a && *pt < b).map(|p| if p.1.is_finite() { p.1.max(-120.0) } else { -120.0 }).collect();
                if v.is_empty() {
                    return f64::NEG_INFINITY;
                }
                return v.iter().sum::<f64>() / v.len() as f64 + 20.0 * c.volume.max(1e-6).log10();
            }
            at += l;
        }
        f64::NEG_INFINITY
    };
    let n = g.cells.len();
    let loudest = |k: usize| (0..n).map(|i| (i, level(i, k))).filter(|x| x.1 > SILENT).max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)));
    let mut cur: Option<usize> = None;
    let mut run = 0;
    for k in 0..steps {
        let Some((best, lb)) = loudest(k) else { continue };
        let lc = cur.map_or(f64::NEG_INFINITY, |c| level(c, k));
        match cur {
            None => {
                cur = Some(best);
                out.follow.push((0.0, best));
            }
            Some(c) if best != c && lc <= SILENT => {
                cur = Some(best);
                run = 0;
                out.follow.push((k as f64 * FOLLOW_STEP, best));
            }
            Some(c) if best != c && lb > lc + FOLLOW_MARGIN => {
                run += 1;
                if run >= FOLLOW_STEPS {
                    cur = Some(best);
                    run = 0;
                    out.follow.push(((k + 1 - FOLLOW_STEPS) as f64 * FOLLOW_STEP, best));
                }
            }
            _ => run = 0,
        }
    }
    out
}

/// A gain of 1 from `a` to `b` seconds with 150 ms ramps centred on both ends, as an ffmpeg
/// expression of `t` (so one cell fades out as the next fades in).
fn window_expr(a: Option<f64>, b: Option<f64>) -> String {
    const R: f64 = 0.15;
    let up = a.map(|a| format!("clip((t-{})/{R}+0.5,0,1)", num(a)));
    let down = b.map(|b| format!("clip(({}-t)/{R}+0.5,0,1)", num(b)));
    match (up, down) {
        (Some(u), Some(d)) => format!("{u}*{d}"),
        (Some(x), None) | (None, Some(x)) => x,
        (None, None) => "1".into(),
    }
}

/// The gain expression of cell `cell` under a follow list (see [`grid_follow`]).
fn follow_expr(follow: &[(f64, usize)], cell: usize) -> String {
    let parts: Vec<String> = follow
        .iter()
        .enumerate()
        .filter(|(_, (_, c))| *c == cell)
        .map(|(i, (at, _))| window_expr((i > 0).then_some(*at), follow.get(i + 1).map(|n| n.0)))
        .collect();
    if parts.is_empty() { "0".into() } else { parts.join("+") }
}

/// "Sunset – grid.mp4".
pub fn grid_file_name(template_source_name: &str, target: &Target) -> String {
    let base = safe_name(&base_of(template_source_name));
    let base = if base.is_empty() { "Hasami".to_string() } else { base };
    format!("{base} – grid.{}", target.container)
}

/// The bitrate cap in CRF mode: the budget bitrate for sized targets, else none (0).
fn crf_cap(t: &Target, dur: f64, p: &EncodePlan) -> u64 {
    if t.max_bytes == 0 {
        return 0;
    }
    crate::optimise::video_bitrate(t.max_bytes, dur, p.audio_kbps, &t.container).min(MAX_CAP_BPS)
}

/// x265's ceiling on the peaks in the Archive target's two-pass mode.
const ARCHIVE_VBV: &str = "vbv-maxrate=20000:vbv-bufsize=25000";

/// The highest bitrate cap passed to an encoder. A very short clip on a big budget asks for
/// gigabits per second, and ffmpeg refuses a `-bufsize` above `i32::MAX` bits.
pub const MAX_CAP_BPS: u64 = 200_000_000;

/// Every clip needs a picture: Hasami makes videos and GIFs, not audio files.
fn need_video(clips: &[ClipJob]) -> Result<(), String> {
    match clips.iter().find(|c| c.src_width == 0 || c.src_height == 0) {
        Some(c) => Err(format!(
            "{} has no video: Hasami exports videos and GIFs",
            c.source.file_name().map_or_else(|| c.source.display().to_string(), |n| n.to_string_lossy().into_owned())
        )),
        None => Ok(()),
    }
}

fn s(x: impl ToString) -> String {
    x.to_string()
}

/// Full ffmpeg argv (without the program name) for ONE pass of ONE output. `pass`: 0 = single
/// pass, 1 / 2 = two-pass. Writes the filtergraph to `work_dir/graph.txt`; the two-pass log goes
/// to `work_dir/pass*`.
#[allow(clippy::too_many_arguments)]
pub fn ffmpeg_args(
    t: &Target,
    clips: &[ClipJob],
    j: &Joins,
    plan: &EncodePlan,
    pass: u8,
    work_dir: &Path,
    out: &Path,
    under: Option<&Soundtrack>,
) -> Result<Vec<String>, String> {
    let with_audio = plan.audio_kbps > 0 && pass != 1 && !t.encoder.is_image();
    let gpu = gpu_path(t, clips);
    let text = graph(t, clips, j, plan, with_audio, false, if gpu { Frames::Card } else { Frames::Cpu }, work_dir, under);
    build_args(t, clips, plan, pass, work_dir, out, text, sequence_len(clips, j), gpu, under)
}

// ── The sequence and grid preview (proxy) ────────────────────────────────────────────

/// Bump when the proxy's recipe changes: older files are misses.
const PROXY_VERSION: u32 = 1;
/// The widest proxy picture, in pixels.
pub const PROXY_W: u32 = 640;
/// The proxy's highest frame rate.
const PROXY_FPS: f64 = 30.0;

/// What a proxy joins: a sequence's clips, or a grid's cells.
#[derive(Clone, Debug, PartialEq)]
enum Shape {
    Sequence(Joins),
    Grid(GridSpec),
}

/// The preview of a sequence or a grid: the export's own graph (order, trims, transitions,
/// size match, layout, length mode, sound mode, soundtracks), only smaller and quick to make.
/// Made by [`Proxy::args`], cached by [`Proxy::key`].
#[derive(Clone, Debug, PartialEq)]
pub struct Proxy {
    target: Target,
    clips: Vec<ClipJob>,
    shape: Shape,
    under: Option<Soundtrack>,
    /// The export's plan, brought down to the proxy's size and frame rate.
    plan: EncodePlan,
    with_audio: bool,
    /// Output seconds.
    pub secs: f64,
}

/// The export's plan `p` brought down to at most `max_w` wide and the proxy's frame rate.
fn proxy_plan(p: &EncodePlan, max_w: u32, with_audio: bool) -> EncodePlan {
    let k = (max_w.max(16) as f64 / p.width.max(1) as f64).min(1.0);
    let sc = |x: u32| even(((x as f64 * k).round() as u32).max(2));
    EncodePlan {
        width: sc(p.width),
        height: sc(p.height),
        fps: if p.fps > 0.0 { p.fps.min(PROXY_FPS) } else { PROXY_FPS },
        video_bps: 0,
        audio_kbps: if with_audio { 128 } else { 0 },
        crf: 30,
        content: p.content.map(|(w, h)| (sc(w), sc(h))),
    }
}

/// The target a proxy is made with: x264 ultrafast in Matroska, the rest as the export's.
fn proxy_target(t: &Target) -> Target {
    let mut target = t.clone();
    target.encoder = Encoder::X264;
    target.container = "matroska".into();
    target.archive = false;
    target.cpu_frames = true;
    target.x264_preset = "ultrafast".into();
    target
}

impl Proxy {
    /// The proxy of exporting `clips` joined by `j` (with `under` below them) to `t`, at most
    /// `max_w` pixels wide. The picture keeps the export's shape; the sound is there exactly
    /// when the export has sound.
    pub fn new(t: &Target, clips: &[ClipJob], j: &Joins, under: Option<&Soundtrack>, max_w: u32) -> Result<Proxy, String> {
        if clips.is_empty() {
            return Err("No clips in the sequence".into());
        }
        need_video(clips)?;
        let p = plan_under(t, clips, j, under);
        let with_audio = p.audio_kbps > 0 && !t.encoder.is_image();
        let plan = proxy_plan(&p, max_w, with_audio);
        Ok(Proxy { target: proxy_target(t), clips: clips.to_vec(), shape: Shape::Sequence(j.clone()), under: under.cloned(), plan, with_audio, secs: sequence_len(clips, j) })
    }

    /// The proxy of exporting `clips` as the grid `g` (with `under` below it) to `t`, at most
    /// `max_w` pixels wide: [`grid_plan_under`]'s picture made smaller, the grid's length.
    /// "Loudest cell" plays the largest cell until [`Proxy::follow`] measures it.
    pub fn grid(t: &Target, clips: &[ClipJob], g: &GridSpec, under: Option<&Soundtrack>, max_w: u32) -> Result<Proxy, String> {
        if clips.is_empty() || g.cells.iter().all(|c| c.is_empty()) {
            return Err("No clips in the grid".into());
        }
        need_video(clips)?;
        let p = grid_plan_under(t, clips, g, under);
        let with_audio = p.audio_kbps > 0 && !t.encoder.is_image();
        let plan = proxy_plan(&p, max_w, with_audio);
        let mut g = g.clone();
        g.follow.clear();
        Ok(Proxy { target: proxy_target(t), clips: clips.to_vec(), secs: grid_len(clips, &g), shape: Shape::Grid(g), under: under.cloned(), plan, with_audio })
    }

    pub fn size(&self) -> (u32, u32) {
        (self.plan.width, self.plan.height)
    }

    pub fn has_audio(&self) -> bool {
        self.with_audio
    }

    pub fn is_grid(&self) -> bool {
        matches!(self.shape, Shape::Grid(_))
    }

    /// A grid whose sound follows the loudest cell, and more than one cell could be heard:
    /// [`Proxy::follow`] has something to measure.
    pub fn needs_follow(&self) -> bool {
        match &self.shape {
            Shape::Grid(g) => self.with_audio && g.layout.audio == Audio::Loudest && grid_cells_with_sound(&self.clips, g).nth(1).is_some(),
            Shape::Sequence(_) => false,
        }
    }

    /// Settles "Loudest cell" from each clip's loudness curve (`curve`: index into
    /// [`Proxy::clips`] → [`Curve::points`]), as the export does ([`grid_follow`]). The key
    /// doesn't change: the switches follow from the inputs.
    pub fn follow(&mut self, curve: impl Fn(usize) -> Vec<(f64, f64)>) {
        if let Shape::Grid(g) = &self.shape {
            let g = grid_follow(&self.clips, g, curve);
            self.shape = Shape::Grid(g);
        }
    }

    /// When the sound switches to which cell ("Loudest cell", once [`Proxy::follow`]ed).
    pub fn switches(&self) -> &[(f64, usize)] {
        match &self.shape {
            Shape::Grid(g) => &g.follow,
            Shape::Sequence(_) => &[],
        }
    }

    /// The export's filtergraph at the proxy's size ([`graph`] or [`grid_graph`]: the same
    /// functions the export uses) and the inputs it reads.
    fn graph_inputs(&self, work_dir: &Path) -> (String, Vec<ClipJob>) {
        match &self.shape {
            Shape::Sequence(j) => (graph(&self.target, &self.clips, j, &self.plan, self.with_audio, false, Frames::Cpu, work_dir, self.under.as_ref()), self.clips.clone()),
            Shape::Grid(g) => grid_graph(&self.target, &self.clips, g, &self.plan, self.with_audio, work_dir, self.under.as_ref()),
        }
    }

    /// The export's filtergraph at the proxy's size.
    pub fn graph(&self, work_dir: &Path) -> String {
        self.graph_inputs(work_dir).0
    }

    /// The files the proxy reads: each input clip's source (a grid's long loops read some
    /// again), then the soundtracks.
    pub fn inputs(&self) -> Vec<PathBuf> {
        let (_, inputs) = self.graph_inputs(Path::new("/hasami-proxy-work"));
        let mut v: Vec<PathBuf> = inputs.iter().map(|c| c.source.clone()).collect();
        if self.with_audio {
            v.extend(soundtracks(&inputs, self.under.as_ref()).into_iter().map(|st| st.path.clone()));
        }
        v
    }

    /// The cache key: everything that changes the file (the graph, the argv, the version) and
    /// each input as it is now (`stamp`: its size and time, say), as 16 hex digits. Measured
    /// loudness switches are left out (they follow from the inputs).
    pub fn key(&self, stamp: impl Fn(&Path) -> String) -> String {
        use std::hash::{Hash, Hasher};
        let mut base = self.clone();
        if let Shape::Grid(g) = &mut base.shape {
            g.follow.clear();
        }
        let work = Path::new("/hasami-proxy-work");
        let out = Path::new("/hasami-proxy.mkv");
        let (text, inputs) = base.graph_inputs(work);
        let mut h = std::collections::hash_map::DefaultHasher::new();
        PROXY_VERSION.hash(&mut h);
        text.hash(&mut h);
        base.argv(&inputs, work, out).hash(&mut h);
        for p in base.inputs() {
            stamp(&p).hash(&mut h);
        }
        format!("{:016x}", h.finish())
    }

    /// The argv around the graph script (not written), reading `inputs`.
    fn argv(&self, inputs: &[ClipJob], work_dir: &Path, out: &Path) -> Vec<String> {
        let mut a: Vec<String> = ["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-nostats", "-progress", "pipe:1"].map(s).to_vec();
        for c in inputs {
            a.extend([s("-ss"), num(c.start.max(0.0)), s("-t"), num(c.src_len()), s("-i"), c.source.to_string_lossy().into_owned()]);
        }
        if self.with_audio {
            for st in soundtracks(inputs, self.under.as_ref()) {
                a.extend(soundtrack_input(st));
            }
        }
        a.extend([s("-/filter_complex"), work_dir.join("graph.txt").to_string_lossy().into_owned(), s("-map"), s("[vout]")]);
        if self.with_audio {
            a.extend([s("-map"), s("[aout]")]);
        }
        // A keyframe every half second: scrubbing lands at once.
        let gop = (self.plan.fps / 2.0).round().max(1.0) as u32;
        a.extend(["-c:v", "libx264", "-preset", "ultrafast", "-tune", "fastdecode", "-pix_fmt", "yuv420p", "-crf"].map(s));
        a.extend([s(self.plan.crf), s("-g"), s(gop)]);
        a.extend(sdr_tags());
        if self.with_audio {
            a.extend([s("-c:a"), s("aac"), s("-b:a"), format!("{}k", self.plan.audio_kbps), s("-ac"), s(self.target.audio_channels.clamp(1, 2))]);
        } else {
            a.push(s("-an"));
        }
        a.extend(["-map_metadata", "-1", "-map_chapters", "-1", "-sn", "-dn", "-f", "matroska"].map(s));
        a.push(out.to_string_lossy().into_owned());
        a
    }

    /// Writes the graph to `work_dir/graph.txt` and returns the ffmpeg argv that makes the
    /// proxy at `out` (progress on stdout).
    pub fn args(&self, work_dir: &Path, out: &Path) -> Result<Vec<String>, String> {
        let (text, inputs) = self.graph_inputs(work_dir);
        std::fs::write(work_dir.join("graph.txt"), text).map_err(|e| format!("Can't write the filter script: {e}"))?;
        Ok(self.argv(&inputs, work_dir, out))
    }

    /// The clips, for the loudness curves.
    pub fn clips(&self) -> &[ClipJob] {
        &self.clips
    }

    /// The clips, for `subcache::prepare`. The key is taken before.
    pub fn clips_mut(&mut self) -> &mut [ClipJob] {
        &mut self.clips
    }
}

/// The argv around a filtergraph `graph_text` whose output lasts `dur` seconds.
#[allow(clippy::too_many_arguments)]
fn build_args(t: &Target, clips: &[ClipJob], plan: &EncodePlan, pass: u8, work_dir: &Path, out: &Path, graph_text: String, dur: f64, gpu: bool, under: Option<&Soundtrack>) -> Result<Vec<String>, String> {
    if clips.is_empty() {
        return Err("Nothing to export".into());
    }
    if pass > 2 || (pass > 0 && !t.encoder.two_pass()) {
        return Err(format!("Bad pass {pass} for {}", t.encoder.label()));
    }
    need_video(clips)?;
    let with_audio = plan.audio_kbps > 0 && pass != 1 && !t.encoder.is_image();
    let kept = kept_hdr(t, clips);
    let pf = out_pix_fmt(t, clips);
    if t.encoder == Encoder::Copy {
        return Err("A lossless cut copies the streams: nothing to encode".into());
    }
    let script = work_dir.join("graph.txt");
    std::fs::write(&script, graph_text).map_err(|e| format!("Can't write the filter script: {e}"))?;

    let mut a: Vec<String> = ["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-nostats", "-progress", "pipe:1"].map(s).to_vec();
    for c in clips {
        if gpu {
            a.extend(["-hwaccel", "cuda", "-hwaccel_output_format", "cuda"].map(s));
        }
        a.extend([s("-ss"), num(c.start.max(0.0)), s("-t"), num(c.src_len()), s("-i"), c.source.to_string_lossy().into_owned()]);
    }
    if with_audio {
        for st in soundtracks(clips, under) {
            a.extend(soundtrack_input(st));
        }
    }
    a.extend([s("-/filter_complex"), script.to_string_lossy().into_owned(), s("-map"), s("[vout]")]);
    if with_audio {
        a.extend([s("-map"), s("[aout]")]);
    }

    let passlog = work_dir.join("pass").to_string_lossy().into_owned();
    let two_pass = |a: &mut Vec<String>| {
        if pass > 0 {
            a.extend([s("-pass"), s(pass), s("-passlogfile"), passlog.clone()]);
        }
    };
    let cap = crf_cap(t, dur, plan);
    match t.encoder {
        Encoder::X264 => {
            let preset = if t.x264_preset.is_empty() { "slow" } else { t.x264_preset.as_str() };
            a.extend(["-c:v", "libx264", "-preset", preset, "-pix_fmt", "yuv420p"].map(s));
            if plan.video_bps > 0 {
                a.extend([s("-b:v"), s(plan.video_bps)]);
                two_pass(&mut a);
            } else {
                a.extend([s("-crf"), s(plan.crf)]);
                if cap > 0 {
                    a.extend([s("-maxrate"), s(cap), s("-bufsize"), s(cap * 2)]);
                }
            }
        }
        Encoder::Vp9 | Encoder::Vp910 => {
            let cpu = if pass == 1 { "4" } else { "2" };
            a.extend(["-c:v", "libvpx-vp9", "-pix_fmt", t.encoder.pix_fmt(), "-row-mt", "1", "-deadline", "good", "-cpu-used", cpu].map(s));
            if t.encoder == Encoder::Vp910 {
                a.extend(["-profile:v", "2"].map(s));
            }
            if plan.video_bps > 0 {
                a.extend([s("-b:v"), s(plan.video_bps)]);
                two_pass(&mut a);
            } else {
                a.extend([s("-crf"), s(plan.crf), s("-b:v"), s(cap)]);
            }
        }
        Encoder::Vp8 => {
            a.extend(
                ["-c:v", "libvpx", "-pix_fmt", "yuv420p", "-deadline", "good", "-cpu-used", "1", "-auto-alt-ref", "1", "-lag-in-frames", "16"]
                    .map(s),
            );
            if plan.video_bps > 0 {
                a.extend([s("-b:v"), s(plan.video_bps)]);
                two_pass(&mut a);
            } else {
                // VP8 needs a bitrate with CRF: it is the cap (generous when unsized).
                let cap = if cap > 0 { cap } else { (0.5 * plan.width as f64 * plan.height as f64 * plan.fps) as u64 };
                a.extend([s("-crf"), s(plan.crf), s("-b:v"), s(cap.max(100_000))]);
            }
        }
        Encoder::X265 => {
            // hvc1: the tag Apple's players want. libx265 takes its two-pass through its own
            // parameters (ffmpeg's `-pass` reaches it only in newer builds).
            let preset = if t.archive { t.opts.level.preset() } else { "medium" };
            a.extend(["-c:v", "libx265", "-preset", preset, "-pix_fmt", pf, "-tag:v", "hvc1"].map(s));
            if t.archive && t.opts.animation {
                a.extend(["-tune", "animation"].map(s));
            }
            let mut x = s("log-level=error");
            if plan.video_bps > 0 {
                a.extend([s("-b:v"), s(plan.video_bps)]);
                if pass > 0 {
                    x.push_str(&format!(":pass={pass}:stats={passlog}-x265.log"));
                }
            } else {
                a.extend([s("-crf"), s(plan.crf)]);
                if cap > 0 {
                    a.extend([s("-maxrate"), s(cap), s("-bufsize"), s(cap * 2)]);
                }
                if pass > 0 && t.archive_two_pass() {
                    // Two passes: CRF in both, with a ceiling on the peaks.
                    x.push_str(&format!(":{ARCHIVE_VBV}:pass={pass}:stats={passlog}-x265.log"));
                }
            }
            if let Some(h) = &kept {
                x.push_str(&format!(":colorprim=bt2020:transfer={}:colormatrix=bt2020nc", h.transfer));
                if !h.is_hlg() {
                    x.push_str(":hdr10=1:hdr10-opt=1");
                    if let Some(m) = h.mastering {
                        x.push_str(&format!(":master-display={}", m.x265()));
                    }
                    if let Some((cll, fall)) = h.light {
                        x.push_str(&format!(":max-cll={cll},{fall}"));
                    }
                }
            }
            a.extend([s("-x265-params"), x]);
        }
        Encoder::SvtAv1 => {
            let level = t.opts.level.svt().0.to_string();
            let preset = if t.archive && pass != 1 { level.as_str() } else if pass == 1 { "8" } else { "6" };
            a.extend(["-c:v", "libsvtav1", "-preset", preset, "-pix_fmt", pf].map(s));
            let mut params: Vec<String> = vec![];
            if plan.video_bps > 0 {
                a.extend([s("-b:v"), s(plan.video_bps)]);
                two_pass(&mut a);
            } else {
                a.extend([s("-crf"), s(plan.crf)]);
                if cap > 0 {
                    // Capped CRF: the most it may spend, in kb/s.
                    params.push(format!("mbr={}", (cap / 1000).max(1)));
                }
            }
            if let Some(h) = kept.as_ref().filter(|h| !h.is_hlg()) {
                if let Some(m) = h.mastering {
                    params.push(format!("mastering-display={}", m.svt()));
                }
                if let Some((cll, fall)) = h.light {
                    params.push(format!("content-light={cll},{fall}"));
                }
            }
            if !params.is_empty() {
                a.extend([s("-svtav1-params"), params.join(":")]);
            }
        }
        Encoder::AomAv1 => {
            let cpu = if pass == 1 { "6" } else { "4" };
            a.extend(["-c:v", "libaom-av1", "-cpu-used", cpu, "-row-mt", "1", "-pix_fmt", pf].map(s));
            if plan.video_bps > 0 {
                a.extend([s("-b:v"), s(plan.video_bps)]);
                two_pass(&mut a);
            } else {
                // Constrained quality, as VP9: the CRF with the budget as a ceiling (0 = none).
                a.extend([s("-crf"), s(plan.crf), s("-b:v"), s(cap)]);
            }
        }
        Encoder::HevcNvenc | Encoder::Av1Nvenc if t.archive => {
            // Archive on the card: preset p7; HEVC on a rate with a peak, AV1 on a constant QP.
            a.extend(["-c:v", t.encoder.ffmpeg_name(), "-preset", "p7"].map(s));
            if !gpu {
                a.extend(["-pix_fmt", if kept.is_some() { "p010le" } else { "yuv420p" }].map(s));
            }
            if kept.is_some() && t.encoder == Encoder::HevcNvenc {
                a.extend(["-profile:v", "main10"].map(s));
            }
            if t.encoder == Encoder::HevcNvenc {
                let (avg, peak, buf) = targets::archive_nvenc_rate(plan.width, plan.height);
                a.extend(["-rc", "vbr", "-b:v", &avg.to_string(), "-maxrate", &peak.to_string(), "-bufsize", &buf.to_string(), "-tag:v", "hvc1"].map(s));
            } else {
                a.extend([s("-rc"), s("constqp"), s("-qp"), s(t.crf)]);
            }
        }
        Encoder::HevcNvenc | Encoder::Av1Nvenc | Encoder::H264Nvenc => {
            let preset = if t.nvenc_preset.is_empty() { "p6" } else { t.nvenc_preset.as_str() };
            a.extend(["-c:v", t.encoder.ffmpeg_name(), "-preset", preset, "-tune", "hq", "-pix_fmt", "yuv420p", "-rc", "vbr"].map(s));
            if t.encoder == Encoder::HevcNvenc {
                a.extend(["-tag:v", "hvc1"].map(s));
            }
            if plan.video_bps > 0 {
                // One run: the card's own look-ahead pass, and a peak not far above the mean
                // so the size lands near the budget.
                let b = plan.video_bps;
                a.extend([s("-multipass"), s("fullres"), s("-b:v"), s(b), s("-maxrate"), s(b + b / 2), s("-bufsize"), s(b * 2)]);
            } else {
                a.extend([s("-cq"), s(plan.crf), s("-b:v"), s(0)]);
                if cap > 0 {
                    a.extend([s("-maxrate"), s(cap), s("-bufsize"), s(cap * 2)]);
                }
            }
        }
        Encoder::H264Vt | Encoder::HevcVt => {
            // VideoToolbox (macOS): one pass. 8-bit 4:2:0, or 10-bit Main 10 for kept HDR.
            let ten = kept.is_some() && t.encoder == Encoder::HevcVt;
            a.extend([s("-c:v"), s(t.encoder.ffmpeg_name()), s("-pix_fmt"), s(if ten { "p010le" } else { "yuv420p" })]);
            a.extend(["-profile:v", if ten { "main10" } else if t.encoder == Encoder::HevcVt { "main" } else { "high" }].map(s));
            if t.encoder == Encoder::HevcVt {
                a.extend(["-tag:v", "hvc1"].map(s));
            }
            if t.archive && t.encoder == Encoder::HevcVt {
                // The same rate with a peak as the Archive target on NVENC.
                let (avg, peak, buf) = targets::archive_nvenc_rate(plan.width, plan.height);
                a.extend([s("-b:v"), s(avg), s("-maxrate"), s(peak), s("-bufsize"), s(buf)]);
            } else if plan.video_bps > 0 {
                // A size: the mean rate with a peak not far above it (the export measures and
                // retries, as for NVENC).
                let b = plan.video_bps;
                a.extend([s("-b:v"), s(b), s("-maxrate"), s(b + b / 2), s("-bufsize"), s(b * 2)]);
            } else {
                // Constant quality (Apple silicon): `-q:v` 1–100 from the CRF scale.
                a.extend([s("-q:v"), s(vt_quality(plan.crf))]);
                if cap > 0 {
                    a.extend([s("-maxrate"), s(cap), s("-bufsize"), s(cap * 2)]);
                }
            }
        }
        Encoder::Gif => a.extend(["-loop", "0"].map(s)),
        Encoder::Apng => a.extend(["-c:v", "apng", "-pred", "mixed", "-plays", "0"].map(s)),
        Encoder::Copy => {}
    }
    match &kept {
        // The colours of the kept HDR picture (the mastering data is in the encoder's stream).
        Some(h) => a.extend([s("-color_primaries"), s("bt2020"), s("-color_trc"), h.transfer.clone(), s("-colorspace"), s("bt2020nc")]),
        // Every SDR video says BT.709 itself: no HDR or unknown tag from the source may reach
        // an 8-bit file (browsers then show it wrong, or not at all).
        None if !t.encoder.is_image() => a.extend(sdr_tags()),
        None => {}
    }
    if with_audio {
        let (codec, _) = t.audio_codec();
        a.extend([s("-c:a"), s(codec), s("-b:a"), format!("{}k", plan.audio_kbps), s("-ac"), s(t.audio_channels.clamp(1, 2))]);
    } else {
        a.push(s("-an"));
    }
    a.extend(["-map_metadata", "-1", "-map_chapters", "-1", "-sn", "-dn"].map(s));
    if pass == 1 {
        a.extend(["-f", "null", "-"].map(s));
    } else {
        if t.container == "mp4" {
            a.extend(["-movflags", "+faststart"].map(s));
        }
        a.extend([s("-f"), s(&t.container), out.to_string_lossy().into_owned()]);
    }
    Ok(a)
}

/// VideoToolbox's constant quality (`-q:v`, 1–100, higher is better) for a CRF on the x264
/// scale: CRF 18 → 75, 23 → 63, 28 → 50.
pub fn vt_quality(crf: u32) -> u32 {
    (120.0 - 2.5 * crf as f64).round().clamp(1.0, 100.0) as u32
}

/// ffmpeg argv that writes the clips as numbered PNG frames (`000001.png`…) into `frames_dir`
/// at the plan's size and rate: the input for gifski.
pub fn ffmpeg_frames_args(t: &Target, clips: &[ClipJob], j: &Joins, plan: &EncodePlan, work_dir: &Path, frames_dir: &Path) -> Result<Vec<String>, String> {
    if clips.is_empty() {
        return Err("Nothing to export".into());
    }
    need_video(clips)?;
    let script = work_dir.join("graph.txt");
    std::fs::write(&script, graph(t, clips, j, plan, false, true, Frames::Cpu, work_dir, None)).map_err(|e| format!("Can't write the filter script: {e}"))?;
    let mut a: Vec<String> = ["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-nostats", "-progress", "pipe:1"].map(s).to_vec();
    for c in clips {
        a.extend([s("-ss"), num(c.start.max(0.0)), s("-t"), num(c.src_len()), s("-i"), c.source.to_string_lossy().into_owned()]);
    }
    a.extend([s("-/filter_complex"), script.to_string_lossy().into_owned(), s("-map"), s("[vout]"), s("-an"), s("-sn"), s("-dn")]);
    a.extend(["-c:v", "png", "-compression_level", "1", "-fps_mode", "passthrough", "-f", "image2", "-start_number", "1"].map(s));
    a.push(frames_dir.join("%06d.png").to_string_lossy().into_owned());
    Ok(a)
}

/// gifski argv (without the frames): the plan's size and rate, looping forever.
pub fn gifski_args(plan: &EncodePlan, quality: u32, out: &Path) -> Vec<String> {
    vec![
        s("--quiet"),
        s("--fps"),
        fps_str_plain(plan.fps),
        s("--quality"),
        s(quality.clamp(1, 100)),
        s("--width"),
        s(plan.width),
        s("--height"),
        s(plan.height),
        s("--repeat"),
        s("0"),
        s("--output"),
        out.to_string_lossy().into_owned(),
    ]
}

// ── The mezzanine: the output's picture and sound, made once ───────────────────────────

/// How a mezzanine's source is decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MezzDecode {
    Cpu,
    /// NVDEC; frames come back to system memory at the source size.
    Nvdec,
    /// NVDEC and `scale_cuda`: only the scaled frames come back.
    NvdecScale,
}

/// True when the card can also scale: one clip, no crop, not turned a quarter, no pad (the
/// filters after the scale don't change the size).
pub fn mezz_card_scale_ok(clips: &[ClipJob], grid: Option<&GridSpec>, plan: &EncodePlan) -> bool {
    grid.is_none() && clips.len() == 1 && plan.content.is_none() && clips[0].crop_px().is_none() && clips[0].filters.rotate.is_multiple_of(180) && clips[0].subs.is_none() && clips[0].hdr.is_none()
}

/// Bytes a mezzanine may take on disk (lossless 8-bit 4:2:0 H.264 of busy material stays
/// under ~6 bits a pixel).
pub fn mezz_bytes_estimate(plan: &EncodePlan, dur: f64) -> u64 {
    (plan.width as f64 * plan.height as f64 * plan.fps.max(1.0) * dur.max(0.0) * 6.0 / 8.0) as u64 + 48_000 * 8 * dur.max(0.0) as u64
}

/// ffmpeg argv that writes the output's picture (cut, filtered, scaled to the plan's size and
/// rate, 8-bit 4:2:0) and sound (filtered, 48 kHz float) once, losslessly, into `out` (MKV).
/// The passes then read it through [`mezz_clip`]. Not for GIFs.
#[allow(clippy::too_many_arguments)]
pub fn mezzanine_args(t: &Target, clips: &[ClipJob], j: &Joins, grid: Option<&GridSpec>, plan: &EncodePlan, decode: MezzDecode, work_dir: &Path, out: &Path, under: Option<&Soundtrack>) -> Result<Vec<String>, String> {
    if clips.is_empty() {
        return Err("Nothing to export".into());
    }
    need_video(clips)?;
    let with_audio = plan.audio_kbps > 0 && !t.encoder.is_image();
    let card_scale = decode == MezzDecode::NvdecScale;
    if card_scale && !mezz_card_scale_ok(clips, grid, plan) {
        return Err("The card can't scale this export".into());
    }
    let (text, inputs) = match grid {
        Some(g) => grid_graph(t, clips, g, plan, with_audio, work_dir, under),
        None => (graph(t, clips, j, plan, with_audio, false, if card_scale { Frames::CardScale } else { Frames::Cpu }, work_dir, under), clips.to_vec()),
    };
    let script = work_dir.join("mezz-graph.txt");
    std::fs::write(&script, text).map_err(|e| format!("Can't write the filter script: {e}"))?;
    let mut a: Vec<String> = ["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-nostats", "-progress", "pipe:1"].map(s).to_vec();
    for c in &inputs {
        match decode {
            MezzDecode::Cpu => {}
            MezzDecode::Nvdec => a.extend(["-hwaccel", "cuda"].map(s)),
            MezzDecode::NvdecScale => a.extend(["-hwaccel", "cuda", "-hwaccel_output_format", "cuda"].map(s)),
        }
        a.extend([s("-ss"), num(c.start.max(0.0)), s("-t"), num(c.src_len()), s("-i"), c.source.to_string_lossy().into_owned()]);
    }
    if with_audio {
        for st in soundtracks(&inputs, under) {
            a.extend(soundtrack_input(st));
        }
    }
    a.extend([s("-/filter_complex"), script.to_string_lossy().into_owned(), s("-map"), s("[vout]")]);
    if with_audio {
        a.extend([s("-map"), s("[aout]"), s("-c:a"), s("pcm_f32le")]);
    } else {
        a.push(s("-an"));
    }
    a.extend(["-c:v", "libx264", "-qp", "0", "-preset", "ultrafast", "-pix_fmt", out_pix_fmt(t, clips)].map(s));
    if kept_hdr(t, clips).is_none() {
        a.extend(sdr_tags());
    }
    a.extend(["-map_metadata", "-1", "-map_chapters", "-1", "-sn", "-dn", "-f", "matroska"].map(s));
    a.push(out.to_string_lossy().into_owned());
    Ok(a)
}

/// The mezzanine at `path` as a clip: already cut, filtered and at the plan's size, so the
/// passes only encode it. Use it with the plan's `content` cleared (the pad is in the picture).
/// `hdr`: the HDR the export keeps ([`kept_hdr`]), so the passes tag it again.
pub fn mezz_clip(path: &Path, plan: &EncodePlan, dur: f64, hdr: Option<Hdr>) -> ClipJob {
    ClipJob {
        source: path.to_path_buf(),
        start: 0.0,
        end: dur,
        speed: 1.0,
        mute: false,
        volume: 1.0,
        src_width: plan.width,
        src_height: plan.height,
        src_fps: plan.fps,
        src_has_audio: plan.audio_kbps > 0,
        filters: Filters::default(),
        upscale: false,
        label: String::new(),
        audio_track: 0,
        subs: None,
        hdr,
        soundtrack: None,
    }
}

/// A frame rate as a plain decimal (gifski takes no fractions).
fn fps_str_plain(f: f64) -> String {
    num((f * 100.0).round() / 100.0)
}

/// Makes a name safe for Linux, macOS and Windows: no separators, reserved characters or
/// control characters, no leading/trailing dots or spaces, at most 150 bytes.
pub fn safe_name(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c })
        .collect();
    if out.len() > 150 {
        let mut end = 150;
        while !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
    }
    out.trim_matches(|c: char| c == '.' || c.is_whitespace()).to_string()
}

/// The base name without a media extension ("Sunset.mkv" → "Sunset").
fn base_of(name: &str) -> String {
    let name = name.trim();
    if let Some((stem, ext)) = name.rsplit_once('.')
        && !stem.is_empty()
        && (1..=5).contains(&ext.len())
        && ext.chars().all(|c| c.is_ascii_alphanumeric())
        && ext.chars().any(|c| c.is_ascii_alphabetic())
    {
        return stem.to_string();
    }
    name.to_string()
}

/// "Sunset – <name>.mp4" when the clip has a name of its own; else "Sunset-02.mp4", its place in
/// the export (1-based, `count` clips in all, so the numbers are contiguous and as wide as the
/// count needs, two digits at least), or with `by_time` "Sunset-22m04s.mp4", where it starts in
/// the source. Safe for file systems.
pub fn file_name(template_source_name: &str, clip: &ClipJob, index: usize, count: usize, by_time: bool, target: &Target) -> String {
    let base = safe_name(&base_of(template_source_name));
    let base = if base.is_empty() { "Hasami".to_string() } else { base };
    let label = safe_name(&clip.label);
    if !label.is_empty() {
        return format!("{base} – {label}.{}", target.container);
    }
    let part = if by_time { start_stamp(clip.start) } else { format!("{index:0w$}", w = count.to_string().len().max(2)) };
    format!("{base}-{part}.{}", target.container)
}

/// Where a clip starts, for a file name: `22m04s`, `1h22m04s`.
pub fn start_stamp(secs: f64) -> String {
    let s = (secs.max(0.0) + 1e-3).floor() as u64;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 { format!("{h}h{m:02}m{s:02}s") } else { format!("{m}m{s:02}s") }
}

/// "Sunset – sequence.mp4": the name for several clips joined into one file.
pub fn sequence_file_name(template_source_name: &str, target: &Target) -> String {
    let base = safe_name(&base_of(template_source_name));
    let base = if base.is_empty() { "Hasami".to_string() } else { base };
    format!("{base} – sequence.{}", target.container)
}

/// `name`, then `stem (2).ext`, `(3)`…
pub fn numbered_names(name: &str) -> impl Iterator<Item = String> + use<> {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    std::iter::once(name.to_string()).chain((2..).map(move |n| format!("{stem} ({n}){ext}")))
}

/// `dir/name`, then `dir/stem (2).ext`, `(3)`…
fn candidates(dir: &Path, name: &str) -> impl Iterator<Item = PathBuf> {
    let dir = dir.to_path_buf();
    numbered_names(name).map(move |n| dir.join(n))
}

/// True when both paths lead to one file (through links too).
pub fn same_file(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(x), Ok(y)) = (std::fs::metadata(a), std::fs::metadata(b)) {
            return x.dev() == y.dev() && x.ino() == y.ino();
        }
    }
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

/// `dir/name`, or `dir/stem (2).ext`, `(3)`… when that exists.
pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
    candidates(dir, name).find(|p| !p.exists()).expect("a free name")
}

/// Moves `tmp` to `dir/name` (or the first free `name (n)`) without ever replacing a file,
/// even when two exports finish at the same moment with the same name. Returns the path.
pub fn move_to_free_name(tmp: &Path, dir: &Path, name: &str) -> std::io::Result<PathBuf> {
    for dest in candidates(dir, name).take(10_000) {
        // A hard link fails when the name is taken: the check and the claim are one step.
        match std::fs::hard_link(tmp, &dest) {
            Ok(()) => {
                let _ = std::fs::remove_file(tmp);
                return Ok(dest);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            // File systems without hard links (FAT, some network shares): check, then rename.
            Err(_) => {
                let dest = unique_path(dir, name);
                std::fs::rename(tmp, &dest)?;
                return Ok(dest);
            }
        }
    }
    Err(std::io::Error::other("no free file name"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_keys_follow_what_changes_the_picture_or_sound() {
        use crate::sequence::{SizeMatch, Transition};
        let t = targets::find(&targets::builtin(), "mp4-best").unwrap().clone();
        let c = |a: f64, b: f64| ClipJob {
            source: "/videos/a.mp4".into(),
            start: a,
            end: b,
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
        };
        let stamp = |_: &Path| "1".to_string();
        let clips = vec![c(0.0, 3.0), c(5.0, 8.0)];
        let j = Joins::with(Transition::Fade, 0.5);
        let key = |clips: &[ClipJob], j: &Joins, under: Option<&Soundtrack>| Proxy::new(&t, clips, j, under, PROXY_W).unwrap().key(stamp);
        let k0 = key(&clips, &j, None);
        // The same again: the same key.
        assert_eq!(k0, key(&clips, &j, None));
        assert_eq!(k0.len(), 16);
        // A trim, another order, another style, length, fill or a soundtrack: another key.
        let mut keys = vec![k0.clone()];
        keys.push(key(&[c(0.0, 2.5), c(5.0, 8.0)], &j, None));
        keys.push(key(&[c(5.0, 8.0), c(0.0, 3.0)], &j, None));
        keys.push(key(&clips, &Joins::with(Transition::ZoomIn, 0.5), None));
        keys.push(key(&clips, &Joins::with(Transition::Fade, 1.0), None));
        keys.push(key(&clips, &Joins { fit: SizeMatch::Crop, ..j.clone() }, None));
        let st = Soundtrack::new("/music/song.mp3".into());
        keys.push(key(&clips, &j, Some(&st)));
        let mut later = st.clone();
        later.set_at(2.0);
        keys.push(key(&clips, &j, Some(&later)));
        let n = keys.len();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), n, "keys must differ");
        // A changed file (its stamp): another key.
        let p = Proxy::new(&t, &clips, &j, None, PROXY_W).unwrap();
        assert_ne!(p.key(|_| "2".into()), k0);
        // The picture keeps the export's shape at 640 wide, 30 fps at most.
        assert_eq!(p.size(), (640, 360));
        assert!(p.has_audio());
        assert!((p.secs - 5.5).abs() < 1e-9);
    }
    use crate::grid::{GridLayout, Preset};
    use crate::project::Crop;
    use crate::targets::{builtin, find};

    fn clip() -> ClipJob {
        ClipJob {
            source: PathBuf::from("/media/in.mkv"),
            start: 1.0,
            end: 4.0,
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
        find(&builtin(), id).unwrap().clone()
    }

    fn work() -> PathBuf {
        let d = std::env::temp_dir().join(format!("hasami-encode-test-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn args(t: &Target, clips: &[ClipJob], xf: f64, pass: u8) -> (Vec<String>, String) {
        args_j(t, clips, &Joins::fade(xf), pass)
    }

    fn args_j(t: &Target, clips: &[ClipJob], xf: &Joins, pass: u8) -> (Vec<String>, String) {
        let p = plan(t, clips, xf);
        // One folder per call: tests run in parallel and each reads back its own graph.
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = work().join(format!("{}-{pass}-{}-{}", t.id, clips.len(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        std::fs::create_dir_all(&dir).unwrap();
        let a = ffmpeg_args(t, clips, xf, &p, pass, &dir, Path::new("/out/x"), None).unwrap();
        let g = std::fs::read_to_string(dir.join("graph.txt")).unwrap();
        (a, g)
    }

    fn has(a: &[String], seq: &[&str]) -> bool {
        a.windows(seq.len()).any(|w| w.iter().zip(seq).all(|(x, y)| x == y))
    }

    /// A portrait phone clip without sound, at 25 fps, from another file.
    fn phone() -> ClipJob {
        ClipJob { source: PathBuf::from("/media/phone.mov"), start: 0.0, end: 2.0, src_width: 1080, src_height: 1920, src_fps: 25.0, src_has_audio: false, ..clip() }
    }

    fn burn(kind: SubKind, stream: Option<u32>) -> SubBurn {
        SubBurn { kind, stream, file: None, codec: String::new(), fonts: vec![], style: Default::default() }
    }

    /// Subtitles go after the crop and the turn (inside the picture, upright) and before the
    /// speed change, on the source's clock; the scale to the output comes after them.
    #[test]
    fn subtitles_sit_in_the_chain() {
        let mut c = ClipJob { start: 1324.0, end: 1330.0, speed: 2.0, src_width: 1920, src_height: 1080, subs: Some(burn(SubKind::Ass, Some(1))), ..clip() };
        c.filters.crop = Some(Crop { x: 0.0, y: 0.1, w: 1.0, h: 0.8 });
        c.filters.rotate = 90;
        let (_, g) = args(&target("mp4-best"), &[c.clone()], 0.0, 0);
        let at = |k: &str| g.find(k).unwrap_or_else(|| panic!("{k} in {g}"));
        assert!(g.contains("[0:v:0]setpts=PTS-STARTPTS+1324/TB,crop="), "{g}");
        assert!(at("crop=") < at("transpose=clock") && at("transpose=clock") < at("subtitles=filename=/media/in.mkv:si=1"));
        assert!(at("subtitles=") < at("setpts=PTS-STARTPTS,setpts=PTS/2") && at("setpts=PTS/2") < at("scale="));
        // Pictures: the subtitle stream of the same input, fitted into the turned crop and laid
        // over the bottom before the clock restarts.
        c.subs = Some(burn(SubKind::Image, Some(0)));
        let (_, g) = args(&target("mp4-best"), &[c.clone()], 0.0, 0);
        assert!(g.contains("[0:s:0]scale=1920:1080,scale=864:1920:force_original_aspect_ratio=decrease[sub0]"), "{g}");
        assert!(g.contains("[0:v:0]crop=1920:864:0:108,transpose=clock[geo0]"), "{g}");
        assert!(g.contains("[geo0][sub0]overlay=x=(W-w)/2:y=H-h:eof_action=pass:format=auto,setpts=PTS-STARTPTS,setpts=PTS/2"), "{g}");
        // No crop: the canvas is the frame.
        let plain = ClipJob { subs: Some(burn(SubKind::Image, Some(2))), ..clip() };
        let (_, g) = args(&target("mp4-best"), &[plain], 0.0, 0);
        assert!(g.contains("[0:s:2]scale=640:360[sub0];") && g.contains("[0:v:0]null[geo0]"), "{g}");
        // The sound track picked.
        let (_, g) = args(&target("mp4-best"), &[ClipJob { audio_track: 2, ..clip() }], 0.0, 0);
        assert!(g.contains("[0:a:2]"), "{g}");
        // No card paths with subtitles.
        let t = target("mp4-best");
        assert!(!gpu_path(&t, &[c.clone()]));
        assert!(!mezz_card_scale_ok(&[ClipJob { subs: Some(burn(SubKind::Text, None)), ..clip() }], None, &plan(&t, &[clip()], &Joins::fade(0.0))));
    }

    /// HDR to SDR: tone mapped after the crop, on the output size, before the subtitles; kept
    /// (10-bit, tags) on Archive with Keep HDR.
    #[test]
    fn hdr_is_tone_mapped_before_subtitles() {
        let hdr = Hdr { transfer: "smpte2084".into(), primaries: "bt2020".into(), matrix: "bt2020nc".into(), ..Default::default() };
        let mut c = ClipJob { src_width: 3840, src_height: 2160, hdr: Some(hdr.clone()), subs: Some(burn(SubKind::Ass, Some(0))), ..clip() };
        c.filters.crop = Some(Crop { x: 0.0, y: 0.1, w: 1.0, h: 0.8 });
        let t = target("discord-free");
        let (_, g) = args(&t, &[c.clone()], 0.0, 0);
        let at = |k: &str| g.find(k).unwrap_or_else(|| panic!("{k} in {g}"));
        assert!(at("crop=") < at("scale=") && at("scale=") < at("zscale=tin=smpte2084") && at("tonemap=tonemap=hable") < at("subtitles="), "{g}");
        assert!(!gpu_path(&target("archive-hevc"), &[c.clone()]));
        // Kept: no tone mapping, 10-bit and the HDR tags.
        let a = target("archive-hevc");
        let (args_, g) = args(&a, &[c.clone()], 0.0, 0);
        assert!(!g.contains("tonemap") && g.contains("format=yuv420p10le"), "{g}");
        assert!(has(&args_, &["-pix_fmt", "yuv420p10le"]) && has(&args_, &["-color_trc", "smpte2084"]));
        assert!(args_.iter().any(|x| x.contains("hdr10=1") && x.contains("transfer=smpte2084")), "{args_:?}");
        // SDR sources: nothing changes.
        let (_, g) = args(&t, &[clip()], 0.0, 0);
        assert!(!g.contains("zscale"));
    }

    /// Web: x264 medium CRF 20, AAC 192k, fast start, BT.709 tags; the card at p5. Every SDR
    /// output (and the mezzanine) says BT.709.
    #[test]
    #[cfg_attr(target_os = "macos", ignore = "the NVENC formats are VideoToolbox's on macOS")]
    fn web_recipe_and_sdr_tags() {
        let t = target("web");
        let (a, _) = args(&t, &[clip()], 0.0, 0);
        assert!(has(&a, &["-c:v", "libx264", "-preset", "medium", "-pix_fmt", "yuv420p"]) && has(&a, &["-crf", "20"]), "{a:?}");
        assert!(has(&a, &["-c:a", "aac", "-b:a", "192k"]) && has(&a, &["-movflags", "+faststart"]));
        assert!(has(&a, &["-color_primaries", "bt709", "-color_trc", "bt709", "-colorspace", "bt709"]), "{a:?}");
        let nv = t.with_format_text(Some("h264_nvenc"));
        let (a, _) = args(&nv, &[clip()], 0.0, 0);
        assert!(has(&a, &["-c:v", "h264_nvenc", "-preset", "p5"]) && has(&a, &["-cq", "21"]), "{a:?}");
        for id in ["discord-free", "4chan-tv", "archive-hevc", "archive-av1"] {
            let (a, _) = args(&target(id), &[clip()], 0.0, 0);
            assert!(has(&a, &["-color_trc", "bt709"]), "{id}: {a:?}");
        }
        let (a, _) = args(&target("gif-hq"), &[clip()], 0.0, 0);
        assert!(!a.iter().any(|x| x == "-color_trc"));
        let d = target("discord-free");
        let p = plan(&d, &[clip()], &Joins::fade(0.0));
        let m = mezzanine_args(&d, &[clip()], &Joins::fade(0.0), None, &p, MezzDecode::Cpu, &work(), Path::new("/w/m.mkv"), None).unwrap();
        assert!(has(&m, &["-color_trc", "bt709"]), "{m:?}");
    }

    #[test]
    fn sequence_across_sources_is_normalised() {
        // Two files: 640×360 30 fps with sound, then 1080×1920 25 fps without.
        let t = target("discord-free");
        let clips = [clip(), phone()];
        let (a, g) = args(&t, &clips, 0.5, 0);
        // Each file is its own input, cut where its clip is.
        assert!(has(&a, &["-ss", "1", "-t", "3", "-i", "/media/in.mkv"]));
        assert!(has(&a, &["-ss", "0", "-t", "2", "-i", "/media/phone.mov"]));
        // One frame for all (the first clip's), the portrait clip letterboxed into it.
        let p = plan(&t, &clips, &Joins::fade(0.5));
        assert_eq!((p.width, p.height), (640, 360));
        let fit = format!("scale={w}:{h}:force_original_aspect_ratio=decrease:force_divisible_by=2:flags=lanczos,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2", w = p.width, h = p.height);
        assert_eq!(g.matches(&fit).count(), 2, "{g}");
        // One frame rate (the highest), square pixels, one pixel format.
        assert_eq!(g.matches("fps=30,").count(), 2, "{g}");
        assert_eq!(g.matches("setsar=1,format=yuv420p").count(), 2);
        // The silent clip gets silence of its length, so the sound lines up.
        assert!(g.contains("anullsrc=r=48000:cl=stereo,atrim=duration=2,aformat=sample_fmts=fltp:sample_rates=48000:channel_layouts=stereo[a1]"), "{g}");
        assert!(g.contains("[0:a:0]asetpts=PTS-STARTPTS,aresample=48000,aformat=sample_fmts=fltp:sample_rates=48000:channel_layouts=stereo,apad,atrim=duration=3[a0]"), "{g}");
        // The crossfade joins them, video and sound.
        assert!(g.contains("[v0][v1]xfade=transition=fade:duration=0.5:offset=2.5[vmain]"), "{g}");
        assert!(g.contains("[a0][a1]acrossfade=d=0.5[aout]"), "{g}");
        assert!((sequence_len(&clips, &Joins::fade(0.5)) - 4.5).abs() < 1e-9);
        // Straight cuts: concat of both pairs.
        let (_, g) = args(&t, &clips, 0.0, 0);
        assert!(g.contains("[v0][a0][v1][a1]concat=n=2:v=1:a=1[vmain][aout]"), "{g}");
    }

    // ── Soundtracks ──

    fn song(mode: DubMode) -> Soundtrack {
        Soundtrack { mode, ..Soundtrack::new(PathBuf::from("/media/song.mp3")) }
    }

    fn with_song(st: Soundtrack) -> ClipJob {
        ClipJob { soundtrack: Some(st), ..clip() }
    }

    /// The argv and graph of a sequence or single clip with a soundtrack under it.
    fn args_under(t: &Target, clips: &[ClipJob], under: &Soundtrack) -> (Vec<String>, String) {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = work().join(format!("under-{}", N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        std::fs::create_dir_all(&dir).unwrap();
        let p = plan_under(t, clips, &Joins::fade(0.0), Some(under));
        let a = ffmpeg_args(t, clips, &Joins::fade(0.0), &p, 0, &dir, Path::new("/out/x"), Some(under)).unwrap();
        (a, std::fs::read_to_string(dir.join("graph.txt")).unwrap())
    }

    #[test]
    fn soundtrack_replaces_the_clip_sound() {
        let t = target("discord-free");
        let (a, g) = args(&t, &[with_song(song(DubMode::Replace))], 0.0, 0);
        // Input 1 is the song, read whole from its start: no loop, no seek.
        assert!(has(&a, &["-i", "/media/in.mkv", "-i", "/media/song.mp3"]), "{a:?}");
        assert!(!a.iter().any(|x| x == "-stream_loop"), "{a:?}");
        assert!(!g.contains("[0:a:0]"), "the clip's own sound is dropped: {g}");
        // Padded with silence to the clip's 3 s, the default 1 s fade out at its end.
        assert!(g.contains("[1:a:0]asetpts=PTS-STARTPTS,aresample=48000,aformat=sample_fmts=fltp:sample_rates=48000:channel_layouts=stereo,apad,atrim=duration=3,afade=t=out:st=2:d=1[aout]"), "{g}");
        assert!(has(&a, &["-map", "[aout]"]), "{a:?}");
    }

    #[test]
    fn soundtrack_mixes_with_a_balance() {
        let t = target("discord-free");
        let (_, g) = args(&t, &[with_song(song(DubMode::Mix))], 0.0, 0);
        // Even balance: both at full level, summed under a limiter.
        assert!(g.contains("[0:a:0]asetpts=PTS-STARTPTS,aresample=48000"), "{g}");
        assert!(g.contains("[aouto][aouts]amix=inputs=2:duration=longest:dropout_transition=0:normalize=0,alimiter=limit=0.95:level=0,apad,atrim=duration=3[aout]"), "{g}");
        assert!(!g.contains("volume="), "{g}");
        // Towards the clip: the soundtrack at half, the clip's sound at full; and back.
        let (_, g) = args(&t, &[with_song(Soundtrack { balance: 0.25, ..song(DubMode::Mix) })], 0.0, 0);
        assert!(g.contains("channel_layouts=stereo,volume=0.5,apad"), "{g}");
        let (_, g) = args(&t, &[with_song(Soundtrack { balance: 0.75, volume: 0.8, ..song(DubMode::Mix) })], 0.0, 0);
        assert!(g.contains("[0:a:0]asetpts=PTS-STARTPTS,volume=0.5,aresample"), "{g}");
        assert!(g.contains("channel_layouts=stereo,volume=0.8,apad"), "{g}");
        // The clip's own volume, mute and fades still apply to its own sound.
        let mut c = with_song(song(DubMode::Mix));
        c.volume = 1.5;
        c.filters.fade_in = 0.5;
        let (_, g) = args(&t, &[c.clone()], 0.0, 0);
        assert!(g.contains("[0:a:0]asetpts=PTS-STARTPTS,volume=1.5,afade=t=in:st=0:d=0.5"), "{g}");
        // The clip's fade in fades the soundtrack too.
        assert!(g.contains("atrim=duration=3,afade=t=in:st=0:d=0.5,afade=t=out:st=2:d=1[aouts]"), "{g}");
        c.mute = true;
        let (_, g) = args(&t, &[c], 0.0, 0);
        assert!(!g.contains("[0:a:0]") && !g.contains("amix"), "muted: only the soundtrack: {g}");
    }

    #[test]
    fn soundtrack_offset_delay_and_loop() {
        let t = target("discord-free");
        let st = Soundtrack { offset: 12.5, delay: 2.0, repeat: true, fade_out: 0.0, ..song(DubMode::Replace) };
        let (a, g) = args(&t, &[with_song(st)], 0.0, 0);
        // Looped and seeked on the input; the delay in the graph.
        assert!(has(&a, &["-stream_loop", "-1", "-ss", "12.5", "-i", "/media/song.mp3"]), "{a:?}");
        assert!(g.contains("adelay=delays=2000:all=1,apad,atrim=duration=3[aout]"), "{g}");
        assert!(!g.contains("afade"), "{g}");
    }

    #[test]
    fn soundtrack_ignores_the_clip_speed() {
        let t = target("discord-free");
        let mut c = with_song(song(DubMode::Mix));
        c.speed = 2.0;
        let (_, g) = args(&t, &[c], 0.0, 0);
        // The clip's sound is sped up; the song is only cut to the 1.5 s output.
        assert!(g.contains("[0:a:0]asetpts=PTS-STARTPTS,atempo=2"), "{g}");
        let line = g.lines().find(|l| l.starts_with("[1:a:0]")).unwrap();
        assert!(!line.contains("atempo") && line.contains("atrim=duration=1.5"), "{line}");
    }

    #[test]
    fn soundtrack_gives_a_silent_clip_sound() {
        let t = target("discord-free");
        let silent = ClipJob { src_has_audio: false, ..with_song(song(DubMode::Mix)) };
        assert!(estimate_input(std::slice::from_ref(&silent), &Joins::fade(0.0)).has_audio);
        assert!(plan(&t, std::slice::from_ref(&silent), &Joins::fade(0.0)).audio_kbps > 0);
        let (a, g) = args(&t, &[silent], 0.0, 0);
        assert!(has(&a, &["-map", "[aout]"]) && g.contains("[1:a:0]") && !g.contains("amix"), "{g}");
    }

    #[test]
    fn soundtrack_skipped_without_sound() {
        // A GIF and pass 1 of two never read it.
        let (a, _) = args(&target("gif-hq"), &[with_song(song(DubMode::Replace))], 0.0, 0);
        assert!(!a.iter().any(|x| x == "/media/song.mp3"), "{a:?}");
        let d = target("discord-free");
        let c = with_song(song(DubMode::Replace));
        let p = plan(&d, std::slice::from_ref(&c), &Joins::fade(0.0));
        let a = ffmpeg_args(&d, &[c], &Joins::fade(0.0), &p, 1, &work(), Path::new("/out/x"), None).unwrap();
        assert!(!a.iter().any(|x| x == "/media/song.mp3"), "{a:?}");
    }

    #[test]
    fn soundtracks_in_a_sequence_and_under_it() {
        let t = target("discord-free");
        let other = Soundtrack::new(PathBuf::from("/media/other.flac"));
        let clips = vec![clip(), with_song(song(DubMode::Mix)), ClipJob { src_has_audio: false, ..clip() }];
        let (a, g) = args_under(&t, &clips, &Soundtrack { mode: DubMode::Mix, balance: 0.75, ..other });
        // Inputs: the three clips, the second clip's song, then the one under everything.
        assert!(has(&a, &["-i", "/media/song.mp3", "-i", "/media/other.flac", "-/filter_complex"]), "{a:?}");
        assert!(g.contains("[3:a:0]asetpts") && g.contains("[a1s]"), "{g}");
        assert!(g.contains("concat=n=3:v=1:a=1[vmain][amain]"), "{g}");
        // Under: the joined sound at half, the soundtrack over the 9 s, faded out.
        assert!(g.contains("[amain]volume=0.5[amaino]"), "{g}");
        assert!(g.contains("[4:a:0]asetpts=PTS-STARTPTS,aresample=48000,aformat=sample_fmts=fltp:sample_rates=48000:channel_layouts=stereo,apad,atrim=duration=9,afade=t=out:st=8:d=1[amains]"), "{g}");
        assert!(g.contains("[amaino][amains]amix") && g.contains("atrim=duration=9[aout]"), "{g}");
        // Replace: only the soundtrack under silent clips still gives sound.
        let quiet = vec![ClipJob { src_has_audio: false, ..clip() }, ClipJob { mute: true, ..clip() }];
        assert!(!estimate_input(&quiet, &Joins::fade(0.0)).has_audio);
        let st = Soundtrack::new(PathBuf::from("/media/other.flac"));
        assert!(estimate_input_under(&quiet, &Joins::fade(0.0), Some(&st)).has_audio);
        let (a, g) = args_under(&t, &quiet, &st);
        assert!(has(&a, &["-map", "[aout]"]), "{a:?}");
        assert!(g.contains("[2:a:0]asetpts") && g.contains("atrim=duration=6,afade=t=out:st=5:d=1[aout]"), "{g}");
        assert!(!g.contains("[amain]volume") && g.contains("[amain]anullsink"), "{g}");
    }

    #[test]
    fn soundtrack_under_a_grid() {
        let t = target("discord-free");
        let clips = vec![clip(), with_song(song(DubMode::Replace))];
        let g = spec(Preset::SideBySide, 2);
        let dir = work().join("grid-under");
        std::fs::create_dir_all(&dir).unwrap();
        let st = Soundtrack::new(PathBuf::from("/media/other.flac"));
        let p = grid_plan_under(&t, &clips, &g, Some(&st));
        let a = grid_args(&t, &clips, &g, &p, 0, &dir, Path::new("/out/g.mp4"), Some(&st)).unwrap();
        let text = std::fs::read_to_string(dir.join("graph.txt")).unwrap();
        assert!(has(&a, &["-i", "/media/song.mp3", "-i", "/media/other.flac"]), "{a:?}");
        // Cell 1 hears its song (input 2); the soundtrack under the grid is input 3.
        assert!(text.contains("[2:a:0]asetpts") && text.contains("[3:a:0]asetpts"), "{text}");
        assert!(text.contains("[amain]") && text.contains("[aout]"), "{text}");
    }

    #[test]
    fn soundtrack_preview_sound() {
        let mut c = with_song(Soundtrack { repeat: true, ..song(DubMode::Mix) });
        c.speed = 2.0;
        let dir = work().join("preview-audio");
        std::fs::create_dir_all(&dir).unwrap();
        let a = preview_audio_args(&c, &dir, Path::new("/cache/p.flac")).unwrap();
        let g = std::fs::read_to_string(dir.join("preview-audio.txt")).unwrap();
        // The export's sound, stretched back to the source's clock (mpv plays it at 2×).
        assert!(g.contains("[mixed]atempo=0.5[pa]"), "{g}");
        assert!(has(&a, &["-stream_loop", "-1", "-i", "/media/song.mp3"]), "{a:?}");
        assert!(has(&a, &["-c:a", "flac", "-sample_fmt", "s16", "-ar", "48000", "-ac", "2"]), "{a:?}");
        let z = silence_args(600.0, Path::new("/cache/z.flac"));
        assert!(has(&z, &["-t", "600", "-c:a", "flac", "-sample_fmt", "s16", "-ar", "48000", "-ac", "2"]), "{z:?}");
    }

    fn spec(p: Preset, n: usize) -> GridSpec {
        GridSpec::simple(p, n)
    }

    #[test]
    fn grid_proxies_use_the_export_graph_and_are_keyed_by_the_layout() {
        let t = target("discord-free");
        let stamp = |_: &Path| "1".to_string();
        let mut long = clip();
        long.end = 7.0;
        let clips = vec![long, clip(), ClipJob { source: "/media/b.mkv".into(), ..clip() }];
        let g = spec(Preset::Four, 3);
        let p = Proxy::grid(&t, &clips, &g, None, PROXY_W).unwrap();
        assert!(p.is_grid());
        // The export's size made smaller, the grid's length (the longest cell, held).
        assert_eq!(p.size(), (640, 360));
        assert!((p.secs - grid_len(&clips, &g)).abs() < 1e-9 && (p.secs - 6.0).abs() < 1e-9);
        // The graph is the export's grid graph at the proxy's size.
        let dir = work().join("grid-proxy");
        std::fs::create_dir_all(&dir).unwrap();
        let a = p.args(&dir, Path::new("/cache/g.mkv")).unwrap();
        let text = std::fs::read_to_string(dir.join("graph.txt")).unwrap();
        assert!(text.contains("xstack=inputs=4") && text.contains("tpad=stop_mode=clone"), "{text}");
        assert_eq!(text, grid_graph(&p.target, &clips, &g, &p.plan, true, &dir, None).0);
        assert!(has(&a, &["-c:v", "libx264", "-preset", "ultrafast"]) && has(&a, &["-map", "[aout]"]), "{a:?}");
        // Keys: the same grid, the same key; every change of layout, length, sound, fit, gap
        // or soundtrack another one.
        let key = |g: &GridSpec, under: Option<&Soundtrack>| Proxy::grid(&t, &clips, g, under, PROXY_W).unwrap().key(stamp);
        let k0 = key(&g, None);
        assert_eq!(k0, key(&g, None));
        let mut keys = vec![k0.clone()];
        let mut other = |f: &dyn Fn(&mut GridSpec)| {
            let mut x = g.clone();
            f(&mut x);
            keys.push(key(&x, None));
        };
        other(&|x| x.layout.length = Length::Shortest);
        other(&|x| x.layout.length = Length::Loop);
        other(&|x| x.layout.audio = Audio::Cell(1));
        other(&|x| x.layout.fit = grid::Fit::Fill);
        other(&|x| x.layout.gap = 8);
        other(&|x| x.layout.pad = 0xffffff);
        other(&|x| x.cells.swap(0, 1));
        other(&|x| x.layout.drag(&[], 0, 0.1, 1.0));
        keys.push(key(&g, Some(&Soundtrack::new("/music/song.mp3".into()))));
        let n = keys.len();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), n, "keys must differ");
        // The same layout as a sequence proxy is another file.
        assert_ne!(Proxy::new(&t, &clips, &Joins::default(), None, PROXY_W).unwrap().key(stamp), k0);
        // "Loudest cell": measured switches change the graph but not the key.
        let mut loud = g.clone();
        loud.layout.audio = Audio::Loudest;
        let mut p = Proxy::grid(&t, &clips, &loud, None, PROXY_W).unwrap();
        assert!(p.needs_follow());
        let k = p.key(stamp);
        let before = p.graph(&dir);
        p.follow(|j| if j == 1 { vec![(0.0, -10.0), (6.0, -10.0)] } else { vec![(0.0, -30.0), (6.0, -30.0)] });
        assert_eq!(p.switches(), &[(0.0, 1)]);
        assert_eq!(p.key(stamp), k);
        assert_ne!(p.graph(&dir), before);
        // A GIF has no sound: nothing to measure, no sound in the preview.
        let gif = Proxy::grid(&target("gif-hq"), &clips, &loud, None, PROXY_W).unwrap();
        assert!(!gif.has_audio() && !gif.needs_follow());
        // A grid with no clips in any cell can't be previewed.
        assert!(Proxy::grid(&t, &clips, &GridSpec { cells: vec![vec![]; 4], ..g.clone() }, None, PROXY_W).is_err());
    }

    #[test]
    fn grid_sound_says_which_cells_are_heard_and_where() {
        let t = target("discord-free");
        let silent = ClipJob { src_has_audio: false, ..clip() };
        let clips = [clip(), silent, clip()];
        let mut g = spec(Preset::Three, 3);
        let s = grid_sound(&t, &clips, &g, None);
        assert_eq!(s.iter().map(|c| (c.sound, c.heard)).collect::<Vec<_>>(), vec![(true, true), (false, false), (true, true)]);
        assert!(s.iter().all(|c| c.balance.is_none()));
        g.layout.audio = Audio::Cell(2);
        assert_eq!(grid_sound(&t, &clips, &g, None).iter().map(|c| c.heard).collect::<Vec<_>>(), vec![false, false, true]);
        // Placed by cell: left and right of the centre, never all the way.
        g.layout.audio = Audio::Mix;
        g.layout.pan = true;
        let s = grid_sound(&t, &clips, &g, None);
        assert!(s[0].balance.unwrap() < -0.4 && s[2].balance.unwrap() > 0.4 && s[2].balance.unwrap() <= 0.8, "{s:?}");
        assert_eq!(s[1].balance, None);
        // A GIF hears nothing.
        assert!(grid_sound(&target("gif-hq"), &clips, &g, None).iter().all(|c| !c.heard));
    }

    fn grid_text(t: &Target, clips: &[ClipJob], g: &GridSpec, name: &str) -> (Vec<String>, String, EncodePlan) {
        let dir = work().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let p = grid_plan(t, clips, g);
        let a = grid_args(t, clips, g, &p, 0, &dir, Path::new("/out/g.mp4"), None).unwrap();
        (a, std::fs::read_to_string(dir.join("graph.txt")).unwrap(), p)
    }

    #[test]
    fn grids_stack_clips_and_mix_their_sound() {
        let t = target("discord-free");
        let mut long = clip();
        long.end = 7.0;
        let silent = ClipJob { src_has_audio: false, end: 3.0, ..clip() };
        let clips = [long, silent, clip()];
        // 2 × 2 with three clips: the fourth cell is the pad colour, everything lasts the
        // longest clip, each cell at the clips' size.
        let g = spec(Preset::Four, 3);
        let (a, text, p) = grid_text(&t, &clips, &g, "grid");
        assert_eq!((p.width, p.height), (1280, 720));
        // A tall clip is fitted into a cell of the first clip's size.
        let tall = grid_plan(&t, &[clip(), phone()], &spec(Preset::SideBySide, 2));
        assert_eq!((tall.width, tall.height), (1280, 360));
        assert_eq!(a.iter().filter(|x| *x == "-i").count(), 3);
        assert!(text.contains("xstack=inputs=4:layout=0_0|640_0|0_360|640_360:fill=0x000000[vmain]"), "{text}");
        assert!(text.contains("color=c=0x000000:s=640x360:r=30:d=6"), "{text}");
        assert!(text.contains("tpad=stop_mode=clone:stop_duration=4"), "{text}");
        assert!(text.contains("[a0][a2]amix=inputs=2:duration=longest:dropout_transition=0:normalize=0,alimiter"), "{text}");
        assert_eq!(grid_len(&clips, &g), 6.0);
        // Side by side and stacked: two cells, the rest of the clips left out.
        let g = spec(Preset::SideBySide, 3);
        let (_, text, p) = grid_text(&t, &clips[..2], &g, "grid");
        assert!(text.contains("xstack=inputs=2:layout=0_0|640_0"), "{text}");
        assert!(!text.contains("[2:v:0]"));
        assert_eq!((p.width, p.height), (1280, 360));
        let p = grid_plan(&t, &clips[..2], &spec(Preset::Stacked, 2));
        assert_eq!((p.width, p.height), (640, 720));
        assert_eq!(grid_file_name("Trip.mkv", &t), "Trip – grid.mp4");
    }

    #[test]
    fn grid_cells_fit_or_fill_with_gaps_and_a_pad_colour() {
        let t = target("discord-free");
        let clips = [clip(), phone()];
        let mut g = spec(Preset::SideBySide, 2);
        g.layout.gap = 8;
        g.layout.pad = 0xffffff;
        let (_, text, p) = grid_text(&t, &clips, &g, "grid-fit");
        let half = (p.width - 8) / 2;
        assert!(text.contains(&format!("pad={half}:{}:(ow-iw)/2:(oh-ih)/2:color=0xffffff", p.height)), "{text}");
        assert!(text.contains(&format!("layout=0_0|{}_0:fill=0xffffff", half + 8)), "{text}");
        g.layout.fit = grid::Fit::Fill;
        let (_, text, _) = grid_text(&t, &clips, &g, "grid-fit");
        assert!(text.contains(&format!("force_original_aspect_ratio=increase:flags=lanczos,crop={half}:{}", p.height)), "{text}");
        // One cell: padded to the picture.
        let mut one = GridSpec { layout: GridLayout::preset(Preset::SideBySide), cells: vec![vec![0]], follow: vec![] };
        one.layout.remove(1);
        let (_, text, _) = grid_text(&t, &clips[..1], &one, "grid-fit");
        assert!(text.contains("[c0]pad="), "{text}");
    }

    #[test]
    fn grid_cells_play_sequences_and_follow_the_length_mode() {
        let t = target("discord-free");
        // Cell 0: two clips in a row (3 + 2 s); cell 1: one 3 s clip.
        let mut short = clip();
        short.end = 3.0;
        let clips = [clip(), short, clip()];
        let mut g = GridSpec { layout: GridLayout::preset(Preset::SideBySide), cells: vec![vec![0, 1], vec![2]], follow: vec![] };
        assert_eq!(grid_len(&clips, &g), 5.0);
        let (_, text, _) = grid_text(&t, &clips, &g, "grid-len");
        assert!(text.contains("[c0p0][c0p1]concat=n=2:v=1:a=0[c0v]"), "{text}");
        assert!(text.contains("[d0p0][d0p1]concat=n=2:v=0:a=1[d0a]"), "{text}");
        assert!(text.contains("[c1v]tpad=stop_mode=clone:stop_duration=2[c1]"), "{text}");
        g.layout.length = Length::Shortest;
        assert_eq!(grid_len(&clips, &g), 3.0);
        let (_, text, _) = grid_text(&t, &clips, &g, "grid-len");
        assert!(text.contains("[c0v]trim=duration=3[c0]"), "{text}");
        g.layout.length = Length::Loop;
        assert_eq!(grid_len(&clips, &g), 5.0);
        let (a, text, _) = grid_text(&t, &clips, &g, "grid-len");
        assert!(text.contains("[c1v]loop=loop=-1:size=90:start=0,setpts=N/FRAME_RATE/TB,trim=duration=5[c1]"), "{text}");
        assert!(text.contains("aloop=loop=-1:size=144000:start=0"), "{text}");
        assert_eq!(a.iter().filter(|x| *x == "-i").count(), 3);
        // A long loop at a big size reads its clip again instead of keeping it in memory.
        let mut big = clip();
        big.src_width = 3840;
        big.src_height = 2160;
        big.end = 31.0;
        let mut longer = big.clone();
        longer.end = 61.0;
        let clips = [big, longer];
        let mut g = GridSpec { layout: GridLayout::preset(Preset::SideBySide), cells: vec![vec![0], vec![1]], follow: vec![] };
        g.layout.length = Length::Loop;
        let t = target("mp4-best");
        let (a, text, _) = grid_text(&t, &clips, &g, "grid-len");
        assert_eq!(a.iter().filter(|x| *x == "-i").count(), 3, "{text}");
        assert!(text.contains("[c0p0][c0p1]concat=n=2:v=1:a=0[c0v]"), "{text}");
        assert!(text.contains("[c0v]trim=duration=60[c0]"), "{text}");
    }

    #[test]
    fn grid_audio_modes_pick_their_cells() {
        let t = target("discord-free");
        let quiet = ClipJob { volume: 0.1, ..clip() };
        let clips = [clip(), phone(), quiet];
        let mut g = GridSpec { layout: GridLayout::preset(Preset::Feature), cells: vec![vec![1], vec![0], vec![2]], follow: vec![] };
        let text = |g: &GridSpec| grid_text(&t, &clips, g, "grid-audio").1;
        // Mix: the two cells with sound.
        assert!(text(&g).contains("[a1][a2]amix=inputs=2"));
        g.layout.audio = Audio::Normalise;
        let s = text(&g);
        assert_eq!(s.matches("loudnorm=I=-16").count(), 2, "{s}");
        assert!(s.contains("normalize=0,volume=0.707,alimiter"), "{s}");
        // Placed by where the cells are: the big one on the left is silent, cells 1 and 2 are
        // on the right, side by side in height, so both lean right by the same amount.
        g.layout.pan = true;
        let s = text(&g);
        assert_eq!(s.matches("stereotools=balance_out=0.53[a").count(), 2, "{s}");
        g.layout.pan = false;
        g.layout.audio = Audio::Cell(2);
        let s = text(&g);
        assert!(s.contains("[a2]anull[aout]") && !s.contains("[a1]"), "{s}");
        // The selected cell has no sound: silence.
        g.layout.audio = Audio::Cell(0);
        assert!(text(&g).contains("anullsrc=r=48000:cl=stereo,atrim=duration=3[aout]"));
        // Largest: the big cell is silent, so the largest with sound (cell 1 before 2).
        g.layout.audio = Audio::Largest;
        assert!(text(&g).contains("[a1]anull[aout]"));
        // Loudest, not measured yet: the largest.
        g.layout.audio = Audio::Loudest;
        assert!(text(&g).contains("[a1]anull[aout]"));
        // Measured: a curve per clip (0.1 s steps over its 3 s), its own volume counted.
        let curve = |f: fn(f64) -> f64| (0..30).map(move |k| (k as f64 / 10.0, f(k as f64 / 10.0))).collect::<Vec<_>>();
        let same = grid_follow(&clips, &g, |_| curve(|_| -20.0));
        // The quiet clip (volume 0.1) is 20 dB down: cell 1 plays throughout, alone.
        assert_eq!(same.follow, vec![(0.0, 1)]);
        assert!(text(&same).contains("[a1]anull[aout]"));
        // Cell 1 fades after 1.5 s: cell 2 takes over there (3 dB louder for 1.5 s).
        let fade = |j: usize| if j == 0 { curve(|t| if t < 1.5 { -15.0 } else { -60.0 }) } else { curve(|_| 0.0) };
        let r = grid_follow(&clips, &g, fade);
        assert_eq!(r.follow, vec![(0.0, 1), (1.5, 2)]);
        let s = text(&r);
        assert!(s.contains("volume=eval=frame:volume='clip((1.5-t)/0.15+0.5,0,1)'[a1]"), "{s}");
        assert!(s.contains("volume=eval=frame:volume='clip((t-1.5)/0.15+0.5,0,1)'[a2]"), "{s}");
        assert!(s.contains("[a1][a2]amix=inputs=2"), "{s}");
        // A short burst doesn't take over.
        let burst = |j: usize| if j == 0 { curve(|_| -15.0) } else { curve(|t| if (1.0..1.5).contains(&t) { 10.0 } else { -40.0 }) };
        assert_eq!(grid_follow(&clips, &g, burst).follow, vec![(0.0, 1)]);
        // Digital silence comes as `nan` or `-inf`: silent, so the other cell takes over at once.
        let gone = |j: usize| if j == 0 { curve(|t| if t < 1.5 { -15.0 } else { f64::NAN }) } else { curve(|_| -10.0) };
        assert_eq!(grid_follow(&clips, &g, gone).follow, vec![(0.0, 1), (1.5, 2)]);
        // Other modes are left alone.
        let mut mix = g.clone();
        mix.layout.audio = Audio::Mix;
        assert!(grid_follow(&clips, &mix, |_| panic!("not measured")).follow.is_empty());
        // The curve as ffmpeg prints it, from the clip's start.
        let mut c = Curve::default();
        for l in ["frame:0    pts:211680  pts_time:4.41", "lavfi.r128.M=-120.691", "frame:1    pts:216090  pts_time:4.51", "lavfi.r128.M=-23.5"] {
            c.line(l);
        }
        assert_eq!(c.points, vec![(0.0, -120.691), (0.09999999999999964, -23.5)]);
        let a = loudness_args(&clips[0]);
        assert!(has(&a, &["-map", "0:a:0", "-vn", "-sn", "-af", "ebur128=metadata=1,ametadata=mode=print:key=lavfi.r128.M:file=-"]), "{a:?}");
    }

    #[test]
    #[cfg_attr(target_os = "macos", ignore = "the NVENC formats are VideoToolbox's on macOS")]
    fn hevc_and_av1_recipes() {
        // HEVC for Discord: size-targeted two-pass through x265's own parameters, hvc1 tag.
        let d = target("discord-free").with_format_text(Some("x265"));
        assert_eq!((d.encoder, d.container.as_str()), (Encoder::X265, "mp4"));
        let mut p = plan(&d, &[clip()], &Joins::fade(0.0));
        p.video_bps = 2_000_000;
        let a = ffmpeg_args(&d, &[clip()], &Joins::fade(0.0), &p, 1, &work(), Path::new("/out/x"), None).unwrap();
        assert!(has(&a, &["-b:v", "2000000"]));
        assert!(has(&a, &["-c:v", "libx265"]) && has(&a, &["-tag:v", "hvc1"]), "{a:?}");
        assert!(a.iter().any(|x| x.starts_with("log-level=error:pass=1:stats=")), "{a:?}");
        assert!(!a.iter().any(|x| x == "-pass"));
        // The AV1 preset with no budget: capped-less CRF in WebM with Opus.
        let av1 = target("archive-av1").with_format_text(Some("svtav1"));
        let (a, _) = args(&av1, &[clip()], 0.0, 0);
        assert!(has(&a, &["-c:v", "libsvtav1", "-preset", "6"]) && has(&a, &["-crf", "30"]) && has(&a, &["-c:a", "libopus"]), "{a:?}");
        // Archive levels move SVT-AV1's preset and CRF, and the card's QP.
        let hi = target("archive-av1").with_archive(crate::targets::ArchiveOpts { level: crate::targets::ArchiveLevel::VeryHigh, ..Default::default() });
        let (a, _) = args(&hi, &[clip()], 0.0, 0);
        assert!(has(&a, &["-preset", "3"]) && has(&a, &["-crf", "26"]), "{a:?}");
        let card = target("archive-av1").with_format_text(Some("av1_nvenc:mp4")).with_archive(hi.opts);
        let (a, _) = args(&card, &[clip()], 0.0, 0);
        assert!(has(&a, &["-rc", "constqp", "-qp", "21"]), "{a:?}");
        // The real AV1 small: 10 MB, MP4, sized.
        let small = target("av1-10mb");
        assert_eq!((small.max_bytes, small.container.as_str(), small.encoder), (10_000_000, "mp4", Encoder::SvtAv1));
        assert_eq!(crate::targets::find(&crate::targets::builtin(), "av1-small").unwrap().id, "archive-av1");
        // libaom as MP4: constrained quality, AAC.
        let aom = av1.with_format_text(Some("aom:mp4"));
        assert_eq!((aom.encoder, aom.container.as_str()), (Encoder::AomAv1, "mp4"));
        let (a, _) = args(&aom, &[clip()], 0.0, 0);
        assert!(has(&a, &["-c:v", "libaom-av1"]) && has(&a, &["-c:a", "aac"]), "{a:?}");
        // The card's encoders have no second pass.
        let nv = av1.with_format_text(Some("av1_nvenc"));
        assert_eq!(nv.encoder, Encoder::Av1Nvenc);
        let p = plan(&nv, &[clip()], &Joins::fade(0.0));
        assert!(ffmpeg_args(&nv, &[clip()], &Joins::fade(0.0), &p, 1, &work(), Path::new("/out/x"), None).is_err());
        let (a, _) = args(&nv, &[clip()], 0.0, 0);
        // Archive AV1 on the card: the Archive recipe (constant QP).
        assert!(has(&a, &["-c:v", "av1_nvenc"]) && has(&a, &["-rc", "constqp"]), "{a:?}");
    }

    // ── Archive HEVC ──

    use crate::targets::{ArchiveLevel, ArchiveOpts};

    fn archive(format: Option<&str>, o: ArchiveOpts) -> Target {
        target("archive-hevc").with_format_text(format).with_archive(o)
    }

    #[test]
    fn archive_x265_levels_set_preset_and_crf() {
        let t = archive(None, ArchiveOpts::default());
        assert!(t.archive && t.max_bytes == 0 && t.encoder == Encoder::X265 && t.container == "mp4");
        let (a, g) = args(&t, &[clip()], 0.0, 0);
        assert!(has(&a, &["-c:v", "libx265", "-preset", "medium"]), "{a:?}");
        assert!(has(&a, &["-crf", "26"]) && has(&a, &["-tag:v", "hvc1"]), "{a:?}");
        assert!(has(&a, &["-c:a", "aac", "-b:a", "160k", "-ac", "2"]), "{a:?}");
        assert!(!a.iter().any(|x| x == "-tune" || x == "-hwaccel"), "{a:?}");
        assert!(g.contains("format=yuv420p") && !g.contains("scale_cuda"), "{g}");
        for (level, preset, crf) in [(ArchiveLevel::High, "slow", "25"), (ArchiveLevel::VeryHigh, "veryslow", "24"), (ArchiveLevel::Max, "placebo", "23")] {
            let (a, _) = args(&archive(None, ArchiveOpts { level, ..Default::default() }), &[clip()], 0.0, 0);
            assert!(has(&a, &["-preset", preset]) && has(&a, &["-crf", crf]), "{level:?}: {a:?}");
        }
        // The choices mean nothing to another target.
        let d = target("discord-free").with_archive(ArchiveOpts { level: ArchiveLevel::Max, animation: true, ..Default::default() });
        let (a, _) = args(&d, &[clip()], 0.0, 0);
        assert!(!has(&a, &["-preset", "placebo"]) && !a.iter().any(|x| x == "-tune"), "{a:?}");
    }

    #[test]
    #[cfg_attr(target_os = "macos", ignore = "the NVENC formats are VideoToolbox's on macOS")]
    fn archive_animation_and_two_pass() {
        let t = archive(None, ArchiveOpts { animation: true, ..Default::default() });
        let (a, _) = args(&t, &[clip()], 0.0, 0);
        assert!(has(&a, &["-tune", "animation"]), "{a:?}");
        let t = archive(None, ArchiveOpts { two_pass: true, level: ArchiveLevel::High, ..Default::default() });
        assert!(t.archive_two_pass());
        let (p1, _) = args(&t, &[clip()], 0.0, 1);
        let (p2, _) = args(&t, &[clip()], 0.0, 2);
        let x = |a: &[String]| a.iter().find(|x| x.starts_with("log-level=error")).cloned().unwrap();
        assert!(x(&p1).contains(":vbv-maxrate=20000:vbv-bufsize=25000:pass=1:stats="), "{p1:?}");
        assert!(x(&p2).contains(":vbv-maxrate=20000:vbv-bufsize=25000:pass=2:stats="), "{p2:?}");
        assert!(has(&p1, &["-crf", "25"]) && has(&p2, &["-crf", "25"]));
        assert!(has(&p1, &["-an"]) && has(&p1, &["-f", "null", "-"]) && has(&p2, &["-c:a", "aac"]));
        // Off by default, and not for the card.
        assert!(!archive(None, ArchiveOpts::default()).archive_two_pass());
        assert!(!archive(Some("hevc_nvenc"), ArchiveOpts { two_pass: true, ..Default::default() }).archive_two_pass());
    }

    /// VideoToolbox (macOS): one pass, sized by rate with a peak, else constant quality; HEVC
    /// tagged hvc1 and Main 10 for kept HDR; never the CUDA paths.
    #[test]
    fn videotoolbox_recipes() {
        let mut web = target("web");
        web.encoder = Encoder::H264Vt;
        let (a, g) = args(&web, &[clip()], 0.0, 0);
        assert!(has(&a, &["-c:v", "h264_videotoolbox", "-pix_fmt", "yuv420p", "-profile:v", "high"]), "{a:?}");
        assert!(has(&a, &["-q:v", &vt_quality(web.crf).to_string()]) && !a.iter().any(|x| x == "-hwaccel"), "{a:?}");
        assert!(!g.contains("cuda"), "{g}");
        assert!(ffmpeg_args(&web, &[clip()], &Joins::fade(0.0), &plan(&web, &[clip()], &Joins::fade(0.0)), 1, &work(), Path::new("/out/x"), None).is_err());
        let mut sized = target("discord-free");
        sized.encoder = Encoder::HevcVt;
        let long = ClipJob { end: 300.0, ..clip() };
        let p = plan(&sized, std::slice::from_ref(&long), &Joins::fade(0.0));
        let (a, _) = args(&sized, &[long], 0.0, 0);
        let b = p.video_bps;
        assert!(b > 0 && has(&a, &["-b:v", &b.to_string(), "-maxrate", &(b + b / 2).to_string()]), "{a:?}");
        assert!(has(&a, &["-tag:v", "hvc1"]) && has(&a, &["-profile:v", "main"]), "{a:?}");
        let mut arch = archive(None, ArchiveOpts { keep_hdr: true, ..Default::default() });
        arch.encoder = Encoder::HevcVt;
        assert!(!gpu_path(&arch, &[clip()]));
        let hdr = Hdr { transfer: "smpte2084".into(), primaries: "bt2020".into(), matrix: "bt2020nc".into(), ..Default::default() };
        let (a, _) = args(&arch, &[ClipJob { hdr: Some(hdr), ..clip() }], 0.0, 0);
        assert!(has(&a, &["-pix_fmt", "p010le", "-profile:v", "main10"]) && has(&a, &["-color_primaries", "bt2020"]), "{a:?}");
        assert!(has(&a, &["-b:v", "8000000", "-maxrate", "16000000"]), "{a:?}");
        assert_eq!((vt_quality(18), vt_quality(23), vt_quality(28), vt_quality(60)), (75, 63, 50, 1));
    }

    #[test]
    #[cfg_attr(target_os = "macos", ignore = "the NVENC formats are VideoToolbox's on macOS")]
    fn archive_nvenc_hevc_runs_on_the_card() {
        let t = archive(Some("hevc_nvenc"), ArchiveOpts::default());
        assert_eq!((t.encoder, t.container.as_str()), (Encoder::HevcNvenc, "mp4"));
        let (a, g) = args(&t, &[clip()], 0.0, 0);
        assert!(has(&a, &["-hwaccel", "cuda", "-hwaccel_output_format", "cuda", "-ss"]), "{a:?}");
        assert!(has(&a, &["-c:v", "hevc_nvenc", "-preset", "p7", "-rc", "vbr"]), "{a:?}");
        assert!(has(&a, &["-b:v", "8000000", "-maxrate", "16000000", "-bufsize", "32000000"]), "{a:?}");
        assert!(has(&a, &["-tag:v", "hvc1"]) && has(&a, &["-c:a", "aac", "-b:a", "160k"]), "{a:?}");
        assert!(!a.iter().any(|x| x == "-pix_fmt"), "{a:?}");
        assert!(g.contains("scale_cuda=640:360:format=nv12") && !g.contains("format=yuv420p") && !g.contains(",scale="), "{g}");
        // Above 1080p the rates go up (by the shorter side).
        let big = ClipJob { src_width: 3840, src_height: 2160, ..clip() };
        let (a, _) = args(&t, &[big], 0.0, 0);
        assert!(has(&a, &["-b:v", "10000000", "-maxrate", "20000000", "-bufsize", "40000000"]), "{a:?}");
        // The card has one pass only.
        let p = plan(&t, &[clip()], &Joins::fade(0.0));
        assert!(ffmpeg_args(&t, &[clip()], &Joins::fade(0.0), &p, 1, &work(), Path::new("/out/x"), None).is_err());
    }

    #[test]
    #[cfg_attr(target_os = "macos", ignore = "the NVENC formats are VideoToolbox's on macOS")]
    fn archive_nvenc_av1_is_constant_qp_in_mp4() {
        // AV1 on the card is a format of Archive AV1 (Archive HEVC offers HEVC only).
        let t = target("archive-av1").with_format_text(Some("av1_nvenc:mp4")).with_archive(ArchiveOpts::default());
        assert_eq!((t.encoder, t.container.as_str()), (Encoder::Av1Nvenc, "mp4"));
        let (a, g) = args(&t, &[clip()], 0.0, 0);
        assert!(has(&a, &["-c:v", "av1_nvenc", "-preset", "p7", "-rc", "constqp", "-qp", "25"]), "{a:?}");
        assert!(has(&a, &["-hwaccel", "cuda"]) && has(&a, &["-f", "mp4"]) && !has(&a, &["-tag:v", "hvc1"]), "{a:?}");
        assert!(g.contains("scale_cuda"), "{g}");
    }

    #[test]
    #[cfg_attr(target_os = "macos", ignore = "the NVENC formats are VideoToolbox's on macOS")]
    fn archive_nvenc_leaves_the_card_when_the_frames_need_the_cpu() {
        let t = archive(Some("hevc_nvenc"), ArchiveOpts::default());
        let on_card = |c: &ClipJob, t: &Target| gpu_path(t, std::slice::from_ref(c));
        assert!(on_card(&clip(), &t));
        // Each of these needs frames in system memory.
        let crop = ClipJob { filters: Filters { crop: Some(Crop { x: 0.0, y: 0.0, w: 0.5, h: 0.5 }), ..Filters::default() }, ..clip() };
        let turned = ClipJob { filters: Filters { rotate: 90, ..Filters::default() }, ..clip() };
        let mirrored = ClipJob { filters: Filters { hflip: true, ..Filters::default() }, ..clip() };
        let faded = ClipJob { filters: Filters { fade_in: 1.0, ..Filters::default() }, ..clip() };
        let fast = ClipJob { speed: 2.0, ..clip() };
        let rated = ClipJob { filters: Filters { fps: Some(15.0), ..Filters::default() }, ..clip() };
        for (what, c) in [("crop", &crop), ("rotate", &turned), ("mirror", &mirrored), ("fade", &faded), ("speed", &fast), ("fps", &rated)] {
            assert!(!on_card(c, &t), "{what}");
            let (a, g) = args(&t, std::slice::from_ref(c), 0.0, 0);
            assert!(!a.iter().any(|x| x == "-hwaccel") && has(&a, &["-pix_fmt", "yuv420p"]) && !g.contains("scale_cuda"), "{what}: {a:?}\n{g}");
            assert!(has(&a, &["-c:v", "hevc_nvenc", "-preset", "p7"]) && has(&a, &["-rc", "vbr"]), "{what}: {a:?}");
        }
        // Several clips, pad, and a retry after a failure.
        assert!(!gpu_path(&t, &[clip(), clip()]));
        assert!(!gpu_path(&archive(Some("hevc_nvenc"), ArchiveOpts { pad: true, ..Default::default() }), &[clip()]));
        let mut retry = t.clone();
        retry.cpu_frames = true;
        assert!(!gpu_path(&retry, &[clip()]));
        let (a, _) = args(&retry, &[clip()], 0.0, 0);
        assert!(!a.iter().any(|x| x == "-hwaccel") && has(&a, &["-pix_fmt", "yuv420p"]), "{a:?}");
        // The other targets' NVENC recipe is untouched, and never on the card path.
        let other = target("av1-10mb").with_format_text(Some("av1_nvenc"));
        let (a, _) = args(&other, &[clip()], 0.0, 0);
        assert!(has(&a, &["-preset", "p6", "-tune", "hq"]) && !a.iter().any(|x| x == "-hwaccel"), "{a:?}");
    }

    #[test]
    fn pad_to_16_9_centres_the_picture() {
        use crate::targets::pad_canvas;
        assert_eq!(pad_canvas(1920, 1080), (1920, 1080));
        assert_eq!(pad_canvas(1440, 1080), (1920, 1080));
        assert_eq!(pad_canvas(1920, 800), (1920, 1080));
        assert_eq!(pad_canvas(1080, 1080), (1920, 1080));
        assert_eq!(pad_canvas(1080, 1920), (1080, 1920));
        assert_eq!(pad_canvas(1080, 1350), (1080, 1920));
        assert_eq!(pad_canvas(1920, 1080).0 % 2, 0);
        for (w, h) in [(854, 480), (480, 854), (1002, 334), (334, 1002)] {
            let (cw, ch) = pad_canvas(w, h);
            assert!(cw >= w && ch >= h && cw % 2 == 0 && ch % 2 == 0, "{w}x{h} -> {cw}x{ch}");
        }
        let t = archive(None, ArchiveOpts { pad: true, ..Default::default() });
        let c = ClipJob { src_width: 1024, src_height: 768, ..clip() };
        let p = plan(&t, std::slice::from_ref(&c), &Joins::fade(0.0));
        assert_eq!((p.width, p.height, p.content), (1366, 768, Some((1024, 768))));
        let (_, g) = args(&t, &[c], 0.0, 0);
        assert!(g.contains("scale=1024:768:flags=lanczos,pad=1366:768:(ow-iw)/2:(oh-ih)/2:color=black"), "{g}");
        // Already 16:9: no pad filter at all.
        let (_, g) = args(&t, &[clip()], 0.0, 0);
        assert!(!g.contains("pad="), "{g}");
        // Off: nothing changes.
        let off = archive(None, ArchiveOpts::default());
        assert_eq!(plan(&off, &[clip()], &Joins::fade(0.0)).content, None);
    }

    #[test]
    #[cfg_attr(target_os = "macos", ignore = "the NVENC formats are VideoToolbox's on macOS")]
    fn archive_estimates_say_what_they_use() {
        let c = clip();
        let est = |fmt: Option<&str>| estimate_clips(&archive(fmt, ArchiveOpts::default()), std::slice::from_ref(&c), &Joins::fade(0.0));
        assert!(est(None).detail.contains("CRF 26") && est(None).detail.contains("AAC 160k"), "{}", est(None).detail);
        assert!(est(Some("hevc_nvenc")).detail.contains("8.0 Mb/s VBR"), "{}", est(Some("hevc_nvenc")).detail);
        let av1 = estimate_clips(&target("archive-av1").with_format_text(Some("av1_nvenc:mp4")).with_archive(ArchiveOpts::default()), std::slice::from_ref(&c), &Joins::fade(0.0));
        assert!(av1.detail.contains("QP 25"), "{}", av1.detail);
    }

    #[test]
    fn plain_clip_has_no_own_filters() {
        assert_eq!(video_filters(&clip()), "");
        assert_eq!(audio_filters(&clip()), "");
        assert_eq!(clip().out_len(), 3.0);
        assert_eq!(clip().out_size(), (640, 360));
    }

    #[test]
    fn crop_rotate_flip_fade() {
        let mut c = clip();
        c.filters = Filters {
            crop: Some(Crop { x: 0.25, y: 0.0, w: 0.5, h: 1.0 }),
            rotate: 90,
            hflip: true,
            vflip: true,
            fade_in: 0.5,
            fade_out: 1.0,
            fps: Some(24.0),
            size: None,
        };
        assert_eq!(
            video_filters(&c),
            "crop=320:360:160:0,transpose=clock,hflip,vflip,fps=24,fade=t=in:st=0:d=0.5,fade=t=out:st=2:d=1"
        );
        assert_eq!(c.out_size(), (360, 320));
        assert_eq!(audio_filters(&c), "afade=t=in:st=0:d=0.5,afade=t=out:st=2:d=1");
        c.filters.rotate = 180;
        c.filters.crop = None;
        assert!(video_filters(&c).starts_with("hflip,vflip,hflip,vflip,"));
        c.filters.rotate = 270;
        assert!(video_filters(&c).starts_with("transpose=cclock,"));
        assert_eq!(c.out_size(), (360, 640));
    }

    #[test]
    fn speed_chains() {
        let mut c = clip();
        c.speed = 2.0;
        assert_eq!(video_filters(&c), "setpts=PTS/2,fps=30");
        assert_eq!(audio_filters(&c), "atempo=2");
        assert_eq!(c.out_len(), 1.5);
        c.speed = 4.0;
        assert_eq!(audio_filters(&c), "atempo=2,atempo=2");
        c.speed = 0.25;
        assert_eq!(video_filters(&c), "setpts=PTS/0.25,fps=30");
        assert_eq!(audio_filters(&c), "atempo=0.5,atempo=0.5");
        c.speed = 0.3;
        assert_eq!(audio_filters(&c), "atempo=0.5,atempo=0.6");
        c.speed = 1.5;
        c.volume = 0.5;
        assert_eq!(audio_filters(&c), "atempo=1.5,volume=0.5");
        c.src_fps = 30000.0 / 1001.0;
        assert_eq!(video_filters(&c), "setpts=PTS/1.5,fps=30000/1001");
    }

    #[test]
    fn x264_crf_and_cap() {
        let t = target("mp4-best");
        let (a, g) = args(&t, &[clip()], 0.0, 0);
        assert!(has(&a, &["-ss", "1", "-t", "3", "-i", "/media/in.mkv"]));
        assert!(has(&a, &["-c:v", "libx264", "-preset", "slow"]));
        assert!(has(&a, &["-crf", "18"]));
        assert!(!a.contains(&"-maxrate".to_string()));
        assert!(has(&a, &["-c:a", "aac", "-b:a", "192k", "-ac", "2"]));
        assert!(has(&a, &["-movflags", "+faststart", "-f", "mp4", "/out/x"]));
        assert!(has(&a, &["-progress", "pipe:1"]) && a.contains(&"-nostats".to_string()) && a.contains(&"-y".to_string()));
        assert!(has(&a, &["-map_metadata", "-1"]) && a.contains(&"-sn".to_string()));
        assert!(a.contains(&"-/filter_complex".to_string()));
        assert!(g.contains("[0:v:0]setpts=PTS-STARTPTS,scale=640:360:flags=lanczos,fps=30,trim=duration=3,setsar=1,format=yuv420p[vmain]"), "{g}");
        assert!(g.contains("[0:a:0]asetpts=PTS-STARTPTS,aresample=48000,"), "{g}");
        // Discord: CRF with the budget as a cap.
        let (a, _) = args(&target("discord-free"), &[clip()], 0.0, 0);
        assert!(has(&a, &["-crf", "21", "-maxrate"]));
    }

    #[test]
    fn x264_two_pass() {
        let mut t = target("discord-free");
        t.max_bytes = 300_000;
        let (a1, g1) = args(&t, &[clip()], 0.0, 1);
        assert!(has(&a1, &["-pass", "1", "-passlogfile"]));
        assert!(has(&a1, &["-an"]) && has(&a1, &["-f", "null", "-"]));
        assert!(!g1.contains("aout"));
        let (a2, g2) = args(&t, &[clip()], 0.0, 2);
        assert!(has(&a2, &["-pass", "2"]) && a2.contains(&"-b:v".to_string()));
        assert!(has(&a2, &["-c:a", "aac"]) && g2.contains("[aout]"));
    }

    #[test]
    fn vp8_and_vp9_two_pass() {
        let mut long = clip();
        long.end = 61.0;
        // VP8 is no preset's encoder any more: it is the "More" format of the WebM targets.
        let t = target("4chan-tv").with_format_text(Some("vp8"));
        let (a, _) = args(&t, std::slice::from_ref(&long), 0.0, 2);
        assert!(has(&a, &["-c:v", "libvpx", "-pix_fmt", "yuv420p", "-deadline", "good", "-cpu-used", "1", "-auto-alt-ref", "1", "-lag-in-frames", "16"]));
        assert!(has(&a, &["-pass", "2"]) && has(&a, &["-an"]) && has(&a, &["-f", "webm", "/out/x"]));
        // /tv/ itself is VP9 without sound.
        let (a, _) = args(&target("4chan-tv"), std::slice::from_ref(&long), 0.0, 2);
        assert!(has(&a, &["-c:v", "libvpx-vp9"]) && has(&a, &["-an"]) && has(&a, &["-f", "webm", "/out/x"]));
        // 4chan's MP4: H.264 + AAC under the board's limits, ready to stream.
        let mp4 = target("4chan-gif").with_format_text(Some("mp4"));
        let (a, _) = args(&mp4, std::slice::from_ref(&long), 0.0, 2);
        assert!(has(&a, &["-c:v", "libx264"]) && has(&a, &["-c:a", "aac", "-b:a", "64k", "-ac", "1"]), "{a:?}");
        assert!(has(&a, &["-movflags", "+faststart", "-f", "mp4", "/out/x"]));
        let p = plan(&mp4, std::slice::from_ref(&long), &Joins::fade(0.0));
        assert!(p.video_bps > 0 && crate::optimise::predict_bytes(p.video_bps, p.audio_kbps, 60.0, "mp4") <= mp4.max_bytes);
        let (a, _) = args(&target("4chan-tv").with_format_text(Some("mp4")), std::slice::from_ref(&long), 0.0, 2);
        assert!(has(&a, &["-c:v", "libx264"]) && has(&a, &["-an"]) && !a.contains(&"-c:a".to_string()));
        let t = target("4chan-gif");
        let (a1, _) = args(&t, std::slice::from_ref(&long), 0.0, 1);
        assert!(has(&a1, &["-c:v", "libvpx-vp9", "-pix_fmt", "yuv420p", "-row-mt", "1", "-deadline", "good", "-cpu-used", "4"]));
        let (a2, _) = args(&t, &[long], 0.0, 2);
        assert!(has(&a2, &["-cpu-used", "2"]) && has(&a2, &["-c:a", "libopus", "-b:a", "64k", "-ac", "1"]));
        // A short clip on VP9 uses constrained quality in one pass.
        let (a0, _) = args(&t, &[clip()], 0.0, 0);
        assert!(has(&a0, &["-crf", "31", "-b:v"]));
        assert!(!a0.contains(&"-pass".to_string()));
    }

    #[test]
    fn tiny_clip_cap_stays_in_range() {
        // 0.05 s on 10 MB asked for a 3 Gbit bufsize, which libx264 refuses.
        let mut c = clip();
        c.end = c.start + crate::project::MIN_CLIP;
        let (a, _) = args(&target("discord-free"), &[c.clone()], 0.0, 0);
        let i = a.iter().position(|x| x == "-bufsize").expect("a bufsize");
        assert!(a[i + 1].parse::<u64>().unwrap() <= i32::MAX as u64, "{}", a[i + 1]);
        let (a, _) = args(&target("4chan-wsg"), &[c], 0.0, 0);
        let i = a.iter().position(|x| x == "-b:v").expect("a cap");
        assert!(a[i + 1].parse::<u64>().unwrap() <= MAX_CAP_BPS);
    }

    #[test]
    fn audio_only_sources_are_refused() {
        let mut c = clip();
        c.source = PathBuf::from("/media/song.m4a");
        (c.src_width, c.src_height) = (0, 0);
        let t = target("discord-free");
        let p = plan(&t, std::slice::from_ref(&c), &Joins::fade(0.0));
        let e = ffmpeg_args(&t, std::slice::from_ref(&c), &Joins::fade(0.0), &p, 0, &work(), Path::new("/out/x"), None).unwrap_err();
        assert!(e.contains("song.m4a has no video"), "{e}");
        assert!(ffmpeg_frames_args(&t, &[c], &Joins::fade(0.0), &p, &work(), Path::new("/out/f")).is_err());
    }

    #[test]
    fn video_is_trimmed_to_the_clip() {
        let mut c = clip();
        c.speed = 2.0;
        let (_, g) = args(&target("mp4-best"), &[c], 0.0, 0);
        assert!(g.contains("trim=duration=1.5,setsar=1"), "{g}");
    }

    #[test]
    fn gif_graph() {
        let t = target("gif-hq");
        let (a, g) = args(&t, &[clip()], 0.0, 0);
        assert!(g.contains("scale=480:270:flags=lanczos,fps=15,trim=duration=3,setsar=1[vmain]"), "{g}");
        assert!(g.contains("[vmain]split[ga][gb];[ga]palettegen=stats_mode=diff[gp];[gb][gp]paletteuse=dither=sierra2_4a[vout]"));
        assert!(!g.contains("format=yuv420p") && !g.contains("[aout]"));
        assert!(has(&a, &["-an"]) && has(&a, &["-f", "gif", "/out/x"]) && has(&a, &["-loop", "0"]));
        let p = plan(&t, &[clip()], &Joins::fade(0.0));
        assert!(ffmpeg_args(&t, &[clip()], &Joins::fade(0.0), &p, 1, &work(), Path::new("/out/x"), None).is_err());
    }

    #[test]
    fn gifski_frames_and_args() {
        let t = target("gif-hq");
        let p = plan(&t, &[clip()], &Joins::fade(0.0));
        let dir = work().join("gifski");
        std::fs::create_dir_all(&dir).unwrap();
        let a = ffmpeg_frames_args(&t, &[clip()], &Joins::fade(0.0), &p, &dir, &dir.join("frames")).unwrap();
        let g = std::fs::read_to_string(dir.join("graph.txt")).unwrap();
        assert!(g.contains("[vmain]format=rgb24[vout]") && !g.contains("palettegen"), "{g}");
        assert!(has(&a, &["-c:v", "png"]) && has(&a, &["-f", "image2", "-start_number", "1"]));
        assert!(a.last().unwrap().ends_with("frames/%06d.png"));
        let a = gifski_args(&p, 90, Path::new("/out/x.gif"));
        assert_eq!(a, ["--quiet", "--fps", "15", "--quality", "90", "--width", "480", "--height", "270", "--repeat", "0", "--output", "/out/x.gif"]);
    }

    #[test]
    fn sequence_with_silent_clip() {
        let t = target("mp4-best");
        let mut b = clip();
        b.mute = true;
        b.src_width = 1280;
        b.src_height = 720;
        let (a, g) = args(&t, &[clip(), b], 0.0, 0);
        assert_eq!(a.iter().filter(|x| *x == "-i").count(), 2);
        assert!(g.contains("anullsrc=r=48000:cl=stereo,atrim=duration=3,"), "{g}");
        assert!(g.contains("[v0][a0][v1][a1]concat=n=2:v=1:a=1[vmain][aout]"), "{g}");
        assert!(g.contains("scale=640:360:force_original_aspect_ratio=decrease"), "{g}");
        assert!(!g.contains("[1:a:0]"));
        assert_eq!(sequence_len(&[clip(), clip()], &Joins::fade(0.0)), 6.0);
    }

    #[test]
    fn sequence_crossfade() {
        let t = target("mp4-best");
        let (_, g) = args(&t, &[clip(), clip(), clip()], 0.5, 0);
        assert!(g.contains("[v0][v1]xfade=transition=fade:duration=0.5:offset=2.5[x1]"), "{g}");
        assert!(g.contains("[x1][v2]xfade=transition=fade:duration=0.5:offset=5[vmain]"), "{g}");
        assert!(g.contains("[a0][a1]acrossfade=d=0.5[y1]") && g.contains("[y1][a2]acrossfade=d=0.5[aout]"), "{g}");
        assert_eq!(sequence_len(&[clip(), clip(), clip()], &Joins::fade(0.5)), 8.0);
        // Never longer than half the shortest clip.
        assert_eq!(join_secs(&[clip(), clip()], &Joins::fade(10.0)), vec![1.5]);
        assert!(join_secs(&[clip()], &Joins::fade(1.0)).is_empty());
    }

    /// Every style is its own xfade, and the sound crossfades over the same seconds.
    #[test]
    fn every_transition_is_its_xfade() {
        use crate::sequence::Transition;
        let t = target("mp4-best");
        for tr in Transition::ALL {
            let (_, g) = args_j(&t, &[clip(), clip()], &Joins::with(tr, 1.0), 0);
            match tr.xfade() {
                Some(name) => {
                    assert!(g.contains(&format!("[v0][v1]xfade=transition={name}:duration=1:offset=2[vmain]")), "{tr:?}: {g}");
                    assert!(g.contains("[a0][a1]acrossfade=d=1[aout]"), "{tr:?}: {g}");
                }
                None => {
                    assert!(g.contains("[v0][a0][v1][a1]concat=n=2:v=1:a=1[vmain][aout]"), "{g}");
                    assert!(!g.contains("xfade") && !g.contains("acrossfade"), "{g}");
                }
            }
        }
        assert_eq!(sequence_len(&[clip(), clip()], &Joins::with(Transition::Cut, 1.0)), 6.0);
        assert_eq!(sequence_len(&[clip(), clip()], &Joins::with(Transition::ZoomIn, 1.0)), 5.0);
    }

    /// A cut between two transitions: two-clip concats in the chain, offsets that count the
    /// cut, one time base for every clip.
    #[test]
    fn mixed_joins_chain_xfades_and_cuts() {
        use crate::sequence::Transition;
        let t = target("mp4-best");
        let mut j = Joins::with(Transition::WipeLeft, 0.5);
        j.each = vec![None, Some(Transition::Cut), Some(Transition::CircleOpen)];
        let (_, g) = args_j(&t, &[clip(), clip(), clip(), clip()], &j, 0);
        assert!(g.contains("[v0][v1]xfade=transition=wipeleft:duration=0.5:offset=2.5[x1]"), "{g}");
        assert!(g.contains("[a0][a1]acrossfade=d=0.5[y1]"), "{g}");
        assert!(g.contains("[x1][v2]concat=n=2:v=1:a=0[x2]"), "{g}");
        assert!(g.contains("[y1][a2]concat=n=2:v=0:a=1[y2]"), "{g}");
        // 3 + 3 - 0.5 + 3, less the next 0.5.
        assert!(g.contains("[x2][v3]xfade=transition=circleopen:duration=0.5:offset=8[vmain]"), "{g}");
        assert!(g.contains("[y2][a3]acrossfade=d=0.5[aout]"), "{g}");
        assert_eq!(g.matches(",settb=AVTB[v").count(), 4, "{g}");
        assert_eq!(sequence_len(&[clip(), clip(), clip(), clip()], &j), 11.0);
        // All transitions: no settb.
        let (_, g) = args_j(&t, &[clip(), clip()], &Joins::fade(0.5), 0);
        assert!(!g.contains("settb"), "{g}");
    }

    /// Each join is clamped to half of its shorter clip; the others keep the asked seconds.
    #[test]
    fn transitions_clamp_to_their_neighbours() {
        let t = target("mp4-best");
        let mut short = clip();
        short.end = 2.0; // 1 s
        let clips = [clip(), short, clip()];
        let (_, g) = args_j(&t, &clips, &Joins::fade(2.0), 0);
        assert!(g.contains("[v0][v1]xfade=transition=fade:duration=0.5:offset=2.5[x1]"), "{g}");
        assert!(g.contains("[x1][v2]xfade=transition=fade:duration=0.5:offset=3[vmain]"), "{g}");
        assert_eq!(join_secs(&clips, &Joins::fade(2.0)), vec![0.5, 0.5]);
        assert_eq!(sequence_len(&clips, &Joins::fade(2.0)), 6.0);
        // The estimate counts the shorter length.
        let e = estimate_input(&clips, &Joins::fade(2.0));
        assert_eq!(e.duration, 6.0);
        assert!(estimate_clips(&target("discord-free"), &clips, &Joins::fade(2.0)).bytes <= estimate_clips(&target("discord-free"), &clips, &Joins::cut()).bytes);
    }

    /// Clips of another shape: Crop fills and cuts, Blur fill lays the whole picture over a
    /// blurred copy, each in its own clip's chain; tone mapping stays first.
    #[test]
    fn size_match_crop_and_blur() {
        let t = target("mp4-best");
        let clips = [clip(), phone()];
        let mut j = Joins::fade(0.5);
        j.fit = SizeMatch::Crop;
        let (_, g) = args_j(&t, &clips, &j, 0);
        assert_eq!(g.matches("scale=640:360:force_original_aspect_ratio=increase:flags=lanczos,crop=640:360,fps=30").count(), 2, "{g}");
        assert!(!g.contains("pad=640:360"), "{g}");
        j.fit = SizeMatch::Blur;
        let (_, g) = args_j(&t, &clips, &j, 0);
        assert!(g.contains("split[bg1][fg1];\n[bg1]scale=160:90:force_original_aspect_ratio=increase,crop=160:90,boxblur=11:2,scale=640:360:flags=bilinear[bb1];"), "{g}");
        assert!(g.contains("[fg1]scale=640:360:force_original_aspect_ratio=decrease:force_divisible_by=2:flags=lanczos[ff1];"), "{g}");
        assert!(g.contains("[bb1][ff1]overlay=(W-w)/2:(H-h)/2:format=auto,fps=30,trim=duration=2,setsar=1,format=yuv420p[v1]"), "{g}");
        // An HDR clip is tone mapped before the blur splits it.
        let mut hdr = phone();
        hdr.hdr = Some(Hdr { transfer: "smpte2084".into(), primaries: "bt2020".into(), matrix: "bt2020nc".into(), ..Default::default() });
        let (_, g) = args_j(&t, &[clip(), hdr], &j, 0);
        let tm = g.find("tonemap=tonemap=hable").expect("tone mapped");
        assert!(tm < g.find("split[bg1]").unwrap(), "{g}");
    }

    #[test]
    fn plan_matches_estimate() {
        for id in ["webm-small", "discord-free", "4chan-tv", "gif-hq"] {
            let t = target(id);
            let mut c = clip();
            c.end = 200.0;
            c.src_width = 1920;
            c.src_height = 1080;
            let p = plan(&t, std::slice::from_ref(&c), &Joins::fade(0.0));
            let e = estimate_clips(&t, &[c], &Joins::fade(0.0));
            assert_eq!((p.width, p.height, p.fps, p.audio_kbps), (e.width, e.height, e.fps, e.audio_kbps), "{id}");
            assert_eq!(p.video_bps > 0, e.sized, "{id}");
        }
    }

    #[test]
    fn names() {
        let t = target("discord-free");
        let mut c = clip();
        c.start = 1324.5;
        assert_eq!(file_name("Sunset", &c, 2, 11, false, &t), "Sunset-02.mp4");
        assert_eq!(file_name("Sunset.mkv", &c, 10, 11, false, &t), "Sunset-10.mp4");
        assert_eq!(file_name("v1.2 final", &c, 1, 120, false, &t), "v1.2 final-001.mp4");
        assert_eq!(file_name("Sunset", &c, 2, 11, true, &t), "Sunset-22m04s.mp4");
        assert_eq!(start_stamp(0.0), "0m00s");
        assert_eq!(start_stamp(4925.9), "1h22m05s");
        // A name of the user's own wins, in either style.
        c.label = "the: best/part?".into();
        assert_eq!(file_name("a/b", &c, 1, 3, false, &t), "a_b – the_ best_part_.mp4");
        assert_eq!(file_name("", &c, 1, 3, true, &t), "Hasami – the_ best_part_.mp4");
        assert_eq!(sequence_file_name("Sunset.mp4", &target("gif-hq")), "Sunset – sequence.gif");
        let long = "é".repeat(200);
        assert!(safe_name(&long).len() <= 150);
    }

    #[test]
    fn unique_paths() {
        let dir = work().join("unique");
        std::fs::create_dir_all(&dir).unwrap();
        let _ = std::fs::remove_file(dir.join("a.mp4"));
        let _ = std::fs::remove_file(dir.join("a (2).mp4"));
        assert_eq!(unique_path(&dir, "a.mp4"), dir.join("a.mp4"));
        std::fs::write(dir.join("a.mp4"), b"x").unwrap();
        assert_eq!(unique_path(&dir, "a.mp4"), dir.join("a (2).mp4"));
        std::fs::write(dir.join("a (2).mp4"), b"x").unwrap();
        assert_eq!(unique_path(&dir, "a.mp4"), dir.join("a (3).mp4"));
        assert_eq!(unique_path(&dir, "noext"), dir.join("noext"));
    }

    #[test]
    fn finished_files_never_replace_each_other() {
        let dir = work().join("claim");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.mp4"), b"mine").unwrap();
        // Eight exports of the same clip finish together.
        let threads: Vec<_> = (0..8)
            .map(|i| {
                let dir = dir.clone();
                std::thread::spawn(move || {
                    let tmp = dir.join(format!(".part{i}"));
                    std::fs::write(&tmp, format!("{i}")).unwrap();
                    move_to_free_name(&tmp, &dir, "a.mp4").unwrap()
                })
            })
            .collect();
        let mut got: Vec<PathBuf> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        got.sort();
        got.dedup();
        assert_eq!(got.len(), 8);
        assert_eq!(std::fs::read(dir.join("a.mp4")).unwrap(), b"mine");
        assert!(!got.contains(&dir.join("a.mp4")));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 9, "no temp files left");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mezzanine_is_made_once_and_read_by_the_passes() {
        let t = target("discord-free");
        let c = ClipJob { src_width: 3840, src_height: 2160, end: 61.0, ..clip() };
        let p = plan(&t, std::slice::from_ref(&c), &Joins::fade(0.0));
        let dir = work().join("mezz");
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("m.mkv");
        // On the card: decoded and scaled there, then 8-bit frames to the CPU filters.
        let a = mezzanine_args(&t, std::slice::from_ref(&c), &Joins::fade(0.0), None, &p, MezzDecode::NvdecScale, &dir, &out, None).unwrap();
        assert!(has(&a, &["-hwaccel", "cuda", "-hwaccel_output_format", "cuda", "-ss", "1", "-t", "60", "-i", "/media/in.mkv"]), "{a:?}");
        assert!(has(&a, &["-c:v", "libx264", "-qp", "0", "-preset", "ultrafast", "-pix_fmt", "yuv420p"]));
        assert!(has(&a, &["-map", "[aout]", "-c:a", "pcm_f32le"]));
        assert!(a.ends_with(&["-f".to_string(), "matroska".into(), out.to_string_lossy().into_owned()]));
        let g = std::fs::read_to_string(dir.join("mezz-graph.txt")).unwrap();
        let sc = format!("[0:v:0]setpts=PTS-STARTPTS,scale_cuda={w}:{h}:interp_algo=lanczos:format=yuv420p,hwdownload,format=yuv420p,scale={w}:{h}:flags=lanczos", w = p.width, h = p.height);
        assert!(g.contains(&sc), "{g}");
        // Decoded on the card only, or on the CPU: the usual graph.
        let a = mezzanine_args(&t, std::slice::from_ref(&c), &Joins::fade(0.0), None, &p, MezzDecode::Nvdec, &dir, &out, None).unwrap();
        assert!(has(&a, &["-hwaccel", "cuda", "-ss"]) && !a.iter().any(|x| x == "-hwaccel_output_format"));
        let a = mezzanine_args(&t, std::slice::from_ref(&c), &Joins::fade(0.0), None, &p, MezzDecode::Cpu, &dir, &out, None).unwrap();
        assert!(!a.iter().any(|x| x == "-hwaccel"));
        assert!(!std::fs::read_to_string(dir.join("mezz-graph.txt")).unwrap().contains("cuda"));
        // The card can't scale before a crop or a quarter turn.
        let mut cropped = c.clone();
        cropped.filters.crop = Some(Crop { x: 0.1, y: 0.1, w: 0.5, h: 0.5 });
        assert!(!mezz_card_scale_ok(std::slice::from_ref(&cropped), None, &p));
        assert!(mezzanine_args(&t, &[cropped], &Joins::fade(0.0), None, &p, MezzDecode::NvdecScale, &dir, &out, None).is_err());
        let mut turned = c.clone();
        turned.filters.rotate = 90;
        assert!(!mezz_card_scale_ok(&[turned], None, &p));
        assert!(!mezz_card_scale_ok(&[c.clone(), c.clone()], None, &p));
        // The passes read the mezzanine as a plain clip at the plan's size: nothing to scale.
        let m = mezz_clip(&out, &p, 60.0, None);
        assert_eq!((m.src_width, m.src_height, m.start, m.end, m.src_has_audio), (p.width, p.height, 0.0, 60.0, true));
        assert!(video_filters(&m).is_empty() && audio_filters(&m).is_empty());
        let a = ffmpeg_args(&t, &[m], &Joins::fade(0.0), &p, 2, &dir, Path::new("/out/x"), None).unwrap();
        assert!(has(&a, &["-ss", "0", "-t", "60", "-i", &out.to_string_lossy()]));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
