//! The inspector: the selected clip (in, out, length, speed, playback, filters, tools), or
//! the current source when no clip is selected.

use hasami_core::probe::size_label;
use hasami_core::project::{Clip, Crop};
use rune::{Cursor, El, Icon, ScrollSpec, TextEdit, Tx, col, el, icon, row, spacer};

use crate::icons;
use crate::kit::{self, t};
use crate::soundtrack::{self, Scope};
use crate::state::{Grab, State};
use crate::theme::{self, PAL};

fn time_field(key: &'static str, label: &str, edit: &TextEdit, accent: bool, bind: fn(&mut State) -> &mut TextEdit, submit: fn(&mut State, &mut Tx)) -> El {
    col().grow(1.0).min_w(0.0).gap(5.0).child(kit::overline(label)).child(
        row()
            .key(key)
            .role("textbox")
            .w_full()
            .h(32.0)
            .px(9.0)
            .items_center()
            .radius(7.0)
            .fill(PAL.field)
            .border(1.0, if edit.focused { PAL.focus } else if accent { PAL.claw.alpha(0.55) } else { PAL.border })
            .cursor(Cursor::Text)
            .child(kit::input(key, edit, "", theme::TIME_SMALL, bind, submit)),
    )
}

fn setting(key: &'static str, label: &str, on: bool, f: fn(&mut State, &mut Tx)) -> El {
    row().w_full().h(32.0).items_center().child(t(label, theme::BODY, PAL.text)).child(spacer()).child(kit::switch_on(key, label, on, f))
}

fn tool_row(key: &'static str, ic: &'static Icon, label: &str, keycap: &str, f: fn(&mut State, &mut Tx)) -> El {
    row()
        .key(key)
        .role("button")
        .label(label.to_string())
        .w_full()
        .h(34.0)
        .px(8.0)
        .gap(10.0)
        .items_center()
        .radius(7.0)
        .hover(PAL.hover)
        .press(PAL.press)
        .cursor(Cursor::Pointer)
        .on_press_tx(move |s: &mut State, tx: &mut Tx| {
            tx.instant();
            f(s, tx)
        })
        .child(icon(ic, 16.0).color(PAL.text_2))
        .child(t(label, theme::BODY, PAL.text))
        .child(spacer())
        .child(if keycap.is_empty() { el() } else { kit::kbd(keycap) })
}

fn section(title: &str) -> El {
    col().w_full().gap(8.0).child(kit::overline(title))
}

/// A section the user can fold, remembered between runs (`Settings::closed_sections`). The
/// closed one keeps its title row, with `peek` (what is set) beside it.
fn folding(s: &State, id: &'static str, title: &str, peek: String, body: Vec<El>) -> El {
    let closed = s.x.settings.closed_sections.iter().any(|c| c == id);
    let head = row()
        .key(format!("fold-{id}"))
        .role("button")
        .label(title.to_string())
        .w_full()
        .h(22.0)
        .gap(6.0)
        .items_center()
        .cursor(Cursor::Pointer)
        .on_press_tx(move |s: &mut State, tx: &mut Tx| {
            tx.instant();
            let list = &mut s.x.settings.closed_sections;
            match list.iter().position(|c| c == id) {
                Some(i) => {
                    list.remove(i);
                }
                None => list.push(id.to_string()),
            }
            s.save_settings();
        })
        .child(icon(if closed { &icons::CHEVRON_RIGHT } else { &icons::CHEVRON_DOWN }, 12.0).color(PAL.text_3))
        .child(kit::overline(title))
        .child(if closed && !peek.is_empty() { t(peek, theme::CAPTION, PAL.text_3).ml(4.0).truncate().shrink().min_w(0.0) } else { el() });
    let mut c = col().w_full().gap(8.0).child(head);
    if !closed {
        for b in body {
            c = c.child(b);
        }
    }
    c
}

/// Edits the selected clip as one undo step.
fn edit_clip(s: &mut State, f: impl FnOnce(&mut Clip)) {
    let Some(id) = s.sel else { return };
    s.edit(|d| {
        if let Some(c) = d.clip_mut(id) {
            f(c)
        }
    });
    s.apply_preview_filters();
}

