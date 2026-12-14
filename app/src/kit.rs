//! Small pieces the look mockups share: buttons, chips, fields, switches, segmented controls.
//! Static (no handlers): they become real controls with the screens they belong to.

use rune::{Color, Cursor, El, Icon, TextStyle, el, icon, row, text};

use crate::theme::{self, PAL};

/// The icon and colour of a message kind: the same in the toast and in the Messages list.
pub fn kind_look(kind: crate::state::ToastKind) -> (&'static Icon, Color) {
    use crate::state::ToastKind;
    match kind {
        ToastKind::Info => (&crate::icons::INFO, PAL.info),
        ToastKind::Ok => (&crate::icons::CHECK, PAL.ok),
        ToastKind::Warn => (&crate::icons::WARN, PAL.warn),
        ToastKind::Error => (&crate::icons::ALERT, PAL.danger),
    }
}

pub fn t(s: impl Into<String>, font: TextStyle, color: Color) -> El {
    text(s.into()).font(font).color(color)
}

/// A panel: the floating rounded surface every region sits in.
pub fn panel(key: &'static str) -> El {
    rune::col().key(key).fill(PAL.surface).radius(12.0).border(1.0, PAL.border).clip_rounded(12.0)
}

pub fn divider() -> El {
    el().h(1.0).w_full().fill(PAL.border)
}

pub fn vdivider(h: f32) -> El {
    el().w(1.0).h(h).fill(PAL.border)
}

/// An upper-case section header.
pub fn overline(s: &str) -> El {
    t(s.to_uppercase(), theme::OVERLINE, PAL.text_3)
}

pub fn primary(key: &'static str, ic: Option<&'static Icon>, label: &str, hint: Option<&str>) -> El {
    let mut b = row()
        .key(key)
        .role("button")
        .label(label.to_string())
        .h(32.0)
        .px(14.0)
        .gap(8.0)
        .items_center()
        .radius(8.0)
        .fill(PAL.accent)
        .shadow(2.0, 10.0, PAL.accent.alpha(0.28))
        .hover(Color::WHITE.alpha(0.10))
        .press(Color::BLACK.alpha(0.10))
        .press_scale(0.97)
        .cursor(Cursor::Pointer);
    if let Some(ic) = ic {
        b = b.child(icon(ic, 16.0).color(PAL.on_accent));
    }
    b = b.child(t(label, TextStyle::new(13.0, 600.0), PAL.on_accent));
    if let Some(h) = hint {
        b = b.child(t(h, theme::CAPTION, PAL.on_accent.alpha(0.62)));
    }
    b
}

pub fn ghost(key: &'static str, ic: Option<&'static Icon>, label: &str) -> El {
    let mut b = row()
        .key(key)
        .role("button")
        .label(label.to_string())
        .h(32.0)
        .px(12.0)
        .gap(7.0)
        .items_center()
        .radius(8.0)
        .fill(PAL.raised)
        .border(1.0, PAL.border)
        .hover(PAL.hover)
        .press(PAL.press)
        .press_scale(0.97)
        .cursor(Cursor::Pointer);
    if let Some(ic) = ic {
        b = b.child(icon(ic, 16.0).color(PAL.text_2));
    }
    if label.is_empty() { b.px(8.0) } else { b.child(t(label, theme::LABEL, PAL.text)) }
}

pub fn icon_button(key: &'static str, ic: &'static Icon, size: f32, tint: Color) -> El {
    el().key(key)
        .role("button")
        .size(size, size)
        .radius(8.0)
        .center()
        .hover(PAL.hover)
        .press(PAL.press)
        .press_scale(0.92)
        .cursor(Cursor::Pointer)
        .child(icon(ic, (size * 0.56).round()).color(tint))
}

/// A keyboard key cap.
pub fn kbd(s: &str) -> El {
    let s = keycap(s).into_owned();
    el().h(18.0)
        .min_w(18.0)
        .px(5.0)
        .center()
        .radius(4.0)
        .fill(PAL.raised)
        .border(1.0, PAL.border_strong)
        .child(t(s, TextStyle::new(10.5, 600.0), PAL.text_2))
}

