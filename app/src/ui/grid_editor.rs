//! The grid editor: a grid export's layout, played, over the whole
//! workspace like the sequence timeline.
//!
//! On top: the clips (drag one onto a cell; onto its lower band it plays after the cell's
//! clips), the layout canvas, and the options. The canvas is also the preview: once the grid's
//! quick render (`proxy`, the export's own graph) is ready it plays in the canvas, under the
//! cells' tags and dividers; while it is being made the cells show stills at the playhead.
//! Split a cell side by side or stacked, remove it, drag a divider to resize, drag a cell onto
//! another to swap them.
//!
//! Under it: a timeline on the grid's clock. One lane per cell: its clips one after another
//! (their edges trim them), then what the length mode does with the rest (a held last frame,
//! loop rounds, or the part cut off), and a thin sound line that shows whether the export
//! hears the cell (mix, one cell, the largest, the loudest over time, its place left to
//! right). Then the soundtrack under the grid at its real length, as in the sequence.
//!
//! Every change is one undo step (a divider drag and an edge trim too, on release).

use std::rc::Rc;

use hasami_core::encode::CellSound;
use hasami_core::grid::{self, Aspect, Audio, Dir, Fit, GridLayout, Lane, Length, Preset, Rect, Tail};
use hasami_core::project::{Clip, DubMode, Merge};
use rune::{Color, Cursor, Cx, Drag, El, Key, KeyEvent, Phase, Pixels, SurfaceFit, TextStyle, Tx, col, el, row, spacer};

use crate::icons;
use crate::kit::{self, t};
use crate::proxy::{self, Kind};
use crate::state::State;
use crate::theme::{self, PAL};
use crate::ui::sequence::Back;
use crate::ui::tlkit::{self, CLICK, Clock, Map, PAD, RULER, WAVE_RATE};

const K: Kind = Kind::Grid;

/// The editor's own state (not saved).
pub struct Ed {
    /// Showing, and where Done goes back to.
    pub open: Option<Back>,
    /// The selected cell.
    pub sel: usize,
    pub drag: Option<GDrag>,
    /// The layout while a divider moves; it becomes one undo step on release.
    pub live: Option<GridLayout>,
    /// The window, the soundtrack, the preview.
    pub tl: Clock,
}

impl Default for Ed {
    fn default() -> Self {
        Ed { open: None, sel: 0, drag: None, live: None, tl: Clock::new(K) }
    }
}

impl std::fmt::Debug for Ed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ed").field("open", &self.open).field("sel", &self.sel).field("drag", &self.drag).finish()
    }
}

/// What is being dragged on the canvas. Points are fractions of the canvas (0–1), so they
/// hold whatever size it is drawn at.
#[derive(Clone, Debug, PartialEq)]
pub enum GDrag {
    Divider { path: Vec<usize>, k: usize, span: f64, base: GridLayout },
    Cell { from: usize, at: [f32; 2], moved: bool },
    Clip { id: u64, at: [f32; 2], moved: bool },
}

const LIST_W: f32 = 220.0;
const SIDE_W: f32 = 300.0;
/// Space around the canvas in its area.
const CPAD: f32 = 14.0;
/// The lower band of a cell where a dropped clip plays after the cell's own.
const BAND: f32 = 30.0;
const HEADS_W: f32 = 118.0;
const TOOL_H: f32 = 40.0;
const Y0: f32 = RULER + 4.0;
const SONG_H: f32 = 46.0;
/// The tallest the lanes get before they scroll.
const MAX_ZONE: f32 = 330.0;
/// Inset of a block's name past its trim edge.
const EDGE_IN: f32 = tlkit::EDGE + 3.0;

// ── The grid on its clock ───────────────────────────────────────────────────────────────

/// Heights of one cell's lane (picture, sound) and the gap under it, by how many cells.
fn rows(n: usize) -> (f32, f32, f32) {
    match n {
        0..=4 => (30.0, 11.0, 6.0),
        5..=6 => (26.0, 10.0, 5.0),
        _ => (18.0, 7.0, 4.0),
    }
}

/// The grid's shape on its clock: each cell's clips and lane, the length, each cell's sound.
pub struct Lay {
    /// Per cell: the clips it plays, in order.
    pub ids: Vec<Vec<u64>>,
    pub lanes: Vec<Lane>,
    pub total: f64,
    /// Per cell, as the export makes it.
    pub sound: Vec<CellSound>,
    /// The output picture's size (the canvas's shape, the gap's scale).
    pub out: (f64, f64),
}

impl Lay {
    fn zone_h(&self) -> f32 {
        let (v, a, g) = rows(self.lanes.len());
        Y0 + self.lanes.len() as f32 * (v + a + 2.0 + g) + SONG_H + 6.0
    }
    fn y_cell(&self, i: usize) -> f32 {
        let (v, a, g) = rows(self.lanes.len());
        Y0 + i as f32 * (v + a + 2.0 + g)
    }
    fn y_song(&self) -> f32 {
        self.y_cell(self.lanes.len())
    }
}

/// The clips the export takes, in its order (a cell without clips of its own takes the next
/// free one).
fn order(s: &State) -> Vec<u64> {
    crate::export::export_clips(s).map(|c| c.id).collect()
}

/// The layout shown: the one being dragged, else the project's.
fn shown(s: &State) -> &GridLayout {
    s.grid_ed.live.as_ref().unwrap_or(&s.doc.grid)
}

pub fn lay(s: &State) -> Lay {
    let g = shown(s);
    let ids = g.assign(&order(s));
    let lens: Vec<Vec<f64>> = ids.iter().map(|c| c.iter().map(|id| s.doc.clip(*id).map_or(0.0, Clip::out_len)).collect()).collect();
    let (total, lanes) = grid::lanes(&lens, g.length);
    let export = crate::export::grid_export(s);
    let tg = crate::export::effective(s);
    let sound = match (&export, &tg) {
        (Some((clips, spec)), Some(tg)) => {
            let mut spec = spec.clone();
            spec.layout = g.clone();
            hasami_core::encode::grid_sound(tg, clips, &spec, s.doc.soundtrack.as_ref())
        }
        _ => vec![CellSound { sound: true, heard: true, balance: None }; lanes.len()],
    };
    Lay { ids, lanes, total, sound, out: out_size(s, export, tg.as_ref()) }
}

/// The grid's length (the clock's end).
pub fn clock_total(s: &State) -> f64 {
    lay(s).total
}

// ── Open, close, poll ───────────────────────────────────────────────────────────────────

/// Opens the editor (and makes the export a grid).
pub fn open(s: &mut State) {
    let back = if s.rv.open { Back::Review } else { Back::Export };
    if s.doc.merge != Merge::Grid {
        s.edit(|d| d.merge = Merge::Grid);
    }
    s.sheet = crate::state::Sheet::None;
    s.grid_ed.open = Some(back);
    s.grid_ed.sel = s.grid_ed.sel.min(s.doc.grid.cell_count().saturating_sub(1));
    s.grid_ed.drag = None;
    s.grid_ed.live = None;
    s.grid_ed.tl.drag = None;
    // The workspace's preview holds still under it.
    if !s.paused
        && let Some(p) = &s.player
    {
        p.set_pause(true);
    }
    // Pictures and waveforms of every source with clips.
    let mut srcs: Vec<u64> = s.doc.clips.iter().map(|c| c.source).collect();
    srcs.sort_unstable();
    srcs.dedup();
    for id in srcs {
        crate::work::full(s, id);
    }
    s.grid_ed.tl.pv.live.show(0.0);
    tlkit::fit(s, K);
    proxy::sync(s);
    poll(s);
}

/// Back to the review, or to the Export sheet.
pub fn done(s: &mut State) {
    let back = s.grid_ed.open.take();
    s.grid_ed.drag = None;
    s.grid_ed.live = None;
    s.grid_ed.tl.drag = None;
    s.grid_ed.tl.pv.close();
    if back == Some(Back::Export) && !s.rv.open {
        crate::ui::export::open(s);
    }
}

/// Every frame: the soundtrack's length and waveform when it changed. Cheap.
pub fn poll(s: &mut State) {
    if s.grid_ed.open.is_some() {
        tlkit::poll_song(s, K);
    }
}

// ── Edits ───────────────────────────────────────────────────────────────────────────────

fn pad_color(rgb: u32) -> Color {
    rune::color::hex(&format!("#{:06x}", rgb & 0xffffff)).unwrap_or(Color::BLACK)
}

/// A clip's picture: its strip a little way in, else its source's poster.
fn clip_pic<'a>(s: &'a State, c: &Clip) -> Option<&'a Pixels> {
    tlkit::clip_pic_at(s, c, c.out_len() * 0.25)
}

fn clip_title(c: &Clip) -> String {
    if c.label.trim().is_empty() { format!("#{}", c.number) } else { format!("#{} {}", c.number, c.label.trim()) }
}

/// The output picture's size (the target's when there is one) for the canvas's shape and the
/// gap's scale.
fn out_size(s: &State, export: Option<(Vec<hasami_core::encode::ClipJob>, hasami_core::grid::GridSpec)>, tg: Option<&hasami_core::targets::Target>) -> (f64, f64) {
    let Some((clips, mut g)) = export else { return (1280.0, 720.0) };
    // While a divider moves the picture keeps its size, so the line follows the pointer.
    if let Some(l) = &s.grid_ed.live
        && !matches!(s.grid_ed.drag, Some(GDrag::Divider { .. }))
    {
        g.layout = l.clone();
    }
    match tg {
        Some(tg) => {
            let p = hasami_core::encode::grid_plan_under(tg, &clips, &g, s.doc.soundtrack.as_ref());
            (p.width.max(2) as f64, p.height.max(2) as f64)
        }
        None => {
            let i = hasami_core::encode::grid_input(&clips, &g);
            (i.width.max(2) as f64, i.height.max(2) as f64)
        }
    }
}