const SPEEDS: [f64; 5] = [0.5, 1.0, 1.5, 2.0, 4.0];
/// The crop shapes: the usual ones (first row), then the cinema ones, wide to wider.
const ASPECTS: [(&str, f64, f64); 9] = [
    ("Full", 0.0, 0.0),
    ("16:9", 16.0, 9.0),
    ("16:10", 16.0, 10.0),
    ("1:1", 1.0, 1.0),
    ("4:5", 4.0, 5.0),
    ("9:16", 9.0, 16.0),
    ("1.85:1", 1.85, 1.0),
    ("21:9", 21.0, 9.0),
    ("2.39:1", 2.39, 1.0),
];
/// How many shapes the first row has.
const ASPECTS_ROW: usize = 6;

fn pick_aspect(s: &mut State, i: usize, vw: u32, vh: u32) {
    let (_, a, b) = ASPECTS[i];
    s.crop_aspect = (a > 0.0).then_some(a / b);
    // The shape is of the shown picture; the crop is kept in the source frame.
    edit_clip(s, |c| c.filters.crop = if a > 0.0 { Some(c.filters.crop_from_view(Crop::centred(vw, vh, a, b))) } else { None });
}
const FADES: [f64; 4] = [0.0, 0.25, 0.5, 1.0];
const RATES: [(&str, Option<f64>); 5] = [("Auto", None), ("60", Some(60.0)), ("30", Some(30.0)), ("24", Some(24.0)), ("15", Some(15.0))];
/// The volume slider runs from silence to 200%.
const VOLUME_MAX: f64 = 2.0;

fn set_volume(s: &mut State, frac: f32) {
    let mut v = frac as f64 * VOLUME_MAX;
    // 100% is a magnet: it is the value people want back.
    if (v - 1.0).abs() < 0.05 {
        v = 1.0;
    }
    if let Some(c) = s.sel.and_then(|id| s.doc.clip_mut(id)) {
        c.volume = (v * 100.0).round() / 100.0;
    }
    s.apply_loop();
}

/// Which aspect button matches the clip's crop. Shapes are of the shown (turned) picture:
/// `vw × vh` is the frame after the clip's turn.
fn crop_index(c: &Clip, vw: u32, vh: u32) -> Option<usize> {
    match c.filters.crop {
        None => Some(0),
        Some(k) if k.is_full() => Some(0),
        Some(k) => {
            let k = c.filters.crop_to_view(k);
            ASPECTS.iter().position(|(_, a, b)| *a > 0.0 && {
                let want = Crop::centred(vw, vh, *a, *b);
                (want.w - k.w).abs() < 0.01 && (want.h - k.h).abs() < 0.01
            })
        }
    }
}

/// A square icon button that can show as on.
fn orient_btn(key: &'static str, ic: &'static Icon, help: &str, on: bool, f: fn(&mut State, &mut Tx)) -> El {
    let b = el()
        .key(key)
        .role("button")
        .label(help.to_string())
        .help(help.to_string())
        .h(32.0)
        .grow(1.0)
        .radius(7.0)
        .center()
        .border(1.0, if on { PAL.accent.alpha(0.5) } else { PAL.border })
        .fill(if on { PAL.accent_soft } else { PAL.field })
        .hover(PAL.hover)
        .press(PAL.press)
        .press_scale(0.96)
        .cursor(Cursor::Pointer)
        .on_press_tx(move |s: &mut State, tx: &mut Tx| {
            tx.instant();
            f(s, tx)
        });
    b.child(icon(ic, 16.0).color(if on { PAL.accent_hi } else { PAL.text_2 }))
}

fn labelled(label: &str, control: El) -> El {
    row().w_full().min_h(32.0).gap(8.0).items_center().child(t(label, theme::BODY, PAL.text)).child(spacer()).child(control)
}

