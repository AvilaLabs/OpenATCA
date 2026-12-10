//! The toolbar (**core**, B1, A3): a band at the top of the scope with the controls a controller reaches for in the first
//! minutes, the range, the map and its filters, the brightness of each group, the vector length, and the show or hide of
//! each list and view (OA-UI-039 to OA-UI-044). The demo's frame and the product's scope draw the same band from this
//! module, and a control is the same entry a keyboard would type: a pointed control gives the line [`Control::line`], and
//! [`parse`] reads that line and a typed one alike, so the log, the answer and the replay are the same for both.
//!
//! The band is reserved: the caller starts its map under [`Layout::height`], so the toolbar never stands over a data
//! block, a symbol or an alert. It folds to one row, a master toggle with the map name and the range, and opens again.
//!
//! Sources. JO 7210.630C 8-2-12 (the name of the map is shown on the toolbar), FAA TC-TN06/04 Appendix A (show or hide a
//! window, view or toolbar, 2.3 percent of the entries logged, and the range and brightness controls), and the vNAS ERAM
//! Master Toolbar and STARS display control bar pages (community emulation, for the idea of a master toggle and rows of
//! buttons). The words typed (`RANGE`, `MAP`, `SHOW`, `HIDE`, `BRIGHT`, `VECTOR`, `TOOLBAR`), the four maps, the five
//! brightness groups, the steps and the layout are ours.

extern crate alloc;
use crate::core::list::{
    push_line, push_rect, push_text, DisplayError, DisplayList, ListCaps, ALIGN_LEFT,
};
use crate::core::palette;
use crate::core::profile::{dim_colour, BRIGHTNESS_FLOOR, BRIGHTNESS_STEP};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// A rectangle `[x0, y0, x1, y1]` in pixels, the first corner in and the second out.
pub type Rect = [i32; 4];

/// The ranges the toolbar steps through, nautical miles; a typed range may be any whole number from [`RANGE_MIN_NM`].
pub const RANGE_STEPS_NM: [u16; 6] = [20, 40, 60, 90, 120, 250];
/// The least and the most range a typed entry takes, nautical miles.
pub const RANGE_MIN_NM: u16 = 5;
/// See [`RANGE_MIN_NM`].
pub const RANGE_MAX_NM: u16 = 250;
/// The vector lengths, minutes of flight: off, and the conventional 1, 2, 4 and 8.
pub const VECTOR_STEPS_MIN: [u8; 5] = [0, 1, 2, 4, 8];
/// The layer of the band's fill, of its boxes and of its text.
const FILL: u8 = 1;
const LINES: u8 = 2;
const TEXT: u8 = 3;
/// Padding inside a box, and the gap between two boxes, pixels.
const BOX_PAD_PX: i32 = 4;
const GAP_PX: i32 = 6;
const EDGE_PX: i32 = 4;

/// A group the brightness is set for. The first four are the groups of the map, each of which can also be hidden.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    /// The boundary of the sector worked, the other half of the ring, the handoff points and the neighbour's name.
    Sector,
    /// The airway lines and their names.
    Airways,
    /// The fixes and navaids and their names.
    Fixes,
    /// The airports.
    Airports,
    /// The data blocks, the symbols and the text of the lists: the palette entries they are drawn in.
    Data,
}

impl Group {
    /// Every group, in the order of the toolbar.
    pub const ALL: [Group; 5] = [
        Group::Sector,
        Group::Airways,
        Group::Fixes,
        Group::Airports,
        Group::Data,
    ];
    /// The groups of the map.
    pub const MAP: [Group; 4] = [Group::Sector, Group::Airways, Group::Fixes, Group::Airports];

    /// The word that names it, on the toolbar and in an entry.
    pub const fn name(self) -> &'static str {
        match self {
            Group::Sector => "SECTOR",
            Group::Airways => "AIRWAYS",
            Group::Fixes => "FIXES",
            Group::Airports => "AIRPORTS",
            Group::Data => "DATA",
        }
    }

    /// The place of the group in a table of [`Group::ALL`].
    pub const fn index(self) -> usize {
        match self {
            Group::Sector => 0,
            Group::Airways => 1,
            Group::Fixes => 2,
            Group::Airports => 3,
            Group::Data => 4,
        }
    }

    /// Whether it is a group of the map, which can be hidden.
    pub const fn is_map(self) -> bool {
        !matches!(self, Group::Data)
    }

    fn of_word(word: &str) -> Option<Group> {
        Group::ALL
            .into_iter()
            .find(|g| g.name().eq_ignore_ascii_case(word))
    }
}

/// A list or view that can be shown or hidden.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    /// The conflict alert list: hidden, the alert still shows as its title and the count, and on the blocks.
    CaList,
    /// The response area: the last answers.
    Response,
    /// The flight data rows of the selected aircraft.
    FlightData,
}

impl View {
    /// Every view, in the order of the toolbar.
    pub const ALL: [View; 3] = [View::CaList, View::Response, View::FlightData];

