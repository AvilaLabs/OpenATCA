#![forbid(unsafe_code)]
#![cfg_attr(not(test), no_std)]
//! oa-pilot-sim: the simulated pilot of the web demo (OA-DEMO-008). Class: core (RULESET B1, B7).
//!
//! An aircraft that the controller clears leaves its recording and is flown by a [`Pilot`], one
//! fixed 1 s [`Pilot::step`] at a time, with the stated numbers of [`PARAMETERS`]. A clearance
//! ([`Clearance`]: a heading, a speed, an assigned altitude or `RESUME`) takes effect
//! [`RESPONSE_DELAY_MS`] after the entry and is read back as text ([`Readback`]). The pilot never
//! refuses a clearance it was given and never passes an assigned altitude: within
//! [`CAPTURE_FT`] of it the aircraft is placed on it and levels. A speed the aircraft cannot fly
//! is flown at the nearest limit and the readback says so.
//!
//! It is a demonstration model, not a type-specific performance model: no wind, no indicated or
//! Mach speed (the ground speed is the speed), the same numbers for every aircraft. Every number
//! is in [`PARAMETERS`] with its source or the words "demo assumption". There is no clock, no
//! file, no random number and no allocation: the state after a list of clearances is the same on
//! every host, so a session replays from its input log. Only `+ - * /` and the geodesic of
//! `oa-geo` are used on floating point values (RULESET B8).

// RULESET B10: the pilot model also supports the audited browser target.
#[cfg(not(any(
    target_pointer_width = "64",
    all(
        target_arch = "wasm32",
        target_pointer_width = "32",
        target_os = "unknown",
        target_vendor = "unknown"
    )
)))]
compile_error!("core supports native64 and audited wasm32-unknown-unknown only");

use core::fmt;
use oa_geo::{Ellipsoid, LatLon};

/// One number of the model, with where it comes from.
#[derive(Clone, Copy, Debug, PartialEq)]
// A7.2: cold struct, one table.
pub struct Parameter {
    pub name: &'static str,
    pub value: f64,
    pub unit: &'static str,
    pub source: &'static str,
}

/// The seconds between the entry and the pilot acting on it, as milliseconds.
pub const RESPONSE_DELAY_MS: i64 = 5_000;
/// The length of one step.
pub const STEP_MS: i64 = 1_000;
/// Clearances waiting for their delay to pass, at most.
pub const MAX_PENDING: usize = 4;
/// Readbacks one step can produce: every waiting clearance and one more. That one is the level-off or
/// an `UNABLE`, and both can come only when the altitude clearance among the waiting ones is the
/// level-off's own and says nothing: an `UNABLE` is said at a pilot's first step, before an earlier
/// clearance can have set an altitude.
pub const MAX_READBACKS: usize = MAX_PENDING + 1;
/// Standard gravity, metres per second squared.
pub const STANDARD_GRAVITY_MS2: f64 = 9.806_65;
/// Tangent of the 25 degree bank of the turn model.
pub const BANK_TAN: f64 = 0.466_307_658_154_998_6;
/// Degrees per radian.
const DEG_PER_RAD: f64 = 57.295_779_513_082_32;
/// The most a turn is made, degrees per second.
pub const TURN_RATE_CAP_DEG_S: f64 = 3.0;
/// Climb rate below [`CLIMB_SLOW_FROM_FT`], feet per minute.
pub const CLIMB_FPM: i32 = 2_000;
/// Climb rate from [`CLIMB_SLOW_FROM_FT`] up, feet per minute.
pub const CLIMB_HIGH_FPM: i32 = 1_500;
/// The altitude (FL240) from which the slower climb applies, feet.
pub const CLIMB_SLOW_FROM_FT: i32 = 24_000;
/// Descent rate, feet per minute.
pub const DESCENT_FPM: i32 = 1_500;
/// Descent rate in the last [`DESCENT_LAST_FT`] before the assigned altitude, feet per minute.
pub const DESCENT_LAST_FPM: i32 = 1_000;
/// The distance above the assigned altitude from which the slow descent applies, feet.
pub const DESCENT_LAST_FT: i32 = 1_000;
/// Within this many feet of the assigned altitude the aircraft is placed on it and levels.
pub const CAPTURE_FT: i32 = 100;
/// Speed change, tenths of a knot per second (1 kt per second).
pub const ACCEL_DKT_S: i32 = 10;
/// The lowest speed flown, tenths of a knot.
pub const SPEED_MIN_DKT: i32 = 1_600;
/// The highest speed flown, tenths of a knot.
pub const SPEED_MAX_DKT: i32 = 3_400;
/// The highest speed flown below [`SPEED_LIMIT_ALT_FT`], tenths of a knot.
pub const SPEED_MAX_LOW_DKT: i32 = 2_500;
/// The altitude below which [`SPEED_MAX_LOW_DKT`] applies, feet.
pub const SPEED_LIMIT_ALT_FT: i32 = 10_000;

