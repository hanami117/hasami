//! The Default preset sheet (once the Export sheet: the preset picker with a live size estimate
//! per target, its format and options, the output style and folder; its button leads to the
//! export review), the status strip's target chip and the top bar's queue pill.

use hasami_core::probe::size_label;
use hasami_core::grid::Preset;
use hasami_core::project::Merge;
use hasami_core::targets::{ArchiveLevel, ArchiveOpts, AudioRule, Encoder, Estimate, Target};
use rune::{Color, Cursor, El, ScrollSpec, TextStyle, Tx, col, el, icon, row, spacer, text};

use crate::export::{self, JobState};
use crate::icons;
use crate::kit::{self, t};
use crate::state::{Sheet, State};
use crate::theme::{self, PAL};

pub fn open(s: &mut State) {
    if s.doc.sources.is_empty() {
        return;
    }
    s.sheet = Sheet::Export;
    crate::ui::size::fill_custom(s, crate::ui::size::Scope::Export);
    s.fields.limit = rune::TextEdit::new(s.doc.size_limit.map(hasami_core::targets::limit_text).unwrap_or_default());
}

/// A target's badge: letters, or `@icon` for one of the generic glyphs.
fn badge(tg: &Target) -> El {
    badge_sized(tg, 30.0)
}

pub fn badge_sized(tg: &Target, size: f32) -> El {
    let c = rune::color::hex(&tg.color).unwrap_or(PAL.accent);
    let fg = c.mix(Color::WHITE, 0.35);
    let glyph: Option<&'static rune::Icon> = match tg.badge.as_str() {
        "@film" => Some(&icons::FILM),
        "@bolt" => Some(&icons::BOLT),
        "@loop" => Some(&icons::LOOP),
        _ => None,
    };
    let k = size / 30.0;
    let b = el().size(size, size).radius(8.0 * k).center().fill(c.alpha(0.18)).border(1.0, c.alpha(0.35));
    match glyph {
        Some(g) => b.child(icon(g, (16.0 * k).round()).color(fg)),
        None => b.child(t(tg.badge.clone(), TextStyle::new((12.0 * k).max(9.0), 600.0), fg)),
    }
}

fn level_color(level: u8, warn: bool) -> Color {
    if warn || level <= 1 {
        PAL.warn
    } else if level == 2 {
        PAL.text_2
    } else {
        PAL.ok
    }
}

pub fn limit_label(tg: &Target) -> String {
    hasami_core::targets::limit_label(tg)
}

/// A byte limit on its own: "4 MiB", "10 MB".
pub fn bytes_label(limit: u64) -> String {
    if hasami_core::targets::is_mib(limit) { format!("{} MiB", limit >> 20) } else { size_label(limit) }
}

/// The formats a target offers, as chips: its own first ("WebM · VP9 + Opus"), the others it
/// takes ("MP4 · H.264 + AAC"), and the rarely-right ones behind "More". `None` when the
/// target has one format only. `pick` gets the format's text (`None` = the target's own).
pub fn format_chips(s: &State, tg: &Target, chosen: Option<&str>, prefix: &'static str, pick: fn(&mut State, Option<String>)) -> Option<El> {
    let more_open = s.x.more_formats;
    let all = tg.all_formats();
    if all.len() < 2 {
        return None;
    }
    let now = chosen.and_then(|c| tg.find_format(c)).unwrap_or(tg.default_format());
    let audio = tg.audio != AudioRule::Forbidden;
    let show_more = more_open || all.iter().any(|(f, more)| *more && *f == now);
    let mut r = row().key(prefix).grow(1.0).min_w(0.0).gap(5.0).flex_wrap().items_center();
    for (i, (f, more)) in all.iter().enumerate() {
        if *more && !show_more {
            continue;
        }
        let id = (i > 0).then(|| f.id());
        let enc = f.encoder;
        let here = export::has_encoder(s, enc);
        let help = if !here {
            format!("This ffmpeg has no {} encoder", enc.ffmpeg_name())
        } else {
            f.caution().map(String::from).unwrap_or_else(|| if i == 0 { "The format this target is made for".to_string() } else { format!("{} also takes this", tg.name) })
        };
        r = r.child(crate::ui::size::chip(format!("{prefix}-{}", f.id()), f.label(audio), *f == now, *more || !here, help, move |s, _| {
            if export::has_encoder(s, enc) {
                pick(s, id.clone())
            } else {
                s.toast(crate::state::ToastKind::Info, "Not in this ffmpeg", format!("It has no {} encoder, so this format can't be made here.", enc.ffmpeg_name()));
            }
        }));
    }
    if all.iter().any(|(_, more)| *more) && !show_more {
        r = r.child(crate::ui::size::chip(format!("{prefix}-more"), "More…".into(), false, true, "Older or special formats this target also takes".into(), |s, _| s.x.more_formats = true));
    }
    Some(r)
}

