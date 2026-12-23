//! The weather layer of the scope: a [`Mosaic`] cut to a window, binned to levels and published
//! as overlay records of the presentation frame (OA-WX-007 to OA-WX-016, OA-WX-018).
//! Pure.
//!
//! The picture is a set of rectangles, each of one level. The window's points are first taken in
//! blocks of [`BASE_FACTOR`] by [`BASE_FACTOR`] source points (ours: about 4.4 km, a scope's
//! precipitation cell), each block at the level of its highest point, so the level a controller
//! must see is never lost to the smoothing (JO 7110.65BB 2-6-4h: "the highest available level of
//! precipitation intensity within their area of jurisdiction is displayed"). A block with no
//! echo but with points the product has no value for is a no-coverage block when more than half
//! of its points are such: no coverage is not clear sky (OA-WX-018), and what the window shows
//! outside the grid has no coverage. That is judged at the first block size and carried up: a
//! larger block with no echo is no coverage when it holds one such block, so what can go unmarked
//! is the same at every block size: a strip [`BASE_FACTOR`] points wide, or a round place of 32
//! points, 6 across, and nothing that holds a square of 5 by 5 points. The blocks are
//! counted from the grid's corner and made with the decode ([`crate::blocks`]). The window
//! is held to the grid and [`EDGE_POINTS`] points about it, and the layer names the area it was made
//! over ([`Cut::extent`]): a display marks what lies past that as no coverage too. Blocks of
//! one level in a row are joined into a run, and identical runs in rows below are joined into the
//! rectangle, so a frame carries rectangles, not points; a run is never longer or taller than
//! its row's cap says: up to a block of [`RUN_FACTOR_MAX`] points the box of its projected
//! corners stays within [`DEPARTURE_NM`] nautical miles of its true edges, and a coarser block is
//! a run of its own (OA-WX-010). When a window needs more than the cell budget the block size
//! doubles until it fits, and from [`JOIN_FACTOR`] on the no-coverage blocks are joined past their
//! row's cap before it doubles again. No cell is ever left out: a window that does not fit at
//! [`MAX_FACTOR`] has no cut, and no picture then speaks for any part of it (OA-WX-011).
//!
//! A layer older than its limit carries no cells and says why (OA-WX-012).

use crate::blocks::Blk;
pub use crate::blocks::BASE_FACTOR;
use crate::error::WxError;
use crate::levels::{Mode, NO_COVERAGE_LEVEL};
use crate::mrms::{Grid, Mosaic};
use crate::notice;
use oa_display_interface as dif;
use oa_math::{cos, sin, tan};

/// The age past which a layer is stale, seconds: JO 7110.65BB / AIM 7-1-12 say precipitation data
/// on an ARTCC controller's display "could be up to 6 minutes old", so more than 6 minutes is not
/// the delay the system is described as having.
pub const STALE_LIMIT_S: u32 = 360;
/// The longest stale limit a configuration may give, seconds. Ours: a limit that is not bounded
/// would switch the rule off.
pub const STALE_LIMIT_MAX_S: u32 = 900;
/// How far ahead of the clock a valid time may be, seconds, before the file is refused. Ours: two
/// clocks that differ by a minute or so are normal; a product from the future is not.
pub const FUTURE_TOLERANCE_S: i64 = 120;
/// The rectangles of a terminal frame by default. Ours: about 90 kB of frame.
pub const MAX_CELLS: usize = 2048;
/// The rectangles of an en route frame by default. Ours: about 180 kB of frame; a window of 600 NM
/// holds more weather than 2,048 rectangles at the block sizes that keep the departure bound.
pub const MAX_CELLS_EN_ROUTE: usize = 4096;
/// The most rectangles a configuration may ask for. Ours.
pub const MAX_CELLS_LIMIT: usize = 8192;
/// The largest block size: some 150 NM. Ours: at the default budgets every grid the decoder takes
/// fits before it, and a picture any coarser says nothing of where the weather is.
pub const MAX_FACTOR: u32 = 256;
/// The block size from which the no-coverage blocks are joined when the cells do not fit
/// (OA-WX-011).
pub const JOIN_FACTOR: u32 = 64;
/// The source points about the grid that a window is held to: enough to mark where the coverage
/// ends.
pub const EDGE_POINTS: u32 = 64;
/// The most blocks along either side of one rectangle, before the departure bound cuts it
/// shorter. Ours.
pub const RUN_MAX: u32 = 16;
/// The most blocks along either side of a no-coverage rectangle when the cells do not fit at
/// [`JOIN_FACTOR`] or above (OA-WX-011). Ours.
pub const NO_COVERAGE_RUN: u32 = 4;
/// The largest block size a run of more than one block is made of (OA-WX-010).
pub const RUN_FACTOR_MAX: u32 = 8;
/// The most source points a window may span, grid or not. Ours: twice the CONUS composite, so a
/// window that is larger than the product is refused instead of binned for minutes.
pub const MAX_WINDOW_POINTS: u64 = 48 * 1024 * 1024;
/// How far, in nautical miles, the box of a rectangle's projected corners may depart from the true
/// edges of its cell at the cell's latitude (OA-WX-010). Ours: a pixel of a scope at a range of
/// about 250 NM is half a mile.
pub const DEPARTURE_NM: f64 = 0.5;
/// The radius of the earth in nautical miles, for the departure bound (a sphere: 60.0 NM a degree
/// of latitude is 6371 km, to the digit used here).
const EARTH_NM: f64 = 3437.7468;

