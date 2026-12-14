//! The sequence timeline: one sequence on its own clock, as an editor.
//!
//! Over the whole workspace, opened with `S` or "Edit sequence…" (the export review, the Export
//! sheet); Esc or Done goes back there. On top, the preview (the sequence as the export makes
//! it, played from a quick render: `proxy`) and the transition picker. Under it, the
//! timeline: a ruler, the video track (one block per clip, as wide as it lasts, with its
//! pictures; transitions drawn where two blocks overlap), the clips' own sound as a thin lane,
//! and the soundtrack at its real length (its waveform, where it starts, its fade out, its
//! volume, whether it loops or stops). Left-out clips wait in a tray under it.
//!
//! Every edit is one undo step and lands in the project: the order and the clips left out
//! (`Project::story`), a clip's in and out (`Clip::start`/`end`), the transitions
//! (`transition`, `crossfade`, `story.joins`), the fill (`seq_fit`) and the soundtrack under
//! the sequence (`Project::soundtrack`).

use hasami_core::project::{Clip, DubMode, Merge};
use hasami_core::sequence::{self as seq, SizeMatch, Transition};
use rune::{Color, Cursor, Cx, Drag, El, Key, KeyEvent, Phase, Pixels, SurfaceFit, TextEdit, TextStyle, Tx, col, el, row, spacer};

use crate::icons;
use crate::kit::{self, t};
use crate::proxy::{self, Kind};
use crate::state::{Sheet, State};
use crate::ui::tlkit::{self, CLICK, Clock, Map, PAD, RULER, WAVE_RATE};

const K: Kind = Kind::Sequence;
use crate::theme::{self, PAL};

// ── State ───────────────────────────────────────────────────────────────────────────────

/// Where Done goes back to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Back {
    Review,
    Export,
}

/// A block being dragged on the timeline (the shared drags are in [`Clock::drag`]).
#[derive(Clone, Debug, PartialEq)]
pub enum SDrag {
    /// A block being moved: the seconds the pointer travelled.
    Move { id: u64, dt: f64, moved: bool },
}

/// The timeline's own state (not saved).
pub struct Ed {
    pub open: Option<Back>,
    /// The selected clip.
    pub sel: Option<u64>,
    /// The join the picker sets (the clip after it); `None` = every join.
    pub join: Option<u64>,
    pub drag: Option<SDrag>,
    /// The transition length field.
    pub secs: TextEdit,
    pub art: crate::seqart::Art,
    /// The window, the soundtrack, the preview.
    pub tl: Clock,
}

impl Default for Ed {
    fn default() -> Self {
        Ed {
            open: None,
            sel: None,
            join: None,
            drag: None,
            secs: TextEdit::new(""),
            art: Default::default(),
            tl: Clock::new(K),
        }
    }
}

impl std::fmt::Debug for Ed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ed").field("open", &self.open).field("sel", &self.sel).field("join", &self.join).field("drag", &self.drag).finish()
    }
}

// ── Geometry ────────────────────────────────────────────────────────────────────────────

/// The track names' column.
const HEADS_W: f32 = 118.0;
const TOOL_H: f32 = 40.0;
const VID: f32 = 66.0;
const GAP: f32 = 6.0;
const CA: f32 = 18.0;
const SONG_H: f32 = 54.0;
const Y_VID: f32 = RULER + 4.0;
const Y_CA: f32 = Y_VID + VID + GAP;
const Y_SONG: f32 = Y_CA + CA + GAP;
const ZONE_H: f32 = Y_SONG + SONG_H + 4.0;
const TRAY_H: f32 = 50.0;
const SIDE_W: f32 = 304.0;
/// The quick lengths.
const QUICK: [f64; 3] = [0.25, 0.5, 1.0];
/// The longest transition the field takes.
const MAX_SECS: f64 = 10.0;

/// The sequence's shape: the playing clips, their lengths, joins and places on its clock.
pub struct Lay {
    pub ids: Vec<u64>,
    pub lens: Vec<f64>,
    pub secs: Vec<f64>,
    pub made: Vec<Transition>,
    pub starts: Vec<f64>,
    pub total: f64,
}

pub fn lay(s: &State) -> Lay {
    let clips = s.doc.sequence();
    let ids: Vec<u64> = clips.iter().map(|c| c.id).collect();
    let lens: Vec<f64> = clips.iter().map(|c| c.out_len()).collect();
    let j = s.doc.joins(&ids);
    let secs = j.secs(&lens);
    Lay { starts: seq::starts(&lens, &secs), made: j.made(&lens), total: j.total(&lens), ids, lens, secs }
}

impl Lay {
    /// The clip playing at `t` (the later one inside a transition) and its place.
    fn at(&self, t: f64) -> Option<usize> {
        if self.ids.is_empty() {
            return None;
        }
        Some(self.starts.iter().rposition(|st| *st <= t + 1e-9).unwrap_or(0))
    }
}

// ── Open, close, poll ───────────────────────────────────────────────────────────────────

/// Opens the timeline (and makes the export one sequence).
pub fn open(s: &mut State) {
    let back = if s.rv.open { Back::Review } else { Back::Export };
    if s.doc.merge != Merge::Sequence {
        s.edit(|d| d.merge = Merge::Sequence);
    }
    s.sheet = Sheet::None;
    s.seq.open = Some(back);
    let all: Vec<u64> = s.doc.sequence_all().iter().map(|c| c.id).collect();
    if s.seq.sel.is_none_or(|id| !all.contains(&id)) {
        s.seq.sel = s.doc.sequence().first().map(|c| c.id).or(all.first().copied());
    }
    s.seq.join = None;
    s.seq.drag = None;
    sync_secs(s);
    // The workspace's preview holds still under it.
    if !s.paused
        && let Some(p) = &s.player
    {
        p.set_pause(true);
    }
    // Pictures and waveforms of every source in the sequence.
    let mut srcs: Vec<u64> = s.doc.clips.iter().map(|c| c.source).collect();
    srcs.sort_unstable();
    srcs.dedup();
    for id in srcs {
        crate::work::full(s, id);
    }
    if !s.x.settings.reduce_motion {
        s.seq.art.start();
    }
    s.seq.tl.pv.live.show(0.0);
    s.seq.tl.drag = None;
    fit(s);
    proxy::sync(s);
    poll(s);
}

/// Back to the review, or to the Export sheet.
pub fn done(s: &mut State) {
    let back = s.seq.open.take();
    s.seq.drag = None;
    s.seq.tl.drag = None;
    s.seq.art.stop();
    s.seq.tl.pv.close();
    if back == Some(Back::Export) && !s.rv.open {
        crate::ui::export::open(s);
    }
}

/// Every frame: reads the soundtrack's length and waveform when it changed. Cheap.
pub fn poll(s: &mut State) {
    if s.seq.open.is_none() {
        if s.seq.art.running() {
            s.seq.art.stop();
        }
        return;
    }
    tlkit::poll_song(s, K);
}

/// The whole sequence (and a longer soundtrack) in view.
pub fn fit(s: &mut State) {
    tlkit::fit(s, K);
}

/// The length field shows the project's length (unless it is being typed in).
fn sync_secs(s: &mut State) {
    if !s.seq.secs.focused {
        let v = s.doc.crossfade;
        s.seq.secs.replace_text(if v > 0.0 { kit::trim_float((v * 100.0).round() / 100.0) } else { String::new() });
    }
}