/// The canvas in a `bw`×`bh` area: its size.
fn canvas_in(l: &Lay, bw: f32, bh: f32) -> (f32, f32) {
    let (ow, oh) = l.out;
    let (bw, bh) = ((bw - 2.0 * CPAD).max(40.0), (bh - 2.0 * CPAD).max(40.0));
    let k = (bw as f64 / ow).min(bh as f64 / oh);
    ((ow * k) as f32, (oh * k) as f32)
}

/// The cell under a canvas point.
fn cell_at(cells: &[Rect], p: [f32; 2]) -> Option<usize> {
    let (x, y) = (p[0] as f64, p[1] as f64);
    cells.iter().position(|r| x >= r.x && x <= r.x + r.w && y >= r.y && y <= r.y + r.h)
}

/// The point is on the lower band of the cell (a drop there plays after).
fn in_band(r: &Rect, p: [f32; 2]) -> bool {
    p[1] as f64 >= r.y + r.h - (BAND as f64).min(r.h * 0.35)
}

/// A fraction of the canvas in points.
fn to_pt(at: [f32; 2], cw: f32, ch: f32) -> [f32; 2] {
    [at[0] * cw, at[1] * ch]
}

/// Gives cells `a` and `b` the clips they show now, so a swap moves what the user sees (a cell
/// without clips of its own shows the next free one).
fn pin(d: &mut GridLayout, order: &[u64], cells: &[usize]) {
    let per = d.assign(order);
    for &i in cells {
        if let Some(ids) = per.get(i)
            && !ids.is_empty()
            && let Some(path) = d.root.path_of(i)
            && let Some(n) = d.root.at_mut(&path)
            && n.clips.is_empty()
        {
            n.clips = ids.clone();
        }
    }
}

fn swap_cells(s: &mut State, a: usize, b: usize) {
    if a == b {
        return;
    }
    let order = order(s);
    s.edit(|d| {
        pin(&mut d.grid, &order, &[a, b]);
        d.grid.swap(a, b);
    });
    s.grid_ed.sel = b;
}

fn place(s: &mut State, cell: usize, id: u64, append: bool) {
    let order = order(s);
    s.edit(|d| {
        if append {
            pin(&mut d.grid, &order, &[cell]);
        }
        d.grid.place(cell, id, append);
    });
    s.grid_ed.sel = cell;
}

fn split(s: &mut State, dir: Dir) {
    let sel = s.grid_ed.sel;
    let mut new = None;
    s.edit(|d| new = d.grid.split(sel, dir));
    if let Some(n) = new {
        s.grid_ed.sel = n;
    }
}

fn remove(s: &mut State) {
    let sel = s.grid_ed.sel;
    s.edit(|d| {
        d.grid.remove(sel);
    });
    s.grid_ed.sel = sel.min(s.doc.grid.cell_count().saturating_sub(1));
}

fn empty(s: &mut State) {
    let sel = s.grid_ed.sel;
    s.edit(|d| d.grid.clear(sel));
}

/// Picks the cell that plays clip `id` (a trim on its lane).
fn pick_clip(s: &mut State, id: u64) {
    if let Some(i) = s.doc.grid.assign(&order(s)).iter().position(|c| c.contains(&id)) {
        s.grid_ed.sel = i;
    }
}

/// The cell next to the selected one in a direction (by centres, on the unit square).
fn neighbour(g: &GridLayout, from: usize, dx: f64, dy: f64) -> Option<usize> {
    let (cells, _) = g.layout(1.0, 1.0, 0.0);
    let c = cells.get(from)?;
    let (cx, cy) = (c.x + c.w / 2.0, c.y + c.h / 2.0);
    cells
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != from)
        .filter_map(|(i, r)| {
            let (x, y) = (r.x + r.w / 2.0 - cx, r.y + r.h / 2.0 - cy);
            let along = x * dx + y * dy;
            (along > 1e-6).then(|| (i, along + (x * dy - y * dx).abs() * 2.0))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

// ── Keys ────────────────────────────────────────────────────────────────────────────────

/// The editor's keys. Arrows pick a cell, Ctrl+arrows swap it with its neighbour,
/// Shift+arrows resize it, V / H split it side by side / stacked, Delete removes it, 0 empties
/// it, 1–9 put that clip in it (Shift: after its clips). Space plays, J K L shuttle, `,` `.`
/// step frames, Home / End jump, + − `\` zoom the timeline. Enter or Esc go back.
pub fn on_key(s: &mut State, ev: &KeyEvent) -> bool {
    let sel = s.grid_ed.sel;
    let (shift, cmd) = (ev.mods.shift, ev.mods.cmd);
    let arrow = match &ev.key {
        Key::Left => Some((-1.0, 0.0)),
        Key::Right => Some((1.0, 0.0)),
        Key::Up => Some((0.0, -1.0)),
        Key::Down => Some((0.0, 1.0)),
        _ => None,
    };
    if let Some((dx, dy)) = arrow {
        if shift {
            let dir = if dx != 0.0 { Dir::Row } else { Dir::Column };
            s.edit(|d| d.grid.nudge(sel, dir, 0.04 * (dx + dy)));
        } else if let Some(n) = neighbour(&s.doc.grid, sel, dx, dy) {
            if cmd { swap_cells(s, sel, n) } else { s.grid_ed.sel = n }
        }
        return true;
    }
    match &ev.key {
        Key::Escape | Key::Enter => {
            done(s);
            true
        }
        Key::Command('z') | Key::Command('y') => {
            if shift || ev.key == Key::Command('y') { s.redo() } else { s.undo() }
            s.grid_ed.sel = s.grid_ed.sel.min(s.doc.grid.cell_count().saturating_sub(1));
            true
        }
        Key::Delete | Key::Backspace => {
            remove(s);
            true
        }
        Key::Home => {
            proxy::seek(s, K, 0.0, true);
            true
        }
        Key::End => {
            let end = (s.grid_ed.tl.pv.secs - 0.04).max(0.0);
            proxy::seek(s, K, end, true);
            true
        }
        Key::Text(k) if !cmd => {
            let k = k.to_lowercase();
            match k.as_str() {
                "v" | "|" => split(s, Dir::Row),
                "h" => split(s, Dir::Column),
                "0" => empty(s),
                " " => proxy::toggle_play(s, K),
                "k" => proxy::stop(s, K),
                "l" => proxy::shuttle(s, K, false),
                "j" => proxy::shuttle(s, K, true),
                "," | "<" => proxy::frame_step(s, K, false),
                "." | ">" => proxy::frame_step(s, K, true),
                "\\" => tlkit::fit(s, K),
                "+" | "=" => tlkit::zoom_mid(s, K, 0.7),
                "-" | "_" => tlkit::zoom_mid(s, K, 1.4),
                _ => {
                    // Shift+digit gives a symbol on most layouts: map the row back.
                    let digit = k.chars().next().and_then(|c| c.to_digit(10).or_else(|| "!@#$%^&*(".find(c).map(|i| i as u32 + 1)));
                    if let Some(n) = digit.filter(|n| *n >= 1)
                        && let Some(c) = s.doc.clips.get(n as usize - 1)
                    {
                        let id = c.id;
                        place(s, sel, id, shift);
                    }
                }
            }
            true
        }
        _ => false,
    }
}

// ── View ────────────────────────────────────────────────────────────────────────────────

pub fn page(s: &State, cx: &mut Cx<State>) -> El {
    let l = lay(s);
    let scale = cx.env().scale.max(1.0);
    let area = cx.layout_size("gr-stage").unwrap_or([700.0, 380.0]);
    let (cw, ch) = canvas_in(&l, area[0], area[1]);
    proxy::set_box(s, K, (cw * scale).round() as u32, (ch * scale).round() as u32);
    let lanes_w = cx.layout_size("gr-lanes").map_or(1000.0, |[w, _]| w);
    let zone_h = l.zone_h();
    let m = tlkit::view_map(s, K, lanes_w, zone_h, l.total > 0.0);
    let tl_h = TOOL_H + zone_h.min(MAX_ZONE) + 10.0;
    let top = row().key("gr-top").w_full().grow(1.0).min_h(0.0).gap(crate::ui::GUTTER).child(clip_list(s, &l, cw, ch)).child(stage(s, &l, cw, ch)).child(side(s));
    let timeline = kit::panel("gr-tl").w_full().h(tl_h).child(col().w_full().h_full().child(toolbar(s, &l)).child(lanes(s, &l, m)));
    col().key("body").w_full().grow(1.0).min_h(0.0).px(crate::ui::GUTTER).pb(crate::ui::GUTTER).gap(crate::ui::GUTTER).child(header(s, &l)).child(top).child(timeline)
}

fn header(s: &State, l: &Lay) -> El {
    let g = shown(s);
    let n = g.cell_count();
    let (ow, oh) = l.out;
    let mut sub = format!("{n} cell{} · {} · {}×{} · {}", if n == 1 { "" } else { "s" }, kit::len_short(l.total), ow as u32, oh as u32, g.length.label().to_lowercase());
    if let Some(e) = crate::export::effective(s).and_then(|tg| crate::export::estimate(s, &tg)) {
        sub.push_str(&format!(" · ≈ {}", hasami_core::probe::size_label(e.bytes)));
    }
    let back = if s.grid_ed.open == Some(Back::Export) { "Back to the Export sheet" } else { "Back to the review" };
    row()
        .key("gr-head")
        .w_full()
        .pt(10.0)
        .gap(12.0)
        .items_center()
        .child(kit::ghost_btn("gr-back", Some(&icons::CHEVRON_LEFT), back, |s, _| done(s)).help("Esc"))
        .child(col().gap(2.0).shrink().min_w(0.0).child(t("Grid", theme::TITLE, PAL.text)).child(t(sub, theme::BODY, PAL.text_3).truncate()))
        .child(spacer())
        .child(kit::primary("grid-done", Some(&icons::CHECK), "Done", Some("⏎")).on_press_tx(|s: &mut State, tx: &mut Tx| kit::act(s, tx, |s, _| done(s))))
}

/// The clips, to drag onto cells (a click puts one in the selected cell).
fn clip_list(s: &State, l: &Lay, cw: f32, ch: f32) -> El {
    let canvas = rune::memo::layout("grid-canvas");
    // Handlers can't read the layout: the cells go with them.
    let cells = Rc::new(layout_on(s, l, cw, ch).0);
    let mut list = col().key("grid-clips").w_full().gap(6.0).px(10.0).pb(10.0);
    for (i, c) in s.doc.clips.iter().enumerate() {
        let id = c.id;
        let key = format!("gclip-{id}");
        let tile = rune::memo::layout(&key);
        let at_cell = l.ids.iter().position(|ids| ids.contains(&id));
        let place_note = match at_cell {
            Some(k) => format!("cell {}", k + 1),
            None => "not used".into(),
        };
        let dragging = matches!(&s.grid_ed.drag, Some(GDrag::Clip { id: d, moved: true, .. }) if *d == id);
        let mut thumb = el().size(56.0, 32.0).radius(5.0).fill(PAL.raised).clip_rounded(5.0);
        thumb = match clip_pic(s, c) {
            Some(p) => thumb.pixels_fit(p, SurfaceFit::Fill),
            None => thumb.center().child(rune::icon(&icons::FILM, 14.0).color(PAL.text_3)),
        };
        let num = if i < 9 { Some(kit::kbd(&(i + 1).to_string())) } else { None };
        let mut info = col().grow(1.0).min_w(0.0).gap(2.0).child(t(clip_title(c), theme::LABEL, PAL.text).truncate());
        info = info.child(t(format!("{} · {place_note}", kit::len_short(c.out_len())), theme::CAPTION, if at_cell.is_some() { PAL.text_3 } else { PAL.warn }));
        let mut r = row()
            .key(key)
            .role("button")
            .label(format!("Clip {}", clip_title(c)))
            .help("Drag onto a cell (its lower band: play after). Click: into the selected cell")
            .w_full()
            .h(44.0)
            .px(6.0)
            .gap(8.0)
            .items_center()
            .radius(8.0)
            .cursor(Cursor::Grab)
            .hover(PAL.hover)
            .opacity(if dragging { 0.45 } else { 1.0 })
            .child(thumb)
            .child(info);
        if let Some(k) = num {
            r = r.child(k);
        }
        let cells = cells.clone();
        r = r.on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| {
            tx.instant();
            let at = match (tile, canvas) {
                (Some(tr), Some(cr)) => [(tr[0] - cr[0] + d.x) / cr[2].max(1.0), (tr[1] - cr[1] + d.y) / cr[3].max(1.0)],
                _ => [-1e4, -1e4],
            };
            let moved = d.dx.abs() + d.dy.abs() > CLICK;
            match d.phase {
                Phase::Down => s.grid_ed.drag = Some(GDrag::Clip { id, at, moved: false }),
                Phase::Move => s.grid_ed.drag = Some(GDrag::Clip { id, at, moved }),
                Phase::Up => {
                    s.grid_ed.drag = None;
                    if d.cancelled() {
                        return;
                    }
                    if !moved {
                        let sel = s.grid_ed.sel;
                        place(s, sel, id, false);
                        return;
                    }
                    let p = to_pt(at, cw, ch);
                    if let Some(k) = cell_at(&cells, p) {
                        place(s, k, id, in_band(&cells[k], p));
                    }
                }
            }
        });
        list = list.child(r);
    }
    if s.doc.clips.is_empty() {
        list = list.child(t("No clips yet: mark some with I and O.", theme::BODY, PAL.text_3).wrap());
    }
    kit::panel("gr-clips").w(LIST_W).h_full().child(
        col()
            .w_full()
            .h_full()
            .child(row().w_full().px(16.0).pt(12.0).pb(8.0).child(kit::overline("Clips")))
            .child(col().key("grid-clips-scroll").w_full().grow(1.0).min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: false }).child(list)),
    )
}