/// What the layer is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Window {
    pub south_e7: i32,
    pub west_e7: i32,
    pub north_e7: i32,
    pub east_e7: i32,
}

/// How the layer is built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Config {
    pub mode: Mode,
    pub window: Window,
    /// Where the display is centred (latitude, longitude, 1e-7 degree), when the caller knows: the
    /// lean of the meridians is then taken from there. `None` takes it over the window's whole
    /// span, the most it can be for a centre inside the window.
    pub centre: Option<(i32, i32)>,
    /// The age past which the layer is stale, seconds (1 to [`STALE_LIMIT_MAX_S`]).
    pub stale_s: u32,
    /// The most rectangles (1 to [`MAX_CELLS_LIMIT`]).
    pub max_cells: usize,
}

impl Config {
    /// The defaults for `mode` over `window`.
    pub fn new(mode: Mode, window: Window) -> Config {
        Config {
            mode,
            window,
            centre: None,
            stale_s: STALE_LIMIT_S,
            max_cells: match mode {
                Mode::EnRoute => MAX_CELLS_EN_ROUTE,
                Mode::Terminal => MAX_CELLS,
            },
        }
    }

    /// Whether the configuration is possible.
    pub fn check(&self) -> Result<(), WxError> {
        let w = &self.window;
        if w.south_e7 >= w.north_e7 || w.west_e7 >= w.east_e7 {
            return Err(WxError::BadWindow("the window has no area"));
        }
        if w.south_e7 < -900_000_000 || w.north_e7 > 900_000_000 {
            return Err(WxError::BadWindow("latitude beyond a pole"));
        }
        if w.west_e7 < -1_800_000_000 || w.east_e7 > 1_800_000_000 {
            return Err(WxError::BadWindow("longitude outside -180 to 180"));
        }
        if self.stale_s == 0 || self.stale_s > STALE_LIMIT_MAX_S {
            return Err(WxError::BadWindow("the stale limit is outside 1 to 900 s"));
        }
        if self.max_cells == 0 || self.max_cells > MAX_CELLS_LIMIT {
            return Err(WxError::BadWindow("the cell budget is outside 1 to 8192"));
        }
        Ok(())
    }
}

/// Whether the layer holds weather.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Freshness {
    /// None has been received, or a file is held that the view cannot be cut to (the layer then has
    /// its age).
    None,
    /// The newest is within its limit; its cells are in the layer.
    Current,
    /// The newest is past its limit; the layer carries no cells.
    Stale,
}

/// One rectangle of one level (1 to 6, or [`NO_COVERAGE_LEVEL`]), corners in 1e-7 degree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Cell {
    pub level: u8,
    pub south_e7: i32,
    pub west_e7: i32,
    pub north_e7: i32,
    pub east_e7: i32,
}