    /// The word that names it, on the toolbar and in an entry.
    pub const fn name(self) -> &'static str {
        match self {
            View::CaList => "CALIST",
            View::Response => "RESPONSE",
            View::FlightData => "FLTDATA",
        }
    }

    /// The place of the view in a table of [`View::ALL`].
    pub const fn index(self) -> usize {
        match self {
            View::CaList => 0,
            View::Response => 1,
            View::FlightData => 2,
        }
    }

    fn of_word(word: &str) -> Option<View> {
        View::ALL
            .into_iter()
            .find(|v| v.name().eq_ignore_ascii_case(word))
    }
}

/// A map: its name and which groups of the map it shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: static table.
pub struct MapPreset {
    pub name: &'static str,
    pub shown: [bool; 4],
}

/// The maps a controller selects by `MAP n` (ours: the demo holds one geographic map, and these are the sets of its
/// groups worth a name).
pub const MAPS: [MapPreset; 4] = [
    MapPreset {
        name: "ALL",
        shown: [true, true, true, true],
    },
    MapPreset {
        name: "SECTOR",
        shown: [true, false, false, false],
    },
    MapPreset {
        name: "ENROUTE",
        shown: [true, true, true, false],
    },
    MapPreset {
        name: "TERMINAL",
        shown: [true, false, true, true],
    },
];

/// Whether the toolbar is drawn, and how much of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Not drawn and no room kept for it: the scope as it was before the toolbar.
    Off,
    /// One row: the master toggle, the map name and the range.
    Folded,
    /// Every control.
    Open,
}

/// What the controls have set. The range is the position's own and is not held here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, one per position.
pub struct ToolbarState {
    pub mode: Mode,
    /// The map selected, an index of [`MAPS`].
    pub map: usize,
    /// Which groups of the map are shown, as the filters toggle them.
    pub shown: [bool; 4],
    /// The brightness of each group of [`Group::ALL`], percent.
    pub brightness: [u8; 5],
    /// Which of [`View::ALL`] are shown.
    pub views: [bool; 3],
    /// The vector length, minutes.
    pub vector_min: u8,
}

impl ToolbarState {
    /// The state a position starts in: the first map, everything shown, full brightness and no vector.
    pub const fn new(mode: Mode) -> Self {
        Self {
            mode,
            map: 0,
            shown: [true; 4],
            brightness: [100; 5],
            views: [true; 3],
            vector_min: 0,
        }
    }

    /// Whether a group of the map is drawn. [`Group::Data`] always is.
    /// An index past the array cannot happen (the enums map to it); it would draw the group.
    pub fn group_shown(&self, g: Group) -> bool {
        !g.is_map() || self.shown.get(g.index()).copied().unwrap_or(true)
    }

    /// Whether a view is shown.
    pub fn view_shown(&self, v: View) -> bool {
        self.views.get(v.index()).copied().unwrap_or(true)
    }

    /// The brightness of a group, percent.
    /// Full brightness if the index were ever past the array, so nothing is drawn too dim.
    pub fn bright(&self, g: Group) -> u8 {
        self.brightness.get(g.index()).copied().unwrap_or(100)
    }

    /// The name of the map selected, with its number, and a `*` when a filter has changed what it shows.
    pub fn map_name(&self) -> String {
        let preset = MAPS.get(self.map).copied().unwrap_or(MAPS[0]);
        let mark = if preset.shown == self.shown { "" } else { "*" };
        format!("{} {}{mark}", self.map + 1, preset.name)
    }

    /// Whether any group of the map is drawn on a pass of its own, because its brightness is not full.
    pub fn dimmed_map_groups(&self) -> bool {
        Group::MAP.iter().any(|g| self.bright(*g) != 100)
    }
}

/// A list or a group of the map: what `SHOW` and `HIDE` take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Group(Group),
    View(View),
}

/// What an entry of the toolbar asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    /// `RANGE nm`.
    Range(u16),
    /// `MAP n`, an index of [`MAPS`].
    Map(usize),
    /// `SHOW name` and `HIDE name`.
    Show(Target, bool),
    /// `BRIGHT group percent`.
    Bright(Group, u8),
    /// `VECTOR minutes`.
    Vector(u8),
    /// `TOOLBAR OPEN`, `TOOLBAR FOLD` and `TOOLBAR OFF`.
    Bar(Mode),
}

const NAMES: &str = "CALIST RESPONSE FLTDATA SECTOR AIRWAYS FIXES AIRPORTS";

fn number(word: &str) -> Option<u32> {
    if word.is_empty() || word.len() > 4 || !word.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    word.parse().ok()
}