/// Feet are kept in sixtieths so that a climb in feet per minute is a whole number per second.
const UNITS_PER_FT: i64 = 60;
/// The range of a position, in 1e-7 degree.
const LAT_MIN_E7: i32 = -900_000_000;
const LAT_MAX_E7: i32 = 900_000_000;
const LON_MIN_E7: i64 = -1_800_000_000;
const LON_MAX_E7: i64 = 1_800_000_000;
/// A full turn of longitude, in 1e-7 degree.
const FULL_TURN_E7: i64 = 3_600_000_000;
const MS_PER_KT_DKT: f64 = 0.1 * 1852.0 / 3600.0;

/// The model's numbers; the first column of the about panel.
pub const PARAMETERS: [Parameter; 16] = [
    Parameter {
        name: "response delay",
        value: 5.0,
        unit: "s",
        source: "demo assumption",
    },
    Parameter {
        name: "standard gravity",
        value: STANDARD_GRAVITY_MS2,
        unit: "m/s^2",
        source: "CGPM 1901 conventional value",
    },
    Parameter {
        name: "bank angle of a turn",
        value: 25.0,
        unit: "deg",
        source: "demo assumption",
    },
    Parameter {
        name: "turn rate limit",
        value: TURN_RATE_CAP_DEG_S,
        unit: "deg/s",
        source: "standard-rate turn, FAA AIM",
    },
    Parameter {
        name: "climb rate below FL240",
        value: CLIMB_FPM as f64,
        unit: "ft/min",
        source: "demo assumption",
    },
    Parameter {
        name: "climb rate from FL240",
        value: CLIMB_HIGH_FPM as f64,
        unit: "ft/min",
        source: "demo assumption",
    },
    Parameter {
        name: "descent rate",
        value: DESCENT_FPM as f64,
        unit: "ft/min",
        source: "demo assumption",
    },
    Parameter {
        name: "descent rate in the last 1,000 ft",
        value: DESCENT_LAST_FPM as f64,
        unit: "ft/min",
        source: "demo assumption",
    },
    Parameter {
        name: "slow descent from",
        value: DESCENT_LAST_FT as f64,
        unit: "ft above",
        source: "demo assumption",
    },
    Parameter {
        name: "level-off capture",
        value: CAPTURE_FT as f64,
        unit: "ft",
        source: "demo assumption",
    },
    Parameter {
        name: "acceleration",
        value: 1.0,
        unit: "kt/s",
        source: "demo assumption",
    },
    Parameter {
        name: "lowest speed",
        value: 160.0,
        unit: "kt",
        source: "demo assumption",
    },
    Parameter {
        name: "highest speed",
        value: 340.0,
        unit: "kt",
        source: "demo assumption (a 737-800 maximum operating speed, WEB_DEMO.md)",
    },
    Parameter {
        name: "highest speed below 10,000 ft",
        value: 250.0,
        unit: "kt",
        source: "14 CFR 91.117(a)",
    },
    Parameter {
        name: "altitude of that limit",
        value: SPEED_LIMIT_ALT_FT as f64,
        unit: "ft",
        source: "14 CFR 91.117(a)",
    },
    Parameter {
        name: "altitude of the slower climb",
        value: CLIMB_SLOW_FROM_FT as f64,
        unit: "ft",
        source: "demo assumption",
    },
];

