//! Grids: clips side by side in one picture, playing together.
//!
//! The layout is a tree. A node with children lays them out along its direction (a row puts
//! them side by side, a column one above the other), each taking a share of the length by its
//! weight; a node without children is a cell. A cell holds clips that play one after another
//! (a sequence group); a cell with none takes the next clip of the export that no cell names.
//!
//! The app edits a [`GridLayout`] in the project. An export gets a [`GridSpec`]: the same
//! layout with each cell's clips as indices into the export's clips.

use serde::{Deserialize, Deserializer, Serialize};

/// Which way a node lays out its children.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dir {
    /// Side by side, left to right.
    #[default]
    Row,
    /// One above the other, top to bottom.
    Column,
}

impl Dir {
    pub fn other(self) -> Dir {
        match self {
            Dir::Row => Dir::Column,
            Dir::Column => Dir::Row,
        }
    }
}

/// A node of the layout: a split (with children) or a cell (without).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Node {
    /// Its share of the parent's length, against its siblings' weights.
    pub weight: f64,
    pub dir: Dir,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Node>,
    /// A cell's clips (project clip ids), played in order. Empty: the next clip no cell names.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub clips: Vec<u64>,
}

impl Default for Node {
    fn default() -> Self {
        Node::cell()
    }
}

/// The smallest weight a node keeps against its siblings' total (so it never vanishes).
pub const MIN_SHARE: f64 = 0.08;

impl Node {
    pub fn cell() -> Node {
        Node { weight: 1.0, dir: Dir::Row, children: vec![], clips: vec![] }
    }

    pub fn split(dir: Dir, children: Vec<Node>) -> Node {
        Node { weight: 1.0, dir, children, clips: vec![] }
    }

    pub fn is_cell(&self) -> bool {
        self.children.is_empty()
    }

    fn w(&self) -> f64 {
        if self.weight.is_finite() && self.weight > 0.0 { self.weight } else { 1.0 }
    }

    /// The cells, depth first (the order cells are numbered in).
    pub fn cells(&self) -> Vec<&Node> {
        let mut v = vec![];
        self.walk(&mut |n| v.push(n));
        v
    }

    fn walk<'a>(&'a self, f: &mut impl FnMut(&'a Node)) {
        if self.is_cell() {
            f(self);
        }
        for c in &self.children {
            c.walk(f);
        }
    }

    fn cells_mut(&mut self) -> Vec<&mut Node> {
        fn go<'a>(n: &'a mut Node, v: &mut Vec<&'a mut Node>) {
            if n.children.is_empty() {
                v.push(n);
            } else {
                for c in &mut n.children {
                    go(c, v);
                }
            }
        }
        let mut v = vec![];
        go(self, &mut v);
        v
    }

    /// The path (child indices from the root) of cell `cell`.
    pub fn path_of(&self, cell: usize) -> Option<Vec<usize>> {
        fn go(n: &Node, want: usize, seen: &mut usize, path: &mut Vec<usize>) -> bool {
            if n.is_cell() {
                if *seen == want {
                    return true;
                }
                *seen += 1;
                return false;
            }
            for (i, c) in n.children.iter().enumerate() {
                path.push(i);
                if go(c, want, seen, path) {
                    return true;
                }
                path.pop();
            }
            false
        }
        let mut path = vec![];
        go(self, cell, &mut 0, &mut path).then_some(path)
    }

    pub fn at(&self, path: &[usize]) -> Option<&Node> {
        match path.split_first() {
            None => Some(self),
            Some((i, rest)) => self.children.get(*i)?.at(rest),
        }
    }

    pub fn at_mut(&mut self, path: &[usize]) -> Option<&mut Node> {
        match path.split_first() {
            None => Some(self),
            Some((i, rest)) => self.children.get_mut(*i)?.at_mut(rest),
        }
    }

    /// Folds splits with one child into it and splits inside a split of the same direction
    /// into their parent (their weights scaled into the parent's), so the tree stays as small
    /// as the picture it draws.
    fn tidy(&mut self) {
        for c in &mut self.children {
            c.tidy();
        }
        if self.children.len() == 1 {
            let w = self.weight;
            *self = self.children.remove(0);
            self.weight = w;
            return;
        }
        if self.children.iter().any(|c| !c.is_cell() && c.dir == self.dir) {
            let mut out = vec![];
            for c in std::mem::take(&mut self.children) {
                if !c.is_cell() && c.dir == self.dir {
                    let cw = c.w();
                    let total: f64 = c.children.iter().map(Node::w).sum();
                    for mut g in c.children {
                        g.weight = g.w() / total * cw;
                        out.push(g);
                    }
                } else {
                    out.push(c);
                }
            }
            self.children = out;
        }
        if !self.is_cell() {
            self.clips.clear();
        }
    }

    /// The size this node would like at its cells' own sizes (`cell_size` per cell index): a
    /// row as tall as its tallest child and wide enough for each child's share to keep that
    /// child's shape; a column likewise.
    fn natural(&self, next: &mut usize, cell_size: &dyn Fn(usize) -> (f64, f64)) -> (f64, f64) {
        if self.is_cell() {
            let s = cell_size(*next);
            *next += 1;
            return (s.0.max(1.0), s.1.max(1.0));
        }
        let sizes: Vec<(f64, f64)> = self.children.iter().map(|c| c.natural(next, cell_size)).collect();
        let total: f64 = self.children.iter().map(Node::w).sum();
        let shares = self.children.iter().map(|c| c.w() / total);
        match self.dir {
            Dir::Row => {
                let h = sizes.iter().map(|s| s.1).fold(0.0, f64::max);
                let w = sizes.iter().zip(shares).map(|(s, q)| s.0 * h / s.1 / q).fold(0.0, f64::max);
                (w, h)
            }
            Dir::Column => {
                let w = sizes.iter().map(|s| s.0).fold(0.0, f64::max);
                let h = sizes.iter().zip(shares).map(|(s, q)| s.1 * w / s.0 / q).fold(0.0, f64::max);
                (w, h)
            }
        }
    }
}