/// A key cap as this platform names it. The keys are written for Linux ("Ctrl", "Alt"); on
/// macOS Rune's primary modifier is ⌘, so "Ctrl" shows as ⌘ ("Ctrl←" as ⌘←) and "Alt" as ⌥.
pub fn keycap(k: &str) -> std::borrow::Cow<'_, str> {
    if cfg!(target_os = "macos") {
        if let Some(rest) = k.strip_prefix("Ctrl") {
            return format!("⌘{rest}").into();
        }
        if let Some(rest) = k.strip_prefix("Alt") {
            return format!("⌥{rest}").into();
        }
    }
    k.into()
}

/// Key caps in this platform's order: on macOS ⇧ comes before ⌘ ("⇧⌘B"), elsewhere
/// "Ctrl ⇧ B" as written.
pub fn key_order<'a>(keys: &[&'a str]) -> Vec<&'a str> {
    let mut v = keys.to_vec();
    if cfg!(target_os = "macos") && v.len() > 2 && v[0] == "Ctrl" && v[1] == "⇧" {
        v.swap(0, 1);
    }
    v
}

/// Shortcuts named in a sentence (tooltips, toasts), as this platform writes them. The text is
/// written for Linux; on macOS "Ctrl+Shift+B" becomes ⇧⌘B, "Ctrl+V" ⌘V, "Ctrl+click"
/// ⌘-click, "Alt+wheel" ⌥-wheel.
pub fn keys(text: &str) -> String {
    if !cfg!(target_os = "macos") {
        return text.to_string();
    }
    text.replace("Ctrl+Shift+", "⇧⌘")
        .replace("Ctrl+click", "⌘-click")
        .replace("Ctrl+wheel", "⌘-wheel")
        .replace("Alt+wheel", "⌥-wheel")
        .replace("Ctrl+", "⌘")
        .replace("Ctrl ", "⌘")
        .replace("Alt+", "⌥")
}

pub fn chip(s: &str, fg: Color, bg: Color) -> El {
    el().h(20.0).px(7.0).center().radius(6.0).fill(bg).child(t(s, theme::CAPTION, fg))
}

pub fn chip_quiet(s: &str) -> El {
    chip(s, PAL.text_2, Color::WHITE.alpha(0.06))
}

pub fn dot(size: f32, c: Color) -> El {
    el().size(size, size).radius(size / 2.0).fill(c)
}

pub fn switch(on: bool) -> El {
    let knob = dot(14.0, if on { PAL.on_accent } else { PAL.text_2 });
    let track = row().w(30.0).h(18.0).px(2.0).items_center().radius(9.0);
    if on { track.fill(PAL.accent).justify_end().child(knob) } else { track.fill(PAL.border_strong).child(knob) }
}

/// A segmented control; `active` is the selected index.
pub fn segmented(key: &'static str, items: &[&str], active: usize) -> El {
    let mut r = row().key(key).h(30.0).padding(3.0).gap(2.0).items_center().radius(9.0).fill(PAL.field).border(1.0, PAL.border);
    for (i, it) in items.iter().enumerate() {
        let on = i == active;
        let mut c = el().h(24.0).px(10.0).center().radius(6.0).cursor(Cursor::Pointer);
        if on {
            c = c.fill(PAL.raised).shadow(1.0, 3.0, Color::BLACK.alpha(0.4)).border(1.0, PAL.border_strong);
        } else {
            c = c.hover(PAL.hover);
        }
        r = r.child(c.child(t(*it, theme::LABEL, if on { PAL.text } else { PAL.text_2 })));
    }
    r
}