/// What the controller told the pilot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, one per entry.
pub enum Clearance {
    /// Fly this heading, degrees true, 0 to 359 (360 is written 0).
    Heading(u16),
    /// Fly this speed, knots.
    Speed(u16),
    /// Climb or descend to this altitude and level off, feet.
    Altitude(i32),
    /// Fly the present heading.
    Resume,
}

/// Why a clearance was not taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The altitude is outside the sector's floor and ceiling.
    AltitudeOutsideSector,
    /// The heading is not 0 to 359.
    HeadingOutOfRange,
    /// The speed is zero.
    SpeedOutOfRange,
    /// [`MAX_PENDING`] clearances are already waiting.
    Busy,
}

impl Refusal {
    /// The words shown after `REFUSED: `.
    pub const fn text(self) -> &'static str {
        match self {
            Self::AltitudeOutsideSector => "ALTITUDE OUTSIDE THE SECTOR",
            Self::HeadingOutOfRange => "HEADING OUT OF RANGE",
            Self::SpeedOutOfRange => "SPEED OUT OF RANGE",
            Self::Busy => "PILOT BUSY",
        }
    }
}

/// Whether a speed was flown as asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpeedLimit {
    AsAsked,
    Minimum,
    Maximum,
}

/// What the pilot says back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, one per readback.
pub enum Readback {
    Heading(u16),
    Speed {
        kt: u16,
        limit: SpeedLimit,
    },
    Climbing(i32),
    Descending(i32),
    Level(i32),
    PresentHeading,
    /// The pilot cannot place the aircraft where its heading and speed lead it.
    Unable,
}

/// The longest readback line, bytes: an eight character callsign and the longest words.
pub const MAX_READBACK_BYTES: usize = 48;

/// A readback written as text, in a fixed buffer. A line that would not fit is cut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, one per readback.
pub struct ReadbackText {
    bytes: [u8; MAX_READBACK_BYTES],
    len: usize,
}

impl ReadbackText {
    /// The line, for example `DAL530 DESCENDING 11000`.
    pub fn as_str(&self) -> &str {
        self.bytes
            .get(..self.len)
            .and_then(|b| core::str::from_utf8(b).ok())
            .unwrap_or("")
    }
}

impl fmt::Write for ReadbackText {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for byte in s.bytes() {
            match self.bytes.get_mut(self.len) {
                Some(slot) => {
                    *slot = byte;
                    self.len += 1;
                }
                None => return Err(fmt::Error),
            }
        }
        Ok(())
    }
}

impl Readback {
    /// The readback as the pilot says it, for example `DAL530 DESCENDING 11000`. The callsign is
    /// ASCII; a line longer than [`MAX_READBACK_BYTES`] is cut.
    pub fn text(&self, callsign: &str) -> ReadbackText {
        use fmt::Write;
        let mut out = ReadbackText {
            bytes: [0; MAX_READBACK_BYTES],
            len: 0,
        };
        let _ = out.write_str(callsign);
        let _ = match *self {
            Self::Heading(d) => write!(out, " HEADING {:03}", if d == 0 { 360 } else { d }),
            Self::Speed { kt, limit } => {
                let _ = write!(out, " SPEED {kt}");
                match limit {
                    SpeedLimit::AsAsked => Ok(()),
                    SpeedLimit::Minimum => out.write_str(" MINIMUM"),
                    SpeedLimit::Maximum => out.write_str(" MAXIMUM"),
                }
            }
            Self::Climbing(ft) => write!(out, " CLIMBING {ft}"),
            Self::Descending(ft) => write!(out, " DESCENDING {ft}"),
            Self::Level(ft) => write!(out, " LEVEL {ft}"),
            Self::PresentHeading => out.write_str(" PRESENT HEADING"),
            Self::Unable => out.write_str(" UNABLE"),
        };
        out
    }
}

/// The readbacks one step produced, in the order they happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, one per step.
pub struct Readbacks {
    items: [Option<Readback>; MAX_READBACKS],
    len: usize,
}

impl Readbacks {
    const EMPTY: Self = Self {
        items: [None; MAX_READBACKS],
        len: 0,
    };

