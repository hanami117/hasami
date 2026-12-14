//! Headless scenes: every screen and state with fake data. The `cut*` scenes run the real
//! pipeline (ffprobe, thumbnails, waveform, a silent libmpv frame) on a synthetic sunset clip
//! generated once in `$TMPDIR/hasami-scenes/` (`$HASAMI_SCENE_FILE` overrides it).

use std::path::PathBuf;

use crate::mock::{self, Screen as Mock};
use crate::preview;
use crate::state::{Grab, Pane, Sheet, State, ToastKind};

type Scene = (&'static str, fn(&mut State));

pub const SCENES: &[Scene] = &[
    ("empty", |_| {}),
    ("empty-drop", |s| s.drop_hover = true),
    ("empty-recent", |s| {
        s.recent = ["/demo/Videos/Hasami/Beach trip.hasami", "/demo/Videos/Sunset over the bay.mp4", "/demo/Downloads/Stream highlights 2026-11-30.mkv", "/demo/Videos/Hasami/Loops for the server.hasami"].map(PathBuf::from).to_vec();
    }),
    ("empty-resume", scene_resume),
    ("no-libmpv", |s| s.no_libmpv = Some("libmpv.so.2: cannot open shared object file".into())),
    ("cut", |s| {
        source(s);
    }),
    ("cut-pending-in", scene_pending),
    ("cut-clips", |s| {
        clips(s);
    }),
    ("cut-find-menu", |s| {
        clips(s);
        s.find_menu = true;
    }),
    ("cut-menu-clip", scene_menu_clip),
    ("cut-menu-empty", scene_menu_empty),
    ("cut-snap-guides", scene_snap_guides),
    ("cut-scrub-snap", scene_scrub_snap),
    ("cut-hover", scene_hover),
    ("cut-range-v", scene_range_v),
    ("cut-hover-minimap", |s| {
        if clips(s).is_some() {
            s.hover_at(730.0 * 0.8, 8.0, 730.0);
        }
    }),
    ("cut-length-ok", |s| twelve(s, false)),
    ("cut-length-over", |s| twelve(s, true)),
    ("cut-length-sequence", |s| {
        twelve(s, false);
        s.doc.merge = hasami_core::project::Merge::Sequence;
    }),
    ("export-length-over", |s| {
        twelve(s, true);
        s.x.group = 2;
        s.sheet = crate::state::Sheet::Export;
    }),
    ("cut-clip-here", scene_clip_here),
    ("cut-scene-clip-this", scene_clip_this),
    ("cut-scene-clip-short", scene_clip_this_short),
    ("cut-scene-clip-long", scene_clip_this_long),
    ("cut-scene-clips", scene_scene_clips),
    ("cut-scene-clips-range", scene_scene_clips_range),
    ("cut-scene-centres", scene_scene_centres),
    ("cut-scene-centres-short", scene_centres_short),
    ("cut-scene-clips-again", scene_clips_again),
    ("cut-group-moved", scene_group_moved),
    ("cut-numbers", scene_numbers),
    ("cut-zoomed", scene_zoomed),
    ("cut-dragging", scene_dragging),
    ("cut-filters", scene_filters),
    ("cut-crop", scene_crop),
    ("cut-inspector-folded", scene_inspector_folded),
    ("cut-rotated", scene_rotated),
    ("cut-crop-rotated", scene_crop_rotated),
    ("cut-marks", scene_marks),
    ("cut-scanning", scene_scanning),
    ("cut-g-searching", scene_g_searching),
    ("messages", scene_messages),
    ("cut-bell", scene_bell),
    ("cut-bars", scene_bars),
    ("cut-bars-scanning", scene_bars_scanning),
    ("tracks", scene_tracks),
    ("soundtrack", crate::soundtrack::scenes::inspector),
    ("soundtrack-add", crate::soundtrack::scenes::add),
    ("soundtrack-menu", crate::soundtrack::scenes::menu),
    ("soundtrack-review", crate::soundtrack::scenes::review),
    ("soundtrack-sequence", crate::soundtrack::scenes::sequence),
    ("soundtrack-sequence-gif", crate::soundtrack::scenes::sequence_gif),
    ("tracks-srt", scene_tracks_srt),
    ("tracks-clip", scene_tracks_clip),
    ("analyse", scene_analyse),
    ("library", scene_library),
    ("workspace", scene_workspace),
    ("workspace-folded", scene_workspace_folded),
    ("workspace-narrow", scene_workspace_narrow),
    ("workspace-links", scene_workspace_links),
    ("workspace-select", scene_select),
    ("workspace-restored", scene_restored),
    ("update-notice", |s| {
        scene_workspace(s);
        s.upd.rec = hasami_core::update::Record {
            last_check: Some(hasami_core::update::now() - 3 * 3600),
            latest: Some(hasami_core::update::Latest { version: "99.1.0".into(), build: 1, notes_url: "https://github.com/hanami117/hasami/releases/tag/v99.1.0".into(), ..Default::default() }),
            ..Default::default()
        };
        s.upd.install = hasami_core::update::Install::AppImage;
    }),
    ("overview", scene_overview),
    ("overview-select", scene_overview_select),
    ("overview-drop", |s| {
        scene_overview(s);
        s.drop_hover = true;
    }),
    ("overview-150", scene_overview_many),
    ("overview-150-picked", scene_overview_many_picked),
    ("palette", scene_palette),
    ("keys", |s| {
        clips(s);
        s.sheet = Sheet::Keys;
    }),
    ("settings", |s| {
        clips(s);
        crate::ui::settings::open(s);
        // A machine without an NVIDIA card: the card's encoders are missing.
        s.x.caps = Some(hasami_core::targets::EncoderSet::of(&["libvpx", "libvpx-vp9", "libx264", "libx265", "libsvtav1", "libaom-av1"]));
    }),
    ("tip-drop", crate::tips::scenes::drop),
    ("tip-clip", crate::tips::scenes::clip),
    ("tip-target", crate::tips::scenes::target),
    ("tip-range", crate::tips::scenes::range),
    ("tip-menu", crate::tips::scenes::menu),
    ("tip-convert", crate::tips::scenes::convert),
    ("tip-convert-overview", |s| {
        crate::tips::scenes::convert(s);
        s.open_overview();
    }),
    ("tip-bell", crate::tips::scenes::bell),
    ("tip-menu-open", crate::tips::scenes::menu_open),
    ("tip-sheet", crate::tips::scenes::sheet),
    ("tip-settings", crate::tips::scenes::settings),
    ("tip-none", crate::tips::scenes::none),
    ("toasts", scene_toasts),
    ("toasts-kinds", scene_toasts_kinds),
    ("toasts-undo", scene_toasts_undo),
    ("toasts-sheet", scene_toasts_sheet),
    ("missing-file", scene_missing),
    ("corrupt-file", scene_corrupt),
    ("export", crate::export::scenes::export),
    ("review", crate::review::scenes::review),
    ("review-by-preset", crate::review::scenes::by_preset),
    ("review-picked", crate::review::scenes::picked),
    ("review-sequence", crate::review::scenes::sequence),
    ("review-200", crate::review::scenes::many),
    ("e2e-presets", crate::review::scenes::e2e),
    ("column-clips", scene_column_clips),
    ("column-unfolded", scene_column_unfolded),
    ("column-all-clips", scene_column_all),
    ("column-150", scene_column_150),
    ("export-sequence", crate::export::scenes::sequence),
    ("export-4chan", crate::export::scenes::fourchan),
    ("export-hevc", crate::export::scenes::hevc),
    ("export-av1", crate::export::scenes::av1),
    ("export-archive", crate::export::scenes::archive),
    ("export-options", |s| {
        clips(s);
        s.x.options_open = true;
        s.doc.size_limit = Some(8_000_000);
        s.sheet = crate::state::Sheet::Export;
    }),
    ("export-archive-card", crate::export::scenes::archive_card),
    ("export-running", crate::export::scenes::running),
    ("export-running-sheet", crate::export::scenes::running_sheet),
    ("export-reading-subs", crate::export::scenes::reading),
    ("export-ask-running", crate::export::scenes::ask_running),
    ("export-ask-exists", crate::export::scenes::ask_exists),
    ("export-done", crate::export::scenes::done),
    ("export-done-many", crate::export::scenes::done_many),
    ("export-failed", crate::export::scenes::failed),
    ("convert-sheet", crate::batch::scenes::sheet),
    ("convert-single", crate::batch::scenes::single),
    ("convert-first", crate::batch::scenes::first),
    ("convert-4chan", crate::batch::scenes::fourchan),
    ("convert-archive", crate::batch::scenes::archive),
    ("convert-too-long", crate::batch::scenes::too_long),
    ("queue-running", crate::batch::scenes::running),
    ("queue-empty", crate::batch::scenes::empty),
    ("queue-done", crate::batch::scenes::done),
    ("batch-pill", crate::batch::scenes::pill),
    ("library-multi", scene_multi),
    ("library-select", scene_select),
    ("library-150", scene_many),
    ("library-150-picked", scene_many_picked),
    ("library-150-lazy", scene_many_lazy),
    ("cut-multi", scene_multi_cut),
    ("export-multi", scene_multi_export),
    ("export-grid", scene_multi_grid),
    ("panorama", crate::ui::panorama::scenes::ready),
    ("panorama-fill", crate::ui::panorama::scenes::fill),
    ("panorama-smooth", crate::ui::panorama::scenes::smooth),
    ("panorama-horizontal", crate::ui::panorama::scenes::horizontal),
    ("panorama-diagonal", crate::ui::panorama::scenes::diagonal),
    ("panorama-diagonal-uncropped", crate::ui::panorama::scenes::diagonal_uncropped),
    ("panorama-measuring", crate::ui::panorama::scenes::measuring),
    ("panorama-stitching", crate::ui::panorama::scenes::stitching),
    ("panorama-doubtful", crate::ui::panorama::scenes::doubtful),
    ("panorama-failed", crate::ui::panorama::scenes::failed),
    ("grid-editor", crate::ui::grid_editor::scenes::plain),
    ("grid-editor-custom", crate::ui::grid_editor::scenes::custom),
    ("grid-editor-drag", crate::ui::grid_editor::scenes::dragging),
    ("grid-editor-divider", crate::ui::grid_editor::scenes::divider),
    ("grid-len-hold", crate::ui::grid_editor::scenes::len_hold),
    ("grid-len-shortest", crate::ui::grid_editor::scenes::len_shortest),
    ("grid-len-loop", crate::ui::grid_editor::scenes::len_loop),
    ("grid-empty-cell", crate::ui::grid_editor::scenes::empty_cell),
    ("grid-preparing", crate::ui::grid_editor::scenes::preparing),
    ("grid-reading-subs", crate::ui::grid_editor::scenes::reading),
    ("grid-playing", crate::ui::grid_editor::scenes::playing),
    ("grid-song-short", crate::ui::grid_editor::scenes::song_short),
    ("grid-song-long", crate::ui::grid_editor::scenes::song_long),
    ("grid-loudest", crate::ui::grid_editor::scenes::loudest),
    ("grid-panned", crate::ui::grid_editor::scenes::panned),
    ("sequence", crate::ui::sequence::scenes::plain),
    ("sequence-playing", crate::ui::sequence::scenes::playing),
    ("sequence-song-short", crate::ui::sequence::scenes::song_short),
    ("sequence-song-long", crate::ui::sequence::scenes::song_long),
    ("sequence-song-loop", crate::ui::sequence::scenes::song_loop),
    ("sequence-picker", crate::ui::sequence::scenes::picker),
    ("sequence-rendering", crate::ui::sequence::scenes::rendering),
    ("sequence-reading-subs", crate::ui::sequence::scenes::reading),
    ("sequence-drag", crate::ui::sequence::scenes::dragging),
    ("sequence-zoomed", crate::ui::sequence::scenes::zoomed),
    ("url-card", crate::download::scenes::card),
    ("url-downloading", crate::download::scenes::downloading),
    ("url-quality", crate::download::scenes::quality),
    ("url-stop-live", crate::download::scenes::stop_live),
    ("url-empty", crate::download::scenes::empty_fetching),
    ("url-reading", crate::download::scenes::reading),
    ("url-login", crate::download::scenes::login),
    ("url-login-first", crate::download::scenes::login_first),
    ("url-login-cookies", crate::download::scenes::login_cookies),
    ("url-errors", crate::download::scenes::errors),
    ("url-reddit", crate::download::scenes::reddit_cards),
    ("url-reddit-errors", crate::download::scenes::reddit_errors),
    ("e2e", scene_e2e),
    ("e2e-batch", scene_e2e_batch),
    ("e2e-merge", scene_e2e_merge),
    ("look-cut-a", |s| mock::scene(s, Mock::CutA)),
    ("look-cut-b", |s| mock::scene(s, Mock::CutB)),
    ("look-library", |s| mock::scene(s, Mock::Library)),
    ("look-export", |s| mock::scene(s, Mock::Export)),
    ("look-empty", |s| mock::scene(s, Mock::Empty)),
];

/// A saved session waiting on the first screen (written into a scratch autosave folder).
fn scene_resume(s: &mut State) {
    let dir = std::env::temp_dir().join("hasami-scenes").join(format!("resume-{}", std::process::id())).join("autosave");
    let mut doc = hasami_core::project::Project::default();
    for name in ["Beach trip.mp4", "Harbour at dusk.mkv", "Garden in the rain.webm"] {
        doc.add_source(PathBuf::from("/demo/Videos").join(name));
    }
    let id = doc.sources[0].id;
    for i in 0..5 {
        doc.add_clip(id, f64::from(i) * 20.0, f64::from(i) * 20.0 + 8.0);
    }
    let _ = std::fs::create_dir_all(&dir);
    let _ = doc.save(&dir.join("current.hasami"));
    s.recent = vec![PathBuf::from("/demo/Videos/Sunset over the bay.mp4"), PathBuf::from("/demo/.local/state/hasami/autosave/sessions/Old holiday · 2026-12-01 18.20.00.hasami")];
    s.resume_scene(dir);
}

/// The clip the scenes open.
pub fn scene_file() -> Result<PathBuf, String> {
    if let Some(p) = std::env::var_os("HASAMI_SCENE_FILE").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(p));
    }
    let dir = std::env::temp_dir().join("hasami-scenes");
    let clip = dir.join("Sunset over the bay.mp4");
    if !clip.exists() {
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let tmp = dir.join("making.mp4");
        mock::footage::make_clip(&mock::footage::LOOKS[0], &tmp, 640, 360, 24, 40)?;
        std::fs::rename(&tmp, &clip).map_err(|e| e.to_string())?;
    }
    Ok(clip)
}

