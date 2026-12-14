//! The Settings sheet: where clips go, the default target, the preview's decoder, the tools,
//! browser cookies for yt-dlp (opt-in), and About with the log's place.

use std::path::PathBuf;

use hasami_core::cache::Store;
use hasami_core::probe::size_label;
use hasami_core::settings::{OnExists, OnStart, Settings};
use hasami_core::ytdlp::Quality;
use rune::{Color, Cursor, El, Icon, ScrollSpec, TextEdit, Tx, col, el, icon, row, spacer, text};

use crate::icons;
use crate::kit::{self, t};
use crate::state::{Sheet, State, ToastKind, ToolPaths};
use crate::theme::{self, PAL};

/// The sheet's text fields.
pub struct Fields {
    pub ffmpeg: TextEdit,
    pub ytdlp: TextEdit,
    /// The Clip length, in this sheet and (the second) in the timeline's toolbar.
    pub clip_len: TextEdit,
    pub clip_len_bar: TextEdit,
    /// "Scene clips (G)": the max and the min.
    pub scene_max: TextEdit,
    pub scene_min: TextEdit,
    /// Bytes in the cache, once counted (on a thread, each time the sheet opens).
    pub cache_bytes: Option<u64>,
}

impl Default for Fields {
    fn default() -> Self {
        Fields { ffmpeg: TextEdit::new(""), ytdlp: TextEdit::new(""), clip_len: TextEdit::new(""), clip_len_bar: TextEdit::new(""), scene_max: TextEdit::new(""), scene_min: TextEdit::new(""), cache_bytes: None }
    }
}

/// The browsers yt-dlp can read cookies from (`--cookies-from-browser`), by its names.
const BROWSERS: [(&str, &str); 6] = [("Off", ""), ("Firefox", "firefox"), ("Chrome", "chrome"), ("Chromium", "chromium"), ("Brave", "brave"), ("Edge", "edge")];

const ON_START: [OnStart; 3] = [OnStart::Ask, OnStart::Resume, OnStart::Fresh];

const EXISTS: [OnExists; 3] = [OnExists::Number, OnExists::Overwrite, OnExists::Ask];

pub fn open(s: &mut State) {
    let show = |p: &Option<PathBuf>| p.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
    s.set.ffmpeg.replace_text(show(&s.x.settings.ffmpeg_path));
    s.set.ytdlp.replace_text(show(&s.x.settings.ytdlp_path));
    s.show_clip_length();
    show_scene_limits(s);
    s.sheet = Sheet::Settings;
    count_cache(s);
}

/// The cache limits offered, in megabytes (any other can be typed into `config.toml`).
const CACHE_LIMITS: [(&str, u64); 3] = [("500 MB", 500), ("1 GB", 1000), ("5 GB", 5000)];

/// Counts the cache off the UI thread. Headless runs show a made-up size and count nothing.
fn count_cache(s: &mut State) {
    if rune::is_headless() {
        s.set.cache_bytes = Some(412_000_000);
        return;
    }
    let Some(handle) = s.handle.clone() else { return };
    std::thread::spawn(move || {
        let n = Store::user().size();
        handle.update_if(move |s: &mut State, tx| {
            tx.instant();
            let changed = s.set.cache_bytes != Some(n);
            s.set.cache_bytes = Some(n);
            changed && s.sheet == Sheet::Settings
        });
    });
}

fn clear_cache(s: &mut State) {
    if rune::is_headless() || cfg!(test) {
        s.set.cache_bytes = Some(0);
        return;
    }
    let Some(handle) = s.handle.clone() else { return };
    std::thread::spawn(move || {
        let freed = Store::user().clear();
        hasami_core::log::info(format!("cache cleared ({})", size_label(freed)));
        handle.update(move |s: &mut State, tx| {
            tx.instant();
            s.set.cache_bytes = Some(0);
            s.toast(ToastKind::Ok, "Cache cleared", format!("{} freed. Videos are read again when you next open them.", size_label(freed)));
        });
    });
}