// ── Edits ───────────────────────────────────────────────────────────────────────────────

/// Moves a clip to place `to` among all clips.
pub fn place(s: &mut State, id: u64, to: usize) {
    s.edit(|d| {
        let ex = d.clip_ids();
        d.story.place(&ex, id, to);
    });
}

/// Moves a clip one place earlier or later among the playing ones.
pub fn nudge(s: &mut State, id: u64, dir: i32) {
    s.edit(|d| {
        let ex = d.clip_ids();
        d.story.nudge(&ex, id, dir);
    });
}

/// Puts a clip in or out of the sequence.
pub fn toggle(s: &mut State, id: u64) {
    s.edit(|d| {
        d.story.toggle(id);
        let ex = d.clip_ids();
        d.story.tidy(&ex);
    });
}

/// Sets the transition of the selected join, or of every join.
pub fn set_transition(s: &mut State, tr: Transition) {
    let join = s.seq.join;
    s.edit(|d| match join {
        Some(id) => {
            if tr == d.transition {
                d.story.joins.remove(&id);
            } else {
                d.story.joins.insert(id, tr);
            }
            if tr != Transition::Cut && d.crossfade <= 0.0 {
                d.crossfade = 0.5;
            }
        }
        None => {
            d.transition = tr;
            if tr != Transition::Cut && d.crossfade <= 0.0 {
                d.crossfade = 0.5;
            }
        }
    });
    sync_secs(s);
}

/// Sets every transition's length (a length with Cut picked makes them fades).
pub fn set_secs(s: &mut State, v: f64) {
    let v = if v.is_finite() { v.clamp(0.0, MAX_SECS) } else { return };
    s.edit(|d| {
        d.crossfade = v;
        if v > 0.0 && d.transition == Transition::Cut {
            d.transition = Transition::Fade;
        }
    });
    sync_secs(s);
}

/// "0.75", "0,75 s", "750 ms".
pub fn parse_secs(text: &str) -> Option<f64> {
    let t = text.trim().to_lowercase().replace(',', ".");
    let (num, k) = if let Some(n) = t.strip_suffix("ms") { (n, 0.001) } else { (t.trim_end_matches('s'), 1.0) };
    num.trim().parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0).map(|v| v * k)
}

fn submit_secs(s: &mut State, _: &mut Tx) {
    match parse_secs(&s.seq.secs.text) {
        Some(v) => set_secs(s, v),
        None => {
            s.seq.secs.focused = false;
            sync_secs(s);
        }
    }
}

// ── Keys ────────────────────────────────────────────────────────────────────────────────

/// The timeline's keys: ← → pick a clip, Ctrl+← → move it, Ctrl+Home/End to the ends, X in or
/// out, 1–9 a transition, 0 every join, Space play, J K L, `,` `.` frames, Home/End the
/// playhead, `\` fit, + − zoom, Ctrl+Z undo, Enter or Esc back.
pub fn on_key(s: &mut State, ev: &KeyEvent) -> bool {
    if s.seq.secs.focused {
        return false;
    }
    let cmd = ev.mods.cmd;
    let playing: Vec<u64> = s.doc.sequence().iter().map(|c| c.id).collect();
    let at = s.seq.sel.and_then(|id| playing.iter().position(|x| *x == id));
    match &ev.key {
        Key::Left | Key::Right => {
            let dir = if ev.key == Key::Left { -1 } else { 1 };
            match (cmd, s.seq.sel, at) {
                (true, Some(id), _) => nudge(s, id, dir),
                (false, _, Some(i)) => {
                    let j = (i as i64 + dir as i64).clamp(0, playing.len() as i64 - 1) as usize;
                    s.seq.sel = playing.get(j).copied();
                }
                _ => s.seq.sel = playing.first().copied(),
            }
            true
        }
        Key::Home | Key::End if cmd => {
            if let Some(id) = s.seq.sel {
                let n = s.doc.clips.len();
                place(s, id, if ev.key == Key::Home { 0 } else { n });
            }
            true
        }
        Key::Home => {
            proxy::seek(s, K, 0.0, true);
            true
        }
        Key::End => {
            let end = (s.seq.tl.pv.secs - 0.04).max(0.0);
            proxy::seek(s, K, end, true);
            true
        }
        Key::Escape | Key::Enter => {
            done(s);
            true
        }
        Key::Command('z') | Key::Command('y') => {
            if ev.mods.shift || ev.key == Key::Command('y') { s.redo() } else { s.undo() }
            sync_secs(s);
            true
        }
        Key::Text(k) if !cmd => {
            let k = k.to_lowercase();
            match k.as_str() {
                " " => proxy::toggle_play(s, K),
                "k" => proxy::stop(s, K),
                "l" => proxy::shuttle(s, K, false),
                "j" => proxy::shuttle(s, K, true),
                "," | "<" => proxy::frame_step(s, K, false),
                "." | ">" => proxy::frame_step(s, K, true),
                "\\" => fit(s),
                "+" | "=" => tlkit::zoom_mid(s, K, 0.7),
                "-" | "_" => tlkit::zoom_mid(s, K, 1.4),
                "x" => {
                    if let Some(id) = s.seq.sel {
                        toggle(s, id);
                    }
                }
                "0" => s.seq.join = None,
                _ => {
                    if let Some(n) = k.chars().next().and_then(|c| c.to_digit(10)).filter(|n| *n >= 1)
                        && let Some(tr) = Transition::ALL.get(n as usize - 1)
                    {
                        set_transition(s, *tr);
                    }
                }
            }
            true
        }
        _ => false,
    }
}

// ── View ────────────────────────────────────────────────────────────────────────────────

fn clip_title(c: &Clip) -> String {
    if c.label.trim().is_empty() { format!("#{}", c.number) } else { format!("#{} {}", c.number, c.label.trim()) }
}

fn clip_pic_at<'a>(s: &'a State, c: &Clip, at: f64) -> Option<&'a Pixels> {
    tlkit::clip_pic_at(s, c, at)
}

/// "1280×720 · ≈ 8.1 MB", when the export can say.
pub fn size_line(s: &State) -> Option<String> {
    let tg = crate::export::effective(s)?;
    let e = crate::export::estimate(s, &tg)?;
    Some(format!("{}×{} · ≈ {}", e.width, e.height, hasami_core::probe::size_label(e.bytes)))
}

pub fn page(s: &State, cx: &mut Cx<State>) -> El {
    let l = lay(s);
    let scale = cx.env().scale.max(1.0);
    if let Some([w, h]) = cx.layout_size("sq-stage") {
        proxy::set_box(s, K, (w * scale).round() as u32, (h * scale).round() as u32);
    }
    let lanes_w = cx.layout_size("sq-lanes").map_or(1000.0, |[w, _]| w);
    let m = tlkit::view_map(s, K, lanes_w, ZONE_H, !l.ids.is_empty());
    let off: Vec<&Clip> = s.doc.sequence_all().into_iter().filter(|c| s.doc.story.is_off(c.id)).collect();
    let tl_h = TOOL_H + ZONE_H + 10.0 + if off.is_empty() { 0.0 } else { TRAY_H };
    let top = row().key("sq-top").w_full().grow(1.0).min_h(0.0).gap(crate::ui::GUTTER).child(stage(s, &l)).child(side(s, &l));
    let timeline = kit::panel("sq-tl").w_full().h(tl_h).child(col().w_full().h_full().child(toolbar(s, &l)).child(lanes(s, &l, m)).child(if off.is_empty() { el() } else { tray(s, &off) }));
    col().key("body").w_full().grow(1.0).min_h(0.0).px(crate::ui::GUTTER).pb(crate::ui::GUTTER).gap(crate::ui::GUTTER).child(header(s, &l)).child(top).child(timeline)
}

