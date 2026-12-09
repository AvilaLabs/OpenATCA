//! Class: core (RULESET B1, B7). The failure drills of the web demo (OA-DEMO-016): the controller switches a
//! failure on and off, and the scope shows what the product's scope shows for it, with the product's own texts,
//! limits and step-down. A drill changes nothing the controller typed and nothing in the recording; with every
//! switch off, every frame and every digest is what it was without this file.
//!
//! * Feed. The surveillance feed stops: no report reaches the tracker, so its tracks coast and are dropped as
//!   the tracker does. The scope shows the product's feed line for the `TRACK` feed, slow from 2 s without a
//!   report and lost from 5 s (`feed_statuses_with_track_period` of `oa-regional-session` with its 1 s track
//!   period), and `oa_display::core::safety::frozen_line` once the newest track update is 5 s old
//!   (`DEFAULT_FROZEN_LIMIT_NS`).
//! * Tracker. The tracker refuses every report (`surveillance_inject_tracker_failure`), so the scope steps
//!   down to the raw picture of `OA-DSP-146`: the newest report of each address no older than 3 s as a bare
//!   symbol, no block, the notice `TRACKING FAILED - RAW POSITIONS ONLY` and the age of the newest report, and
//!   every net unavailable. After the switch is off the tracks come back once tracking has been healthy for 10
//!   frames in a row (`RECOVERY_FRAMES`).
//! * Conflict alert. The net reports itself unavailable as `ca_publish_refused` does, so the status line is
//!   the product's `CA UNAVAILABLE - REPORT TO TECHNICIAN` and no pair is listed or tagged, since none is
//!   evaluated. When the switch is off the net runs again at its next scan.
//!
//! The limits are copies of the product's, kept in `oa-regional-session` and `oa-scope-replay`, which cannot be
//! built for the browser; `tests/drills.rs` reads those sources and fails when one differs.

extern crate alloc;
use super::DemoEngine;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use oa_display::core::{
    list::{push_text, DisplayError, ListCaps, ALIGN_CENTRE},
    palette,
    safety::{feed_line, frozen_line, FeedState, FeedStatus, LAYER_BANNER},
    text::{text_new, text_str},
    traffic::{
        build_traffic_with_policy, targets_clear, targets_new, targets_push, Target, TargetSet,
        TrafficBlockDetail, TrafficBlockPolicy, TrafficGround, IDENT_UNKNOWN, NO_ALT, NO_IDENT,
        NO_REACQ, NO_U16, NO_VRATE,
    },
};
use oa_safety::net::{state_report, NetId, NetReport, Reason};
use oa_track_core::{output_clear, tracker_update, Measurement};

/// One failure the controller can switch on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drill {
    /// The surveillance feed is lost.
    Feed,
    /// The tracker fails and the scope steps down to raw positions.
    Tracker,
    /// Conflict alert is unavailable.
    ConflictAlert,
}

/// A log line that switches a drill on is this and the drill's word; one that switches it off has
/// [`END_WORD`] between them.
const LINE_PREFIX: &str = "DRILL ";
const END_WORD: &str = "END ";

impl Drill {
    const ALL: [Drill; 3] = [Drill::Feed, Drill::Tracker, Drill::ConflictAlert];

    /// The page's code of the drill: 1 feed, 2 tracker, 3 conflict alert.
    pub const fn code(self) -> u32 {
        match self {
            Drill::Feed => 1,
            Drill::Tracker => 2,
            Drill::ConflictAlert => 3,
        }
    }

    /// The drill of a page code.
    pub fn of_code(code: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|drill| drill.code() == code)
    }

    /// The word of the drill in its log lines.
    const fn word(self) -> &'static str {
        match self {
            Drill::Feed => "FEED",
            Drill::Tracker => "TRACKER",
            Drill::ConflictAlert => "CA",
        }
    }

    /// The bit of the drill in [`DemoEngine::drills`]: its code less one.
    const fn bit(self) -> u8 {
        1 << (self.code() - 1)
    }
}

/// The drill and the switch a log line names, or none when it names no drill.
pub fn parse_line(line: &str) -> Option<(Drill, bool)> {
    let rest = line.strip_prefix(LINE_PREFIX)?;
    let (word, on) = match rest.strip_prefix(END_WORD) {
        Some(word) => (word, false),
        None => (rest, true),
    };
    Drill::ALL
        .into_iter()
        .find(|drill| drill.word() == word)
        .map(|drill| (drill, on))
}

/// The log line that switches a drill on or off.
pub fn line_of(drill: Drill, on: bool) -> String {
    format!(
        "{LINE_PREFIX}{}{}",
        if on { "" } else { END_WORD },
        drill.word()
    )
}