/// One source, opened in a silent player.
pub fn source(s: &mut State) -> Option<u64> {
    source_from(s, scene_file())
}

/// A 72 s video made of five different pictures (25 s, 4 s, 12 s, 1 s, 30 s): the cuts are at
/// 25, 29, 41 and 42 s.
fn scenes_file() -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join("hasami-scenes");
    let file = dir.join("Five scenes.mp4");
    if !file.exists() {
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let tmp = dir.join("making-five.mp4");
        let mut c = std::process::Command::new("ffmpeg");
        c.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"]);
        let parts = [("testsrc2", 25), ("smptebars", 4), ("rgbtestsrc", 12), ("color=c=navy", 1), ("testsrc", 30)];
        for (src, secs) in parts {
            let sep = if src.contains('=') { ':' } else { '=' };
            c.args(["-f", "lavfi", "-i"]).arg(format!("{src}{sep}size=640x360:rate=24:duration={secs}"));
        }
        let status = c
            .args(["-filter_complex", "[0:v][1:v][2:v][3:v][4:v]concat=n=5:v=1[v]", "-map", "[v]", "-c:v", "libx264", "-preset", "ultrafast", "-g", "48", "-pix_fmt", "yuv420p", "-f", "mp4"])
            .arg(&tmp)
            .stdin(std::process::Stdio::null())
            .status()
            .map_err(|e| format!("ffmpeg: {e}"))?;
        if !status.success() {
            return Err("ffmpeg could not make the scenes clip".into());
        }
        std::fs::rename(&tmp, &file).map_err(|e| e.to_string())?;
    }
    Ok(file)
}