/// The weather layer for one frame.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Layer {
    pub mode: Mode,
    pub freshness: Freshness,
    /// The last file offered was refused (the layer holds the last good one, if any).
    pub refused: bool,
    /// The window lies wholly outside the grid of the product.
    pub outside: bool,
    /// Whole seconds from the valid time to the clock, never below 0; `None` with none received.
    pub age_s: Option<i64>,
    pub limit_s: u32,
    /// The valid time of the mosaic the layer is from.
    pub valid_s: Option<i64>,
    /// The area the cells speak for, `None` when the layer has none to show: what a view shows past
    /// it has no coverage (OA-WX-018).
    pub extent: Option<Window>,
    /// Source points on a side of one block, 0 when there are no cells.
    pub factor: u32,
    /// Blocks of the window by level (index 0 is the blocks below the lowest level, 7 the
    /// no-coverage blocks), at the block size used.
    pub blocks: [u32; 8],
    pub cells: Vec<Cell>,
    /// The words the frame carries: the age line, or the notice.
    pub text: String,
}

/// The `kind` 13 record's `id`: the product, zero padded.
pub const PRODUCT_ID: [u8; 8] = *b"MRMSCREF";
/// The `kind` 13 record's `other`: the source, zero padded.
pub const SOURCE_ID: [u8; 8] = *b"NOAA\0\0\0\0";

/// What one mosaic makes of one window: the rectangles, before any age is put to them.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Cut {
    pub factor: u32,
    pub blocks: [u32; 8],
    /// The window lies wholly outside the grid.
    pub outside: bool,
    /// The area of the points the cells were made from: the window, held to the grid and
    /// [`EDGE_POINTS`] points about it. No area when `outside`.
    pub extent: Window,
    pub cells: Vec<Cell>,
}

impl Cut {
    /// A cut with nothing in it.
    fn empty(outside: bool) -> Cut {
        Cut {
            factor: 0,
            blocks: [0; 8],
            outside,
            extent: Window {
                south_e7: 0,
                west_e7: 0,
                north_e7: 0,
                east_e7: 0,
            },
            cells: Vec::new(),
        }
    }
}

#[derive(Clone, Copy)]
struct Run {
    row0: u32,
    row1: u32,
    col0: u32,
    col1: u32,
    level: u8,
    /// The longest side, in blocks, this run may still grow to: the least cap of its rows.
    cap: u32,
}

impl Layer {
    /// The layer of a feed that has been given nothing.
    pub fn none(cfg: &Config) -> Layer {
        Layer {
            mode: cfg.mode,
            freshness: Freshness::None,
            refused: false,
            outside: false,
            age_s: None,
            limit_s: cfg.stale_s,
            valid_s: None,
            extent: None,
            factor: 0,
            blocks: [0; 8],
            cells: Vec::new(),
            text: notice::not_received_text(),
        }
    }

    /// The layer of a held file the present view cannot be cut to: no rectangle, said as the view's
    /// and not the file's. A stale file is said to be stale.
    pub fn not_shown(cfg: &Config, valid_s: i64, age: i64) -> Layer {
        let mut layer = Layer::from_cut(cfg, &Cut::empty(true), valid_s, age);
        // Not outside the product's grid, but with nothing to show here.
        layer.outside = false;
        if layer.freshness != Freshness::Stale {
            layer.freshness = Freshness::None;
            layer.text = notice::not_shown_text(age);
        }
        layer
    }

    /// The layer of a file valid at `valid_s` that is `age` seconds old, from its `cut`.
    pub fn from_cut(cfg: &Config, cut: &Cut, valid_s: i64, age: i64) -> Layer {
        let mut layer = Layer {
            mode: cfg.mode,
            freshness: Freshness::Current,
            refused: false,
            outside: false,
            age_s: Some(age),
            limit_s: cfg.stale_s,
            valid_s: Some(valid_s),
            extent: None,
            factor: 0,
            blocks: [0; 8],
            cells: Vec::new(),
            text: notice::age_text(cfg.mode, age),
        };
        if age > i64::from(cfg.stale_s) {
            layer.freshness = Freshness::Stale;
            layer.text = notice::stale_text(age);
            return layer;
        }
        if cut.outside {
            layer.outside = true;
            layer.text = notice::no_coverage_text();
            return layer;
        }
        layer.extent = Some(cut.extent);
        layer.factor = cut.factor;
        layer.blocks = cut.blocks;
        layer.cells = cut.cells.clone();
        layer.text = notice::with_block(&layer.text, cut.factor);
        layer
    }
}

