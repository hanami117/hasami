//! Thumbnails of a long file from its keyframes, cheaply: one ffmpeg **copies** the keyframe
//! before a time out of the file (it decodes nothing, so it reads little past that frame),
//! and the keyframes that have arrived are then **decoded together** by one more ffmpeg.
//!
//! Seeking and decoding in one go reads far more: a decoder gives its first picture only
//! after it has been fed many more (frame threads, reordering), which on a 4K remux is tens of
//! megabytes per thumbnail.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use hasami_core::probe::MediaInfo;

/// How the copied keyframes of a codec can be put one after another into a single stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stream {
    H264,
    Hevc,
    /// VP9 and AV1, in IVF.
    Ivf,
}

/// `None`: this video is read the plain way (another codec, or a turned picture, which a bare
/// stream would lose).
pub(crate) fn stream_for(info: &MediaInfo) -> Option<Stream> {
    if info.rotation != 0 {
        return None;
    }
    match info.vcodec.as_str() {
        "h264" => Some(Stream::H264),
        "hevc" => Some(Stream::Hevc),
        "vp9" | "av1" => Some(Stream::Ivf),
        _ => None,
    }
}

impl Stream {
    fn format(self) -> &'static str {
        match self {
            Stream::H264 => "h264",
            Stream::Hevc => "hevc",
            Stream::Ivf => "ivf",
        }
    }

    /// What the copy does to the frame so it stands on its own: start codes, and the parameter
    /// sets in front (an open-GOP keyframe doesn't carry them).
    fn filters(self) -> Option<&'static str> {
        match self {
            Stream::H264 => Some("h264_mp4toannexb,dump_extra=freq=keyframe"),
            Stream::Hevc => Some("hevc_mp4toannexb,dump_extra=freq=keyframe"),
            Stream::Ivf => None,
        }
    }
}

/// Whether this copied keyframe may be decoded in the same stream as others. Only an IDR one
/// (H.264, HEVC): the others (open GOP, a CRA in HEVC) either come back out of order or, after
/// the "end of sequence" that keeps them apart, make the decoder drop the picture before them. Each
/// of those is decoded on its own.
pub(crate) fn joins(stream: Stream, key: &[u8]) -> bool {
    match stream {
        Stream::H264 => first_slice(key, false) == Some(5),
        Stream::Hevc => matches!(first_slice(key, true), Some(19 | 20)),
        Stream::Ivf => true,
    }
}

/// The NAL unit type of the first picture's slice in `key`.
fn first_slice(key: &[u8], hevc: bool) -> Option<u8> {
    key.windows(4).filter(|w| w[..3] == [0, 0, 1]).map(|w| if hevc { (w[3] >> 1) & 0x3f } else { w[3] & 0x1f }).find(|t| if hevc { *t < 32 } else { (1..=5).contains(t) })
}

const IVF_HEADER: usize = 32;
const IVF_FRAME_HEADER: usize = 12;

/// The keyframes as one stream, each to be decoded on its own.
fn join(stream: Stream, keys: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::with_capacity(keys.iter().map(|k| k.len() + 8).sum());
    match stream {
        // An "end of sequence" unit after each: the decoder gives out the picture and forgets
        // it, so the next keyframe is not ordered against it.
        Stream::H264 | Stream::Hevc => {
            let end: &[u8] = if stream == Stream::H264 { &[0, 0, 0, 1, 0x0a] } else { &[0, 0, 0, 1, 0x48, 0x01] };
            for k in keys {
                out.extend_from_slice(k);
                out.extend_from_slice(end);
            }
        }
        // One file header, then every frame with its place as the timestamp.
        Stream::Ivf => {
            for (i, k) in keys.iter().enumerate() {
                if k.len() <= IVF_HEADER + IVF_FRAME_HEADER {
                    continue;
                }
                if out.is_empty() {
                    out.extend_from_slice(&k[..IVF_HEADER]);
                }
                let frame = &k[IVF_HEADER..];
                out.extend_from_slice(&frame[..4]);
                out.extend_from_slice(&(i as u64).to_le_bytes());
                out.extend_from_slice(&frame[IVF_FRAME_HEADER..]);
            }
        }
    }
    out
}

