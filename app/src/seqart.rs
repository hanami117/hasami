//! The transition picker's small moving pictures: two generated test pictures (a warm one
//! with stripes, a cool one with a disc) joined by each transition, drawn in Rust with the
//! same idea as ffmpeg's `xfade` style. No ffmpeg, no files: a frame is 80×45 pixels, made
//! when it is shown.
//!
//! While the sequence timeline is open a thread steps every tile at 15 fps through a loop (the
//! first picture, the transition, the second picture) and hands the frames to the tiles'
//! [`Pixels`]: the window uploads them without building the view again. Headless, with
//! "Reduce motion", or when the timeline is closed, each tile holds the middle of its transition.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use hasami_core::sequence::Transition;
use rune::Pixels;

pub const W: u32 = 80;
pub const H: u32 = 45;
/// Frames of the loop: hold, transition, hold.
const HOLD: usize = 8;
const MOVE: usize = 18;
const LOOP: usize = HOLD + MOVE + HOLD;
const TICK: Duration = Duration::from_millis(66);

pub struct Art {
    /// One picture per [`Transition::ALL`].
    pub tiles: Vec<Pixels>,
    running: Arc<AtomicBool>,
}

impl Default for Art {
    fn default() -> Self {
        let tiles: Vec<Pixels> = Transition::ALL.iter().map(|_| Pixels::new()).collect();
        let art = Art { tiles, running: Arc::new(AtomicBool::new(false)) };
        art.still();
        art
    }
}

impl std::fmt::Debug for Art {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Art")
    }
}

impl Art {
    /// The tile of a transition.
    pub fn tile(&self, t: Transition) -> &Pixels {
        let i = Transition::ALL.iter().position(|x| *x == t).unwrap_or(0);
        &self.tiles[i]
    }

    /// Every tile at the middle of its transition.
    pub fn still(&self) {
        for (t, p) in Transition::ALL.iter().zip(&self.tiles) {
            p.set(W, H, frame(*t, 0.5));
        }
    }

    /// Starts the loop (once; never headless).
    pub fn start(&self) {
        if rune::is_headless() || self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        let running = self.running.clone();
        let tiles = self.tiles.clone();
        let spawned = std::thread::Builder::new().name("seq-art".into()).spawn(move || {
            let mut n = 0usize;
            while running.load(Ordering::SeqCst) {
                let p = progress(n % LOOP);
                for (t, px) in Transition::ALL.iter().zip(&tiles) {
                    px.set(W, H, frame(*t, p));
                }
                n += 1;
                std::thread::sleep(TICK);
            }
        });
        if spawned.is_err() {
            self.running.store(false, Ordering::SeqCst);
        }
    }

    /// Stops the loop and leaves the tiles still.
    pub fn stop(&self) {
        if self.running.swap(false, Ordering::SeqCst) {
            self.still();
        }
    }

    pub fn running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }
}

/// The loop's frame `n` as transition progress (eased).
fn progress(n: usize) -> f32 {
    if n < HOLD {
        return 0.0;
    }
    if n >= HOLD + MOVE {
        return 1.0;
    }
    let x = (n - HOLD) as f32 / (MOVE - 1) as f32;
    x * x * (3.0 - 2.0 * x)
}

type Rgb = [f32; 3];

/// The first picture: a warm gradient with light diagonal stripes.
fn pic_a(x: f32, y: f32) -> Rgb {
    let u = x / W as f32;
    let base = [1.0 - 0.15 * u, 0.44 - 0.2 * u, 0.26 - 0.1 * u];
    let stripe = ((x + y) / 7.0).floor() as i32 % 2 == 0;
    if stripe { base } else { [base[0] * 0.82, base[1] * 0.82, base[2] * 0.82] }
}

/// The second picture: a cool gradient with a light disc.
fn pic_b(x: f32, y: f32) -> Rgb {
    let v = y / H as f32;
    let (dx, dy) = (x - W as f32 * 0.62, y - H as f32 * 0.5);
    if dx * dx + dy * dy < 13.0 * 13.0 {
        return [0.86, 0.95, 0.97];
    }
    [0.12 + 0.08 * v, 0.42 - 0.12 * v, 0.62 - 0.1 * v]
}