fn layout_on(s: &State, l: &Lay, w: f32, h: f32) -> (Vec<Rect>, Vec<grid::Divider>) {
    let g = shown(s);
    let (ow, _) = l.out;
    let k = w as f64 / ow;
    let gap = if g.gap == 0 { 0.0 } else { (g.gap as f64 * k).max(2.0) };
    g.layout(w as f64, h as f64, gap)
}

/// The preview shows the grid as it is now (not a layout being dragged).
fn plays(s: &State) -> bool {
    s.grid_ed.tl.pv.ready() && s.grid_ed.live.is_none()
}

/// The canvas: the layout, its clips' pictures (stills at the playhead) or the preview
/// playing under it, the dividers, the drag's target; the transport under it.
fn stage(s: &State, l: &Lay, cw: f32, ch: f32) -> El {
    let g = shown(s);
    let pv = &s.grid_ed.tl.pv;
    let (cells, divs) = layout_on(s, l, cw, ch);
    let all = Rc::new(cells.clone());
    let own: Vec<bool> = g.root.cells().iter().map(|c| !c.clips.is_empty()).collect();
    let pad = pad_color(g.pad);
    let fit = if g.fit == Fit::Fill { SurfaceFit::Fill } else { SurfaceFit::Fit };
    let sel = s.grid_ed.sel.min(cells.len().saturating_sub(1));
    let video = plays(s);
    let playing = video && pv.playing();
    let now = pv.live.time();
    // Where a drag would land.
    let (over, band) = match &s.grid_ed.drag {
        Some(GDrag::Clip { at, moved: true, .. }) => {
            let p = to_pt(*at, cw, ch);
            match cell_at(&cells, p) {
                Some(k) => (Some(k), in_band(&cells[k], p)),
                None => (None, false),
            }
        }
        Some(GDrag::Cell { from, at, moved: true }) => (cell_at(&cells, to_pt(*at, cw, ch)).filter(|k| k != from), false),
        _ => (None, false),
    };
    let one_heard = matches!(g.audio, Audio::Cell(_) | Audio::Largest | Audio::Loudest);
    let mut canvas = el().key("grid-canvas").size(cw, ch).fill(pad).border(1.0, PAL.border_strong);
    if video {
        canvas = canvas.native_surface(&pv.surface, SurfaceFit::Fill);
    }
    for (i, r) in cells.iter().enumerate() {
        let ids = l.ids.get(i).cloned().unwrap_or_default();
        let first = ids.first().and_then(|id| s.doc.clip(*id));
        let mut cell = el().key(format!("gcell-{i}")).role("button").label(format!("Cell {}", i + 1)).absolute(r.x as f32, r.y as f32).size(r.w as f32, r.h as f32).clip_rounded(2.0).cursor(Cursor::Grab);
        if !video {
            // The still of what the cell shows at the playhead.
            let pic = l.lanes.get(i).and_then(|ln| ln.at(now, l.total)).and_then(|(k, off)| ids.get(k).and_then(|id| s.doc.clip(*id)).and_then(|c| tlkit::clip_pic_at(s, c, off)));
            cell = cell.fill(pad);
            cell = match pic.or_else(|| first.and_then(|c| clip_pic(s, c))) {
                Some(p) => cell.pixels_fit(p, fit),
                None if first.is_some() => cell.fill(PAL.raised),
                None => cell,
            };
        }
        // Number, clips, and what plays; hidden while the preview plays.
        let mut tag = row().gap(5.0).items_center().absolute(6.0, 6.0).h(20.0).px(6.0).radius(5.0).fill(Color::BLACK.alpha(0.62)).child(t((i + 1).to_string(), TextStyle::new(11.0, 600.0), PAL.text));
        if let Some(c) = first {
            tag = tag.child(t(clip_title(c), theme::CAPTION, PAL.text_2).max_w((r.w as f32 - 70.0).max(20.0)).truncate());
            if ids.len() > 1 {
                tag = tag.child(t(format!("+{}", ids.len() - 1), theme::CAPTION, PAL.accent_hi));
            }
            if !own.get(i).copied().unwrap_or(false) {
                tag = tag.child(t("auto", theme::CAPTION, PAL.text_3));
            }
        }
        if one_heard && l.sound.get(i).is_some_and(|c| c.heard) {
            tag = tag.child(rune::icon(&icons::VOLUME, 12.0).color(PAL.accent_hi));
        }
        if r.w > 60.0 && r.h > 34.0 && !playing {
            cell = cell.child(tag);
        }
        if first.is_none() && r.w > 90.0 && r.h > 50.0 && !video {
            cell = cell.center().child(col().items_center().gap(4.0).child(rune::icon(&icons::PLUS, 18.0).color(PAL.text_3)).child(t("Drop a clip", theme::CAPTION, PAL.text_3)));
        }
        if over == Some(i) {
            if band {
                let bh = (BAND).min(r.h as f32 * 0.35);
                cell = cell.child(
                    el().pin(Some(0.0), None, Some(0.0), Some(0.0))
                        .h(bh)
                        .center()
                        .fill(PAL.accent.alpha(0.85))
                        .child(t(if first.is_some() { "Play after" } else { "Play here" }, TextStyle::new(11.0, 600.0), PAL.on_accent)),
                );
            } else {
                cell = cell.child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(PAL.accent.alpha(0.22)));
            }
            cell = cell.child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).border(2.0, PAL.accent));
        } else if i == sel && !playing {
            cell = cell.child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).border(2.0, PAL.accent));
        }
        let rect = *r;
        let all = all.clone();
        cell = cell.on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| {
            tx.instant();
            let at = [(rect.x as f32 + d.x) / cw.max(1.0), (rect.y as f32 + d.y) / ch.max(1.0)];
            let moved = d.dx.abs() + d.dy.abs() > CLICK;
            match d.phase {
                Phase::Down => {
                    s.grid_ed.sel = i;
                    s.grid_ed.drag = Some(GDrag::Cell { from: i, at, moved: false });
                }
                Phase::Move => s.grid_ed.drag = Some(GDrag::Cell { from: i, at, moved }),
                Phase::Up => {
                    s.grid_ed.drag = None;
                    if d.cancelled() || !moved {
                        return;
                    }
                    if let Some(k) = cell_at(&all, to_pt(at, cw, ch)) {
                        swap_cells(s, i, k);
                    }
                }
            }
        });
        canvas = canvas.child(cell);
    }
    if !playing {
        for dv in divs {
            canvas = canvas.child(divider(s, &dv));
        }
    }
    // The picture being dragged follows the pointer.
    let ghost = match &s.grid_ed.drag {
        Some(GDrag::Clip { id, at, moved: true }) => s.doc.clip(*id).map(|c| (clip_pic(s, c), to_pt(*at, cw, ch))),
        Some(GDrag::Cell { from, at, moved: true }) => l.ids.get(*from).and_then(|ids| ids.first()).and_then(|id| s.doc.clip(*id)).map(|c| (clip_pic(s, c), to_pt(*at, cw, ch))),
        _ => None,
    };
    if let Some((pic, at)) = ghost {
        let mut gh = el().absolute(at[0] - 40.0, at[1] - 22.0).size(80.0, 45.0).radius(6.0).clip_rounded(6.0).fill(PAL.raised).border(2.0, PAL.accent).shadow(8.0, 24.0, Color::BLACK.alpha(0.5)).opacity(0.9);
        if let Some(p) = pic {
            gh = gh.pixels_fit(p, SurfaceFit::Fill);
        }
        canvas = canvas.child(gh);
    }
    // Under the canvas: the preview's state while it is being made, else how to edit.
    let note = if s.doc.clips.is_empty() {
        t("Mark clips first: they fill the cells in order.", theme::CAPTION, PAL.text_3).truncate()
    } else if pv.error.is_some() || pv.progress.is_some() || (!pv.ready() && pv.want.is_some()) {
        let mut r = row().key("gr-render").gap(10.0).items_center().shrink().min_w(0.0);
        let (txt, c) = match (&pv.error, pv.progress) {
            (Some(e), _) => (format!("The preview couldn't be made: {e}"), PAL.warn),
            (None, Some(_)) if pv.reading => ("Reading subtitles… · stills at the playhead meanwhile".to_string(), PAL.text_2),
            (None, Some(f)) => (format!("Rendering the preview… {:.0}% · stills at the playhead meanwhile", f * 100.0), PAL.text_2),
            (None, None) => ("Preparing the preview… · stills at the playhead meanwhile".to_string(), PAL.text_2),
        };
        if let Some(f) = pv.progress {
            r = r.child(el().w(90.0).child(kit::bar(f, 4.0, PAL.accent, PAL.track)));
        }
        r = r.child(t(txt, theme::CAPTION, c).truncate().shrink().min_w(0.0));
        if pv.play_when_ready {
            r = r.child(t("Plays when ready", theme::CAPTION, PAL.accent_hi));
        }
        r
    } else if s.grid_ed.live.is_some() {
        t("Resizing: the preview follows on release.", theme::CAPTION, PAL.text_3).truncate()
    } else {
        t("Drag clips onto cells, cells onto cells to swap, the lines between them to resize.", theme::CAPTION, PAL.text_3).truncate()
    };
    let area = col().key("gr-stage").w_full().grow(1.0).min_h(0.0).fill(PAL.stage).clip_rounded(10.0).items_center().justify_center().child(canvas);
    kit::panel("gr-preview").grow(1.0).min_w(0.0).h_full().child(
        col()
            .w_full()
            .h_full()
            .padding(8.0)
            .gap(6.0)
            .child(area)
            .child(row().w_full().h(18.0).px(8.0).items_center().child(note))
            .child(tlkit::transport(s, K, l.total, "grid")),
    )
}