/// The Archive target's own choices, under its format row: the quality level (x265), Animation
/// (x265), Pad to 16:9 (all) and two passes (x265). The card encoders have one fixed recipe, so
/// only Pad shows for them. `None` for every other target. The choices are saved in the
/// settings and shared by the Export sheet and the Convert whole sheet.
pub fn archive_controls(s: &State, tg: &Target, prefix: &'static str) -> Option<El> {
    if !tg.archive {
        return None;
    }
    let o = s.x.settings.archive;
    let cpu = tg.encoder == Encoder::X265;
    let leveled = matches!(tg.encoder, Encoder::X265 | Encoder::SvtAv1 | Encoder::Av1Nvenc);
    let mut c = col().key(format!("{prefix}-archive")).w_full().gap(8.0);
    if leveled {
        let mut levels = row().gap(5.0).flex_wrap().items_center();
        let open = s.x.more_levels || o.level.hidden();
        // The Export sheet knows its length and size: an estimate of the time.
        let size = (prefix == "xa").then(|| export::estimate(s, tg)).flatten().map(|e| (s.doc.total_len(), e.width, e.height));
        let eta = |l: ArchiveLevel| size.map(|(d, w, h)| format!(" · about {} here", kit::len_short(l.eta(d, w, h).max(1.0))));
        for l in ArchiveLevel::ALL {
            if l.hidden() && !open {
                continue;
            }
            let slow = l.slowness().filter(|_| tg.encoder != Encoder::Av1Nvenc);
            let help = format!("{}{}", l.detail_for(tg.encoder), eta(l).unwrap_or_default());
            let label = if slow.is_some() { format!("{} · slow", l.label()) } else { l.label().to_string() };
            levels = levels.child(crate::ui::size::chip(format!("{prefix}-lv-{}", l.id()), label, o.level == l, l.hidden(), help, move |s, _| {
                s.x.settings.archive.level = l;
                s.save_settings();
            }));
        }
        if !open {
            levels = levels.child(crate::ui::size::chip(format!("{prefix}-lv-more"), "More…".into(), false, true, "Max (x265 placebo): many times slower for little gain".into(), |s, _| s.x.more_levels = true));
        }
        c = c.child(levels);
        if let Some(w) = o.level.slowness().filter(|_| tg.encoder != Encoder::Av1Nvenc) {
            c = c.child(row().gap(6.0).items_center().child(icon(&icons::ALERT, 12.0).color(PAL.warn)).child(t(format!("{w}{}", eta(o.level).unwrap_or_default()), theme::CAPTION, PAL.warn)));
        }
    } else {
        c = c.child(t("The card has its own recipe: preset p7 at a fixed rate.", theme::CAPTION, PAL.text_3));
    }
    let switch = |key: &'static str, label: &'static str, help: &'static str, on: bool, f: fn(&mut State)| {
        row()
            .key(format!("{prefix}-{key}"))
            .gap(8.0)
            .items_center()
            .help(help)
            .child(kit::switch(on).role("switch").label(label).cursor(Cursor::Pointer).on_press_tx(move |s: &mut State, tx: &mut Tx| {
                tx.instant();
                f(s);
                s.save_settings();
            }))
            .child(t(label, theme::LABEL, PAL.text_2))
    };
    let mut toggles = row().gap(18.0).flex_wrap().items_center();
    if cpu {
        toggles = toggles.child(switch("anim", "Animation", "x265 -tune animation: better for cartoons and anime", o.animation, |s| s.x.settings.archive.animation ^= true));
    }
    toggles = toggles.child(switch("pad", "Black bars to 16:9", "Centred on a black 16:9 frame (9:16 if tall)", o.pad, |s| s.x.settings.archive.pad ^= true));
    toggles = toggles.child(switch("hdr", "Keep HDR", "HDR stays HDR, 10-bit. Off: converted to SDR like other targets.", o.keep_hdr, |s| s.x.settings.archive.keep_hdr ^= true));
    if cpu {
        toggles = toggles.child(switch("2p", "Two passes (slower, more exact size)", "Two x265 passes, with a ceiling on the peaks", o.two_pass, |s| s.x.settings.archive.two_pass ^= true));
    }
    // The quality levels are the choice; the switches wait behind one line that says which are on.
    let d = ArchiveOpts::default();
    let changed = o.animation != d.animation || o.pad != d.pad || o.keep_hdr != d.keep_hdr || o.two_pass != d.two_pass;
    let open = s.x.archive_open || changed;
    let mut on_now = vec![];
    for (on, name) in [(o.animation && cpu, "animation"), (o.pad, "black bars to 16:9"), (!o.keep_hdr, "HDR to SDR"), (o.two_pass && cpu, "two passes")] {
        if on {
            on_now.push(name);
        }
    }
    let head = row()
        .key(format!("{prefix}-more"))
        .role("button")
        .label("More archive options")
        .gap(4.0)
        .items_center()
        .cursor(Cursor::Pointer)
        .on_press_tx(|s: &mut State, tx: &mut Tx| {
            tx.instant();
            s.x.archive_open = !s.x.archive_open;
        })
        .child(t("More archive options", theme::LABEL, PAL.text_2))
        .child(icon(if open { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT }, 13.0).color(PAL.text_3))
        .child(t(if on_now.is_empty() { "all off".to_string() } else { on_now.join(" · ") }, theme::CAPTION, PAL.text_3).ml(6.0).truncate().shrink().min_w(0.0));
    c = c.child(head);
    Some(if open { c.child(toggles) } else { c })
}