    fn push(&mut self, readback: Readback) {
        if let Some(slot) = self.items.get_mut(self.len) {
            *slot = Some(readback);
            self.len += 1;
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn iter(&self) -> impl Iterator<Item = &Readback> {
        self.items.iter().take(self.len).flatten()
    }
}

/// Where an aircraft is, as the tracker is told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, one per step per aircraft.
pub struct Fix {
    pub at_ms: i64,
    pub lat_e7: i32,
    pub lon_e7: i32,
    pub altitude_ft: i32,
    pub ground_speed_dkt: u16,
    pub track_ddeg: u16,
    pub vertical_rate_fpm: i32,
}

/// An aircraft as it leaves its recording.
pub type Start = Fix;

/// The sector's altitude limits, feet, as the screen states them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sector {
    pub floor_ft: i32,
    pub ceiling_ft: i32,
}

/// One simulated pilot and the aircraft it flies.
#[derive(Clone, Debug)]
// A7.2: one per cleared aircraft, at most 128.
pub struct Pilot {
    ellipsoid: Ellipsoid,
    sector: Sector,
    at_ms: i64,
    lat_e7: i32,
    lon_e7: i32,
    heading_deg: f64,
    gs_dkt: i32,
    alt_units: i64,
    vrate_fpm: i32,
    coast_fpm: i32,
    coast_until_ms: i64,
    heading_target: Option<u16>,
    speed_target_dkt: Option<i32>,
    alt_target_ft: Option<i32>,
    pending: [(i64, Clearance); MAX_PENDING],
    pending_len: usize,
    /// The lowest and highest altitude the recorded vertical rate may coast to, in sixtieths of a foot:
    /// the sector's, widened to hold the altitude the aircraft started from.
    coast_low: i64,
    coast_high: i64,
    /// True while the last step could not place the aircraft and the pilot has said so.
    unable: bool,
}

/// The turn rate at a ground speed, degrees per second: the rate of a 25 degree bank, at most
/// [`TURN_RATE_CAP_DEG_S`]. A speed of zero or less turns at the cap.
pub fn turn_rate_deg_s(gs_dkt: i32) -> f64 {
    if gs_dkt <= 0 {
        return TURN_RATE_CAP_DEG_S;
    }
    let rate = STANDARD_GRAVITY_MS2 * BANK_TAN / (f64::from(gs_dkt) * MS_PER_KT_DKT) * DEG_PER_RAD;
    // `min_f64` and not a comparison: at the cap both arms are the same number.
    oa_math::min_f64(rate, TURN_RATE_CAP_DEG_S)
}

/// The highest speed flown at an altitude, tenths of a knot.
pub const fn speed_ceiling_dkt(altitude_ft: i32) -> i32 {
    if altitude_ft < SPEED_LIMIT_ALT_FT {
        SPEED_MAX_LOW_DKT
    } else {
        SPEED_MAX_DKT
    }
}

/// The climb or descent rate, feet per minute (positive), from the altitude `alt_ft` toward a
/// target `remaining_ft` away (positive up).
pub const fn vertical_rate_fpm(alt_ft: i32, remaining_ft: i32) -> i32 {
    if remaining_ft > 0 {
        if alt_ft < CLIMB_SLOW_FROM_FT {
            CLIMB_FPM
        } else {
            CLIMB_HIGH_FPM
        }
    } else if -remaining_ft <= DESCENT_LAST_FT {
        DESCENT_LAST_FPM
    } else {
        DESCENT_FPM
    }
}

/// A heading difference in (-360, 360) as one in (-180, 180]: 180 stays 180 and -180 becomes 180,
/// so a turn straight behind is to the right. No loop: the inputs are two headings.
fn wrap_180(delta: f64) -> f64 {
    if delta > 180.0 {
        delta - 360.0
    } else if delta <= -180.0 {
        delta + 360.0
    } else {
        delta
    }
}

/// A heading in (-360, 720) as one in [0, 360).
fn wrap_360(heading: f64) -> f64 {
    let wrapped = if heading >= 360.0 {
        heading - 360.0
    } else if heading < 0.0 {
        heading + 360.0
    } else {
        heading
    };
    // A heading a hair below zero plus 360 rounds to 360.0, which is north and is written 0.
    if wrapped >= 360.0 {
        0.0
    } else {
        wrapped
    }
}

fn round_e7(degrees: f64) -> i32 {
    let scaled = degrees * 1e7;
    (if scaled >= 0.0 {
        scaled + 0.5
    } else {
        scaled - 0.5
    }) as i32
}

impl Pilot {
    /// Takes an aircraft off its recording. Until the first clearance has taken effect, but for no
    /// more than [`RESPONSE_DELAY_MS`], it keeps its recorded vertical rate; after that it flies
    /// level unless it has an assigned altitude.
    pub fn new(start: Start, sector: Sector) -> Self {
        let alt_units = i64::from(start.altitude_ft) * UNITS_PER_FT;
        Self {
            ellipsoid: oa_geo::wgs84(),
            sector,
            at_ms: start.at_ms,
            lat_e7: start.lat_e7,
            lon_e7: start.lon_e7,
            heading_deg: f64::from(start.track_ddeg % 3_600) * 0.1,
            gs_dkt: i32::from(start.ground_speed_dkt),
            alt_units,
            vrate_fpm: start.vertical_rate_fpm,
            coast_fpm: start.vertical_rate_fpm,
            coast_until_ms: start
                .at_ms
                .checked_add(RESPONSE_DELAY_MS)
                .unwrap_or(i64::MAX),
            heading_target: None,
            speed_target_dkt: None,
            alt_target_ft: None,
            pending: [(0, Clearance::Resume); MAX_PENDING],
            pending_len: 0,
            // The coast never moves the aircraft to the sector's edge from outside it: it stops where
            // it is.
            coast_low: core::cmp::min(i64::from(sector.floor_ft) * UNITS_PER_FT, alt_units),
            coast_high: core::cmp::max(i64::from(sector.ceiling_ft) * UNITS_PER_FT, alt_units),
            unable: false,
        }
    }