/// Writes "Scene clips (G)" max and min into their fields.
fn show_scene_limits(s: &mut State) {
    let (max, min) = (s.x.settings.scene_max(), s.x.settings.scene_min());
    s.set.scene_max.replace_text(kit::secs_plain(max));
    s.set.scene_min.replace_text(kit::secs_plain(min));
}

/// Enter in the Scene clip max (`max`) or min field: `60`, `1:30`, `12.5 s`; anything else puts
/// the value back.
fn submit_scene_limit(s: &mut State, max: bool) {
    let text = if max { s.set.scene_max.text.clone() } else { s.set.scene_min.text.clone() };
    match hasami_core::project::parse_time(&text, 0.0).filter(|v| *v >= 0.1) {
        Some(v) if max => s.x.settings.scene_clip_max = v,
        Some(v) => s.x.settings.scene_clip_min = v,
        None => {
            s.toast(ToastKind::Info, "Scene clips", "Type seconds, like 60 or 1:30.");
        }
    }
    // A min above the max follows it down.
    s.x.settings.scene_clip_min = s.x.settings.scene_min();
    s.x.settings.scene_clip_max = s.x.settings.scene_max();
    save(s);
    show_scene_limits(s);
}

/// A small seconds field.
fn secs_box(key: &'static str, label: &'static str, field: &TextEdit, placeholder: &'static str, get: fn(&mut State) -> &mut TextEdit, submit: fn(&mut State, &mut Tx)) -> El {
    row()
        .key(format!("{key}-box"))
        .role("textbox")
        .label(label)
        .w(64.0)
        .h(32.0)
        .px(10.0)
        .items_center()
        .radius(8.0)
        .fill(PAL.field)
        .border(1.0, if field.focused { PAL.focus.alpha(0.8) } else { PAL.border })
        .cursor(Cursor::Text)
        .child(kit::input(key, field, placeholder, theme::BODY, get, submit))
}

/// Saves the settings and applies what can change while running.
fn save(s: &mut State) {
    s.save_settings();
    s.tools = ToolPaths::find(&s.x.settings);
}

/// Enter in a tool path field: empty = the one on `PATH`; a path must exist.
fn submit_tool(s: &mut State, which: Tool) {
    let text = match which {
        Tool::Ffmpeg => s.set.ffmpeg.text.trim().to_string(),
        Tool::Ytdlp => s.set.ytdlp.text.trim().to_string(),
    };
    let name = match which {
        Tool::Ffmpeg => "ffmpeg",
        Tool::Ytdlp => "yt-dlp",
    };
    let value = if text.is_empty() {
        None
    } else {
        let p = PathBuf::from(&text);
        let exe = if p.is_dir() { p.join(name) } else { p.clone() };
        if !p.is_absolute() || !exe.is_file() {
            s.error_toast(format!("No {name} there"), format!("{text} is not a file (or a folder holding {name}). Leave the field empty to use the one on PATH."));
            return;
        }
        Some(p)
    };
    match which {
        Tool::Ffmpeg => s.x.settings.ffmpeg_path = value,
        Tool::Ytdlp => s.x.settings.ytdlp_path = value,
    }
    save(s);
    let found = match which {
        Tool::Ffmpeg => s.tools.ffmpeg.clone(),
        Tool::Ytdlp => s.tools.ytdlp.clone(),
    };
    match found {
        Some(p) => s.toast(ToastKind::Ok, format!("Using {name}"), kit::home_short(&p)),
        None => s.toast(ToastKind::Info, format!("{name} is not installed"), "Nothing on PATH either."),
    };
}

#[derive(Clone, Copy)]
enum Tool {
    Ffmpeg,
    Ytdlp,
}

fn set_hwdec(s: &mut State) {
    s.x.settings.hwdec = !s.x.settings.hwdec;
    save(s);
    // Takes effect now: mpv picks the decoder when a file opens, so reopen the current one.
    if let Some(p) = &s.player {
        p.set_prop("hwdec", if s.x.settings.hwdec { "auto-copy" } else { "no" });
    }
    s.reload_current();
}

