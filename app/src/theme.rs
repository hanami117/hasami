//! Palette and type scale (docs/UI.md §1): neutral graphite surfaces and one warm accent, the
//! orange-red of a cooked shrimp. The deeper "claw" red-orange marks cut handles and markers.
//! Dark only for now; the light palette comes later.

use std::sync::LazyLock;

use rune::{Color, TextStyle};

fn hx(s: &str) -> Color {
    rune::color::hex(s).expect("bad hex colour")
}

/// The palette as sRGB hex (the tests check contrast on these values).
pub mod hex {
    pub const BG: &str = "#0c0d10";
    pub const SIDE: &str = "#111216";
    pub const SURFACE: &str = "#15171b";
    pub const RAISED: &str = "#1c1f25";
    pub const FIELD: &str = "#0f1014";
    pub const BORDER: &str = "#25282f";
    pub const BORDER_STRONG: &str = "#343841";
    pub const TEXT: &str = "#eef0f3";
    pub const TEXT_2: &str = "#a8aeb8";
    pub const TEXT_3: &str = "#7c838f";
    /// Shrimp: the accent.
    pub const ACCENT: &str = "#ff7043";
    /// Hover, and accent text on dark surfaces.
    pub const ACCENT_HI: &str = "#ff8d66";
    /// Pressed.
    pub const ACCENT_LO: &str = "#e85b30";
    /// Text and icons on an accent fill.
    pub const ON_ACCENT: &str = "#230b03";
    /// Claw: cut handles, markers, the in/out brackets.
    pub const CLAW: &str = "#f0472c";
    /// Focus ring.
    pub const FOCUS: &str = "#ffa588";
    /// Errors, destructive actions, "over budget".
    pub const DANGER: &str = "#ff4d63";
    pub const OK: &str = "#4fcf85";
    pub const WARN: &str = "#f3b740";
    pub const INFO: &str = "#6ea8ff";
    pub const STAGE: &str = "#060709";
    pub const TRACK: &str = "#2a2e36";
}

#[allow(dead_code)] // the full token set; the mockups use most of it
pub struct Pal {
    pub bg: Color,
    pub side: Color,
    pub surface: Color,
    pub raised: Color,
    pub field: Color,
    pub border: Color,
    pub border_strong: Color,
    pub text: Color,
    pub text_2: Color,
    pub text_3: Color,
    pub accent: Color,
    pub accent_hi: Color,
    pub accent_lo: Color,
    pub on_accent: Color,
    /// The accent as a soft tint (selected rows, chips, clip ranges).
    pub accent_soft: Color,
    pub claw: Color,
    pub focus: Color,
    pub danger: Color,
    pub ok: Color,
    pub warn: Color,
    pub info: Color,
    /// Behind the video (letterbox bars).
    pub stage: Color,
    pub track: Color,
    pub hover: Color,
    pub press: Color,
}

pub static PAL: LazyLock<Pal> = LazyLock::new(|| Pal {
    bg: hx(hex::BG),
    side: hx(hex::SIDE),
    surface: hx(hex::SURFACE),
    raised: hx(hex::RAISED),
    field: hx(hex::FIELD),
    border: hx(hex::BORDER),
    border_strong: hx(hex::BORDER_STRONG),
    text: hx(hex::TEXT),
    text_2: hx(hex::TEXT_2),
    text_3: hx(hex::TEXT_3),
    accent: hx(hex::ACCENT),
    accent_hi: hx(hex::ACCENT_HI),
    accent_lo: hx(hex::ACCENT_LO),
    on_accent: hx(hex::ON_ACCENT),
    accent_soft: hx(hex::ACCENT).alpha(0.14),
    claw: hx(hex::CLAW),
    focus: hx(hex::FOCUS),
    danger: hx(hex::DANGER),
    ok: hx(hex::OK),
    warn: hx(hex::WARN),
    info: hx(hex::INFO),
    stage: hx(hex::STAGE),
    track: hx(hex::TRACK),
    hover: Color::WHITE.alpha(0.05),
    press: Color::WHITE.alpha(0.09),
});

/// The top bar's height.
pub const TOP_BAR_H: f32 = 56.0;
/// macOS: the close button's top-left in points (`rune::Chrome::traffic_lights`). The three
/// buttons sit centred on the top bar's height, rather than where AppKit puts them (the top
/// corner, over the app's icon). Other systems keep their own window frame.
pub const TRAFFIC_LIGHTS: (f32, f32) = (20.0, (TOP_BAR_H - rune::Chrome::TRAFFIC_LIGHT) / 2.0);

/// Empty states and sheet headlines.
pub const DISPLAY: TextStyle = TextStyle::new(26.0, 600.0).tracking(-0.4);
pub const TITLE: TextStyle = TextStyle::new(20.0, 600.0).tracking(-0.2);
pub const SECTION: TextStyle = TextStyle::new(15.0, 600.0);
pub const ROW: TextStyle = TextStyle::new(14.0, 500.0);
pub const BODY: TextStyle = TextStyle::new(13.0, 400.0);
pub const LABEL: TextStyle = TextStyle::new(12.0, 500.0);
pub const CAPTION: TextStyle = TextStyle::new(11.0, 500.0);
/// Small headers over panel sections (upper case text).
pub const OVERLINE: TextStyle = TextStyle::new(10.5, 600.0).tracking(0.8);
/// Timecodes and sizes: tabular figures so the digits don't dance.
pub const TIME_BIG: TextStyle = TextStyle::new(22.0, 500.0).features("'tnum' 1").tracking(-0.2);
pub const TIME_SMALL: TextStyle = TextStyle::new(12.0, 500.0).features("'tnum' 1");
pub const TIME_TINY: TextStyle = TextStyle::new(10.5, 500.0).features("'tnum' 1");

#[cfg(test)]
mod tests {
    use super::hex;

    fn lum(h: &str) -> f64 {
        let v = u32::from_str_radix(&h[1..], 16).unwrap();
        let ch = |s: u32| {
            let c = ((v >> s) & 0xff) as f64 / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0)
    }

    fn contrast(a: &str, b: &str) -> f64 {
        let (x, y) = (lum(a), lum(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn text_contrast() {
        for bg in [hex::BG, hex::SURFACE, hex::RAISED] {
            assert!(contrast(hex::TEXT, bg) >= 7.0, "text on {bg}");
            assert!(contrast(hex::TEXT_2, bg) >= 4.5, "text_2 on {bg}");
            assert!(contrast(hex::TEXT_3, bg) >= 4.0, "text_3 on {bg}");
            assert!(contrast(hex::ACCENT_HI, bg) >= 4.5, "accent_hi on {bg}");
            assert!(contrast(hex::DANGER, bg) >= 4.5, "danger on {bg}");
        }
        assert!(contrast(hex::ON_ACCENT, hex::ACCENT) >= 4.5, "on_accent");
        assert!(contrast(hex::ON_ACCENT, hex::ACCENT_LO) >= 4.5, "on_accent pressed");
    }
}