/// The line under a format row when the picked format needs a word of caution.
/// When this ffmpeg lacks the format's encoder, the line says what is used instead.
pub fn format_caution(s: &State, tg: &Target) -> Option<El> {
    let c = match s.x.caps.as_ref().filter(|c| !c.has(tg.encoder)) {
        Some(caps) => match caps.usable(tg) {
            Ok(u) => format!("This ffmpeg has no {}: Hasami will use {} instead, same codec.", tg.encoder.ffmpeg_name(), u.encoder.ffmpeg_name()),
            Err(e) => format!("{e}: pick another format."),
        },
        None => tg.default_format().caution()?.to_string(),
    };
    Some(row().key("format-caution").gap(7.0).items_center().child(icon(&icons::ALERT, 13.0).color(PAL.warn)).child(text(c).font(theme::CAPTION).color(PAL.warn).wrap().grow(1.0).min_w(0.0)))
}

fn limits(tg: &Target) -> Vec<String> {
    let mut v = vec![limit_label(tg)];
    v.push(match tg.audio {
        AudioRule::Forbidden => "no sound".into(),
        _ => "sound".into(),
    });
    if tg.max_duration > 0.0 {
        v.push(format!("≤ {:.0} s", tg.max_duration));
    }
    if tg.max_dim > 0 && tg.max_dim < 1920 {
        v.push(format!("{} px", tg.max_dim));
    }
    v
}

fn est_text(e: &Estimate) -> String {
    format!("≈ {}", size_label(e.bytes))
}

fn card(s: &State, i: usize, tg: &Target) -> El {
    let sel = i == s.x.target;
    // The chosen card speaks for the format picked under it.
    let picked = if sel { export::effective(s) } else { None };
    let own = tg.with_archive(s.x.settings.archive);
    let tg = picked.as_ref().unwrap_or(&own);
    let est = export::estimate(s, tg);
    let mut chips = row().gap(4.0).flex_wrap();
    for l in limits(tg) {
        chips = chips.child(kit::chip_quiet(&l));
    }
    let mark = if sel {
        el().size(20.0, 20.0).radius(10.0).center().fill(PAL.accent).child(icon(&icons::CHECK, 13.0).color(PAL.on_accent))
    } else {
        el().size(20.0, 20.0).radius(10.0).border(1.5, PAL.border_strong)
    };
    let mut c = col()
        .key(tg.id.clone())
        .role("button")
        .label(format!("{} {}", tg.name, tg.variant))
        .grow(1.0)
        .min_w(0.0)
        .padding(12.0)
        .gap(9.0)
        .radius(12.0)
        .fill(PAL.raised)
        .border(1.0, PAL.border)
        .hover(PAL.hover)
        .cursor(Cursor::Pointer)
        .on_press_tx(move |s: &mut State, tx: &mut Tx| {
            tx.instant();
            export::choose_target(s, i);
        })
        .child(
            row()
                .w_full()
                .gap(10.0)
                .items_center()
                .child(badge(tg))
                .child(col().grow(1.0).min_w(0.0).gap(1.0).child(t(tg.name.clone(), theme::ROW, PAL.text).truncate()).child(t(tg.variant.clone(), theme::CAPTION, PAL.text_3).truncate()))
                .child(mark),
        )
        .child(chips);
    let foot = row().w_full().h(26.0).px(8.0).gap(7.0).items_center().radius(7.0);
    match &est {
        Some(e) => {
            let qc = level_color(e.level, e.warn.is_some());
            c = c.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .items_end()
                    .child(t(est_text(e), TextStyle::new(17.0, 600.0).features("'tnum' 1").tracking(-0.2), PAL.text))
                    .child(t(format!("{}×{}", e.width, e.height), theme::TIME_TINY, PAL.text_3).mb(2.0))
                    .child(spacer())
                    .child(row().gap(6.0).items_center().mb(3.0).child(t(e.quality, theme::CAPTION, qc)).child(kit::meter(e.level as usize, qc))),
            );
            c = c.child(t(e.size_note.clone(), theme::CAPTION, if e.size_note.contains("to stay sharp") || e.size_note.contains("to fit") { PAL.accent_hi } else { PAL.text_3 }).truncate());
            c = c.child(match &e.warn {
                Some(w) => foot.fill(PAL.warn.alpha(0.10)).child(icon(&icons::ALERT, 14.0).color(PAL.warn)).child(t(w.clone(), theme::CAPTION, PAL.warn).truncate().shrink().min_w(0.0)),
                None => foot.fill(Color::WHITE.alpha(0.03)).child(t(e.detail.clone(), theme::CAPTION, PAL.text_3).truncate().shrink().min_w(0.0)),
            });
        }
        None => {
            c = c.child(foot.fill(Color::WHITE.alpha(0.03)).child(t(tg.notes.clone(), theme::CAPTION, PAL.text_3).truncate().shrink().min_w(0.0)));
        }
    }
    if sel {
        c = c.fill(PAL.accent.mix(PAL.raised, 0.985)).border(1.5, PAL.accent).shadow(4.0, 18.0, PAL.accent.alpha(0.16));
    }
    c
}

/// The target filter: All, then the groups in their order (`targets::GROUPS`).
fn in_group(tg: &Target, group: usize) -> bool {
    group == 0 || hasami_core::targets::GROUPS.get(group - 1).is_some_and(|g| g.0 == tg.group)
}