fn section(ic: &'static Icon, title: &str, body: El) -> El {
    col()
        .w_full()
        .gap(10.0)
        .child(row().gap(8.0).items_center().child(icon(ic, 15.0).color(PAL.accent_hi)).child(t(title, theme::SECTION, PAL.text)))
        .child(col().w_full().padding(14.0).gap(12.0).radius(12.0).fill(PAL.raised).border(1.0, PAL.border).child(body))
}

/// A setting: its name and one line about it on the left, the control on the right.
fn line(name: &str, about: &str, control: El) -> El {
    let mut left = col().grow(1.0).min_w(0.0).gap(3.0).child(t(name, theme::ROW, PAL.text));
    if !about.is_empty() {
        left = left.child(text(about.to_string()).font(theme::CAPTION).color(PAL.text_3).wrap());
    }
    row().w_full().gap(16.0).items_center().child(left).child(control)
}

/// About → Support Hasami: the heart, a line about it and the Ko-fi button.
fn support_line() -> El {
    let left = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(3.0)
        .child(row().gap(8.0).items_center().child(icon(&icons::HEART, 15.0).color(PAL.accent_hi)).child(t("Support Hasami", theme::ROW, PAL.text)))
        .child(text("Hasami is free and built in my spare time. If you enjoy it, you can support it on Ko-fi.".to_string()).font(theme::CAPTION).color(PAL.text_3).wrap());
    row().w_full().gap(16.0).items_center().child(left).child(kit::ghost_btn("set-support", Some(&icons::EXTERNAL), "Support on Ko-fi", |s, _| crate::export::open_url(s, crate::SUPPORT_URL)))
}

fn status(ok: bool, label: String) -> El {
    row()
        .gap(6.0)
        .items_center()
        .min_w(0.0)
        .shrink()
        .child(kit::dot(7.0, if ok { PAL.ok } else { PAL.warn }))
        .child(t(label, theme::TIME_SMALL, if ok { PAL.text_2 } else { PAL.warn }).truncate().shrink().min_w(0.0))
}

fn tool_line(name: &str, about: &str, found: &Option<PathBuf>, missing: &str, field: Option<El>) -> El {
    let state = match found {
        Some(p) => status(true, kit::home_short(p)),
        None => status(false, missing.to_string()),
    };
    let mut c = col().w_full().gap(8.0).child(row().w_full().gap(12.0).items_center().child(t(name, theme::ROW, PAL.text).w(70.0)).child(t(about, theme::CAPTION, PAL.text_3)).child(spacer()).child(state));
    if let Some(f) = field {
        c = c.child(f);
    }
    c
}

fn path_field(key: &'static str, edit: &TextEdit, placeholder: &str, bind: fn(&mut State) -> &mut TextEdit, submit: fn(&mut State, &mut Tx)) -> El {
    kit::field_box(key, Some(&icons::TERMINAL), kit::input(key, edit, placeholder, theme::BODY, bind, submit), edit.focused).w_full()
}

fn target_chips(s: &State) -> El {
    let chosen = s.x.settings.default_target.clone().unwrap_or_else(|| "discord-free".into());
    crate::ui::targets::picker(s, "dt", &chosen, crate::ui::targets::Density::Compact, |s, id| {
        s.x.settings.default_target = Some(id.to_string());
        save(s);
        // An untouched project follows the new default at once.
        if s.doc.clips.is_empty() {
            s.x.pick_target(id);
            s.doc.target = id.to_string();
        }
    })
}