/// Reads a line as an entry of the toolbar. `None` when its first word is not one of the toolbar's, so the caller reads it
/// as another entry; `Some(Err(why))` for one of the toolbar's words that is not complete or not in range.
pub fn parse(words: &[&str]) -> Option<Result<Entry, String>> {
    let verb = words.first()?;
    let is = |w: &str| verb.eq_ignore_ascii_case(w);
    let rest = words.get(1..)?;
    let read = |usage: &str, f: &dyn Fn(&[&str]) -> Result<Entry, String>| {
        Some(f(rest).map_err(|why| {
            if why.is_empty() {
                String::from(usage)
            } else {
                why
            }
        }))
    };
    if is("RANGE") {
        return read("RANGE TAKES ONE NUMBER, 5 TO 250 NM", &|w| match w {
            [n] => number(n)
                .and_then(|n| u16::try_from(n).ok())
                .filter(|n| (RANGE_MIN_NM..=RANGE_MAX_NM).contains(n))
                .map(Entry::Range)
                .ok_or_else(String::new),
            _ => Err(String::new()),
        });
    }
    if is("MAP") {
        return read("MAP TAKES 1 TO 4", &|w| match w {
            [n] => number(n)
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| (1..=MAPS.len()).contains(n))
                .map(|n| Entry::Map(n - 1))
                .ok_or_else(String::new),
            _ => Err(String::new()),
        });
    }
    if is("SHOW") || is("HIDE") {
        let on = is("SHOW");
        let usage = if on {
            format!("SHOW TAKES ONE OF {NAMES}")
        } else {
            format!("HIDE TAKES ONE OF {NAMES}")
        };
        return read(&usage, &|w| match w {
            [word] if word.eq_ignore_ascii_case("DATA") => {
                Err(String::from("DATA CANNOT BE HIDDEN: SET ITS BRIGHTNESS"))
            }
            [word] => View::of_word(word)
                .map(Target::View)
                .or_else(|| Group::of_word(word).map(Target::Group))
                .map(|t| Entry::Show(t, on))
                .ok_or_else(String::new),
            _ => Err(String::new()),
        });
    }
    if is("BRIGHT") {
        return read(
            "BRIGHT TAKES A GROUP (SECTOR AIRWAYS FIXES AIRPORTS DATA) AND 70 TO 100 IN STEPS OF 5",
            &|w| match w {
                [group, percent] => {
                    let group = Group::of_word(group).ok_or_else(String::new)?;
                    number(percent)
                        .and_then(|p| u8::try_from(p).ok())
                        .filter(|p| {
                            (BRIGHTNESS_FLOOR..=100).contains(p) && p % BRIGHTNESS_STEP == 0
                        })
                        .map(|p| Entry::Bright(group, p))
                        .ok_or_else(String::new)
                }
                _ => Err(String::new()),
            },
        );
    }
    if is("VECTOR") {
        return read("VECTOR TAKES 0, 1, 2, 4 OR 8 MINUTES", &|w| match w {
            [n] => number(n)
                .and_then(|n| u8::try_from(n).ok())
                .filter(|n| VECTOR_STEPS_MIN.contains(n))
                .map(Entry::Vector)
                .ok_or_else(String::new),
            _ => Err(String::new()),
        });
    }
    if is("TOOLBAR") {
        return read("TOOLBAR TAKES OPEN, FOLD OR OFF", &|w| match w {
            [m] if m.eq_ignore_ascii_case("OPEN") => Ok(Entry::Bar(Mode::Open)),
            [m] if m.eq_ignore_ascii_case("FOLD") => Ok(Entry::Bar(Mode::Folded)),
            [m] if m.eq_ignore_ascii_case("OFF") => Ok(Entry::Bar(Mode::Off)),
            _ => Err(String::new()),
        });
    }
    None
}

/// Applies an entry to the state and returns the answer line. A range is the position's, not the state's: the caller sets
/// it, and the answer names it.
pub fn apply(state: &mut ToolbarState, entry: &Entry) -> String {
    match *entry {
        Entry::Range(nm) => format!("RANGE {nm} NM"),
        Entry::Map(n) => {
            state.map = n;
            let preset = MAPS.get(n).copied().unwrap_or(MAPS[0]);
            state.shown = preset.shown;
            format!("MAP {} {}", n + 1, preset.name)
        }
        Entry::Show(Target::Group(g), on) => {
            if let Some(slot) = state.shown.get_mut(g.index()) {
                *slot = on;
            }
            format!("{} {}", g.name(), if on { "SHOWN" } else { "HIDDEN" })
        }
        Entry::Show(Target::View(v), on) => {
            if let Some(slot) = state.views.get_mut(v.index()) {
                *slot = on;
            }
            format!("{} {}", v.name(), if on { "SHOWN" } else { "HIDDEN" })
        }
        Entry::Bright(g, percent) => {
            if let Some(slot) = state.brightness.get_mut(g.index()) {
                *slot = percent;
            }
            format!("{} BRIGHTNESS {percent}", g.name())
        }
        Entry::Vector(min) => {
            state.vector_min = min;
            format!("VECTOR {min} MIN")
        }
        Entry::Bar(mode) => {
            state.mode = mode;
            String::from(match mode {
                Mode::Off => "TOOLBAR OFF",
                Mode::Folded => "TOOLBAR FOLDED",
                Mode::Open => "TOOLBAR OPEN",
            })
        }
    }
}

/// The palette entries the [`Group::Data`] brightness dims: the data block text, the limited block, and the two handoff
/// colours. The alert colour is never dimmed, and no group goes below [`BRIGHTNESS_FLOOR`].
pub const DATA_ENTRIES: [u8; 4] = [
    palette::TEXT,
    palette::TARGET,
    palette::HANDOFF_OFFERED,
    palette::HANDOFF_ACCEPTED,
];

/// The palette with the data entries at `percent`.
pub fn data_palette(
    base: &[u32; palette::PALETTE_LEN],
    percent: u8,
) -> [u32; palette::PALETTE_LEN] {
    let mut table = *base;
    for entry in DATA_ENTRIES {
        if let Some(slot) = table.get_mut(usize::from(entry)) {
            *slot = dim_colour(*slot, percent);
        }
    }
    table
}

