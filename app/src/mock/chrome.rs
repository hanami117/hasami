//! The window chrome around every screen: the top bar (brand, steps, search, queue, export)
//! and the status strip (budget and target).

use rune::{Color, El, TextStyle, el, icon, row, spacer};

use crate::kit::{self, t};
use super::{CLIPS, SELECTED, total_len};
use crate::icons;
use crate::theme::{self, PAL};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Library,
    Cut,
    Look,
    Export,
    /// Nothing loaded yet: the steps after Library are dimmed.
    None,
}

fn brand() -> El {
    row()
        .key("brand")
        .gap(9.0)
        .items_center()
        .child(
            el().size(28.0, 28.0)
                .radius(8.0)
                .center()
                .linear_gradient(2.4, [(0.0, PAL.accent), (1.0, PAL.claw)])
                .shadow(2.0, 8.0, PAL.accent.alpha(0.3))
                .child(icon(&icons::CLAW, 17.0).color(PAL.on_accent)),
        )
        .child(t("Hasami", TextStyle::new(15.0, 600.0).tracking(-0.1), PAL.text))
}

fn steps(active: Step) -> El {
    let items = [(Step::Library, "Library", "1"), (Step::Cut, "Cut", "2"), (Step::Look, "Look", "3"), (Step::Export, "Export", "4")];
    let mut r = row().key("steps").h(32.0).padding(3.0).gap(2.0).items_center().radius(10.0).fill(PAL.side).border(1.0, PAL.border);
    for (i, (step, label, key)) in items.into_iter().enumerate() {
        let on = step == active;
        let dim = active == Step::None && i > 0;
        let mut c = row().h(26.0).px(12.0).gap(7.0).items_center().radius(7.0);
        if on {
            c = c.fill(PAL.raised).border(1.0, PAL.border_strong).shadow(1.0, 4.0, Color::BLACK.alpha(0.35));
        } else {
            c = c.hover(PAL.hover);
        }
        let fg = if on { PAL.text } else if dim { PAL.text_3.alpha(0.55) } else { PAL.text_2 };
        c = c.child(t(label, theme::LABEL, fg));
        c = c.child(t(key, theme::TIME_TINY, if on { PAL.accent_hi } else { PAL.text_3.alpha(if dim { 0.4 } else { 0.8 }) }));
        r = r.child(c);
    }
    r
}

fn search() -> El {
    row()
        .key("search")
        .w(250.0)
        .h(32.0)
        .px(10.0)
        .gap(8.0)
        .items_center()
        .radius(8.0)
        .fill(PAL.field)
        .border(1.0, PAL.border)
        .child(icon(&icons::SEARCH, 15.0).color(PAL.text_3))
        .child(t("Search and commands", theme::BODY, PAL.text_3).truncate().shrink().min_w(0.0))
        .child(spacer())
        .child(row().gap(3.0).child(kit::kbd("Ctrl")).child(kit::kbd("K")))
}

fn queue() -> El {
    row()
        .key("queue")
        .h(32.0)
        .px(10.0)
        .gap(8.0)
        .items_center()
        .radius(8.0)
        .fill(PAL.raised)
        .border(1.0, PAL.border)
        .child(icon(&icons::RING, 18.0).color(PAL.accent))
        .child(t("1 job", theme::LABEL, PAL.text))
        .child(t("63%", theme::TIME_SMALL, PAL.text_3))
}

pub fn top_bar(step: Step, title: Option<&str>) -> El {
    let mut r = row().key("top").w_full().h(56.0).px(16.0).gap(14.0).items_center().child(brand()).child(steps(step));
    if let Some(title) = title {
        r = r.child(
            row()
                .key("project")
                .gap(8.0)
                .items_center()
                .shrink()
                .min_w(0.0)
                .child(kit::vdivider(18.0))
                .child(t(title, theme::LABEL, PAL.text_2).truncate())
                .child(t("· saved", theme::CAPTION, PAL.text_3)),
        );
    }
    r = r.child(spacer()).child(search());
    if step != Step::None {
        r = r.child(queue());
    }
    r = r.child(kit::icon_button("settings", &icons::GEAR, 32.0, PAL.text_2));
    if step != Step::None {
        r = r.child(kit::primary("export", Some(&icons::DOWNLOAD), "Export", None));
    }
    r
}

/// The bottom strip: the budget against the target, and the target.
pub fn status_strip() -> El {
    let total = total_len();
    let limit = 30.0;
    let mut segs = row().key("budget-bar").w(200.0).h(6.0).gap(2.0).radius(3.0).clip_rounded(3.0).fill(PAL.track);
    for (i, c) in CLIPS.iter().enumerate() {
        let col = if i == SELECTED { PAL.accent } else { PAL.accent.alpha(0.6) };
        segs = segs.child(el().grow((c.b - c.a) as f32).h_full().fill(col));
    }
    segs = segs.child(el().grow((limit - total) as f32));
    row()
        .key("status")
        .w_full()
        .h(36.0)
        .px(18.0)
        .gap(12.0)
        .items_center()
        .child(icon(&icons::CLAW, 14.0).color(PAL.text_3))
        .child(t(format!("{} clips", CLIPS.len()), theme::LABEL, PAL.text_2))
        .child(segs)
        .child(
            row()
                .gap(4.0)
                .child(t(kit::tc(total), theme::TIME_SMALL, PAL.text))
                .child(t(format!("of {}", kit::tc(limit)), theme::TIME_SMALL, PAL.text_3)),
        )
        .child(spacer())
        .child(row().gap(6.0).items_center().child(kit::kbd("I")).child(kit::kbd("O")).child(t("in / out", theme::CAPTION, PAL.text_3)))
        .child(row().gap(6.0).items_center().ml(8.0).child(kit::kbd("B")).child(t("clip here", theme::CAPTION, PAL.text_3)))
        .child(row().gap(6.0).items_center().ml(8.0).child(kit::kbd("Ctrl")).child(kit::kbd("⏎")).child(t("export", theme::CAPTION, PAL.text_3)))
        .child(kit::vdivider(18.0).mx(6.0))
        .child(
            row()
                .key("target-chip")
                .h(26.0)
                .px(10.0)
                .gap(8.0)
                .items_center()
                .radius(7.0)
                .fill(PAL.raised)
                .border(1.0, PAL.border)
                .child(icon(&icons::TARGET, 14.0).color(PAL.accent_hi))
                .child(t("Discord · Free", theme::LABEL, PAL.text))
                .child(t("10 MB", theme::TIME_SMALL, PAL.text_3))
                .child(icon(&icons::CHEVRON_DOWN, 13.0).color(PAL.text_3)),
        )
        .child(
            row()
                .gap(5.0)
                .items_center()
                .child(icon(&icons::CHECK, 14.0).color(PAL.ok))
                .child(t("≈ 8.7 MB", theme::TIME_SMALL, PAL.ok)),
        )
}
