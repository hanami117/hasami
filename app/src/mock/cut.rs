//! The Cut screen in two layouts, and the Library screen (variant A's layout with the rail in
//! focus): preview, transport, library rail, clip bin, inspector.

use rune::{Color, El, Pixels, SurfaceFit, col, el, icon, row, spacer};

use super::chrome::{self, Step};
use crate::kit::{self, t};
use super::timeline::{self, COMPACT, TALL};
use super::{CLIPS, DURATION, Mock, PLAYHEAD, SELECTED, SOURCE_NAME, STRIP_STEP, total_len};
use crate::icons;
use crate::theme::{self, PAL};

const GUTTER: f32 = 8.0;

// ── Preview ─────────────────────────────────────────────────────────────────────────────

fn round(key: &'static str, ic: &'static rune::Icon, size: f32, primary: bool) -> El {
    let b = el().key(key).size(size, size).radius(size / 2.0).center();
    if primary {
        b.fill(PAL.text).shadow(2.0, 10.0, Color::BLACK.alpha(0.4)).child(icon(ic, size * 0.46).color(PAL.bg))
    } else {
        b.hover(PAL.hover).child(icon(ic, size * 0.5).color(PAL.text))
    }
}

fn transport() -> El {
    let clip = &CLIPS[SELECTED];
    row()
        .key("transport")
        .w_full()
        .h(56.0)
        .px(16.0)
        .items_center()
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .gap(8.0)
                .items_center()
                .child(t(kit::tc(PLAYHEAD), theme::TIME_BIG, PAL.text))
                .child(t(format!("/ {}", kit::tc(DURATION)), theme::TIME_SMALL, PAL.text_3).mt(4.0)),
        )
        .child(
            row()
                .gap(6.0)
                .items_center()
                .child(round("frame-back", &icons::FRAME_BACK, 34.0, false))
                .child(round("play", &icons::PLAY, 42.0, true))
                .child(round("frame-fwd", &icons::FRAME_FWD, 34.0, false)),
        )
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .gap(6.0)
                .items_center()
                .justify_end()
                .child(
                    row()
                        .h(24.0)
                        .px(8.0)
                        .gap(6.0)
                        .items_center()
                        .radius(6.0)
                        .fill(PAL.accent_soft)
                        .child(icon(&icons::LOOP, 13.0).color(PAL.accent_hi))
                        .child(t(format!("{} – {}", kit::tc(clip.a), kit::tc(clip.b)), theme::TIME_TINY, PAL.accent_hi)),
                )
                .child(kit::chip_quiet("1×").ml(4.0))
                .child(kit::icon_button("volume", &icons::VOLUME, 30.0, PAL.text_2))
                .child(kit::icon_button("full", &icons::FULLSCREEN, 30.0, PAL.text_2)),
        )
}

fn preview(m: &Mock) -> El {
    let stage = el()
        .key("stage")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .fill(PAL.stage)
        .pixels_fit(&m.frame, SurfaceFit::Fit)
        .child(
            row()
                .absolute(12.0, 12.0)
                .gap(6.0)
                .child(kit::chip("1920×1080 · 30 fps", PAL.text_2, Color::BLACK.alpha(0.55)))
                .child(kit::chip("H.264", PAL.text_2, Color::BLACK.alpha(0.55))),
        );
    kit::panel("preview").grow(1.0).min_h(0.0).min_w(0.0).child(stage).child(kit::divider()).child(transport())
}

// ── Library rail ────────────────────────────────────────────────────────────────────────

enum SrcState {
    Ready(usize),
    Downloading(f32),
    Live,
    Fetched,
}

struct Src {
    title: &'static str,
    meta: &'static str,
    dur: &'static str,
    state: SrcState,
}

const SOURCES: [Src; 5] = [
    Src { title: SOURCE_NAME, meta: "1080p · H.264 · 84 MB", dur: "1:00", state: SrcState::Ready(3) },
    Src { title: "Harbour lights at night.mkv", meta: "4K · VP9 · 1.2 GB", dur: "4:12", state: SrcState::Ready(0) },
    Src { title: "Night drive, city loop", meta: "youtube.com", dur: "12:48", state: SrcState::Downloading(0.63) },
    Src { title: "Studio session", meta: "twitch.tv", dur: "", state: SrcState::Live },
    Src { title: "Garden in the rain", meta: "vimeo.com · 1080p · ≈ 140 MB", dur: "3:05", state: SrcState::Fetched },
];

