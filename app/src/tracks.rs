//! Sound and subtitle tracks in the app: the source's choices (remembered per series), the
//! preview's `aid` / `sid` / external subtitle file, the export's burn, and the inspector's
//! Tracks section.

use std::sync::Mutex;

use hasami_core::project::Source;
use hasami_core::tracks::{self, GroupPref, Prefs, SubBurn, SubKind, SubPick, SubStyle, SubWhy};
use rune::{Cursor, El, Tx, col, el, row};

use crate::kit::{self, t};
use crate::state::{State, no_user_files};
use crate::theme::{self, PAL};

/// The prefs cache (`tracks.json`), read once. Headless runs without scratch folders don't
/// read or write the user's.
static CACHE: Mutex<Option<Prefs>> = Mutex::new(None);

fn with_cache<R>(f: impl FnOnce(&mut Prefs) -> R) -> R {
    let mut g = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let p = g.get_or_insert_with(|| if user_cache() { tracks::load_prefs(&tracks::prefs_path()) } else { Prefs::new() });
    f(p)
}

fn user_cache() -> bool {
    !cfg!(test) && (!no_user_files() || std::env::var_os("HASAMI_TEST_INSTANCE").is_some())
}

/// The series' remembered choices: the project's, else the cache's.
pub fn pref_for(s: &State, src: &Source) -> Option<GroupPref> {
    let key = tracks::group_key(&src.path);
    s.doc.track_prefs.get(&key).cloned().or_else(|| with_cache(|c| c.get(&key).cloned()))
}

/// (sound `a:N`, subtitles, why) for a source.
pub fn choices(s: &State, src: &Source) -> (u32, SubPick, SubWhy) {
    src.tracks(pref_for(s, src).as_ref())
}

/// The sound track and the burned subtitles of a clip from `src`.
pub fn for_export(s: &State, src: &Source) -> (u32, Option<SubBurn>) {
    let Some(i) = src.info.as_ref() else { return (0, None) };
    let (audio, pick, _) = choices(s, src);
    (audio, tracks::burn_for(&pick, &i.sub_tracks, &i.fonts, s.doc.sub_style))
}

/// Copies the current source's subtitle track out of the video in the background, so the
/// first export doesn't wait for it. Called when a source opens and when a track is picked.
pub fn prefetch(s: &State) {
    if rune::is_headless() || cfg!(test) {
        return;
    }
    let (Some(src), Some(ffmpeg)) = (s.cur_source(), &s.tools.ffmpeg) else { return };
    if let Some(burn) = for_export(s, src).1 {
        hasami_core::subcache::prefetch(ffmpeg, &src.path, &burn);
    }
}

/// The ask for a batch item of `src` (its choices as they stand).
pub fn ask_for(s: &State, src: &Source) -> tracks::TrackAsk {
    let (audio, pick, _) = choices(s, src);
    tracks::TrackAsk { audio: Some(audio), subs: tracks::SubAsk::Pick(pick), style: s.doc.sub_style, pref: pref_for(s, src) }
}

/// Stores a pick on the source (one undo step), remembers it for the series in the project and
/// the cache, and shows it in the preview.
fn pick(s: &mut State, id: u64, audio: Option<u32>, subs: Option<SubPick>) {
    let Some(src) = s.doc.source(id).cloned() else { return };
    let info = src.info.clone().unwrap_or_default();
    let key = tracks::group_key(&src.path);
    let mut pref = pref_for(s, &src).unwrap_or_default();
    tracks::remember(&mut pref, &info.audio_tracks, &info.sub_tracks, audio, subs.as_ref());
    let p2 = pref.clone();
    s.edit(|d| {
        if let Some(x) = d.source_mut(id) {
            if audio.is_some() {
                x.audio = audio;
            }
            if subs.is_some() {
                x.subs = subs.clone();
            }
        }
        d.track_prefs.insert(key.clone(), p2);
    });
    with_cache(|c| {
        c.insert(key, pref);
        if user_cache() {
            tracks::save_prefs(&tracks::prefs_path(), c);
        }
    });
    if s.cur == Some(id) {
        apply_player(s, true);
        prefetch(s);
    }
}

pub fn pick_audio(s: &mut State, id: u64, nth: u32) {
    pick(s, id, Some(nth), None);
}

pub fn pick_subs(s: &mut State, id: u64, p: SubPick) {
    pick(s, id, None, Some(p));
}