/// The keyframe at or before `t`, as the file holds it.
pub(crate) fn copy(ffmpeg: &Path, path: &Path, t: f64, stream: Stream) -> Option<Vec<u8>> {
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin"])
        // The codec is known: no need to read megabytes to find out about every subtitle track.
        .args(["-probesize", "100000", "-analyzeduration", "0"])
        .args(["-noaccurate_seek", "-ss", &format!("{t:.3}"), "-i"])
        .arg(path)
        .args(["-map", "0:v:0", "-an", "-sn", "-dn", "-c:v", "copy", "-frames:v", "1"]);
    if let Some(f) = stream.filters() {
        cmd.args(["-bsf:v", f]);
    }
    let out = cmd
        .args(["-f", stream.format(), "pipe:1"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    (out.status.success() && !out.stdout.is_empty()).then_some(out.stdout)
}

/// The pictures of `joined` through `vf`, `one` bytes each.
fn run(ffmpeg: &Path, stream: Stream, vf: &str, joined: Vec<u8>) -> Option<Vec<u8>> {
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-loglevel", "error"]);
    // A keyframe that is not a clean starting point (open GOP) is still shown.
    if stream == Stream::H264 {
        cmd.args(["-flags2", "showall"]);
    }
    let mut child = cmd
        .args(["-f", stream.format(), "-i", "pipe:0", "-map", "0:v:0", "-vf", vf, "-fps_mode", "passthrough", "-f", "rawvideo", "pipe:1"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut input = child.stdin.take()?;
    // Written from another thread: ffmpeg gives pictures back while it is still being fed.
    let writer = std::thread::spawn(move || {
        let _ = input.write_all(&joined);
    });
    let out = child.wait_with_output().ok();
    let _ = writer.join();
    Some(out?.stdout)
}

/// One picture per keyframe, in order, from one stream; `None` when that doesn't give exactly
/// one each.
pub(crate) fn decode_joined(ffmpeg: &Path, stream: Stream, vf: &str, one: usize, keys: &[&[u8]]) -> Option<Vec<Vec<u8>>> {
    let out = run(ffmpeg, stream, vf, join(stream, keys))?;
    (out.len() == one * keys.len()).then(|| out.chunks_exact(one).map(<[u8]>::to_vec).collect())
}

/// One picture per keyframe, in order; `None` for the ones that can't be decoded. All at once
/// when that gives exactly one picture each, else one at a time (so one bad frame doesn't shift
/// the others).
pub(crate) fn decode(ffmpeg: &Path, stream: Stream, vf: &str, one: usize, keys: &[&[u8]]) -> Vec<Option<Vec<u8>>> {
    if keys.is_empty() {
        return Vec::new();
    }
    if let Some(all) = decode_joined(ffmpeg, stream, vf, one, keys) {
        return all.into_iter().map(Some).collect();
    }
    if keys.len() == 1 {
        return vec![None];
    }
    keys.iter().map(|k| decode(ffmpeg, stream, vf, one, &[k]).pop().flatten()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_codecs_that_join_and_upright_pictures() {
        let info = |codec: &str, rotation| MediaInfo { vcodec: codec.into(), rotation, ..Default::default() };
        assert_eq!(stream_for(&info("hevc", 0)), Some(Stream::Hevc));
        assert_eq!(stream_for(&info("av1", 0)), Some(Stream::Ivf));
        assert_eq!(stream_for(&info("h264", 90)), None);
        assert_eq!(stream_for(&info("mpeg4", 0)), None);
    }

    #[test]
    fn only_idr_keyframes_are_joined() {
        // SPS, PPS, then an IDR slice; or a plain I slice.
        let key = |slice: u8| [0, 0, 0, 1, 0x67, 9, 0, 0, 1, 0x68, 9, 0, 0, 1, slice, 9];
        assert!(joins(Stream::H264, &key(0x65)) && !joins(Stream::H264, &key(0x41)));
        // HEVC: VPS, SPS, then an IDR_W_RADL (19) or a CRA (21) slice.
        let hevc = |t: u8| [0, 0, 0, 1, 0x40, 1, 9, 0, 0, 1, 0x42, 1, 9, 0, 0, 1, t << 1, 1, 9];
        assert!(joins(Stream::Hevc, &hevc(19)) && joins(Stream::Hevc, &hevc(20)) && !joins(Stream::Hevc, &hevc(21)));
    }

    #[test]
    fn joined_streams() {
        let j = join(Stream::Hevc, &[b"AA", b"B"]);
        assert_eq!(j, [b"AA".as_slice(), &[0, 0, 0, 1, 0x48, 0x01], b"B", &[0, 0, 0, 1, 0x48, 0x01]].concat());
        // IVF: one file header, and the frames numbered.
        let ivf = |data: u8| [vec![b'H'; 32], vec![1, 0, 0, 0], vec![9; 8], vec![data]].concat();
        let j = join(Stream::Ivf, &[&ivf(7), &ivf(8)]);
        assert_eq!(j.len(), 32 + 2 * 13);
        assert_eq!((j[32 + 4], j[32 + 12], j[45 + 4], j[45 + 12]), (0, 7, 1, 8));
    }
}