/// The palette of a group of the map drawn on its own pass, every entry but the alert at `percent`.
pub fn group_palette(
    base: &[u32; palette::PALETTE_LEN],
    percent: u8,
) -> [u32; palette::PALETTE_LEN] {
    let mut table = base.map(|c| dim_colour(c, percent));
    if let (Some(slot), Some(own)) = (
        table.get_mut(usize::from(palette::ALERT)),
        base.get(usize::from(palette::ALERT)),
    ) {
        *slot = *own;
    }
    table
}

/// A control of the toolbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    /// The master toggle: folds the toolbar to its row and opens it.
    Master,
    RangeDown,
    RangeUp,
    /// The map: the next one.
    Map,
    VectorDown,
    VectorUp,
    /// A list or view, shown or hidden.
    View(View),
    /// A group of the map, shown or hidden.
    Filter(Group),
    BrightDown(Group),
    BrightUp(Group),
}

impl Control {
    /// The line a keyboard would type for this control now: pointing at it writes the same entry, so the log is the same.
    pub fn line(&self, state: &ToolbarState, range_nm: u16) -> String {
        let toggle =
            |name: &str, shown: bool| format!("{} {name}", if shown { "HIDE" } else { "SHOW" });
        match *self {
            Control::Master => String::from(if state.mode == Mode::Open {
                "TOOLBAR FOLD"
            } else {
                "TOOLBAR OPEN"
            }),
            Control::RangeUp => format!(
                "RANGE {}",
                RANGE_STEPS_NM
                    .iter()
                    .copied()
                    .find(|&r| r > range_nm)
                    .unwrap_or(RANGE_MAX_NM)
            ),
            Control::RangeDown => format!(
                "RANGE {}",
                RANGE_STEPS_NM
                    .iter()
                    .rev()
                    .copied()
                    .find(|&r| r < range_nm)
                    .unwrap_or(RANGE_STEPS_NM[0])
            ),
            Control::Map => format!("MAP {}", (state.map + 1) % MAPS.len() + 1),
            Control::VectorUp => format!(
                "VECTOR {}",
                VECTOR_STEPS_MIN
                    .iter()
                    .copied()
                    .find(|&v| v > state.vector_min)
                    .unwrap_or(8)
            ),
            Control::VectorDown => format!(
                "VECTOR {}",
                VECTOR_STEPS_MIN
                    .iter()
                    .rev()
                    .copied()
                    .find(|&v| v < state.vector_min)
                    .unwrap_or(0)
            ),
            Control::View(v) => toggle(v.name(), state.view_shown(v)),
            Control::Filter(g) => toggle(g.name(), state.group_shown(g)),
            Control::BrightUp(g) => format!(
                "BRIGHT {} {}",
                g.name(),
                (state.bright(g).saturating_add(BRIGHTNESS_STEP)).min(100)
            ),
            Control::BrightDown(g) => format!(
                "BRIGHT {} {}",
                g.name(),
                (state.bright(g).saturating_sub(BRIGHTNESS_STEP)).max(BRIGHTNESS_FLOOR)
            ),
        }
    }
}

/// One thing in the band: a control in a box, or a plain label.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, one per item of a frame.
pub struct Item {
    pub rect: Rect,
    pub text: String,
    /// The control the box is, or `None` for a label.
    pub control: Option<Control>,
    /// Drawn filled: a toggle that is on, or the master toggle while open.
    pub lit: bool,
    /// Drawn dim: a group that is hidden.
    pub dim: bool,
}

/// Where everything of the band is, for drawing it and for a pointer.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, one per frame.
pub struct Layout {
    pub items: Vec<Item>,
    /// The band: its top and its height, pixels. Zero high when the toolbar is off.
    pub top: i32,
    pub height: i32,
    pub width: i32,
    /// The text size the band is drawn at.
    pub size: u8,
}

impl Layout {
    /// The band's rectangle.
    pub const fn band(&self) -> Rect {
        [0, self.top, self.width, self.top + self.height]
    }

    /// The control under a pixel, if one is.
    pub fn hit(&self, x: i32, y: i32) -> Option<Control> {
        self.items
            .iter()
            .filter(|i| i.rect[0] <= x && x < i.rect[2] && i.rect[1] <= y && y < i.rect[3])
            .find_map(|i| i.control)
    }

    /// Whether a pixel is in the band.
    pub const fn contains(&self, x: i32, y: i32) -> bool {
        let b = self.band();
        self.height > 0 && b[0] <= x && x < b[2] && b[1] <= y && y < b[3]
    }
}

/// One thing before it has a place.
struct Spec {
    text: String,
    chars: usize,
    control: Option<Control>,
    lit: bool,
    dim: bool,
    /// Stays on the row of the thing before it.
    glue: bool,
}

fn label(text: &str) -> Spec {
    Spec {
        text: String::from(text),
        chars: text.len(),
        control: None,
        lit: false,
        dim: false,
        glue: false,
    }
}