/// The quick starting layouts (and the grids of projects from before the editor).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Preset {
    /// Two side by side.
    #[default]
    #[serde(rename = "2x1")]
    SideBySide,
    /// One above the other.
    #[serde(rename = "1x2")]
    Stacked,
    #[serde(rename = "2x2")]
    Four,
    #[serde(rename = "3x1")]
    Three,
    /// One large on the left, two stacked on the right.
    #[serde(rename = "1+2")]
    Feature,
    #[serde(rename = "3x3")]
    Nine,
}

impl Preset {
    pub const ALL: [Preset; 6] = [Preset::SideBySide, Preset::Stacked, Preset::Four, Preset::Three, Preset::Feature, Preset::Nine];

    pub fn label(self) -> &'static str {
        match self {
            Preset::SideBySide => "2 × 1",
            Preset::Stacked => "1 × 2",
            Preset::Four => "2 × 2",
            Preset::Three => "3 × 1",
            Preset::Feature => "1 + 2",
            Preset::Nine => "3 × 3",
        }
    }

    pub fn root(self) -> Node {
        let row = |n: usize| Node::split(Dir::Row, vec![Node::cell(); n]);
        let col = |n: usize| Node::split(Dir::Column, vec![Node::cell(); n]);
        match self {
            Preset::SideBySide => row(2),
            Preset::Stacked => col(2),
            Preset::Four => Node::split(Dir::Column, vec![row(2), row(2)]),
            Preset::Three => row(3),
            Preset::Feature => Node::split(Dir::Row, vec![Node { weight: 2.0, ..Node::cell() }, col(2)]),
            Preset::Nine => Node::split(Dir::Column, vec![row(3), row(3), row(3)]),
        }
    }
}

/// How a clip fills its cell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fit {
    /// The whole picture, with bars of the pad colour.
    #[default]
    Fit,
    /// The cell full, the picture's edges cut.
    Fill,
}

/// How long the grid plays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Length {
    /// As long as the longest cell; the others hold their last frame.
    #[default]
    Longest,
    /// Ends with the shortest cell.
    Shortest,
    /// As long as the longest cell; the others start over.
    Loop,
}

impl Length {
    pub const ALL: [Length; 3] = [Length::Longest, Length::Shortest, Length::Loop];

    pub fn label(self) -> &'static str {
        match self {
            Length::Longest => "Hold last frame",
            Length::Shortest => "End on shortest",
            Length::Loop => "Loop shorter",
        }
    }
}

/// Whose sound the grid plays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Audio {
    /// Every cell, mixed at its own volume.
    #[default]
    Mix,
    /// Every cell brought to the same loudness, then mixed.
    Normalise,
    /// One cell only (by its number).
    Cell(usize),
    /// The cell with the most area.
    Largest,
    /// The loudest cell at each moment (measured before the encode; it changes when another
    /// cell has been clearly louder for a while).
    Loudest,
}

impl Audio {
    pub fn label(self) -> &'static str {
        match self {
            Audio::Mix => "Mix all",
            Audio::Normalise => "Normalise all",
            Audio::Cell(_) => "Selected cell",
            Audio::Largest => "Largest cell",
            Audio::Loudest => "Loudest cell",
        }
    }
}

/// The picture's shape.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Aspect {
    /// From the clips: each cell at its first clip's shape.
    #[default]
    Auto,
    Wide,
    Square,
    Tall,
}

impl Aspect {
    pub const ALL: [Aspect; 4] = [Aspect::Auto, Aspect::Wide, Aspect::Square, Aspect::Tall];

