//! First-run tips point to a control and appear once, when the action becomes relevant.
//! Nothing here runs on a timer: a tip is due from the state alone, the view draws it, and a
//! press (or Esc) retires it. This file is the logic and the placement; the drawing is
//! `ui/tips.rs`.

use crate::state::{Sheet, State};

/// Which side of the control a tip sits on. The arrow is on the tip's near edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Right,
    Left,
    Below,
    Above,
}

pub struct Tip {
    /// Remembered in `Settings::tips_seen`.
    pub id: &'static str,
    /// 12 words or fewer; keys as `Label (Key)`.
    pub text: &'static str,
    /// The keys of the control it explains (the first one on screen). None on screen, no tip.
    pub anchors: &'static [&'static str],
    /// Where to try to put it, in order.
    pub sides: &'static [Side],
    /// Outline the control, for when the tip sits further off (past the preview's transport).
    pub ring: bool,
}

/// In the order they come up. A tip is due when it applies and the ones before it that apply
/// were seen.
pub const TIPS: &[Tip] = &[
    Tip { id: "drop", text: "Drop videos or links here, or paste (Ctrl+V)", anchors: &["drop-zone"], sides: &[Side::Right, Side::Left, Side::Above, Side::Below], ring: false },
    Tip { id: "clip", text: "Clip here (B), This scene (G) or Whole video (W)", anchors: &["add-clip"], sides: &[Side::Above], ring: true },
    Tip { id: "target", text: "Export (Ctrl+E) reviews every clip and its preset first", anchors: &["export"], sides: &[Side::Below, Side::Left], ring: true },
    Tip { id: "range", text: "Mark a range: In (I) then Out (O), or Range (V)", anchors: &["tl-panel"], sides: &[Side::Above], ring: true },
    Tip { id: "menu", text: "Right-click a clip or the timeline for more actions", anchors: &["tl-panel"], sides: &[Side::Above], ring: true },
    Tip { id: "convert", text: "Select several videos, then Convert whole… for all at once", anchors: &["convert-one"], sides: &[Side::Right, Side::Below], ring: true },
    Tip { id: "bell", text: "Your export is done. The bell keeps all messages", anchors: &["messages"], sides: &[Side::Above, Side::Left], ring: true },
];

/// The tip's box, in points. Every tip is the same size, so the placement is known before it
/// is built.
pub const SIZE: [f32; 2] = [284.0, 96.0];
/// Room for the arrow between a tip and its control.
const GAP: f32 = 12.0;
/// The least distance to the window's edge.
const MARGIN: f32 = 8.0;
/// The toast column (top right, under the top bar), kept clear so a tip never hides a message.
pub const TOAST_W: f32 = 316.0;
pub const TOAST_TOP: f32 = 56.0;
pub const TOAST_H: f32 = 290.0;

fn seen(s: &State, id: &str) -> bool {
    s.x.settings.tips_seen.iter().any(|t| t == id)
}

/// A video is open in the workspace (not under the overview).
fn shown(s: &State) -> bool {
    !s.is_home() && !s.shows_overview()
}

/// The moment a tip is about: true while it would help.
fn applies(id: &str, s: &State) -> bool {
    match id {
        "drop" => s.is_home(),
        "clip" => shown(s) && s.doc.clips.is_empty(),
        "target" => shown(s) && !s.doc.clips.is_empty() && s.x.jobs.is_empty() && !s.rv.open,
        "range" => shown(s),
        "menu" => shown(s) && !s.doc.clips.is_empty(),
        "convert" => s.doc.sources.len() >= 2,
        "bell" => s.x.jobs.iter().any(|j| matches!(j.state, crate::export::JobState::Done)),
        _ => false,
    }
}

/// The user already did what the tip says: it is retired without being shown.
fn done(id: &str, s: &State) -> bool {
    match id {
        "drop" => !s.is_home(),
        "clip" => !s.doc.clips.is_empty(),
        "target" => !s.x.jobs.is_empty() || s.rv.open,
        "convert" => !s.batch.rows.is_empty(),
        _ => false,
    }
}

/// Something is going on that a note must not sit over: a sheet or a menu, a drag, playback,
/// files being dragged in.
pub fn blocked(s: &State) -> bool {
    s.sheet != Sheet::None || s.cut.menu.is_some() || s.find_menu || s.crop_menu || s.scrub.is_some() || s.drag.is_some() || s.pick_drag.is_some() || s.drop_hover || !s.paused
}

/// The tip to show now, from the state alone (the view still needs its control on screen).
pub fn due(s: &State) -> Option<&'static Tip> {
    if s.x.settings.tips_off || blocked(s) {
        return None;
    }
    TIPS.iter().find(|t| !seen(s, t.id) && applies(t.id, s))
}