fn button(text: &str, chars: usize, control: Control, lit: bool, dim: bool) -> Spec {
    Spec {
        text: String::from(text),
        chars,
        control: Some(control),
        lit,
        dim,
        glue: false,
    }
}

fn glued(mut spec: Spec) -> Spec {
    spec.glue = true;
    spec
}

/// The units of the band, each kept on one row: a label and the boxes it goes with. A unit that does not fit the width
/// starts the next row.
fn units(state: &ToolbarState, range_nm: u16) -> Vec<Vec<Spec>> {
    let mut rows: Vec<Vec<Spec>> = Vec::new();
    if state.mode == Mode::Folded {
        rows.push(alloc::vec![
            button("TOOLBAR +", 9, Control::Master, false, false),
            label(&format!("MAP {}", state.map_name())),
            label(&format!("RNG {range_nm}")),
        ]);
        return rows;
    }
    let mut first = alloc::vec![button("TOOLBAR -", 9, Control::Master, true, false)];
    first.push(label("RNG"));
    first.push(glued(button("-", 1, Control::RangeDown, false, false)));
    first.push(glued(label(&format!("{range_nm:>3}"))));
    first.push(glued(button("+", 1, Control::RangeUp, false, false)));
    first.push(label("MAP"));
    first.push(glued(button(
        &state.map_name(),
        11,
        Control::Map,
        false,
        false,
    )));
    first.push(label("VEC"));
    first.push(glued(button("-", 1, Control::VectorDown, false, false)));
    first.push(glued(label(&format!("{:>2}", state.vector_min))));
    first.push(glued(button("+", 1, Control::VectorUp, false, false)));
    for v in View::ALL {
        let shown = state.view_shown(v);
        first.push(button(
            v.name(),
            v.name().len(),
            Control::View(v),
            shown,
            false,
        ));
    }
    rows.push(first);
    let mut second = Vec::new();
    for g in Group::ALL {
        if g.is_map() {
            let shown = state.group_shown(g);
            second.push(button(g.name(), 8, Control::Filter(g), shown, !shown));
        } else {
            second.push(label(&format!("{:<8}", g.name())));
        }
        second.push(glued(button("-", 1, Control::BrightDown(g), false, false)));
        second.push(glued(label(&format!("{:>3}", state.bright(g)))));
        second.push(glued(button("+", 1, Control::BrightUp(g), false, false)));
    }
    rows.push(second);
    rows
}

/// The height of one row of the band at text size `size`, pixels.
pub const fn row_px(size: u8) -> i32 {
    size as i32 + 8
}

/// Lays the band out under `top`, `width` pixels wide, at text size `size`. A toolbar that is off has no height. Each
/// logical row is flowed: a unit that would pass the right edge starts the next row, so a larger text grows the band
/// and never runs a control off the frame.
pub fn layout(state: &ToolbarState, range_nm: u16, width: i32, top: i32, size: u8) -> Layout {
    let mut out = Layout {
        items: Vec::new(),
        top,
        height: 0,
        width,
        size,
    };
    if state.mode == Mode::Off {
        return out;
    }
    let row_h = row_px(size);
    let px = i32::from(size);
    let mut y = top + EDGE_PX / 2;
    for logical in units(state, range_nm) {
        let mut x = EDGE_PX;
        let mut started = false;
        // The units: a thing with the glued ones that follow it.
        let mut at = 0;
        while at < logical.len() {
            let mut end = at + 1;
            while logical.get(end).is_some_and(|s| s.glue) {
                end += 1;
            }
            let unit = logical.get(at..end).unwrap_or(&[]);
            let w: i32 = unit.iter().map(|s| spec_width(s, px) + GAP_PX).sum::<i32>();
            if started && x + w > width - EDGE_PX {
                x = EDGE_PX;
                y += row_h;
            }
            for s in unit {
                let sw = spec_width(s, px);
                out.items.push(Item {
                    rect: [x, y, x + sw, y + row_h - 2],
                    text: s.text.clone(),
                    control: s.control,
                    lit: s.lit,
                    dim: s.dim,
                });
                x += sw + GAP_PX;
            }
            started = true;
            at = end;
        }
        y += row_h;
    }
    out.height = y - top + EDGE_PX / 2;
    out
}

fn spec_width(s: &Spec, px: i32) -> i32 {
    let text = i32::try_from(s.chars).unwrap_or(0) * px;
    if s.control.is_some() {
        text + 2 * BOX_PAD_PX
    } else {
        text
    }
}

/// The room the band takes in a display list.
pub const fn toolbar_caps() -> ListCaps {
    ListCaps {
        lines: 128,
        rects: 48,
        circles: 0,
        polylines: 0,
        poly_vertices: 0,
        texts: 48,
        text_bytes: 640,
    }
}