/// 150 s with a 100 s shot (30–130 s) and a tone that stops at 60.0–61.5 s and 95.0–96.5 s,
/// made once in `$TMPDIR/hasami-scenes/`.
fn long_scene_file() -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join("hasami-scenes");
    let file = dir.join("Long scene.mp4");
    if !file.exists() {
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let tmp = dir.join("making-long.mp4");
        let mut c = std::process::Command::new("ffmpeg");
        c.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"]);
        for (src, secs) in [("testsrc2", 20), ("smptebars", 10), ("testsrc", 100), ("rgbtestsrc", 20)] {
            c.args(["-f", "lavfi", "-i"]).arg(format!("{src}=size=640x360:rate=24:duration={secs}"));
        }
        c.args(["-f", "lavfi", "-i", "aevalsrc=0.4*sin(2*PI*440*t)*not(between(t\\,60\\,61.5))*not(between(t\\,95\\,96.5)):s=48000:d=150"]);
        let status = c
            .args(["-filter_complex", "[0:v][1:v][2:v][3:v]concat=n=4:v=1[v]", "-map", "[v]", "-map", "4:a", "-c:v", "libx264", "-preset", "ultrafast", "-g", "48", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest", "-f", "mp4"])
            .arg(&tmp)
            .stdin(std::process::Stdio::null())
            .status()
            .map_err(|e| format!("ffmpeg: {e}"))?;
        if !status.success() {
            return Err("ffmpeg could not make the long scene clip".into());
        }
        std::fs::rename(&tmp, &file).map_err(|e| e.to_string())?;
    }
    Ok(file)
}

/// The sunset clip as an MKV episode with two sound tracks (Japanese, English commentary), a
/// "Signs" ASS track flagged forced, full English ASS, Italian SRT, an attached font, and an
/// SRT file next to it.
fn tracks_file() -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join("hasami-scenes").join("tracks");
    let file = dir.join("[Fansub] Sunset Bay - 03 [1080p].mkv");
    if !file.exists() {
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let ass = |text: &str| format!(
            "[Script Info]\nScriptType: v4.00+\nPlayResX: 640\nPlayResY: 360\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,DejaVu Sans,26,&H00FFFFFF,&H000000FF,&H00202020,&H00000000,1,0,0,0,100,100,0,0,1,2,0,2,10,10,18,1\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,0:00:40.00,Default,,0,0,0,,{text}\n"
        );
        std::fs::write(dir.join("signs.ass"), ass("{\\an8\\c&H40C0FF&}SUNSET BAY HOTEL")).map_err(|e| e.to_string())?;
        std::fs::write(dir.join("full.ass"), ass("The tide is coming in.")).map_err(|e| e.to_string())?;
        std::fs::write(dir.join("it.srt"), "1\n00:00:00,000 --> 00:00:40,000\nHere comes the tide.\n").map_err(|e| e.to_string())?;
        std::fs::write(dir.join("[Fansub] Sunset Bay - 03 [1080p].en.srt"), "1\n00:00:00,000 --> 00:00:40,000\nThe tide is coming in.\n").map_err(|e| e.to_string())?;
        let src = scene_file()?;
        let tmp = dir.join("making.mkv");
        let mut c = std::process::Command::new("ffmpeg");
        c.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"]).arg("-i").arg(&src);
        c.args(["-f", "lavfi", "-i", "sine=f=330:r=48000:d=40"]);
        for f in ["signs.ass", "full.ass", "it.srt"] {
            c.arg("-i").arg(dir.join(f));
        }
        c.args(["-map", "0:v", "-map", "0:a?", "-map", "1:a", "-map", "2", "-map", "3", "-map", "4", "-c", "copy", "-c:a", "aac"]);
        c.args(["-metadata:s:a:0", "language=jpn", "-metadata:s:a:1", "language=eng", "-metadata:s:a:1", "title=Commentary"]);
        c.args(["-metadata:s:s:0", "language=eng", "-metadata:s:s:0", "title=Signs & Songs", "-disposition:s:0", "forced"]);
        c.args(["-metadata:s:s:1", "language=eng", "-metadata:s:s:1", "title=Full Subtitles", "-metadata:s:s:2", "language=ita"]);
        if let Ok(o) = std::process::Command::new("fc-match").args(["-f", "%{file}", "DejaVu Sans"]).output() {
            let f = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if std::path::Path::new(&f).is_file() {
                c.args(["-attach", &f, "-metadata:s:t", "mimetype=application/x-truetype-font"]);
            }
        }
        let status = c.args(["-t", "40", "-f", "matroska"]).arg(&tmp).stdin(std::process::Stdio::null()).status().map_err(|e| format!("ffmpeg: {e}"))?;
        if !status.success() {
            return Err("ffmpeg could not make the tracks file".into());
        }
        std::fs::rename(&tmp, &file).map_err(|e| e.to_string())?;
    }
    Ok(file)
}

/// An episode with tracks: the Signs track is proposed (forced), shown in the preview.
fn scene_tracks(s: &mut State) {
    source_from(s, tracks_file());
    settle_subs(s);
}

/// Headless: the frame again once mpv has the picked subtitles (a little in, where they show).
fn settle_subs(s: &mut State) {
    if let Some(p) = &s.player {
        let _ = p.seek_and_wait(1.0, std::time::Duration::from_secs(5));
    }
}

/// The Italian SRT picked: the text style shows.
fn scene_tracks_srt(s: &mut State) {
    if let Some(id) = source_from(s, tracks_file()) {
        crate::tracks::pick_subs(s, id, hasami_core::tracks::SubPick::Track(2));
    }
    settle_subs(s);
}

/// A clip of the episode: the inspector says which sound and subtitles it uses.
fn scene_tracks_clip(s: &mut State) {
    if source_from(s, tracks_file()).is_some() {
        s.clip_whole();
    }
    settle_subs(s);
}

/// "Clip this scene" at 80 s in the 100 s shot: longer than the Scene clip max, so it is cut at
/// the two pauses in the sound (about 61.25–95.25 s).
fn scene_clip_this_long(s: &mut State) {
    if source_from(s, long_scene_file()).is_some() {
        s.seek_exact(80.0);
        crate::analysis::clip_this_scene(s);
        s.set_view(20.0, 140.0);
        println!("hasami: clip this scene at 80 s: {:?}", s.doc.clips.iter().map(|c| (c.start, c.end)).collect::<Vec<_>>());
        for t in &mut s.toasts {
            t.until = None;
        }
    }
}

/// The five-scene video, opened, with the Clip length at 10 s.
fn five_scenes(s: &mut State) -> Option<u64> {
    let id = source_from(s, scenes_file());
    s.x.settings.clip_length = 10.0;
    id
}

/// "Clip this scene" in the 30 s scene (42–72 s) at 50 s: under the Scene clip max (60 s), so
/// the whole scene. The cuts aren't known: only the stretch around the playhead is scanned.
fn scene_clip_this(s: &mut State) {
    if five_scenes(s).is_some() {
        s.seek_exact(50.0);
        crate::analysis::clip_this_scene(s);
        s.set_view(0.0, 72.0);
        println!("hasami: clip this scene at 50 s: {:?}", s.doc.clips.iter().map(|c| (c.start, c.end)).collect::<Vec<_>>());
        for t in &mut s.toasts {
            t.until = None;
        }
    }
}

