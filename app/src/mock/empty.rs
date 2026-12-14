//! The first screen: nothing loaded. One big drop zone with a link field, and recent projects.

use rune::{Color, El, SurfaceFit, col, el, icon, row, spacer};

use super::Mock;
use super::chrome::{self, Step};
use crate::kit::{self, t};
use crate::icons;
use crate::theme::{self, PAL};

fn recent(m: &Mock, i: usize, name: &str, meta: &str) -> El {
    row()
        .key(name.to_string())
        .grow(1.0)
        .min_w(0.0)
        .padding(10.0)
        .gap(12.0)
        .items_center()
        .radius(12.0)
        .fill(PAL.surface)
        .border(1.0, PAL.border)
        .hover(PAL.hover)
        .child(el().size(96.0, 54.0).radius(7.0).pixels_fit(&m.sources[i], SurfaceFit::Fill))
        .child(col().grow(1.0).min_w(0.0).gap(3.0).child(t(name, theme::LABEL, PAL.text).truncate()).child(t(meta, theme::CAPTION, PAL.text_3).truncate()))
}

fn hint(keys: &[&str], what: &str) -> El {
    let mut r = row().gap(4.0).items_center();
    for k in keys {
        r = r.child(kit::kbd(k));
    }
    r.child(t(what, theme::CAPTION, PAL.text_3).ml(4.0))
}

pub fn view(m: &Mock) -> El {
    let mark = el()
        .size(88.0, 88.0)
        .radius(26.0)
        .center()
        .linear_gradient(2.4, [(0.0, PAL.accent.alpha(0.22)), (1.0, PAL.claw.alpha(0.08))])
        .border(1.0, PAL.accent.alpha(0.35))
        .shadow(10.0, 40.0, PAL.accent.alpha(0.18))
        .child(icon(&icons::CLAW, 42.0).color(PAL.accent));
    let link = row()
        .key("link")
        .w(520.0)
        .h(44.0)
        .pl(14.0)
        .pr(5.0)
        .gap(10.0)
        .items_center()
        .radius(12.0)
        .fill(PAL.field)
        .border(1.5, PAL.accent.alpha(0.7))
        .outline(3.0, 0.0, PAL.focus.alpha(0.18))
        .child(icon(&icons::LINK, 17.0).color(PAL.text_3))
        .child(t("Paste a link: YouTube, Twitch, X, Reddit…", theme::BODY, PAL.text_3).truncate().shrink().min_w(0.0))
        .child(spacer())
        .child(kit::primary("add", None, "Add", None).h(34.0));
    let zone = col()
        .key("drop")
        .w_full()
        .max_w(820.0)
        .py(56.0)
        .px(40.0)
        .gap(18.0)
        .items_center()
        .radius(20.0)
        .gradient(PAL.surface, PAL.bg)
        .border(1.5, PAL.border_strong)
        .border_dash(8.0, 7.0)
        .child(mark)
        .child(col().gap(8.0).items_center().mt(6.0).child(t("Drop a video, or paste a link", theme::DISPLAY, PAL.text)).child(t(
            "Cut clips, WebMs and GIFs that fit where you post them.",
            theme::BODY.lh(1.4),
            PAL.text_2,
        )))
        .child(link.mt(10.0))
        .child(
            row()
                .gap(12.0)
                .items_center()
                .child(el().w(60.0).h(1.0).fill(PAL.border))
                .child(t("or", theme::CAPTION, PAL.text_3))
                .child(el().w(60.0).h(1.0).fill(PAL.border)),
        )
        .child(row().gap(8.0).child(kit::ghost("open", Some(&icons::FOLDER), "Open files…")).child(kit::ghost("rec", Some(&icons::HISTORY), "Open project…")))
        .child(
            row()
                .gap(22.0)
                .mt(14.0)
                .child(hint(&["Ctrl", "V"], "paste anywhere"))
                .child(hint(&["I", "O"], "mark a clip"))
                .child(hint(&["Ctrl", "⏎"], "export")),
        );
    let recents = col()
        .key("recent")
        .w_full()
        .max_w(820.0)
        .gap(10.0)
        .child(row().w_full().items_center().child(kit::overline("Recent")).child(spacer()).child(t("Show all", theme::CAPTION, PAL.text_3)))
        .child(
            row()
                .w_full()
                .gap(10.0)
                .child(recent(m, 0, "Sunset over the bay", "3 clips · today"))
                .child(recent(m, 1, "Harbour lights at night", "1 clip · yesterday"))
                .child(recent(m, 3, "Studio session", "5 clips · Monday")),
        );
    col()
        .key("root")
        .w_full()
        .h_full()
        .fill(PAL.bg)
        .child(chrome::top_bar(Step::None, None))
        .child(
            col()
                .key("body")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .px(32.0)
                .pb(32.0)
                .gap(28.0)
                .items_center()
                .justify_center()
                .fill(Color::TRANSPARENT)
                .child(zone)
                .child(recents),
        )
}
