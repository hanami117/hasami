//! The output size picker, shared by the inspector (one clip) and the Export sheet (every
//! clip without its own size): Auto, Source, the usual sizes by name, and a custom width or
//! height. Sizes above the picture's own are dimmed: they stay at the picture's size unless
//! the export allows scaling up.

use hasami_core::project::Resolution;
use rune::{Cursor, El, TextEdit, Tx, col, el, row};

use crate::kit::{self, t};
use crate::state::State;
use crate::theme::{self, PAL};

/// Which picker: the selected clip's, or the export's.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Clip,
    Export,
}

impl Scope {
    fn key(self) -> &'static str {
        match self {
            Scope::Clip => "csize",
            Scope::Export => "xsize",
        }
    }
}

/// The chips, in order: `None` is "follow the export" (clips only).
fn options(scope: Scope) -> Vec<Option<Resolution>> {
    let mut v = Vec::new();
    if scope == Scope::Clip {
        v.push(None);
    }
    v.push(Some(Resolution::Auto));
    v.push(Some(Resolution::Source));
    v.extend(Resolution::PRESETS.iter().map(|&p| Some(Resolution::Short(p))));
    v
}

fn is_custom(r: Option<Resolution>) -> bool {
    match r {
        Some(Resolution::Width(_) | Resolution::Height(_)) => true,
        Some(Resolution::Short(p)) => !Resolution::PRESETS.contains(&p),
        _ => false,
    }
}

/// The value a scope holds now.
pub fn current(s: &State, scope: Scope) -> Option<Resolution> {
    match scope {
        Scope::Clip => s.sel_clip().and_then(|c| c.filters.size),
        Scope::Export => Some(s.doc.resolution),
    }
}

/// Sets a scope's size (one undo step) and refills the custom field.
pub fn set(s: &mut State, scope: Scope, r: Option<Resolution>) {
    match scope {
        Scope::Clip => {
            let Some(id) = s.sel else { return };
            s.edit(|d| {
                if let Some(c) = d.clip_mut(id) {
                    c.filters.size = r;
                }
            });
        }
        Scope::Export => {
            let r = r.unwrap_or_default();
            s.edit(|d| d.resolution = r);
        }
    }
    fill_custom(s, scope);
}

fn edit_of(s: &mut State, scope: Scope) -> &mut TextEdit {
    match scope {
        Scope::Clip => &mut s.fields.size,
        Scope::Export => &mut s.size_edit,
    }
}

/// Puts the scope's custom size in its field (`1280w`, `720h`, `900p`).
pub fn fill_custom(s: &mut State, scope: Scope) {
    let text = match current(s, scope) {
        Some(Resolution::Width(w)) => format!("{w}w"),
        Some(Resolution::Height(h)) => format!("{h}h"),
        Some(Resolution::Short(p)) if is_custom(Some(Resolution::Short(p))) => format!("{p}p"),
        _ => String::new(),
    };
    let e = edit_of(s, scope);
    if e.text != text {
        e.replace_text(text);
    }
}

fn submit_custom(s: &mut State, scope: Scope) {
    let text = edit_of(s, scope).text.clone();
    match Resolution::parse(&text) {
        Some(r) => set(s, scope, Some(r)),
        None => {
            s.toast(crate::state::ToastKind::Info, "Not a size", "Type a width like 1280w, a height like 720h, or 900p.");
            fill_custom(s, scope);
        }
    }
}

/// The picture the sizes apply to (after crop and turn): the selected clip's, or the first
/// clip's for the export.
fn picture(s: &State, scope: Scope) -> Option<(u32, u32)> {
    let c = match scope {
        Scope::Clip => s.sel_clip(),
        Scope::Export => s.doc.clips.first(),
    }?;
    let job = crate::export::clip_job(s, c)?;
    Some(job.out_size())
}

pub fn chip(key: String, label: String, on: bool, dim: bool, help: String, f: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    let c = el()
        .key(key)
        .role("button")
        .label(label.clone())
        .help(help)
        .h(26.0)
        .px(9.0)
        .center()
        .radius(7.0)
        .cursor(Cursor::Pointer)
        .on_press_tx(move |s: &mut State, tx: &mut Tx| {
            tx.instant();
            f(s, tx)
        });
    let c = if on { c.fill(PAL.accent_soft).border(1.0, PAL.accent.alpha(0.55)) } else { c.fill(PAL.field).border(1.0, PAL.border).hover(PAL.hover) };
    let fg = if on {
        PAL.accent_hi
    } else if dim {
        PAL.text_3.alpha(0.6)
    } else {
        PAL.text_2
    };
    c.child(t(label, theme::LABEL, fg))
}

/// The picker: wrapped chips, then the custom field when Custom is on.
pub fn picker(s: &State, scope: Scope) -> El {
    let cur = current(s, scope);
    let pic = picture(s, scope);
    let upscale = s.doc.upscale;
    let key = scope.key();
    let mut chips = row().key(key).w_full().gap(5.0).flex_wrap();
    for (i, opt) in options(scope).into_iter().enumerate() {
        let label = match opt {
            None => "Same as export".to_string(),
            Some(r) => r.label(),
        };
        let bigger = match (opt, pic) {
            (Some(Resolution::Short(p)), Some((w, h))) => p > w.min(h),
            _ => false,
        };
        // Only the sizes that apply: one above the picture's own does nothing without Scale up
        // (the chosen one stays, so the user sees what is set).
        if bigger && !upscale && opt != cur {
            continue;
        }
        let help = match opt {
            None => format!("The export's size ({})", s.doc.resolution.label()),
            Some(Resolution::Auto) => "The largest size that stays sharp in the target's limit".to_string(),
            Some(Resolution::Source) => "The clip's own size (after crop and turn)".to_string(),
            Some(r) if bigger && !upscale => format!("{} is larger than the clip: it stays at its own size", r.label()),
            Some(r) => format!("{} on the shorter side", r.label()),
        };
        chips = chips.child(chip(format!("{key}-{i}"), label, opt == cur, bigger && !upscale, help, move |s, _| set(s, scope, opt)));
    }
    let custom = is_custom(cur);
    chips = chips.child(chip(format!("{key}-custom"), "Custom".into(), custom, false, "A width or a height of your own".into(), move |s, _| {
        if is_custom(current(s, scope)) {
            return;
        }
        // Start from the picture's width; the field takes it from there.
        let w = picture(s, scope).map_or(1280, |p| p.0);
        set(s, scope, Some(Resolution::Width(w)));
        edit_of(s, scope).focused = true;
    }));
    let mut out = col().w_full().gap(8.0).child(chips);
    if custom {
        let (edit, bind): (&TextEdit, fn(&mut State) -> &mut TextEdit) = match scope {
            Scope::Clip => (&s.fields.size, |s| &mut s.fields.size),
            Scope::Export => (&s.size_edit, |s| &mut s.size_edit),
        };
        let submit: fn(&mut State, &mut Tx) = match scope {
            Scope::Clip => |s, _| submit_custom(s, Scope::Clip),
            Scope::Export => |s, _| submit_custom(s, Scope::Export),
        };
        let field_key = match scope {
            Scope::Clip => "csize-field",
            Scope::Export => "xsize-field",
        };
        out = out.child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(kit::field_box(field_key, None, kit::input(if scope == Scope::Clip { "csize-in" } else { "xsize-in" }, edit, "1280w or 720h", theme::TIME_SMALL, bind, submit), edit.focused).w(132.0))
                .child(t("w = width, h = height · Enter", theme::CAPTION, PAL.text_3)),
        );
    }
    out
}