fn thumb(p: &Pixels, w: f32, h: f32, badge: Option<&str>) -> El {
    let mut e = el().size(w, h).radius(6.0).fill(PAL.raised).pixels_fit(p, SurfaceFit::Fill).border(1.0, Color::WHITE.alpha(0.06));
    if let Some(b) = badge.filter(|b| !b.is_empty()) {
        e = e.child(
            el().pin(None, None, Some(4.0), Some(4.0))
                .h(15.0)
                .px(4.0)
                .center()
                .radius(4.0)
                .fill(Color::BLACK.alpha(0.7))
                .child(t(b, theme::TIME_TINY, PAL.text)),
        );
    }
    e
}

fn source_card(m: &Mock, i: usize, s: &Src, wide: bool) -> El {
    let sel = i == 0;
    let (tw, th) = if wide { (104.0, 58.0) } else { (80.0, 45.0) };
    let mut info = col().grow(1.0).min_w(0.0).gap(3.0).child(t(s.title, theme::LABEL, PAL.text).truncate());
    let meta_row = row().gap(6.0).items_center();
    info = match s.state {
        SrcState::Ready(_) => info.child(meta_row.child(t(s.meta, theme::CAPTION, PAL.text_3).truncate())),
        SrcState::Downloading(f) => info
            .child(
                meta_row
                    .child(icon(&icons::DOWNLOAD, 12.0).color(PAL.accent_hi))
                    .child(t(format!("{:.0}%", f * 100.0), theme::TIME_TINY, PAL.accent_hi))
                    .child(t(format!("{} · 2.4 MB/s", s.meta), theme::CAPTION, PAL.text_3).truncate()),
            )
            .child(kit::bar(f, 3.0, PAL.accent, PAL.track).mt(3.0)),
        SrcState::Live => info.child(
            meta_row
                .child(
                    row()
                        .h(16.0)
                        .px(5.0)
                        .gap(4.0)
                        .items_center()
                        .radius(4.0)
                        .fill(PAL.danger.alpha(0.16))
                        .child(kit::dot(6.0, PAL.danger))
                        .child(t("LIVE", TextStyleExt::live(), PAL.danger)),
                )
                .child(t("42:10 · recording", theme::TIME_TINY, PAL.text_2))
                .child(t(s.meta, theme::CAPTION, PAL.text_3).truncate()),
        ),
        SrcState::Fetched => {
            let i2 = info.child(meta_row.child(icon(&icons::LINK, 12.0).color(PAL.text_3)).child(t(s.meta, theme::CAPTION, PAL.text_3).truncate()));
            if wide {
                i2.child(
                    row()
                        .mt(6.0)
                        .gap(6.0)
                        .child(small_btn("Download", true))
                        .child(small_btn("Just a part…", false))
                        .child(kit::icon_button("formats", &icons::MORE, 24.0, PAL.text_2)),
                )
            } else {
                i2
            }
        }
    };
    let mut card = row()
        .key(s.title)
        .w_full()
        .padding(8.0)
        .gap(10.0)
        .items_center()
        .radius(10.0)
        .hover(PAL.hover)
        .child(thumb(&m.sources[i], tw, th, Some(s.dur)));
    card = card.child(info);
    if let SrcState::Ready(n) = s.state
        && n > 0
    {
        card = card.child(
            row()
                .h(20.0)
                .px(6.0)
                .gap(4.0)
                .items_center()
                .radius(6.0)
                .fill(if sel { PAL.accent_soft } else { Color::WHITE.alpha(0.06) })
                .child(icon(&icons::CLAW, 11.0).color(if sel { PAL.accent_hi } else { PAL.text_2 }))
                .child(t(n.to_string(), theme::TIME_TINY, if sel { PAL.accent_hi } else { PAL.text_2 })),
        );
    }
    if sel {
        card = card.fill(Color::WHITE.alpha(0.045)).border(1.0, PAL.accent.alpha(0.45));
    }
    if matches!(s.state, SrcState::Fetched) && wide {
        card = card.items_start().border(1.0, PAL.border_strong).border_dash(5.0, 4.0);
    }
    card
}

struct TextStyleExt;
impl TextStyleExt {
    fn live() -> rune::TextStyle {
        rune::TextStyle::new(9.5, 600.0).tracking(0.6)
    }
}

