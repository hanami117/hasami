//! Timecodes as the UI shows them: `MM:SS.cc` (or `H:MM:SS.cc` past an hour), and frame numbers.

/// `83.456` → `01:23.45`, `3723.5` → `1:02:03.50`. Negative and NaN read as 0. Truncates, so a
/// time never shows ahead of the frame on screen.
pub fn format(seconds: f64) -> String {
    let t = if seconds.is_finite() { seconds.max(0.0) } else { 0.0 };
    let cs_total = (t * 100.0 + 1e-6).floor() as u64;
    let (cs, s_total) = (cs_total % 100, cs_total / 100);
    let (s, m_total) = (s_total % 60, s_total / 60);
    let (m, h) = (m_total % 60, m_total / 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}.{cs:02}") } else { format!("{m:02}:{s:02}.{cs:02}") }
}

/// The frame shown at `seconds` for a stream at `fps` (0-based), as mpv counts it.
pub fn frame_at(seconds: f64, fps: f64) -> u64 {
    if fps.is_nan() || fps <= 0.0 || !seconds.is_finite() || seconds <= 0.0 {
        return 0;
    }
    (seconds * fps + 1e-3).floor() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(format(0.0), "00:00.00");
        assert_eq!(format(83.456), "01:23.45");
        assert_eq!(format(59.999), "00:59.99");
        assert_eq!(format(3723.5), "1:02:03.50");
        assert_eq!(format(-3.0), "00:00.00");
        assert_eq!(format(f64::NAN), "00:00.00");
        assert_eq!(format(0.1), "00:00.10");
    }

    #[test]
    fn frames() {
        assert_eq!(frame_at(0.0, 30.0), 0);
        assert_eq!(frame_at(1.5, 30.0), 45);
        assert_eq!(frame_at(1.0 / 30.0, 30.0), 1);
        assert_eq!(frame_at(2.0, 0.0), 0);
    }
}
