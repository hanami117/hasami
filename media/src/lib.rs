//! Hasami's media layer: the libmpv preview (software render into BGRA frames) and ffmpeg
//! helpers. No UI code: the app hands frames to Rune's `NativeSurface`.

pub mod frames;
mod keyframes;
pub mod mpv;
pub mod player;
pub mod thumbs;

pub use player::{EventSink, FrameSink, Options, Player, PlayerEvent, Seek, Stats, VideoFrame};

/// `mpv 0.42.0 (client API 2.6)`, or why libmpv can't be used.
pub fn libmpv_version() -> Result<String, String> {
    let lib = mpv::ffi::lib()?;
    let api = unsafe { (lib.client_api_version)() };
    let h = mpv::Handle::create()?;
    h.set_option("config", "no")?;
    h.set_option("vo", "null")?;
    h.set_option("ao", "null")?;
    h.initialize()?;
    let v = h.get_string("mpv-version").unwrap_or_else(|| "mpv".into());
    Ok(format!("{v} (client API {}.{})", api >> 16, api & 0xffff))
}