/// The layer for `now_s` (seconds since the epoch) from `mosaic`, or from none yet.
pub fn build(mosaic: Option<&Mosaic>, cfg: &Config, now_s: i64) -> Result<Layer, WxError> {
    cfg.check()?;
    let Some(m) = mosaic else {
        return Ok(Layer::none(cfg));
    };
    let ahead = m.valid_s.saturating_sub(now_s);
    if ahead > FUTURE_TOLERANCE_S {
        return Err(WxError::FutureData { ahead_s: ahead });
    }
    let age = now_s.saturating_sub(m.valid_s).max(0);
    if age > i64::from(cfg.stale_s) {
        return Ok(Layer::from_cut(cfg, &Cut::empty(false), m.valid_s, age));
    }
    let cut = cut(m, cfg)?;
    Ok(Layer::from_cut(cfg, &cut, m.valid_s, age))
}

/// The source columns and rows whose centres lie in the window, as half-open ranges that are not
/// held to the grid: a point outside it has no value.
struct Span {
    c0: i64,
    c1: i64,
    r0: i64,
    r1: i64,
}

fn span_of(g: &Grid, w: &Window) -> Span {
    // Column c has its centre at lo1 + c * di: inside when west <= centre <= east.
    let di = i64::from(g.di_e7);
    let c0 = (i64::from(w.west_e7) - i64::from(g.lo1_e7) + di - 1).div_euclid(di);
    let c1 = (i64::from(w.east_e7) - i64::from(g.lo1_e7)).div_euclid(di) + 1;
    // Row r has its centre at la1 - r * dj: inside when south <= centre <= north.
    let dj = i64::from(g.dj_e7);
    let r0 = (i64::from(g.la1_e7) - i64::from(w.north_e7) + dj - 1).div_euclid(dj);
    let r1 = (i64::from(g.la1_e7) - i64::from(w.south_e7)).div_euclid(dj) + 1;
    Span { c0, c1, r0, r1 }
}

/// The first point of the block of [`BASE_FACTOR`] points that `point` is in.
fn first_block(point: i64) -> i64 {
    point - point.rem_euclid(i64::from(BASE_FACTOR))
}

/// The source points of a span.
fn points(sp: &Span) -> u64 {
    let side = |a: i64, b: i64| u64::try_from(b - a).unwrap_or(0);
    side(sp.c0, sp.c1).saturating_mul(side(sp.r0, sp.r1))
}

/// The rectangles `m` makes of the window of `cfg`: [`Cut`].
pub fn cut(m: &Mosaic, cfg: &Config) -> Result<Cut, WxError> {
    cfg.check()?;
    let g = &m.grid;
    let sp = span_of(g, &cfg.window);
    if sp.c1 <= sp.c0 || sp.r1 <= sp.r0 {
        return Err(WxError::BadWindow("the window holds no source point"));
    }
    let mut out = Cut::empty(false);
    let grid_cols = 0..i64::from(g.ni);
    let grid_rows = 0..i64::from(g.nj);
    if sp.c1 <= grid_cols.start
        || sp.c0 >= grid_cols.end
        || sp.r1 <= grid_rows.start
        || sp.r0 >= grid_rows.end
    {
        out.outside = true;
        return Ok(out);
    }
    // The window is held to the grid and some points about it, which has every point of the product
    // and marks where its coverage ends; past that the extent says there is none, so an area
    // without data costs no cells however wide the view is.
    let ring = i64::from(EDGE_POINTS);
    let sp = Span {
        c0: sp.c0.max(grid_cols.start - ring),
        c1: sp.c1.min(grid_cols.end + ring),
        r0: sp.r0.max(grid_rows.start - ring),
        r1: sp.r1.min(grid_rows.end + ring),
    };
    if points(&sp) > MAX_WINDOW_POINTS {
        return Err(WxError::BadWindow(
            "the window covers too many source points",
        ));
    }
    out.extent = bounds_of(g, &sp).ok_or(WxError::BadWindow("the window is off the globe"))?;
    let mut factor = BASE_FACTOR;
    let (mut w, mut h, mut blocks) = blocks_of(m, cfg.mode, &sp);
    let runs = loop {
        let caps = row_caps(g, cfg, &sp, factor, h);
        let fit = |no_coverage_cap| runs_of(&blocks, (w, h), &caps, no_coverage_cap, cfg.max_cells);
        // Joined past the departure bound the marks of an area without data reach further than it
        // does, which is better than coarser weather.
        if let Some(runs) = fit(1).or_else(|| {
            (factor >= JOIN_FACTOR)
                .then(|| fit(NO_COVERAGE_RUN))
                .flatten()
        }) {
            break runs;
        }
        if factor >= MAX_FACTOR {
            return Err(WxError::BadWindow(
                "the view needs more rectangles than there is room for",
            ));
        }
        (w, h, blocks) = halve(&blocks, w, h);
        factor *= 2;
    };
    for b in &blocks {
        if let Some(n) = out.blocks.get_mut(usize::from(b.level())) {
            *n += 1;
        }
    }
    out.factor = factor;
    out.cells = runs
        .iter()
        .map(|r| cell_of(g, &sp, factor, r))
        .collect::<Option<Vec<Cell>>>()
        .ok_or(WxError::BadWindow("a rectangle is off the globe"))?;
    Ok(out)
}

