//! The entries to the normalized stream that name the days read and the box the ADS-B reports are
//! cut to.

use super::{
    stream_oaf_segments_limited, Limits, NormalizedStreamState, NormalizedStreamSummary,
    StreamInput, H2_LIMITS, NORMALIZED_EVENTS_PER_DAY,
};

/// [`super::stream_normalized_events`] for a session that reads `days` consecutive days of ADS-B as
/// one stream, with the caps of one day for each day.
pub fn stream_normalized_events_days(
    inputs: &[StreamInput],
    receive_window_ns: Option<(i64, i64)>,
    centre: [u8; 4],
    days: u64,
    visit: impl FnMut(
        crate::input::NormalizedEvent,
        crate::recordings::EventProvenance,
        &crate::input::RouteTexts,
    ) -> Result<(), String>,
) -> Result<NormalizedStreamSummary, String> {
    let end = || {};
    stream_normalized_events_days_marked(inputs, receive_window_ns, centre, days, None, visit, end)
}

/// [`stream_normalized_events_days`] that calls `input_end` once every input has been read to its
/// end (hashed and checked) and before the events the normalizer still holds are handed on. A
/// caller that times the events it is given uses it to tell the read of the rest of the input
/// from the work of an event. With an `area` (`[lat_min, lat_max, lon_min, lon_max]`, 1e-7
/// degree) the ADS-B reports outside it are dropped as they are read ([`oa_adsb::cut_payload`]).
pub fn stream_normalized_events_days_marked(
    inputs: &[StreamInput],
    receive_window_ns: Option<(i64, i64)>,
    centre: [u8; 4],
    days: u64,
    area: Option<[i32; 4]>,
    visit: impl FnMut(
        crate::input::NormalizedEvent,
        crate::recordings::EventProvenance,
        &crate::input::RouteTexts,
    ) -> Result<(), String>,
    input_end: impl FnOnce(),
) -> Result<NormalizedStreamSummary, String> {
    stream_normalized_events_limited(
        inputs,
        receive_window_ns,
        centre,
        (
            H2_LIMITS.for_days(days),
            NORMALIZED_EVENTS_PER_DAY.saturating_mul(days.max(1)),
            area,
        ),
        visit,
        input_end,
    )
}

/// [`stream_normalized_events_days`] under the given caps, so a test can put a cap at a boundary.
pub(super) fn stream_normalized_events_limited(
    inputs: &[StreamInput],
    receive_window_ns: Option<(i64, i64)>,
    centre: [u8; 4],
    (limits, event_cap, area): (Limits, u64, Option<[i32; 4]>),
    visit: impl FnMut(
        crate::input::NormalizedEvent,
        crate::recordings::EventProvenance,
        &crate::input::RouteTexts,
    ) -> Result<(), String>,
    input_end: impl FnOnce(),
) -> Result<NormalizedStreamSummary, String> {
    if !crate::input::is_valid_centre_code(&centre) {
        return Err("normalization centre must be a valid padded ASCII alphanumeric code".into());
    }
    let mut normalizer = NormalizedStreamState::new(receive_window_ns, centre, visit)?;
    normalizer.event_cap = event_cap;
    normalizer.area = area;
    let recording = stream_oaf_segments_limited(inputs, receive_window_ns, limits, |frame| {
        normalizer.process_frame(frame)
    })?;
    input_end();
    normalizer.finish(recording)
}