    /// Takes a clearance given at `now_ms`; the pilot acts on it [`RESPONSE_DELAY_MS`] later.
    pub fn clear(&mut self, clearance: Clearance, now_ms: i64) -> Result<(), Refusal> {
        match clearance {
            Clearance::Heading(d) if d >= 360 => return Err(Refusal::HeadingOutOfRange),
            Clearance::Speed(0) => return Err(Refusal::SpeedOutOfRange),
            Clearance::Altitude(ft) if ft < self.sector.floor_ft || ft > self.sector.ceiling_ft => {
                return Err(Refusal::AltitudeOutsideSector)
            }
            _ => {}
        }
        let due = now_ms.saturating_add(RESPONSE_DELAY_MS);
        match self.pending.get_mut(self.pending_len) {
            Some(slot) => {
                *slot = (due, clearance);
                self.pending_len += 1;
                Ok(())
            }
            None => Err(Refusal::Busy),
        }
    }

    /// The aircraft as it is now.
    pub fn fix(&self) -> Fix {
        let tenths = self.heading_deg * 10.0 + 0.5;
        Fix {
            at_ms: self.at_ms,
            lat_e7: self.lat_e7,
            lon_e7: self.lon_e7,
            altitude_ft: self.altitude_ft(),
            ground_speed_dkt: u16::try_from(self.gs_dkt.max(0)).unwrap_or(u16::MAX),
            track_ddeg: (tenths as u32 % 3_600) as u16,
            vertical_rate_fpm: self.vrate_fpm,
        }
    }

    fn altitude_ft(&self) -> i32 {
        let ft = i64::div_euclid(self.alt_units + UNITS_PER_FT / 2, UNITS_PER_FT);
        i32::try_from(ft).unwrap_or(i32::MAX)
    }

    /// Flies one second: the clearances whose delay has passed take effect, then the aircraft
    /// turns, changes speed and level and moves. Returns where it is and what the pilot said.
    pub fn step(&mut self) -> (Fix, Readbacks) {
        self.at_ms = self.at_ms.saturating_add(STEP_MS);
        let mut said = Readbacks::EMPTY;
        // At most every waiting clearance; the bound keeps the loop finite whatever the state.
        for _ in 0..MAX_PENDING {
            let Some(&(due, clearance)) = self.pending.first() else {
                break;
            };
            if self.pending_len == 0 || due > self.at_ms {
                break;
            }
            self.pending.rotate_left(1);
            self.pending_len -= 1;
            self.apply(clearance, &mut said);
        }
        self.turn();
        self.change_speed();
        self.change_level(&mut said);
        self.advance(&mut said);
        (self.fix(), said)
    }