/// Healthy frames in a row before the tracks come back (`RECOVERY_FRAMES` of `raw_fallback.rs`).
pub const RECOVERY_FRAMES: u32 = 10;
/// A report older than this is not in the raw picture (`RAW_STALE_CUTOFF_NS`), nanoseconds.
const RAW_STALE_CUTOFF_NS: i64 = 3_000_000_000;
/// The feed is slow after this many seconds without a report, and lost after this many, nanoseconds
/// (twice and five times the 1 s track period).
const FEED_SLOW_NS: i64 = 2_000_000_000;
const FEED_LOST_NS: i64 = 5_000_000_000;
/// The picture is frozen when the newest track update is this old (`DEFAULT_FROZEN_LIMIT_NS`).
const FROZEN_LIMIT_NS: i64 = 5_000_000_000;
/// The name of the surveillance feed of the product's feed list.
const FEED_NAME: [u8; 8] = *b"TRACK\0\0\0";
/// The notice of the raw picture (`RAW_FAILURE_BANNER`).
pub const RAW_FAILURE_BANNER: &str = "TRACKING FAILED - RAW POSITIONS ONLY";
/// The age line when no report has come (`raw_age_line`).
const RAW_NO_REPORT: &str = "NO POSITION REPORT RECEIVED";
/// The size of the notice of the raw picture, and of the line under it and of the feed lines, pixels.
const NOTICE_SIZE: u8 = 16;
const NOTICE_LINE_SIZE: u8 = 12;
/// The row where the notices start: 4 pixels under the top of the map area. The map
/// starts under the header band of the demo (`DEMO_HEADER_PX`, 182).
const NOTICE_TOP_PX: i32 = 186;
/// The pixels from the top of a notice line to the top of the next: its size and a gap that keeps the glyphs of
/// two lines apart.
const NOTICE_GAP_PX: i32 = 6;
/// The longest text the notices draw, bytes, for the display list's room.
const NOTICE_TEXT_BYTES: usize = 480;
/// Notices drawn at most: the raw notice and its age line, the feed line and the frozen line.
const NOTICE_TEXTS: usize = 4;

/// The room the notices and the raw picture's symbols take in the display list, over the traffic's own.
pub fn notice_caps() -> ListCaps {
    ListCaps {
        texts: NOTICE_TEXTS,
        text_bytes: NOTICE_TEXT_BYTES,
        lines: 0,
        rects: 0,
        circles: 0,
        polylines: 0,
        poly_vertices: 0,
    }
}

/// The state of the drills of one engine.
// A7.2: cold struct, one per engine.
pub(super) struct DrillState {
    /// The drills switched on, one bit each.
    mask: u8,
    /// The raw picture is in force.
    raw_active: bool,
    /// Healthy frames still to count before the tracks return.
    hold: u32,
    /// The time of the newest report the tracker took, nanoseconds.
    newest_update_ns: Option<i64>,
    /// The time of the newest report of each slot, offered to the tracker or not.
    raw_seen_ns: Vec<Option<i64>>,
    /// The targets of the raw picture.
    raw_set: TargetSet,
}

impl DrillState {
    pub(super) fn new(cap: usize) -> Result<Self, DisplayError> {
        Ok(Self {
            mask: 0,
            raw_active: false,
            hold: 0,
            newest_update_ns: None,
            raw_seen_ns: alloc::vec![None; cap],
            raw_set: targets_new(cap)?,
        })
    }

    fn on(&self, drill: Drill) -> bool {
        self.mask & drill.bit() != 0
    }
}

/// The raw picture's block policy: a symbol and nothing else, as `prepare_raw_scope` sets it.
fn symbol_only(address: u32) -> TrafficBlockPolicy {
    TrafficBlockPolicy {
        address,
        detail: TrafficBlockDetail::SymbolOnly,
        flight_callsign: None,
        ground: TrafficGround::NotReported,
        flight_plan_in_doubt: false,
        identity_claims: 0,
        assigned_ft: None,
        interim_ft: None,
        owner_unit: None,
    }
}

/// The state of the surveillance feed from the age of the newest report the tracker took, or none when it has
/// taken none: slow from [`FEED_SLOW_NS`] and lost from [`FEED_LOST_NS`], as the product's feed list says.
fn feed_state(age_ns: Option<i64>) -> FeedState {
    let Some(age) = age_ns else {
        return FeedState::NoMessageSeen;
    };
    let age_ms = u32::try_from(age / 1_000_000).unwrap_or(u32::MAX);
    if age >= FEED_LOST_NS {
        FeedState::Lost { age_ms }
    } else if age >= FEED_SLOW_NS {
        FeedState::Slow { age_ms }
    } else {
        FeedState::Live
    }
}