const GROUP_TABS: [&str; 6] = ["All", "Share", "4chan", "Small files", "Keep", "Animated"];
/// The quick layouts in the Export sheet (the editor has them all).
const QUICK: [Preset; 4] = [Preset::SideBySide, Preset::Stacked, Preset::Four, Preset::Feature];

fn cap(s: &str) -> El {
    el().h(18.0).min_w(18.0).px(5.0).center().radius(4.0).fill(PAL.on_accent.alpha(0.14)).child(t(s, TextStyle::new(10.5, 600.0), PAL.on_accent.alpha(0.8)))
}

/// "Limit [ 8 MB ] [MB|MiB]  target: 10 MB": the user's own size limit over the target's.
#[allow(clippy::too_many_arguments)]
pub fn limit_row(key: &'static str, edit: &rune::TextEdit, own: Option<u64>, mib: bool, target_limit: String, bind: fn(&mut State) -> &mut rune::TextEdit, submit: fn(&mut State, &mut Tx), unit: fn(&mut State, bool)) -> El {
    // Empty = the target's limit, which the placeholder shows ("4 MiB", or "none").
    let none = target_limit == "no limit";
    let placeholder = if none { "none".to_string() } else { target_limit.clone() };
    let field = kit::field_box(key, None, kit::input(if key == "limit" { "limit-in" } else { "b-limit-in" }, edit, &placeholder, theme::BODY, bind, submit), false).w(120.0);
    let note = match own {
        Some(_) => if none { "the target itself has no limit".to_string() } else { format!("instead of the target's {target_limit}") },
        None => "Empty = the target's limit. Type 8 MB, 25 MB…".to_string(),
    };
    row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(t("Max size", theme::LABEL, PAL.text_2).w(64.0))
        .child(field)
        .child(kit::segmented_with(if key == "limit" { "limit-unit" } else { "b-limit-unit" }, &["MB", "MiB"], Some(usize::from(mib)), move |s, i, _| unit(s, i == 1)))
        .child(t(note, theme::CAPTION, PAL.text_3).truncate().shrink().min_w(0.0))
}

/// Applies the Export sheet's limit field.
pub fn submit_limit(s: &mut State, _: &mut Tx) {
    match hasami_core::targets::parse_limit(s.fields.limit.text.as_str(), s.doc.limit_mib) {
        Ok(v) => {
            s.edit(|d| d.size_limit = v);
            s.fields.limit = rune::TextEdit::new(v.map(hasami_core::targets::limit_text).unwrap_or_default());
        }
        Err(e) => {
            s.toast(crate::state::ToastKind::Info, "Size limit", e);
        }
    }
}

fn limit_unit(s: &mut State, mib: bool) {
    s.edit(|d| d.limit_mib = mib);
    let mut tx_text = s.fields.limit.text.clone();
    // A bare number changes unit with the switch.
    if !tx_text.trim().is_empty() && tx_text.trim().chars().all(|c| c.is_ascii_digit() || c == '.' || c == ',') {
        tx_text = tx_text.trim().to_string();
    } else if let Some(b) = s.doc.size_limit {
        tx_text = crate::kit::trim_float(if mib { b as f64 / 1048576.0 } else { b as f64 / 1e6 });
    }
    if let Ok(v) = hasami_core::targets::parse_limit(&tx_text, mib) {
        s.edit(|d| d.size_limit = v);
        s.fields.limit = rune::TextEdit::new(v.map(hasami_core::targets::limit_text).unwrap_or_default());
    }
}