/// A divider's grab area, wider than the gap it sits in.
fn divider(s: &State, dv: &grid::Divider) -> El {
    const GRAB: f64 = 12.0;
    let r = dv.rect;
    let row_split = dv.dir == Dir::Row;
    let (x, y, w, h) = if row_split { (r.x + r.w / 2.0 - GRAB / 2.0, r.y, GRAB, r.h) } else { (r.x, r.y + r.h / 2.0 - GRAB / 2.0, r.w, GRAB) };
    let active = matches!(&s.grid_ed.drag, Some(GDrag::Divider { path, k, .. }) if *path == dv.path && *k == dv.k);
    let line = if row_split { el().w(if active { 3.0 } else { 2.0 }).h_full() } else { el().h(if active { 3.0 } else { 2.0 }).w_full() };
    let line = line.radius(1.0).fill(if active { PAL.accent } else { Color::WHITE.alpha(0.0) });
    let key = format!("gdiv-{}-{}", dv.path.iter().map(|p| p.to_string()).collect::<Vec<_>>().join("."), dv.k);
    let (path, k, span) = (dv.path.clone(), dv.k, dv.span);
    el().key(key)
        .role("slider")
        .label("Resize cells")
        .absolute(x as f32, y as f32)
        .size(w as f32, h as f32)
        .center()
        .cursor(if row_split { Cursor::ResizeColumn } else { Cursor::ResizeRow })
        .hover(PAL.accent.alpha(0.35))
        .child(line)
        .on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| {
            tx.instant();
            let delta = if row_split { d.dx } else { d.dy } as f64;
            match d.phase {
                Phase::Down => {
                    let base = s.doc.grid.clone();
                    s.grid_ed.live = Some(base.clone());
                    s.grid_ed.drag = Some(GDrag::Divider { path: path.clone(), k, span, base });
                }
                Phase::Move => {
                    if let Some(GDrag::Divider { base, .. }) = &s.grid_ed.drag {
                        let mut g = base.clone();
                        g.drag(&path, k, delta, span);
                        s.grid_ed.live = Some(g);
                    }
                }
                Phase::Up => {
                    let live = s.grid_ed.live.take();
                    s.grid_ed.drag = None;
                    if let Some(g) = live.filter(|_| !d.cancelled()) {
                        s.edit(|d| d.grid = g);
                    }
                }
            }
        })
}

/// A preset drawn small.
fn preset_tile(s: &State, p: Preset) -> El {
    let g = GridLayout::preset(p);
    let (w, h) = (44.0f32, 28.0f32);
    let (cells, _) = g.layout(w as f64, h as f64, 2.0);
    let on = s.doc.grid.preset_of() == Some(p);
    let mut pic = el().size(w, h);
    for r in cells {
        pic = pic.child(el().absolute(r.x as f32, r.y as f32).size(r.w as f32, r.h as f32).radius(2.0).fill(if on { PAL.accent.alpha(0.85) } else { PAL.text_3.alpha(0.55) }));
    }
    let mut b = col()
        .key(format!("gpre-{}", p.label()))
        .role("button")
        .label(format!("Layout {}", p.label()))
        .help(format!("Start from {}: cells keep their clips in order", p.label()))
        .padding(6.0)
        .gap(4.0)
        .items_center()
        .radius(8.0)
        .cursor(Cursor::Pointer)
        .hover(PAL.hover)
        .child(pic)
        .child(t(p.label(), theme::CAPTION, if on { PAL.text } else { PAL.text_3 }))
        .on_press_tx(move |s: &mut State, tx: &mut Tx| {
            kit::act(s, tx, |s, _| {
                s.edit(|d| d.grid.apply_preset(p));
                s.grid_ed.sel = s.grid_ed.sel.min(s.doc.grid.cell_count() - 1);
            })
        });
    if on {
        b = b.fill(PAL.raised).border(1.0, PAL.border_strong);
    }
    b
}

fn section(title: &str, body: El) -> El {
    col().w_full().gap(8.0).child(kit::overline(title)).child(body)
}