/// `NEWEST REPORT 1.2 S OLD`, or the line for no report at all.
fn raw_age_line(age_ns: Option<i64>) -> String {
    match age_ns {
        Some(age) => format!(
            "NEWEST REPORT {}.{} S OLD",
            age / 1_000_000_000,
            age / 100_000_000 % 10
        ),
        None => String::from(RAW_NO_REPORT),
    }
}

impl DemoEngine {
    /// Switches a drill on or off. A conflict-alert or tracker drill shows at once: the net's state is
    /// published now, and the raw picture is in force from the next frame drawn.
    pub fn set_drill(&mut self, drill: Drill, on: bool) {
        if on {
            self.drill.mask |= drill.bit();
        } else {
            self.drill.mask &= !drill.bit();
        }
        if on && drill == Drill::Tracker {
            self.drill.raw_active = true;
            self.drill.hold = RECOVERY_FRAMES;
        }
        self.publish_nets_down(self.current_ns);
    }

    /// The drills switched on, one bit each: bit 0 the feed, bit 1 the tracker, bit 2 conflict alert.
    pub fn drills(&self) -> u8 {
        self.drill.mask
    }

    /// Whether the scope is the raw picture: the tracker drill is on, or has ended and tracking has
    /// not yet been healthy for [`RECOVERY_FRAMES`] frames.
    pub fn raw_picture(&self) -> bool {
        self.drill.raw_active
    }

    /// Whether conflict alert runs: no drill takes it down and the scope is not the raw picture.
    pub(super) fn ca_running(&self) -> bool {
        !(self.drill.on(Drill::ConflictAlert) || self.drill.raw_active)
    }

    /// One tick of the tracker: counts a healthy frame toward the return of the tracks.
    pub(super) fn drill_tick(&mut self) {
        if self.drill.on(Drill::Tracker) {
            self.drill.hold = RECOVERY_FRAMES;
        } else if self.drill.raw_active {
            self.drill.hold = self.drill.hold.saturating_sub(1);
            self.drill.raw_active = self.drill.hold > 0;
        }
    }

    /// Offers a measurement to the tracker. False when the feed is lost and the report never came, so
    /// that the caller does not record it. The tracker drill drops the measurement, but the report is
    /// kept for the raw picture.
    pub(super) fn offer_to_tracker(
        &mut self,
        measurement: &Measurement,
        slot: u16,
        at_ns: i64,
    ) -> bool {
        if self.drill.on(Drill::Feed) {
            return false;
        }
        if let Some(seen) = self.drill.raw_seen_ns.get_mut(usize::from(slot)) {
            *seen = Some(at_ns);
        }
        if !self.drill.on(Drill::Tracker) {
            tracker_update(&mut self.tracker, measurement, &mut self.tracker_output);
            self.note_output_overflow();
            output_clear(&mut self.tracker_output);
            self.drill.newest_update_ns = Some(at_ns);
        }
        true
    }

    /// Publishes conflict alert as down for a scan and returns true when it must not run.
    pub(super) fn skip_ca_scan(&mut self, at_ns: i64) -> bool {
        if self.ca_running() {
            return false;
        }
        self.publish_nets_down(at_ns);
        true
    }

    /// Reports the net unavailable, as the product does for the drill that is on: `ca_publish_refused` for the
    /// conflict-alert drill, and in the raw picture the `Maintenance` report of `raw_picture_nets`.
    fn publish_nets_down(&mut self, at_ns: i64) {
        if self.drill.raw_active {
            let report = NetReport::Unavailable {
                reason: Reason::Maintenance,
            };
            // A report dated before the stored one is refused only when it is not worse, and this is the worst.
            let _ = state_report(
                &mut self.safety_states,
                NetId::ConflictAlert,
                report,
                at_ns,
                at_ns,
            );
        } else if self.drill.on(Drill::ConflictAlert) {
            oa_ca::ca_publish_refused(&mut self.safety_states, at_ns);
        } else {
            return;
        }
        self.counters.ca_open_alerts = 0;
    }