/// Marks the tips whose job the user already did. Cheap (a few comparisons); true when the
/// tip on screen changes because of it.
pub fn retire(s: &mut State) -> bool {
    if s.x.settings.tips_off {
        return false;
    }
    let shown = due(s).map(|t| t.id);
    let gone: Vec<&'static str> = TIPS.iter().filter(|t| !seen(s, t.id) && done(t.id, s)).map(|t| t.id).collect();
    if gone.is_empty() {
        return false;
    }
    s.x.settings.tips_seen.extend(gone.iter().map(|g| g.to_string()));
    s.save_settings();
    due(s).map(|t| t.id) != shown
}

/// "Got it" (and Esc): this tip is seen.
pub fn got_it(s: &mut State) {
    if let Some(id) = s.tip_drawn.get() {
        if !seen(s, id) {
            s.x.settings.tips_seen.push(id.to_string());
        }
        s.tip_drawn.set(None);
        s.save_settings();
    }
}

/// "Hide tips": no more until Settings brings them back.
pub fn hide(s: &mut State) {
    s.x.settings.tips_off = true;
    s.tip_drawn.set(None);
    s.save_settings();
    s.toast(crate::state::ToastKind::Info, "Tips are hidden", "Settings has Show tips again.");
}

/// Settings → "Show tips again": every tip can come up once more.
pub fn show_again(s: &mut State) {
    s.x.settings.tips_off = false;
    s.x.settings.tips_seen.clear();
    s.save_settings();
}

/// What Settings says next to the button.
pub fn summary(s: &State) -> String {
    if s.x.settings.tips_off {
        return "Tips are hidden.".into();
    }
    let n = TIPS.iter().filter(|t| seen(s, t.id)).count();
    format!("{n} of {} tips seen.", TIPS.len())
}

/// Where a tip went: its top-left corner, the side of the control it is on, and where along
/// its near edge the arrow sits (from the tip's top or left).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed {
    pub pos: [f32; 2],
    pub side: Side,
    pub arrow: f32,
}

type Rect = [f32; 4];

fn hits(a: Rect, b: Rect) -> bool {
    a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
}