fn header(s: &State, l: &Lay) -> El {
    let n = l.ids.len();
    let left_out = s.doc.clips.len().saturating_sub(n);
    let mut sub = format!("{n} clip{} · {}", if n == 1 { "" } else { "s" }, kit::len_short(l.total));
    if left_out > 0 {
        sub.push_str(&format!(" · {left_out} left out"));
    }
    if let Some(z) = size_line(s) {
        sub.push_str(&format!(" · {z}"));
    }
    let back = if s.seq.open == Some(Back::Export) { "Back to the Export sheet" } else { "Back to the review" };
    let fi = SizeMatch::ALL.iter().position(|f| *f == s.doc.seq_fit);
    row()
        .key("sq-head")
        .w_full()
        .pt(10.0)
        .gap(12.0)
        .items_center()
        .child(kit::ghost_btn("sq-back", Some(&icons::CHEVRON_LEFT), back, |s, _| done(s)).help("Esc"))
        .child(col().gap(2.0).shrink().min_w(0.0).child(t("Sequence", theme::TITLE, PAL.text)).child(t(sub, theme::BODY, PAL.text_3).truncate()))
        .child(spacer())
        .child(t("Clips of another shape", theme::CAPTION, PAL.text_3))
        .child(kit::segmented_with("sq-fit", &SizeMatch::ALL.map(SizeMatch::label), fi, |s, i, _| {
            s.edit(|d| d.seq_fit = SizeMatch::ALL[i]);
        }).help(s.doc.seq_fit.help()))
        .child(kit::primary("sq-done", Some(&icons::CHECK), "Done", Some("⏎")).on_press_tx(|s: &mut State, tx: &mut Tx| kit::act(s, tx, |s, _| done(s))))
}

// ── The preview ─────────────────────────────────────────────────────────────────────────

fn stage(s: &State, l: &Lay) -> El {
    let pv = &s.seq.tl.pv;
    let mut area = el().key("sq-stage").w_full().grow(1.0).min_h(0.0).fill(PAL.stage).clip_rounded(10.0).center();
    if l.ids.is_empty() {
        area = area.child(col().gap(8.0).items_center().child(rune::icon(&icons::LAYERS, 28.0).color(PAL.text_3)).child(t("No clips in the sequence", theme::SECTION, PAL.text)).child(t("Tick a clip in the tray below, or mark clips with I and O.", theme::BODY, PAL.text_3)));
    } else if pv.ready() {
        area = area.native_surface(&pv.surface, SurfaceFit::Fit);
    } else {
        // A still of the clip under the playhead while the file is being made.
        let now = pv.live.time();
        if let Some(k) = l.at(now)
            && let Some(c) = s.doc.clip(l.ids[k])
            && let Some(p) = clip_pic_at(s, c, now - l.starts[k])
        {
            area = area.child(el().key("sq-still").absolute(0.0, 0.0).w_full().h_full().pixels_fit(p, SurfaceFit::Fit).opacity(0.55));
        }
        area = area.child(tlkit::render_card(s, K, 340.0, "Made with the export's own recipe, smaller. The picture is a still of the clip under the playhead."));
    }
    kit::panel("sq-preview").grow(1.0).min_w(0.0).h_full().child(col().w_full().h_full().padding(8.0).gap(6.0).child(area).child(tlkit::transport(s, K, l.total, "sequence")))
}

// ── The side: transitions ───────────────────────────────────────────────────────────────

fn side(s: &State, l: &Lay) -> El {
    let join = s.seq.join;
    let current = match join {
        Some(id) => s.doc.story.joins.get(&id).copied().unwrap_or(s.doc.transition),
        None => s.doc.transition,
    };
    let names = |x: u64| s.doc.clip(x).map(|c| format!("#{}", c.number)).unwrap_or_default();
    let scope = match join {
        Some(id) => {
            let prev = l.ids.iter().position(|x| *x == id).and_then(|k| k.checked_sub(1)).and_then(|k| l.ids.get(k)).copied();
            format!("Join {} → {}", prev.map(names).unwrap_or_default(), names(id))
        }
        None => "Every join".to_string(),
    };
    let title = row().w_full().gap(8.0).items_center().child(kit::overline("Transition")).child(t(scope, theme::CAPTION, if join.is_some() { PAL.accent_hi } else { PAL.text_3 }));
    let mut head = row().w_full().gap(6.0).items_center();
    if join.is_some() {
        if join.is_some_and(|id| s.doc.story.joins.contains_key(&id)) {
            head = head.child(
                kit::ghost_btn("sq-join-reset", None, "Like the others", |s, _| {
                    let tr = s.doc.transition;
                    set_transition(s, tr);
                })
                .h(24.0)
                .help("This join takes the sequence's transition"),
            );
        }
        head = head.child(kit::ghost_btn("sq-join-all", None, "Every join", |s, _| s.seq.join = None).h(24.0).help("Set every join (0)"));
    } else if !s.doc.story.joins.is_empty() {
        head = head.child(
            kit::ghost_btn("sq-joins-clear", None, "Same for all", |s, _| {
                s.edit(|d| d.story.joins.clear());
            })
            .h(24.0)
            .help("Joins of their own take the sequence's transition again"),
        );
    }
    let mut grid = row().w_full().flex_wrap().gap(6.0);
    for (i, tr) in Transition::ALL.into_iter().enumerate() {
        grid = grid.child(tile(s, tr, i, tr == current));
    }
    // The length, and which joins came out shorter.
    let asked = s.doc.crossfade;
    let cut = s.doc.transition == Transition::Cut && s.doc.story.joins.is_empty();
    let qi = QUICK.iter().position(|q| (*q - asked).abs() < 1e-6);
    let field = kit::field_box("sq-secs", None, kit::input("sq-secs-in", &s.seq.secs, "0.5", theme::BODY, |s| &mut s.seq.secs, submit_secs), s.seq.secs.focused).w(72.0);
    let short: Vec<usize> = l.secs.iter().enumerate().filter(|(i, d)| l.made[*i] != Transition::Cut && **d + 1e-6 < asked).map(|(i, _)| i).collect();
    let note = if cut {
        "Cut is picked: the clips follow each other straight.".to_string()
    } else if let Some(&k) = short.first() {
        let more = if short.len() > 1 { format!(" (+{} more)", short.len() - 1) } else { String::new() };
        format!(
            "{} → {} is {} s: a transition takes at most half of the shorter clip{more}.",
            l.ids.get(k).map(|x| names(*x)).unwrap_or_default(),
            l.ids.get(k + 1).map(|x| names(*x)).unwrap_or_default(),
            kit::trim_float((l.secs[k] * 100.0).round() / 100.0)
        )
    } else {
        "Each transition overlaps the end of one clip and the start of the next.".to_string()
    };
    let length = col()
        .w_full()
        .gap(8.0)
        .child(row().w_full().gap(6.0).items_center().child(kit::overline("Length")).child(spacer()).child(field).child(t("s", theme::LABEL, PAL.text_2)))
        .child(kit::segmented_with("sq-quick", &["¼ s", "½ s", "1 s"], qi, |s, i, _| set_secs(s, QUICK[i])))
        .child(t(note, theme::CAPTION, if short.is_empty() || cut { PAL.text_3 } else { PAL.warn }).wrap());
    let body = col().w_full().padding(14.0).gap(12.0).child(col().w_full().gap(6.0).child(title).child(head)).child(grid).child(kit::divider()).child(length).child(kit::divider()).child(tlkit::song_box(s, K, "sequence"));
    kit::panel("sq-side").w(SIDE_W).h_full().child(col().w_full().h_full().min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: false }).child(body))
}