/// A text field look-alike (static value or placeholder).
pub fn field(key: &'static str, lead: Option<&'static Icon>, value: &str, placeholder: bool) -> El {
    let mut r = row().key(key).h(32.0).px(10.0).gap(8.0).items_center().radius(8.0).fill(PAL.field).border(1.0, PAL.border).cursor(Cursor::Text);
    if let Some(ic) = lead {
        r = r.child(icon(ic, 15.0).color(PAL.text_3));
    }
    r.child(t(value, theme::BODY, if placeholder { PAL.text_3 } else { PAL.text }).truncate().shrink().min_w(0.0))
}

/// A small progress bar `frac` full.
pub fn bar(frac: f32, h: f32, fill: Color, track: Color) -> El {
    row().w_full()
        .h(h)
        .radius(h / 2.0)
        .clip_rounded(h / 2.0)
        .fill(track)
        .child(el().grow(frac).h_full().radius(h / 2.0).fill(fill))
        .child(el().grow(1.0 - frac))
}

/// Quality meter: `level` of 4 segments lit.
pub fn meter(level: usize, c: Color) -> El {
    let mut r = row().gap(2.0).items_center();
    for i in 0..4 {
        r = r.child(el().w(10.0).h(4.0).radius(2.0).fill(if i < level { c } else { Color::WHITE.alpha(0.10) }));
    }
    r
}

/// `m:ss.cc` with centiseconds, the timeline's readout; `h:mm:ss.cc` past an hour.
pub fn tc(secs: f64) -> String {
    let cs = (secs.max(0.0) * 100.0).round() as u64;
    let (s, m) = ((cs / 100) % 60, cs / 6000);
    if m >= 60 { format!("{}:{:02}:{s:02}.{:02}", m / 60, m % 60, cs % 100) } else { format!("{m}:{s:02}.{:02}", cs % 100) }
}

/// Seconds as a plain number for a field: `30`, `12.5`.
pub fn secs_plain(secs: f64) -> String {
    let r = (secs * 100.0).round() / 100.0;
    if (r - r.round()).abs() < 1e-9 { format!("{}", r.round() as i64) } else { format!("{r}") }
}

/// What a clip is called on screen: its own name, else `#8 · 22:04` (its number, which never
/// changes, and where it starts).
pub fn clip_name(c: &hasami_core::project::Clip) -> String {
    if c.label.is_empty() { format!("#{} · {}", c.number, tc_start(c.start)) } else { c.label.clone() }
}

/// Where a clip starts, as a clock shows it (the second it is in, as in its file name).
pub fn tc_start(secs: f64) -> String {
    tc_short((secs + 1e-3).floor())
}

/// `m:ss`; `h:mm:ss` past an hour.
pub fn tc_short(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    let m = s / 60;
    if m >= 60 { format!("{}:{:02}:{:02}", m / 60, m % 60, s % 60) } else { format!("{m}:{:02}", s % 60) }
}

// ── Live controls ───────────────────────────────────────────────────────────────────────

use rune::{TextEdit, Tx, text_input};

use crate::state::State;

/// A segmented control whose items call `on(state, index)`.
pub fn segmented_with(key: &'static str, items: &[&str], active: Option<usize>, on: impl Fn(&mut State, usize, &mut Tx) + Clone + 'static) -> El {
    let mut r = row().key(key).h(30.0).padding(3.0).gap(2.0).items_center().radius(9.0).fill(PAL.field).border(1.0, PAL.border);
    for (i, it) in items.iter().enumerate() {
        let sel = Some(i) == active;
        let f = on.clone();
        let mut c = el()
            .key(format!("{key}-{i}"))
            .role("button")
            .label(it.to_string())
            .h(24.0)
            .px(10.0)
            .center()
            .radius(6.0)
            .cursor(Cursor::Pointer)
            .on_press_tx(move |s: &mut State, tx: &mut Tx| {
                tx.instant();
                f(s, i, tx)
            });
        if sel {
            c = c.fill(PAL.raised).shadow(1.0, 3.0, Color::BLACK.alpha(0.4)).border(1.0, PAL.border_strong);
        } else {
            c = c.hover(PAL.hover);
        }
        r = r.child(c.child(t(*it, theme::LABEL, if sel { PAL.text } else { PAL.text_2 })));
    }
    r
}