/// The blocks of [`BASE_FACTOR`] points the span touches, as the scope of `mode` has them: those of
/// the grid, and blocks without data outside it. `sp` is held to the grid's surroundings.
fn blocks_of(m: &Mosaic, mode: Mode, sp: &Span) -> (usize, usize, Vec<Blk>) {
    let f = i64::from(BASE_FACTOR);
    let (x0, x1) = (sp.c0.div_euclid(f), (sp.c1 - 1).div_euclid(f) + 1);
    let (y0, y1) = (sp.r0.div_euclid(f), (sp.r1 - 1).div_euclid(f) + 1);
    let side = |a: i64, b: i64| usize::try_from(b - a).unwrap_or(0);
    let (w, h) = (side(x0, x1), side(y0, y1));
    let mut out = Vec::with_capacity(w * h);
    for y in y0..y1 {
        let row = usize::try_from(y).map_or(&[][..], |y| m.blocks.row(y));
        let end = out.len() + w;
        // West of the grid, then the part of it in the span, then east of it.
        out.resize(out.len() + side(x0, 0).min(w), Blk::NO_DATA);
        let from = side(0, x0).min(row.len());
        let to = side(0, x1).min(row.len());
        let within = row.get(from..to).unwrap_or(&[]);
        out.extend(within.iter().map(|b| b.on(mode)));
        out.resize(end, Blk::NO_DATA);
    }
    (w, h, out)
}

/// Blocks twice the size: each is the four it covers in one.
fn halve(blocks: &[Blk], w: usize, h: usize) -> (usize, usize, Vec<Blk>) {
    let (nw, nh) = (w.div_ceil(2), h.div_ceil(2));
    let mut out = Vec::with_capacity(nw * nh);
    for pair in blocks.chunks(2 * w.max(1)) {
        let (upper, lower) = pair.split_at(w.min(pair.len()));
        // The last row of blocks has none below it when their number is odd.
        let mut lower = lower.chunks(2);
        out.extend(upper.chunks(2).map(|two| {
            let below = lower.next().unwrap_or(&[]);
            two.iter()
                .chain(below)
                .fold(Blk::default(), |all, b| all.with(*b))
        }));
    }
    (nw, nh, out)
}