/// Puts a tip of `size` next to `anchor` inside `win`, on the first of `sides` where it does
/// not cover a `keep` rectangle; flipped like a context menu. When a side is blocked only by
/// a rectangle beyond the control (the preview's transport above the timeline's buttons),
/// the tip slides away from the control past it, the arrow still pointing back. `None` when
/// no side works: then no tip is better than a tip in the way.
pub fn place(anchor: Rect, size: [f32; 2], win: Rect, keep: &[Rect], sides: &[Side]) -> Option<Placed> {
    let [w, h] = size;
    let (left, top, right, bottom) = (win[0] + MARGIN, win[1] + MARGIN, win[0] + win[2] - MARGIN, win[1] + win[3] - MARGIN);
    if right - left < w || bottom - top < h {
        return None;
    }
    let (cx, cy) = (anchor[0] + anchor[2] / 2.0, anchor[1] + anchor[3] / 2.0);
    for &side in sides {
        // Along the near edge: centred on the control, kept inside the window.
        let along_x = (cx - w / 2.0).clamp(left, right - w);
        let along_y = (cy - h / 2.0).clamp(top, bottom - h);
        let (mut x, mut y) = match side {
            Side::Right => (anchor[0] + anchor[2] + GAP, along_y),
            Side::Left => (anchor[0] - GAP - w, along_y),
            Side::Below => (along_x, anchor[1] + anchor[3] + GAP),
            Side::Above => (along_x, anchor[1] - GAP - h),
        };
        // Slide away from the control past what is in the way.
        for _ in 0..keep.len() + 1 {
            let Some(k) = keep.iter().find(|k| hits([x, y, w, h], **k)) else { break };
            match side {
                Side::Right => x = k[0] + k[2] + 4.0,
                Side::Left => x = k[0] - 4.0 - w,
                Side::Below => y = k[1] + k[3] + 4.0,
                Side::Above => y = k[1] - 4.0 - h,
            }
        }
        let rect = [x, y, w, h];
        let inside = x >= left - 0.5 && y >= top - 0.5 && x + w <= right + 0.5 && y + h <= bottom + 0.5;
        if !inside || keep.iter().any(|k| hits(rect, *k)) || hits(rect, anchor) {
            continue;
        }
        let arrow = match side {
            Side::Above | Side::Below => (cx - x).clamp(20.0, w - 20.0),
            Side::Left | Side::Right => (cy - y).clamp(20.0, h - 20.0),
        };
        return Some(Placed { pos: [x, y], side, arrow });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Sheet;

    const WIN: Rect = [0.0, 0.0, 1360.0, 860.0];

    fn state() -> State {
        let mut s = State::new(rune::NativeSurface::new(), std::sync::Arc::new(crate::preview::Live2::new()));
        s.x.settings.tips_off = false;
        s
    }

    fn with_video(s: &mut State, name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("hasami-tips-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.mp4");
        std::fs::write(&f, b"x").unwrap();
        s.add_paths(std::slice::from_ref(&f));
        let id = s.doc.sources[0].id;
        s.doc.source_mut(id).unwrap().info = Some(hasami_core::probe::MediaInfo { duration: 60.0, fps: 25.0, width: 1280, height: 720, has_video: true, ..Default::default() });
        dir
    }

    #[test]
    fn tips_come_one_at_a_time_in_order() {
        let mut s = state();
        assert_eq!(due(&s).map(|t| t.id), Some("drop"));
        // A video opens: the drop tip is moot, the clip keys come up.
        let dir = with_video(&mut s, "order");
        // (The drop tip was never on screen, so retiring it changes nothing visible.)
        assert!(!retire(&mut s));
        assert!(s.x.settings.tips_seen.contains(&"drop".to_string()));
        assert_eq!(due(&s).map(|t| t.id), Some("clip"));
        // Got it moves on, once, and is remembered.
        s.tip_drawn.set(Some("clip"));
        got_it(&mut s);
        assert_eq!(due(&s).map(|t| t.id), Some("range"));
        assert!(s.x.settings.tips_seen.contains(&"clip".to_string()));
        assert_eq!(s.tip_drawn.get(), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn nothing_shows_during_a_drag_a_sheet_a_menu_or_playback() {
        let mut s = state();
        let dir = with_video(&mut s, "blocked");
        assert!(due(&s).is_some());
        s.sheet = Sheet::Keys;
        assert!(due(&s).is_none());
        s.sheet = Sheet::None;
        s.find_menu = true;
        assert!(due(&s).is_none());
        s.find_menu = false;
        s.paused = false;
        assert!(due(&s).is_none());
        s.paused = true;
        s.pick_drag = Some(1);
        assert!(due(&s).is_none());
        s.pick_drag = None;
        s.drop_hover = true;
        assert!(due(&s).is_none());
        s.drop_hover = false;
        assert!(due(&s).is_some());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn hide_stops_them_and_show_again_brings_them_back() {
        let mut s = state();
        s.tip_drawn.set(Some("drop"));
        got_it(&mut s);
        assert_eq!(summary(&s), "1 of 7 tips seen.");
        hide(&mut s);
        assert!(due(&s).is_none());
        assert_eq!(summary(&s), "Tips are hidden.");
        assert!(s.toasts.iter().any(|t| t.title == "Tips are hidden"));
        show_again(&mut s);
        assert_eq!(due(&s).map(|t| t.id), Some("drop"));
        assert_eq!(summary(&s), "0 of 7 tips seen.");
    }

    #[test]
    fn doing_the_thing_retires_its_tip_without_showing_it() {
        let mut s = state();
        let dir = with_video(&mut s, "retire");
        let id = s.doc.sources[0].id;
        s.doc.add_clip(id, 5.0, 10.0).unwrap();
        // The view already moved on to the target tip (the clip tip no longer applies);
        // retiring only writes the clip tip down as seen.
        retire(&mut s);
        // The clip tip is gone for good; the target tip is next, then the range tip.
        assert!(s.x.settings.tips_seen.contains(&"clip".to_string()));
        assert_eq!(due(&s).map(|t| t.id), Some("target"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn tips_are_short_and_plain() {
        for t in TIPS {
            let words = t.text.split_whitespace().count();
            assert!(words <= 12, "{}: {words} words", t.id);
            assert!(!t.sides.is_empty());
        }
        let mut ids: Vec<&str> = TIPS.iter().map(|t| t.id).collect();
        ids.dedup();
        assert_eq!(ids.len(), TIPS.len());
        assert!((5..=7).contains(&TIPS.len()));
    }

    #[test]
    fn a_tip_goes_beside_its_control() {
        let anchor = [300.0, 300.0, 100.0, 40.0];
        let p = place(anchor, SIZE, WIN, &[], &[Side::Right]).unwrap();
        assert_eq!(p.side, Side::Right);
        assert_eq!(p.pos[0], 412.0);
        // Centred on it, so the arrow is in the middle of the tip's left edge.
        assert!((p.arrow - SIZE[1] / 2.0).abs() < 0.01);
    }

    #[test]
    fn it_flips_when_the_window_has_no_room() {
        // A control at the right edge: Right does not fit, Left does.
        let anchor = [1250.0, 400.0, 90.0, 30.0];
        let p = place(anchor, SIZE, WIN, &[], &[Side::Right, Side::Left]).unwrap();
        assert_eq!(p.side, Side::Left);
        assert!(p.pos[0] + SIZE[0] <= anchor[0]);
        // Near the bottom: Below does not fit, Above does.
        let anchor = [600.0, 820.0, 80.0, 30.0];
        let p = place(anchor, SIZE, WIN, &[], &[Side::Below, Side::Above]).unwrap();
        assert_eq!(p.side, Side::Above);
    }

    #[test]
    fn it_stays_off_the_keep_clear_areas() {
        // The toolbar's button, the transport above it: the tip slides up past the transport.
        let anchor = [320.0, 590.0, 70.0, 30.0];
        let transport = [296.0, 515.0, 740.0, 57.0];
        let p = place(anchor, SIZE, WIN, &[transport], &[Side::Above]).unwrap();
        assert!(!hits([p.pos[0], p.pos[1], SIZE[0], SIZE[1]], transport));
        assert!(p.pos[1] + SIZE[1] <= transport[1]);
        // Nowhere to go: Above is cut by the top edge, Below slides past the keep-clear box and out.
        let lanes = [296.0, 620.0, 740.0, 200.0];
        let tight = [300.0, 40.0, 80.0, 20.0];
        assert!(place(tight, SIZE, [0.0, 0.0, 1360.0, 200.0], &[lanes, [0.0, 0.0, 1360.0, 130.0]], &[Side::Above, Side::Below]).is_none());
        // The toast column.
        let toasts = [1360.0 - TOAST_W, TOAST_TOP, TOAST_W - 16.0, TOAST_H];
        let anchor = [1300.0, 12.0, 90.0, 32.0];
        let p = place(anchor, SIZE, WIN, &[toasts], &[Side::Below, Side::Left]);
        assert!(p.is_none_or(|p| !hits([p.pos[0], p.pos[1], SIZE[0], SIZE[1]], toasts)));
    }

    #[test]
    fn it_never_covers_its_control() {
        let anchor = [500.0, 400.0, 200.0, 200.0];
        for side in [Side::Right, Side::Left, Side::Below, Side::Above] {
            if let Some(p) = place(anchor, SIZE, WIN, &[], &[side]) {
                assert!(!hits([p.pos[0], p.pos[1], SIZE[0], SIZE[1]], anchor));
            }
        }
    }

    #[test]
    fn the_arrow_stays_on_the_tip() {
        let anchor = [20.0, 400.0, 30.0, 30.0];
        let p = place(anchor, SIZE, WIN, &[], &[Side::Below]).unwrap();
        assert!(p.arrow >= 20.0 && p.arrow <= SIZE[0] - 20.0);
    }
}

/// Scenes: one per tip, each with the tips before it already seen (`--list-scenes`).
pub mod scenes {
    use super::*;
    use crate::scenes::{clips, source};

    /// Tips on, with `seen` already seen.
    fn on(s: &mut State, seen: &[&str]) {
        s.x.settings.tips_off = false;
        s.x.settings.tips_seen = seen.iter().map(|t| t.to_string()).collect();
    }

    pub fn drop(s: &mut State) {
        on(s, &[]);
    }

    pub fn clip(s: &mut State) {
        source(s);
        on(s, &[]);
    }

    pub fn target(s: &mut State) {
        clips(s);
        on(s, &["clip", "range"]);
    }

    pub fn range(s: &mut State) {
        source(s);
        on(s, &["clip"]);
    }

    pub fn menu(s: &mut State) {
        clips(s);
        on(s, &["clip", "target", "range"]);
    }

    pub fn convert(s: &mut State) {
        crate::scenes::multi(s);
        s.select(None);
        on(s, &["clip", "range", "target", "menu"]);
    }

    pub fn bell(s: &mut State) {
        crate::export::scenes::running(s);
        if let Some(j) = s.x.jobs.first_mut() {
            j.state = crate::export::JobState::Done;
        }
        on(s, &["clip", "target", "range", "menu"]);
    }

    /// A menu is open: no tip over it.
    pub fn menu_open(s: &mut State) {
        crate::scenes::scene_menu_clip(s);
        on(s, &["clip", "target"]);
    }

    /// The tip waits under a sheet.
    pub fn sheet(s: &mut State) {
        clips(s);
        on(s, &["clip", "range"]);
        s.sheet = Sheet::Keys;
    }

    /// Settings with some tips seen.
    pub fn settings(s: &mut State) {
        clips(s);
        on(s, &["clip", "range", "target"]);
        crate::ui::settings::open(s);
    }

    /// Every tip seen, or hidden: none shows.
    pub fn none(s: &mut State) {
        source(s);
        on(s, &["clip", "range"]);
        s.x.settings.tips_off = true;
    }
}