pub fn sheet(s: &State) -> El {
    let shown: Vec<(usize, &Target)> = s.x.targets.iter().enumerate().filter(|(_, tg)| in_group(tg, s.x.group)).collect();
    // A narrow window (portrait, half a screen): two cards a row and a slimmer footer.
    let narrow = rune::memo::layout("root").is_some_and(|r| r[2] < 900.0);
    let per_row = if narrow { 2 } else { 3 };
    let mut cards = col().key("targets").w_full().gap(10.0).pb(4.0);
    for chunk in shown.chunks(per_row) {
        let mut line = row().w_full().gap(10.0).items_stretch();
        for (i, tg) in chunk {
            line = line.child(card(s, *i, tg));
        }
        for _ in chunk.len()..per_row {
            line = line.child(el().grow(1.0).min_w(0.0).padding(12.0));
        }
        cards = cards.child(line);
    }
    let n = s.doc.clips.len();
    let total = s.doc.total_len();
    let seq = s.doc.merge == Merge::Sequence;
    let grid = s.doc.merge == Merge::Grid;
    let nsrc = s.doc.sources_with_clips().len();
    let what = if nsrc > 1 { format!("{n} clips from {nsrc} sources") } else { format!("{n} clip{}", if n == 1 { "" } else { "s" }) };
    // Clips with their own preset are not this sheet's: say how many follow it.
    let (own, _) = export::own_presets(s);
    let what = if own > 0 { format!("For {} of {what}: {own} have a preset of their own", n - own) } else { what };
    let header = row()
        .w_full()
        .px(24.0)
        .pt(16.0)
        .pb(14.0)
        .items_center()
        .gap(12.0)
        .child(col().gap(3.0).shrink().min_w(0.0).child(t("Default preset", theme::TITLE, PAL.text)).child(t(format!("{what} · {} · {}", kit::len_short(total), s.title()), theme::BODY, PAL.text_3).truncate()))
        .child(spacer())
        .child(kit::icon_btn("close", &icons::CLOSE, "Close (Esc)", PAL.text_2, |s, _| s.sheet = Sheet::None));
    let mi = match s.doc.merge {
        Merge::Separate => 0,
        Merge::Sequence => 1,
        Merge::Grid => 2,
    };
    let mut style = row().w_full().gap(12.0).items_center().child(t("Output", theme::LABEL, PAL.text_2).w(64.0)).child(kit::segmented_with("merge", &["Separate files", "One sequence", "Grid"], Some(mi), |s, i, _| {
        s.edit(|d| d.merge = [Merge::Separate, Merge::Sequence, Merge::Grid][i]);
    }));
    if seq {
        style = style.child(t("Transition", theme::LABEL, PAL.text_2).ml(12.0)).child(crate::ui::sequence::quick("xfade", s));
        style = style.child(kit::ghost_btn("seq-edit", None, "Edit sequence…", |s, _| crate::ui::sequence::open(s)).help("The sequence on a timeline: order, trims, transitions, soundtrack, preview (S)"));
    }
    if grid {
        let gi = s.doc.grid.preset_of().and_then(|p| QUICK.iter().position(|q| *q == p));
        style = style.child(t("Layout", theme::LABEL, PAL.text_2).ml(12.0)).child(kit::segmented_with("grid", &QUICK.map(Preset::label), gi, |s, i, _| {
            s.edit(|d| d.grid.apply_preset(QUICK[i]));
        }));
        style = style.child(kit::ghost_btn("grid-edit", None, "Edit layout…", |s, _| crate::ui::grid_editor::open(s)).help("Rows, columns, which clip plays where (G)"));
    }
    // How clips of different files come together.
    let note = export::effective(s).and_then(|tg| export::estimate(s, &tg)).and_then(|e| {
        let shapes = export::clip_jobs(s).iter().map(|c| {
            let (w, h) = c.out_size();
            (w * 1000 / h.max(1), (c.fps() * 100.0).round() as u64, c.has_audio())
        }).collect::<Vec<_>>();
        let mixed = shapes.windows(2).any(|w| w[0] != w[1]);
        let fps = kit::trim_float((e.fps * 100.0).round() / 100.0);
        if grid {
            let used = export::grid_export(s).map_or(0, |(c, _)| c.len());
            let left = n.saturating_sub(used);
            let more = if left > 0 { format!(" The other {left} clip{} stay out.", if left == 1 { "" } else { "s" }) } else { String::new() };
            let g = &s.doc.grid;
            Some(format!("{used} clips play together at {}×{}, {fps} fps · {} · {}.{more}", e.width, e.height, g.length.label().to_lowercase(), g.audio.label().to_lowercase()))
        } else if seq && n > 1 && mixed {
            let fill = match s.doc.seq_fit {
                hasami_core::sequence::SizeMatch::Fit => "get black bars",
                hasami_core::sequence::SizeMatch::Crop => "are cropped to fill",
                hasami_core::sequence::SizeMatch::Blur => "sit on a blurred copy",
            };
            Some(format!("Joined at {}×{}, {fps} fps: clips of another shape {fill}, clips without sound get silence.", e.width, e.height))
        } else {
            None
        }
    });
    let style = match note {
        Some(text_) => col().w_full().gap(6.0).child(style).child(row().w_full().gap(8.0).items_center().child(el().w(64.0)).child(icon(&icons::SPARKLE, 13.0).color(PAL.text_3)).child(t(text_, theme::CAPTION, PAL.text_3).truncate().shrink().min_w(0.0))),
        None => style,
    };
    let size = row()
        .w_full()
        .gap(12.0)
        .items_start()
        .child(t("Size", theme::LABEL, PAL.text_2).w(64.0).mt(5.0))
        .child(col().grow(1.0).min_w(0.0).child(crate::ui::size::picker(s, crate::ui::size::Scope::Export)))
        .child(
            row()
                .gap(8.0)
                .items_center()
                .mt(3.0)
                .help("Off: a small clip keeps its own size")
                .child(kit::switch_on("upscale-sw", "Allow bigger than source", s.doc.upscale, |s, _| {
                    s.edit(|d| d.upscale = !d.upscale);
                }))
                .child(t("Allow bigger than source", theme::LABEL, PAL.text_2)),
        );
    let filter = row()
        .w_full()
        .gap(12.0)
        .items_center()
        .child(t("Target", theme::LABEL, PAL.text_2).w(64.0))
        .child(kit::segmented_with("tfilter", &GROUP_TABS, Some(s.x.group), |s, i, _| s.x.group = i));
    let eff = export::effective(s);
    let cur = eff.as_ref();
    let est = cur.and_then(|tg| export::estimate(s, tg));
    let total_bytes = cur.map_or(0, |tg| export::estimate_total(s, tg));
    // The format of the chosen target, when it has a choice.
    let format = s.x.current().and_then(|tg| format_chips(s, tg, s.doc.format.as_deref(), "fmt", |s, f| {
        s.edit(|d| d.format = f);
    }));
    let format = format.map(|chips| {
        let mut c = col().w_full().gap(6.0).child(row().w_full().gap(12.0).items_start().child(t("Format", theme::LABEL, PAL.text_2).w(64.0).mt(6.0)).child(chips));
        if let Some(w) = cur.and_then(|tg| format_caution(s, tg)) {
            c = c.child(row().w_full().gap(12.0).child(el().w(64.0)).child(w.grow(1.0).min_w(0.0)));
        }
        c
    });
    let archive = cur.and_then(|tg| archive_controls(s, tg, "xa")).map(|ctl| row().w_full().gap(12.0).items_start().child(t("Archive", theme::LABEL, PAL.text_2).w(64.0).mt(3.0)).child(ctl.grow(1.0).min_w(0.0)));
    let format = match (format, archive) {
        (Some(f), Some(a)) => Some(col().w_full().gap(10.0).child(f).child(a)),
        (None, Some(a)) => Some(col().w_full().child(a)),
        (f, None) => f,
    };
    // The button leads to the review, where the clips are ticked and exported.
    let label = if n == 0 {
        "Nothing to export".to_string()
    } else if s.rv.open {
        "Back to the review".to_string()
    } else {
        format!("Review {n} clip{}", if n == 1 { "" } else { "s" })
    };
    let mut go = row()
        .key("go")
        .role("button")
        .label(label.clone())
        .h(40.0)
        .px(18.0)
        .gap(10.0)
        .items_center()
        .radius(10.0)
        .fill(PAL.accent)
        .shadow(4.0, 16.0, PAL.accent.alpha(0.35))
        .hover(Color::WHITE.alpha(0.10))
        .press(Color::BLACK.alpha(0.10))
        .cursor(Cursor::Pointer)
        .opacity(if n == 0 { 0.45 } else { 1.0 })
        .on_press_tx(|s: &mut State, tx: &mut Tx| {
            tx.instant();
            s.sheet = Sheet::None;
            s.open_review();
        })
        .child(icon(&icons::CHEVRON_RIGHT, 17.0).color(PAL.on_accent))
        .child(t(label, TextStyle::new(14.0, 600.0), PAL.on_accent));
    if est.is_some() {
        go = go.child(t(format!("≈ {}", size_label(total_bytes)), TextStyle::new(13.0, 500.0).features("'tnum' 1"), PAL.on_accent.alpha(0.7)));
    }
    go = go.child(row().gap(3.0).ml(4.0).child(cap("⏎")));
    let folder = kit::field("folder", Some(&icons::FOLDER), &export::out_dir_label(s), false)
        .max_w(320.0)
        .shrink()
        .min_w(0.0)
        .role("button")
        .label("Output folder")
        .help("Choose where finished clips go")
        .cursor(Cursor::Pointer)
        .on_press_tx(|_: &mut State, tx: &mut Tx| export::pick_folder(tx));
    let open_out = kit::icon_btn("open-out", &icons::EXTERNAL, "Open the output folder", PAL.text_2, |s, _| export::open_out_dir(s));
    let copy = row()
        .gap(8.0)
        .items_center()
        .child(kit::switch_on("copy-sw", "Copy when done", s.x.settings.copy_when_done, |s, _| {
            s.x.settings.copy_when_done = !s.x.settings.copy_when_done;
            s.save_settings();
        }))
        .child(icon(&icons::CLIPBOARD, 14.0).color(PAL.text_2))
        .child(t("Copy when done", theme::LABEL, PAL.text_2));
    // A narrow window: two lines (folder; copy and Export) instead of dropping the label.
    let footer = if narrow {
        col()
            .w_full()
            .px(24.0)
            .py(12.0)
            .gap(10.0)
            .fill(PAL.side)
            .child(row().w_full().gap(10.0).items_center().child(folder.grow(1.0)).child(open_out))
            .child(row().w_full().gap(10.0).items_center().child(copy).child(spacer()).child(go))
    } else {
        row().w_full().px(24.0).py(12.0).gap(10.0).items_center().fill(PAL.side).child(folder).child(open_out).child(copy.ml(6.0)).child(spacer()).child(go)
    };
    // Target first (it decides the rest), then its format, then how clips come out, then the
    // rarely changed options. The cards scroll; the rows under them stay.
    let base_limit = s.x.current().map(|t| limit_label(&t.with_format_text(s.doc.format.as_deref()))).unwrap_or_default();
    let limit = limit_row("limit", &s.fields.limit, s.doc.size_limit, s.doc.limit_mib, base_limit, |s| &mut s.fields.limit, submit_limit, limit_unit);
    let mut below = col().w_full().px(24.0).pt(12.0).pb(12.0).gap(12.0);
    if let Some(f) = format {
        below = below.child(f);
    }
    below = below.child(style).child(options(s, size, limit));
    // The sheet grows with the window (most of a tall one), down to what fits.
    let win_h = rune::memo::layout("root").map_or(860.0, |r| r[3]);
    col()
        .key("sheet")
        .w_full()
        .max_w(1080.0)
        .h_full()
        .max_h((win_h * 0.92).max(790.0))
        .radius(16.0)
        .clip_rounded(16.0)
        .fill(PAL.surface)
        .border(1.0, PAL.border_strong)
        .shadow(24.0, 64.0, Color::BLACK.alpha(0.6))
        .child(header)
        .child(kit::divider())
        .child(col().w_full().px(24.0).pt(14.0).pb(10.0).child(filter))
        .child(col().w_full().grow(1.0).min_h(0.0).child(col().key("targets-scroll").scroll(ScrollSpec { stick_bottom: false }).grow(1.0).child(col().w_full().px(24.0).pb(12.0).child(cards))))
        .child(kit::divider())
        .child(below)
        .child(kit::divider())
        .child(footer)
}

