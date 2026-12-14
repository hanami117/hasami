//! The list of past messages: what the toasts said, newest first, with how long ago. Toasts
//! pass; this stays (the status bar's bell opens it).

use rune::{ScrollSpec, Tx, col, el, icon, row, spacer};

use crate::icons;
use crate::kit::{self, t};
use crate::state::{Sheet, State};
use crate::theme::{self, PAL};

/// "just now", "40 s ago", "3 min ago", "2 h ago".
pub fn ago(secs: u64) -> String {
    match secs {
        0..=4 => "just now".into(),
        5..=59 => format!("{secs} s ago"),
        60..=3599 => format!("{} min ago", secs / 60),
        _ => format!("{} h ago", secs / 3600),
    }
}

pub fn sheet(s: &State) -> rune::El {
    let mut list = col().key("messages-list").w_full().gap(2.0).px(12.0).py(8.0);
    if s.messages.is_empty() {
        list = list.child(t("Nothing yet. What the toasts say is kept here.", theme::BODY, PAL.text_3).mx(12.0).my(12.0));
    }
    for (i, m) in s.messages.iter().enumerate().rev() {
        let (ic, tint) = kit::kind_look(m.kind);
        let mut title = row().gap(6.0).items_center().child(t(m.title.clone(), theme::LABEL, PAL.text));
        if m.count > 1 {
            title = title.child(t(format!("×{}", m.count), theme::CAPTION, PAL.text_3));
        }
        let mut body = col().grow(1.0).min_w(0.0).gap(2.0).child(title);
        if !m.detail.is_empty() {
            body = body.child(rune::text(m.detail.clone()).font(theme::CAPTION).color(PAL.text_2).wrap());
        }
        let file = m.file.clone().filter(|f| f.exists());
        let mut line = row()
                .key(format!("message-{i}"))
                .w_full()
                .gap(10.0)
                .px(10.0)
                .py(8.0)
                .radius(8.0)
                .hover(PAL.hover)
                .child(el().pt(2.0).child(icon(ic, 15.0).color(tint)))
                .child(body);
        if let Some(f) = file {
            line = line.child(kit::ghost("message-file", Some(&icons::FOLDER), "Show file").key(format!("message-file-{i}")).on_press_tx(move |s: &mut State, _: &mut Tx| crate::export::reveal(s, &f)));
        }
        list = list.child(line.child(t(ago(m.at.elapsed().as_secs()), theme::CAPTION, PAL.text_3)));
    }
    // About 64 points a message (two lines), up to 460.
    let height = (s.messages.len().max(1) as f32 * 64.0 + 20.0).clamp(90.0, 460.0);
    col()
        .key("messages-sheet")
        .w_full()
        .max_w(640.0)
        .radius(16.0)
        .clip_rounded(16.0)
        .fill(PAL.surface)
        .border(1.0, PAL.border_strong)
        .shadow(24.0, 64.0, rune::Color::BLACK.alpha(0.6))
        .child(
            row()
                .w_full()
                .px(24.0)
                .pt(16.0)
                .pb(12.0)
                .items_center()
                .child(t("Recent messages", theme::TITLE, PAL.text))
                .child(spacer())
                .child(kit::ghost_btn("clear-messages", None, "Clear", |s, _| s.messages.clear()).help("Forget the past messages"))
                .child(kit::icon_btn("close-messages", &icons::CLOSE, "Close (Esc)", PAL.text_2, |s, _| s.sheet = Sheet::None)),
        )
        .child(kit::divider())
        .child(col().key("messages-scroll").scroll(ScrollSpec { stick_bottom: false }).w_full().h(height).child(list))
}

#[cfg(test)]
mod tests {
    use super::ago;

    #[test]
    fn ago_is_short_and_plain() {
        assert_eq!(ago(2), "just now");
        assert_eq!(ago(40), "40 s ago");
        assert_eq!(ago(180), "3 min ago");
        assert_eq!(ago(7300), "2 h ago");
    }
}
