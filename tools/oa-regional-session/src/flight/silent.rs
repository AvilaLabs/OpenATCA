//! Plans nobody ends (OA-FLT-092): how long one may be quiet and still count beside another, which
//! gives its place in a full table, and which a controller's entry keeps.

use oa_flight::{flights_remove, Flight, FlightKey, HO_OFFERED, KEY_GUFI, REM_SILENT, ST_PROPOSED};

use super::retire::consume_removal;
use super::{flight_apply_event, FlightApplyOutcome, FlightDriver, FlightDriverError};
use crate::input::{EventKind, NormalizedEvent, SourceKind};

/// How long a plan under way may be quiet before it can give its place in a full table. The longest
/// silence measured in a plan a center was controlling is 1,130 s; this is over six times that.
pub const PLAN_GONE_MS: i64 = 2 * 60 * 60 * 1000;

/// A flight feed silent for longer than this has been away: a plan's silence starts again when it
/// comes back.
const FEED_AWAY_MS: i64 = 60 * 1000;

/// When the flight feed was heard, by the receipt times of its messages alone. Entries, the
/// neighbour link and NAM move neither time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FeedHeard {
    /// The newest message; [`i64::MIN`] before the first.
    pub(super) last_ms: i64,
    /// The first message, or the newest one that ended a silence.
    pub(super) back_ms: i64,
}

impl FeedHeard {
    pub(super) const NEVER: Self = Self {
        last_ms: i64::MIN,
        back_ms: i64::MIN,
    };

    fn note(&mut self, receipt_ms: i64) {
        if self.last_ms == i64::MIN || receipt_ms.saturating_sub(self.last_ms) > FEED_AWAY_MS {
            self.back_ms = receipt_ms;
        }
        self.last_ms = self.last_ms.max(receipt_ms);
    }

    /// The time before which a plan last heard of has been quiet for longer than `limit_ms` of
    /// feed time; [`i64::MIN`], before which none has, until the feed has been back that long.
    fn quiet_before(&self, limit_ms: i64) -> i64 {
        let before = self.last_ms.saturating_sub(limit_ms);
        if self.back_ms < before {
            before
        } else {
            i64::MIN
        }
    }
}

/// How a plan stands at an address or a code several plans state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Silence {
    /// Heard within the limit.
    Heard,
    /// Quiet: it does not count beside one heard since.
    Quiet,
    /// Quiet, and a unit of the facility has it or a controller entered data on it, so it counts
    /// as any other.
    QuietKept,
}

impl FlightDriver {
    /// How `flight` stands for the facility of `centre`.
    pub(crate) fn silence(&self, flight: &Flight, centre: [u8; 4]) -> Silence {
        if flight.last_avail_ms >= self.feed.quiet_before(self.quiet_ms) {
            Silence::Heard
        } else if ours(flight, centre) || self.entered(flight.key.gufi) {
            Silence::QuietKept
        } else {
            Silence::Quiet
        }
    }

    pub(crate) fn set_quiet_ms(&mut self, quiet_ms: i64) {
        self.quiet_ms = quiet_ms;
    }

    /// The feed as if heard without a break from time 0 to `ms`.
    #[cfg(test)]
    pub(crate) fn heard_all_along(&mut self, ms: i64) {
        self.feed = FeedHeard {
            last_ms: ms,
            back_ms: 0,
        };
    }

    fn entered(&self, gufi: u128) -> bool {
        self.entered.binary_search(&gufi).is_ok()
    }
}

/// Whether a unit of the facility of `centre` owns the flight or is offered it.
fn ours(flight: &Flight, centre: [u8; 4]) -> bool {
    // A unit is named by its center's three letters first.
    let of_centre = |unit: [u8; 8]| unit.starts_with(centre.get(..3).unwrap_or_default());
    of_centre(flight.owner) || (flight.ho_state == HO_OFFERED && of_centre(flight.ho_to))
}

/// [`flight_apply_event`] for a message of the flight feed, which also says the feed was heard.
pub(crate) fn flight_apply_feed(
    driver: &mut FlightDriver,
    event: &NormalizedEvent,
) -> Result<FlightApplyOutcome, FlightDriverError> {
    let outcome = flight_apply_event(driver, event)?;
    if event.source == SourceKind::Flight && matches!(event.kind, EventKind::Flight(_)) {
        driver.feed.note(event.receipt_ns / 1_000_000);
    }
    Ok(outcome)
}

/// [`flight_apply_event`] for a controller's entry: the flight it names is neither passed over nor
/// removed for its silence afterwards, so nothing entered is lost without a word. Remembered under
/// any session rules, as a log of earlier rules is taken on by a session of these.
pub(crate) fn flight_apply_entry(
    driver: &mut FlightDriver,
    event: &NormalizedEvent,
) -> Result<FlightApplyOutcome, FlightDriverError> {
    let outcome = flight_apply_event(driver, event)?;
    let gufi = event.identity.flight_gufi;
    if let Err(at) = driver.entered.binary_search(&gufi) {
        if driver.entered.len() < driver.capacity {
            driver.entered.insert(at, gufi);
        }
    }
    Ok(outcome)
}

/// Whether the plan is under way, at no center only proposed, and not ours.
fn may_go(flight: &Flight, centre: [u8; 4]) -> bool {
    let views = || flight.views.iter().take(usize::from(flight.n_views));
    flight.key.kind == KEY_GUFI
        && views().any(|v| matches!(v.state, oa_flight::ST_ACTIVE | oa_flight::ST_DEPARTED))
        && !views().any(|v| v.state == ST_PROPOSED)
        && !ours(flight, centre)
}

/// In a full table with no dropped flight to give way: removes the plan under way that has been
/// quiet the longest, if it has been quiet for [`PLAN_GONE_MS`] of feed time, is not ours, and no
/// entry of the session and nothing `held` names holds it. Its key; `None` when there is no such
/// plan, and under the session rules before 11.
pub(crate) fn flight_driver_drop_quiet(
    driver: &mut FlightDriver,
    at_ms: i64,
    centre: [u8; 4],
    held: &dyn Fn(u32, u128) -> bool,
) -> Result<Option<FlightKey>, &'static str> {
    if driver.quiet_ms == i64::MAX {
        return Ok(None);
    }
    let gone_before_ms = driver.feed.quiet_before(PLAN_GONE_MS);
    let longest_quiet = (driver.table.flights.iter().zip(0u32..))
        .filter(|(flight, slot)| {
            flight.last_avail_ms < gone_before_ms
                && may_go(flight, centre)
                && !driver.entered(flight.key.gufi)
                && !held(*slot, flight.key.gufi)
        })
        .min_by_key(|(flight, _)| flight.last_avail_ms)
        .map(|(flight, _)| flight.key);
    let Some(key) = longest_quiet else {
        return Ok(None);
    };
    if !flights_remove(&mut driver.table, &key, at_ms, REM_SILENT) {
        return Err("core refused the removal of a silent plan");
    }
    consume_removal(driver, &key, at_ms)?;
    driver.silent_removals = driver.silent_removals.saturating_add(1);
    Ok(Some(key))
}

#[cfg(test)]
#[path = "silent_tests.rs"]
mod tests;