/// "Options": Size, Max size and Scale up behind one line that says what they are set to.
/// Open when any of them is changed from the default, or when the user opened it.
fn options(s: &State, size: El, limit: El) -> El {
    use hasami_core::project::Resolution;
    let changed = s.doc.resolution != Resolution::Auto || s.doc.size_limit.is_some() || s.doc.upscale;
    let open = s.x.options_open || changed;
    let mut parts = vec![format!("Size {}", s.doc.resolution.label())];
    parts.push(match s.doc.size_limit {
        Some(b) => format!("max {}", bytes_label(b)),
        None => "the target's limit".to_string(),
    });
    if s.doc.upscale {
        parts.push("bigger than source".into());
    }
    let head = row()
        .key("options")
        .role("button")
        .label("Options")
        .w_full()
        .gap(12.0)
        .items_center()
        .cursor(Cursor::Pointer)
        .on_press_tx(|s: &mut State, tx: &mut Tx| {
            tx.instant();
            s.x.options_open = !s.x.options_open;
        })
        .child(row().w(64.0).gap(4.0).items_center().child(t("Options", theme::LABEL, PAL.text_2)).child(icon(if open { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT }, 13.0).color(PAL.text_3)))
        .child(t(parts.join(" · "), theme::CAPTION, PAL.text_3).truncate().shrink().min_w(0.0));
    if open { col().w_full().gap(12.0).child(head).child(size).child(limit) } else { head }
}