fn small_btn(key: &'static str, label: &str, help: &str, f: fn(&mut State)) -> El {
    kit::ghost(key, None, label).h(28.0).px(10.0).help(help.to_string()).on_press_tx(move |s: &mut State, tx: &mut Tx| kit::act(s, tx, |s, _| f(s)))
}

/// The options: layouts, the selected cell, the picture, length, sound and the soundtrack.
fn side(s: &State) -> El {
    let g = &s.doc.grid;
    let sel = s.grid_ed.sel.min(g.cell_count().saturating_sub(1));
    let mut presets = row().w_full().flex_wrap().gap(2.0);
    for p in Preset::ALL {
        presets = presets.child(preset_tile(s, p));
    }
    let can_remove = g.cell_count() > 1;
    let cell = col()
        .w_full()
        .gap(6.0)
        .child(row().gap(6.0).child(small_btn("gsplit-row", "Split ⇆", "Split side by side (V)", |s| split(s, Dir::Row))).child(small_btn("gsplit-col", "Split ⇅", "Split stacked (H)", |s| split(s, Dir::Column))))
        .child(
            row()
                .gap(6.0)
                .child(small_btn("gempty", "Empty", "Take the next free clip again (0)", empty))
                .child(small_btn("gremove", "Remove", "Remove the cell (Delete)", remove).opacity(if can_remove { 1.0 } else { 0.4 })),
        );
    let fit_i = if g.fit == Fit::Fill { 1 } else { 0 };
    let shape_i = Aspect::ALL.iter().position(|a| *a == g.aspect);
    let picture = col()
        .w_full()
        .gap(8.0)
        .child(kit::segmented_with("gfit", &["Fit whole", "Fill cell"], Some(fit_i), |s, i, _| {
            s.edit(|d| d.grid.fit = if i == 1 { Fit::Fill } else { Fit::Fit });
        }).help("Fit: bars of the pad colour. Fill: the edges are cut"))
        .child(kit::segmented_with("gshape", &Aspect::ALL.map(Aspect::label), shape_i, |s, i, _| {
            s.edit(|d| d.grid.aspect = Aspect::ALL[i]);
        }).help("The picture's shape"));
    const GAPS: [u32; 5] = [0, 2, 4, 8, 16];
    let gap_i = GAPS.iter().position(|x| *x == g.gap);
    let mut swatches = row().gap(8.0).items_center();
    for (rgb, name) in grid::PADS {
        let on = g.pad == rgb;
        let mut sw = el()
            .key(format!("gpad-{rgb:06x}"))
            .role("button")
            .label(format!("Pad colour {name}"))
            .help(name.to_string())
            .size(22.0, 22.0)
            .radius(11.0)
            .fill(pad_color(rgb))
            .border(1.0, Color::WHITE.alpha(0.25))
            .cursor(Cursor::Pointer)
            .on_press_tx(move |s: &mut State, tx: &mut Tx| kit::act(s, tx, |s, _| {
                s.edit(|d| d.grid.pad = rgb);
            }));
        if on {
            sw = sw.outline(2.0, 2.0, PAL.accent);
        }
        swatches = swatches.child(sw);
    }
    let gap = col()
        .w_full()
        .gap(8.0)
        .child(kit::segmented_with("ggap", &["0", "2", "4", "8", "16"], gap_i, |s, i, _| {
            s.edit(|d| d.grid.gap = GAPS[i]);
        }).help("Pixels between cells, in the output"))
        .child(swatches);
    let len_i = Length::ALL.iter().position(|l| *l == g.length);
    let length = col()
        .w_full()
        .gap(6.0)
        .child(kit::segmented_with("glen", &["Hold", "Shortest", "Loop"], len_i, |s, i, _| {
            s.edit(|d| d.grid.length = Length::ALL[i]);
        }))
        .child(t(
            match g.length {
                Length::Longest => "As long as the longest cell; the others hold their last frame.",
                Length::Shortest => "Ends with the shortest cell; the rest of the others is not used.",
                Length::Loop => "As long as the longest cell; the others start over.",
            },
            theme::CAPTION,
            PAL.text_3,
        ).wrap());
    let modes: [(Audio, &str, &str); 5] = [
        (Audio::Mix, "Mix all", "Every cell at its own volume"),
        (Audio::Normalise, "Normalise all", "Every cell brought to the same loudness"),
        (Audio::Cell(sel), "Selected cell", "Only the selected cell"),
        (Audio::Largest, "Largest cell", "The biggest cell with sound"),
        (Audio::Loudest, "Loudest cell", "Follows whichever cell is loudest (measured for the preview and the export)"),
    ];
    let mut sound = col().w_full().gap(2.0);
    for (i, (mode, label, help)) in modes.into_iter().enumerate() {
        let on = std::mem::discriminant(&g.audio) == std::mem::discriminant(&mode);
        let label = match (g.audio, mode) {
            (Audio::Cell(k), Audio::Cell(_)) if on => format!("{label} · cell {}", k + 1),
            _ => label.to_string(),
        };
        let mark = if on { kit::dot(8.0, PAL.accent).outline(2.0, 2.0, PAL.accent.alpha(0.4)) } else { el().size(8.0, 8.0).radius(4.0).border(1.5, PAL.text_3) };
        sound = sound.child(
            row()
                .key(format!("gaudio-{i}"))
                .role("radio")
                .label(label.clone())
                .w_full()
                .h(30.0)
                .px(8.0)
                .gap(10.0)
                .items_center()
                .radius(7.0)
                .cursor(Cursor::Pointer)
                .hover(PAL.hover)
                .fill(if on { PAL.raised } else { Color::TRANSPARENT })
                .child(mark)
                .child(t(label, theme::LABEL, if on { PAL.text } else { PAL.text_2 }))
                .help(help.to_string())
                .on_press_tx(move |s: &mut State, tx: &mut Tx| {
                    kit::act(s, tx, |s, _| {
                        let m = if let Audio::Cell(_) = mode { Audio::Cell(s.grid_ed.sel) } else { mode };
                        s.edit(|d| d.grid.audio = m);
                    })
                }),
        );
    }
    let body = col()
        .w_full()
        .px(16.0)
        .py(14.0)
        .gap(18.0)
        .child(section("Start from", presets))
        .child(section(&format!("Cell {}", sel + 1), cell))
        .child(section("Picture", picture))
        .child(section("Gap and pad colour", gap))
        .child(section("Length", length))
        .child(section(
            "Sound",
            sound.child(
                row()
                    .w_full()
                    .gap(10.0)
                    .items_center()
                    .pt(6.0)
                    .help("Each cell's sound comes from its side of the picture (stereo)")
                    .child(kit::switch_on("gpan", "Place sound by cell", g.pan, |s, _| {
                        s.edit(|d| d.grid.pan = !d.grid.pan);
                    }))
                    .child(t("Place sound by cell", theme::LABEL, PAL.text_2)),
            ),
        ))
        .child(kit::divider())
        .child(tlkit::song_box(s, K, "grid"));
    kit::panel("gr-side").w(SIDE_W).h_full().child(col().key("grid-side").w_full().h_full().min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: false }).child(body))
}

// ── The timeline ────────────────────────────────────────────────────────────────────────

fn toolbar(s: &State, l: &Lay) -> El {
    let mut info = row().gap(10.0).items_center();
    if let Some(i) = tlkit::song_info(s, K, l.total) {
        info = info.child(i);
    }
    info = info.child(t(kit::len_short(l.total), TextStyle::new(15.0, 600.0).features("'tnum' 1"), PAL.text)).child(t(shown(s).length.label(), theme::CAPTION, PAL.text_2));
    let bar = row().key("gr-toolbar").w_full().h(TOOL_H).px(12.0).gap(6.0).items_center().child(kit::overline("Timeline"));
    tlkit::zoom_buttons(K, bar)
        .child(t("One lane per cell; drag a clip's edges to trim it.", theme::CAPTION, PAL.text_3).truncate().shrink().min_w(0.0).ml(6.0))
        .child(spacer())
        .child(info)
}

/// What a cell's sound line says under its name.
fn sound_note(s: &State, l: &Lay, i: usize) -> (String, Color) {
    let g = shown(s);
    let cs = l.sound.get(i).copied().unwrap_or_default();
    let replaced = s.doc.soundtrack.as_ref().is_some_and(|st| st.mode == DubMode::Replace);
    if l.ids.get(i).is_none_or(|c| c.is_empty()) {
        return ("empty".into(), PAL.text_3);
    }
    if !cs.sound {
        return ("no sound".into(), PAL.text_3);
    }
    if replaced {
        return ("replaced".into(), PAL.text_3);
    }
    if g.audio == Audio::Loudest {
        let sw = &s.grid_ed.tl.pv.switches;
        if sw.is_empty() {
            return (if cs.heard { "largest, till measured" } else { "measured on render" }.into(), PAL.text_3);
        }
        let turns = sw.iter().filter(|x| x.1 == i).count();
        return if turns > 0 { (format!("loudest ×{turns}"), PAL.accent_hi) } else { ("never the loudest".into(), PAL.text_3) };
    }
    if !cs.heard {
        return ("not heard".into(), PAL.text_3);
    }
    let lvl = if g.audio == Audio::Normalise { " · levelled" } else { "" };
    match cs.balance {
        Some(b) if b < -0.05 => (format!("heard · L {:.0}%{lvl}", -b * 100.0), PAL.accent_hi),
        Some(b) if b > 0.05 => (format!("heard · R {:.0}%{lvl}", b * 100.0), PAL.accent_hi),
        Some(_) => (format!("heard · centre{lvl}"), PAL.accent_hi),
        None => (format!("heard{lvl}"), PAL.accent_hi),
    }
}