fn clip_panel(s: &State, c: &Clip) -> El {
    let n = s.doc.clip_number(c.id);
    let head_text = format!("Clip #{} · {} · {n} of {}", c.number, kit::tc_start(c.start), s.doc.clips.len());
    let (sw, sh) = s.doc.source(c.source).and_then(|x| x.info.as_ref()).map_or((0, 0), |i| (i.width, i.height));
    let speed_i = SPEEDS.iter().position(|v| (*v - c.speed).abs() < 1e-6);
    let fade_i = |v: f64| FADES.iter().position(|f| (*f - v).abs() < 1e-6);
    let head = row()
        .w_full()
        .items_start()
        .gap(6.0)
        .child(
            col().grow(1.0).min_w(0.0).gap(4.0).child(kit::overline(&head_text)).child(
                row().key("label-box").role("textbox").w_full().h(28.0).items_center().cursor(Cursor::Text).child(kit::input(
                    "clip-label",
                    &s.fields.label,
                    "Name this clip",
                    theme::SECTION,
                    |s| &mut s.fields.label,
                    |s, _| s.submit_label(),
                )),
            ),
        )
        .child(kit::icon_btn("clip-del", &icons::TRASH, "Delete the clip (Del)", PAL.text_2, |s, _| s.delete_selected()));
    let times = row()
        .w_full()
        .gap(8.0)
        .child(time_field("in", "In", &s.fields.start, true, |s| &mut s.fields.start, |s, _| s.submit_field(Grab::Start)))
        .child(time_field("out", "Out", &s.fields.end, true, |s| &mut s.fields.end, |s, _| s.submit_field(Grab::End)))
        .child(time_field("len", "Length", &s.fields.len, false, |s| &mut s.fields.len, |s, _| s.submit_field(Grab::Body)));
    let speed = section("Speed").child(kit::segmented_with("speed", &["0.5×", "1×", "1.5×", "2×", "4×"], speed_i, |s, i, _| edit_clip(s, |c| c.speed = SPEEDS[i])));
    let vol_label = if c.mute { "muted".to_string() } else { format!("{:.0}%", c.volume * 100.0) };
    let tracks_line = s.doc.source(c.source).and_then(|src| crate::tracks::summary(s, src));
    let sound = vec![
        match tracks_line {
            Some(l) => t(l, theme::CAPTION, PAL.text_3).help("Picked for the whole source: select no clip to change"),
            None => el(),
        },
        row()
            .w_full()
            .h(32.0)
            .gap(10.0)
            .items_center()
            .opacity(if c.mute { 0.45 } else { 1.0 })
            .child(t("Volume", theme::BODY, PAL.text))
            .child(kit::slider("volume-slider", "Clip volume", (c.volume / VOLUME_MAX) as f32, set_volume))
            .child(
                el().key("volume-value")
                    .role("button")
                    .label("Reset the volume")
                    .help("Back to 100%")
                    .w(46.0)
                    .h(22.0)
                    .center()
                    .radius(6.0)
                    .hover(PAL.hover)
                    .cursor(Cursor::Pointer)
                    .on_press_tx(|s: &mut State, tx: &mut Tx| {
                        tx.instant();
                        edit_clip(s, |c| c.volume = 1.0);
                    })
                    .child(t(vol_label.clone(), theme::TIME_SMALL, if (c.volume - 1.0).abs() > 1e-6 { PAL.accent_hi } else { PAL.text_2 })),
            ),
        setting("mute-sw", "Mute audio", c.mute, |s, _| edit_clip(s, |c| c.mute = !c.mute)),
        labelled("Fade in", kit::segmented_with("fade-in", &["Off", "¼ s", "½ s", "1 s"], fade_i(c.filters.fade_in), |s, i, _| edit_clip(s, |c| c.filters.fade_in = FADES[i]))),
        labelled("Fade out", kit::segmented_with("fade-out", &["Off", "¼ s", "½ s", "1 s"], fade_i(c.filters.fade_out), |s, i, _| edit_clip(s, |c| c.filters.fade_out = FADES[i]))),
    ];
    let sound = folding(s, "sound", "Sound", vol_label, sound);
    let music = soundtrack_section(s, c);
    let (vw, vh) = if c.filters.swaps_axes() { (sh, sw) } else { (sw, sh) };
    let at = crop_index(c, vw, vh);
    let custom_crop = at.is_none();
    let f = &c.filters;
    let others_differ = s.doc.clips.len() > 1 && s.doc.clips.iter().any(|o| !o.filters.same_orientation(f));
    // Turn and mirror: one row of four, the state under it.
    let orient = col()
        .w_full()
        .gap(6.0)
        .child(
            row()
                .w_full()
                .gap(6.0)
                .child(orient_btn("rot-left", &icons::ROTATE_LEFT, &kit::keys("Turn left 90° (Ctrl+Shift+R)"), false, |s, _| s.turn_clip(false)))
                .child(orient_btn("rot-right", &icons::ROTATE, &kit::keys("Turn right 90° (Ctrl+R)"), false, |s, _| s.turn_clip(true)))
                .child(orient_btn("hflip", &icons::FLIP, "Mirror left to right", f.hflip, |s, _| s.flip_clip(true)))
                .child(orient_btn("vflip", &icons::FLIP_V, "Mirror top to bottom", f.vflip, |s, _| s.flip_clip(false))),
        )
        .child(
            row()
                .w_full()
                .h(22.0)
                .gap(6.0)
                .items_center()
                .child(t(f.orientation_label(), theme::CAPTION, if !f.rotate.is_multiple_of(360) || f.hflip || f.vflip { PAL.accent_hi } else { PAL.text_3 }))
                .child(t(format!("· {vw}×{vh}"), theme::TIME_TINY, PAL.text_3))
                .child(spacer())
                .child(if others_differ {
                    el().key("orient-all")
                        .role("button")
                        .label("Apply to all clips")
                        .help("Give every clip this turn and mirror")
                        .h(22.0)
                        .px(7.0)
                        .radius(6.0)
                        .center()
                        .hover(PAL.hover)
                        .cursor(Cursor::Pointer)
                        .on_press_tx(|s: &mut State, tx: &mut Tx| {
                            tx.instant();
                            s.orientation_to_all()
                        })
                        .child(t("Apply to all clips", theme::CAPTION, PAL.accent_hi))
                } else {
                    el()
                }),
        );
    // Crop: one line with the shape ("Crop: 16:9"); it opens the shapes.
    let crop_now = if custom_crop { "Custom".to_string() } else { ASPECTS[at.unwrap_or(0)].0.to_string() };
    let crop_open = s.crop_menu;
    let crop_head = row()
        .key("crop-menu")
        .role("button")
        .label("Crop shape")
        .help("Crop to a shape; Full keeps the whole picture")
        .w_full()
        .h(32.0)
        .px(10.0)
        .gap(8.0)
        .items_center()
        .radius(7.0)
        .fill(PAL.field)
        .border(1.0, PAL.border)
        .hover(PAL.hover)
        .cursor(Cursor::Pointer)
        .on_press_tx(|s: &mut State, tx: &mut Tx| {
            tx.instant();
            s.crop_menu = !s.crop_menu;
        })
        .child(t("Crop", theme::BODY, PAL.text_2))
        .child(spacer())
        .child(t(crop_now.clone(), theme::LABEL, if crop_now == "Full" { PAL.text } else { PAL.accent_hi }))
        .child(icon(if crop_open { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT }, 13.0).color(PAL.text_3));
    let names: Vec<&str> = ASPECTS.iter().map(|x| x.0).collect();
    let crop = if crop_open {
        col()
            .w_full()
            .gap(5.0)
            .child(crop_head)
            .child(kit::segmented_with("crop", &names[..ASPECTS_ROW], at.filter(|i| *i < ASPECTS_ROW), move |s, i, _| pick_aspect(s, i, vw, vh)))
            .child(row().gap(8.0).items_center().child(t("Cinema", theme::CAPTION, PAL.text_3)).child(kit::segmented_with(
                "crop-cine",
                &names[ASPECTS_ROW..],
                at.and_then(|i| i.checked_sub(ASPECTS_ROW)),
                move |s, i, _| pick_aspect(s, ASPECTS_ROW + i, vw, vh),
            )))
    } else {
        col().w_full().child(crop_head)
    };
    let busy = crate::analysis::bars_busy(s, c.source);
    let bars_label = match busy {
        Some(f) => format!("Looking for black bars… {:.0}%", f * 100.0),
        None => "Remove black bars".to_string(),
    };
    let frame = vec![
        orient,
        crop,
        toggle_btn("crop-edit", &icons::CROP, if s.crop_edit { "Done adjusting" } else if custom_crop { "Adjust the crop (custom)" } else { "Adjust on the preview" }, s.crop_edit, |s, _| s.toggle_crop_edit())
            .w_full()
            .justify_center()
            .help("Drag the crop's corners and edges on the preview."),
        kit::ghost_btn("bars", Some(&icons::BARS), &bars_label, |s, _| crate::analysis::remove_bars(s))
            .w_full()
            .justify_center()
            .help("Finds black bars at 20 moments and crops them away."),
        if s.crop_edit {
            row().w_full().gap(6.0).items_center().child(t("Drag corners, edges or the box.", theme::CAPTION, PAL.text_3)).child(spacer()).child(kit::kbd("Esc")).child(t("done", theme::CAPTION, PAL.text_3))
        } else {
            el()
        },
    ];
    let frame = folding(s, "frame", "Frame", if crop_now == "Full" { f.orientation_label() } else { format!("Crop {crop_now}") }, frame);
    let rate_i = RATES.iter().position(|(_, v)| *v == c.filters.fps);
    let est = crate::export::clip_target(s, c).and_then(|tg| crate::export::clip_job(s, c).map(|j| hasami_core::encode::estimate_clips(&tg, &[j], &Default::default())));
    // The clip's preset: "Same as export" first. A one-file export (sequence,
    // grid) makes it with the default, and says so.
    let preset_id = crate::export::preset_of(s, c).to_string();
    let own = c.target.is_some();
    let waiting = crate::export::one_file(s);
    let id = c.id;
    let preset = col()
        .w_full()
        .gap(6.0)
        .child(t("Preset", theme::CAPTION, PAL.text_3))
        .child(crate::ui::review::preset_button(s, "clip-preset".into(), &preset_id, own, waiting, 0.0).w_full().help("The export preset of this clip").on_press_tx(move |s: &mut State, tx: &mut Tx| {
            tx.instant();
            s.open_preset_menu(vec![id], crate::review::Anchor::Below("clip-preset".into()), false);
        }));
    let preset = if waiting { preset.child(t("One file: the default preset makes it.", theme::CAPTION, PAL.text_3)) } else { preset };
    let mut size = col().w_full().gap(6.0).child(t("Size for this clip", theme::CAPTION, PAL.text_3)).child(crate::ui::size::picker(s, crate::ui::size::Scope::Clip));
    if let Some(e) = &est {
        size = size.child(size_note(e));
    }
    let output = folding(
        s,
        "output",
        "Output",
        {
            let size = c.filters.size.map_or("Same size as export".to_string(), |r| r.label());
            if own { format!("{} · {size}", crate::review::preset_name(s, &preset_id)) } else { size }
        },
        vec![
            preset,
            size,
            col().w_full().gap(5.0).child(t("Frames per second", theme::CAPTION, PAL.text_3)).child(kit::segmented_with("fps", &RATES.map(|x| x.0), rate_i, |s, i, _| edit_clip(s, |c| c.filters.fps = RATES[i].1))),
            t("Auto leaves the frame rate to the export target.", theme::CAPTION, PAL.text_3),
        ],
    );
    let tools = folding(
        s,
        "tools",
        "Tools",
        String::new(),
        vec![col()
            .w_full()
            .child(tool_row("t-split", &icons::BLADE, "Split at playhead", "S", |s, _| s.split_here()))
            .child(tool_row("t-dup", &icons::COPY, "Duplicate", "", |s, _| s.duplicate_selected()))
            .child(tool_row("t-fit", &icons::ZOOM_IN, "Zoom to this clip", "⇧\\", |s, _| s.fit_clip()))],
    );
    col().w_full().padding(16.0).gap(18.0).child(head).child(times).child(speed).child(sound).child(music).child(frame).child(output).child(tools)
}