fn tile(s: &State, tr: Transition, i: usize, on: bool) -> El {
    let pic = el().size(80.0, 45.0).radius(6.0).clip_rounded(6.0).pixels_fit(s.seq.art.tile(tr), SurfaceFit::Fill);
    let mut b = col()
        .key(format!("sq-tr-{}", tr.xfade().unwrap_or("cut")))
        .role("radio")
        .label(format!("Transition {}", tr.label()))
        .help(format!("{} ({})", tr.help(), i + 1))
        .padding(4.0)
        .gap(4.0)
        .radius(8.0)
        .cursor(Cursor::Pointer)
        .hover(PAL.hover)
        .child(pic)
        .child(row().w(80.0).gap(4.0).items_center().child(t(tr.label(), TextStyle::new(10.5, 500.0), if on { PAL.text } else { PAL.text_2 }).truncate().shrink().min_w(0.0)).child(spacer()).child(t((i + 1).to_string(), theme::TIME_TINY, PAL.text_3)))
        .on_press_tx(move |s: &mut State, tx: &mut Tx| kit::act(s, tx, |s, _| set_transition(s, tr)));
    if on {
        b = b.fill(PAL.raised).outline(2.0, 0.0, PAL.accent);
    }
    b
}

// ── The timeline ────────────────────────────────────────────────────────────────────────

fn toolbar(s: &State, l: &Lay) -> El {
    let mut info = row().gap(10.0).items_center();
    if let Some(i) = tlkit::song_info(s, K, l.total) {
        info = info.child(i);
    }
    info = info.child(t(kit::len_short(l.total), TextStyle::new(15.0, 600.0).features("'tnum' 1"), PAL.text));
    if let Some(z) = size_line(s) {
        info = info.child(t(z, theme::CAPTION, PAL.text_2));
    }
    let bar = row().key("sq-toolbar").w_full().h(TOOL_H).px(12.0).gap(6.0).items_center().child(kit::overline("Timeline"));
    tlkit::zoom_buttons(K, bar)
        .child(t("Drag a clip to move it, its edges to trim it; click a join for its transition.", theme::CAPTION, PAL.text_3).truncate().shrink().min_w(0.0).ml(6.0))
        .child(spacer())
        .child(info)
}

fn lanes(s: &State, l: &Lay, m: Map) -> El {
    // The track names.
    let audio_sub = match &s.doc.soundtrack {
        Some(st) if st.mode == DubMode::Replace => t("replaced", theme::CAPTION, PAL.text_3),
        Some(_) => t("mixed", theme::CAPTION, PAL.accent_hi),
        None => t("as filmed", theme::CAPTION, PAL.text_3),
    };
    let song_sub = tlkit::song_sub(s);
    let heads = col()
        .key("sq-heads")
        .w(HEADS_W)
        .h(ZONE_H)
        .child(el().h(Y_VID))
        .child(tlkit::head("Video", Some(t(s.doc.seq_fit.label(), theme::CAPTION, PAL.text_3)), VID))
        .child(el().h(GAP))
        .child(tlkit::head("Clip sound", Some(audio_sub), CA).gap(0.0))
        .child(el().h(GAP))
        .child(tlkit::head("Soundtrack", song_sub, SONG_H));
    let mut zone = el()
        .key("sq-zone")
        .absolute(0.0, 0.0)
        .w_full()
        .h(ZONE_H)
        .clip_rounded(0.0)
        .on_drag(|s: &mut State, d: &mut Drag, tx: &mut Tx| {
            if tlkit::scrub_drag(s, K, d, tx) {
                s.seq.join = None;
            }
        });
    zone = tlkit::ruler(K, &m, zone);
    zone = zone.child(el().absolute(PAD, Y_VID).w(m.inner()).h(VID).radius(6.0).fill(PAL.field));
    zone = zone.child(el().absolute(PAD, Y_CA).w(m.inner()).h(CA).radius(4.0).fill(PAL.field));
    zone = blocks(s, l, &m, zone);
    zone = joins(s, l, &m, zone);
    zone = clip_sound(s, l, &m, zone);
    zone = tlkit::song_lane(s, K, &m, zone, Y_SONG, SONG_H, l.total, "sequence");
    zone = drop_line(s, l, &m, zone);
    zone = tlkit::playhead(s, K, zone, ZONE_H);
    let lanes = tlkit::lanes_box(K, ZONE_H);
    row().w_full().h(ZONE_H).pt(4.0).child(heads).child(lanes.child(zone))
}

/// One block per playing clip: its pictures, its name and length, its tick, its edges.
fn blocks(s: &State, l: &Lay, m: &Map, mut zone: El) -> El {
    let dragging = match &s.seq.drag {
        Some(SDrag::Move { id, dt, moved: true }) => Some((*id, *dt)),
        _ => None,
    };
    let mut ghost = None;
    for (k, id) in l.ids.iter().enumerate() {
        let Some(c) = s.doc.clip(*id) else { continue };
        let (a, len) = (l.starts[k], l.lens[k]);
        let Some((x, w)) = m.span(a, a + len) else { continue };
        let moving = dragging.is_some_and(|(d, _)| d == *id);
        // The parts under the joins' boxes on either side: the name and tick go between them.
        let px = |d: f64| (d / m.spp()) as f32;
        let lead = if k > 0 { px(l.secs[k - 1]) } else { 0.0 };
        let tail = l.secs.get(k).map_or(0.0, |d| px(*d));
        let lead = (lead + m.x(a) - x).max(0.0);
        zone = zone.child(block(s, c, m, a, x, w, lead, tail, moving));
        if let Some((_, dt)) = dragging.filter(|_| moving)
            && let Some((gx, gw)) = m.span(a + dt, a + dt + len)
        {
            // The dragged block follows the pointer, over the others.
            ghost = Some(
                el().key("sq-ghost").absolute(gx, Y_VID - 4.0).size(gw, VID + 8.0).radius(7.0).fill(PAL.raised.alpha(0.85)).border(2.0, PAL.accent).shadow(6.0, 18.0, Color::BLACK.alpha(0.5)).center().child(t(clip_title(c), theme::LABEL, PAL.text).truncate()),
            );
        }
    }
    if let Some(g) = ghost {
        zone = zone.child(g);
    }
    zone
}