fn mix(a: Rgb, b: Rgb, k: f32) -> Rgb {
    if k <= 0.0 {
        return a;
    }
    if k >= 1.0 {
        return b;
    }
    [a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k, a[2] + (b[2] - a[2]) * k]
}

fn scale(a: Rgb, k: f32) -> Rgb {
    [a[0] * k, a[1] * k, a[2] * k]
}

/// A fixed noise per pixel (0..1), for the dissolve.
fn noise(x: u32, y: u32) -> f32 {
    let mut h = x.wrapping_mul(374_761_393) ^ y.wrapping_mul(668_265_263);
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    (h >> 8) as f32 / (1u32 << 24) as f32
}

/// One pixel of transition `t` at progress `p` (0 = the first picture, 1 = the second).
fn pixel(t: Transition, p: f32, x: u32, y: u32) -> Rgb {
    let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
    let (w, h) = (W as f32, H as f32);
    match t {
        Transition::Cut => if p < 0.5 { pic_a(fx, fy) } else { pic_b(fx, fy) },
        Transition::Fade => mix(pic_a(fx, fy), pic_b(fx, fy), p),
        Transition::FadeBlack | Transition::FadeWhite => {
            let to = if t == Transition::FadeBlack { [0.0; 3] } else { [1.0; 3] };
            if p < 0.5 { mix(pic_a(fx, fy), to, p * 2.0) } else { mix(to, pic_b(fx, fy), p * 2.0 - 1.0) }
        }
        Transition::Dissolve => if noise(x, y) < p { pic_b(fx, fy) } else { pic_a(fx, fy) },
        // The second picture comes in from the right behind a moving edge.
        Transition::WipeLeft => if fx > w * (1.0 - p) { pic_b(fx, fy) } else { pic_a(fx, fy) },
        // Both move left: the first leaves, the second follows it in.
        Transition::SlideLeft => {
            let sx = fx + p * w;
            if sx < w { pic_a(sx, fy) } else { pic_b(sx - w, fy) }
        }
        Transition::CircleOpen => {
            let (dx, dy) = (fx - w / 2.0, fy - h / 2.0);
            let r = (w * w + h * h).sqrt() / 2.0 * p;
            if dx * dx + dy * dy < r * r { pic_b(fx, fy) } else { pic_a(fx, fy) }
        }
        // The first picture grows from the centre while it fades into the second.
        Transition::ZoomIn => {
            let z = 1.0 + p;
            let a = pic_a(w / 2.0 + (fx - w / 2.0) / z, h / 2.0 + (fy - h / 2.0) / z);
            let k = ((p - 0.55) / 0.45).clamp(0.0, 1.0);
            mix(a, pic_b(fx, fy), k)
        }
    }
}

/// The RGBA frame of transition `t` at progress `p`.
pub fn frame(t: Transition, p: f32) -> Vec<u8> {
    let mut v = Vec::with_capacity((W * H * 4) as usize);
    for y in 0..H {
        for x in 0..W {
            let c = scale(pixel(t, p, x, y), 255.0);
            v.extend([c[0].clamp(0.0, 255.0) as u8, c[1].clamp(0.0, 255.0) as u8, c[2].clamp(0.0, 255.0) as u8, 255]);
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_start_on_one_picture_and_end_on_the_other() {
        let a = frame(Transition::Cut, 0.0);
        let b = frame(Transition::Cut, 1.0);
        assert_eq!(a.len(), (W * H * 4) as usize);
        for t in Transition::ALL {
            assert_eq!(frame(t, 0.0), a, "{t:?} starts on the first picture");
            assert_eq!(frame(t, 1.0), b, "{t:?} ends on the second picture");
        }
        // Each transition's middle is its own.
        let mids: Vec<Vec<u8>> = Transition::ALL.iter().map(|t| frame(*t, 0.5)).collect();
        for i in 0..mids.len() {
            for j in i + 1..mids.len() {
                assert_ne!(mids[i], mids[j], "{:?} vs {:?}", Transition::ALL[i], Transition::ALL[j]);
            }
        }
        assert_eq!(progress(0), 0.0);
        assert_eq!(progress(LOOP - 1), 1.0);
    }
}
