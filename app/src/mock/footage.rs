//! Synthetic footage for the mockups: a stylised sunset over water, drawn per pixel by ffmpeg's
//! `geq` (spawned with an argv vector), and a fake but plausible audio envelope.

use std::process::{Command, Stdio};

/// One "video": sky colours top and at the horizon, the sun's glow, and the moment its library
/// thumbnail shows.
pub struct Look {
    top: [u8; 3],
    low: [u8; 3],
    glow: [u8; 3],
    sun_x: f32,
    pub thumb_t: f64,
}

pub const LOOKS: [Look; 5] = [
    Look { top: [34, 24, 66], low: [238, 122, 82], glow: [240, 150, 92], sun_x: 0.62, thumb_t: 24.0 },
    Look { top: [8, 14, 34], low: [44, 78, 128], glow: [120, 150, 220], sun_x: 0.30, thumb_t: 20.0 },
    Look { top: [26, 8, 38], low: [206, 62, 122], glow: [230, 84, 160], sun_x: 0.70, thumb_t: 40.0 },
    Look { top: [16, 36, 54], low: [118, 186, 188], glow: [200, 230, 220], sun_x: 0.45, thumb_t: 8.0 },
    Look { top: [36, 46, 42], low: [142, 170, 128], glow: [204, 214, 170], sun_x: 0.25, thumb_t: 30.0 },
];

fn channel(l: &Look, c: usize) -> String {
    let hill = [16, 13, 22][c];
    let (top, low, glow) = (l.top[c] as f32, l.low[c] as f32, l.glow[c] as f32);
    let sun = [255.0, 238.0, 210.0][c];
    format!(
        "if(between(Y,ld(3),ld(0)),{hill},clip(({top}+{d}*pow(ld(5),2.2)+{glow}*ld(7)+{sun}*if(lt(ld(6),0.045*H)*lt(Y,ld(0)),1,0))*ld(8)*(1-0.004*ld(9))+random(1)*6,0,255))",
        d = low - top,
    )
}

fn geq(l: &Look, t0: f64, dt: f64) -> String {
    // ld(9): time; 0: horizon; 1,2: sun; 3: ridge; 4: mirrored y; 5: sky height; 6: distance
    // to the sun; 7: glow; 8: water shading with ripples.
    let setup = format!(
        "st(9,{t0}+N*{dt});st(0,0.57*H);st(1,W*({sx}-0.002*ld(9)));st(2,H*(0.36+0.0045*ld(9)));\
st(3,ld(0)-(0.05*H+0.03*H*sin(X/W*7.7+1.3)+0.014*H*sin(X/W*24.3)));\
st(4,if(lt(Y,ld(0)),Y,2*ld(0)-Y));st(5,ld(4)/ld(0));st(6,hypot(X-ld(1),ld(4)-ld(2)));\
st(7,exp(-ld(6)/(0.16*H)));st(8,if(lt(Y,ld(0)),1,0.5*(0.82+0.18*sin(Y/H*324+3*sin(X/W*10+ld(9)*2)))));",
        sx = l.sun_x,
    );
    format!(
        "format=rgb24,geq=r='{s}{r}':g='{s}{g}':b='{s}{b}',format=rgba",
        s = setup,
        r = channel(l, 0),
        g = channel(l, 1),
        b = channel(l, 2)
    )
}

/// `n` frames of `look` at `w × h`, at times `t0`, `t0 + dt`, …, as straight RGBA.
pub fn render(look: &Look, w: u32, h: u32, t0: f64, dt: f64, n: usize) -> Result<Vec<Vec<u8>>, String> {
    let ffmpeg = hasami_core::tools::which("ffmpeg").ok_or("no ffmpeg")?;
    let src = format!("color=black:s={w}x{h}:r=1:d={n}");
    let out = Command::new(ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-f", "lavfi", "-i", &src])
        .args(["-vf", &geq(look, t0, dt), "-frames:v", &n.to_string(), "-f", "rawvideo", "-"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("ffmpeg: {e}"))?;
    let one = (w * h * 4) as usize;
    if !out.status.success() || out.stdout.len() != one * n {
        return Err(format!("ffmpeg gave {} bytes: {}", out.stdout.len(), String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(out.stdout.chunks(one).map(<[u8]>::to_vec).collect())
}

/// A plausible audio envelope: phrases of speech-like bursts over a soft music bed.
pub fn wave(duration: f64, step: f64) -> Vec<f32> {
    let n = (duration / step) as usize;
    let mut seed: u32 = 0x9e37_79b9;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        (seed as f32) / (u32::MAX as f32)
    };
    (0..n)
        .map(|i| {
            let t = i as f64 * step;
            let phrase = ((t * 0.55).sin() * 0.5 + 0.5).powf(1.6) as f32;
            let syllable = ((t * 7.3).sin().abs() * (t * 2.1 + 1.0).sin().abs()) as f32;
            let bed = 0.16 + 0.06 * (t * 0.9).sin() as f32;
            (bed + 0.72 * phrase * syllable + 0.12 * rnd()).clamp(0.04, 1.0)
        })
        .collect()
}

/// Encodes `secs` of `look` as a small H.264 clip with a soft noise bed (for the scenes that
/// run the real player and timeline). Slow (`geq` is per pixel): made once and kept.
pub fn make_clip(look: &Look, out: &std::path::Path, w: u32, h: u32, fps: u32, secs: u32) -> Result<(), String> {
    let ffmpeg = hasami_core::tools::which("ffmpeg").ok_or("no ffmpeg")?;
    let src = format!("color=black:s={w}x{h}:r={fps}:d={secs}");
    let audio = format!("anoisesrc=color=pink:amplitude=0.5:d={secs}:seed=7,tremolo=f=0.6:d=0.95,lowpass=f=2600");
    let vf = geq(look, 0.0, 1.0 / fps as f64).replace(",format=rgba", ",format=yuv420p");
    let status = Command::new(ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-f", "lavfi", "-i", &src, "-f", "lavfi", "-i", &audio])
        .args(["-vf", &vf, "-c:v", "libx264", "-preset", "veryfast", "-crf", "20", "-g", "48", "-c:a", "aac", "-b:a", "96k", "-shortest"])
        .arg(out)
        .stdin(Stdio::null())
        .status()
        .map_err(|e| format!("ffmpeg: {e}"))?;
    if status.success() { Ok(()) } else { Err(format!("ffmpeg failed: {status}")) }
}