/// A switch that calls `f` when pressed.
pub fn switch_on(key: &'static str, label: &str, on: bool, f: fn(&mut State, &mut Tx)) -> El {
    switch(on).key(key).role("switch").label(label.to_string()).cursor(Cursor::Pointer).on_press_tx(move |s: &mut State, tx: &mut Tx| {
        tx.instant();
        f(s, tx)
    })
}

/// A one-line text field in the field look. `bind` names the `TextEdit` in the state.
pub fn input(key: &'static str, edit: &TextEdit, placeholder: &str, font: TextStyle, bind: fn(&mut State) -> &mut TextEdit, submit: fn(&mut State, &mut Tx)) -> El {
    text_input(edit, font)
        .key(key)
        .grow(1.0)
        .min_w(0.0)
        .single_line()
        .color(PAL.text)
        .placeholder(placeholder.to_string(), PAL.text_3)
        .on_edit(bind)
        .on_submit(move |s: &mut State, tx: &mut Tx| {
            tx.instant();
            submit(s, tx);
            tx.blur();
        })
}

/// The frame around an [`input`]: press anywhere to focus the field inside. It takes the focus
/// colour while its field is `focused`.
pub fn field_box(key: &'static str, lead: Option<&'static Icon>, inner: El, focused: bool) -> El {
    let mut r = row().key(key).role("textbox").h(32.0).px(10.0).gap(8.0).items_center().radius(8.0).fill(PAL.field).border(1.0, if focused { PAL.focus.alpha(0.8) } else { PAL.border }).cursor(Cursor::Text);
    if let Some(ic) = lead {
        r = r.child(icon(ic, 15.0).color(PAL.text_3));
    }
    r.child(inner)
}

/// An icon button with a tooltip and a handler.
pub fn icon_btn(key: &'static str, ic: &'static Icon, help: &str, tint: Color, f: fn(&mut State, &mut Tx)) -> El {
    icon_button(key, ic, 30.0, tint).label(help.to_string()).help(help.to_string()).on_press_tx(move |s: &mut State, tx: &mut Tx| act(s, tx, f))
}

/// Runs a control's action. Changes land at once, except a sheet coming or going, which
/// fades and scales (unless "Reduce motion" is on).
pub fn act(s: &mut State, tx: &mut Tx, f: impl FnOnce(&mut State, &mut Tx)) {
    let before = s.sheet;
    tx.instant();
    f(s, tx);
    if s.sheet != before && !s.x.settings.reduce_motion {
        tx.animated();
    }
}

/// How sheets and messages come and go: a short rise and fade.
pub fn rise() -> rune::Transition {
    rune::Transition::offset(0.0, 10.0).combined(rune::Transition::opacity())
}

/// A ghost button with a handler.
pub fn ghost_btn(key: &'static str, ic: Option<&'static Icon>, label: &str, f: fn(&mut State, &mut Tx)) -> El {
    ghost(key, ic, label).on_press_tx(move |s: &mut State, tx: &mut Tx| act(s, tx, f))
}

/// `1.5` → `1.5`, `2.0` → `2`.
pub fn trim_float(v: f64) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Seconds as a short length: `8.4 s`, `1:12`.
pub fn len_short(secs: f64) -> String {
    // No clips (or crossfades longer than the clips) must not read "-0.0 s".
    let secs = if secs > 0.0 { secs } else { 0.0 };
    if secs < 60.0 { format!("{secs:.1} s") } else { tc_short(secs) }
}

/// A path with the home folder written as `~`.
pub fn home_short(p: &std::path::Path) -> String {
    match hasami_core::paths::home_dir().and_then(|h| p.strip_prefix(&h).ok().map(|r| r.to_path_buf())) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~/{}", rest.display()),
        None => p.display().to_string(),
    }
}