/// The most blocks a run may be along a side, for each row of blocks of size `factor`: up to
/// [`RUN_FACTOR_MAX`] the largest `n` of 1 to [`RUN_MAX`] for which the box of the projected
/// corners of an `n` by `n` run stays within [`DEPARTURE_NM`] of the run's true edges (1 when not
/// even one block does), and 1 for a coarser block.
///
/// A rectangle of the layer is drawn as the box of its four projected corners. Against the true
/// cell that box departs by two things. The meridians are not parallel on the scope: they lean from
/// the vertical by the convergence, at most `dlon * sin(latitude)` radians for a meridian `dlon`
/// of longitude from the display's centre (a conformal projection), and a side of `L` miles leans
/// over by `L * sin(that)`. `dlon` is the farthest the window reaches from the centre, or its whole
/// span when the centre is not given. A parallel is a curve, not a straight edge, and over a width
/// `w` miles at latitude `phi` it bows by `w * w * tan(phi) / (8 * R)`.
fn row_caps(g: &Grid, cfg: &Config, sp: &Span, factor: u32, rows: usize) -> Vec<u32> {
    if factor > RUN_FACTOR_MAX {
        return vec![1; rows];
    }
    let w = &cfg.window;
    let deg = |e7: i32| f64::from(e7) / 1.0e7;
    let mut lat_max = deg(w.south_e7).abs().max(deg(w.north_e7).abs());
    let mut dlon = (deg(w.east_e7) - deg(w.west_e7)).abs();
    if let Some((lat, lon)) = cfg.centre {
        lat_max = lat_max.max(deg(lat).abs());
        dlon = (deg(w.east_e7) - deg(lon))
            .abs()
            .max((deg(lon) - deg(w.west_e7)).abs());
    }
    let lean = (dlon.to_radians() * sin(lat_max.to_radians())).min(core::f64::consts::FRAC_PI_2);
    let sin_lean = sin(lean);
    let (di_deg, dj_deg) = (f64::from(g.di_e7) / 1.0e7, f64::from(g.dj_e7) / 1.0e7);
    let f = i64::from(factor);
    (0..rows)
        .map(|y| {
            // The centre row of the block row.
            let row = first_block(sp.r0) + (y as i64) * f + f / 2;
            let phi = ((i64::from(g.la1_e7) - row * i64::from(g.dj_e7)) as f64 / 1.0e7)
                .clamp(-89.0, 89.0)
                .to_radians();
            let block_w = f64::from(factor) * di_deg * 60.0 * cos(phi);
            let block_h = f64::from(factor) * dj_deg * 60.0;
            let mut best = 1u32;
            for n in 1..=RUN_MAX {
                let side_w = f64::from(n) * block_w;
                let side_h = f64::from(n) * block_h;
                let departure = side_w.max(side_h) * sin_lean
                    + side_w * side_w * tan(phi).abs() / (8.0 * EARTH_NM);
                if departure < DEPARTURE_NM {
                    best = n;
                } else {
                    break;
                }
            }
            best
        })
        .collect()
}

/// The rectangles of a grid of blocks: runs along rows, then identical runs of the rows below
/// joined, neither longer or taller than the cap of the rows they lie in; those of no coverage may
/// reach `no_coverage_cap` where that is more. From north to south, west to east; `None` as soon as
/// there are more than `most`.
fn runs_of(
    blocks: &[Blk],
    (w, h): (usize, usize),
    caps: &[u32],
    no_coverage_cap: u32,
    most: usize,
) -> Option<Vec<Run>> {
    let mut done: Vec<Run> = Vec::new();
    let mut open: Vec<Run> = Vec::new();
    for y in 0..h {
        let row = blocks.get(y * w..(y + 1) * w).unwrap_or(&[]);
        let row_cap = caps.get(y).copied().unwrap_or(1).max(1);
        let mut cur: Vec<Run> = Vec::new();
        let mut x = 0usize;
        while x < row.len() {
            let level = row.get(x).map_or(0, |b| b.level());
            let cap = if level == NO_COVERAGE_LEVEL {
                row_cap.max(no_coverage_cap)
            } else {
                row_cap
            };
            let mut end = x + 1;
            while level != 0
                && end < row.len()
                && row.get(end).map(|b| b.level()) == Some(level)
                && end - x < cap as usize
            {
                end += 1;
            }
            if level != 0 {
                cur.push(Run {
                    row0: y as u32,
                    row1: y as u32 + 1,
                    col0: x as u32,
                    col1: end as u32,
                    level,
                    cap,
                });
            }
            x = end;
        }
        // Both lists are in column order: walk them together.
        let mut next: Vec<Run> = Vec::with_capacity(cur.len());
        let mut j = 0usize;
        let mut taken = vec![false; open.len()];
        for mut r in cur {
            while open.get(j).is_some_and(|o| o.col0 < r.col0) {
                j += 1;
            }
            let joins = open.get(j).filter(|o| {
                let cap = o.cap.min(r.cap);
                o.col0 == r.col0
                    && o.col1 == r.col1
                    && o.level == r.level
                    && o.row1 - o.row0 < cap
                    && r.col1 - r.col0 <= cap
            });
            if let Some(o) = joins {
                r.row0 = o.row0;
                r.cap = o.cap.min(r.cap);
                if let Some(t) = taken.get_mut(j) {
                    *t = true;
                }
            }
            next.push(r);
        }
        for (o, t) in open.iter().zip(&taken) {
            if !*t {
                done.push(*o);
            }
        }
        open = next;
        // A run once begun is one of the result, joined or not: the number never goes down.
        if done.len() + open.len() > most {
            return None;
        }
    }
    done.extend(open);
    done.sort_by_key(|r| (r.row0, r.col0));
    Some(done)
}