pub fn sheet(s: &State) -> El {
    let set = &s.x.settings;
    let general = section(
        &icons::GEAR,
        "General",
        col()
            .w_full()
            .gap(14.0)
            .child(line(
                "Output folder",
                "Finished clips go here; downloads go in its Downloads folder.",
                row()
                    .gap(6.0)
                    .items_center()
                    .child(
                        kit::field("set-folder", Some(&icons::FOLDER), &crate::export::out_dir_label(s), false)
                            .max_w(300.0)
                            .role("button")
                            .label("Output folder")
                            .help("Choose where finished clips go")
                            .cursor(Cursor::Pointer)
                            .on_press_tx(|_: &mut State, tx: &mut Tx| crate::export::pick_folder(tx)),
                    )
                    .child(kit::icon_btn("set-open-out", &icons::EXTERNAL, "Open the output folder", PAL.text_2, |s, _| crate::export::open_out_dir(s))),
            ))
            .child(kit::divider())
            .child(line(
                "Panorama folder",
                "Make panorama saves its pictures here first.",
                kit::field("set-pano-folder", Some(&icons::FOLDER), &crate::kit::home_short(&set.pano_dir()), false)
                    .max_w(300.0)
                    .role("button")
                    .label("Panorama folder")
                    .help("Choose where panoramas go")
                    .cursor(Cursor::Pointer)
                    .on_press_tx(|_: &mut State, tx: &mut Tx| crate::panorama::pick_folder(tx)),
            ))
            .child(kit::divider())
            .child(col().w_full().gap(8.0).child(t("Default target", theme::ROW, PAL.text)).child(t("New projects start with it.", theme::CAPTION, PAL.text_3)).child(target_chips(s)))
            .child(kit::divider())
            .child(line(
                "On start",
                "What happens to your last session: ask on the first screen, always bring it back, or start empty (it stays in Recent).",
                kit::segmented_with("set-on-start", &["Ask", "Always resume", "New session"], ON_START.iter().position(|o| *o == set.on_start), |s, i, _| {
                    s.x.settings.on_start = ON_START[i];
                    save(s);
                }),
            ))
            .child(kit::divider())
            .child(line(
                "File names",
                if set.name_by_time { "Separate clips are named after where they start: Sunset-22m04s. A clip's own name always wins." } else { "Separate clips are numbered in export order: Sunset-01, Sunset-02. A clip's own name always wins." },
                kit::segmented_with("set-names", &["Order number", "Start time"], Some(usize::from(set.name_by_time)), |s, i, _| {
                    s.x.settings.name_by_time = i == 1;
                    save(s);
                }),
            ))
            .child(kit::divider())
            .child(line(
                "If the file exists",
                "What an export does when a file with its name is already in the folder. A video of the project is never overwritten.",
                kit::segmented_with("set-exists", &["Add a number", "Overwrite", "Ask"], EXISTS.iter().position(|e| *e == set.on_exists), |s, i, _| {
                    s.x.settings.on_exists = EXISTS[i];
                    save(s);
                }),
            ))
            .child(kit::divider())
            .child(line(
                "Clip length",
                "How long a new clip is (B, the Clip button), centred on the playhead; Clips from scenes are at most this long.",
                row().gap(6.0).items_center().child(
                    row()
                        .key("set-clip-len-box")
                        .role("textbox")
                        .label("Clip length in seconds")
                        .w(64.0)
                        .h(32.0)
                        .px(10.0)
                        .items_center()
                        .radius(8.0)
                        .fill(PAL.field)
                        .border(1.0, if s.set.clip_len.focused { PAL.focus.alpha(0.8) } else { PAL.border })
                        .cursor(Cursor::Text)
                        .child(kit::input("set-clip-len", &s.set.clip_len, "30", theme::BODY, |s| &mut s.set.clip_len, |s, _| {
                            let text = s.set.clip_len.text.clone();
                            s.submit_clip_length(&text);
                        })),
                ).child(t("s", theme::BODY, PAL.text_3)),
            ))
            .child(line(
                "Scene clips (G)",
                "A scene up to the max is taken whole, cut to cut. A longer one is cut at a pause or a camera move around the playhead, between the min and the max. Shift+G takes the whole scene.",
                row()
                    .gap(6.0)
                    .items_center()
                    .child(t("max", theme::CAPTION, PAL.text_3))
                    .child(secs_box("set-scene-max", "Longest scene clip in seconds", &s.set.scene_max, "60", |s| &mut s.set.scene_max, |s, _| submit_scene_limit(s, true)))
                    .child(t("min", theme::CAPTION, PAL.text_3).ml(6.0))
                    .child(secs_box("set-scene-min", "Scene clip min in seconds", &s.set.scene_min, "10", |s| &mut s.set.scene_min, |s, _| submit_scene_limit(s, false)))
                    .child(t("s", theme::BODY, PAL.text_3)),
            ))
            .child(kit::divider())
            .child(line("Folders: sub-folders too", "Adding a folder to the Library also takes the videos in its sub-folders.", kit::switch_on("set-rec", "Sub-folders too", s.batch.recursive, |s, _| crate::batch::toggle_recursive(s))))
            .child(kit::divider())
            .child(line("Copy when done", "Put the finished file on the clipboard, ready to paste into a chat.", kit::switch_on("set-copy", "Copy when done", set.copy_when_done, |s, _| {
                s.x.settings.copy_when_done = !s.x.settings.copy_when_done;
                save(s);
            })))
            .child(line("Open the folder after export", "Show the finished files in the file manager when an export or a batch is done.", kit::switch_on("set-open-after", "Open the folder after export", set.open_after_export, |s, _| {
                s.x.settings.open_after_export = !s.x.settings.open_after_export;
                save(s);
            })))
            .child(line("Reduce motion", "No slides or fades when sheets and messages come and go.", kit::switch_on("set-motion", "Reduce motion", set.reduce_motion, |s, _| {
                s.x.settings.reduce_motion = !s.x.settings.reduce_motion;
                save(s);
            })))
            .child(line("Tips", &crate::tips::summary(s), kit::ghost_btn("set-tips", None, "Show tips again", |s, _| crate::tips::show_again(s)))),
    );
    let (limits_ok, limits_text) = match &s.x.limits {
        crate::export::LimitsState::Live(day) => (true, format!("from 4chan's board list, read {day}")),
        crate::export::LimitsState::Builtin => (true, "built in (read 2026-12-04)".to_string()),
        crate::export::LimitsState::Checking => (true, "checking…".to_string()),
        crate::export::LimitsState::Failed(why) => (false, format!("not fetched: {why}")),
    };
    let targets = section(
        &icons::TARGET,
        "Targets",
        line(
            "4chan limits",
            "Each board has its own size, length and sound rule. Hasami reads them from a.4cdn.org/boards.json once a day and keeps the last answer for when there is no network.",
            row().gap(10.0).items_center().child(status(limits_ok, limits_text)).child(kit::ghost_btn("set-limits", Some(&icons::LOOP), "Check now", |s, _| crate::export::refresh_limits(s, true))),
        ),
    );
    let preview = section(
        &icons::CHIP,
        "Preview",
        col()
            .w_full()
            .gap(12.0)
            .child(line(
                "Hardware decoding",
                "Decode on the GPU. Off is the default: software decoding seeks to exact frames faster. Try it on if 4K playback stutters.",
                kit::switch_on("set-hwdec", "Hardware decoding", set.hwdec, |s, _| set_hwdec(s)),
            ))
            .child(line(
                "Find black bars on open",
                "Look for letterbox or pillarbox bars when a video opens; new clips of it start without them. Frame → Remove black bars works either way.",
                kit::switch_on("set-bars", "Find black bars on open", set.bars_on_open, |s, _| {
                    s.x.settings.bars_on_open = !s.x.settings.bars_on_open;
                    save(s);
                    if s.x.settings.bars_on_open
                        && let Some(id) = s.cur
                    {
                        crate::analysis::bars_on_open(s, id);
                    }
                }),
            )),
    );
    let li = CACHE_LIMITS.iter().position(|(_, mb)| *mb == set.cache_limit_mb);
    let used = s.set.cache_bytes.map_or("counting…".to_string(), |n| format!("{} used", size_label(n)));
    let cache = section(
        &icons::FOLDER,
        "Cache",
        col()
            .w_full()
            .gap(12.0)
            .child(line(
                "Thumbnails, waveforms, scene cuts and subtitles",
                &format!("Kept so a video you open again shows at once, without reading it. {} · {used}.", kit::home_short(&hasami_core::paths::cache_dir())),
                kit::ghost_btn("set-cache-clear", Some(&icons::TRASH), "Clear cache", |s, _| clear_cache(s)),
            ))
            .child(line(
                "Size limit",
                "Past it, what was used longest ago goes first.",
                kit::segmented_with("set-cache-limit", &CACHE_LIMITS.map(|c| c.0), li, |s, i, _| {
                    s.x.settings.cache_limit_mb = CACHE_LIMITS[i].1;
                    save(s);
                    if !rune::is_headless() && !cfg!(test) {
                        std::thread::spawn(|| Store::user().trim());
                    }
                    count_cache(s);
                }),
            )),
    );
    let libmpv: Option<PathBuf> = if s.no_libmpv.is_none() { Some(PathBuf::from("libmpv")) } else { None };
    let tools = section(
        &icons::TERMINAL,
        "Tools",
        col()
            .w_full()
            .gap(14.0)
            .child(tool_line(
                "ffmpeg",
                "reads and exports videos",
                &s.tools.ffmpeg,
                "not installed",
                Some(path_field("set-ffmpeg", &s.set.ffmpeg, "Another ffmpeg: a path, then Enter (empty = the one on PATH)", |s| &mut s.set.ffmpeg, |s, _| submit_tool(s, Tool::Ffmpeg))),
            ))
            .child(kit::divider())
            .child(tool_line(
                "yt-dlp",
                "downloads links",
                &s.tools.ytdlp,
                "not installed (optional)",
                Some(path_field("set-ytdlp", &s.set.ytdlp, "Another yt-dlp: a path, then Enter (empty = the one on PATH)", |s| &mut s.set.ytdlp, |s, _| submit_tool(s, Tool::Ytdlp))),
            ))
            .child(kit::divider())
            .child({
                use hasami_core::targets::Encoder;
                let all = Encoder::ALL.into_iter().filter(|e| !e.always_there());
                let (label, ok) = match &s.x.caps {
                    None => ("being checked…".to_string(), true),
                    Some(c) => {
                        let miss: Vec<&str> = all.clone().filter(|e| !c.has(*e)).map(|e| e.label()).collect();
                        let have: Vec<&str> = all.filter(|e| c.has(*e)).map(|e| e.label()).collect();
                        if miss.is_empty() { (have.join(" · "), true) } else { (format!("{} · missing: {}", have.join(" · "), miss.join(", ")), false) }
                    }
                };
                col().w_full().gap(6.0).child(row().w_full().gap(12.0).items_center().child(t("Encoders", theme::ROW, PAL.text).w(70.0)).child(t("what this ffmpeg can write (the graphics card's are tried)", theme::CAPTION, PAL.text_3))).child(status(ok, label))
            })
            .child(kit::divider())
            .child(tool_line("gifski", "best quality GIFs", &s.tools.gifski, "not installed (optional): GIFs use ffmpeg's palette", None))
            .child(tool_line("libmpv", "the preview", &libmpv, "missing: install mpv", None)),
    );
    let browser = set.cookies_from_browser.clone().unwrap_or_default();
    let bi = BROWSERS.iter().position(|(_, v)| *v == browser);
    let downloads = section(
        &icons::COOKIE,
        "Downloads",
        col()
            .w_full()
            .gap(10.0)
            .child(t("Cookies from a browser", theme::ROW, PAL.text))
            .child(
                text("Off by default. When you pick a browser, yt-dlp reads its cookies so it can download videos that need your login (age-restricted or members-only). A link that asks for a login can also use them just for itself, from its card. Hasami never reads or stores them itself.")
                    .font(theme::CAPTION)
                    .color(PAL.text_3)
                    .wrap(),
            )
            .child(kit::segmented_with("set-cookies", &BROWSERS.map(|b| b.0), bi, |s, i, _| {
                s.x.settings.cookies_from_browser = (i > 0).then(|| BROWSERS[i].1.to_string());
                save(s);
            }))
            .child(if bi.is_none() { t(format!("Set in config.toml: {browser}"), theme::CAPTION, PAL.warn) } else { el() })
            .child(kit::divider())
            .child(t("Quality", theme::ROW, PAL.text))
            .child(text("What new download cards start with; each card can choose its own. The number caps the picture's shorter side, so a tall 1080×1920 video counts as 1080p.").font(theme::CAPTION).color(PAL.text_3).wrap())
            .child(kit::segmented_with("set-quality", &Quality::ALL.map(Quality::label), Quality::ALL.iter().position(|q| *q == set.download_quality), |s, i, _| {
                s.x.settings.download_quality = Quality::ALL[i];
                save(s);
            })),
    );
    let log = hasami_core::log::path();
    let about = section(
        &icons::INFO,
        "About",
        col()
            .w_full()
            .gap(12.0)
            .child(
                row().w_full().gap(14.0).items_center().child(kit::app_icon(s, 56.0)).child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(3.0)
                        .child(t(format!("Hasami {}", hasami_core::version_line()), theme::SECTION, PAL.text))
                        .child(t("Clips, WebMs and GIFs from any video. GPL-3.0-or-later.", theme::BODY, PAL.text_2))
                        .child(text("Follows the ideas of WebmGenerator by dfaker (no WebmGenerator code is used). Built on FFmpeg, mpv, yt-dlp, gifski and Rune.".to_string()).font(theme::CAPTION).color(PAL.text_3).wrap()),
                ),
            )
            .child(kit::divider())
            .child(line(
                "Check for updates",
                &format!("Once a day Hasami reads a small file from its GitHub releases to see whether a newer version is out. Nothing else is sent, and nothing is downloaded. {}", crate::update::last_checked(s)),
                row()
                    .gap(10.0)
                    .items_center()
                    .child(kit::ghost_btn("set-update-now", None, if s.upd.checking { "Checking…" } else { "Check now" }, |s, _| crate::update::check_now(s)))
                    .child(kit::switch_on("set-updates", "Check for updates", set.check_updates, |s, _| {
                        let on = !s.x.settings.check_updates;
                        crate::update::set_enabled(s, on);
                    })),
            ))
            .child(kit::divider())
            .child(line(
                "Credits and licences",
                "The licences of FFmpeg, mpv, yt-dlp, gifski, Rune, its fonts and the Rust libraries Hasami is built with.",
                kit::ghost_btn("set-notices", Some(&icons::EXTERNAL), "Show", |s, _| crate::update::show_notices(s)),
            ))
            .child(kit::divider())
            .child(line(
                "Log",
                &format!("{} · send this file with a problem report. HASAMI_LOG=debug adds detail.", kit::home_short(&log)),
                row()
                    .gap(6.0)
                    .child(kit::ghost_btn("set-log", Some(&icons::FOLDER), "Show", |s, _| crate::export::reveal(s, &hasami_core::log::path())))
                    .child(kit::ghost_btn("set-log-copy", Some(&icons::COPY), "Copy path", |s, tx| {
                        if !rune::is_headless() {
                            tx.copy(hasami_core::log::path().display().to_string());
                        }
                        s.toast(ToastKind::Ok, "Path copied", "");
                    })),
            ))
            .child(line("Settings file", &kit::home_short(&Settings::path()), kit::ghost_btn("set-conf", Some(&icons::FOLDER), "Show", |s, _| crate::export::reveal(s, &Settings::path()))))
            .child(kit::divider())
            .child(support_line()),
    );
    let header = row()
        .w_full()
        .px(24.0)
        .pt(16.0)
        .pb(14.0)
        .items_center()
        .child(col().gap(3.0).child(t("Settings", theme::TITLE, PAL.text)).child(t("Saved as you change them.", theme::BODY, PAL.text_3)))
        .child(spacer())
        .child(kit::icon_btn("close-settings", &icons::CLOSE, "Close (Esc)", PAL.text_2, |s, _| s.sheet = Sheet::None));
    col()
        .key("settings")
        .w_full()
        .max_w(760.0)
        .h_full()
        .max_h(820.0)
        .radius(16.0)
        .clip_rounded(16.0)
        .fill(PAL.surface)
        .border(1.0, PAL.border_strong)
        .shadow(24.0, 64.0, Color::BLACK.alpha(0.6))
        .child(header)
        .child(kit::divider())
        .child(col().w_full().grow(1.0).min_h(0.0).child(
            col().key("settings-scroll").scroll(ScrollSpec { stick_bottom: false }).grow(1.0).child(col().w_full().px(24.0).py(18.0).gap(22.0).child(general).child(targets).child(preview).child(downloads).child(cache).child(tools).child(about)),
        ))
}
