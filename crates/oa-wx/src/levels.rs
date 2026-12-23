//! The precipitation levels a controller reads, from reflectivity. Pure.
//!
//! **What the FAA says.** Pilot/Controller Glossary, "WEATHER RADAR PRECIPITATION INTENSITY", and
//! the same list in the AIM, 7-1-12: "LIGHT (< 26 dBZ)", "MODERATE (26 to 40 dBZ)", "HEAVY (> 40 to
//! 50 dBZ)", "EXTREME (> 50 dBZ)". JO 7110.65BB 2-6-4e, for a terminal scope: "In STARS, correlate
//! precipitation descriptors from subparagraph d as follows: 1. Level 1 = LIGHT; 2. Level 2 =
//! MODERATE; 3. Levels 3 and 4 = HEAVY; 4. Levels 5 and 6 = EXTREME". 2-6-4d note: "Light
//! precipitation is not displayed in ERAM"; the AIM says the same of the Weather and Radar
//! Processor: "En route ATC radar's Weather and Radar Processor (WARP) does not display light
//! precipitation intensity".
//!
//! **What is ours.** The four bands give the boundaries between levels 1 and 2 (26), 2 and 3 (40)
//! and 4 and 5 (50). They do not say where level 3 ends and level 4 begins inside HEAVY, nor where
//! level 5 ends and level 6 begins inside EXTREME, nor where level 1 starts. Those three are ours:
//! 46 and 57 dBZ, and 18 dBZ for the floor. To our recollection they are the boundaries of the
//! National Weather Service video integrator and processor levels; we do not hold that document,
//! so the figures are marked as ours and unsourced (OA-WX-005). A boundary value belongs
//! to the lower level where the FAA text says "to" (26 to 40 is MODERATE at 26.0 and at 40.0) and
//! the band above begins past it.
//!
//! The en route scope shows the three descriptors above light, as ERAM and WARP are said to
//! (OA-WX-006): a point is drawn at the level of its descriptor, and the levels are numbered as
//! the terminal scope numbers them (2, 4 and 6: the lowest level of each descriptor's pair is the
//! one MODERATE, HEAVY and EXTREME start at). What ERAM itself draws is not public.

/// The lowest reflectivity that is a level at all, tenths of dBZ. Ours (see the module comment).
pub const FLOOR_TENTHS: i32 = 180;
/// Level 1 (LIGHT) ends below this: the FAA's "< 26 dBZ".
pub const MODERATE_FROM_TENTHS: i32 = 260;
/// Level 2 (MODERATE) ends at this, inclusive: the FAA's "26 to 40 dBZ".
pub const MODERATE_TO_TENTHS: i32 = 400;
/// Level 3 ends at this, inclusive. Ours: the FAA puts the 3 to 4 boundary somewhere inside
/// HEAVY (> 40 to 50 dBZ).
pub const LEVEL_3_TO_TENTHS: i32 = 460;
/// Level 4 (and HEAVY) ends at this, inclusive: the FAA's "> 40 to 50 dBZ".
pub const HEAVY_TO_TENTHS: i32 = 500;
/// Level 5 ends at this, inclusive. Ours: the FAA puts the 5 to 6 boundary somewhere inside
/// EXTREME (> 50 dBZ).
pub const LEVEL_5_TO_TENTHS: i32 = 570;

/// The level of a cell that is no weather at all but no coverage: the product has no value there
/// (its code -999), which is not clear sky. Not one of the six levels; the frame carries it as
/// level 7 (OA-WX-018).
pub const NO_COVERAGE_LEVEL: u8 = 7;

/// Which scope the levels are for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// An en route (ERAM) scope: MODERATE, HEAVY and EXTREME, as levels 2, 4 and 6.
    EnRoute,
    /// A terminal (STARS) scope: levels 1 to 6.
    Terminal,
}

/// The terminal level, 1 to 6, of a reflectivity in tenths of dBZ; 0 below the floor.
pub fn terminal_level(tenths: i32) -> u8 {
    match tenths {
        t if t < FLOOR_TENTHS => 0,
        t if t < MODERATE_FROM_TENTHS => 1,
        t if t <= MODERATE_TO_TENTHS => 2,
        t if t <= LEVEL_3_TO_TENTHS => 3,
        t if t <= HEAVY_TO_TENTHS => 4,
        t if t <= LEVEL_5_TO_TENTHS => 5,
        _ => 6,
    }
}

/// The en route level of a reflectivity: 0 for light and below (not displayed), 2 for MODERATE,
/// 4 for HEAVY and 6 for EXTREME.
pub fn en_route_level(tenths: i32) -> u8 {
    en_route_of(terminal_level(tenths))
}

/// The en route level of a terminal level. A higher one never gives a lower, so the highest level
/// of a block is found before or after.
pub(crate) fn en_route_of(terminal: u8) -> u8 {
    match terminal {
        0 | 1 => 0,
        2 => 2,
        3 | 4 => 4,
        _ => 6,
    }
}

/// The level of `tenths` on a scope of `mode`.
pub fn level_of(mode: Mode, tenths: i32) -> u8 {
    match mode {
        Mode::EnRoute => en_route_level(tenths),
        Mode::Terminal => terminal_level(tenths),
    }
}

/// The words of a level, as JO 7110.65BB 2-6-4e gives them for the terminal levels.
pub const fn descriptor(level: u8) -> &'static str {
    match level {
        1 => "LIGHT",
        2 => "MODERATE",
        3 | 4 => "HEAVY",
        5 | 6 => "EXTREME",
        _ => "NONE",
    }
}
