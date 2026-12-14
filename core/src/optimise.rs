//! Size targeting maths: pure functions, table-tested.
//!
//! The model: a file is `(video + audio) · duration · (1 + mux overhead) + fixed header`. The
//! first bitrate comes from [`video_bitrate`]; after each real encode, [`next_bitrate`] steps
//! towards ~96% of the budget with a secant step on log(bytes) against log(bitrate), and
//! bisects between the best known bounds when the step would leave them.

/// Safety margin kept free in the budget (encoders overshoot a little).
pub const MARGIN: f64 = 0.035;
/// Where retries aim, as a share of the budget.
pub const AIM: f64 = 0.96;
/// How far under the budget a result may land and still be accepted.
pub const TOLERANCE: f64 = 0.12;
/// Encode attempts per output before giving up.
pub const MAX_ATTEMPTS: usize = 4;

/// Container overhead: (fixed bytes, share of the stream bytes).
pub fn container_overhead(container: &str) -> (f64, f64) {
    match container {
        "mp4" => (4000.0, 0.012),
        "webm" | "mkv" => (1500.0, 0.008),
        _ => (0.0, 0.0),
    }
}

/// Audio bits per second including its packet overhead.
fn audio_bps(audio_kbps: u32) -> f64 {
    audio_kbps as f64 * 1000.0 * 1.02
}

/// Video bitrate (bits/s) for a byte budget: (budget·8·(1−margin) − audio − mux overhead) / duration.
pub fn video_bitrate(max_bytes: u64, duration: f64, audio_kbps: u32, container: &str) -> u64 {
    if max_bytes == 0 || duration <= 0.0 {
        return 0;
    }
    let (fixed, frac) = container_overhead(container);
    let usable = max_bytes as f64 * 8.0 * (1.0 - MARGIN) - fixed * 8.0;
    let per_sec = usable / (1.0 + frac) / duration - audio_bps(audio_kbps);
    per_sec.max(0.0) as u64
}

/// Predicted file size for a video bitrate (bits/s), audio and duration.
pub fn predict_bytes(video_bps: u64, audio_kbps: u32, duration: f64, container: &str) -> u64 {
    let (fixed, frac) = container_overhead(container);
    let stream = (video_bps as f64 + audio_bps(audio_kbps)) * duration.max(0.0) / 8.0;
    (stream * (1.0 + frac) + fixed) as u64
}

/// The longest duration (seconds) that fits `max_bytes` at this video bitrate and audio.
pub fn max_duration_for(max_bytes: u64, video_bps: u64, audio_kbps: u32, container: &str) -> f64 {
    let (fixed, frac) = container_overhead(container);
    let usable = max_bytes as f64 * 8.0 * (1.0 - MARGIN) - fixed * 8.0;
    let per_sec = (video_bps as f64 + audio_bps(audio_kbps)) * (1.0 + frac);
    if per_sec <= 0.0 { 0.0 } else { (usable / per_sec).max(0.0) }
}

/// True when `bytes` is accepted for the budget: not over, and not more than `tolerance` under.
pub fn fits_well(max_bytes: u64, tolerance: f64, bytes: u64) -> bool {
    bytes <= max_bytes && bytes as f64 >= (1.0 - tolerance) * max_bytes as f64
}