/// The status strip's right end: the target chip and the estimate.
pub fn status_target(s: &State, r: El) -> El {
    let Some(tg) = export::effective(s) else { return r };
    let tg = &tg;
    let mut chip = row()
        .key("target-chip")
        .role("button")
        .label("Target")
        .h(26.0)
        .px(10.0)
        .gap(8.0)
        .items_center()
        .radius(7.0)
        .fill(PAL.raised)
        .border(1.0, PAL.border)
        .hover(PAL.hover)
        .cursor(Cursor::Pointer)
        .on_press_tx(|s: &mut State, tx: &mut Tx| {
            tx.instant();
            open(s)
        })
        .help(format!("Default preset: {} · {} · {} {}", tg.name, tg.variant, tg.container.to_uppercase(), tg.encoder.label()))
        .child(icon(&icons::TARGET, 14.0).color(PAL.accent_hi))
        // The name only ("Web"); the line under it is in the tooltip and the Export sheet.
        .child(t(tg.name.clone(), theme::LABEL, PAL.text));
    // Clips with a preset of their own: how many presets besides the default.
    let (own, presets) = export::own_presets(s);
    if own > 0 {
        chip = chip.child(t(format!("+{presets}"), theme::TIME_TINY, PAL.text_3)).help(format!("Default preset: {}. {own} clip{} use {presets} other preset{} ({}).", tg.name, if own == 1 { "" } else { "s" }, if presets == 1 { "" } else { "s" }, kit::keys("Ctrl+E")));
    }
    chip = chip.child(icon(&icons::CHEVRON_DOWN, 13.0).color(PAL.text_3));
    let r = r.child(chip);
    match export::estimate(s, tg) {
        Some(e) => {
            let (ic, c) = if e.warn.is_some() { (&icons::ALERT, PAL.warn) } else { (&*icons::CHECK, PAL.ok) };
            let of = if tg.max_bytes > 0 { format!(" of {}", limit_label(tg)) } else { String::new() };
            let why = e.warn.clone().unwrap_or_else(|| format!("{}×{} · {} · {}", e.width, e.height, e.quality, e.size_note));
            r.child(row().key("estimate").gap(5.0).items_center().help(why).child(icon(ic, 14.0).color(c)).child(t(format!("{}{of}", est_text(&e)), theme::TIME_SMALL, c)))
        }
        None => r,
    }
}

/// The top bar's queue pill: the running export with its progress and a cancel button.
pub fn queue_pill(s: &State, r: El) -> El {
    let Some(j) = s.x.running().next() else { return r };
    // One that is stopping makes room for one that goes on.
    let j = s.x.running().find(|j| j.live()).unwrap_or(j);
    let id = j.id;
    let n = s.x.jobs.iter().filter(|j| j.state == JobState::Running).count();
    let eta = j.eta.map(|e| format!(" · {} left", kit::tc_short(e))).unwrap_or_default();
    // The Export button already counts the clips ("Exporting… 2/3").
    let step = match j.step.strip_prefix("Clip ") {
        Some(rest) => rest.split_once(" · ").map_or("encoding", |x| x.1),
        None => &j.step,
    };
    r.child(
        row()
            .key("queue")
            .h(32.0)
            .pl(10.0)
            .pr(4.0)
            .gap(8.0)
            .items_center()
            .radius(8.0)
            .fill(PAL.raised)
            .border(1.0, PAL.accent.alpha(0.4))
            .child(el().w(54.0).child(kit::bar(j.frac.clamp(0.0, 1.0), 5.0, PAL.accent, PAL.track)))
            .child(text(format!("{:.0}%", j.frac * 100.0)).font(theme::TIME_SMALL).color(PAL.text))
            .child(t(format!("{}{eta}", if n > 1 { format!("{n} exports · {step}") } else { step.to_string() }), theme::CAPTION, PAL.text_3).truncate().max_w(220.0))
            .child(kit::icon_button("cancel-job", &icons::CLOSE, 24.0, PAL.text_2).label("Cancel the export").help("Cancel the export").on_press_tx(move |s: &mut State, tx: &mut Tx| {
                tx.instant();
                export::cancel(s, id);
            })),
    )
}