    pub fn label(self) -> &'static str {
        match self {
            Aspect::Auto => "Auto",
            Aspect::Wide => "16:9",
            Aspect::Square => "1:1",
            Aspect::Tall => "9:16",
        }
    }

    fn ratio(self) -> Option<f64> {
        match self {
            Aspect::Auto => None,
            Aspect::Wide => Some(16.0 / 9.0),
            Aspect::Square => Some(1.0),
            Aspect::Tall => Some(9.0 / 16.0),
        }
    }
}

/// The largest gap, in output pixels.
pub const MAX_GAP: u32 = 64;

/// A grid as the project keeps it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GridLayout {
    pub root: Node,
    /// Pixels between cells in the output (even).
    pub gap: u32,
    /// The colour of gaps and bars, 0xRRGGBB.
    pub pad: u32,
    pub fit: Fit,
    pub length: Length,
    pub audio: Audio,
    pub aspect: Aspect,
    /// Each cell's sound placed left to right by where the cell is (stereo outputs).
    pub pan: bool,
}

impl Default for GridLayout {
    fn default() -> Self {
        GridLayout::preset(Preset::default())
    }
}

/// The pad colours the editor offers (0xRRGGBB, name).
pub const PADS: [(u32, &str); 5] = [(0x000000, "Black"), (0x1c1c1e, "Graphite"), (0x808080, "Grey"), (0xffffff, "White"), (0xff7043, "Shrimp")];

/// A rectangle in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Px {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// A rectangle in any unit (the editor's points).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// The line between two children of a split, which the editor drags to resize them.
#[derive(Clone, Debug, PartialEq)]
pub struct Divider {
    /// The split's path.
    pub path: Vec<usize>,
    /// Between child `k` and `k + 1`.
    pub k: usize,
    /// The split's direction: a row's dividers are vertical lines.
    pub dir: Dir,
    /// Where it is drawn (the gap between the two children, at least a hairline).
    pub rect: Rect,
    /// The split's length along its direction (for turning a drag into weights).
    pub span: f64,
}

fn even_floor(x: f64) -> u32 {
    ((x.max(0.0) / 2.0).floor() as u32 * 2).max(2)
}

/// `total` split into `weights.len()` even lengths with `gap` between them; the last takes
/// what rounding left. Each weight keeps at least [`MIN_SHARE`] of the total weight.
fn split_px(total: u32, gap: u32, weights: &[f64]) -> Vec<u32> {
    let n = weights.len() as u32;
    let gap = if total > gap * (n - 1) + 2 * n { gap } else { 0 };
    let avail = total - gap * (n - 1);
    let sum: f64 = weights.iter().sum();
    let mut out: Vec<u32> = weights.iter().map(|w| even_floor(avail as f64 * w / sum)).collect();
    let used: u32 = out[..out.len() - 1].iter().sum();
    let last = out.len() - 1;
    out[last] = avail.saturating_sub(used).max(2);
    out
}

impl GridLayout {
    pub fn preset(p: Preset) -> GridLayout {
        GridLayout { root: p.root(), gap: 0, pad: 0x000000, fit: Fit::Fit, length: Length::Longest, audio: Audio::Mix, aspect: Aspect::Auto, pan: false }
    }

    /// The preset this layout's tree is (clips and options aside), if any.
    pub fn preset_of(&self) -> Option<Preset> {
        let mut bare = self.root.clone();
        clear_clips(&mut bare);
        Preset::ALL.into_iter().find(|p| p.root() == bare)
    }

    /// The layout's shape changed to a preset's; cells keep their clips in order.
    pub fn apply_preset(&mut self, p: Preset) {
        let clips: Vec<Vec<u64>> = self.root.cells().iter().map(|c| c.clips.clone()).collect();
        self.root = p.root();
        for (cell, cl) in self.root.cells_mut().into_iter().zip(clips) {
            cell.clips = cl;
        }
        self.clamp_audio();
    }

    pub fn cell_count(&self) -> usize {
        self.root.cells().len()
    }

    /// "2 × 2", or "5 cells" for a layout of the user's own.
    pub fn label(&self) -> String {
        match self.preset_of() {
            Some(p) => p.label().to_string(),
            None => format!("{} cells", self.cell_count()),
        }
    }

    pub fn pad_hex(&self) -> String {
        format!("0x{:06x}", self.pad & 0xffffff)
    }

    fn clamp_audio(&mut self) {
        let n = self.cell_count();
        if let Audio::Cell(i) = self.audio
            && i >= n
        {
            self.audio = Audio::Cell(n - 1);
        }
    }

