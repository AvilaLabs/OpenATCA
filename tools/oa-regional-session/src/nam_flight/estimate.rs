//! The boundary estimate of a filed plan, from an admitted NAM EST or ABI (OA-NAM-040). A plan
//! has at most one: a later EST or ABI replaces it, and a cancelled plan has none. The flight core
//! models no estimate, so it is held here, read through [`nam_flight_estimate`] and published on
//! every frame beside the plan's flight data (`RegionalFrame::flight_estimates`).

use super::*;

/// The longest boundary point text kept: a latitude and longitude of 15 characters is the longest
/// the codec accepts (`valid_point`), so no accepted message is cut.
pub const MAX_POINT_TEXT: usize = 16;

/// A calendar date in UTC (proleptic Gregorian).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct CivilDate {
    pub year: i32,
    pub month: u8,
    pub day: u8,
}

const MS_PER_DAY: i64 = 86_400_000;
/// Half a day: the window an estimate time is resolved in (ours; see [`resolve_date`]).
const HALF_DAY_MS: i64 = MS_PER_DAY / 2;

/// The date (days since 1970-01-01) as year, month and day, by the civil-from-days algorithm.
fn civil_from_days(days: i64) -> CivilDate {
    let z = days.saturating_add(719_468);
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    CivilDate {
        year: i32::try_from(year).unwrap_or(i32::MAX),
        month: u8::try_from(month).unwrap_or(0),
        day: u8::try_from(day).unwrap_or(0),
    }
}

/// The days since 1970-01-01 of a date, the inverse of [`civil_from_days`].
fn days_from_civil(date: CivilDate) -> i64 {
    let year = i64::from(date.year) - i64::from(date.month <= 2);
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let shifted_month = (i64::from(date.month) + 9) % 12;
    let day_of_year = (153 * shifted_month + 2) / 5 + i64::from(date.day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The date of the occurrence of `time` (UTC) that lies within half a day of `received_ms`: not
/// more than 12 hours before it and not more than 12 hours after it, with exactly 12 hours ahead
/// counting as ahead. The message carries only an hour and a minute; the ICD (NAS-IC-21009205
/// Rev G, Part II 3.2.3 and Table 9) gives no date and no rule for one, so this window is ours:
/// a boundary estimate is for a crossing within hours of the message, and a window of one day
/// holds exactly one occurrence of any time of day, so the choice is never ambiguous and a time
/// just after midnight in a message received just before it is the next day.
pub fn resolve_date(received_ms: i64, time: model::Hhmm) -> CivilDate {
    let day = received_ms.div_euclid(MS_PER_DAY);
    let into_day = received_ms.rem_euclid(MS_PER_DAY);
    let at = (i64::from(time.hour) * 60 + i64::from(time.minute)) * 60_000;
    let ahead = at - into_day;
    let shift = if ahead > HALF_DAY_MS {
        -1
    } else if ahead <= -HALF_DAY_MS {
        1
    } else {
        0
    };
    civil_from_days(day + shift)
}

/// The data of Field 14 of one EST or ABI, with the message that gave it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoundaryEstimate {
    /// The boundary point as the message wrote it, padded with zero bytes.
    pub point: [u8; MAX_POINT_TEXT],
    pub time: model::Hhmm,
    /// The UTC date of `time`, resolved against the receipt time (see [`resolve_date`]).
    pub date: CivilDate,
    /// When the message was received, milliseconds since 1970-01-01 UTC.
    pub received_ms: i64,
    pub cleared: model::Cleared,
    pub crossing: Option<(model::Level, model::Condition)>,
    /// `Kind::Est` or `Kind::Abi`.
    pub kind: Kind,
    /// The message number the estimate came from.
    pub number: u16,
}

impl BoundaryEstimate {
    /// The estimate in `message`'s Field 14, received at `received_ms`, or `None` when it has none
    /// or its point does not fit.
    pub(super) fn from_message(message: &Message, received_ms: i64) -> Option<Self> {
        let field = message.f14.as_ref()?;
        let text = field.point.as_bytes();
        if text.is_empty() || text.len() > MAX_POINT_TEXT {
            return None;
        }
        let mut point = [0u8; MAX_POINT_TEXT];
        point.get_mut(..text.len())?.copy_from_slice(text);
        Some(Self {
            point,
            time: field.time,
            date: resolve_date(received_ms, field.time),
            received_ms,
            cleared: field.cleared,
            crossing: field.crossing,
            kind: message.header.kind,
            number: message.header.id.number,
        })
    }

    /// The time of the estimate, milliseconds since 1970-01-01 UTC.
    pub fn at_ms(&self) -> i64 {
        days_from_civil(self.date) * MS_PER_DAY
            + (i64::from(self.time.hour) * 60 + i64::from(self.time.minute)) * 60_000
    }

    /// The boundary point text.
    pub fn point_text(&self) -> &str {
        let end = self
            .point
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(MAX_POINT_TEXT);
        self.point
            .get(..end)
            .and_then(|bytes| core::str::from_utf8(bytes).ok())
            .unwrap_or("")
    }
}

/// Whether a CHG makes the held estimate stale. A change of the route (Field 15, which carries the
/// level) or of the estimate data itself (Field 14) does, and the next EST refreshes it; any other
/// change keeps it.
pub(super) fn change_makes_stale(message: &Message) -> bool {
    message.f22.iter().any(|amendment| {
        matches!(
            amendment.data,
            model::AmendData::F15(_) | model::AmendData::F14(_)
        )
    })
}

/// One plan's estimate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct EstimateRow {
    key: FlightKey,
    plan_id: [u8; 12],
    estimate: BoundaryEstimate,
}

impl NamFlightRuntime {
    /// Keeps `estimate` for the plan, replacing its earlier one. An estimate is kept only for a
    /// plan that is held and not cancelled, and a cancelled plan loses its own, so there are never
    /// more estimates than plans and no room check is needed.
    pub(super) fn commit_estimate(
        &mut self,
        key: FlightKey,
        plan_id: [u8; 12],
        estimate: BoundaryEstimate,
    ) {
        if let Some(row) = self
            .estimates
            .iter_mut()
            .find(|row| row.key == key && row.plan_id == plan_id)
        {
            row.estimate = estimate;
        } else {
            self.estimates.push(EstimateRow {
                key,
                plan_id,
                estimate,
            });
        }
    }

    /// Forgets the plan's estimate: its plan was cancelled.
    pub(super) fn drop_estimate(&mut self, key: FlightKey, plan_id: [u8; 12]) {
        self.estimates
            .retain(|row| !(row.key == key && row.plan_id == plan_id));
    }
}

/// The boundary estimate held for the plan, if any.
pub fn nam_flight_estimate(
    runtime: &NamFlightRuntime,
    key: FlightKey,
    plan_id: [u8; 12],
) -> Option<BoundaryEstimate> {
    runtime
        .estimates
        .iter()
        .find(|row| row.key == key && row.plan_id == plan_id)
        .map(|row| row.estimate)
}

/// How many plans hold an estimate.
pub fn nam_flight_estimate_count(runtime: &NamFlightRuntime) -> usize {
    runtime.estimates.len()
}