/// In the 4 s scene (25–29 s) at 27 s the whole scene is the clip; pressed twice, the second
/// press only selects it.
fn scene_clip_this_short(s: &mut State) {
    if five_scenes(s).is_some() {
        s.seek_exact(27.0);
        crate::analysis::clip_this_scene(s);
        crate::analysis::clip_this_scene(s);
        s.set_view(0.0, 72.0);
        println!("hasami: clip this scene at 27 s twice: {:?}", s.doc.clips.iter().map(|c| (c.start, c.end)).collect::<Vec<_>>());
        for t in &mut s.toasts {
            t.until = None;
        }
    }
}

/// "Clips from scenes" with no clip selected: a scene that fits is taken whole, a longer one
/// gets its busiest 10 s, the 1 s scene is skipped.
fn scene_scene_clips(s: &mut State) {
    if five_scenes(s).is_some() {
        crate::analysis::clips_from_scenes(s);
        s.set_view(0.0, 72.0);
        println!("hasami: scene clips: {} clip(s): {:?}", s.doc.clips.len(), s.doc.clips.iter().map(|c| (c.start, c.end)).collect::<Vec<_>>());
        for t in &mut s.toasts {
            t.until = None;
        }
    }
}

/// The same with a clip selected: only the scenes inside it count.
fn scene_scene_clips_range(s: &mut State) {
    if five_scenes(s).is_some() {
        let Some(c) = s.cur.and_then(|id| s.doc.add_clip(id, 20.0, 45.0)) else { return };
        s.select(Some(c));
        let before = s.doc.clips.len();
        crate::analysis::clips_from_scenes(s);
        s.set_view(0.0, 72.0);
        println!("hasami: scene clips in 20–45 s: {} new clip(s): {:?}", s.doc.clips.len() - before, s.doc.clips.iter().map(|c| (c.start, c.end)).collect::<Vec<_>>());
        for t in &mut s.toasts {
            t.until = None;
        }
    }
}

/// Centres with a 25 s clip selected (under three clip lengths): the toast says so.
fn scene_centres_short(s: &mut State) {
    if five_scenes(s).is_some() {
        let Some(c) = s.cur.and_then(|id| s.doc.add_clip(id, 20.0, 45.0)) else { return };
        s.select(Some(c));
        crate::analysis::representative_centres(s);
        s.set_view(0.0, 72.0);
        println!("hasami: centres in a short clip: {} clip(s)", s.doc.clips.len());
        for t in &mut s.toasts {
            t.until = None;
        }
    }
}

/// "Clips from scenes" twice: the second press makes nothing new and says so.
fn scene_clips_again(s: &mut State) {
    if five_scenes(s).is_some() {
        crate::analysis::clips_from_scenes(s);
        let n = s.doc.clips.len();
        crate::analysis::clips_from_scenes(s);
        s.set_view(0.0, 72.0);
        println!("hasami: scene clips twice: {n} then {} clip(s)", s.doc.clips.len());
        for t in &mut s.toasts {
            t.until = None;
        }
    }
}

/// Representative scene centres: a clip of 10 s around each, one for every 30 s of footage.
fn scene_scene_centres(s: &mut State) {
    if five_scenes(s).is_some() {
        crate::analysis::representative_centres(s);
        s.set_view(0.0, 72.0);
        println!("hasami: scene centres: {} clip(s): {:?}", s.doc.clips.len(), s.doc.clips.iter().map(|c| (c.start, c.end)).collect::<Vec<_>>());
        for t in &mut s.toasts {
            t.until = None;
        }
    }
}

/// Twelve 30 s clips for 4chan /gif/ (300 s per file); `long` makes #7 run 6:10.
fn twelve(s: &mut State, long: bool) {
    let Some(src) = source(s) else { return };
    if let Some(i) = s.doc.sources.iter_mut().find(|x| x.id == src).and_then(|x| x.info.as_mut()) {
        i.duration = 900.0;
    }
    let ids: Vec<u64> = (0..12).filter_map(|i| s.doc.add_clip(src, i as f64 * 30.0, (i + 1) as f64 * 30.0)).collect();
    if let Some(c) = ids.get(6).filter(|_| long).and_then(|id| s.doc.clip_mut(*id)) {
        c.end = c.start + 370.0;
    }
    s.x.pick_target("4chan-gif");
    s.doc.target = "4chan-gif".into();
    s.select(ids.first().copied());
    s.set_view(0.0, 400.0);
}

/// Opens `file` in a silent player as the only source.
fn source_from(s: &mut State, file: Result<PathBuf, String>) -> Option<u64> {
    match preview::start_headless(&s.surface, &s.live) {
        Ok(p) => s.player = Some(p),
        Err(e) => eprintln!("hasami: scene player: {e}"),
    }
    match file {
        Ok(f) => s.add_paths(&[f]),
        Err(e) => {
            eprintln!("hasami: scene clip: {e}");
            return None;
        }
    }
    s.history.clear();
    s.dirty = false;
    s.cur
}

/// Three clips, the second selected, the playhead inside it.
pub fn clips(s: &mut State) -> Option<u64> {
    let src = source(s)?;
    let mut ids = Vec::new();
    for (a, b, label) in [(9.5, 13.125, "Hills catch the light"), (15.5, 21.25, "Sun touches the ridge"), (23.25, 26.5, "Last glow")] {
        let id = s.doc.add_clip(src, a, b)?;
        s.doc.clip_mut(id)?.label = label.into();
        ids.push(id);
    }
    s.select(Some(ids[1]));
    s.set_view(5.0, 31.0);
    s.seek_exact(18.25);
    s.dirty = true;
    Some(ids[1])
}

/// Unnamed clips keep their numbers: #2 was deleted, the next one is #5; one has a name, one
/// is too narrow for more than its number.
fn scene_numbers(s: &mut State) {
    let Some(src) = source(s) else { return };
    let ids: Vec<u64> = [(2.0, 9.0), (10.0, 12.0), (13.0, 21.0), (22.0, 23.0)].into_iter().filter_map(|(a, b)| s.doc.add_clip(src, a, b)).collect();
    s.doc.remove_clip(ids[1]);
    if let Some(c) = s.doc.add_clip(src, 26.0, 36.0).and_then(|id| s.doc.clip_mut(id)) {
        c.label = "Last glow".into();
    }
    s.select(Some(ids[2]));
    s.set_view(0.0, 40.0);
    s.seek_exact(15.0);
}

fn scene_pending(s: &mut State) {
    if source(s).is_some() {
        s.seek_exact(12.0);
        s.mark_in();
        s.seek_exact(16.5);
    }
}

/// Marks for the speed-up scenes: scene cuts and a marker.
fn some_marks(s: &mut State) {
    if let Some(x) = s.cur.and_then(|c| s.doc.source_mut(c)) {
        x.scenes = vec![4.5, 9.0, 13.25, 17.5, 22.0, 27.75, 33.0];
        x.markers = vec![30.5];
    }
}

/// Right-click on the selected clip: the clip menu at the pointer.
pub fn scene_menu_clip(s: &mut State) {
    if let Some(id) = clips(s) {
        some_marks(s);
        crate::ui::timeline_menu::open(s, rune::PointerPress { x: 560.0, y: 520.0 }, 18.0, Some(id));
    }
}

/// Right-click on the footage between clips, with a range started: the footage menu.
fn scene_menu_empty(s: &mut State) {
    if clips(s).is_some() {
        some_marks(s);
        s.select(None);
        s.seek_exact(3.0);
        s.mark_range();
        crate::ui::timeline_menu::open(s, rune::PointerPress { x: 1180.0, y: 700.0 }, 14.2, None);
    }
}

/// A handle dragged near a scene cut: the guides at every magnet, the one in use solid.
fn scene_snap_guides(s: &mut State) {
    if let Some(id) = clips(s) {
        some_marks(s);
        s.drag_begin(id, Grab::End);
        let spp = (s.view.1 - s.view.0) / 1000.0;
        // The out point (21.25) pulled to just short of the scene cut at 22.0.
        s.drag_move(0.68, spp, false);
    }
}