    /// Splits cell `cell` in two along `dir` (a row: a new cell to its right; a column: below).
    /// The new cell is empty. Returns the new cell's index.
    pub fn split(&mut self, cell: usize, dir: Dir) -> Option<usize> {
        let path = self.root.path_of(cell)?;
        let parent_dir = path.split_last().and_then(|(_, p)| self.root.at(p)).map(|p| p.dir);
        if let (Some((&i, ppath)), Some(d)) = (path.split_last(), parent_dir)
            && d == dir
        {
            let parent = self.root.at_mut(ppath)?;
            let half = parent.children[i].w() / 2.0;
            parent.children[i].weight = half;
            parent.children.insert(i + 1, Node { weight: half, ..Node::cell() });
        } else {
            let node = self.root.at_mut(&path)?;
            let mut old = std::mem::take(node);
            let w = old.w();
            old.weight = 1.0;
            *node = Node { weight: w, dir, children: vec![old, Node::cell()], clips: vec![] };
        }
        self.root.tidy();
        // The cell heard alone keeps its place in the numbering.
        if let Audio::Cell(a) = self.audio
            && a > cell
        {
            self.audio = Audio::Cell(a + 1);
        }
        Some(cell + 1)
    }

    /// Removes cell `cell` (its siblings take its room). The last cell stays.
    pub fn remove(&mut self, cell: usize) -> bool {
        if self.cell_count() <= 1 {
            return false;
        }
        let Some(path) = self.root.path_of(cell) else { return false };
        let Some((&i, ppath)) = path.split_last() else { return false };
        let Some(parent) = self.root.at_mut(ppath) else { return false };
        parent.children.remove(i);
        self.root.tidy();
        if let Audio::Cell(a) = self.audio {
            self.audio = Audio::Cell(if a > cell { a - 1 } else { a });
        }
        self.clamp_audio();
        true
    }

    /// Swaps the clips of two cells.
    pub fn swap(&mut self, a: usize, b: usize) {
        if a == b {
            return;
        }
        let mut cells = self.root.cells_mut();
        if a >= cells.len() || b >= cells.len() {
            return;
        }
        let ca = std::mem::take(&mut cells[a].clips);
        let cb = std::mem::replace(&mut cells[b].clips, ca);
        cells[a].clips = cb;
    }

    /// Puts `clip` in cell `cell`: alone, or after its clips (`append`, a sequence). The clip
    /// leaves any other cell.
    pub fn place(&mut self, cell: usize, clip: u64, append: bool) {
        for (i, c) in self.root.cells_mut().into_iter().enumerate() {
            if i != cell {
                c.clips.retain(|x| *x != clip);
            }
        }
        if let Some(c) = self.root.cells_mut().into_iter().nth(cell) {
            if append {
                if !c.clips.contains(&clip) {
                    c.clips.push(clip);
                }
            } else {
                c.clips = vec![clip];
            }
        }
    }

    /// Empties cell `cell` (it takes the next free clip again).
    pub fn clear(&mut self, cell: usize) {
        if let Some(c) = self.root.cells_mut().into_iter().nth(cell) {
            c.clips.clear();
        }
    }

    /// Drops clips that are gone from the project.
    pub fn retain_clips(&mut self, exists: impl Fn(u64) -> bool) {
        for c in self.root.cells_mut() {
            c.clips.retain(|x| exists(*x));
        }
    }

    /// Moves divider `d` by `delta` (in the units of the rect it was laid out in).
    pub fn drag(&mut self, path: &[usize], k: usize, delta: f64, span: f64) {
        let Some(n) = self.root.at_mut(path) else { return };
        if k + 1 >= n.children.len() || span <= 0.0 {
            return;
        }
        let total: f64 = n.children.iter().map(Node::w).sum();
        let (a, b) = (n.children[k].w(), n.children[k + 1].w());
        let min = MIN_SHARE * total;
        let d = (delta / span * total).clamp(min - a, b - min);
        n.children[k].weight = a + d;
        n.children[k + 1].weight = b - d;
    }

    /// Resizes cell `cell` by `step` of its parent's weight along `dir` (the keyboard's way of
    /// dragging a divider): it grows into its next sibling, or its previous one when last.
    pub fn nudge(&mut self, cell: usize, dir: Dir, step: f64) {
        let Some(mut path) = self.root.path_of(cell) else { return };
        // The nearest split of that direction above the cell.
        while let Some(i) = path.pop() {
            let Some(p) = self.root.at(&path) else { return };
            if p.dir != dir {
                continue;
            }
            let n = p.children.len();
            let (k, sign) = if i + 1 < n { (i, 1.0) } else { (i - 1, -1.0) };
            self.drag(&path, k, step * sign, 1.0);
            return;
        }
    }

    /// The picture's size before the target scales it, from each cell's size (`cell_size`:
    /// width and height of cell `i` at its natural size).
    pub fn natural_size(&self, cell_size: &dyn Fn(usize) -> (f64, f64)) -> (f64, f64) {
        let (w, h) = self.root.natural(&mut 0, cell_size);
        match self.aspect.ratio() {
            None => (w, h),
            Some(r) => {
                let area = w * h;
                ((area * r).sqrt(), (area / r).sqrt())
            }
        }
    }