/// What a target and its format are called in a question: the format, or the target when that
/// changed.
fn called(new: &Target, old: &Target) -> String {
    if new.id != old.id {
        format!("{} · {}", new.name, new.variant)
    } else {
        new.default_format().label(new.audio != AudioRule::Forbidden)
    }
}

fn answer_button(key: &'static str, label: String, primary: bool, tint: Color, a: export::Answer) -> El {
    let mut b = row()
        .key(key)
        .role("button")
        .label(label.clone())
        .w_full()
        .h(38.0)
        .px(14.0)
        .center()
        .radius(9.0)
        .cursor(Cursor::Pointer)
        .press_scale(0.98)
        .on_press_tx(move |s: &mut State, tx: &mut Tx| {
            tx.instant();
            export::answer(s, a)
        });
    b = if primary { b.fill(PAL.accent).hover(Color::WHITE.alpha(0.10)) } else { b.fill(PAL.raised).border(1.0, PAL.border_strong).hover(PAL.hover) };
    b.child(t(label, TextStyle::new(13.0, 600.0), if primary { PAL.on_accent } else { tint }).truncate())
}

/// The question sheet: the clips already export differently, or files are in the way.
pub fn question(s: &State) -> El {
    let Some(q) = &s.x.question else { return el() };
    let (title, lines, buttons) = match q {
        export::Question::Running { plans, jobs } => {
            let old = s.x.jobs.iter().find(|j| jobs.contains(&j.id)).map(|j| j.recipe.target.clone());
            // The part whose clips are being made differently speaks for the question.
            let Some(plan) = plans.iter().find(|p| s.x.jobs.iter().any(|j| jobs.contains(&j.id) && j.clips.iter().any(|c| p.clips.contains(c)))).or(plans.first()) else { return el() };
            let new = &plan.recipe.target;
            let changed = old.as_ref().is_some_and(|o| o.id != new.id || o.default_format().id() != new.default_format().id());
            let (restart, also, detail) = match &old {
                Some(o) if changed => {
                    let name = called(new, o);
                    (format!("Cancel and restart in {name}"), format!("Also export {name}"), format!("Running now: {}. You picked {}.", called(o, new), name))
                }
                _ => ("Cancel and restart".to_string(), "Also export".to_string(), "The clips or the export settings have changed since it started.".to_string()),
            };
            let buttons = vec![
                answer_button("ask-restart", restart, true, PAL.text, export::Answer::Restart),
                answer_button("ask-also", also, false, PAL.text, export::Answer::Also),
            ];
            ("These clips are already exporting".to_string(), vec![detail, "Files already finished stay where they are.".to_string()], buttons)
        }
        export::Question::Exists { plans, files } => {
            let Some(plan) = plans.first() else { return el() };
            let title = if files.len() == 1 { "That file already exists".to_string() } else { format!("{} files already exist", files.len()) };
            let mut lines = vec![format!("In {}:", kit::home_short(&plan.spec.out_dir))];
            lines.extend(files.iter().take(4).cloned());
            if files.len() > 4 {
                lines.push(format!("and {} more", files.len() - 4));
            }
            let buttons = vec![
                answer_button("ask-number", "Add a number".to_string(), true, PAL.text, export::Answer::Number),
                answer_button("ask-over", "Overwrite".to_string(), false, PAL.danger, export::Answer::Overwrite),
            ];
            (title, lines, buttons)
        }
    };
    let mut body = col().w_full().gap(4.0);
    for l in lines {
        body = body.child(text(l).font(theme::BODY).color(PAL.text_2).wrap().max_lines(2));
    }
    let mut c = col()
        .key("question")
        .w_full()
        .max_w(460.0)
        .padding(22.0)
        .gap(16.0)
        .radius(16.0)
        .fill(PAL.surface)
        .border(1.0, PAL.border_strong)
        .shadow(24.0, 64.0, Color::BLACK.alpha(0.6))
        .child(t(title, theme::TITLE, PAL.text))
        .child(body);
    let mut list = col().w_full().gap(8.0);
    for b in buttons {
        list = list.child(b);
    }
    list = list.child(
        row()
            .key("ask-cancel")
            .role("button")
            .label("Cancel")
            .w_full()
            .h(34.0)
            .center()
            .radius(9.0)
            .hover(PAL.hover)
            .cursor(Cursor::Pointer)
            .on_press_tx(|s: &mut State, tx: &mut Tx| {
                tx.instant();
                export::dismiss(s)
            })
            .child(t("Cancel", theme::LABEL, PAL.text_2)),
    );
    c = c.child(list);
    c
}