    fn apply(&mut self, clearance: Clearance, said: &mut Readbacks) {
        match clearance {
            Clearance::Heading(d) => {
                self.heading_target = Some(d);
                said.push(Readback::Heading(d));
            }
            Clearance::Resume => {
                self.heading_target = None;
                said.push(Readback::PresentHeading);
            }
            Clearance::Speed(kt) => {
                let asked = i32::from(kt) * 10;
                let ceiling = speed_ceiling_dkt(self.altitude_ft());
                let (flown, limit) = if asked < SPEED_MIN_DKT {
                    (SPEED_MIN_DKT, SpeedLimit::Minimum)
                } else if asked > ceiling {
                    (ceiling, SpeedLimit::Maximum)
                } else {
                    (asked, SpeedLimit::AsAsked)
                };
                // The aircraft flies the speed the readback says, not the one asked for.
                self.speed_target_dkt = Some(flown);
                said.push(Readback::Speed {
                    kt: u16::try_from(flown / 10).unwrap_or(u16::MAX),
                    limit,
                });
            }
            Clearance::Altitude(ft) => {
                self.alt_target_ft = Some(ft);
                let remaining = i64::from(ft) * UNITS_PER_FT - self.alt_units;
                let capture = i64::from(CAPTURE_FT) * UNITS_PER_FT;
                if remaining > capture {
                    said.push(Readback::Climbing(ft));
                } else if remaining < -capture {
                    said.push(Readback::Descending(ft));
                }
            }
        }
    }

    fn turn(&mut self) {
        let Some(target) = self.heading_target else {
            return;
        };
        let rate = turn_rate_deg_s(self.gs_dkt);
        let delta = wrap_180(f64::from(target) - self.heading_deg);
        if delta.abs() <= rate {
            self.heading_deg = f64::from(target);
            self.heading_target = None;
        } else {
            // `delta` is not zero here: its size is more than the rate, which is more than zero.
            let step = if oa_math::is_sign_negative_canon_f64(delta) {
                -rate
            } else {
                rate
            };
            self.heading_deg = wrap_360(self.heading_deg + step);
        }
    }

    fn change_speed(&mut self) {
        let Some(asked) = self.speed_target_dkt else {
            return;
        };
        let goal = asked.clamp(SPEED_MIN_DKT, speed_ceiling_dkt(self.altitude_ft()));
        let gap = goal - self.gs_dkt;
        self.gs_dkt += gap.clamp(-ACCEL_DKT_S, ACCEL_DKT_S);
    }

    fn change_level(&mut self, said: &mut Readbacks) {
        if let Some(target) = self.alt_target_ft {
            let goal = i64::from(target) * UNITS_PER_FT;
            let remaining = goal - self.alt_units;
            if remaining.abs() <= i64::from(CAPTURE_FT) * UNITS_PER_FT {
                self.alt_units = goal;
                self.vrate_fpm = 0;
                self.alt_target_ft = None;
                self.coast_until_ms = i64::MIN;
                said.push(Readback::Level(target));
                return;
            }
            let remaining_ft = i32::try_from(remaining / UNITS_PER_FT).unwrap_or(0);
            let rate = vertical_rate_fpm(self.altitude_ft(), remaining_ft);
            // `remaining` is not zero here (its size is more than the capture): its sign is 1 or -1, and 1 is a climb.
            let signed = match i64::signum(remaining) {
                1 => rate,
                _ => -rate,
            };
            self.alt_units += i64::from(signed);
            self.vrate_fpm = signed;
        } else if self.at_ms <= self.coast_until_ms && self.coast_fpm != 0 {
            let moved = self.alt_units + i64::from(self.coast_fpm);
            if moved < self.coast_low || moved > self.coast_high {
                self.alt_units = moved.clamp(self.coast_low, self.coast_high);
                self.coast_fpm = 0;
                self.vrate_fpm = 0;
            } else {
                self.alt_units = moved;
            }
        } else {
            self.vrate_fpm = 0;
        }
    }