const ST_FADES: [f64; 4] = [0.0, 0.5, 1.0, 2.0];

/// The selected clip's soundtrack, edited through its scope.
fn sel_scope(s: &State) -> Option<Scope> {
    s.sel.map(Scope::Clip)
}

fn st_tweak(s: &mut State, f: impl FnOnce(&mut hasami_core::project::Soundtrack)) {
    if let Some(scope) = sel_scope(s) {
        soundtrack::tweak(s, scope, f);
    }
}

fn st_live(s: &mut State, f: impl FnOnce(&mut hasami_core::project::Soundtrack)) {
    if let Some(scope) = sel_scope(s) {
        soundtrack::tweak_live(s, scope, f);
    }
}

/// A slider with its value on the right, which resets it when pressed.
/// `reset`: what pressing the value does, and its tooltip.
fn value_slider(key: &'static str, label: &str, frac: f32, on: fn(&mut State, f32), value: (String, bool), reset: (&str, fn(&mut State, &mut Tx))) -> El {
    let ((value, changed), (reset_help, reset)) = (value, reset);
    row()
        .w_full()
        .h(32.0)
        .gap(10.0)
        .items_center()
        .child(t(label, theme::BODY, PAL.text))
        .child(kit::slider(key, label, frac, on))
        .child(
            el().key(format!("{key}-value"))
                .role("button")
                .label(reset_help.to_string())
                .help(reset_help.to_string())
                .w(46.0)
                .h(22.0)
                .center()
                .radius(6.0)
                .hover(PAL.hover)
                .cursor(Cursor::Pointer)
                .on_press_tx(move |s: &mut State, tx: &mut Tx| {
                    tx.instant();
                    reset(s, tx);
                })
                .child(t(value, theme::TIME_SMALL, if changed { PAL.accent_hi } else { PAL.text_2 })),
        )
}