/// Next bitrate to try from the attempts so far (bitrate bps, resulting bytes): proportional/secant step,
/// aiming at ~96% of max_bytes; None when the last attempt fits (≤ max and ≥ (1−tolerance)·max, or it fits and the
/// bitrate is already at the quality ceiling), or after `max_attempts`.
///
/// The quality ceiling is the caller's: it clamps the result and stops when a fitting attempt
/// would not go up.
pub fn next_bitrate(max_bytes: u64, tolerance: f64, attempts: &[(u64, u64)], max_attempts: usize) -> Option<u64> {
    let &(last_br, last_bytes) = attempts.last()?;
    if max_bytes == 0 || attempts.len() >= max_attempts || fits_well(max_bytes, tolerance, last_bytes) {
        return None;
    }
    let aim = AIM * max_bytes as f64;
    // Slope of log(bytes) against log(bitrate) from the last two distinct attempts, else 1.
    let slope = attempts
        .iter()
        .rev()
        .skip(1)
        .find(|(br, by)| *br != last_br && *by != last_bytes && *br > 0 && *by > 0)
        .map(|&(br, by)| ((last_bytes as f64).ln() - (by as f64).ln()) / ((last_br as f64).ln() - (br as f64).ln()))
        .filter(|s| s.is_finite())
        .unwrap_or(1.0)
        .clamp(0.5, 1.5);
    let ratio = (aim / last_bytes.max(1) as f64).powf(1.0 / slope);
    let mut next = last_br.max(1) as f64 * ratio.clamp(0.25, 4.0);

    // Bounds: the highest bitrate that fitted and the lowest that did not.
    let lo = attempts.iter().filter(|a| a.1 <= max_bytes).map(|a| a.0).max();
    let hi = attempts.iter().filter(|a| a.1 > max_bytes).map(|a| a.0).min();
    if let (Some(lo), Some(hi)) = (lo, hi)
        && lo < hi
        && !(next > lo as f64 && next < hi as f64)
    {
        next = (lo as f64 * hi as f64).sqrt();
    }
    if let Some(hi) = hi
        && next >= hi as f64
    {
        next = hi as f64 * 0.9;
    }
    let next = next.round().max(1.0) as u64;
    // A step that changes nothing would loop.
    if attempts.iter().any(|a| a.0 == next) {
        return None;
    }
    Some(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitrate_for_budget() {
        // 10 MB, 10 s, no audio, mp4.
        let br = video_bitrate(10_000_000, 10.0, 0, "mp4");
        let expect = (10_000_000.0 * 8.0 * (1.0 - MARGIN) - 4000.0 * 8.0) / 1.012 / 10.0;
        assert_eq!(br, expect as u64);
        // Audio comes off the top.
        let with_audio = video_bitrate(10_000_000, 10.0, 128, "mp4");
        assert!((br - with_audio).abs_diff(130_560) <= 1, "{}", br - with_audio);
        // WebM has less overhead than MP4.
        assert!(video_bitrate(4_194_304, 60.0, 0, "webm") > video_bitrate(4_194_304, 60.0, 0, "mp4"));
        // No budget, no time, or audio eating everything.
        assert_eq!(video_bitrate(0, 10.0, 0, "mp4"), 0);
        assert_eq!(video_bitrate(1_000_000, 0.0, 0, "mp4"), 0);
        assert_eq!(video_bitrate(100_000, 60.0, 320, "mp4"), 0);
    }

    #[test]
    fn prediction_round_trips() {
        for &(bytes, dur, audio, c) in &[(4_194_304u64, 30.0, 64u32, "webm"), (20_000_000, 3.0, 128, "mp4"), (150_000, 3.0, 0, "webm")] {
            let br = video_bitrate(bytes, dur, audio, c);
            let p = predict_bytes(br, audio, dur, c);
            assert!(p <= bytes, "{p} > {bytes}");
            assert!(p as f64 >= bytes as f64 * (1.0 - MARGIN - 0.01), "{p} too small for {bytes}");
            let d = max_duration_for(bytes, br, audio, c);
            assert!((d - dur).abs() < 0.01, "{d} vs {dur}");
        }
    }

    #[test]
    fn stops_when_fitting() {
        let max = 1_000_000;
        assert_eq!(next_bitrate(max, 0.12, &[], 4), None);
        assert_eq!(next_bitrate(max, 0.12, &[(500_000, 950_000)], 4), None);
        assert_eq!(next_bitrate(max, 0.12, &[(500_000, 1_000_000)], 4), None);
        assert_eq!(next_bitrate(max, 0.12, &[(500_000, 880_000)], 4), None);
    }

    #[test]
    fn respects_max_attempts() {
        let max = 1_000_000;
        let a = [(500_000, 1_200_000), (400_000, 1_100_000), (350_000, 1_050_000), (300_000, 1_010_000)];
        assert_eq!(next_bitrate(max, 0.12, &a, 4), None);
        assert!(next_bitrate(max, 0.12, &a[..3], 4).is_some());
        assert_eq!(next_bitrate(max, 0.12, &a[..1], 1), None);
    }

    #[test]
    fn steps_down_when_over_and_up_when_far_under() {
        let max = 1_000_000;
        let down = next_bitrate(max, 0.12, &[(1_000_000, 1_250_000)], 4).unwrap();
        assert!((760_000..=780_000).contains(&down), "{down}");
        let up = next_bitrate(max, 0.12, &[(1_000_000, 500_000)], 4).unwrap();
        assert!((1_900_000..=1_940_000).contains(&up), "{up}");
    }

    /// A fake encoder: bytes = k · bitrate^0.85 + header. The loop must land within tolerance.
    #[test]
    fn converges_on_a_nonlinear_encoder() {
        let encode = |br: u64| (3.0 * (br as f64).powf(0.85) + 20_000.0) as u64;
        for &max in &[150_000u64, 3_145_728, 10_000_000] {
            let mut attempts = vec![];
            let mut br = video_bitrate(max, 10.0, 0, "webm");
            loop {
                attempts.push((br, encode(br)));
                match next_bitrate(max, 0.12, &attempts, 8) {
                    Some(n) => br = n,
                    None => break,
                }
            }
            let last = attempts.last().unwrap().1;
            assert!(fits_well(max, 0.12, last), "max {max}: {attempts:?}");
            assert!(attempts.len() <= 4, "max {max}: {attempts:?}");
        }
    }

    #[test]
    fn bisects_inside_bounds() {
        let max = 1_000_000;
        // Fitting at 400k (far under), over at 600k: the next try stays between.
        let n = next_bitrate(max, 0.05, &[(400_000, 700_000), (600_000, 1_100_000)], 6).unwrap();
        assert!(n > 400_000 && n < 600_000, "{n}");
    }
}