#[allow(clippy::too_many_arguments)]
fn block(s: &State, c: &Clip, m: &Map, a: f64, x: f32, w: f32, lead: f32, tail: f32, moving: bool) -> El {
    let id = c.id;
    let sel = s.seq.sel == Some(id);
    let unticked = s.rv.open && s.rv.out.contains(&id);
    // The block's own left edge (it may start off screen).
    let x0 = m.x(a);
    let mut b = el()
        .key(format!("sq-block-{id}"))
        .role("button")
        .label(format!("Clip {}", clip_title(c)))
        .help("Drag to move it · drag its edges to trim · X leaves it out")
        .absolute(x, Y_VID)
        .size(w, VID)
        .radius(6.0)
        .clip_rounded(6.0)
        .fill(PAL.raised)
        .cursor(Cursor::Grab)
        .opacity(if moving { 0.35 } else if unticked { 0.5 } else { 1.0 });
    // Pictures, a tile every tile width, on the block's own grid (only those in view).
    let tw = VID * 16.0 / 9.0;
    let spp = m.spp();
    let first = (((x - x0) / tw).floor() as i64).max(0);
    let last = ((x + w - x0) / tw).ceil() as i64;
    for j in first..last.min(first + 64) {
        let tx = x0 + j as f32 * tw - x;
        let at = ((j as f32 + 0.5) * tw) as f64 * spp;
        if at > c.out_len() + tw as f64 * spp {
            break;
        }
        if let Some(p) = clip_pic_at(s, c, at.min(c.out_len())) {
            b = b.child(el().absolute(tx, 0.0).size(tw + 0.5, VID).pixels_fit(p, SurfaceFit::Fill));
        }
        b = b.child(el().absolute(tx, 0.0).w(1.0).h(VID).fill(Color::BLACK.alpha(0.3)));
    }
    // The tick and the name with the length, readable over the pictures, between the joins.
    let room = w - lead - tail;
    if room > 54.0 {
        let label = if unticked { format!("{} · {} · not ticked", clip_title(c), kit::len_short(c.out_len())) } else { format!("{} · {}", clip_title(c), kit::len_short(c.out_len())) };
        b = b.child(row().absolute(lead + 29.0, 5.0).max_w((room - 36.0).max(20.0)).h(18.0).px(6.0).items_center().radius(5.0).fill(Color::BLACK.alpha(0.66)).child(t(label, TextStyle::new(10.5, 600.0).features("'tnum' 1"), PAL.text).truncate()));
    }
    // The tick: click to leave it out.
    if room > 30.0 {
        b = b.child(
            el().key(format!("sq-tick-{id}"))
                .role("checkbox")
                .label(format!("Play {} in the sequence", clip_title(c)))
                .help("Leave it out of the sequence (X)")
                .absolute(lead + 5.0, 5.0)
                .size(20.0, 20.0)
                .radius(10.0)
                .center()
                .cursor(Cursor::Pointer)
                .fill(PAL.accent)
                .on_press_tx(move |s: &mut State, tx: &mut Tx| kit::act(s, tx, |s, _| toggle(s, id)))
                .child(rune::icon(&icons::CHECK, 12.0).color(PAL.on_accent)),
        );
    }
    // The edges: trim.
    if w >= 3.0 * tlkit::EDGE {
        for head in [true, false] {
            b = b.child(tlkit::edge(K, id, head, w, VID, sel, |s, id| s.seq.sel = Some(id)));
        }
    }
    let border = if sel { (2.0, PAL.accent) } else { (1.0, PAL.border_strong) };
    b.border(border.0, border.1).on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| move_drag(s, d, tx, id))
}

fn move_drag(s: &mut State, d: &mut Drag, tx: &mut Tx, id: u64) {
    tx.instant();
    let spp = s.seq.tl.pv.live.spp();
    let dt = d.dx as f64 * spp;
    let moved = d.dx.abs() + d.dy.abs() > CLICK;
    match d.phase {
        Phase::Down => {
            s.seq.sel = Some(id);
            s.seq.drag = Some(SDrag::Move { id, dt: 0.0, moved: false });
        }
        Phase::Move => s.seq.drag = Some(SDrag::Move { id, dt, moved }),
        Phase::Up => {
            s.seq.drag = None;
            if d.cancelled() || !moved {
                return;
            }
            if let Some(to) = landing(s, id, dt) {
                place(s, id, to);
            }
        }
    }
}

/// Where a block moved by `dt` lands, as a place among all clips (`Story::place`).
fn landing(s: &State, id: u64, dt: f64) -> Option<usize> {
    let l = lay(s);
    let k = l.ids.iter().position(|x| *x == id)?;
    let centres: Vec<(u64, f64)> = l.ids.iter().enumerate().map(|(i, x)| (*x, l.starts[i] + l.lens[i] / 2.0)).collect();
    let at = seq::drop_index(&centres, id, l.starts[k] + l.lens[k] / 2.0 + dt);
    let all = s.doc.clip_ids();
    let all = s.doc.story.arrange(&all);
    Some(seq::place_among_all(&all, &l.ids, id, at))
}

/// The joins: transitions where two blocks overlap (their style and seconds), cuts as a small
/// diamond. Click: the picker sets that join.
fn joins(s: &State, l: &Lay, m: &Map, mut zone: El) -> El {
    for i in 1..l.ids.len() {
        let id = l.ids[i];
        let d = l.secs[i - 1];
        let made = l.made[i - 1];
        let on = s.seq.join == Some(id);
        let own = s.doc.story.joins.contains_key(&id);
        let a = l.starts[i];
        let names = |x: u64| s.doc.clip(x).map(|c| format!("#{}", c.number)).unwrap_or_default();
        let help = format!("{} → {}: {}{} · click to set this join", names(l.ids[i - 1]), names(id), made.label(), if own { " (its own)" } else { "" });
        let press = move |s: &mut State, tx: &mut Tx| {
            kit::act(s, tx, |s, _| {
                s.seq.join = if s.seq.join == Some(id) { None } else { Some(id) };
            })
        };
        let edge = if on { PAL.accent } else if own { PAL.accent.alpha(0.7) } else { Color::WHITE.alpha(0.55) };
        if d > 0.0 {
            let Some((x, w)) = m.span(a, a + d) else { continue };
            let mut j = el()
                .key(format!("sq-join-{id}"))
                .role("button")
                .label(format!("Join {} → {}: {}", names(l.ids[i - 1]), names(id), made.label()))
                .help(help)
                .absolute(x, Y_VID + 6.0)
                .size(w.max(6.0), VID - 12.0)
                .radius(5.0)
                .fill(Color::BLACK.alpha(if on { 0.62 } else { 0.48 }))
                .border(if on { 2.0 } else { 1.0 }, edge)
                .cursor(Cursor::Pointer)
                .hover(Color::WHITE.alpha(0.08))
                .center()
                .on_press_tx(press);
            if w >= 34.0 {
                j = j.child(
                    col().gap(3.0).items_center().child(el().size(30.0, 17.0).radius(3.0).clip_rounded(3.0).pixels_fit(s.seq.art.tile(made), SurfaceFit::Fill)).child(t(
                        kit::trim_float((d * 100.0).round() / 100.0) + " s",
                        TextStyle::new(9.5, 600.0).features("'tnum' 1"),
                        if own || on { PAL.accent_hi } else { PAL.text },
                    )),
                );
            }
            zone = zone.child(j);
        } else {
            let x = m.x(a);
            if x < -20.0 || x > m.w + 20.0 {
                continue;
            }
            zone = zone.child(
                el().key(format!("sq-join-{id}"))
                    .role("button")
                    .label(format!("Join {} → {}: Cut", names(l.ids[i - 1]), names(id)))
                    .help(help)
                    .absolute(x - 9.0, Y_VID + VID - 13.0)
                    .size(18.0, 18.0)
                    .radius(9.0)
                    .center()
                    .fill(if on { PAL.accent } else { PAL.surface })
                    .border(1.5, edge)
                    .cursor(Cursor::Pointer)
                    .on_press_tx(press)
                    .child(el().size(2.0, 9.0).radius(1.0).fill(if on { PAL.on_accent } else { PAL.text_2 })),
            );
        }
    }
    zone
}