/// "Soundtrack": a song or another file's sound under the clip, replacing or mixed with its
/// own (docs/FEATURES.md, audio dub).
fn soundtrack_section(s: &State, c: &Clip) -> El {
    let Some(st) = &c.soundtrack else {
        let body = vec![
            kit::ghost_btn("st-add", Some(&icons::MUSIC), "Add soundtrack…", |s, tx| {
                if let Some(scope) = sel_scope(s) {
                    soundtrack::pick(s, tx, scope);
                }
            })
            .w_full()
            .justify_center()
            .help("Replace or mix the clip's sound with a song, or another file's sound"),
        ];
        return folding(s, "soundtrack", "Soundtrack", "None".into(), body);
    };
    use hasami_core::project::DubMode;
    let file = row()
        .key("st-file")
        .w_full()
        .min_h(36.0)
        .px(8.0)
        .gap(8.0)
        .items_center()
        .radius(7.0)
        .fill(PAL.field)
        .border(1.0, PAL.border)
        .help(crate::kit::home_short(&st.path))
        .child(icon(&icons::MUSIC, 15.0).color(PAL.accent_hi))
        .child(t(st.name(), theme::LABEL, PAL.text).truncate().shrink().min_w(0.0))
        .child(spacer())
        .child(
            kit::ghost_btn("st-change", None, "Change…", |s, tx| {
                if let Some(scope) = sel_scope(s) {
                    soundtrack::pick(s, tx, scope);
                }
            })
            .h(26.0)
            .help("Pick another file; the settings stay"),
        )
        .child(kit::icon_btn("st-remove", &icons::TRASH, "Remove the soundtrack", PAL.text_2, |s, _| {
            if let Some(scope) = sel_scope(s) {
                soundtrack::remove(s, scope);
            }
        }));
    let mode_i = Some(usize::from(st.mode == DubMode::Mix));
    let mode = kit::segmented_with("st-mode", &["Replace", "Mix"], mode_i, |s, i, _| st_tweak(s, |st| st.mode = if i == 1 { DubMode::Mix } else { DubMode::Replace }));
    let mut body = vec![file, labelled("Clip's sound", mode)];
    if st.mode == DubMode::Mix {
        let (wo, ws) = st.weights();
        let value = format!("{:.0}/{:.0}", wo * 100.0, ws * 100.0);
        body.push(value_slider(
            "st-balance",
            "Balance",
            st.balance as f32,
            |s, f| {
                // Even is a magnet: both at full level.
                let b = if (f - 0.5).abs() < 0.03 { 0.5 } else { (f as f64 * 100.0).round() / 100.0 };
                st_live(s, |st| st.balance = b);
            },
            (value, (st.balance - 0.5).abs() > 1e-6),
            ("Both at full level", |s, _| st_tweak(s, |st| st.balance = 0.5)),
        ));
        body.push(row().w_full().mt(-6.0).child(t("Clip", theme::CAPTION, PAL.text_3)).child(spacer()).child(t("Soundtrack", theme::CAPTION, PAL.text_3)));
    }
    body.push(value_slider(
        "st-volume",
        "Volume",
        (st.volume / VOLUME_MAX) as f32,
        |s, f| {
            let mut v = f as f64 * VOLUME_MAX;
            if (v - 1.0).abs() < 0.05 {
                v = 1.0;
            }
            st_live(s, |st| st.volume = (v * 100.0).round() / 100.0);
        },
        (format!("{:.0}%", st.volume * 100.0), (st.volume - 1.0).abs() > 1e-6),
        ("Back to 100%", |s, _| st_tweak(s, |st| st.volume = 1.0)),
    ));
    body.push(
        row()
            .w_full()
            .gap(8.0)
            .child(time_field("st-offset", "Start in file", &s.fields.st_offset, false, |s| &mut s.fields.st_offset, |s, _| submit_offset(s)).help("Where in the file it starts"))
            .child(time_field("st-delay", "Delay", &s.fields.st_delay, false, |s| &mut s.fields.st_delay, |s, _| submit_delay(s)).help("Seconds of the clip before it starts")),
    );
    body.push(setting("st-loop", "Loop if shorter", st.repeat, |s, _| st_tweak(s, |st| st.repeat = !st.repeat)).help("Play it again from the start when it ends before the clip; off: silence"));
    let fade_i = ST_FADES.iter().position(|f| (*f - st.fade_out).abs() < 1e-6);
    body.push(labelled("Fade out", kit::segmented_with("st-fade", &["Off", "½ s", "1 s", "2 s"], fade_i, |s, i, _| st_tweak(s, |st| st.fade_out = ST_FADES[i]))));
    // What the user should know: no sound in the preset, the speed, the preview.
    if crate::export::clip_target(s, c).is_some_and(|tg| soundtrack::dropped_by(&tg)) {
        body.push(
            row()
                .key("st-dropped")
                .w_full()
                .gap(6.0)
                .items_start()
                .child(icon(&icons::ALERT, 13.0).color(PAL.warn).mt(1.0))
                .child(rune::text("This clip's preset makes no sound: the soundtrack is left out.").font(theme::CAPTION).color(PAL.warn).wrap().grow(1.0).min_w(0.0)),
        );
    }
    let note = if (c.speed - 1.0).abs() > 1e-6 { "Plays at its own speed, not the clip's. The preview plays it while this clip is selected." } else { "The preview plays it while this clip is selected." };
    body.push(rune::text(note).font(theme::CAPTION).color(PAL.text_3).wrap().w_full());
    folding(s, "soundtrack", "Soundtrack", soundtrack::summary(st), body)
}