/// The playhead dragged onto a clip's edge: the magnet line and its tag.
fn scene_scrub_snap(s: &mut State) {
    if clips(s).is_some() {
        some_marks(s);
        s.select(None);
        let spp = (s.view.1 - s.view.0) / 1000.0;
        let (t, _) = s.snap_scrub(15.6, spp, false);
        s.scrub_start(t);
        s.live.show(t);
        if s.scrub.is_none() {
            // No player in this run: draw the scrub anyway.
            s.cut.scrub_snap = Some((15.5, "Clip edge"));
        }
    }
}

/// The pointer resting over the lanes: the hover card with the frame and its timecode.
fn scene_hover(s: &mut State) {
    if clips(s).is_some() {
        // The lanes of a 1360 px window are about 730 points wide.
        let w = 730.0;
        s.hover_at(w * 0.62, 90.0, w);
    }
}

/// `V` pressed at 3 s and the playhead moved on: the open range waits for the second V.
fn scene_range_v(s: &mut State) {
    if clips(s).is_some() {
        s.select(None);
        s.seek_exact(3.0);
        s.mark_range();
        s.seek_exact(7.5);
        s.set_view(0.0, 30.0);
    }
}

/// B at 20 s with the Clip length at 30 s on a 40 s source: 5 s to 35 s, centred.
fn scene_clip_here(s: &mut State) {
    if source(s).is_some() {
        s.set_clip_length(30.0);
        s.seek_exact(20.0);
        s.add_clip_here();
        s.set_view(0.0, 40.0);
    }
}

/// Three clips selected, the middle one dragged 2 s on: all three moved, the gaps kept.
fn scene_group_moved(s: &mut State) {
    if let Some(mid) = clips(s) {
        s.select_all();
        s.drag_begin(mid, Grab::Body);
        s.drag_move(2.0, 0.05, true);
        s.drag_end(false);
    }
}

fn scene_zoomed(s: &mut State) {
    if clips(s).is_some() {
        s.set_view(14.0, 19.0);
        s.seek_exact(16.0);
    }
}

fn scene_dragging(s: &mut State) {
    if let Some(id) = clips(s) {
        s.drag_begin(id, Grab::End);
        let spp = (s.view.1 - s.view.0) / 800.0;
        s.drag_move(1.9, spp, false);
    }
}

fn scene_filters(s: &mut State) {
    if let Some(id) = clips(s) {
        if let Some(c) = s.doc.clip_mut(id) {
            c.filters.crop = Some(hasami_core::project::Crop::centred(640, 360, 1.0, 1.0));
            c.filters.fade_in = 0.5;
            c.speed = 1.5;
            c.mute = true;
        }
        s.apply_preview_filters();
        s.seek_exact(18.5);
    }
}

/// The crop handles on the preview, with a 1:1 crop moved off centre.
/// The inspector with Sound and Output folded (they say what is set) and the crop shapes open.
fn scene_inspector_folded(s: &mut State) {
    if clips(s).is_some() {
        s.x.settings.closed_sections = vec!["sound".into(), "output".into()];
        s.crop_menu = true;
    }
}

fn scene_crop(s: &mut State) {
    if let Some(id) = clips(s) {
        if let Some(c) = s.doc.clip_mut(id) {
            c.filters.crop = Some(hasami_core::project::Crop { x: 0.12, y: 0.0, w: 0.5625, h: 1.0 });
            c.volume = 1.4;
            c.filters.size = Some(hasami_core::project::Resolution::Short(720));
        }
        s.crop_aspect = Some(1.0);
        s.toggle_crop_edit();
        s.seek_exact(18.5);
    }
}

/// The selected clip turned right and mirrored, with a 1:1 crop of the turned picture.
fn scene_rotated(s: &mut State) {
    if clips(s).is_some() {
        s.turn_clip(true);
        s.flip_clip(true);
        s.seek_exact(18.5);
    }
}

/// The crop handles over a turned clip: the box is drawn on the turned picture.
/// "Remove black bars" pressed on a letterboxed film (the bars as the search would find them;
/// `e2e` with `HASAMI_E2E_BARS=1` runs the real search).
fn scene_bars(s: &mut State) {
    if let Some(id) = clips(s) {
        let src = s.doc.clip(id).map(|c| c.source);
        if let Some(m) = src.and_then(|x| s.media.get_mut(&x)) {
            let rect = hasami_core::analyse::Rect { w: 640, h: 268, x: 0, y: 46 };
            m.bars = Some(hasami_core::analyse::Bars { rect: Some(rect), kind: Some(hasami_core::analyse::BarKind::Letterbox), frame: (640, 360), varies: true, samples: 20 });
        }
        crate::analysis::remove_bars(s);
        s.seek_exact(18.5);
    }
}

fn scene_bars_scanning(s: &mut State) {
    if let Some(id) = clips(s) {
        let src = s.doc.clip(id).map(|c| c.source);
        if let Some(m) = src.and_then(|x| s.media.get_mut(&x)) {
            m.bar_scan = Some(crate::analysis::BarScan { frac: 0.45, cancel: Default::default(), apply: true });
        }
    }
}

fn scene_crop_rotated(s: &mut State) {
    if let Some(id) = clips(s) {
        s.turn_clip(true);
        if let (Some((vw, vh)), Some(f)) = (s.view_frame(), s.sel_clip().map(|c| c.filters.clone())) {
            // A 4:5 box in the top part of the turned picture.
            let mut v = hasami_core::project::Crop::centred(vw, vh, 4.0, 5.0);
            v.y = 0.05;
            if let Some(c) = s.doc.clip_mut(id) {
                c.filters.crop = Some(f.crop_from_view(v));
            }
        }
        s.crop_aspect = Some(0.8);
        s.toggle_crop_edit();
        s.seek_exact(18.5);
    }
}

/// Scene cuts, two markers and loud-section suggestions on the timeline.
fn scene_marks(s: &mut State) {
    let Some(src) = source(s) else { return };
    if let Some(x) = s.doc.source_mut(src) {
        x.scenes = vec![4.5, 9.0, 13.25, 17.5, 22.0, 27.75, 33.0];
        x.markers = vec![11.0, 24.5];
    }
    if let Some(m) = s.media.get_mut(&src) {
        m.loud = vec![(14.2, 16.8), (29.0, 31.5)];
    }
    if let Some(id) = s.doc.add_clip(src, 4.5, 9.0) {
        s.select(Some(id));
    }
    s.seek_exact(11.0);
}

/// The real analysis on the scene clip (`$HASAMI_SCENE_FILE` to pick another): scene cuts,
/// one clip per scene, and the loud sections.
fn scene_analyse(s: &mut State) {
    if source(s).is_none() {
        return;
    }
    crate::analysis::split_at_scenes(s);
    crate::analysis::find_loud(s);
    let (scenes, clips) = (s.cur_source().map_or(0, |x| x.scenes.len()), s.doc.clips.len());
    let loud = s.cur.and_then(|c| s.media.get(&c)).map_or(0, |m| m.loud.len());
    println!("hasami: analyse: {scenes} scene cut(s), {clips} clip(s), {loud} loud section(s)");
    for t in &mut s.toasts {
        t.until = None;
    }
}

/// `G` searching: pressed at 50 s, the stretch 20–80 s read so far, one steady 35%; the
/// playhead has moved on to 65 s, the flag stays where G was pressed.
fn scene_g_searching(s: &mut State) {
    if five_scenes(s).is_none() {
        return;
    }
    s.seek_exact(65.0);
    s.set_view(0.0, 120.0);
    if let Some(m) = s.cur.and_then(|c| s.media.get_mut(&c)) {
        m.scan = Some(crate::analysis::Scan { frac: 0.35, cancel: Default::default(), then: crate::analysis::Then::Here(50.0, false), token: 0, window: Some((20.0, 80.0)) });
    }
}