/// The clips' own sound under their blocks: their waveform, dimmed when the soundtrack
/// replaces it.
fn clip_sound(s: &State, l: &Lay, m: &Map, mut zone: El) -> El {
    let replaced = s.doc.soundtrack.as_ref().is_some_and(|st| st.mode == DubMode::Replace);
    for (k, id) in l.ids.iter().enumerate() {
        let Some(c) = s.doc.clip(*id) else { continue };
        let (a, len) = (l.starts[k], l.lens[k]);
        let Some((x, w)) = m.span(a, a + len) else { continue };
        let muted = c.mute;
        let col_bar = if replaced || muted { PAL.text_3.alpha(0.35) } else { PAL.accent_hi.alpha(0.7) };
        let mut lane = el().key(format!("sq-ca-{id}")).absolute(x, Y_CA).size(w, CA).radius(3.0).clip_rounded(3.0).fill(if replaced || muted { PAL.field } else { PAL.accent_soft });
        if let Some(md) = s.media.get(&c.source).filter(|md| !md.wave.is_empty()) {
            // One bar every 3 points, the loudest peak under it.
            let x0 = m.x(a);
            let per_pt = m.spp() * c.speed.max(0.01) * WAVE_RATE;
            let n = (w / 3.0).ceil() as usize;
            for b in 0..n.min(800) {
                let px = x + b as f32 * 3.0;
                let src0 = c.start * WAVE_RATE + (px - x0) as f64 * per_pt;
                let src1 = src0 + 3.0 * per_pt;
                let (i0, i1) = (src0.max(0.0) as usize, (src1.max(0.0) as usize + 1).min(md.wave.len()));
                if i0 >= i1 {
                    continue;
                }
                let peak = md.wave[i0..i1].iter().copied().max().unwrap_or(0) as f32 / 255.0;
                let bh = (peak * (CA - 4.0)).max(1.0);
                lane = lane.child(el().absolute(b as f32 * 3.0, (CA - bh) / 2.0).w(2.0).h(bh).fill(col_bar));
            }
        }
        if (replaced || muted) && w > 80.0 {
            lane = lane.child(t(if muted { "muted" } else { "replaced by the soundtrack" }, TextStyle::new(9.5, 500.0), PAL.text_3).absolute(6.0, 2.0));
        }
        zone = zone.child(lane);
    }
    zone
}

/// The orange line where a dragged block lands.
fn drop_line(s: &State, l: &Lay, m: &Map, zone: El) -> El {
    let Some(SDrag::Move { id, dt, moved: true }) = &s.seq.drag else { return zone };
    let Some(k) = l.ids.iter().position(|x| x == id) else { return zone };
    let centres: Vec<(u64, f64)> = l.ids.iter().enumerate().map(|(i, x)| (*x, l.starts[i] + l.lens[i] / 2.0)).collect();
    let at = seq::drop_index(&centres, *id, l.starts[k] + l.lens[k] / 2.0 + dt);
    let rest: Vec<usize> = (0..l.ids.len()).filter(|i| *i != k).collect();
    let t_line = match rest.get(at) {
        Some(&i) => l.starts[i],
        None => rest.last().map_or(0.0, |&i| l.starts[i] + l.lens[i]),
    };
    let x = m.x(t_line);
    zone.child(el().key("sq-drop").absolute(x - 2.0, Y_VID - 6.0).size(4.0, VID + 12.0).radius(2.0).fill(PAL.accent).shadow(0.0, 8.0, PAL.accent.alpha(0.6)))
}

/// The clips left out: small cards; the tick puts one back in its place.
fn tray(s: &State, off: &[&Clip]) -> El {
    let mut r = row().key("sq-tray").w_full().h(TRAY_H).px(12.0).gap(8.0).items_center().child(t("Left out", theme::CAPTION, PAL.text_3).w(HEADS_W - 12.0));
    for c in off.iter().take(40) {
        let id = c.id;
        let sel = s.seq.sel == Some(id);
        let mut pic = el().size(54.0, 30.0).radius(4.0).clip_rounded(4.0).fill(PAL.raised).opacity(0.6);
        if let Some(p) = clip_pic_at(s, c, c.out_len() * 0.25) {
            pic = pic.pixels_fit(p, SurfaceFit::Fill);
        }
        let mut card = row()
            .key(format!("sq-off-{id}"))
            .role("button")
            .label(format!("Left out: {}", clip_title(c)))
            .help("Click to pick it; the tick (or X) puts it back")
            .h(38.0)
            .padding(4.0)
            .gap(6.0)
            .items_center()
            .radius(8.0)
            .fill(PAL.field)
            .border(if sel { 2.0 } else { 1.0 }, if sel { PAL.accent } else { PAL.border })
            .cursor(Cursor::Pointer)
            .on_press_tx(move |s: &mut State, tx: &mut Tx| kit::act(s, tx, |s, _| s.seq.sel = Some(id)))
            .child(pic)
            .child(col().gap(1.0).child(t(clip_title(c), theme::CAPTION, PAL.text_2).truncate().max_w(110.0)).child(t(kit::len_short(c.out_len()), theme::TIME_TINY, PAL.text_3)));
        card = card.child(
            el().key(format!("sq-off-tick-{id}"))
                .role("checkbox")
                .label(format!("Put {} back in the sequence", clip_title(c)))
                .help("Put it back in the sequence (X)")
                .size(20.0, 20.0)
                .radius(10.0)
                .border(1.5, Color::WHITE.alpha(0.5))
                .cursor(Cursor::Pointer)
                .hover(PAL.hover)
                .on_press_tx(move |s: &mut State, tx: &mut Tx| {
                    kit::act(s, tx, |s, _| {
                        toggle(s, id);
                        s.seq.sel = Some(id);
                    })
                }),
        );
        r = r.child(card);
    }
    col().w_full().child(kit::divider()).child(col().key("sq-tray-scroll").w_full().scroll_x().child(r))
}

// ── Where a sequence is set up (review, Export sheet) ───────────────────────────────────

/// The quick picks: Cut, or the transition at ¼ ½ 1 s. A typed length that is none of them
/// shows no pick.
pub fn quick(key: &'static str, s: &State) -> El {
    let cut = s.doc.transition == Transition::Cut || s.doc.crossfade <= 0.0;
    let qi = if cut { Some(0) } else { QUICK.iter().position(|q| (*q - s.doc.crossfade).abs() < 1e-6).map(|i| i + 1) };
    kit::segmented_with(key, &["Cut", "¼ s", "½ s", "1 s"], qi, |s, i, _| {
        if i == 0 {
            s.edit(|d| d.transition = Transition::Cut);
            sync_secs(s);
        } else {
            set_secs(s, QUICK[i - 1]);
        }
    })
    .help("Straight cuts, or the transition's length")
}