fn pick_file(s: &mut State, tx: &mut Tx) {
    let ask = crate::pick::Ask::files("Pick a subtitle file").one().filter("Subtitles", &tracks::SUB_EXTS).filter("All files", &["*"]);
    crate::pick::open(s, tx, ask, |s, paths| {
        let (Some(id), Some(p)) = (s.cur, paths.into_iter().next()) else { return };
        if tracks::file_kind(&p).is_none() {
            s.toast(crate::state::ToastKind::Info, "Not a subtitle file Hasami can draw", "Pick an .ass, .ssa, .srt or .vtt file.");
            return;
        }
        pick_subs(s, id, SubPick::File(p));
    });
}

/// mpv's view of the current source's choices: `aid`, `sid`, and the external file to load.
fn player_args(s: &State) -> Option<(String, String, Option<std::path::PathBuf>)> {
    let src = s.cur_source()?;
    let i = src.info.as_ref();
    let (audio, pick, _) = choices(s, src);
    let has_audio = i.is_some_and(|i| i.has_audio);
    let aid = if has_audio { (audio + 1).to_string() } else { "auto".into() };
    let embedded = i.map_or(0, |i| i.sub_tracks.len()) as u32;
    let (sid, file) = match pick {
        SubPick::Off => ("no".to_string(), None),
        SubPick::Track(n) => ((n + 1).to_string(), None),
        // An external file comes after the file's own tracks.
        SubPick::File(p) => ((embedded + 1).to_string(), Some(p)),
    };
    Some((aid, sid, file))
}

/// Sets the preview's sound and subtitle tracks for the current source: before a file opens
/// (`live` false: they apply to the next file), or on the open file after a pick.
pub fn apply_player(s: &State, live: bool) {
    let Some((aid, sid, file)) = player_args(s) else { return };
    let Some(player) = &s.player else { return };
    player.set_prop("aid", &aid);
    // The source's own sound is selected: a soundtrack's preview mix comes back below.
    crate::soundtrack::forget();
    let _ = player.command(&["change-list", "sub-files", "clr", ""]);
    if let Some(f) = &file {
        let p = f.to_string_lossy();
        let _ = player.command(&["change-list", "sub-files", "append", &p]);
        if live {
            let _ = player.command(&["sub-add", &p, "select"]);
            crate::soundtrack::sync_preview(s);
            return;
        }
    }
    player.set_prop("sid", &sid);
    if live {
        crate::soundtrack::sync_preview(s);
    }
}

/// "Japanese (default)", the format dimmed on the right ("AAC mono"), a note under it.
fn row_btn(key: String, label: String, tech: String, note: Option<&str>, on: bool, f: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    let mut r = row()
        .key(key)
        .role("radio")
        .label(label.clone())
        .w_full()
        .min_h(28.0)
        .px(8.0)
        .py(4.0)
        .gap(8.0)
        .items_center()
        .radius(7.0)
        .cursor(Cursor::Pointer)
        .on_press_tx(move |s: &mut State, tx: &mut Tx| {
            tx.instant();
            f(s, tx)
        });
    r = if on { r.fill(PAL.raised).border(1.0, PAL.border_strong) } else { r.hover(PAL.hover) };
    let dot = if on { kit::dot(8.0, PAL.accent) } else { kit::dot(8.0, PAL.border_strong) };
    let mut text = col().grow(1.0).min_w(0.0).gap(1.0).child(t(label, theme::BODY, if on { PAL.text } else { PAL.text_2 }).truncate());
    if let Some(n) = note {
        text = text.child(t(n, theme::CAPTION, PAL.text_3));
    }
    let r = r.child(dot).child(text);
    if tech.is_empty() { r } else { r.child(t(tech, theme::CAPTION, PAL.text_3)) }
}

