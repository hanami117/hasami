//! The Export sheet over the Cut screen: output style, the preset picker with a live size
//! estimate per target, and the output row with the big Export button.

use rune::{Color, El, TextStyle, col, el, icon, row, spacer};

use super::Mock;
use super::chrome::Step;
use super::cut::{self, platform_badge};
use crate::kit::{self, t};
use crate::icons;
use crate::theme::{self, PAL};

struct Target {
    badge: &'static str,
    color: &'static str,
    name: &'static str,
    variant: &'static str,
    limits: &'static [&'static str],
    est: &'static str,
    res: &'static str,
    level: usize,
    quality: &'static str,
    warn: Option<&'static str>,
    /// The estimate's detail line.
    detail: &'static str,
}

const TARGETS: [Target; 9] = [
    Target { badge: "4c", color: "#86b24a", name: "4chan /tv/", variant: "WebM · VP9", limits: &["4 MB", "no sound", "≤ 120 s"], est: "≈ 3.9 MB", res: "960×540", level: 2, quality: "ok", warn: None , detail: "VP9 · 0.9 Mb/s · 2 passes" },
    Target { badge: "4c", color: "#86b24a", name: "4chan /gif/", variant: "WebM · VP9 · sound", limits: &["4 MB", "sound", "≤ 120 s"], est: "≈ 3.9 MB", res: "640×360", level: 1, quality: "poor", warn: Some("Tight: try 720p or ≤ 12 s") , detail: "VP9 · 1.4 Mb/s · 2 passes" },
    Target { badge: "4c", color: "#86b24a", name: "4chan /wsg/", variant: "WebM · VP9 · sound", limits: &["6 MB", "sound", "≤ 400 s"], est: "≈ 5.8 MB", res: "1280×720", level: 3, quality: "good", warn: None , detail: "VP9 · 2.5 Mb/s · Opus 96k" },
    Target { badge: "D", color: "#7983f5", name: "Discord · Free", variant: "MP4 · H.264", limits: &["10 MB", "sound"], est: "≈ 8.7 MB", res: "1280×720", level: 4, quality: "great", warn: None , detail: "H.264 · 3.8 Mb/s · AAC 128k" },
    Target { badge: "D", color: "#7983f5", name: "Discord · Nitro", variant: "MP4 · H.264", limits: &["500 MB", "sound"], est: "≈ 46 MB", res: "1920×1080", level: 4, quality: "great", warn: None , detail: "H.264 · CRF 18 · AAC 192k" },
    Target { badge: "T", color: "#3fb3ef", name: "Telegram", variant: "MP4 · H.264", limits: &["2 GB", "sound"], est: "≈ 38 MB", res: "1920×1080", level: 4, quality: "great", warn: None , detail: "H.264 · CRF 20 · AAC 160k" },
    Target { badge: "@film", color: "#ff8d66", name: "Best quality", variant: "MP4 · H.264 · CRF 18", limits: &["no limit"], est: "≈ 41 MB", res: "1920×1080", level: 4, quality: "best", warn: None , detail: "H.264 · CRF 18 · AAC 192k" },
    Target { badge: "@bolt", color: "#b48cf2", name: "Small WebM", variant: "WebM · VP9", limits: &["3 MB", "sound"], est: "≈ 2.9 MB", res: "854×480", level: 2, quality: "ok", warn: None , detail: "VP9 · 1.2 Mb/s · Opus 64k" },
    Target { badge: "@loop", color: "#f3b740", name: "HQ GIF", variant: "gifski · 15 fps", limits: &["480 px", "no sound"], est: "≈ 14 MB", res: "480×270", level: 3, quality: "good", warn: None , detail: "256 colours · dithered" },
];
const PICKED: usize = 3;

fn card(i: usize, tg: &Target) -> El {
    let sel = i == PICKED;
    let qc = match tg.level {
        0 | 1 => PAL.warn,
        2 => PAL.text_2,
        _ => PAL.ok,
    };
    let mut chips = row().gap(4.0).flex_wrap();
    for l in tg.limits {
        chips = chips.child(kit::chip_quiet(l));
    }
    let mark = if sel {
        el().size(20.0, 20.0).radius(10.0).center().fill(PAL.accent).child(icon(&icons::CHECK, 13.0).color(PAL.on_accent))
    } else {
        el().size(20.0, 20.0).radius(10.0).border(1.5, PAL.border_strong)
    };
    let mut c = col()
        .key(tg.name)
        .grow(1.0)
        .min_w(0.0)
        .padding(12.0)
        .gap(10.0)
        .radius(12.0)
        .fill(PAL.raised)
        .border(1.0, PAL.border)
        .hover(PAL.hover)
        .child(
            row()
                .w_full()
                .gap(10.0)
                .items_center()
                .child(platform_badge(tg.badge, tg.color))
                .child(col().grow(1.0).min_w(0.0).gap(1.0).child(t(tg.name, theme::ROW, PAL.text).truncate()).child(t(tg.variant, theme::CAPTION, PAL.text_3).truncate()))
                .child(mark),
        )
        .child(chips)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_end()
                .child(t(tg.est, TextStyle::new(17.0, 600.0).features("'tnum' 1").tracking(-0.2), PAL.text))
                .child(t(tg.res, theme::TIME_TINY, PAL.text_3).mb(2.0))
                .child(spacer())
                .child(row().gap(6.0).items_center().mb(3.0).child(t(tg.quality, theme::CAPTION, qc)).child(kit::meter(tg.level, qc))),
        );
    let foot = row().w_full().h(28.0).px(8.0).gap(7.0).items_center().radius(7.0);
    c = c.child(match tg.warn {
        Some(w) => foot
            .fill(PAL.warn.alpha(0.10))
            .child(icon(&icons::ALERT, 14.0).color(PAL.warn))
            .child(t(w, theme::CAPTION, PAL.warn).truncate().shrink().min_w(0.0))
            .child(spacer())
            .child(t("Fix", TextStyle::new(11.0, 600.0), PAL.text)),
        None => foot.fill(Color::WHITE.alpha(0.03)).child(t(tg.detail, theme::CAPTION, PAL.text_3).truncate().shrink().min_w(0.0)),
    });
    if sel {
        c = c.fill(PAL.accent.mix(PAL.raised, 0.985)).border(1.5, PAL.accent).shadow(4.0, 18.0, PAL.accent.alpha(0.16));
    }
    c
}

