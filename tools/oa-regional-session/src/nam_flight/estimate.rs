//! The boundary estimate of a filed plan, from an admitted NAM EST or ABI (OA-NAM-040). A plan
//! has at most one: a later EST or ABI replaces it, and a cancelled plan has none. The flight core
//! models no estimate, so it is held here and read through [`nam_flight_estimate`]; nothing on the
//! scope shows it yet.

use super::*;

/// The longest boundary point text kept: a latitude and longitude of 15 characters is the longest
/// the codec accepts (`valid_point`), so no accepted message is cut.
pub const MAX_POINT_TEXT: usize = 16;

/// The data of Field 14 of one EST or ABI, with the message that gave it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoundaryEstimate {
    /// The boundary point as the message wrote it, padded with zero bytes.
    pub point: [u8; MAX_POINT_TEXT],
    pub time: model::Hhmm,
    pub cleared: model::Cleared,
    pub crossing: Option<(model::Level, model::Condition)>,
    /// `Kind::Est` or `Kind::Abi`.
    pub kind: Kind,
    /// The message number the estimate came from.
    pub number: u16,
}

impl BoundaryEstimate {
    /// The estimate in `message`'s Field 14, or `None` when it has none or its point does not fit.
    pub(super) fn from_message(message: &Message) -> Option<Self> {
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
            cleared: field.cleared,
            crossing: field.crossing,
            kind: message.header.kind,
            number: message.header.id.number,
        })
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