fn lanes(s: &State, l: &Lay, m: Map) -> El {
    let n = l.lanes.len();
    let (vh, ah, gh) = rows(n);
    let zone_h = l.zone_h();
    let mut heads = col().key("gr-heads").w(HEADS_W).h(zone_h).child(el().h(Y0));
    for i in 0..n {
        let (note, c) = sound_note(s, l, i);
        let sel = i == s.grid_ed.sel;
        heads = heads
            .child(
                col()
                    .key(format!("gr-head-{i}"))
                    .role("button")
                    .label(format!("Cell {}", i + 1))
                    .w_full()
                    .h(vh + ah + 2.0)
                    .px(12.0)
                    .gap(1.0)
                    .justify_center()
                    .cursor(Cursor::Pointer)
                    .on_press_tx(move |s: &mut State, tx: &mut Tx| kit::act(s, tx, |s, _| s.grid_ed.sel = i))
                    .child(t(format!("Cell {}", i + 1), theme::LABEL, if sel { PAL.accent_hi } else { PAL.text_2 }))
                    .child(t(note, TextStyle::new(10.0, 500.0), c).truncate()),
            )
            .child(el().h(gh));
    }
    heads = heads.child(tlkit::head("Soundtrack", tlkit::song_sub(s), SONG_H));
    let mut zone = el().key("gr-zone").absolute(0.0, 0.0).w_full().h(zone_h).clip_rounded(0.0).on_drag(|s: &mut State, d: &mut Drag, tx: &mut Tx| {
        tlkit::scrub_drag(s, K, d, tx);
    });
    zone = tlkit::ruler(K, &m, zone);
    for i in 0..n {
        zone = cell_lane(s, l, &m, zone, i);
    }
    // The grid's end, across the cells.
    let xe = m.x(l.total);
    if l.total > 0.0 && xe > PAD - 1.0 && xe < m.w - PAD + 1.0 {
        zone = zone.child(el().key("gr-end").absolute(xe - 0.5, Y0 - 2.0).w(1.0).h(l.y_song() - Y0).fill(PAL.text_2.alpha(0.6)));
    }
    zone = tlkit::song_lane(s, K, &m, zone, l.y_song(), SONG_H, l.total, "grid");
    zone = tlkit::playhead(s, K, zone, zone_h);
    let body = row().w_full().h(zone_h).pt(4.0).child(heads).child(tlkit::lanes_box(K, zone_h).child(zone));
    if zone_h > MAX_ZONE {
        col().key("gr-lanes-scroll").w_full().h(MAX_ZONE).scroll(rune::ScrollSpec { stick_bottom: false }).child(body)
    } else {
        body
    }
}

/// Picture tiles of clip `c` into a block at `x`, `w` × `h` (only those in view); `round_a`
/// is where the clip's first frame sits on the clock.
#[allow(clippy::too_many_arguments)]
fn tiles(s: &State, c: &Clip, m: &Map, mut b: El, x: f32, w: f32, h: f32, round_a: f64) -> El {
    let tw = (h * 16.0 / 9.0).max(8.0);
    let spp = m.spp();
    let x0 = m.x(round_a);
    let first = (((x - x0) / tw).floor() as i64).max(0);
    let last = ((x + w - x0) / tw).ceil() as i64;
    for j in first..last.min(first + 64) {
        let tx = x0 + j as f32 * tw - x;
        let at = ((j as f32 + 0.5) * tw) as f64 * spp;
        if at > c.out_len() + tw as f64 * spp {
            break;
        }
        if let Some(p) = tlkit::clip_pic_at(s, c, at.min(c.out_len())) {
            b = b.child(el().absolute(tx, 0.0).size(tw + 0.5, h).pixels_fit(p, SurfaceFit::Fill));
        }
        b = b.child(el().absolute(tx, 0.0).w(1.0).h(h).fill(Color::BLACK.alpha(0.3)));
    }
    b
}

/// The intervals cell `i` is heard over, in `[0, total]`: all of it, none, or (loudest, once
/// measured) from each switch to it until the next.
fn heard_spans(s: &State, l: &Lay, i: usize) -> Vec<(f64, f64)> {
    let cs = l.sound.get(i).copied().unwrap_or_default();
    let sw = &s.grid_ed.tl.pv.switches;
    if shown(s).audio == Audio::Loudest && !sw.is_empty() {
        return sw.iter().enumerate().filter(|(_, x)| x.1 == i).map(|(k, x)| (x.0, sw.get(k + 1).map_or(l.total, |y| y.0))).collect();
    }
    if cs.heard { vec![(0.0, l.total)] } else { vec![] }
}

/// One cell's lane: its clips (pictures, name, length, trim edges), what the length mode does
/// with the rest, and its sound line.
fn cell_lane(s: &State, l: &Lay, m: &Map, mut zone: El, i: usize) -> El {
    let n = l.lanes.len();
    let (vh, ah, _) = rows(n);
    let y = l.y_cell(i);
    let ya = y + vh + 2.0;
    let lane = &l.lanes[i];
    let ids = &l.ids[i];
    let sel = i == s.grid_ed.sel;
    let total = l.total;
    let replaced = s.doc.soundtrack.as_ref().is_some_and(|st| st.mode == DubMode::Replace);
    let spans = heard_spans(s, l, i);
    zone = zone.child(el().absolute(PAD, y).w(m.inner()).h(vh).radius(5.0).fill(PAL.field).border(if sel { 1.5 } else { 0.0 }, PAL.accent.alpha(0.7)));
    zone = zone.child(el().absolute(PAD, ya).w(m.inner()).h(ah).radius(3.0).fill(PAL.field.alpha(0.6)));
    if lane.tail == Tail::Empty {
        let w = (m.x(total.max(0.5)) - PAD).max(120.0);
        let pad = pad_color(shown(s).pad);
        return zone.child(
            row()
                .key(format!("gr-empty-{i}"))
                .absolute(PAD, y)
                .size(w.min(m.inner()), vh)
                .radius(5.0)
                .border(1.0, PAL.border_strong)
                .border_dash(4.0, 3.0)
                .px(8.0)
                .gap(6.0)
                .items_center()
                .child(el().size(10.0, 10.0).radius(2.0).fill(pad).border(1.0, Color::WHITE.alpha(0.3)))
                .child(t("Empty: the pad colour", TextStyle::new(10.0, 500.0), PAL.text_3).truncate()),
        );
    }
    // Rounds: the clips' own play, then loop rounds drawn as ghosts.
    let mut rounds: Vec<(f64, bool)> = vec![(0.0, false)];
    if let Tail::Loop(rs) = &lane.tail {
        rounds.extend(rs.iter().map(|r| (r.0, true)));
    }
    for (r0, ghost) in rounds {
        let tag = if ghost { format!("-r{}", (r0 * 1000.0) as i64) } else { String::new() };
        for (k, (a, b)) in lane.pieces.iter().enumerate() {
            let Some(c) = ids.get(k).and_then(|id| s.doc.clip(*id)) else { continue };
            let (a, b) = (r0 + a, r0 + b);
            let end = if ghost { b.min(total) } else { b };
            if a >= end {
                continue;
            }
            let Some((x, w)) = m.span(a, end) else { continue };
            let mut blk = el().key(format!("gr-clip-{i}-{k}{tag}")).absolute(x, y).size(w, vh).radius(5.0).clip_rounded(5.0).fill(PAL.raised).opacity(if ghost { 0.45 } else { 1.0 });
            blk = tiles(s, c, m, blk, x, w, vh, a);
            if ghost {
                blk = blk.border(1.0, PAL.accent.alpha(0.6)).border_dash(4.0, 3.0);
                if w > 44.0 && k == 0 {
                    blk = blk.child(row().absolute(4.0, 3.0).h(14.0).px(4.0).gap(3.0).items_center().radius(3.0).fill(Color::BLACK.alpha(0.6)).child(rune::icon(&icons::LOOP, 9.0).color(PAL.accent_hi)).child(t("loop", TextStyle::new(9.5, 600.0), PAL.accent_hi)));
                }
            } else {
                blk = blk.border(if sel { 1.5 } else { 1.0 }, if sel { PAL.accent } else { PAL.border_strong }).role("button").label(format!("Clip {} in cell {}", clip_title(c), i + 1)).help("Drag its edges to trim it");
                if w > 54.0 && vh >= 18.0 {
                    blk = blk.child(row().absolute(EDGE_IN, 3.0).max_w((w - 2.0 * EDGE_IN).max(16.0)).h((vh - 6.0).min(16.0)).px(5.0).items_center().radius(4.0).fill(Color::BLACK.alpha(0.66)).child(t(format!("{} · {}", clip_title(c), kit::len_short(c.out_len())), TextStyle::new(10.0, 600.0).features("'tnum' 1"), PAL.text).truncate()));
                }
                if w >= 3.0 * tlkit::EDGE {
                    for head in [true, false] {
                        blk = blk.child(tlkit::edge(K, c.id, head, w, vh, sel, pick_clip));
                    }
                }
            }
            zone = zone.child(blk);
            // The clip's sound under it.
            zone = sound_piece(s, c, m, zone, (a, end), (ya, ah), &spans, replaced, &format!("{i}-{k}{tag}"));
        }
    }
    match &lane.tail {
        Tail::Hold { at } => {
            if let Some((x, w)) = m.span(*at, total) {
                let last = ids.last().and_then(|id| s.doc.clip(*id));
                let mut hold = row().key(format!("gr-hold-{i}")).absolute(x, y).size(w, vh).radius(5.0).clip_rounded(5.0).fill(PAL.warn.alpha(0.08)).border(1.0, PAL.warn.alpha(0.65)).border_dash(4.0, 3.0).px(6.0).gap(5.0).items_center();
                if let Some(p) = last.and_then(|c| tlkit::clip_pic_at(s, c, c.out_len())).filter(|_| vh >= 18.0) {
                    hold = hold.child(el().size((vh - 6.0) * 16.0 / 9.0, vh - 6.0).radius(3.0).clip_rounded(3.0).pixels_fit(p, SurfaceFit::Fill).opacity(0.6));
                }
                if w > 90.0 {
                    hold = hold.child(t(format!("Holds the last frame · {}", kit::len_short(total - at)), TextStyle::new(10.0, 500.0), PAL.warn).truncate());
                }
                zone = zone.child(hold);
            }
        }
        Tail::Cut { at, to } => {
            if let Some((x, w)) = m.span(*at, *to) {
                let mut cut = row().key(format!("gr-cut-{i}")).absolute(x, y).size(w, vh + 2.0 + ah).radius(5.0).fill(Color::BLACK.alpha(0.62)).px(6.0).items_center();
                if w > 80.0 {
                    cut = cut.child(t(format!("+{} not used", kit::len_short(to - at)), TextStyle::new(10.0, 500.0), PAL.text_3).truncate());
                }
                zone = zone.child(cut);
            }
        }
        _ => {}
    }
    zone
}