/// Draws the band: an opaque fill, then each control in its box (filled when lit) and each label. Nothing is drawn for a
/// toolbar that is off.
pub fn build_toolbar(list: &mut DisplayList, layout: &Layout) -> Result<(), DisplayError> {
    if layout.height <= 0 {
        return Ok(());
    }
    let sixteenths = |v: i32| v.saturating_mul(16);
    let b = layout.band();
    push_rect(
        list,
        (sixteenths(b[0]), sixteenths(b[1])),
        (sixteenths(b[2]), sixteenths(b[3])),
        palette::BACKGROUND,
        FILL,
    )?;
    push_line(
        list,
        (sixteenths(b[0]), sixteenths(b[3] - 1)),
        (sixteenths(b[2]), sixteenths(b[3] - 1)),
        palette::DIM_TEXT,
        LINES,
    )?;
    for item in &layout.items {
        let r = item.rect;
        let ink = if item.control.is_some() {
            if item.lit {
                push_rect(
                    list,
                    (sixteenths(r[0]), sixteenths(r[1])),
                    (sixteenths(r[2]), sixteenths(r[3])),
                    palette::TEXT,
                    FILL + 1,
                )?;
                palette::BACKGROUND
            } else {
                let colour = if item.dim {
                    palette::DIM_TEXT
                } else {
                    palette::TEXT
                };
                let corners = [
                    (r[0], r[1]),
                    (r[2] - 1, r[1]),
                    (r[2] - 1, r[3] - 1),
                    (r[0], r[3] - 1),
                    (r[0], r[1]),
                ];
                for edge in corners.windows(2) {
                    let [a, c] = edge else { continue };
                    push_line(
                        list,
                        (sixteenths(a.0), sixteenths(a.1)),
                        (sixteenths(c.0), sixteenths(c.1)),
                        colour,
                        LINES,
                    )?;
                }
                colour
            }
        } else {
            palette::DIM_TEXT
        };
        let x = if item.control.is_some() {
            r[0] + BOX_PAD_PX
        } else {
            r[0]
        };
        let y = r[1] + (r[3] - r[1] - i32::from(layout.size)) / 2;
        push_text(
            list,
            (sixteenths(x), sixteenths(y)),
            layout.size,
            ALIGN_LEFT,
            ink,
            TEXT,
            &item.text,
        )?;
    }
    Ok(())
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used
)]
mod tests {
    use super::*;
    use crate::core::list::list_new;

    fn words(line: &str) -> Vec<&str> {
        line.split_ascii_whitespace().collect()
    }

    fn read(line: &str) -> Option<Result<Entry, String>> {
        parse(&words(line))
    }

    // REQ: OA-UI-040
    #[test]
    fn each_entry_of_the_toolbar_is_read_and_a_word_of_another_entry_is_left_alone() {
        assert_eq!(read("RANGE 90"), Some(Ok(Entry::Range(90))));
        assert_eq!(read("RANGE 5"), Some(Ok(Entry::Range(5))));
        assert_eq!(read("RANGE 250"), Some(Ok(Entry::Range(250))));
        assert_eq!(read("MAP 3"), Some(Ok(Entry::Map(2))));
        assert_eq!(
            read("HIDE AIRWAYS"),
            Some(Ok(Entry::Show(Target::Group(Group::Airways), false)))
        );
        assert_eq!(
            read("show calist"),
            Some(Ok(Entry::Show(Target::View(View::CaList), true)))
        );
        assert_eq!(
            read("BRIGHT DATA 80"),
            Some(Ok(Entry::Bright(Group::Data, 80)))
        );
        assert_eq!(read("VECTOR 4"), Some(Ok(Entry::Vector(4))));
        assert_eq!(read("TOOLBAR FOLD"), Some(Ok(Entry::Bar(Mode::Folded))));
        assert_eq!(read("TOOLBAR OPEN"), Some(Ok(Entry::Bar(Mode::Open))));
        // Not the toolbar's: left for the other entries.
        assert_eq!(read("HEADING 270 UAL1"), None);
        assert_eq!(read("FILTER 078 250"), None);
        assert_eq!(read(""), None);
    }

    // REQ: OA-UI-040
    #[test]
    fn an_entry_out_of_range_or_incomplete_is_refused_with_its_reason() {
        for line in ["RANGE", "RANGE 4", "RANGE 251", "RANGE 9X", "RANGE 60 90"] {
            let got = read(line).unwrap();
            assert!(got.is_err(), "{line}");
        }
        assert_eq!(
            read("RANGE 251").unwrap().unwrap_err(),
            "RANGE TAKES ONE NUMBER, 5 TO 250 NM"
        );
        assert_eq!(read("MAP 0").unwrap().unwrap_err(), "MAP TAKES 1 TO 4");
        assert_eq!(read("MAP 5").unwrap().unwrap_err(), "MAP TAKES 1 TO 4");
        assert!(read("SHOW NOTHING").unwrap().is_err());
        assert!(read("SHOW").unwrap().is_err());
        assert_eq!(
            read("HIDE DATA").unwrap().unwrap_err(),
            "DATA CANNOT BE HIDDEN: SET ITS BRIGHTNESS"
        );
        // Below the floor, above full and off a step.
        for line in [
            "BRIGHT DATA 65",
            "BRIGHT DATA 105",
            "BRIGHT DATA 77",
            "BRIGHT DATA",
            "BRIGHT 80",
        ] {
            assert!(read(line).unwrap().is_err(), "{line}");
        }
        for line in ["VECTOR 3", "VECTOR 9", "VECTOR", "VECTOR 1 2"] {
            assert!(read(line).unwrap().is_err(), "{line}");
        }
        assert!(read("TOOLBAR SIDEWAYS").unwrap().is_err());
    }