/// The rectangle of a run, in degrees times 10^7, from the points of the span it covers.
fn cell_of(g: &Grid, sp: &Span, factor: u32, r: &Run) -> Option<Cell> {
    let f = i64::from(factor);
    let (col, row) = (first_block(sp.c0), first_block(sp.r0));
    let covered = Span {
        c0: (col + i64::from(r.col0) * f).max(sp.c0),
        c1: (col + i64::from(r.col1) * f).min(sp.c1),
        r0: (row + i64::from(r.row0) * f).max(sp.r0),
        r1: (row + i64::from(r.row1) * f).min(sp.r1),
    };
    let b = bounds_of(g, &covered)?;
    Some(Cell {
        level: r.level,
        south_e7: b.south_e7,
        west_e7: b.west_e7,
        north_e7: b.north_e7,
        east_e7: b.east_e7,
    })
}

/// The area of the points of a span, half an increment outside the outer centres and on the globe.
fn bounds_of(g: &Grid, sp: &Span) -> Option<Window> {
    let (hi, hj) = (i64::from(g.di_e7) / 2, i64::from(g.dj_e7) / 2);
    let lon = |c: i64| i64::from(g.lo1_e7) + c * i64::from(g.di_e7);
    let lat = |row: i64| i64::from(g.la1_e7) - row * i64::from(g.dj_e7);
    Some(Window {
        west_e7: i32::try_from((lon(sp.c0) - hi).max(-1_800_000_000)).ok()?,
        east_e7: i32::try_from((lon(sp.c1 - 1) + hi).min(1_800_000_000)).ok()?,
        north_e7: i32::try_from((lat(sp.r0) + hj).min(900_000_000)).ok()?,
        south_e7: i32::try_from((lat(sp.r1 - 1) - hj).max(-900_000_000)).ok()?,
    })
}

impl Layer {
    /// Adds the layer's records to `frame`'s overlays: one `OVERLAY_WX_LAYER` header, then for a
    /// layer with weather to show one `OVERLAY_WX_EXTENT` and one `OVERLAY_WX_CELL` for each
    /// rectangle (PRESENTATION_FRAME.md, 3.12).
    pub fn append_to(&self, frame: &mut dif::PresentationFrame) {
        self.append_overlays(&mut frame.overlays);
    }

    /// [`Layer::append_to`] on a frame's overlay table.
    pub fn append_overlays(&self, overlays: &mut Vec<dif::Overlay>) {
        let fresh = match self.freshness {
            Freshness::None => dif::WX_NONE,
            Freshness::Current => dif::WX_CURRENT,
            Freshness::Stale => dif::WX_STALE,
        };
        let mode = match self.mode {
            Mode::EnRoute => dif::WX_MODE_EN_ROUTE,
            Mode::Terminal => dif::WX_MODE_TERMINAL,
        };
        let (text, _) = dif::Text::from_str_clipped(&self.text);
        overlays.push(dif::Overlay {
            kind: dif::OVERLAY_WX_LAYER,
            state: (mode << 4)
                | fresh
                | if self.refused { dif::WX_REFUSED } else { 0 }
                | if self.outside { dif::WX_OUTSIDE } else { 0 },
            a: self
                .age_s
                .map_or(i32::MIN, |a| i32::try_from(a).unwrap_or(i32::MAX)),
            b: i32::try_from(self.limit_s).unwrap_or(i32::MAX),
            // Rectangles left out: none ever is.
            c: 0,
            d: i32::try_from(self.factor).unwrap_or(i32::MAX),
            e: self
                .valid_s
                .map_or(0, |v| u32::try_from(v.max(0)).unwrap_or(u32::MAX)),
            id: PRODUCT_ID,
            other: SOURCE_ID,
            first_point: 0,
            point_count: 0,
            text,
        });
        if let Some(e) = &self.extent {
            overlays.push(dif::Overlay {
                kind: dif::OVERLAY_WX_EXTENT,
                a: e.south_e7,
                b: e.west_e7,
                c: e.north_e7,
                d: e.east_e7,
                ..dif::Overlay::default()
            });
        }
        for c in &self.cells {
            overlays.push(dif::Overlay {
                kind: dif::OVERLAY_WX_CELL,
                state: c.level,
                a: c.south_e7,
                b: c.west_e7,
                c: c.north_e7,
                d: c.east_e7,
                ..dif::Overlay::default()
            });
        }
    }
}