/// "Fade · ½ s", "Cut", "Slide · 1 s · 2 joins of their own".
pub fn summary(s: &State) -> String {
    let mut out = if s.doc.transition == Transition::Cut || s.doc.crossfade <= 0.0 {
        "Cut".to_string()
    } else {
        format!("{} · {} s", s.doc.transition.label(), kit::trim_float((s.doc.crossfade * 100.0).round() / 100.0))
    };
    let own = s.doc.sequence().iter().skip(1).filter(|c| s.doc.story.joins.contains_key(&c.id)).count();
    if own > 0 {
        out.push_str(&format!(" · {own} join{} of {} own", if own == 1 { "" } else { "s" }, if own == 1 { "its" } else { "their" }));
    }
    if s.doc.seq_fit != SizeMatch::Fit {
        out.push_str(&format!(" · {}", s.doc.seq_fit.label().to_lowercase()));
    }
    out
}

/// A small read-out of the sequence for the review's output box: the playing clips' pictures
/// in order. Pressing it opens the timeline.
pub fn mini_strip(s: &State) -> El {
    let clips = s.doc.sequence();
    let n = clips.len();
    let mut r = row().key("rv-seq-strip").role("button").label("Edit the sequence").help("The sequence's order: click to edit (S)").w_full().gap(4.0).items_center().padding(4.0).radius(7.0).cursor(Cursor::Pointer).hover(PAL.hover).fill(PAL.field);
    const SHOW: usize = 6;
    for c in clips.iter().take(SHOW) {
        let mut th = el().size(38.0, 22.0).radius(3.0).clip_rounded(3.0).fill(PAL.raised);
        if let Some(p) = clip_pic_at(s, c, c.out_len() * 0.25) {
            th = th.pixels_fit(p, SurfaceFit::Fill);
        }
        r = r.child(th);
    }
    if n > SHOW {
        r = r.child(t(format!("+{}", n - SHOW), theme::TIME_TINY, PAL.text_3));
    }
    let off = s.doc.clips.len() - n;
    r = r.child(spacer());
    if off > 0 {
        r = r.child(t(format!("{off} out"), theme::TIME_TINY, PAL.text_3));
    }
    r.child(rune::icon(&icons::CHEVRON_RIGHT, 13.0).color(PAL.text_3)).on_press_tx(|s: &mut State, tx: &mut Tx| kit::act(s, tx, |s, _| open(s)))
}

/// Headless scenes of the timeline (`--scene sequence…`).
pub mod scenes {
    use super::*;
    use hasami_core::project::Soundtrack;

    fn base(s: &mut State) -> Vec<u64> {
        crate::scenes::multi(s);
        s.doc.merge = Merge::Sequence;
        s.doc.crossfade = 0.5;
        s.history.clear();
        s.open_review();
        open(s);
        s.seq.tl.pv.progress = None;
        s.doc.clip_ids()
    }

    fn fake_song(s: &mut State, len: f64, st: Soundtrack) {
        tlkit::fake_song(s, K, len, st);
    }

    /// Clips of several files, a fade between each, no soundtrack.
    pub fn plain(s: &mut State) {
        base(s);
    }

    /// A paused preview with the second demo video's audio mixed under the sequence.
    pub fn playing(s: &mut State) {
        base(s);
        let Some(source) = s.doc.sources.get(1) else { return };
        s.doc.soundtrack = Some(Soundtrack { mode: DubMode::Mix, repeat: true, fade_out: 1.5, ..Soundtrack::new(source.path.clone()) });
        tlkit::poll_song(s, K);
        if let Err(e) = proxy::load_headless(s, K, 12.5) {
            eprintln!("hasami: sequence preview: {e}");
        }
    }

    /// A song shorter than the sequence: it stops, silence after it.
    pub fn song_short(s: &mut State) {
        base(s);
        let st = Soundtrack { delay: 1.0, fade_out: 1.5, ..Soundtrack::new("/music/Short loop.flac".into()) };
        fake_song(s, 7.5, st);
    }

    /// A song longer than the sequence, started inside the file, mixed at 80 %.
    pub fn song_long(s: &mut State) {
        base(s);
        let st = Soundtrack { mode: DubMode::Mix, offset: 3.0, volume: 0.8, fade_out: 2.0, ..Soundtrack::new("/music/Long song.mp3".into()) };
        fake_song(s, 34.0, st);
    }

    /// A short song that loops under the whole sequence.
    pub fn song_loop(s: &mut State) {
        base(s);
        let st = Soundtrack { repeat: true, ..Soundtrack::new("/music/Drums.wav".into()) };
        fake_song(s, 4.0, st);
    }

    /// The user's own order, a clip left out, a join of its own picked in the picker, Blur.
    pub fn picker(s: &mut State) {
        let ids = base(s);
        let ex = ids.clone();
        if ids.len() >= 4 {
            s.doc.story.place(&ex, ids[3], 0);
            s.doc.story.toggle(ids[1]);
            s.doc.story.joins.insert(ids[2], Transition::CircleOpen);
            s.seq.join = Some(ids[2]);
            s.seq.sel = Some(ids[3]);
        }
        s.doc.transition = Transition::SlideLeft;
        s.doc.crossfade = 1.0;
        s.doc.seq_fit = SizeMatch::Blur;
        sync_secs(s);
        fit(s);
    }

    /// The preview being made: progress, the still at the playhead.
    pub fn rendering(s: &mut State) {
        base(s);
        s.seq.tl.pv.progress = Some(0.42);
        s.seq.tl.pv.play_when_ready = true;
        s.seq.tl.pv.live.show(5.2);
    }

    /// The preview waiting for a subtitle track to be copied out of its video.
    pub fn reading(s: &mut State) {
        rendering(s);
        s.seq.tl.pv.progress = Some(0.0);
        s.seq.tl.pv.reading = true;
    }

    /// A block half way through a drag: the line shows where it lands.
    pub fn dragging(s: &mut State) {
        let ids = base(s);
        if let Some(&id) = ids.first() {
            s.seq.sel = Some(id);
            let l = lay(s);
            let dt = l.starts.get(2).copied().unwrap_or(0.0) + 1.0;
            s.seq.drag = Some(SDrag::Move { id, dt, moved: true });
        }
    }