fn small_btn(label: &str, primary: bool) -> El {
    let b = el().h(24.0).px(9.0).center().radius(6.0);
    if primary {
        b.fill(PAL.accent).child(t(label, rune::TextStyle::new(11.5, 600.0), PAL.on_accent))
    } else {
        b.fill(PAL.raised).border(1.0, PAL.border_strong).child(t(label, theme::CAPTION, PAL.text))
    }
}

fn rail(m: &Mock, wide: bool) -> El {
    let mut list = col().key("sources").w_full().gap(2.0);
    for (i, s) in SOURCES.iter().enumerate() {
        list = list.child(source_card(m, i, s, wide));
    }
    kit::panel("rail")
        .w(if wide { 328.0 } else { 280.0 })
        .h_full()
        .fill(PAL.side)
        .child(
            col()
                .w_full()
                .padding(12.0)
                .gap(12.0)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .gap(8.0)
                        .child(t("Library", theme::SECTION, PAL.text))
                        .child(t("5", theme::TIME_SMALL, PAL.text_3))
                        .child(spacer())
                        .child(kit::icon_button("lib-add", &icons::PLUS, 28.0, PAL.text_2)),
                )
                .child(kit::field("url", Some(&icons::LINK), "Paste a link, or drop files", true)),
        )
        .child(row().px(14.0).pb(4.0).child(kit::overline("Sources")))
        .child(col().w_full().px(6.0).child(list))
        .child(spacer())
        .child(kit::divider())
        .child(
            row()
                .w_full()
                .h(40.0)
                .px(14.0)
                .gap(8.0)
                .items_center()
                .child(icon(&icons::HISTORY, 15.0).color(PAL.text_3))
                .child(t("Projects", theme::LABEL, PAL.text_2))
                .child(spacer())
                .child(t("4", theme::TIME_TINY, PAL.text_3))
                .child(icon(&icons::CHEVRON_RIGHT, 14.0).color(PAL.text_3)),
        )
}

// ── Inspector ───────────────────────────────────────────────────────────────────────────

fn time_field(label: &str, value: String, accent: bool) -> El {
    col()
        .grow(1.0)
        .min_w(0.0)
        .gap(5.0)
        .child(kit::overline(label))
        .child(
            row()
                .w_full()
                .h(32.0)
                .px(9.0)
                .items_center()
                .radius(7.0)
                .fill(PAL.field)
                .border(1.0, if accent { PAL.claw.alpha(0.55) } else { PAL.border })
                .child(t(value, theme::TIME_SMALL, PAL.text)),
        )
}

fn setting(label: &str, on: bool) -> El {
    row().w_full().h(32.0).items_center().child(t(label, theme::BODY, PAL.text)).child(spacer()).child(kit::switch(on))
}

fn tool_row(ic: &'static rune::Icon, label: &str, key: &str) -> El {
    row()
        .w_full()
        .h(34.0)
        .px(8.0)
        .gap(10.0)
        .items_center()
        .radius(7.0)
        .hover(PAL.hover)
        .child(icon(ic, 16.0).color(PAL.text_2))
        .child(t(label, theme::BODY, PAL.text))
        .child(spacer())
        .child(kit::kbd(key))
}

fn section(title: &str) -> El {
    col().w_full().gap(8.0).child(kit::overline(title))
}

pub fn target_card() -> El {
    col()
        .key("target")
        .w_full()
        .padding(12.0)
        .gap(10.0)
        .radius(10.0)
        .fill(PAL.raised)
        .border(1.0, PAL.border)
        .child(
            row()
                .w_full()
                .gap(10.0)
                .items_center()
                .child(platform_badge("D", "#5865f2"))
                .child(col().gap(1.0).child(t("Discord · Free", theme::LABEL, PAL.text)).child(t("MP4 · H.264 · 10 MB", theme::CAPTION, PAL.text_3)))
                .child(spacer())
                .child(icon(&icons::CHEVRON_DOWN, 14.0).color(PAL.text_3)),
        )
        .child(
            row()
                .w_full()
                .gap(6.0)
                .items_end()
                .child(t("≈ 8.7 MB", rune::TextStyle::new(20.0, 600.0).features("'tnum' 1").tracking(-0.3), PAL.text))
                .child(t("of 10 MB", theme::TIME_SMALL, PAL.text_3).mb(2.0))
                .child(spacer())
                .child(kit::meter(4, PAL.ok).mb(5.0)),
        )
        .child(kit::bar(0.87, 4.0, PAL.ok, PAL.track))
        .child(t("1280×720 · 30 fps · 3.8 Mb/s · great", theme::CAPTION, PAL.text_3))
}