    /// Moves the aircraft along its heading. When the position cannot be flown from (the geodesic
    /// refuses it) the pilot says `UNABLE` once, puts the aircraft back inside the valid range of
    /// positions (a latitude at its limit, a longitude on the same meridian) and flies on along the same heading: the aircraft is never left standing.
    fn advance(&mut self, said: &mut Readbacks) {
        let metres = f64::from(self.gs_dkt) * MS_PER_KT_DKT;
        if self.fly_on(metres) {
            self.unable = false;
            return;
        }
        if !self.unable {
            self.unable = true;
            said.push(Readback::Unable);
        }
        self.lat_e7 = self.lat_e7.clamp(LAT_MIN_E7, LAT_MAX_E7);
        // A longitude past the range is the same meridian turned once round the world; no i32 is more
        // than one turn out.
        let lon = i64::from(self.lon_e7);
        let wrapped = if (LON_MIN_E7..=LON_MAX_E7).contains(&lon) {
            lon
        } else {
            lon - i64::signum(lon) * FULL_TURN_E7
        };
        self.lon_e7 = i32::try_from(wrapped).unwrap_or(0);
        self.fly_on(metres);
    }

    /// Flies `metres` along the heading from the present position; false when the geodesic refuses.
    fn fly_on(&mut self, metres: f64) -> bool {
        let from = LatLon::new(f64::from(self.lat_e7) * 1e-7, f64::from(self.lon_e7) * 1e-7);
        let Ok(from) = from else {
            return false;
        };
        let Ok(to) = self.ellipsoid.direct(from, self.heading_deg, metres) else {
            return false;
        };
        self.lat_e7 = round_e7(to.position.lat());
        self.lon_e7 = round_e7(to.position.lon());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{wrap_180, wrap_360};

    // REQ: OA-DEMO-008
    #[test]
    fn a_difference_of_headings_wraps_into_minus_180_exclusive_to_180_inclusive() {
        assert_eq!(wrap_180(180.0), 180.0);
        assert_eq!(wrap_180(-180.0), 180.0);
        assert_eq!(wrap_180(180.5), -179.5);
        assert_eq!(wrap_180(-180.5), 179.5);
        assert_eq!(wrap_180(179.5), 179.5);
        assert_eq!(wrap_180(-179.5), -179.5);
        assert_eq!(wrap_180(0.0), 0.0);
        assert_eq!(wrap_180(359.0), -1.0);
        assert_eq!(wrap_180(-359.0), 1.0);
        assert_eq!(wrap_180(-270.0), 90.0);
        assert_eq!(wrap_180(270.0), -90.0);
    }

    // REQ: OA-DEMO-008
    #[test]
    fn a_heading_wraps_into_zero_inclusive_to_360_exclusive() {
        assert_eq!(wrap_360(360.0), 0.0);
        assert_eq!(wrap_360(0.0), 0.0);
        assert_eq!(wrap_360(359.5), 359.5);
        assert_eq!(wrap_360(363.0), 3.0);
        assert_eq!(wrap_360(-0.5), 359.5);
        assert_eq!(wrap_360(-3.0), 357.0);
        assert_eq!(wrap_360(1.0), 1.0);
        // Zero of either sign is left as it is.
        assert_eq!(wrap_360(0.0).to_bits(), 0.0f64.to_bits());
        assert_eq!(wrap_360(-0.0).to_bits(), (-0.0f64).to_bits());
        assert_eq!(wrap_360(719.0), 359.0);
        // A hair below zero plus 360 rounds to 360.0, which is written 0; one step more is still below 360.
        assert_eq!(wrap_360(2.999_999_999_999_999_6 - 3.0), 0.0);
        assert_eq!(wrap_360(-2.842_170_943_040_401e-14), 0.0);
        assert_eq!(wrap_360(-2.9e-14), 360.0 - 5.684_341_886_080_802e-14);
        let below = 360.0 - 5.684_341_886_080_802e-14;
        assert!(below < 360.0);
        assert_eq!(wrap_360(-5.684_341_886_080_802e-14), below);
    }
}