/// A clip's sound under its block, `span` on the clock at `(y, h)`: its waveform, bright
/// where the export hears the cell (`spans`), dim elsewhere and all along under a Replace
/// soundtrack. One bar every 4 points, each drawn once. Nothing for a clip without sound.
#[allow(clippy::too_many_arguments)]
fn sound_piece(s: &State, c: &Clip, m: &Map, zone: El, span: (f64, f64), (y, h): (f32, f32), spans: &[(f64, f64)], replaced: bool, tag: &str) -> El {
    const STEP: f32 = 4.0;
    let (a, b) = span;
    let Some((x, w)) = m.span(a, b) else { return zone };
    let has = s.doc.source(c.source).is_some_and(|x| x.info.as_ref().is_some_and(|i| i.has_audio)) && !c.mute;
    let wave: &[u8] = s.media.get(&c.source).map_or(&[], |md| md.wave.as_slice());
    if !has || wave.is_empty() {
        return zone;
    }
    let x0 = m.x(a);
    let per_pt = m.spp() * c.speed.max(0.01) * WAVE_RATE;
    let gain = c.volume.clamp(0.0, 2.0) as f32;
    let (bright, dim) = (PAL.accent_hi.alpha(0.8), PAL.text_3.alpha(0.3));
    let mut lane = el().key(format!("gr-snd-{tag}")).absolute(x, y).size(w, h);
    for k in 0..((w / STEP).ceil() as usize).min(600) {
        let bx = k as f32 * STEP;
        let f0 = c.start * WAVE_RATE + (x + bx - x0) as f64 * per_pt;
        let (i0, i1) = (f0.max(0.0) as usize, ((f0 + STEP as f64 * per_pt).max(0.0) as usize + 1).min(wave.len()));
        if i0 >= i1 {
            continue;
        }
        let peak = (wave[i0..i1].iter().copied().max().unwrap_or(0) as f32 / 255.0 * gain).min(1.0);
        let bh = (peak * h).max(1.0);
        let tm = m.t(x + bx + 1.0);
        let heard = !replaced && spans.iter().any(|(ha, hb)| tm >= *ha && tm < *hb);
        lane = lane.child(el().absolute(bx, (h - bh) / 2.0).w(2.0).h(bh).fill(if heard { bright } else { dim }));
    }
    zone.child(lane)
}

/// Headless scenes of the editor (`--scene grid-editor…`, `--scene grid-…`).
pub mod scenes {
    use super::*;
    use hasami_core::project::Soundtrack;

    fn base(s: &mut State) -> Vec<u64> {
        crate::scenes::multi(s);
        s.doc.merge = Merge::Grid;
        s.doc.grid = GridLayout::preset(Preset::Four);
        s.history.clear();
        open(s);
        s.grid_ed.tl.pv.progress = None;
        s.doc.clips.iter().map(|c| c.id).collect()
    }

    /// A 2 × 2 straight from the presets: every cell takes the next clip.
    pub fn plain(s: &mut State) {
        base(s);
    }

    /// A layout of the user's own: one large cell beside a column, one of its cells split,
    /// a gap and a light pad colour, a cell playing two clips, loops, one cell's sound.
    pub fn custom(s: &mut State) {
        let ids = base(s);
        let mut g = GridLayout::preset(Preset::Feature);
        g.split(2, Dir::Row);
        g.gap = 8;
        g.pad = 0xffffff;
        g.length = Length::Loop;
        g.audio = Audio::Cell(1);
        if ids.len() >= 4 {
            g.place(0, ids[3], false);
            g.place(1, ids[0], false);
            g.place(1, ids[1], true);
        }
        s.doc.grid = g;
        s.grid_ed.sel = 1;
        tlkit::fit(s, K);
    }

    /// A clip dragged over a cell's lower band: it will play after.
    pub fn dragging(s: &mut State) {
        let ids = base(s);
        let id = ids.last().copied().unwrap_or_default();
        let (cells, _) = s.doc.grid.layout(1.0, 1.0, 0.0);
        let r = cells[1];
        s.grid_ed.drag = Some(GDrag::Clip { id, at: [(r.x + r.w * 0.5) as f32, (r.y + r.h * 0.94) as f32], moved: true });
    }

    /// A divider half way through a drag.
    pub fn divider(s: &mut State) {
        base(s);
        let mut g = s.doc.grid.clone();
        let (_, divs) = g.layout(1.0, 1.0, 0.0);
        if let Some(d) = divs.iter().find(|d| d.dir == Dir::Column) {
            g.drag(&d.path, d.k, 0.18, 1.0);
            s.grid_ed.drag = Some(GDrag::Divider { path: d.path.clone(), k: d.k, span: d.span, base: s.doc.grid.clone() });
        }
        s.grid_ed.live = Some(g);
    }

    /// Cells of different lengths (one plays two clips) under a length mode.
    fn lengths(s: &mut State, len: Length) {
        let ids = base(s);
        let mut g = GridLayout::preset(Preset::Four);
        g.length = len;
        if ids.len() >= 6 {
            g.place(0, ids[1], false);
            g.place(0, ids[4], true);
            g.place(1, ids[2], false);
            g.place(2, ids[5], false);
            g.place(3, ids[0], false);
        }
        s.doc.grid = g;
        s.grid_ed.sel = 0;
        tlkit::fit(s, K);
    }

    pub fn len_hold(s: &mut State) {
        lengths(s, Length::Longest);
    }

    pub fn len_shortest(s: &mut State) {
        lengths(s, Length::Shortest);
    }

    pub fn len_loop(s: &mut State) {
        lengths(s, Length::Loop);
    }

    /// A 3 × 3 with six clips: three cells are the pad colour all along; nine lanes.
    pub fn empty_cell(s: &mut State) {
        base(s);
        s.doc.grid = GridLayout::preset(Preset::Nine);
        s.doc.grid.pad = 0xff7043;
        s.grid_ed.sel = 4;
        tlkit::fit(s, K);
    }

    /// The preview being made: progress, stills at the playhead, Space pressed.
    pub fn preparing(s: &mut State) {
        lengths(s, Length::Longest);
        s.grid_ed.tl.pv.progress = Some(0.42);
        s.grid_ed.tl.pv.play_when_ready = true;
        s.grid_ed.tl.pv.live.show(6.5);
    }

    /// The preview waiting for a subtitle track to be copied out of its video.
    pub fn reading(s: &mut State) {
        preparing(s);
        s.grid_ed.tl.pv.progress = Some(0.0);
        s.grid_ed.tl.pv.reading = true;
    }

    /// The real preview, rendered with the export's graph and shown paused in a silent
    /// player: the cells play in the canvas, the tags over them.
    pub fn playing(s: &mut State) {
        lengths(s, Length::Loop);
        s.doc.grid.gap = 4;
        s.doc.grid.audio = Audio::Mix;
        s.doc.grid.pan = true;
        if let Err(e) = proxy::load_headless(s, K, 4.0) {
            eprintln!("hasami: grid preview: {e}");
        }
    }

    /// A song shorter than the grid: it stops, silence after it.
    pub fn song_short(s: &mut State) {
        lengths(s, Length::Longest);
        let st = Soundtrack { delay: 0.5, fade_out: 1.0, ..Soundtrack::new("/music/Short loop.flac".into()) };
        tlkit::fake_song(s, K, 4.0, st);
    }

    /// A song longer than the grid, started inside the file, mixed at 80 %.
    pub fn song_long(s: &mut State) {
        lengths(s, Length::Longest);
        let st = Soundtrack { mode: DubMode::Mix, offset: 3.0, volume: 0.8, fade_out: 2.0, ..Soundtrack::new("/music/Long song.mp3".into()) };
        tlkit::fake_song(s, K, 16.0, st);
    }