    // REQ: OA-UI-040, OA-UI-042
    #[test]
    fn an_entry_sets_the_state_and_answers_in_words() {
        let mut s = ToolbarState::new(Mode::Open);
        assert_eq!(apply(&mut s, &Entry::Map(2)), "MAP 3 ENROUTE");
        assert_eq!(s.shown, [true, true, true, false]);
        assert_eq!(s.map_name(), "3 ENROUTE");
        assert_eq!(
            apply(&mut s, &Entry::Show(Target::Group(Group::Fixes), false)),
            "FIXES HIDDEN"
        );
        assert!(!s.group_shown(Group::Fixes));
        // A filter that departs from the map's own marks its name.
        assert_eq!(s.map_name(), "3 ENROUTE*");
        assert_eq!(
            apply(&mut s, &Entry::Show(Target::View(View::Response), false)),
            "RESPONSE HIDDEN"
        );
        assert!(!s.view_shown(View::Response));
        assert_eq!(
            apply(&mut s, &Entry::Bright(Group::Sector, 75)),
            "SECTOR BRIGHTNESS 75"
        );
        assert_eq!(s.bright(Group::Sector), 75);
        assert!(s.dimmed_map_groups());
        assert_eq!(apply(&mut s, &Entry::Vector(2)), "VECTOR 2 MIN");
        assert_eq!(s.vector_min, 2);
        assert_eq!(apply(&mut s, &Entry::Range(90)), "RANGE 90 NM");
        assert_eq!(apply(&mut s, &Entry::Bar(Mode::Folded)), "TOOLBAR FOLDED");
        assert_eq!(s.mode, Mode::Folded);
        // Data is always drawn.
        assert!(s.group_shown(Group::Data));
    }

    // REQ: OA-UI-041
    #[test]
    fn a_control_gives_the_line_a_keyboard_would_type_and_that_line_reads_back() {
        let mut s = ToolbarState::new(Mode::Open);
        let cases = [
            (Control::Master, "TOOLBAR FOLD"),
            (Control::RangeUp, "RANGE 90"),
            (Control::RangeDown, "RANGE 40"),
            (Control::Map, "MAP 2"),
            (Control::VectorUp, "VECTOR 1"),
            (Control::VectorDown, "VECTOR 0"),
            (Control::View(View::CaList), "HIDE CALIST"),
            (Control::Filter(Group::Airways), "HIDE AIRWAYS"),
            (Control::BrightUp(Group::Data), "BRIGHT DATA 100"),
            (Control::BrightDown(Group::Data), "BRIGHT DATA 95"),
        ];
        for (control, line) in cases {
            assert_eq!(control.line(&s, 60), line, "{control:?}");
            assert!(read(line).is_some_and(|r| r.is_ok()), "{line}");
        }
        s.mode = Mode::Folded;
        assert_eq!(Control::Master.line(&s, 60), "TOOLBAR OPEN");
        // The ends stop where the list does, and the floor holds.
        s.brightness[4] = BRIGHTNESS_FLOOR;
        assert_eq!(
            Control::BrightDown(Group::Data).line(&s, 60),
            "BRIGHT DATA 70"
        );
        assert_eq!(Control::RangeUp.line(&s, 250), "RANGE 250");
        assert_eq!(Control::RangeDown.line(&s, 20), "RANGE 20");
        assert_eq!(Control::RangeUp.line(&s, 61), "RANGE 90");
        assert_eq!(Control::RangeDown.line(&s, 61), "RANGE 60");
        s.vector_min = 8;
        assert_eq!(Control::VectorUp.line(&s, 60), "VECTOR 8");
        s.map = 3;
        assert_eq!(Control::Map.line(&s, 60), "MAP 1");
        s.shown[1] = false;
        assert_eq!(Control::Filter(Group::Airways).line(&s, 60), "SHOW AIRWAYS");
    }

    fn open_layout(width: i32, size: u8) -> Layout {
        layout(&ToolbarState::new(Mode::Open), 60, width, 120, size)
    }

    // REQ: OA-UI-039
    #[test]
    fn the_open_toolbar_holds_every_control_and_each_one_is_inside_the_band_and_clear_of_the_others(
    ) {
        let l = open_layout(960, 9);
        let seen: Vec<Control> = l.items.iter().filter_map(|i| i.control).collect();
        for control in [
            Control::Master,
            Control::RangeUp,
            Control::RangeDown,
            Control::Map,
            Control::VectorUp,
            Control::VectorDown,
        ] {
            assert!(seen.contains(&control), "{control:?}");
        }
        for v in View::ALL {
            assert!(seen.contains(&Control::View(v)), "{v:?}");
        }
        for g in Group::ALL {
            assert!(seen.contains(&Control::BrightUp(g)) && seen.contains(&Control::BrightDown(g)));
            assert_eq!(seen.contains(&Control::Filter(g)), g.is_map(), "{g:?}");
        }
        let band = l.band();
        for (n, a) in l.items.iter().enumerate() {
            assert!(
                a.rect[0] >= band[0]
                    && a.rect[2] <= band[2]
                    && a.rect[1] >= band[1]
                    && a.rect[3] <= band[3],
                "{a:?} in {band:?}"
            );
            for b in &l.items[n + 1..] {
                assert!(
                    !crate::core::flyout::overlaps(&a.rect, &b.rect),
                    "{a:?} and {b:?}"
                );
            }
        }
        assert_eq!(l.top, 120);
        assert!(l.height > 0 && l.height <= 2 * row_px(9) + EDGE_PX);
    }