/// A target's badge: a letter, or `@icon` names one of the generic glyphs.
pub fn platform_badge(letter: &str, hexc: &str) -> El {
    let c = rune::color::hex(hexc).unwrap_or(PAL.accent);
    let fg = c.mix(Color::WHITE, 0.35);
    let glyph: Option<&'static rune::Icon> = match letter {
        "@film" => Some(&icons::FILM),
        "@bolt" => Some(&icons::BOLT),
        "@loop" => Some(&icons::LOOP),
        _ => None,
    };
    let b = el().size(30.0, 30.0).radius(8.0).center().fill(c.alpha(0.18)).border(1.0, c.alpha(0.35));
    match glyph {
        Some(g) => b.child(icon(g, 16.0).color(fg)),
        None => b.child(t(letter, rune::TextStyle::new(12.0, 600.0), fg)),
    }
}

fn clip_inspector(full: bool) -> El {
    let c = &CLIPS[SELECTED];
    kit::panel("inspector")
        .w(304.0)
        .h_full()
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .padding(16.0)
                .gap(18.0)
                .child(
                    row()
                        .w_full()
                        .items_start()
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(4.0)
                                .child(kit::overline(&format!("Clip {} of {}", SELECTED + 1, CLIPS.len())))
                                .child(t(c.label, theme::SECTION, PAL.text).truncate()),
                        )
                        .child(kit::icon_button("clip-more", &icons::MORE, 28.0, PAL.text_2)),
                )
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .child(time_field("In", kit::tc(c.a), true))
                        .child(time_field("Out", kit::tc(c.b), true))
                        .child(time_field("Length", format!("{:.2} s", c.b - c.a), false)),
                )
                .child(
                    section("Speed")
                        .child(kit::segmented("speed", &["0.5×", "1×", "1.5×", "2×"], 1))
                        .child(setting("Smooth slow motion", false)),
                )
                .child(section("Playback").child(setting("Loop this clip", true)).child(setting("Mute audio", false)))
                .child(if !full { el() } else {
                    section("Tools")
                        .child(
                            col()
                                .w_full()
                                .mx(-8.0)
                                .child(tool_row(&icons::LOOP, "Find loop point", "L"))
                                .child(tool_row(&icons::BOLT, "Snap to action", "A"))
                                .child(tool_row(&icons::BLADE, "Split at playhead", "S")),
                        )
                })
                .child(spacer())
                .child(if full { section("Target").child(target_card()) } else { el() }),
        )
}

fn kv(k: &str, v: &str) -> El {
    row().w_full().h(30.0).items_center().child(t(k, theme::BODY, PAL.text_3)).child(spacer()).child(t(v, theme::TIME_SMALL, PAL.text))
}

fn source_inspector(m: &Mock) -> El {
    kit::panel("inspector")
        .w(304.0)
        .h_full()
        .child(
            col()
                .w_full()
                .grow(1.0)
                .padding(16.0)
                .gap(16.0)
                .child(thumb(&m.sources[0], 272.0, 153.0, None).radius(8.0))
                .child(
                    col()
                        .gap(4.0)
                        .child(kit::overline("Source"))
                        .child(t(SOURCE_NAME, theme::SECTION, PAL.text).truncate())
                        .child(t("~/Videos/Sunsets", theme::CAPTION, PAL.text_3)),
                )
                .child(
                    col()
                        .w_full()
                        .child(kv("Duration", "1:00.00"))
                        .child(kv("Resolution", "1920×1080"))
                        .child(kv("Video", "H.264 · 30 fps"))
                        .child(kv("Audio", "AAC · 48 kHz · stereo"))
                        .child(kv("Size", "84.2 MB"))
                        .child(kv("Clips", "3 · 18.2 s")),
                )
                .child(spacer())
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .child(kit::ghost("reveal", Some(&icons::FOLDER), "Show in folder").grow(1.0).justify_center())
                        .child(kit::primary("cut-it", Some(&icons::CLAW), "Cut", None)),
                ),
        )
}

// ── Clip bin (variant B) ────────────────────────────────────────────────────────────────

