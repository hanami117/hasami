//! The target picker the Convert whole and Settings sheets share: one row per group (Share,
//! 4chan, Small files, Keep, Animated), the targets of the group as chips beside its name. The
//! Export sheet has its own cards (they carry the size estimate of the clips) in the same
//! groups and order.

use hasami_core::targets::{GROUPS, Target};
use rune::{Cursor, El, Tx, col, el, row};

use crate::kit::t;
use crate::state::State;
use crate::theme::{self, PAL};

/// How much one chip says.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Density {
    /// Badge, name and what it means ("10 MB · free"): the Convert sheet.
    Full,
    /// The name; the rest in the tooltip: Settings.
    Compact,
}

/// The tooltip: name and variant, which already say the limits. Short by construction.
pub fn tip(tg: &Target) -> String {
    if tg.variant.is_empty() { tg.name.clone() } else { format!("{} · {}", tg.name, tg.variant) }
}

/// The picker. `key` prefixes the chips' keys (`{key}-{target id}`); `pick` runs on a press.
pub fn picker(s: &State, key: &'static str, chosen: &str, density: Density, pick: fn(&mut State, &str)) -> El {
    let mut rows = col().key(key).w_full().gap(if density == Density::Full { 8.0 } else { 6.0 });
    for (gid, gname) in GROUPS {
        let in_group: Vec<&Target> = s.x.targets.iter().filter(|tg| tg.group == gid).collect();
        if in_group.is_empty() {
            continue;
        }
        let mut chips = row().grow(1.0).min_w(0.0).gap(6.0).flex_wrap();
        for tg in in_group {
            chips = chips.child(chip(key, tg, tg.id == chosen, density, pick));
        }
        rows = rows.child(row().w_full().gap(10.0).items_start().child(el().w(78.0).pt(if density == Density::Full { 8.0 } else { 6.0 }).child(t(gname, theme::CAPTION, PAL.text_3))).child(chips));
    }
    // Targets of a group this build doesn't list (a custom targets file): after the groups.
    let other: Vec<&Target> = s.x.targets.iter().filter(|tg| !GROUPS.iter().any(|g| g.0 == tg.group)).collect();
    if !other.is_empty() {
        let mut chips = row().grow(1.0).min_w(0.0).gap(6.0).flex_wrap();
        for tg in other {
            chips = chips.child(chip(key, tg, tg.id == chosen, density, pick));
        }
        rows = rows.child(row().w_full().gap(10.0).items_start().child(el().w(78.0).pt(6.0).child(t("Other", theme::CAPTION, PAL.text_3))).child(chips));
    }
    rows
}

fn chip(key: &str, tg: &Target, on: bool, density: Density, pick: fn(&mut State, &str)) -> El {
    let id = tg.id.clone();
    let full = density == Density::Full;
    let mut c = row()
        .key(format!("{key}-{}", tg.id))
        .role("button")
        .label(format!("{} {}", tg.name, tg.variant))
        .help(tip(tg))
        .h(if full { 30.0 } else { 26.0 })
        .pl(if full { 4.0 } else { 10.0 })
        .pr(10.0)
        .gap(7.0)
        .items_center()
        .radius(8.0)
        .cursor(Cursor::Pointer)
        .on_press_tx(move |s: &mut State, tx: &mut Tx| {
            tx.instant();
            pick(s, &id);
        });
    c = if on { c.fill(PAL.accent_soft).border(1.0, PAL.accent.alpha(0.6)) } else { c.fill(PAL.field).border(1.0, PAL.border).hover(PAL.hover) };
    if full {
        c = c.child(crate::ui::export::badge_sized(tg, 22.0));
    }
    let name = t(tg.name.clone(), theme::LABEL, if on { PAL.text } else { PAL.text_2 });
    c = c.child(name);
    if full {
        c = c.child(t(tg.variant.clone(), theme::CAPTION, PAL.text_3));
    }
    c
}
