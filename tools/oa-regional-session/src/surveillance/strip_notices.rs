//! The notices the engine itself raises on the strip's track-loss row, as statuses and as text.
//!
//! Class: shell. A child of the surveillance module for its private tables.

use super::Surveillance;
use crate::track_counts::{alert_track_lost_text, tracks_not_shown_breakdown_text};

/// The strip line for the items set aside this frame, after any rows set aside before it: the first
/// one by name and reason, and how many more. `None` when nothing was refused, so a clean frame
/// draws exactly what it always did.
pub(crate) fn refused_input_notice_with_rows(
    lines: &[String],
    row_first: Option<&String>,
    row_count: u64,
) -> Option<String> {
    let first = row_first.or(lines.first())?;
    let total = row_count.saturating_add(u64::try_from(lines.len()).unwrap_or(u64::MAX));
    Some(match total {
        0 | 1 => format!("REFUSED {first}"),
        more => format!("REFUSED {first} +{}", more - 1),
    })
}

/// Sets the line naming the inputs set aside this frame (drawn on the status strip).
pub(crate) fn set_refused_input_notice(s: &mut Surveillance, text: Option<String>) {
    s.notice_refused_inputs = text;
}

/// Adds to that line what is wrong with the altimeter reports (OA-MSAW-097) and with the NOTAM
/// notices (OA-DSP-206).
pub(crate) fn join_feed_notices(s: &mut Surveillance) {
    let altimeter = s
        .msaw
        .as_ref()
        .and_then(crate::msaw_bridge::altimeter::notice);
    let notam = s.sua.as_ref().and_then(|sua| sua.notam.notice());
    for notice in [altimeter, notam].into_iter().flatten() {
        s.notice_refused_inputs = Some(match s.notice_refused_inputs.take() {
            Some(before) => format!("{before}, {notice}"),
            None => notice,
        });
    }
}

/// The terrain warning service, when the session has one.
pub(crate) fn surveillance_msaw_mut(
    s: &mut Surveillance,
) -> Option<&mut crate::msaw_bridge::RegionalMsaw> {
    s.msaw.as_mut()
}

/// Sets the notice of flights not taken for want of room in this cutoff (OA-REG-146).
pub(crate) fn set_flight_table_notice(s: &mut Surveillance, text: Option<String>) {
    s.notice_flight_table = text;
}

/// True when the engine raises a capacity or loss notice this frame (the inputs set aside, the
/// tracks not shown, the tracks lost, the flights not taken), so that [`surveillance_strip_notices`] has something to say.
pub(crate) fn surveillance_has_strip_notices(s: &Surveillance) -> bool {
    s.notice_refused_inputs.is_some()
        || s.notice_tracks_not_shown > 0
        || !s.notice_lost_tracks.is_empty()
        || s.notice_flight_table.is_some()
}

/// The track-loss notices the engine raises, each as the strip draws it, with the subject that
/// names it: 1 the inputs set aside, 2 the tracks not shown, 3 the alert tracks lost, 4 the flight
/// data (flights not taken, or none of the session's center). The count of data blocks a display could not place or shortened is the display's own
/// and is not among them.
pub(crate) fn surveillance_strip_notices(s: &Surveillance) -> Vec<(u8, String)> {
    let mut loss = Vec::with_capacity(4);
    if let Some(text) = &s.notice_refused_inputs {
        loss.push((1, text.clone()));
    }
    if s.notice_tracks_not_shown > 0 {
        loss.push((
            2,
            tracks_not_shown_breakdown_text(
                s.notice_tracks_not_shown,
                s.notice_flood.0,
                s.notice_flood.1,
            ),
        ));
    }
    if let Some(text) = alert_track_lost_text(&s.notice_lost_tracks) {
        loss.push((3, text));
    }
    if let Some(text) = &s.notice_flight_table {
        loss.push((4, text.clone()));
    }
    loss
}

/// The data-block notice and the track-loss notices the current frame's strip carries, each as it
/// is drawn (the track-loss parts are joined into their own row).
pub(super) fn strip_notice_parts(
    s: &Surveillance,
) -> Result<(Option<String>, Vec<String>), String> {
    let data_block = if s.data_blocks_not_placed > 0 {
        let notice =
            oa_display::core::status_strip::data_block_notice_text(s.data_blocks_not_placed)
                .map_err(super::err)?;
        Some(oa_display::core::text::text_str(&notice).to_owned())
    } else {
        None
    };
    let mut loss = Vec::with_capacity(5);
    if let Some(text) = &s.notice_refused_inputs {
        loss.push(text.clone());
    }
    if s.notice_tracks_not_shown > 0 {
        loss.push(tracks_not_shown_breakdown_text(
            s.notice_tracks_not_shown,
            s.notice_flood.0,
            s.notice_flood.1,
        ));
    }
    if let Some(text) = alert_track_lost_text(&s.notice_lost_tracks) {
        loss.push(text);
    }
    loss.extend(s.notice_flight_table.iter().cloned());
    if s.data_blocks_decluttered > 0 {
        let notice =
            oa_display::core::status_strip::declutter_notice_text(s.data_blocks_decluttered)
                .map_err(super::err)?;
        loss.push(oa_display::core::text::text_str(&notice).to_owned());
    }
    Ok((data_block, loss))
}