    /// Each cell's rectangle in a `w`×`h` picture (even sizes; `w`, `h` even), in cell order.
    pub fn cells_px(&self, w: u32, h: u32) -> Vec<Px> {
        let gap = self.gap.min(MAX_GAP) / 2 * 2;
        let mut out = vec![];
        fn go(n: &Node, r: Px, gap: u32, out: &mut Vec<Px>) {
            if n.is_cell() {
                out.push(r);
                return;
            }
            let weights: Vec<f64> = n.children.iter().map(Node::w).collect();
            let along = if n.dir == Dir::Row { r.w } else { r.h };
            let lens = split_px(along, gap, &weights);
            let g = if along > gap * (lens.len() as u32 - 1) + 2 * lens.len() as u32 { gap } else { 0 };
            let mut at = 0;
            for (c, len) in n.children.iter().zip(lens) {
                let cr = match n.dir {
                    Dir::Row => Px { x: r.x + at, y: r.y, w: len, h: r.h },
                    Dir::Column => Px { x: r.x, y: r.y + at, w: r.w, h: len },
                };
                go(c, cr, gap, out);
                at += len + g;
            }
        }
        go(&self.root, Px { x: 0, y: 0, w: w.max(2) / 2 * 2, h: h.max(2) / 2 * 2 }, gap, &mut out);
        out
    }

    /// The cells and dividers in a `w`×`h` rectangle at `scale` points per output pixel of
    /// gap (the editor's drawing).
    pub fn layout(&self, w: f64, h: f64, gap: f64) -> (Vec<Rect>, Vec<Divider>) {
        let mut cells = vec![];
        let mut divs = vec![];
        fn go(n: &Node, r: Rect, gap: f64, path: &mut Vec<usize>, cells: &mut Vec<Rect>, divs: &mut Vec<Divider>) {
            if n.is_cell() {
                cells.push(r);
                return;
            }
            let total: f64 = n.children.iter().map(Node::w).sum();
            let count = n.children.len() as f64;
            let along = if n.dir == Dir::Row { r.w } else { r.h };
            let avail = (along - gap * (count - 1.0)).max(0.0);
            let mut at = 0.0;
            for (i, c) in n.children.iter().enumerate() {
                let len = avail * c.w() / total;
                let cr = match n.dir {
                    Dir::Row => Rect { x: r.x + at, y: r.y, w: len, h: r.h },
                    Dir::Column => Rect { x: r.x, y: r.y + at, w: r.w, h: len },
                };
                path.push(i);
                go(c, cr, gap, path, cells, divs);
                path.pop();
                at += len;
                if i + 1 < n.children.len() {
                    let rect = match n.dir {
                        Dir::Row => Rect { x: r.x + at, y: r.y, w: gap, h: r.h },
                        Dir::Column => Rect { x: r.x, y: r.y + at, w: r.w, h: gap },
                    };
                    divs.push(Divider { path: path.clone(), k: i, dir: n.dir, rect, span: avail });
                }
                at += gap;
            }
        }
        go(&self.root, Rect { x: 0.0, y: 0.0, w, h }, gap, &mut vec![], &mut cells, &mut divs);
        (cells, divs)
    }

    /// Each cell's clips for an export of `order` (project clip ids in export order): the
    /// cell's own, else the next clip in `order` that no cell names. Ids not in `order` are
    /// left out.
    pub fn assign(&self, order: &[u64]) -> Vec<Vec<u64>> {
        let cells = self.root.cells();
        let named: Vec<u64> = cells.iter().flat_map(|c| c.clips.iter().copied()).filter(|id| order.contains(id)).collect();
        let mut free = order.iter().copied().filter(|id| !named.contains(id));
        cells
            .iter()
            .map(|c| {
                let own: Vec<u64> = c.clips.iter().copied().filter(|id| order.contains(id)).collect();
                if own.is_empty() { free.next().into_iter().collect() } else { own }
            })
            .collect()
    }

    /// The export of this grid over `order`: the clips it uses (each once, in first use) and
    /// the spec whose cells index them.
    pub fn spec(&self, order: &[u64]) -> (Vec<u64>, GridSpec) {
        let per = self.assign(order);
        let mut used: Vec<u64> = vec![];
        let cells = per
            .iter()
            .map(|ids| {
                ids.iter()
                    .map(|id| match used.iter().position(|u| u == id) {
                        Some(i) => i,
                        None => {
                            used.push(*id);
                            used.len() - 1
                        }
                    })
                    .collect()
            })
            .collect();
        (used, GridSpec { layout: self.clone(), cells, follow: vec![] })
    }
}

/// What a cell shows past its own clips, against the grid's length (the editor's lanes).
#[derive(Clone, Debug, PartialEq)]
pub enum Tail {
    /// It ends with the grid.
    None,
    /// Its clips run on past the grid's end ("End on shortest"): `at` to `to` is not used.
    Cut { at: f64, to: f64 },
    /// It holds its last frame from `at` to the grid's end ("Hold last frame").
    Hold { at: f64 },
    /// It starts over ("Loop shorter"): each round after the first, `(start, end)`, the last
    /// one cut at the grid's end.
    Loop(Vec<(f64, f64)>),
    /// No clips: the pad colour all along.
    Empty,
}