fn submit_offset(s: &mut State) {
    let Some(now) = s.sel_clip().and_then(|c| c.soundtrack.as_ref()).map(|st| st.offset) else { return };
    match hasami_core::project::parse_time(&s.fields.st_offset.text, now) {
        Some(t) => st_tweak(s, |st| st.offset = t.max(0.0)),
        None => s.fields.st_offset.replace_text(kit::tc(now)),
    }
}

fn submit_delay(s: &mut State) {
    let Some(now) = s.sel_clip().and_then(|c| c.soundtrack.as_ref()).map(|st| st.delay) else { return };
    match hasami_core::project::parse_time(&s.fields.st_delay.text, now) {
        Some(t) => st_tweak(s, |st| st.delay = t.max(0.0)),
        None => s.fields.st_delay.replace_text(format!("{now:.2} s")),
    }
}

/// What size the clip comes out at on the chosen target, and why: "1280×720 · 720p to stay
/// sharp in 10 MB".
pub fn size_note(e: &hasami_core::targets::Estimate) -> El {
    row()
        .key("size-note")
        .w_full()
        .min_h(24.0)
        .px(8.0)
        .py(4.0)
        .gap(7.0)
        .items_center()
        .radius(6.0)
        .fill(rune::Color::WHITE.alpha(0.03))
        .child(t(format!("{}×{}", e.width, e.height), theme::TIME_TINY, PAL.text))
        .child(t(e.size_note.clone(), theme::CAPTION, PAL.text_3).truncate().shrink().min_w(0.0))
}