    /// "Loudest cell", measured: the sound moves between cells over time.
    pub fn loudest(s: &mut State) {
        lengths(s, Length::Longest);
        s.doc.grid.audio = Audio::Loudest;
        s.grid_ed.tl.pv.switches = vec![(0.0, 1), (2.5, 0), (5.0, 3), (7.5, 0)];
    }

    /// Mix, placed by cell: each cell's place left to right under its name.
    pub fn panned(s: &mut State) {
        lengths(s, Length::Longest);
        s.doc.grid.pan = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::Live2;
    use crate::state::Sheet;
    use rune::Mods;
    use std::sync::Arc;

    /// A project of one source with four clips, the editor open on a 2 × 1.
    fn state() -> (State, Vec<u64>) {
        let mut s = State::new(rune::NativeSurface::new(), Arc::new(Live2::new()));
        let src = s.doc.add_source("/videos/a.mp4".into());
        s.doc.source_mut(src).unwrap().info = Some(hasami_core::probe::MediaInfo { duration: 60.0, width: 640, height: 360, fps: 30.0, has_video: true, has_audio: true, ..Default::default() });
        let ids: Vec<u64> = (0..4).filter_map(|i| s.doc.add_clip(src, i as f64 * 10.0, i as f64 * 10.0 + 3.0)).collect();
        open(&mut s);
        (s, ids)
    }

    fn key(s: &mut State, k: Key, shift: bool, cmd: bool) -> bool {
        on_key(s, &KeyEvent { key: k, mods: Mods { shift, cmd, ..Default::default() } })
    }

    fn text(s: &mut State, t: &str) {
        key(s, Key::Text(t.into()), false, false);
    }

    #[test]
    fn opening_makes_the_export_a_grid_and_done_goes_back() {
        let (mut s, _) = state();
        assert_eq!((s.grid_ed.open, s.doc.merge, s.sheet), (Some(Back::Export), Merge::Grid, Sheet::None));
        // The whole grid fits the view; the preview is being made (headless: never ready).
        assert!(s.grid_ed.tl.view.1 >= lay(&s).total);
        assert!(s.grid_ed.tl.pv.want.is_some() && !s.grid_ed.tl.pv.ready());
        key(&mut s, Key::Escape, false, false);
        assert_eq!(s.grid_ed.open, None);
        assert!(s.grid_ed.tl.pv.want.is_none());
        assert_eq!(s.sheet, Sheet::Export);
    }

    #[test]
    fn keys_split_pick_place_swap_and_remove() {
        let (mut s, ids) = state();
        // V splits the selected cell side by side: three cells in the row, the new one picked.
        text(&mut s, "v");
        assert_eq!((s.doc.grid.cell_count(), s.grid_ed.sel), (3, 1));
        // H stacks: four.
        text(&mut s, "h");
        assert_eq!((s.doc.grid.cell_count(), s.grid_ed.sel), (4, 2));
        // 4 puts clip 4 in the cell; Shift+1 plays clip 1 after it.
        text(&mut s, "4");
        key(&mut s, Key::Text("!".into()), true, false);
        assert_eq!(s.doc.grid.root.cells()[2].clips, vec![ids[3], ids[0]]);
        // Up goes to the cell above-ish (cell 1 holds the column), Left to cell 0.
        key(&mut s, Key::Up, false, false);
        assert_eq!(s.grid_ed.sel, 1);
        key(&mut s, Key::Left, false, false);
        assert_eq!(s.grid_ed.sel, 0);
        // Ctrl+Right swaps cell 0 with the cell straight to its right (the last one, past
        // the column) and follows it; what cell 0 showed moves there.
        let before = s.doc.grid.assign(&order(&s));
        key(&mut s, Key::Right, false, true);
        assert_eq!(s.grid_ed.sel, 3);
        assert_eq!(s.doc.grid.assign(&order(&s))[3], before[0]);
        // Shift+Right makes it wider.
        let w = |s: &State| s.doc.grid.layout(1.0, 1.0, 0.0).0[s.grid_ed.sel].w;
        let w0 = w(&s);
        key(&mut s, Key::Right, true, false);
        assert!(w(&s) > w0);
        // 0 empties, Delete removes; undo brings the cell back.
        text(&mut s, "0");
        assert!(s.doc.grid.root.cells()[s.grid_ed.sel].clips.is_empty());
        key(&mut s, Key::Delete, false, false);
        assert_eq!(s.doc.grid.cell_count(), 3);
        key(&mut s, Key::Command('z'), false, true);
        assert_eq!(s.doc.grid.cell_count(), 4);
        key(&mut s, Key::Command('z'), true, true);
        assert_eq!(s.doc.grid.cell_count(), 3);
        key(&mut s, Key::Command('z'), false, true);
        // + zooms the timeline in (H splits stacked).
        let w0 = s.grid_ed.tl.view.1 - s.grid_ed.tl.view.0;
        text(&mut s, "+");
        assert!(s.grid_ed.tl.view.1 - s.grid_ed.tl.view.0 < w0);
        text(&mut s, "\\");
        // Enter goes back to Export.
        key(&mut s, Key::Enter, false, false);
        assert_eq!(s.sheet, Sheet::Export);
    }

    #[test]
    fn drops_land_in_cells_or_after_them() {
        let (mut s, ids) = state();
        let (cells, _) = s.doc.grid.layout(200.0, 100.0, 0.0);
        assert_eq!(cell_at(&cells, to_pt([0.75, 0.2], 200.0, 100.0)), Some(1));
        assert!(in_band(&cells[1], [150.0, 95.0]));
        assert!(!in_band(&cells[1], [150.0, 20.0]));
        // Appending to an auto cell keeps the clip it showed.
        place(&mut s, 1, ids[3], true);
        assert_eq!(s.doc.grid.root.cells()[1].clips, vec![ids[1], ids[3]]);
        // A swap of auto cells moves their pictures.
        swap_cells(&mut s, 0, 1);
        assert_eq!(s.doc.grid.assign(&order(&s))[0], vec![ids[1], ids[3]]);
        assert_eq!(s.doc.grid.assign(&order(&s))[1], vec![ids[0]]);
    }

    #[test]
    fn the_clock_follows_the_length_mode_and_the_preview_follows_the_grid() {
        let (mut s, ids) = state();
        // Cell 0 plays two clips (6 s), cell 1 one (3 s): hold, shortest, loop.
        place(&mut s, 0, ids[0], false);
        place(&mut s, 0, ids[2], true);
        place(&mut s, 1, ids[1], false);
        let l = lay(&s);
        assert_eq!(l.total, 6.0);
        assert_eq!(l.lanes[1].tail, Tail::Hold { at: 3.0 });
        let p = proxy::job(&s, K).unwrap();
        assert!((p.secs - l.total).abs() < 1e-9);
        let k0 = p.key(|_| String::new());
        s.edit(|d| d.grid.length = Length::Shortest);
        assert_eq!(lay(&s).total, 3.0);
        assert_eq!(lay(&s).lanes[0].tail, Tail::Cut { at: 3.0, to: 6.0 });
        assert_ne!(proxy::job(&s, K).unwrap().key(|_| String::new()), k0);
        s.edit(|d| d.grid.length = Length::Loop);
        assert_eq!(lay(&s).lanes[1].tail, Tail::Loop(vec![(3.0, 6.0)]));
        // Undo gives the first proxy back (a cached file would play at once).
        s.undo();
        s.undo();
        assert_eq!(proxy::job(&s, K).unwrap().key(|_| String::new()), k0);
        // Every cell's sound is known: Mix hears both.
        assert!(lay(&s).sound.iter().all(|c| c.heard));
    }

    #[test]
    fn edge_trims_on_a_lane_write_back_as_one_undo_step() {
        let (mut s, ids) = state();
        s.gesture_begin();
        tlkit::trim_live(&mut s, ids[1], false, 10.0, 13.0, -1.0);
        s.gesture_end();
        assert_eq!(s.doc.clip(ids[1]).unwrap().end, 12.0);
        // The cell's lane is shorter; the grid (held to the longest) is not.
        let l = lay(&s);
        assert_eq!(l.lanes[1].len, 2.0);
        assert_eq!(l.total, 3.0);
        pick_clip(&mut s, ids[1]);
        assert_eq!(s.grid_ed.sel, 1);
        s.undo();
        assert_eq!(s.doc.clip(ids[1]).unwrap().end, 13.0);
    }

    #[test]
    fn the_song_slides_on_the_grid_clock() {
        let (mut s, _) = state();
        s.doc.soundtrack = Some(hasami_core::project::Soundtrack::new("/music/a.mp3".into()));
        s.grid_ed.tl.song = Some(tlkit::Song { path: "/music/a.mp3".into(), len: Some(20.0), wave: Arc::new(vec![]) });
        tlkit::song_live(&mut s, K, 2.0);
        assert_eq!(s.doc.soundtrack.as_ref().unwrap().delay, 2.0);
        // Never after the grid's end (3 s).
        tlkit::song_live(&mut s, K, 100.0);
        assert!(s.doc.soundtrack.as_ref().unwrap().delay < 3.0);
        // The window shows the whole song.
        tlkit::fit(&mut s, K);
        assert!(s.grid_ed.tl.view.1 >= 20.0);
    }
}