/// A horizontal slider, `frac` of the way along. `on` gets the new fraction while it is
/// dragged; the whole drag is one undo step.
pub fn slider(key: &'static str, label: &str, frac: f32, on: fn(&mut State, f32)) -> El {
    use rune::{Drag, Phase};
    const KNOB: f32 = 14.0;
    let frac = frac.clamp(0.0, 1.0);
    el().key(key)
        .role("slider")
        .label(label.to_string())
        .grow(1.0)
        .min_w(60.0)
        .h(20.0)
        .items_center()
        .cursor(Cursor::Pointer)
        .on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| {
            tx.instant();
            if d.phase == Phase::Down {
                s.gesture_begin();
            }
            on(s, ((d.x - KNOB / 2.0) / (d.w - KNOB).max(1.0)).clamp(0.0, 1.0));
            if d.phase == Phase::Up {
                s.gesture_end();
            }
        })
        .child(el().grow(frac.max(0.0001)).h(3.0).radius(2.0).fill(PAL.accent))
        .child(el().size(KNOB, KNOB).radius(KNOB / 2.0).fill(PAL.text).shadow(1.0, 3.0, Color::BLACK.alpha(0.5)))
        .child(el().grow((1.0 - frac).max(0.0001)).h(3.0).radius(2.0).fill(PAL.track))
}

/// The app icon (the crab) at `size` points; the claw mark on a gradient until it is decoded.
pub fn app_icon(s: &State, size: f32) -> El {
    match s.app_icon.as_ref().filter(|i| i.is_ready() && i.error().is_none()) {
        Some(i) => el().key("app-icon").size(size, size).pixels_fit(i.pixels(), rune::SurfaceFit::Fit),
        None => el()
            .key("app-icon")
            .size(size, size)
            .radius(size * 0.28)
            .center()
            .linear_gradient(2.4, [(0.0, PAL.accent), (1.0, PAL.claw)])
            .child(icon(&crate::icons::CLAW, size * 0.6).color(PAL.on_accent)),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn times_past_an_hour_show_hours() {
        assert_eq!(super::tc(83.456), "1:23.46");
        assert_eq!(super::tc(3600.0), "1:00:00.00");
        assert_eq!(super::tc(7300.02), "2:01:40.02");
        assert_eq!(super::tc_short(59.4), "0:59");
        assert_eq!(super::tc_short(7300.0), "2:01:40");
        // What the in / out fields show must read back as the same time.
        for t in [0.5, 83.46, 3600.0, 3661.25, 7300.02] {
            let back = hasami_core::project::parse_time(&super::tc(t), 0.0).unwrap();
            assert!((back - t).abs() < 1e-9, "{t} → {back}");
        }
    }
}

#[cfg(test)]
mod key_name_tests {
    use super::*;

    #[test]
    fn keys_are_named_the_platforms_way() {
        if cfg!(target_os = "macos") {
            assert_eq!(keys("Convert them whole (Ctrl+Shift+B)"), "Convert them whole (⇧⌘B)");
            assert_eq!(keys("paste (Ctrl+V), Ctrl+click, Alt+wheel"), "paste (⌘V), ⌘-click, ⌥-wheel");
            assert_eq!(keycap("Ctrl"), "⌘");
            assert_eq!(keycap("Ctrl←"), "⌘←");
            assert_eq!(key_order(&["Ctrl", "⇧", "B"]), ["⇧", "Ctrl", "B"]);
        } else {
            // Linux and Windows keep the text as written.
            assert_eq!(keys("Convert them whole (Ctrl+Shift+B)"), "Convert them whole (Ctrl+Shift+B)");
            assert_eq!(keycap("Ctrl"), "Ctrl");
            assert_eq!(key_order(&["Ctrl", "⇧", "B"]), ["Ctrl", "⇧", "B"]);
        }
        assert_eq!(keycap("I"), "I");
    }
}