    /// Fills the targets of the raw picture: the newest report of each aircraft, no older than the cutoff.
    pub(super) fn fill_raw_targets(&mut self) {
        targets_clear(&mut self.drill.raw_set);
        let now = self.current_ns;
        let mut seen: Vec<(u32, i32, i32)> = Vec::new();
        for (ix, at) in self.drill.raw_seen_ns.iter().enumerate() {
            let fresh = at
                .and_then(|t| now.checked_sub(t))
                .is_some_and(|age| (0..=RAW_STALE_CUTOFF_NS).contains(&age));
            let report = self
                .histories
                .get(ix)
                .filter(|h| h.present && fresh)
                .filter(|_| {
                    self.exited_aircraft_mask & 1_u128.checked_shl(ix as u32).unwrap_or(0) == 0
                })
                .and_then(|h| {
                    let last = usize::from(h.len).checked_sub(1)?;
                    Some((h.address, *h.lat.get(last)?, *h.lon.get(last)?))
                });
            seen.extend(report);
        }
        seen.sort_unstable();
        seen.dedup_by_key(|row| row.0);
        for (addr, lat_e7, lon_e7) in seen {
            let target = Target {
                lat_e7,
                lon_e7,
                alt_ft: NO_ALT,
                addr,
                ident: NO_IDENT,
                ident_age_s: u32::MAX,
                ident_state: IDENT_UNKNOWN,
                r95_m: f32::NAN,
                trail: [(0, 0); oa_display::core::traffic::MAX_TRAIL],
                callsign: [0; 8],
                track_ddeg: NO_U16,
                gs_dkt: NO_U16,
                reacq_age_s: NO_REACQ,
                meas_age_s: 0,
                flags: 0,
                vrate_fpm: NO_VRATE,
                trail_len: 0,
            };
            if targets_push(&mut self.drill.raw_set, &target).is_ok() {
                self.target_positions.push((lat_e7, lon_e7));
                self.target_alts.push(NO_ALT);
            }
        }
    }

    /// Draws the raw picture's symbols, bare, when the scope is the raw picture.
    pub(super) fn draw_raw_picture(&mut self) -> Result<(), DisplayError> {
        if !self.drill.raw_active {
            return Ok(());
        }
        let columns = oa_display::core::traffic::targets_columns(&self.drill.raw_set);
        let policies: Vec<TrafficBlockPolicy> =
            columns.addr.iter().map(|&a| symbol_only(a)).collect();
        let style = self.demo_style();
        build_traffic_with_policy(
            &mut self.display_list,
            &self.projection,
            &self.ellipsoid,
            &self.drill.raw_set,
            &style,
            Some(&policies),
        )?;
        Ok(())
    }

    /// Draws the notices of the drills in force: the raw picture's two lines, the feed's line and the frozen
    /// picture's, in the alert colour at the top of the map, each under the one before.
    pub(super) fn draw_drill_notices(&mut self) -> Result<(), DisplayError> {
        let now = self.current_ns;
        let percent = self.text_percent;
        let mut lines: Vec<(String, u8)> = Vec::new();
        if self.drill.raw_active {
            let newest = self.drill.raw_seen_ns.iter().flatten().max().copied();
            lines.push((
                String::from(RAW_FAILURE_BANNER),
                super::textsize::scaled(percent, NOTICE_SIZE),
            ));
            lines.push((
                raw_age_line(newest.and_then(|t| now.checked_sub(t))),
                super::textsize::scaled(percent, NOTICE_LINE_SIZE),
            ));
        }
        if self.drill.on(Drill::Feed) {
            let age = self
                .drill
                .newest_update_ns
                .map(|t| now.saturating_sub(t).max(0));
            let mut text = text_new();
            feed_line(
                &mut text,
                &FeedStatus {
                    name: FEED_NAME,
                    state: feed_state(age),
                },
            );
            if !text_str(&text).is_empty() {
                lines.push((
                    String::from(text_str(&text)),
                    super::textsize::scaled(percent, NOTICE_LINE_SIZE),
                ));
            }
            if age.is_none_or(|a| a >= FROZEN_LIMIT_NS) {
                frozen_line(&mut text, age);
                lines.push((
                    String::from(text_str(&text)),
                    super::textsize::scaled(percent, NOTICE_LINE_SIZE),
                ));
            }
        }
        // Under the conflict alert banner when the text is larger and the header band and the banner have grown.
        let mut y = if percent > 100 && self.config.recorded {
            self.conflict_alerts_bottom_px() + NOTICE_GAP_PX
        } else {
            NOTICE_TOP_PX
        };
        for (text, size) in lines {
            let row = self.display_list.texts.x.len();
            push_text(
                &mut self.display_list,
                (
                    i32::try_from(self.frame_spec.width / 2).unwrap_or(0) * 16,
                    y * 16,
                ),
                size,
                ALIGN_CENTRE,
                palette::ALERT,
                LAYER_BANNER,
                &text,
            )?;
            // A notice is drawn whole, so a wide one is made smaller and not cut.
            let width = i32::try_from(self.frame_spec.width).unwrap_or(0) - 16;
            super::textsize::fit_row_width(&mut self.display_list, row, width, NOTICE_LINE_SIZE);
            y += i32::from(size) + NOTICE_GAP_PX;
        }
        Ok(())
    }
}