/// One cell on the grid's clock: its clips one after another from 0, then its [`Tail`].
#[derive(Clone, Debug, PartialEq)]
pub struct Lane {
    /// Each clip's `(start, end)` in output seconds, in play order.
    pub pieces: Vec<(f64, f64)>,
    /// The cell's own seconds (its clips together).
    pub len: f64,
    pub tail: Tail,
}

impl Lane {
    /// What the cell shows at grid second `t`: which clip (index into its pieces) and how far
    /// into it. A held cell shows its last clip's end, a looping one starts over; `None` for
    /// an empty cell, before 0 or past the grid's end (`total`).
    pub fn at(&self, t: f64, total: f64) -> Option<(usize, f64)> {
        if self.pieces.is_empty() || self.len <= 0.0 || t < 0.0 || t > total + 1e-9 {
            return None;
        }
        let t = match self.tail {
            Tail::Loop(_) if t >= self.len => t % self.len,
            Tail::Hold { .. } if t >= self.len => self.len,
            _ => t,
        };
        let k = self.pieces.iter().position(|(_, b)| t < *b).unwrap_or(self.pieces.len() - 1);
        let (a, b) = self.pieces[k];
        Some((k, (t - a).clamp(0.0, b - a)))
    }
}

/// The grid's clock: its length under `length` (as `encode::grid_len`: the longest cell, or
/// the shortest one with clips) and each cell's lane. `cells[i]` holds the output seconds of
/// cell `i`'s clips in play order.
pub fn lanes(cells: &[Vec<f64>], length: Length) -> (f64, Vec<Lane>) {
    let lens: Vec<f64> = cells.iter().map(|c| c.iter().sum()).collect();
    let used: Vec<f64> = cells.iter().zip(&lens).filter(|(c, _)| !c.is_empty()).map(|(_, l)| *l).collect();
    let total = match length {
        _ if used.is_empty() => 0.0,
        Length::Shortest => used.iter().copied().fold(f64::INFINITY, f64::min),
        Length::Longest | Length::Loop => used.iter().copied().fold(0.0, f64::max),
    };
    let lanes = cells
        .iter()
        .zip(&lens)
        .map(|(c, &len)| {
            let mut at = 0.0;
            let pieces: Vec<(f64, f64)> = c
                .iter()
                .map(|d| {
                    let p = (at, at + d);
                    at += d;
                    p
                })
                .collect();
            let tail = if c.is_empty() || len <= 0.0 {
                Tail::Empty
            } else if len > total + 1e-3 {
                Tail::Cut { at: total, to: len }
            } else if len + 1e-3 < total {
                match length {
                    Length::Loop => {
                        let mut rounds = vec![];
                        let mut a = len;
                        while a + 1e-3 < total && rounds.len() < 1000 {
                            rounds.push((a, (a + len).min(total)));
                            a += len;
                        }
                        Tail::Loop(rounds)
                    }
                    _ => Tail::Hold { at: len },
                }
            } else {
                Tail::None
            };
            Lane { pieces, len, tail }
        })
        .collect();
    (total, lanes)
}

fn clear_clips(n: &mut Node) {
    n.clips.clear();
    for c in &mut n.children {
        clear_clips(c);
    }
}

/// A grid as an export gets it.
#[derive(Clone, Debug, PartialEq)]
pub struct GridSpec {
    pub layout: GridLayout,
    /// Per cell (in cell order): indices into the export's clips, played in order. Empty: the
    /// cell shows the pad colour.
    pub cells: Vec<Vec<usize>>,
    /// "Loudest cell" once measured (`encode::grid_follow`): from which second which cell is
    /// heard, in order. Empty: not measured (the largest cell is heard).
    pub follow: Vec<(f64, usize)>,
}

impl GridSpec {
    /// The old fixed grids: the first clips in order, one per cell.
    pub fn simple(p: Preset, clips: usize) -> GridSpec {
        let layout = GridLayout::preset(p);
        let n = layout.cell_count();
        GridSpec { layout, cells: (0..n).map(|i| if i < clips { vec![i] } else { vec![] }).collect(), follow: vec![] }
    }
}