/// The list of past messages, with the bell in the status bar showing the unread count.
fn scene_messages(s: &mut State) {
    clips(s);
    s.toast(ToastKind::Ok, "3 clips from the scenes", "Delete the ones you don't want.");
    s.toast_saved("Project saved", std::env::temp_dir());
    s.toast(ToastKind::Info, "No black bars found", "The picture fills the frame.");
    s.toast(ToastKind::Info, "No black bars found", "The picture fills the frame.");
    s.toast(ToastKind::Warn, "Bars removed, but they change", "Most of the video is 2.35:1; some parts differ. Check the crop on the preview.");
    s.toast(ToastKind::Error, "Scene detection failed", "ffmpeg: the file ended early");
    s.messages[0].at -= std::time::Duration::from_secs(300);
    s.messages[1].at -= std::time::Duration::from_secs(190);
    s.messages[2].at -= std::time::Duration::from_secs(45);
    s.open_messages();
}

/// A message came; the toast is still up and the bell counts it.
fn scene_bell(s: &mut State) {
    clips(s);
    s.toast(ToastKind::Info, "No black bars found", "The picture fills the frame.");
}

fn scene_scanning(s: &mut State) {
    if let Some(src) = clips(s)
        && let Some(m) = s.cur.and_then(|c| s.media.get_mut(&c))
    {
        let _ = src;
        m.scan = Some(crate::analysis::Scan { frac: 0.43, cancel: Default::default(), then: crate::analysis::Then::Nothing, token: 0, window: None });
    }
}

/// The workspace with no clip selected: the inspector shows the source's facts.
fn scene_library(s: &mut State) {
    if clips(s).is_some() {
        s.select(None);
    }
}

fn scene_palette(s: &mut State) {
    clips(s);
    crate::ui::palette::open(s);
    s.palette.replace_text("clip");
}

fn scene_toasts(s: &mut State) {
    clips(s);
    s.toast(ToastKind::Info, "Nothing to split", "Put the playhead inside a clip first.");
    s.error_toast("Can't open this project", "Not a Hasami project (expected value at line 1 column 1).");
    s.toast_file("Exported · 8.7 MB of 10 MB", "Sun touches the ridge.mp4 · 1280×720 · 5.7 s · copied to the clipboard", PathBuf::from("/tmp/hasami/Sun touches the ridge.mp4"));
    for t in &mut s.toasts {
        t.until = None;
    }
}

/// The kinds side by side (the stack shows two; the chip counts the rest) and the same message
/// three times as one toast.
fn scene_toasts_kinds(s: &mut State) {
    clips(s);
    s.toast(ToastKind::Info, "No black bars found", "The picture fills the frame.");
    s.toast(ToastKind::Ok, "Black bars removed (16:9)", "Adjust the handles on the preview if needed.");
    for _ in 0..3 {
        s.toast(ToastKind::Info, "Nothing to split", "Put the playhead inside a clip first.");
    }
    s.toast(ToastKind::Warn, "Using x264", "This ffmpeg has no h264_nvenc.");
    for t in &mut s.toasts {
        t.until = None;
    }
}

/// New clips: Show and Undo.
fn scene_toasts_undo(s: &mut State) {
    clips(s);
    let ids: Vec<u64> = s.doc.clips.iter().map(|c| c.id).collect();
    s.edit(|d| d.crossfade = 0.5);
    s.toast_clips("3 clips from the scenes", "Delete the ones you don't want.", ids);
    s.toast_undo(ToastKind::Info, "Removed 2 sources", "");
    for t in &mut s.toasts {
        t.until = None;
    }
}

/// A message while the Export sheet is open: bottom left, clear of the sheet's buttons.
fn scene_toasts_sheet(s: &mut State) {
    clips(s);
    s.sheet = Sheet::Export;
    s.error_toast("Export failed: disk full", "Free some space, then try again.");
    s.toast(ToastKind::Warn, "Using x264", "This ffmpeg has no h264_nvenc.");
}

fn scene_missing(s: &mut State) {
    s.add_sources(&[PathBuf::from("/nowhere/Lost holiday.mkv")]);
}

/// A file that is not a video at all: an error card and a message, never a crash or a hang.
fn scene_corrupt(s: &mut State) {
    match preview::start_headless(&s.surface, &s.live) {
        Ok(p) => s.player = Some(p),
        Err(e) => eprintln!("hasami: scene player: {e}"),
    }
    let dir = std::env::temp_dir().join("hasami-scenes");
    let _ = std::fs::create_dir_all(&dir);
    let junk = dir.join("Broken download.mp4");
    let _ = std::fs::write(&junk, b"this is not a video, just some text with an .mp4 name\n".repeat(64));
    s.add_paths(&[junk]);
}

/// The end-to-end check: opens `$HASAMI_SCENE_FILE`, marks 1 s → 4 s with the same actions
/// the I and O keys run, and exports it with `$HASAMI_E2E_TARGET` (Discord by default) into
/// the output folder. The export runs to the end before the snapshot is taken.
fn scene_e2e(s: &mut State) {
    if source(s).is_none() {
        return;
    }
    // `HASAMI_E2E_RANGE=10,610` cuts another stretch (seconds).
    let (a, b) = std::env::var("HASAMI_E2E_RANGE").ok().and_then(|r| r.split_once(',').and_then(|(a, b)| Some((a.trim().parse().ok()?, b.trim().parse().ok()?)))).unwrap_or((1.0, 4.0));
    s.seek_exact(a);
    s.mark_in();
    s.seek_exact(b);
    s.mark_out();
    // `HASAMI_E2E_ORIENT=cw,h` turns and mirrors the clip with the inspector's actions (cw,
    // ccw, h, v), and `HASAMI_E2E_CROP=4:5` crops it to that shape of the turned picture.
    for op in std::env::var("HASAMI_E2E_ORIENT").unwrap_or_default().split(',') {
        match op.trim() {
            "cw" => s.turn_clip(true),
            "ccw" => s.turn_clip(false),
            "h" => s.flip_clip(true),
            "v" => s.flip_clip(false),
            _ => {}
        }
    }
    if let Some((a, b)) = std::env::var("HASAMI_E2E_CROP").ok().and_then(|r| r.split_once(':').and_then(|(a, b)| Some((a.trim().parse::<f64>().ok()?, b.trim().parse::<f64>().ok()?))))
        && let (Some((vw, vh)), Some(id)) = (s.view_frame(), s.sel)
    {
        s.edit(|d| {
            if let Some(c) = d.clip_mut(id) {
                c.filters.crop = Some(c.filters.crop_from_view(hasami_core::project::Crop::centred(vw, vh, a, b)));
            }
        });
    }
    // `HASAMI_E2E_BARS=1` presses Frame → Remove black bars (the real search, headless).
    if std::env::var_os("HASAMI_E2E_BARS").is_some() {
        crate::analysis::remove_bars(s);
    }
    // `HASAMI_E2E_SIZE=720p` (or auto, source, 1280w, 600h) sets the export's output size.
    match std::env::var("HASAMI_E2E_SIZE").unwrap_or_default().trim() {
        "" => {}
        "auto" => s.doc.resolution = hasami_core::project::Resolution::Auto,
        "source" => s.doc.resolution = hasami_core::project::Resolution::Source,
        other => {
            if let Some(r) = hasami_core::project::Resolution::parse(other) {
                s.doc.resolution = r;
            }
        }
    }
    let target = std::env::var("HASAMI_E2E_TARGET").unwrap_or_else(|_| "discord-free".into());
    s.x.pick_target(&target);
    // `HASAMI_E2E_FORMAT=mp4` picks one of the target's formats (webm, x264, vp8…).
    s.doc.format = std::env::var("HASAMI_E2E_FORMAT").ok().filter(|f| !f.is_empty());
    crate::export::start(s);
    for t in &mut s.toasts {
        t.until = None;
    }
}