    /// Zoomed in on the first join.
    pub fn zoomed(s: &mut State) {
        base(s);
        let l = lay(s);
        let a = l.starts.get(1).copied().unwrap_or(0.0);
        s.seq.tl.view = ((a - 2.0).max(0.0), a + 3.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::Live2;
    use crate::ui::tlkit::Song;
    use std::sync::Arc;
    use rune::Mods;

    fn state() -> (State, Vec<u64>) {
        let mut s = State::new(rune::NativeSurface::new(), Arc::new(Live2::new()));
        let src = s.doc.add_source("/videos/a.mp4".into());
        s.doc.source_mut(src).unwrap().info = Some(hasami_core::probe::MediaInfo { duration: 60.0, width: 640, height: 360, fps: 30.0, has_video: true, has_audio: true, ..Default::default() });
        let ids: Vec<u64> = (0..4).filter_map(|i| s.doc.add_clip(src, i as f64 * 10.0, i as f64 * 10.0 + 3.0)).collect();
        open(&mut s);
        (s, ids)
    }

    fn key(s: &mut State, k: Key, cmd: bool) -> bool {
        on_key(s, &KeyEvent { key: k, mods: Mods { cmd, ..Default::default() } })
    }

    fn playing(s: &State) -> Vec<u64> {
        s.doc.sequence().iter().map(|c| c.id).collect()
    }

    #[test]
    fn opening_makes_the_export_a_sequence_and_done_goes_back() {
        let (mut s, ids) = state();
        assert_eq!((s.seq.open, s.doc.merge), (Some(Back::Export), Merge::Sequence));
        assert_eq!(s.seq.sel, Some(ids[0]));
        // The whole sequence fits the view.
        assert!(s.seq.tl.view.1 >= lay(&s).total);
        key(&mut s, Key::Escape, false);
        assert_eq!(s.seq.open, None);
        assert_eq!(s.sheet, Sheet::Export);
    }

    #[test]
    fn keys_pick_move_and_leave_out() {
        let (mut s, ids) = state();
        key(&mut s, Key::Right, true);
        assert_eq!(playing(&s), vec![ids[1], ids[0], ids[2], ids[3]]);
        key(&mut s, Key::Right, false);
        assert_eq!(s.seq.sel, Some(ids[2]));
        key(&mut s, Key::Text("x".into()), false);
        assert_eq!(playing(&s), vec![ids[1], ids[0], ids[3]]);
        let order: Vec<u64> = crate::export::export_clips(&s).map(|c| c.id).collect();
        assert_eq!(order, vec![ids[1], ids[0], ids[3]]);
        key(&mut s, Key::Command('z'), true);
        assert_eq!(playing(&s).len(), 4);
        key(&mut s, Key::Command('z'), true);
        assert_eq!(playing(&s), ids);
    }

    #[test]
    fn digits_pick_transitions_for_all_or_one_join() {
        let (mut s, ids) = state();
        key(&mut s, Key::Text("7".into()), false);
        assert_eq!((s.doc.transition, s.doc.crossfade), (Transition::SlideLeft, 0.5));
        s.seq.join = Some(ids[2]);
        key(&mut s, Key::Text("1".into()), false);
        assert_eq!(s.doc.story.joins.get(&ids[2]), Some(&Transition::Cut));
        key(&mut s, Key::Text("7".into()), false);
        assert!(s.doc.story.joins.is_empty());
        key(&mut s, Key::Text("0".into()), false);
        assert_eq!(s.seq.join, None);
    }

    #[test]
    fn edge_trims_write_back_to_the_clip_as_one_undo_step() {
        let (mut s, ids) = state();
        let id = ids[1];
        s.gesture_begin();
        tlkit::trim_live(&mut s, id, true, 10.0, 13.0, 1.0);
        tlkit::trim_live(&mut s, id, true, 10.0, 13.0, 1.5);
        s.gesture_end();
        let c = s.doc.clip(id).unwrap();
        assert_eq!((c.start, c.end), (11.5, 13.0));
        // The out point can't pass the source's end; the in point can't pass the out point.
        s.gesture_begin();
        tlkit::trim_live(&mut s, id, false, 11.5, 13.0, 100.0);
        s.gesture_end();
        assert_eq!(s.doc.clip(id).unwrap().end, 60.0);
        s.undo();
        s.undo();
        let c = s.doc.clip(id).unwrap();
        assert_eq!((c.start, c.end), (10.0, 13.0));
    }

    #[test]
    fn a_dragged_block_lands_past_the_centres_it_crossed() {
        let (mut s, ids) = state();
        // Clips of 3 s with cuts: the first block dragged 6.5 s right lands after the third.
        let to = landing(&s, ids[0], 6.5).unwrap();
        place(&mut s, ids[0], to);
        assert_eq!(playing(&s), vec![ids[1], ids[2], ids[0], ids[3]]);
        // Back to the front.
        let to = landing(&s, ids[0], -20.0).unwrap();
        place(&mut s, ids[0], to);
        assert_eq!(playing(&s), ids);
    }

    #[test]
    fn the_song_slides_inside_its_limits() {
        let (mut s, _) = state();
        s.doc.soundtrack = Some(hasami_core::project::Soundtrack::new("/music/a.mp3".into()));
        s.seq.tl.song = Some(Song { path: "/music/a.mp3".into(), len: Some(20.0), wave: Arc::new(vec![]) });
        tlkit::song_live(&mut s, K, 2.0);
        assert_eq!(s.doc.soundtrack.as_ref().unwrap().delay, 2.0);
        tlkit::song_live(&mut s, K, -5.0);
        let st = s.doc.soundtrack.as_ref().unwrap();
        assert_eq!((st.delay, st.offset), (0.0, 5.0));
        // Never all of the song before the start, never after the end.
        tlkit::song_live(&mut s, K, -100.0);
        assert!((s.doc.soundtrack.as_ref().unwrap().offset - 19.9).abs() < 1e-9);
        tlkit::song_live(&mut s, K, 100.0);
        assert!(s.doc.soundtrack.as_ref().unwrap().delay < lay(&s).total);
    }

    #[test]
    fn lengths_parse_and_clamp() {
        assert_eq!(parse_secs("0.75"), Some(0.75));
        assert_eq!(parse_secs("750ms"), Some(0.75));
        assert_eq!(parse_secs("soon"), None);
        let (mut s, _) = state();
        s.doc.transition = Transition::Cut;
        set_secs(&mut s, 40.0);
        assert_eq!((s.doc.crossfade, s.doc.transition), (MAX_SECS, Transition::Fade));
    }

    #[test]
    fn the_shape_places_clips_on_the_sequence_clock() {
        let (mut s, ids) = state();
        s.doc.crossfade = 0.5;
        let l = lay(&s);
        assert_eq!(l.ids, ids);
        assert_eq!(l.starts, vec![0.0, 2.5, 5.0, 7.5]);
        assert!((l.total - 10.5).abs() < 1e-9);
        assert_eq!(l.at(2.6), Some(1));
        assert_eq!(l.at(0.0), Some(0));
    }

    #[test]
    fn the_preview_job_is_the_sequence_as_shown_and_keyed_by_it() {
        let (mut s, ids) = state();
        let p = proxy::job(&s, K).unwrap();
        assert!((p.secs - lay(&s).total).abs() < 1e-9);
        let k0 = p.key(|_| String::new());
        // A trim, a move or a transition gives another proxy; undo gives the first one back.
        s.gesture_begin();
        tlkit::trim_live(&mut s, ids[0], false, 0.0, 3.0, -1.0);
        s.gesture_end();
        let k1 = proxy::job(&s, K).unwrap().key(|_| String::new());
        assert_ne!(k0, k1);
        s.undo();
        assert_eq!(proxy::job(&s, K).unwrap().key(|_| String::new()), k0);
        // Headless, a missing proxy shows as being made.
        assert!(s.seq.tl.pv.want.is_some());
        assert!(!s.seq.tl.pv.ready());
    }
}
