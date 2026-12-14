//! Line icons on a 24 grid, 1.6 stroke (docs/UI.md §1), plus the solid transport glyphs.

use rune::Icon;

pub static PLAY: Icon = Icon { name: "hsm-play", view: 24.0, body: r#"<path d="M8 5.2v13.6a.8.8 0 0 0 1.2.7l11-6.8a.8.8 0 0 0 0-1.4l-11-6.8A.8.8 0 0 0 8 5.2z" fill="currentColor"/>"# };
pub static PAUSE: Icon = Icon { name: "hsm-pause", view: 24.0, body: r#"<rect x="6.5" y="5" width="4" height="14" rx="1.2" fill="currentColor"/><rect x="13.5" y="5" width="4" height="14" rx="1.2" fill="currentColor"/>"# };
pub static FRAME_BACK: Icon = Icon { name: "hsm-frame-back", view: 24.0, body: r#"<path d="M17 6.5v11l-8.2-5.5z" fill="currentColor"/><rect x="6" y="6.5" width="2.2" height="11" rx="1" fill="currentColor"/>"# };
pub static FRAME_FWD: Icon = Icon { name: "hsm-frame-fwd", view: 24.0, body: r#"<path d="M7 6.5v11l8.2-5.5z" fill="currentColor"/><rect x="15.8" y="6.5" width="2.2" height="11" rx="1" fill="currentColor"/>"# };
/// The mark: two blades crossing (scissors seen as claws).
pub static CLAW: Icon = Icon {
    name: "hsm-claw",
    view: 24.0,
    body: r#"<circle cx="6.5" cy="17.5" r="3" fill="none" stroke="currentColor" stroke-width="1.8"/><circle cx="17.5" cy="17.5" r="3" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M8.6 15.4 18.5 3.5M15.4 15.4 5.5 3.5" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
};
pub static FILM: Icon = Icon {
    name: "hsm-film",
    view: 24.0,
    body: r#"<rect x="3.5" y="5" width="17" height="14" rx="2.5" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M7.5 5v14M16.5 5v14M3.5 9.5h4M3.5 14.5h4M16.5 9.5h4M16.5 14.5h4" fill="none" stroke="currentColor" stroke-width="1.6"/>"#,
};
pub static ALERT: Icon = Icon {
    name: "hsm-alert",
    view: 24.0,
    body: r#"<circle cx="12" cy="12" r="8.5" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M12 7.5v5.5" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/><circle cx="12" cy="16.3" r="1.1" fill="currentColor"/>"#,
};

/// A line icon: every element gets the 1.6 stroke (Rune's icon subset has no `<g>` inheritance).
macro_rules! line_icon {
    ($id:ident, $name:literal, $body:literal) => {
        pub static $id: std::sync::LazyLock<Icon> = std::sync::LazyLock::new(|| Icon {
            name: $name,
            view: 24.0,
            body: stroked($body),
        });
    };
}

fn stroked(body: &str) -> &'static str {
    let s = body.replace(
        "/>",
        r#" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
    );
    Box::leak(s.into_boxed_str())
}

line_icon!(PLUS, "hsm-plus", r#"<path d="M12 5v14M5 12h14"/>"#);
line_icon!(LINK, "hsm-link", r#"<path d="M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1"/><path d="M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1"/>"#);
line_icon!(SEARCH, "hsm-search", r#"<circle cx="11" cy="11" r="6.5"/><path d="m16 16 4 4"/>"#);
// A cog (settings): a ring with eight teeth. Sliders read as "filters" in a video app.
line_icon!(GEAR, "hsm-settings", r#"<circle cx="12" cy="12" r="6.5"/><circle cx="12" cy="12" r="2.5"/><path d="M12 2.5v3M12 18.5v3M2.5 12h3M18.5 12h3M5.3 5.3l2.1 2.1M16.6 16.6l2.1 2.1M5.3 18.7l2.1-2.1M16.6 7.4l2.1-2.1"/>"#);
// A question mark in a circle: the keyboard shortcuts sheet (its key is ?).
line_icon!(HELP, "hsm-help", r#"<circle cx="12" cy="12" r="8.5"/><path d="M9.6 9.6a2.5 2.5 0 1 1 3.4 2.3c-.6.3-1 .8-1 1.5v.4"/><path d="M12 16.8h.01"/>"#);
// The queue ring at 63%.
line_icon!(RING, "hsm-ring", r#"<circle cx="12" cy="12" r="8" stroke-width="2.6" stroke-opacity=".28"/><path d="M12 4A8 8 0 1 1 6.17 17.48" stroke-width="2.6"/>"#);
line_icon!(MAGNET, "hsm-magnet", r#"<path d="M6 4v8a6 6 0 0 0 12 0V4"/><path d="M6 8h4M14 8h4M10 4v8a2 2 0 0 0 4 0V4"/>"#);
line_icon!(LOOP, "hsm-loop", r#"<path d="M17 3.5 20 6.5l-3 3"/><path d="M4 11.5v-1a4 4 0 0 1 4-4h12"/><path d="M7 20.5 4 17.5l3-3"/><path d="M20 12.5v1a4 4 0 0 1-4 4H4"/>"#);
// A music note: soundtracks.
line_icon!(MUSIC, "hsm-music", r#"<path d="M9 18V5.5l10-2V16"/><circle cx="6.5" cy="18" r="2.5"/><circle cx="16.5" cy="16" r="2.5"/>"#);
line_icon!(WAVE, "hsm-wave", r#"<path d="M4 10v4M8 7v10M12 4v16M16 8v8M20 11v2"/>"#);
line_icon!(TARGET, "hsm-target", r#"<circle cx="12" cy="12" r="8"/><circle cx="12" cy="12" r="4"/><circle cx="12" cy="12" r=".8" fill="currentColor"/>"#);
line_icon!(CHEVRON_DOWN, "hsm-chev-down", r#"<path d="m6.5 9.5 5.5 5.5 5.5-5.5"/>"#);
line_icon!(CHEVRON_RIGHT, "hsm-chev-right", r#"<path d="m9.5 6.5 5.5 5.5-5.5 5.5"/>"#);
line_icon!(CHECK, "hsm-check", r#"<path d="m5 12.5 4.5 4.5L19 7.5"/>"#);
line_icon!(DOWNLOAD, "hsm-download", r#"<path d="M12 4v11M7.5 10.5 12 15l4.5-4.5M5 19.5h14"/>"#);
line_icon!(VOLUME, "hsm-volume", r#"<path d="M4.5 9.5h3l4.5-4v13l-4.5-4h-3z"/><path d="M15.5 9a4 4 0 0 1 0 6M18 6.5a7.5 7.5 0 0 1 0 11"/>"#);
line_icon!(BLADE, "hsm-blade", r#"<path d="M12 3.5v17"/><path d="M8 7.5 12 3.5l4 4"/><circle cx="12" cy="12" r="1.2" fill="currentColor"/>"#);
line_icon!(MORE, "hsm-more", r#"<circle cx="6" cy="12" r=".9" fill="currentColor"/><circle cx="12" cy="12" r=".9" fill="currentColor"/><circle cx="18" cy="12" r=".9" fill="currentColor"/>"#);
line_icon!(FOLDER, "hsm-folder", r#"<path d="M3.5 7.5a2 2 0 0 1 2-2h4l2 2.2h7a2 2 0 0 1 2 2v7.8a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2z"/>"#);
line_icon!(SPARKLE, "hsm-sparkle", r#"<path d="M12 4c.6 3.9 2.1 5.4 6 6-3.9.6-5.4 2.1-6 6-.6-3.9-2.1-5.4-6-6 3.9-.6 5.4-2.1 6-6z"/><path d="M18.5 15.5c.2 1.4.8 2 2.2 2.2-1.4.2-2 .8-2.2 2.2-.2-1.4-.8-2-2.2-2.2 1.4-.2 2-.8 2.2-2.2z"/>"#);
line_icon!(LAYERS, "hsm-layers", r#"<path d="m12 4 8.5 4.5L12 13 3.5 8.5z"/><path d="m3.5 12.5 8.5 4.5 8.5-4.5"/><path d="m3.5 16.5 8.5 4.5 8.5-4.5"/>"#);
line_icon!(CLIPBOARD, "hsm-clipboard", r#"<rect x="5.5" y="5" width="13" height="15.5" rx="2"/><path d="M9 5V4a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v1"/>"#);
line_icon!(CLOSE, "hsm-close", r#"<path d="m6.5 6.5 11 11M17.5 6.5l-11 11"/>"#);
line_icon!(ZOOM_IN, "hsm-zoom-in", r#"<circle cx="11" cy="11" r="6.5"/><path d="m16 16 4 4M8.5 11h5M11 8.5v5"/>"#);
line_icon!(ZOOM_OUT, "hsm-zoom-out", r#"<circle cx="11" cy="11" r="6.5"/><path d="m16 16 4 4M8.5 11h5"/>"#);
line_icon!(POINTER, "hsm-pointer", r#"<path d="M6 4.5 18 12l-5.2 1.3L10.3 19z"/>"#);
line_icon!(FULLSCREEN, "hsm-fullscreen", r#"<path d="M4.5 9V5.5a1 1 0 0 1 1-1H9M15 4.5h3.5a1 1 0 0 1 1 1V9M19.5 15v3.5a1 1 0 0 1-1 1H15M9 19.5H5.5a1 1 0 0 1-1-1V15"/>"#);
line_icon!(BOLT, "hsm-bolt", r#"<path d="M13 3.5 5.5 13.5H12l-1 7 7.5-10H12z"/>"#);
line_icon!(HISTORY, "hsm-history", r#"<circle cx="12" cy="12" r="8"/><path d="M12 7.5V12l3 2"/>"#);
line_icon!(MARKER, "hsm-marker", r#"<path d="M12 4.5 17 12l-5 7.5L7 12z" fill="currentColor"/>"#);
line_icon!(TRASH, "hsm-trash", r#"<path d="M5 7h14M10 4.5h4M7 7l.8 11a2 2 0 0 0 2 1.8h4.4a2 2 0 0 0 2-1.8L17 7M10.5 11v5M13.5 11v5"/>"#);
line_icon!(COPY, "hsm-copy", r#"<rect x="8.5" y="8.5" width="11" height="11" rx="2"/><path d="M15.5 8.5v-2a2 2 0 0 0-2-2h-7a2 2 0 0 0-2 2v7a2 2 0 0 0 2 2h2"/>"#);
line_icon!(SAVE, "hsm-save", r#"<path d="M5.5 4.5h10l3 3v11a1 1 0 0 1-1 1h-12a1 1 0 0 1-1-1v-13a1 1 0 0 1 1-1z"/><path d="M8 4.5v4h6v-4M8 19.5v-6h8v6"/>"#);
line_icon!(UNDO, "hsm-undo", r#"<path d="M8.5 5.5 4.5 9.5l4 4"/><path d="M4.5 9.5h9a5 5 0 0 1 0 10h-3"/>"#);
line_icon!(MUTE, "hsm-mute", r#"<path d="M4.5 9.5h3l4.5-4v13l-4.5-4h-3z"/><path d="m16 9.5 4.5 5M20.5 9.5 16 14.5"/>"#);
line_icon!(ROTATE, "hsm-rotate", r#"<path d="M19.5 12a7.5 7.5 0 1 1-2.6-5.7"/><path d="M19.5 4.5v4h-4"/>"#);
line_icon!(ROTATE_LEFT, "hsm-rotate-left", r#"<path d="M4.5 12a7.5 7.5 0 1 0 2.6-5.7"/><path d="M4.5 4.5v4h4"/>"#);
line_icon!(FLIP_V, "hsm-flip-v", r#"<path d="M4 12h16"/><path d="M7.5 8.5 12 4.5l4.5 4zM7.5 15.5l4.5 4 4.5-4z"/>"#);
line_icon!(FLIP, "hsm-flip", r#"<path d="M12 4v16"/><path d="M8.5 7.5 4.5 12l4 4.5zM15.5 7.5l4 4.5-4 4.5z"/>"#);
line_icon!(EXTERNAL, "hsm-external", r#"<path d="M13.5 5h5.5v5.5M19 5l-8 8M10 6.5H6.5a1.5 1.5 0 0 0-1.5 1.5v9.5A1.5 1.5 0 0 0 6.5 19H16a1.5 1.5 0 0 0 1.5-1.5V14"/>"#);
line_icon!(PANORAMA, "hsm-panorama", r#"<rect x="6.5" y="2.5" width="11" height="19" rx="2"/><path d="m6.5 16 3.5-3.5 3 3 2-2 2.5 2.5"/><circle cx="14" cy="7.5" r="1.4"/>"#);
line_icon!(CROP, "hsm-crop", r#"<path d="M7 3.5v11.5a2 2 0 0 0 2 2h11.5"/><path d="M3.5 7h11.5a2 2 0 0 1 2 2v11.5"/>"#);
line_icon!(BARS, "hsm-bars", r#"<rect x="3.5" y="4.5" width="17" height="15" rx="2.5"/><path d="M3.5 8.5h17M3.5 15.5h17M9.5 12h5"/>"#);
line_icon!(BELL, "hsm-bell", r#"<path d="M6.5 16.5V11a5.5 5.5 0 0 1 11 0v5.5l1.5 1.5H5z"/><path d="M10.2 20.2a2 2 0 0 0 3.6 0"/>"#);
line_icon!(HEART, "hsm-heart", r#"<path d="M12 19.5s-7.5-4.4-7.5-10a4.1 4.1 0 0 1 7.5-2.3 4.1 4.1 0 0 1 7.500 2.3c0 5.6-7.500 10-7.500 10z"/>"#);
line_icon!(INFO, "hsm-info", r#"<circle cx="12" cy="12" r="8.5"/><path d="M12 11v5.5"/><circle cx="12" cy="7.8" r=".9" fill="currentColor"/>"#);
line_icon!(TERMINAL, "hsm-terminal", r#"<rect x="3.5" y="5" width="17" height="14" rx="2.5"/><path d="m7.5 10 3 2.5-3 2.5M12.5 15h4"/>"#);
line_icon!(COOKIE, "hsm-cookie", r#"<path d="M12 3.5a8.5 8.5 0 1 0 8.5 8.5 3.5 3.5 0 0 1-4-4 3.5 3.5 0 0 1-4.500-4.500z"/><path d="M9 10h.01M14 14.500h.01M9.500 15h.01"/>"#);
line_icon!(CHIP, "hsm-chip", r#"<rect x="6.5" y="6.5" width="11" height="11" rx="2"/><path d="M10 3.500v3M14 3.500v3M10 17.500v3M14 17.500v3M3.500 10h3M3.500 14h3M17.500 10h3M17.500 14h3"/>"#);
line_icon!(CHEVRON_UP, "hsm-chev-up", r#"<path d="m6.5 14.5 5.5-5.5 5.5 5.5"/>"#);
// Batch: three frames cascading.
line_icon!(STACK, "hsm-stack", r#"<rect x="8.5" y="3.5" width="12" height="9" rx="1.6"/><path d="M5.5 7.5v6.5a1.5 1.5 0 0 0 1.5 1.5h9.5"/><path d="M2.5 10.5v6.5a1.5 1.5 0 0 0 1.5 1.5h9.5"/>"#);
// A triangle with a bar: a warning (it worked, but look).
line_icon!(WARN, "hsm-warn", r#"<path d="M12 4.5 21 19.5H3z"/><path d="M12 10v4.2"/><circle cx="12" cy="16.9" r=".8" fill="currentColor"/>"#);
line_icon!(GRID, "hsm-grid", r#"<rect x="4" y="4" width="6.5" height="6.5" rx="1.5"/><rect x="13.5" y="4" width="6.5" height="6.5" rx="1.5"/><rect x="4" y="13.5" width="6.5" height="6.5" rx="1.5"/><rect x="13.5" y="13.5" width="6.5" height="6.5" rx="1.5"/>"#);
line_icon!(SIDEBAR, "hsm-sidebar", r#"<rect x="3.5" y="4.5" width="17" height="15" rx="2.5"/><path d="M9.5 4.5v15"/>"#);
line_icon!(CHEVRON_LEFT, "hsm-chevron-left", r#"<path d="M14.5 6.5 9 12l5.5 5.5"/>"#);
