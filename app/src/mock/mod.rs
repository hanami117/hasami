//! The stage 3 look pass: static mockups of the main screens in real Rune layout, with fake
//! data and synthetic footage (a sunset drawn by ffmpeg's `geq`, never anyone's real video).
//! Visuals only: nothing here is wired to the model, the player or the timeline logic.

mod chrome;
mod cut;
mod empty;
mod export;
pub mod footage;

mod timeline;

use rune::{Cx, El, Pixels};

use crate::state::State;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    /// Variant A: preview-centric (library rail, big preview, timeline under it, inspector).
    CutA,
    /// Variant B: timeline-centric (clip bin, preview, inspector on top; full-width timeline).
    CutB,
    Library,
    Export,
    Empty,
}

pub struct Mock {
    pub screen: Screen,
    /// The preview frame (1280×720).
    pub frame: Pixels,
    /// Thumbnails of the source every [`STRIP_STEP`] seconds, from 0.
    pub strip: Vec<Pixels>,
    /// One thumbnail per library source.
    pub sources: Vec<Pixels>,
    /// Audio peaks (0–1) every [`WAVE_STEP`] seconds, from 0.
    pub wave: Vec<f32>,
}

/// The fake source: a one-minute sunset.
pub const DURATION: f64 = 60.0;
pub const STRIP_STEP: f64 = 2.5;
pub const WAVE_STEP: f64 = 0.1;
pub const PLAYHEAD: f64 = 27.12;
/// The zoomed timeline window.
pub const VIEW: (f64, f64) = (12.0, 42.0);
pub const SOURCE_NAME: &str = "Sunset over the bay.mp4";

pub struct Clip {
    pub label: &'static str,
    pub a: f64,
    pub b: f64,
}

pub const CLIPS: [Clip; 3] = [
    Clip { label: "Hills catch the light", a: 14.2, b: 19.6 },
    Clip { label: "Sun touches the ridge", a: 23.4, b: 31.8 },
    Clip { label: "Last glow", a: 35.0, b: 39.4 },
];
/// The selected clip (index into [`CLIPS`]).
pub const SELECTED: usize = 1;

pub fn total_len() -> f64 {
    CLIPS.iter().map(|c| c.b - c.a).sum()
}

impl Mock {
    pub fn new(screen: Screen) -> Mock {
        let frame = Pixels::new();
        let strip_n = (DURATION / STRIP_STEP) as usize;
        let mut strip: Vec<Pixels> = (0..strip_n).map(|_| Pixels::new()).collect();
        let sources: Vec<Pixels> = (0..footage::LOOKS.len()).map(|_| Pixels::new()).collect();
        match footage::render(&footage::LOOKS[0], 1280, 720, PLAYHEAD, 0.0, 1) {
            Ok(mut v) => {
                let px = v.remove(0);
                frame.set(1280, 720, px);
            }
            Err(e) => eprintln!("hasami: mock footage: {e}"),
        }
        match footage::render(&footage::LOOKS[0], 192, 108, 0.0, STRIP_STEP, strip_n) {
            Ok(v) => {
                for (p, px) in strip.iter_mut().zip(v) {
                    p.set(192, 108, px);
                }
            }
            Err(e) => eprintln!("hasami: mock strip: {e}"),
        }
        for (i, look) in footage::LOOKS.iter().enumerate() {
            if let Ok(mut v) = footage::render(look, 256, 144, look.thumb_t, 0.0, 1) {
                sources[i].set(256, 144, v.remove(0));
            }
        }
        Mock { screen, frame, strip, sources, wave: footage::wave(DURATION, WAVE_STEP) }
    }
}

pub fn view(s: &State, m: &Mock, cx: &mut Cx<State>) -> El {
    let _ = (s, cx);
    match m.screen {
        Screen::CutA => cut::variant_a(m, chrome::Step::Cut),
        Screen::Library => cut::variant_a(m, chrome::Step::Library),
        Screen::CutB => cut::variant_b(m),
        Screen::Export => export::sheet_over(m),
        Screen::Empty => empty::view(m),
    }
}

pub fn scene(s: &mut State, screen: Screen) {
    s.mock = Some(Box::new(Mock::new(screen)));
}