/// The Tracks section of the inspector: the sound tracks, the subtitles (off, the file's
/// tracks, files next to it, a picked file) and the text style. None when the file has only
/// one sound track and no subtitles anywhere.
pub fn section(s: &State, src: &Source) -> Option<El> {
    let i = src.info.as_ref()?;
    let (audio, sub, why) = choices(s, src);
    let picked_file = match &sub {
        SubPick::File(p) if !i.sidecars.contains(p) => Some(p.clone()),
        _ => None,
    };
    if i.audio_tracks.len() < 2 && i.sub_tracks.is_empty() && i.sidecars.is_empty() && picked_file.is_none() {
        return None;
    }
    let id = src.id;
    let mut c = col().w_full().gap(4.0);
    if i.audio_tracks.len() > 1 {
        c = c.child(kit::overline("Audio"));
        for tr in &i.audio_tracks {
            let n = tr.nth;
            c = c.child(row_btn(format!("aid-{n}"), tr.name(), tr.tech(), None, audio == n, move |s, _| pick_audio(s, id, n)));
        }
    }
    c = c.child(el().h(6.0)).child(kit::overline("Subtitles (burned in on export)"));
    c = c.child(row_btn("sid-off".into(), "Off".into(), String::new(), None, sub == SubPick::Off, move |s, _| pick_subs(s, id, SubPick::Off)));
    for tr in &i.sub_tracks {
        let n = tr.nth;
        let on = sub == SubPick::Track(n);
        let note = match (on, why, tr.kind()) {
            (_, _, None) => Some("Can't be burned in"),
            (true, SubWhy::Forced, _) => Some("Picked for you: signs track"),
            (true, SubWhy::Remembered, _) => Some("As you picked for this series"),
            _ => None,
        };
        c = c.child(row_btn(format!("sid-{n}"), tr.name(), tr.tech(), note, on, move |s, _| pick_subs(s, id, SubPick::Track(n))));
    }
    for (k, p) in i.sidecars.iter().chain(picked_file.iter()).enumerate() {
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let on = sub == SubPick::File(p.clone());
        let note = if i.sidecars.contains(p) { "File next to the video" } else { "File you picked" };
        let pp = p.clone();
        c = c.child(row_btn(format!("sidf-{k}"), name, String::new(), Some(note), on, move |s, _| pick_subs(s, id, SubPick::File(pp.clone()))));
    }
    c = c.child(kit::ghost("sid-pick", Some(&crate::icons::FOLDER), "Subtitle file…").w_full().justify_center().on_press_tx(|s: &mut State, tx: &mut Tx| kit::act(s, tx, pick_file)));
    if !i.fonts.is_empty() {
        c = c.child(t(format!("{} font{} attached: fansub styles render as made", i.fonts.len(), if i.fonts.len() == 1 { "" } else { "s" }), theme::CAPTION, PAL.text_3));
    }
    let kind = match &sub {
        SubPick::Track(n) => i.sub_tracks.iter().find(|t| t.nth == *n).and_then(|t| t.kind()),
        SubPick::File(p) => tracks::file_kind(p),
        SubPick::Off => None,
    };
    match kind {
        Some(SubKind::Text) => {
            let st = s.doc.sub_style;
            let size_i = SubStyle::SIZES.iter().position(|(v, _)| *v == st.size);
            let names: Vec<&str> = SubStyle::SIZES.iter().map(|x| x.1).collect();
            c = c
                .child(t("Burned into the export. Text style:", theme::CAPTION, PAL.text_3))
                .child(kit::segmented_with("sub-size", &names, size_i, |s, i, _| {
                    s.edit(|d| d.sub_style.size = SubStyle::SIZES[i].0);
                }))
                .child(kit::segmented_with("sub-pos", &["Bottom", "Top"], Some(usize::from(st.top)), |s, i, _| {
                    s.edit(|d| d.sub_style.top = i == 1);
                }))
                .child(kit::segmented_with("sub-outline", &["Thin", "Outline", "Bold"], [1.0, 1.5, 2.5].iter().position(|o| (o - st.outline).abs() < 0.01), |s, i, _| {
                    s.edit(|d| d.sub_style.outline = [1.0, 1.5, 2.5][i]);
                }));
        }
        Some(SubKind::Ass) => c = c.child(t("Burned into the export with its own styles, signs and karaoke.", theme::CAPTION, PAL.text_3)),
        Some(SubKind::Image) => c = c.child(t("Burned into the export (pictures, fitted inside the frame).", theme::CAPTION, PAL.text_3)),
        None => {}
    }
    Some(c)
}

/// One line for the clip inspector: "Sound: Japanese · Subtitles: English (Signs)".
pub fn summary(s: &State, src: &Source) -> Option<String> {
    let i = src.info.as_ref()?;
    if i.audio_tracks.len() < 2 && i.sub_tracks.is_empty() && i.sidecars.is_empty() && src.subs.is_none() {
        return None;
    }
    let (audio, sub, _) = choices(s, src);
    let a = i.audio_tracks.iter().find(|t| t.nth == audio).map(|t| tracks::lang_name(&t.lang)).filter(|l| !l.is_empty()).unwrap_or_else(|| format!("track {}", audio + 1));
    let sb = match &sub {
        SubPick::Off => "off".to_string(),
        SubPick::Track(n) => i.sub_tracks.iter().find(|t| t.nth == *n).map_or_else(|| format!("track {}", n + 1), |t| t.label()),
        SubPick::File(p) => p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
    };
    Some(format!("Sound: {a} · Subtitles: {sb}"))
}
