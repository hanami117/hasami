//! The target's length limit against what an export would write. The limit is per file, so
//! what is measured follows the output: each clip as its own file, the joined sequence, or the
//! grid. The status strip, the Export sheet and the Convert whole sheet all ask here.

use crate::project::Merge;
use crate::sequence::Joins;
use crate::targets::Target;

/// Seconds a file may run past the limit before it counts as over (timestamp rounding).
pub const SLACK: f64 = 0.01;

pub fn over(limit: f64, secs: f64) -> bool {
    limit > 0.0 && secs > limit + SLACK
}

#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    pub merge: Merge,
    /// Seconds per file, 0 = none.
    pub limit: f64,
    /// What stands against the limit: the longest file (separate files, grid) or the joined
    /// length (sequence).
    pub measured: f64,
    /// Separate files only: the clips over the limit, as (index, length), in order.
    pub too_long: Vec<(usize, f64)>,
}

impl Check {
    pub fn is_over(&self) -> bool {
        over(self.limit, self.measured)
    }

    /// "#7 is 6:10, over 5:00", "The sequence is 6:00, over 5:00"; `None` within the limit.
    /// `name` says what the clip at an index is called.
    pub fn warning(&self, name: impl Fn(usize) -> String) -> Option<String> {
        if !self.is_over() {
            return None;
        }
        let (who, len, more) = match self.merge {
            Merge::Separate => {
                let &(i, len) = self.too_long.first()?;
                let more = self.too_long.len() - 1;
                (name(i), len, if more > 0 { format!(" (+{more} more)") } else { String::new() })
            }
            Merge::Sequence => ("The sequence".to_string(), self.measured, String::new()),
            Merge::Grid => ("The grid".to_string(), self.measured, String::new()),
        };
        let (len, limit) = pair(len, self.limit);
        Some(format!("{who} is {len}, over {limit}{more}"))
    }
}

/// `lens` are the clips' output lengths in export order; `grid_len` the grid's own length
/// (`encode::grid_len`), used when `merge` is a grid.
pub fn check(limit: f64, merge: Merge, lens: &[f64], joins: &Joins, grid_len: f64) -> Check {
    let longest = |l: &[f64]| l.iter().copied().fold(0.0, f64::max);
    let measured = match merge {
        Merge::Separate => longest(lens),
        Merge::Grid => grid_len,
        // As `encode::sequence_len`: each transition overlaps its two clips.
        Merge::Sequence => joins.total(lens),
    };
    let too_long = match merge {
        Merge::Separate => lens.iter().copied().enumerate().filter(|&(_, l)| over(limit, l)).collect(),
        _ => vec![],
    };
    Check { merge, limit, measured, too_long }
}

/// `0:30`, `5:00`, `1:02:03`.
pub fn clock(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    let m = s / 60;
    if m >= 60 { format!("{}:{:02}:{:02}", m / 60, m % 60, s % 60) } else { format!("{m}:{:02}", s % 60) }
}

/// A length and the limit it is over, with hundredths when whole seconds would read the same.
fn pair(len: f64, limit: f64) -> (String, String) {
    let (a, b) = (clock(len), clock(limit));
    if a != b {
        return (a, b);
    }
    let cs = (len * 100.0).ceil() as u64;
    (format!("{}:{:02}.{:02}", cs / 6000, cs / 100 % 60, cs % 100), b)
}

/// "4chan /gif/ allows 5:00 per file."
pub fn limit_origin(t: &Target) -> String {
    let limit = clock(t.max_duration);
    if t.board.is_empty() {
        format!("{} · {} allows {limit} per file.", t.name, t.variant)
    } else {
        // The name says the board ("4chan /gif/"), except for the most-boards preset.
        let name = if t.name.contains('/') { t.name.clone() } else { format!("{} /{}/", t.name, t.board) };
        format!("{name} allows {limit} per file.")
    }
}

/// What the length limit is compared with, and where it comes from.
pub fn explain(t: &Target, merge: Merge) -> String {
    let what = match merge {
        Merge::Separate => "Each clip is checked on its own.",
        Merge::Sequence => "The joined length, transitions included, is checked.",
        Merge::Grid => "The grid's length mode sets the file length.",
    };
    format!("{what} {}", limit_origin(t))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::targets::{builtin, find};

    fn name(i: usize) -> String {
        format!("#{}", i + 1)
    }

    #[test]
    fn separate_files_check_each_clip() {
        let ok = check(300.0, Merge::Separate, &[30.0; 12], &Joins::fade(0.0), 0.0);
        assert_eq!((ok.measured, ok.is_over(), ok.warning(name)), (30.0, false, None));
        let mut lens = [30.0; 12];
        lens[6] = 370.0;
        let bad = check(300.0, Merge::Separate, &lens, &Joins::fade(0.0), 0.0);
        assert_eq!(bad.too_long, [(6, 370.0)]);
        assert_eq!(bad.warning(name).as_deref(), Some("#7 is 6:10, over 5:00"));
        lens[8] = 301.0;
        assert_eq!(check(300.0, Merge::Separate, &lens, &Joins::fade(0.0), 0.0).warning(name).as_deref(), Some("#7 is 6:10, over 5:00 (+1 more)"));
        assert_eq!(check(300.0, Merge::Separate, &[300.2], &Joins::fade(0.0), 0.0).warning(name).as_deref(), Some("#1 is 5:00.20, over 5:00"));
        assert!(!check(0.0, Merge::Separate, &lens, &Joins::fade(0.0), 0.0).is_over());
    }

    #[test]
    fn a_sequence_checks_the_joined_length() {
        let c = check(300.0, Merge::Sequence, &[30.0; 12], &Joins::fade(0.0), 0.0);
        assert_eq!(c.warning(name).as_deref(), Some("The sequence is 6:00, over 5:00"));
        // Crossfades shorten it.
        let c = check(300.0, Merge::Sequence, &[30.0; 11], &Joins::fade(1.0), 0.0);
        assert_eq!((c.measured, c.is_over()), (320.0, true));
        assert!(!check(300.0, Merge::Sequence, &[30.0, 270.5], &Joins::fade(1.0), 0.0).is_over());
        assert_eq!(check(300.0, Merge::Sequence, &[1.0, 8.0], &Joins::fade(2.0), 0.0).measured, 8.5);
    }

    #[test]
    fn a_grid_checks_its_own_length() {
        // The clips' lengths don't count: the grid's does (its length mode decides it).
        let lens = vec![30.0, 900.0];
        assert_eq!(check(300.0, Merge::Grid, &lens, &Joins::fade(0.0), 30.0).measured, 30.0);
        assert_eq!(check(300.0, Merge::Grid, &lens, &Joins::fade(0.0), 370.0).warning(name).as_deref(), Some("The grid is 6:10, over 5:00"));
    }

    #[test]
    fn says_where_the_limit_comes_from() {
        let all = builtin();
        let gif = find(&all, "4chan-gif").unwrap();
        assert!(explain(gif, Merge::Separate).contains("4chan /gif/ allows"));
        assert!(limit_origin(gif).ends_with("per file."));
    }
}