fn sheet() -> El {
    let mut grid = col().key("targets").w_full().gap(10.0);
    for r in 0..3 {
        let mut line = row().w_full().gap(10.0).items_stretch();
        for k in 0..3 {
            let i = r * 3 + k;
            line = line.child(card(i, &TARGETS[i]));
        }
        grid = grid.child(line);
    }
    let header = row()
        .w_full()
        .px(24.0)
        .pt(16.0)
        .pb(14.0)
        .items_center()
        .gap(12.0)
        .child(
            col()
                .gap(3.0)
                .child(t("Export", theme::TITLE, PAL.text))
                .child(t("3 clips · 18.2 s · Sunset over the bay.mp4", theme::BODY, PAL.text_3)),
        )
        .child(spacer())
        .child(kit::icon_button("close", &icons::CLOSE, 32.0, PAL.text_2));
    let style = row()
        .w_full()
        .gap(12.0)
        .items_center()
        .child(t("Output", theme::LABEL, PAL.text_2).w(64.0))
        .child(kit::segmented("merge", &["Separate files", "One sequence", "Grid", "Lossless cut", "Fast cut"], 0));
    let filter = row()
        .w_full()
        .gap(12.0)
        .items_center()
        .child(t("Target", theme::LABEL, PAL.text_2).w(64.0))
        .child(kit::segmented("tfilter", &["All", "Chat", "Imageboards", "Files"], 0))
        .child(spacer())
        .child(t("Estimates update as you cut", theme::CAPTION, PAL.text_3))
        .child(kit::ghost("custom", Some(&icons::PLUS), "Custom…"));
    let footer = row()
        .w_full()
        .px(24.0)
        .py(12.0)
        .gap(10.0)
        .items_center()
        .fill(PAL.side)
        .child(kit::field("name", None, "{source} – {clip}.mp4", false).w(230.0))
        .child(kit::field("folder", Some(&icons::FOLDER), "~/Videos/Hasami", false).w(200.0))
        .child(
            row()
                .gap(8.0)
                .items_center()
                .ml(6.0)
                .child(kit::switch(true))
                .child(icon(&icons::CLIPBOARD, 14.0).color(PAL.text_2))
                .child(t("Copy when done", theme::LABEL, PAL.text_2)),
        )
        .child(spacer())
        .child(
            row()
                .key("go")
                .h(40.0)
                .px(18.0)
                .gap(10.0)
                .items_center()
                .radius(10.0)
                .fill(PAL.accent)
                .shadow(4.0, 16.0, PAL.accent.alpha(0.35))
                .child(icon(&icons::DOWNLOAD, 17.0).color(PAL.on_accent))
                .child(t("Export 3 clips", TextStyle::new(14.0, 600.0), PAL.on_accent))
                .child(t("≈ 8.7 MB", TextStyle::new(13.0, 500.0).features("'tnum' 1"), PAL.on_accent.alpha(0.7)))
                .child(row().gap(3.0).ml(4.0).child(cap("Ctrl")).child(cap("⏎"))),
        );
    col()
        .key("sheet")
        .w_full()
        .max_w(1080.0)
        .radius(16.0)
        .clip_rounded(16.0)
        .fill(PAL.surface)
        .border(1.0, PAL.border_strong)
        .shadow(24.0, 64.0, Color::BLACK.alpha(0.6))
        .child(header)
        .child(kit::divider())
        .child(col().w_full().px(24.0).py(14.0).gap(12.0).child(style).child(filter).child(grid))
        .child(kit::divider())
        .child(footer)
}

fn cap(s: &str) -> El {
    el().h(18.0).min_w(18.0).px(5.0).center().radius(4.0).fill(PAL.on_accent.alpha(0.14)).child(t(s, TextStyle::new(10.5, 600.0), PAL.on_accent.alpha(0.8)))
}

pub fn sheet_over(m: &Mock) -> El {
    el().key("export-root")
        .w_full()
        .h_full()
        .child(cut::variant_a(m, Step::Export))
        .child(
            el().key("scrim")
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .fill(Color::BLACK.alpha(0.62))
                .center()
                .padding(24.0)
                .child(sheet()),
        )
}