fn clip_bin(m: &Mock) -> El {
    let mut list = col().w_full().gap(6.0);
    for (i, c) in CLIPS.iter().enumerate() {
        let sel = i == SELECTED;
        let idx = (((c.a + c.b) / 2.0) / STRIP_STEP) as usize;
        let mut card = row()
            .w_full()
            .padding(8.0)
            .gap(10.0)
            .items_center()
            .radius(10.0)
            .hover(PAL.hover)
            .child(
                thumb(&m.strip[idx.min(m.strip.len() - 1)], 88.0, 50.0, Some(&format!("{:.1}s", c.b - c.a))).child(
                    el().absolute(4.0, 4.0)
                        .size(16.0, 16.0)
                        .radius(4.0)
                        .center()
                        .fill(if sel { PAL.accent } else { Color::BLACK.alpha(0.7) })
                        .child(t((i + 1).to_string(), theme::TIME_TINY, if sel { PAL.on_accent } else { PAL.text })),
                ),
            )
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(3.0)
                    .child(t(c.label, theme::LABEL, PAL.text).truncate())
                    .child(t(format!("{} – {}", kit::tc(c.a), kit::tc(c.b)), theme::TIME_TINY, PAL.text_3)),
            );
        if sel {
            card = card.fill(PAL.accent.alpha(0.08)).border(1.0, PAL.accent.alpha(0.5));
        }
        list = list.child(card);
    }
    kit::panel("bin")
        .w(300.0)
        .h_full()
        .fill(PAL.side)
        .child(
            col()
                .w_full()
                .padding(12.0)
                .gap(12.0)
                .child(
                    row()
                        .w_full()
                        .h(44.0)
                        .px(8.0)
                        .gap(10.0)
                        .items_center()
                        .radius(9.0)
                        .fill(PAL.raised)
                        .border(1.0, PAL.border)
                        .child(thumb(&m.sources[0], 48.0, 27.0, None).radius(4.0))
                        .child(col().grow(1.0).min_w(0.0).child(t(SOURCE_NAME, theme::LABEL, PAL.text).truncate()).child(t("1 of 5 sources · Q E", theme::CAPTION, PAL.text_3)))
                        .child(icon(&icons::CHEVRON_DOWN, 14.0).color(PAL.text_3)),
                )
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .gap(8.0)
                        .pt(4.0)
                        .child(t("Clips", theme::SECTION, PAL.text))
                        .child(t(format!("{} · {:.1} s", CLIPS.len(), total_len()), theme::TIME_SMALL, PAL.text_3))
                        .child(spacer())
                        .child(kit::icon_button("bin-more", &icons::MORE, 28.0, PAL.text_2)),
                )
                .child(list)
                .child(
                    row()
                        .w_full()
                        .h(36.0)
                        .gap(8.0)
                        .items_center()
                        .justify_center()
                        .radius(9.0)
                        .border(1.0, PAL.border_strong)
                        .border_dash(5.0, 4.0)
                        .child(icon(&icons::PLUS, 14.0).color(PAL.text_2))
                        .child(t("Clip at playhead", theme::LABEL, PAL.text_2))
                        .child(kit::kbd("B")),
                ),
        )
}

// ── Screens ─────────────────────────────────────────────────────────────────────────────

fn title() -> String {
    format!("{SOURCE_NAME} · {} clips", CLIPS.len())
}

/// Variant A, preview-centric (docs/UI.md §2), and the Library screen on the same frame.
pub fn variant_a(m: &Mock, step: Step) -> El {
    let library = step == Step::Library;
    let centre = col()
        .key("centre")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .gap(GUTTER)
        .child(preview(m))
        .child(kit::panel("tl-panel").w_full().h(262.0).child(timeline::timeline(m, &COMPACT)));
    let body = row()
        .key("body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(GUTTER)
        .gap(GUTTER)
        .child(rail(m, library))
        .child(centre)
        .child(if library { source_inspector(m) } else { clip_inspector(true) });
    col()
        .key("root")
        .w_full()
        .h_full()
        .fill(PAL.bg)
        .child(chrome::top_bar(step, Some(&title())))
        .child(body)
        .child(chrome::status_strip())
}

/// Variant B, timeline-centric: clip bin, preview and inspector on top, a full-width timeline.
pub fn variant_b(m: &Mock) -> El {
    let upper = row()
        .key("upper")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(GUTTER)
        .child(clip_bin(m))
        .child(preview(m))
        .child(clip_inspector(false));
    col()
        .key("root")
        .w_full()
        .h_full()
        .fill(PAL.bg)
        .child(chrome::top_bar(Step::Cut, Some(&title())))
        .child(
            col()
                .key("body")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .px(GUTTER)
                .gap(GUTTER)
                .child(upper)
                .child(kit::panel("tl-panel").w_full().h(284.0).child(timeline::timeline(m, &TALL))),
        )
        .child(chrome::status_strip())
}