    // REQ: OA-UI-039
    #[test]
    fn a_larger_text_flows_to_more_rows_and_no_control_leaves_the_frame() {
        let rows = |size: u8| open_layout(960, size).height;
        assert!(rows(9) < rows(14) && rows(14) <= rows(22));
        for size in [9u8, 12, 16, 22, 25] {
            let l = open_layout(960, size);
            for i in &l.items {
                assert!(i.rect[2] <= 960 && i.rect[0] >= 0, "size {size}: {i:?}");
            }
            // Every control is still there.
            assert!(
                l.items.iter().filter(|i| i.control.is_some()).count() == 23,
                "size {size}"
            );
        }
    }

    // REQ: OA-UI-039
    #[test]
    fn the_folded_toolbar_is_one_row_with_the_master_toggle_the_map_name_and_the_range() {
        let mut s = ToolbarState::new(Mode::Folded);
        s.map = 2;
        let l = layout(&s, 90, 960, 120, 9);
        assert_eq!(l.height, row_px(9) + EDGE_PX);
        let controls: Vec<_> = l.items.iter().filter_map(|i| i.control).collect();
        assert_eq!(controls, [Control::Master]);
        let text: Vec<&str> = l.items.iter().map(|i| i.text.as_str()).collect();
        assert!(
            text.contains(&"MAP 3 ENROUTE*") || text.contains(&"MAP 3 ENROUTE"),
            "{text:?}"
        );
        assert!(text.contains(&"RNG 90"), "{text:?}");
        // Off has no height and no items.
        let off = layout(&ToolbarState::new(Mode::Off), 60, 960, 120, 9);
        assert_eq!((off.height, off.items.len()), (0, 0));
        assert!(!off.contains(10, 125));
    }

    // REQ: OA-UI-039
    #[test]
    fn a_pointer_finds_the_control_under_it_and_a_miss_in_the_band_finds_none() {
        let l = open_layout(960, 9);
        let range_up = l
            .items
            .iter()
            .find(|i| i.control == Some(Control::RangeUp))
            .unwrap();
        let (x, y) = (
            (range_up.rect[0] + range_up.rect[2]) / 2,
            (range_up.rect[1] + range_up.rect[3]) / 2,
        );
        assert_eq!(l.hit(x, y), Some(Control::RangeUp));
        assert!(l.contains(x, y));
        // The corner of the band, left of the first box, is the band and no control.
        assert!(l.contains(0, l.top));
        assert_eq!(l.hit(0, l.top), None);
        // Under the band is the scope's.
        assert!(!l.contains(x, l.top + l.height));
    }

    // REQ: OA-UI-039
    #[test]
    fn the_band_is_drawn_inside_its_room_and_a_list_without_the_room_is_refused() {
        let l = open_layout(960, 9);
        let mut list = list_new(toolbar_caps()).unwrap();
        build_toolbar(&mut list, &l).unwrap();
        assert!(list.texts.x.len() >= 30);
        // Folded and the most text still fit the room it is given.
        for (mode, size) in [(Mode::Open, 25u8), (Mode::Open, 9), (Mode::Folded, 25)] {
            let l = layout(&ToolbarState::new(mode), 250, 960, 120, size);
            let mut list = list_new(toolbar_caps()).unwrap();
            build_toolbar(&mut list, &l).unwrap();
        }
        let mut small = list_new(ListCaps {
            texts: 2,
            ..toolbar_caps()
        })
        .unwrap();
        assert!(build_toolbar(&mut small, &l).is_err());
        // Off draws nothing.
        let mut none = list_new(toolbar_caps()).unwrap();
        build_toolbar(
            &mut none,
            &layout(&ToolbarState::new(Mode::Off), 60, 960, 120, 9),
        )
        .unwrap();
        assert!(none.texts.x.is_empty() && none.rects.x0.is_empty());
    }

    // REQ: OA-UI-043
    #[test]
    fn the_brightness_of_a_group_dims_its_own_entries_and_never_the_alert_colour() {
        let base = crate::core::eram::ERAM_PALETTE;
        let data = data_palette(&base, 80);
        for (n, (&old, &new)) in base.iter().zip(&data).enumerate() {
            let n = u8::try_from(n).unwrap();
            if DATA_ENTRIES.contains(&n) {
                assert_eq!(new, dim_colour(old, 80), "{n}");
            } else {
                assert_eq!(new, old, "{n}");
            }
        }
        let group = group_palette(&base, 70);
        assert_eq!(
            group[usize::from(palette::ALERT)],
            base[usize::from(palette::ALERT)]
        );
        assert_eq!(
            group[usize::from(palette::AIRWAY)],
            dim_colour(base[usize::from(palette::AIRWAY)], 70)
        );
        // Full brightness is the table as it is.
        assert_eq!(data_palette(&base, 100), base);
        assert_eq!(group_palette(&base, 100), base);
    }
}