fn toggle_btn(key: &'static str, ic: &'static Icon, label: &str, on: bool, f: fn(&mut State, &mut Tx)) -> El {
    let b = kit::ghost_btn(key, Some(ic), label, f);
    if on { b.fill(PAL.accent_soft).border(1.0, PAL.accent.alpha(0.5)) } else { b }
}

fn kv(k: &str, v: String) -> El {
    row().w_full().h(30.0).items_center().child(t(k, theme::BODY, PAL.text_3)).child(spacer()).child(t(v, theme::TIME_SMALL, PAL.text))
}

fn source_panel(s: &State) -> El {
    let Some(src) = s.cur_source() else {
        return col().w_full().padding(16.0).child(t("No video open", theme::BODY, PAL.text_3));
    };
    let id = src.id;
    let media = s.media.get(&id);
    let info = src.info.clone().unwrap_or_default();
    let folder = src.path.parent().map(crate::kit::home_short).unwrap_or_default();
    let clips = s.doc.clips_of(id);
    let clip_len: f64 = clips.iter().map(|c| c.out_len()).sum();
    let mut rows = col().w_full();
    if info.duration > 0.0 {
        rows = rows.child(kv("Duration", kit::tc(info.duration)));
    }
    if info.has_video {
        rows = rows.child(kv("Resolution", format!("{}×{}", info.width, info.height))).child(kv("Video", format!("{} · {} fps", info.vcodec_label(), kit::trim_float((info.fps * 100.0).round() / 100.0))));
    }
    if info.has_audio {
        let ch = match info.channels {
            1 => "mono".to_string(),
            2 => "stereo".to_string(),
            n => format!("{n} ch"),
        };
        rows = rows.child(kv("Audio", format!("{} · {} kHz · {ch}", info.acodec_label(), info.sample_rate / 1000)));
    } else if src.info.is_some() {
        rows = rows.child(kv("Audio", "none".into()));
    }
    if let Some(h) = &info.hdr {
        let dv = if h.dolby_vision { " (its extra layer is not kept)" } else { "" };
        rows = rows.child(kv("HDR", h.label().into()).help(format!("Tone mapped to SDR on export; Archive with Keep HDR keeps it{dv}")));
    }
    if info.size_bytes > 0 {
        rows = rows.child(kv("Size", size_label(info.size_bytes)));
    }
    rows = rows.child(kv("Clips", if clips.is_empty() { "none yet".into() } else { format!("{} · {}", clips.len(), kit::len_short(clip_len)) }));
    let tracks = crate::tracks::section(s, src);
    col()
        .w_full()
        .padding(16.0)
        .gap(16.0)
        .child(crate::ui::rail::thumb(media.and_then(|m| m.picture(src.duration())), 272.0, 153.0, None).radius(8.0))
        .child(col().gap(4.0).child(kit::overline("Source")).child(t(src.name(), theme::SECTION, PAL.text).truncate()).child(t(folder, theme::CAPTION, PAL.text_3).truncate()))
        .child(rows)
        // The keys are in the status strip (one hint set for the whole window).
        .child(tracks.unwrap_or_else(el))
        .child(
            col()
                .w_full()
                .gap(8.0)
                // With no clips the timeline's empty lane offers it: once is enough.
                .child(if clips.is_empty() {
                    el()
                } else {
                    kit::ghost_btn("whole-src", Some(&icons::CLAW), "Clip whole video", |s, _| s.clip_whole())
                        .w_full()
                        .justify_center()
                        .help("One clip from start to end (W)")
                })
                .child(
                    kit::ghost_btn("convert-src", Some(&icons::STACK), "Convert whole…", |s, _| crate::batch::convert_picked(s))
                        .w_full()
                        .justify_center()
                        .help(kit::keys("Convert this whole file to a target, no cutting (Ctrl+Shift+B)")),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(kit::ghost_btn("reveal-src", Some(&icons::FOLDER), "Show in folder", |s, _| {
                    if let Some(p) = s.cur_source().map(|x| x.path.clone()) {
                        crate::export::reveal(s, &p);
                    }
                })
                .grow(1.0)
                .justify_center())
                .child(kit::ghost_btn("remove-src", Some(&icons::TRASH), "Remove", |s, _| {
                    if let Some(id) = s.cur {
                        s.remove_source(id);
                    }
                })),
        )
}

/// The target shows once, in the status strip (its chip opens the Export sheet).
pub fn inspector(s: &State, narrow: bool) -> El {
    panel(s).w(if narrow { 288.0 } else { 304.0 }).h_full()
}

/// The inspector as the stacked editor's pane: full width, without the target card (the
/// status strip under it shows the target).
pub fn pane(s: &State) -> El {
    panel(s).w_full()
}

fn panel(s: &State) -> El {
    let body = match s.sel_clip() {
        Some(c) => clip_panel(s, c),
        None => source_panel(s),
    };
    kit::panel("inspector").child(col().w_full().grow(1.0).min_h(0.0).child(col().key(if s.sel.is_some() { "insp-clip" } else { "insp-src" }).scroll(ScrollSpec { stick_bottom: false }).grow(1.0).child(body)))
}