/// Another synthetic clip for the multi-source scenes, made once next to the scene clip.
fn extra_file(name: &str, look: usize, w: u32, h: u32, secs: u32) -> Option<PathBuf> {
    let dir = scene_file().ok()?.parent()?.to_path_buf();
    let clip = dir.join(name);
    if !clip.exists() {
        let tmp = dir.join(format!("making-{look}.mp4"));
        if let Err(e) = mock::footage::make_clip(&mock::footage::LOOKS[look], &tmp, w, h, 24, secs) {
            eprintln!("hasami: scene clip: {e}");
            return None;
        }
        std::fs::rename(&tmp, &clip).ok()?;
    }
    Some(clip)
}

/// Three sources (one of them portrait) with clips on each.
pub fn multi(s: &mut State) -> Vec<u64> {
    let Some(first) = clips(s) else { return vec![] };
    let _ = first;
    let a = s.cur.unwrap_or_default();
    let files = [extra_file("Blue hour harbour.mp4", 1, 640, 360, 20), extra_file("Pink sky, phone.mp4", 2, 360, 640, 16)];
    let paths: Vec<PathBuf> = files.into_iter().flatten().collect();
    s.add_paths(&paths);
    let ids: Vec<u64> = s.doc.sources.iter().map(|x| x.id).collect();
    for (id, ranges) in ids.iter().skip(1).zip([vec![(2.0, 6.5, "Boats come in"), (11.0, 14.0, "")], vec![(3.0, 8.0, "Pink sky")]]) {
        for (x, y, l) in ranges {
            if let Some(c) = s.doc.add_clip(*id, x, y) {
                s.doc.clip_mut(c).unwrap().label = l.into();
            }
        }
    }
    s.set_current(a);
    // Three files at once open the overview; the scenes start in the workspace.
    s.close_overview();
    // What the rail asks for once it shows their clips (a snapshot is its first frame).
    for id in &ids {
        crate::work::full(s, *id);
    }
    s.history.clear();
    ids
}

pub fn scene_multi(s: &mut State) {
    let ids = multi(s);
    if ids.len() > 2 {
        s.pick_run(ids[1], ids[2]);
    }
    s.select(None);
}

/// The Sources column in Select mode: checkboxes on the cards, nothing picked beyond the shown
/// one.
fn scene_select(s: &mut State) {
    multi(s);
    s.select(None);
    s.select_mode = true;
}

/// One workspace: the Sources column, the open source with its clips, the inspector.
fn scene_workspace(s: &mut State) {
    scene_multi_cut(s);
}

/// The column folded to its strip of posters (as Ctrl+B leaves it).
fn scene_workspace_folded(s: &mut State) {
    scene_multi_cut(s);
    s.x.settings.sources_collapsed = true;
}

/// The stacked layout (a 1000 px window) on its Sources pane.
fn scene_workspace_narrow(s: &mut State) {
    scene_multi_cut(s);
    s.pane = Pane::Sources;
}

/// Links reading and downloading while the column is folded: the strip counts them.
fn scene_workspace_links(s: &mut State) {
    scene_multi_cut(s);
    s.x.settings.sources_collapsed = true;
    crate::download::scenes::add_cards(s);
}

/// The Library overview over the workspace (Ctrl+L).
fn scene_overview(s: &mut State) {
    scene_multi_cut(s);
    s.open_overview();
}

/// The overview in Select mode, two picked.
fn scene_overview_select(s: &mut State) {
    let ids = multi(s);
    s.select(None);
    s.open_overview();
    s.select_mode = true;
    if ids.len() > 2 {
        s.pick_run(ids[0], ids[1]);
    }
}

fn scene_overview_many(s: &mut State) {
    scene_many(s);
    s.open_overview();
}

fn scene_overview_many_picked(s: &mut State) {
    scene_many(s);
    s.open_overview();
    s.pick_all_sources();
}

/// A session saved with the third source open and the column scrolled: it comes back so.
fn scene_restored(s: &mut State) {
    scene_many(s);
    let ids: Vec<u64> = s.doc.sources.iter().map(|x| x.id).collect();
    let view = hasami_core::project::View { shown: ids.get(40).copied(), clip: None, picked: Vec::new(), scroll: 40.0 * 54.0, overview: false };
    s.restore_view(&view);
}

fn scene_multi_cut(s: &mut State) {
    let ids = multi(s);
    s.close_overview();
    if let Some(id) = ids.get(1) {
        s.set_current(*id);
        s.seek_exact(4.0);
    }
}

fn scene_multi_export(s: &mut State) {
    multi(s);
    s.doc.merge = hasami_core::project::Merge::Sequence;
    s.doc.crossfade = 0.5;
    crate::ui::export::open(s);
}

fn scene_multi_grid(s: &mut State) {
    multi(s);
    s.doc.merge = hasami_core::project::Merge::Grid;
    s.doc.grid = hasami_core::grid::GridLayout::preset(hasami_core::grid::Preset::Four);
    crate::ui::export::open(s);
}

/// Convert whole end to end through the Library and the sheets: every video of
/// `$HASAMI_E2E_DIR` (sub-folders too) to `$HASAMI_E2E_TARGET`, converted before the snapshot
/// of the queue.
/// The output folder is `$XDG_VIDEOS_DIR/Hasami` as always.
fn scene_e2e_batch(s: &mut State) {
    let Some(dir) = std::env::var_os("HASAMI_E2E_DIR").map(PathBuf::from) else {
        eprintln!("hasami: e2e-batch needs HASAMI_E2E_DIR");
        return;
    };
    s.batch.target = std::env::var("HASAMI_E2E_TARGET").unwrap_or_else(|_| "discord-free".into());
    s.batch.format = std::env::var("HASAMI_E2E_FORMAT").ok().filter(|f| !f.is_empty());
    s.batch.recursive = true;
    if let Some(n) = std::env::var("HASAMI_E2E_FIRST").ok().and_then(|v| v.parse::<f64>().ok()) {
        s.batch.part = crate::batch::Part::First;
        s.batch.first.replace_text(crate::kit::trim_float(n));
    }
    // As a user would: the folder into the Library, every source picked, Convert whole.
    s.add_paths(&[dir]);
    s.pick_all_sources();
    crate::batch::convert_picked(s);
    crate::batch::go(s);
    for t in &mut s.toasts {
        t.until = None;
    }
}

/// Clips from several files merged into one export: the first `$HASAMI_E2E_LEN` seconds (3 by
/// default) of each file in `$HASAMI_E2E_FILES` (separated by `|`), as one sequence with a
/// `$HASAMI_E2E_XFADE` crossfade (0.5), or a grid with `HASAMI_E2E_MERGE=grid`.
fn scene_e2e_merge(s: &mut State) {
    let files: Vec<PathBuf> = std::env::var("HASAMI_E2E_FILES").unwrap_or_default().split('|').filter(|f| !f.is_empty()).map(PathBuf::from).collect();
    if files.len() < 2 {
        eprintln!("hasami: e2e-merge needs two files or more in HASAMI_E2E_FILES");
        return;
    }
    let len: f64 = std::env::var("HASAMI_E2E_LEN").ok().and_then(|v| v.parse().ok()).unwrap_or(3.0);
    s.add_paths(&files);
    let ids: Vec<u64> = s.doc.sources.iter().map(|x| x.id).collect();
    for id in ids {
        let dur = s.doc.source(id).map_or(0.0, |x| x.duration());
        s.doc.add_clip(id, 0.0, len.min(dur));
    }
    match std::env::var("HASAMI_E2E_MERGE").as_deref() {
        Ok("grid") => {
            s.doc.merge = hasami_core::project::Merge::Grid;
            s.doc.grid = hasami_core::grid::GridLayout::preset(if s.doc.clips.len() > 2 { hasami_core::grid::Preset::Four } else { hasami_core::grid::Preset::SideBySide });
        }
        _ => {
            s.doc.merge = hasami_core::project::Merge::Sequence;
            s.doc.crossfade = std::env::var("HASAMI_E2E_XFADE").ok().and_then(|v| v.parse().ok()).unwrap_or(0.5);
        }
    }
    s.x.pick_target(&std::env::var("HASAMI_E2E_TARGET").unwrap_or_else(|_| "discord-free".into()));
    crate::export::start(s);
    for t in &mut s.toasts {
        t.until = None;
    }
}