/// A project's grid: the layout object, or one of the old preset names ("2x2").
pub fn legacy<'de, D: Deserializer<'de>>(d: D) -> Result<GridLayout, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum In {
        Preset(Preset),
        Layout(GridLayout),
    }
    Ok(match In::deserialize(d)? {
        In::Preset(p) => GridLayout::preset(p),
        In::Layout(l) => l,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lanes_show_each_cell_against_the_grid_length() {
        // Cell 0: 2 s + 3 s; cell 1: 2 s; cell 2: empty; cell 3: 7 s.
        let cells = vec![vec![2.0, 3.0], vec![2.0], vec![], vec![7.0]];
        let (total, l) = lanes(&cells, Length::Longest);
        assert_eq!(total, 7.0);
        assert_eq!(l[0].pieces, vec![(0.0, 2.0), (2.0, 5.0)]);
        assert_eq!((l[0].tail.clone(), l[1].tail.clone(), l[2].tail.clone(), l[3].tail.clone()), (Tail::Hold { at: 5.0 }, Tail::Hold { at: 2.0 }, Tail::Empty, Tail::None));
        // End on shortest: the shortest cell with clips; the rest is cut off.
        let (total, l) = lanes(&cells, Length::Shortest);
        assert_eq!(total, 2.0);
        assert_eq!(l[0].tail, Tail::Cut { at: 2.0, to: 5.0 });
        assert_eq!(l[1].tail, Tail::None);
        assert_eq!(l[3].tail, Tail::Cut { at: 2.0, to: 7.0 });
        // Loop: rounds until the end, the last one cut.
        let (total, l) = lanes(&cells, Length::Loop);
        assert_eq!(total, 7.0);
        assert_eq!(l[0].tail, Tail::Loop(vec![(5.0, 7.0)]));
        assert_eq!(l[1].tail, Tail::Loop(vec![(2.0, 4.0), (4.0, 6.0), (6.0, 7.0)]));
        // No clips anywhere: no length.
        assert_eq!(lanes(&[vec![], vec![]], Length::Longest).0, 0.0);
    }

    #[test]
    fn a_lane_says_what_its_cell_shows_at_a_time() {
        let cells = vec![vec![2.0, 3.0], vec![2.0], vec![]];
        let (total, l) = lanes(&cells, Length::Longest);
        assert_eq!(l[0].at(1.0, total), Some((0, 1.0)));
        assert_eq!(l[0].at(2.5, total), Some((1, 0.5)));
        // Held: the last clip's end.
        assert_eq!(l[1].at(4.0, total), Some((0, 2.0)));
        assert_eq!(l[2].at(1.0, total), None);
        assert_eq!(l[0].at(9.0, total), None);
        // Looping: from the start again.
        let (total, l) = lanes(&cells, Length::Loop);
        let (k, off) = l[1].at(4.5, total).unwrap();
        assert_eq!(k, 0);
        assert!((off - 0.5).abs() < 1e-9);
    }

    #[test]
    fn old_preset_names_load_as_layouts() {
        #[derive(Deserialize)]
        struct P {
            #[serde(deserialize_with = "legacy")]
            grid: GridLayout,
        }
        let p: P = serde_json::from_str(r#"{"grid":"2x2"}"#).unwrap();
        assert_eq!(p.grid.preset_of(), Some(Preset::Four));
        assert_eq!(p.grid.cell_count(), 4);
        let json = serde_json::to_string(&GridLayout::preset(Preset::Feature)).unwrap();
        let p: P = serde_json::from_str(&format!(r#"{{"grid":{json}}}"#)).unwrap();
        assert_eq!(p.grid.preset_of(), Some(Preset::Feature));
    }

    #[test]
    fn old_projects_keep_their_grid() {
        let p: crate::project::Project = serde_json::from_str(r#"{"merge":"grid","grid":"1x2"}"#).unwrap();
        assert_eq!(p.grid.preset_of(), Some(Preset::Stacked));
        // No grid at all: the default 2 × 1.
        let p: crate::project::Project = serde_json::from_str("{}").unwrap();
        assert_eq!(p.grid.preset_of(), Some(Preset::SideBySide));
        // A saved layout comes back as it was.
        let mut q = crate::project::Project::default();
        q.grid.split(1, Dir::Column);
        q.grid.gap = 6;
        q.grid.audio = Audio::Cell(2);
        let back: crate::project::Project = serde_json::from_str(&serde_json::to_string(&q).unwrap()).unwrap();
        assert_eq!(back.grid, q.grid);
    }

    #[test]
    fn splits_and_removes_keep_the_tree_small() {
        let mut g = GridLayout::preset(Preset::SideBySide);
        // A row split along a row: a third cell beside, not a nested row.
        assert_eq!(g.split(0, Dir::Row), Some(1));
        assert_eq!(g.root.children.len(), 3);
        assert!(g.root.children.iter().all(Node::is_cell));
        // Across: a column in the row.
        g.split(2, Dir::Column);
        assert_eq!(g.cell_count(), 4);
        assert_eq!(g.root.children[2].dir, Dir::Column);
        // Removing one of the column's two folds it back into a cell.
        assert!(g.remove(3));
        assert_eq!(g.root.children.len(), 3);
        assert!(g.root.children[2].is_cell());
        g.remove(0);
        g.remove(0);
        assert!(!g.remove(0));
        assert_eq!(g.cell_count(), 1);
        assert!(g.root.is_cell());
        // A lone cell splits into a split.
        g.split(0, Dir::Column);
        assert_eq!(g.root.dir, Dir::Column);
        assert_eq!(g.cell_count(), 2);
    }

    #[test]
    fn presets_round_trip_and_keep_clips() {
        let mut g = GridLayout::preset(Preset::Four);
        g.place(0, 7, false);
        g.place(3, 9, false);
        g.apply_preset(Preset::SideBySide);
        assert_eq!(g.preset_of(), Some(Preset::SideBySide));
        assert_eq!(g.root.cells()[0].clips, vec![7]);
        assert_eq!(g.label(), "2 × 1");
        g.split(1, Dir::Column);
        assert_eq!(g.label(), "3 cells");
    }

    #[test]
    fn cells_take_named_clips_then_the_free_ones() {
        let mut g = GridLayout::preset(Preset::Four);
        g.place(2, 30, false);
        g.place(1, 40, true);
        g.place(1, 10, true);
        // 10 moves out of nowhere, 30 is named by cell 2.
        assert_eq!(g.assign(&[10, 20, 30, 40, 50]), vec![vec![20], vec![40, 10], vec![30], vec![50]]);
        let (used, spec) = g.spec(&[10, 20, 30, 40, 50]);
        assert_eq!(used, vec![20, 40, 10, 30, 50]);
        assert_eq!(spec.cells, vec![vec![0], vec![1, 2], vec![3], vec![4]]);
        // Placing a clip takes it from the other cell.
        g.place(0, 30, false);
        assert!(g.root.cells()[2].clips.is_empty());
        g.swap(0, 1);
        assert_eq!(g.root.cells()[0].clips, vec![40, 10]);
        assert_eq!(g.root.cells()[1].clips, vec![30]);
    }

    #[test]
    fn pixels_tile_the_picture_with_gaps() {
        let mut g = GridLayout::preset(Preset::Feature);
        g.gap = 8;
        let px = g.cells_px(1280, 720);
        assert_eq!(px.len(), 3);
        // The big cell has two thirds of the width less the gap.
        assert_eq!(px[0], Px { x: 0, y: 0, w: 848, h: 720 });
        assert_eq!(px[1].x, 856);
        assert_eq!(px[1].x + px[1].w, 1280);
        assert_eq!(px[2].y, px[1].h + 8);
        assert_eq!(px[2].y + px[2].h, 720);
        for p in &px {
            assert!(p.w.is_multiple_of(2) && p.h.is_multiple_of(2) && p.x.is_multiple_of(2) && p.y.is_multiple_of(2));
        }
    }

    #[test]
    fn natural_size_keeps_each_cells_shape() {
        let g = GridLayout::preset(Preset::Four);
        assert_eq!(g.natural_size(&|_| (640.0, 360.0)), (1280.0, 720.0));
        let g = GridLayout::preset(Preset::Feature);
        let (w, h) = g.natural_size(&|_| (640.0, 360.0));
        // The column of two is 720 tall; the big cell keeps 16:9 at that height in 2/3.
        assert_eq!(h, 720.0);
        assert!((w - 1920.0).abs() < 0.01);
        let mut g = GridLayout::preset(Preset::SideBySide);
        g.aspect = Aspect::Square;
        let (w, h) = g.natural_size(&|_| (640.0, 360.0));
        assert!((w - h).abs() < 0.01);
    }

    #[test]
    fn dividers_move_weights_within_bounds() {
        let mut g = GridLayout::preset(Preset::SideBySide);
        let (cells, divs) = g.layout(200.0, 100.0, 0.0);
        assert_eq!(cells.len(), 2);
        assert_eq!(divs.len(), 1);
        assert_eq!(divs[0].rect.x, 100.0);
        g.drag(&divs[0].path, 0, 50.0, divs[0].span);
        let (cells, _) = g.layout(200.0, 100.0, 0.0);
        assert!((cells[0].w - 150.0).abs() < 0.01);
        g.drag(&[], 0, 1000.0, 200.0);
        let (cells, _) = g.layout(200.0, 100.0, 0.0);
        assert!(cells[1].w >= 200.0 * MIN_SHARE - 0.01);
        // The keyboard: cell 1 grows into cell 0 (it is last).
        let before = g.layout(200.0, 100.0, 0.0).0[1].w;
        g.nudge(1, Dir::Row, 0.1);
        assert!(g.layout(200.0, 100.0, 0.0).0[1].w > before);
        // No column above: nothing happens.
        g.nudge(1, Dir::Column, 0.1);
    }

    #[test]
    fn the_selected_cell_follows_removals() {
        let mut g = GridLayout::preset(Preset::Three);
        g.audio = Audio::Cell(1);
        g.split(0, Dir::Column);
        assert_eq!(g.audio, Audio::Cell(2));
        g.split(2, Dir::Row);
        assert_eq!(g.audio, Audio::Cell(2));
        g.remove(3);
        g.remove(1);
        assert_eq!(g.audio, Audio::Cell(1));
        g.audio = Audio::Cell(2);
        g.remove(0);
        assert_eq!(g.audio, Audio::Cell(1));
        g.remove(1);
        assert_eq!(g.audio, Audio::Cell(0));
    }
}