/// A library of 150 sources (the shown one is real, with clips; the others are made up with
/// their probe and poster in place), for layout and frame-time checks.
fn scene_many(s: &mut State) {
    if clips(s).is_none() {
        return;
    }
    let (pw, ph) = crate::work::POSTER;
    let posters: Vec<rune::Pixels> = mock::footage::LOOKS
        .iter()
        .filter_map(|look| {
            let mut v = mock::footage::render(look, pw, ph, look.thumb_t, 0.0, 1).ok()?;
            let p = rune::Pixels::new();
            p.set(pw, ph, v.remove(0));
            Some(p)
        })
        .collect();
    let codecs = [("h264", 1920, 1080), ("hevc", 3840, 2160), ("vp9", 1280, 720), ("h264", 1080, 1920), ("av1", 2560, 1440)];
    let names = ["Harbour at dawn", "Phone - market", "Drone over the ridge", "Night street", "Kids on the beach", "Old camcorder", "Sunset timelapse", "Stream highlights", "Rain on the window", "Train window"];
    for i in 1..150 {
        let (vc, w, h) = codecs[i % codecs.len()];
        let name = format!("{} {:03}.mp4", names[i % names.len()], i);
        let id = s.doc.add_source(PathBuf::from(format!("/demo/Videos/Library/{name}")));
        let dur = 12.0 + (i * 37 % 900) as f64;
        s.doc.source_mut(id).unwrap().info = Some(hasami_core::probe::MediaInfo { duration: dur, width: w, height: h, fps: 30.0, vcodec: vc.into(), acodec: "aac".into(), has_video: true, has_audio: true, size_bytes: (dur * 900_000.0) as u64, ..Default::default() });
        let m = crate::state::SourceMedia { poster: posters.get(i % posters.len().max(1)).cloned(), light: crate::work::Light::Done, ..Default::default() };
        s.media.insert(id, m);
    }
    s.history.clear();
    s.select(None);
}

/// The scene clip's source with `per` clips, then `sources - 1` more sources (posters, no
/// files) with `per` clips each: the review and the Sources column with many clips.
pub fn many_clips(s: &mut State, sources: usize, per: usize) {
    let Some(first) = source(s) else { return };
    let (pw, ph) = crate::work::POSTER;
    let posters: Vec<rune::Pixels> = mock::footage::LOOKS
        .iter()
        .filter_map(|look| {
            let mut v = mock::footage::render(look, pw, ph, look.thumb_t, 0.0, 1).ok()?;
            let p = rune::Pixels::new();
            p.set(pw, ph, v.remove(0));
            Some(p)
        })
        .collect();
    let names = ["Harbour at dawn", "Phone - market", "Drone over the ridge", "Night street", "Kids on the beach", "Old camcorder", "Sunset timelapse", "Stream highlights"];
    let mut ids = vec![first];
    for i in 1..sources {
        let name = format!("{} {:03}.mp4", names[i % names.len()], i);
        let id = s.doc.add_source(PathBuf::from(format!("/demo/Videos/Library/{name}")));
        let (w, h, hdr) = if i % 5 == 2 { (3840, 2160, true) } else { (1920, 1080, false) };
        let info = hasami_core::probe::MediaInfo {
            duration: 900.0,
            width: w,
            height: h,
            fps: 30.0,
            vcodec: if hdr { "hevc".into() } else { "h264".into() },
            acodec: "aac".into(),
            has_video: true,
            has_audio: true,
            size_bytes: 800_000_000,
            hdr: hdr.then(|| hasami_core::probe::Hdr { transfer: "smpte2084".into(), primaries: "bt2020".into(), matrix: "bt2020nc".into(), ..Default::default() }),
            ..Default::default()
        };
        s.doc.source_mut(id).unwrap().info = Some(info);
        let m = crate::state::SourceMedia { poster: posters.get(i % posters.len().max(1)).cloned(), light: crate::work::Light::Done, full: true, ..Default::default() };
        s.media.insert(id, m);
        ids.push(id);
    }
    let lens = [6.0, 14.0, 3.5, 28.0, 9.0];
    for (k, src) in ids.iter().enumerate() {
        let dur = if k == 0 { s.doc.source(*src).map_or(30.0, |x| x.duration()) } else { 900.0 };
        let step = (dur / per as f64).max(1.0);
        for j in 0..per {
            let a = j as f64 * step;
            let len = if k == 0 { (step * 0.8).min(lens[j % lens.len()]) } else { lens[(j + k) % lens.len()] };
            s.doc.add_clip(*src, a, (a + len).min(dur));
        }
    }
    if let Some(c) = s.doc.clips.get(2).map(|c| c.id).and_then(|id| s.doc.clip_mut(id)) {
        c.label = "Sun touches the ridge".into();
    }
    s.history.clear();
    s.select(None);
}

/// Eight sources with clips: the open one's clips under it, the others one row each.
fn scene_column_clips(s: &mut State) {
    many_clips(s, 8, 4);
    if let Some(id) = s.doc.clips.iter().find(|c| Some(c.source) == s.cur).map(|c| c.id).and_then(|_| s.doc.clips.get(1).map(|c| c.id)) {
        s.select(Some(id));
    }
}

/// The same, with a folded source opened by its chevron.
fn scene_column_unfolded(s: &mut State) {
    scene_column_clips(s);
    if let Some(id) = s.doc.sources.get(2).map(|x| x.id) {
        s.toggle_unfolded(id);
    }
}

/// "All clips" on: every source's clips under it.
fn scene_column_all(s: &mut State) {
    scene_column_clips(s);
    s.x.settings.all_clips = true;
}

/// 150 sources, 5 clips each on every tenth: the column's frame budget with clips.
fn scene_column_150(s: &mut State) {
    scene_many(s);
    let ids: Vec<u64> = s.doc.sources.iter().map(|x| x.id).step_by(10).collect();
    for id in ids {
        for j in 0..5 {
            s.doc.add_clip(id, j as f64 * 2.0, j as f64 * 2.0 + 1.5);
        }
        // No file behind these: mark their timeline work done, as a headless run would
        // otherwise call ffmpeg on the UI thread (the window does it on a thread).
        if let Some(m) = s.media.get_mut(&id) {
            m.full = true;
        }
    }
    s.history.clear();
}

fn scene_many_picked(s: &mut State) {
    scene_many(s);
    s.pick_all_sources();
}

/// 150 real files (links to the scene clips) added as a folder: only the rows on screen get
/// probed and a poster; the count goes to stdout.
fn scene_many_lazy(s: &mut State) {
    let Ok(first) = scene_file() else { return };
    let files: Vec<PathBuf> = [Some(first), extra_file("Blue hour harbour.mp4", 1, 640, 360, 20), extra_file("Pink sky, phone.mp4", 2, 360, 640, 16)].into_iter().flatten().collect();
    let dir = std::env::temp_dir().join("hasami-scenes").join("many");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    for i in 0..150 {
        let link = dir.join(format!("Clip {i:03}.mp4"));
        if !link.exists() {
            #[cfg(unix)]
            let _ = std::os::unix::fs::symlink(&files[i % files.len()], &link);
        }
    }
    match preview::start_headless(&s.surface, &s.live) {
        Ok(p) => s.player = Some(p),
        Err(e) => eprintln!("hasami: scene player: {e}"),
    }
    s.add_paths(&[dir]);
    let probed = s.doc.sources.iter().filter(|x| x.info.is_some()).count();
    println!("hasami: {} sources, {probed} probed when added", s.doc.sources.len());
}
