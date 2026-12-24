//! The reference display's presentation report (row w2-73, step 4, OA-DIF-015): after a draw it
//! says, for each required alert and status of the frame, whether it put the item on the screen
//! (`docs/interface/PRESENTATION_REPORT.md`). The answer is built from what the draw placed: the
//! conflict and terrain list rows it drew and the places it had for them, the alert tags its data
//! blocks and symbols have on the scope, the targets on its map, the markers, ghosts and cues it
//! drew, the banner lines it had room for and the track-loss row as it was fitted. Where the engine
//! says something and the display did not draw it, the report says so; it is never filled in from
//! the frame.
//!
//! Class: shell. Nothing here names the engine: the frame is data and the placements are the
//! display's own.

use crate::controls::LEAD_NEXT_STEP;
use crate::declutter::{CaPairState, CA_LIST_ROWS};
use crate::scope::DisplayScratch;
use oa_display::core::alert_markers::NO_POSITION_E7;
use oa_display::core::list::DisplayList;
use oa_display::core::profile::{angle_tenths, TextClass, TextSizes, DEFAULT_PROFILE};
use oa_display::core::safety::MAX_BANNER_LINES;
use oa_display::core::traffic::{block_alert, block_span, BlockSpans};
use oa_display_interface as dif;
use oa_display_interface::{PresentationReport, ReportItem};

/// The identity a report carries, from the display and the moment it was visible.
#[derive(Clone, Copy, Debug)]
pub struct ReportId {
    /// The digest of the frame the display drew.
    pub frame_digest: [u8; 32],
    pub position: u32,
    /// The display's own number of this report.
    pub display_seq: u64,
    /// The time the frame became visible, on the engine's clock.
    pub visible_ns: i64,
}

/// What the draw placed that the frame does not say: the display's map and its blocks.
#[derive(Clone, Copy)]
pub struct Placed<'a> {
    pub scratch: &'a DisplayScratch,
    /// The addresses of the targets on this display's map.
    pub on_map: &'a [u32],
    /// Where the traffic build put the block of each of those targets, in the same order, and the
    /// list the last placing left them in: a block it found no place for has rows of no length.
    pub spans: &'a BlockSpans,
    pub list: &'a DisplayList,
    /// The text sizes the display drew at, pixels.
    pub sizes: &'a TextSizes,
}

/// The smallest text the display drew, as the angle it subtends at [`DEFAULT_PROFILE`] (350 um
/// pixels seen from 500 mm, at which today's sizes meet their classes; no real display is claimed). A display with a viewing setup of its own states its own: the pitch and the
/// distance are the display's to know.
pub fn text_stated(sizes: &TextSizes) -> dif::ReportText {
    let angle = |class| angle_tenths(&DEFAULT_PROFILE, sizes.smallest(class));
    dif::ReportText {
        quick_tenths: angle(TextClass::ReadQuickly),
        other_tenths: angle(TextClass::Other),
    }
}

/// The reason an item is not presented, or `Ok` when it is.
type Outcome = Result<(), u8>;

/// The place of `address` among the targets on the map.
fn place_on_map(on_map: &[u32], address: u32) -> Option<usize> {
    if on_map.is_sorted() {
        on_map.binary_search(&address).ok()
    } else {
        on_map.iter().position(|&a| a == address)
    }
}

/// The aircraft an alert marks on the scope.
pub(crate) const fn marked_aircraft(alert: &dif::AlertRecord) -> u32 {
    if alert.mark_a != 0 {
        alert.mark_a
    } else {
        alert.key_a
    }
}

/// How an alert that has a tag (`ALT`, `RTE`, `SUA`) was shown at its aircraft. The tags of an
/// aircraft are the first row the traffic build made for it, above its block or, where it has no
/// block, beside its symbol; every shortened form of the block keeps them, and a block with no place
/// has none of its rows. So they are on the scope when that row has a length: in the off half of the
/// flash too, where a tag that is not acknowledged is blanks.
fn tag_outcome(placed: &Placed<'_>, alert: &dif::AlertRecord) -> Outcome {
    let Some(target) = place_on_map(placed.on_map, marked_aircraft(alert)) else {
        return Err(dif::REASON_OFF_AREA);
    };
    let tags = block_span(placed.spans, target)
        .filter(|_| block_alert(placed.spans, target))
        .and_then(|(first, _)| placed.list.texts.len.get(first));
    match tags {
        Some(&length) if length > 0 => Ok(()),
        _ => Err(dif::REASON_NOT_DRAWN),
    }
}

/// How an alert of the frame was shown: a conflict pair by its connector or its list row, a terrain
/// alert by its list row or its marker, a level bust, route or special use airspace alert by the tag
/// of its aircraft ([`tag_outcome`]; [`build_report`] asks the strip for the rest), a final monitor, wake or converging runway alert by its marker,
/// cue or ghost. A mode C intruder pair is listed and connected like a conflict pair. A net the
/// display has no place for is not drawn.
fn alert_outcome(
    frame: &dif::PresentationFrame,
    placed: &Placed<'_>,
    index: usize,
    alert: &dif::AlertRecord,
    ordinal: usize,
) -> Outcome {
    // A marked emergency on no track has no symbol: its row in the emergency list shows it,
    // whether or not surveillance is drawn.
    if alert.net == dif::NET_EMERGENCY_CODE && alert.key_a & dif::EMERGENCY_UNATTACHED_KEY != 0 {
        return if placed.scratch.emergencies_listed.contains(&alert.key_a) {
            Ok(())
        } else {
            Err(dif::REASON_LIST_FULL)
        };
    }
    let facts = frame.facts;
    let drawn = facts.is_some_and(|f| f.flags & dif::FACT_SURVEILLANCE != 0);
    if !drawn {
        return Err(dif::REASON_NOT_DRAWN);
    }
    let scratch = placed.scratch;
    let at = u32::try_from(index).unwrap_or(u32::MAX);
    match alert.net {
        dif::NET_CONFLICT_ALERT | dif::NET_MODE_C_INTRUDER => {
            let Some((rank, (_, state))) = scratch
                .pairs
                .iter()
                .enumerate()
                .find(|(_, (pair, _))| *pair == at)
            else {
                return Err(dif::REASON_NOT_DRAWN);
            };
            if *state == CaPairState::Drawn || rank < CA_LIST_ROWS {
                Ok(())
            } else {
                Err(dif::REASON_LIST_FULL)
            }
        }
        dif::NET_TERRAIN => match scratch.terrain.iter().find(|(pair, _, _)| *pair == at) {
            Some((_, listed, on_map)) if *listed || *on_map => Ok(()),
            Some(_) => Err(dif::REASON_LIST_FULL),
            None => Err(dif::REASON_NOT_DRAWN),
        },
        dif::NET_LEVEL_BUST | dif::NET_ROUTE_CONFORMANCE | dif::NET_SPECIAL_USE_AIRSPACE => {
            tag_outcome(placed, alert)
        }
        dif::NET_FINAL_MONITOR => {
            let marker = frame
                .overlays
                .iter()
                .filter(|o| o.kind == dif::OVERLAY_FINAL_MARKER)
                .enumerate()
                .find(|(_, o)| o.e == alert.key_a);
            match marker {
                None => Err(dif::REASON_NOT_DRAWN),
                Some(_) if !scratch.final_drawn => Err(dif::REASON_NOT_DRAWN),
                Some((rank, _)) if rank >= scratch.final_budget => Err(dif::REASON_LIST_FULL),
                Some((_, o)) if o.a == NO_POSITION_E7 => Err(dif::REASON_OFF_AREA),
                Some(_) => Ok(()),
            }
        }
        dif::NET_WAKE_CUE => {
            let cues = frame
                .overlays
                .iter()
                .filter(|o| o.kind == dif::OVERLAY_WAKE_CUE)
                .count();
            if ordinal < scratch.cues_drawn {
                Ok(())
            } else if ordinal < cues {
                Err(dif::REASON_LIST_FULL)
            } else {
                Err(dif::REASON_NOT_DRAWN)
            }
        }
        dif::NET_CONVERGING_RUNWAY => {
            let ghost = frame
                .overlays
                .iter()
                .filter(|o| o.kind == dif::OVERLAY_GHOST)
                .position(|o| o.e == alert.key_a);
            match ghost {
                Some(rank) if rank < scratch.ghosts_drawn => Ok(()),
                Some(_) => Err(dif::REASON_LIST_FULL),
                None => Err(dif::REASON_NOT_DRAWN),
            }
        }
        // The emergency word stands beside the symbol of the aircraft: shown when the aircraft is on
        // the map and the word is drawn, from the code its track states or, for an alert the ADS-B
        // status states, from the code that stands (`BlockEmergency`).
        dif::NET_EMERGENCY_CODE => {
            let aircraft = marked_aircraft(alert);
            let scope = frame
                .tracks
                .iter()
                .find(|t| t.key == aircraft)
                .and_then(|t| t.scope.as_ref());
            let own = scope.is_some_and(|s| {
                oa_display::core::traffic::emergency_word(s.ident, s.ident_state).is_some()
            });
            // A status of the ADS-B source is drawn as the word of the code that stands, beside
            // the symbol of a target the display has.
            let stated = scope.is_some()
                && alert.state & crate::scope::WORD_NOT_SQUAWKED != 0
                && u16::try_from(alert.key_b).is_ok_and(|code| {
                    oa_display::core::traffic::emergency_word(
                        code,
                        oa_display::core::traffic::IDENT_OBSERVED,
                    )
                    .is_some()
                });
            let word = own || stated;
            if place_on_map(placed.on_map, aircraft).is_none() {
                Err(dif::REASON_OFF_AREA)
            } else if word {
                Ok(())
            } else {
                Err(dif::REASON_NOT_DRAWN)
            }
        }
        // The conflict probe is a planning aid and is not required (it never reaches here).
        _ => Err(dif::REASON_NOT_DRAWN),
    }
}

/// True for a status kind this display does not know: one past the newest it was written for.
pub(crate) const fn unknown_kind(kind: u8) -> bool {
    kind > dif::STATUS_ENTRY_NOT_AUDITED
}

/// How a status was shown: a banner kind (the two statuses of a display that does not present
/// what it was sent among them) by its line, if the banner had room; the mode, the loss of
/// surveillance and the not-provided notice by their own rows; a raw fallback notice when the raw
/// picture is drawn; an inhibition by the outline and label of its area; the strip's kinds by the
/// track-loss row as it was fitted. Any other kind is not drawn.
fn status_outcome(
    frame: &dif::PresentationFrame,
    placed: &Placed<'_>,
    status: &dif::StatusRecord,
    banner_slot: usize,
) -> Outcome {
    let scratch = placed.scratch;
    match status.kind {
        k if crate::scope::banner_line(k).is_some() => {
            if banner_slot < MAX_BANNER_LINES {
                Ok(())
            } else {
                Err(dif::REASON_LIST_FULL)
            }
        }
        dif::STATUS_NOT_PROVIDED | dif::STATUS_MODE | dif::STATUS_SURVEILLANCE_LOST => Ok(()),
        dif::STATUS_RAW_FALLBACK => {
            if frame
                .facts
                .is_some_and(|f| f.flags & dif::FACT_RAW_PICTURE != 0)
            {
                Ok(())
            } else {
                Err(dif::REASON_NOT_DRAWN)
            }
        }
        dif::STATUS_INHIBIT => {
            let label = status.text.as_str();
            if frame
                .inhibits
                .iter()
                .take(dif::INHIBIT_AREAS_MAX)
                .any(|a| a.label.as_str() == label)
            {
                Ok(())
            } else {
                Err(dif::REASON_NOT_DRAWN)
            }
        }
        // Said on the row as one part for all lost links, by name or by count.
        dif::STATUS_LINK_LOST => {
            let row = &scratch.loss_row;
            if row.contains("LINK LOST ") || row.contains("LINKS LOST ") {
                Ok(())
            } else if row.is_empty() {
                Err(dif::REASON_NOT_DRAWN)
            } else {
                Err(dif::REASON_OFF_AREA)
            }
        }
        dif::STATUS_LOG_STOPPED
        | dif::STATUS_LOG_BEHIND
        | dif::STATUS_ALERT_END_NOT_AUDITED
        | dif::STATUS_POINTOUT_NOT_RECORDED
        | dif::STATUS_ENTRY_NOT_AUDITED
        | dif::STATUS_CAPACITY
        | dif::STATUS_ISR => {
            // A row with no room for every notice draws a line without its next step.
            let text = status.text.as_str();
            let words = text.strip_suffix(LEAD_NEXT_STEP).unwrap_or(text);
            if scratch.loss_row.contains(words) {
                Ok(())
            } else if scratch.loss_row.is_empty() {
                Err(dif::REASON_NOT_DRAWN)
            } else {
                // The row is cut at its width: the words are past the edge.
                Err(dif::REASON_OFF_AREA)
            }
        }
        _ => Err(dif::REASON_NOT_DRAWN),
    }
}

fn item_of(section: u8, outcome: Outcome) -> ReportItem {
    let (outcome, reason) = match outcome {
        Ok(()) => (dif::OUTCOME_PRESENTED, dif::REASON_NONE),
        Err(reason) => (dif::OUTCOME_NOT_PRESENTED, reason),
    };
    ReportItem {
        section,
        outcome,
        reason,
        ..ReportItem::default()
    }
}

/// The rows of the lists the display drew, top row first: the conflict list (the pairs, then the
/// mode C intruder pairs, as the display ordered them) and the terrain list. Each is the place of
/// its alert in the frame.
fn list_rows(out: &mut PresentationReport, scratch: &DisplayScratch) {
    out.rows_stated = true;
    out.rows.clear();
    for (at, _) in scratch.pairs.iter().take(CA_LIST_ROWS) {
        out.rows.push(dif::ReportRow {
            list: dif::ROW_LIST_CONFLICT,
            index: u16::try_from(*at).unwrap_or(u16::MAX),
        });
    }
    for (at, _, _) in scratch.terrain.iter().filter(|(_, listed, _)| *listed) {
        out.rows.push(dif::ReportRow {
            list: dif::ROW_LIST_TERRAIN,
            index: u16::try_from(*at).unwrap_or(u16::MAX),
        });
    }
}

/// How many required items of each urgency the report holds: the most urgent first, and of the
/// urgency the room ends in the first in the frame's order. A place past what an item can name has
/// no item.
fn room_by_urgency(
    frame: &dif::PresentationFrame,
    order: &dif::ReportOrder,
) -> [usize; dif::URGENCIES] {
    let mut room = [0usize; dif::URGENCIES];
    let places = usize::from(u16::MAX) + 1;
    let alerts = frame.alerts.iter().enumerate().take(places);
    let alerts = alerts.map(|(at, a)| (a.flags, order.urgency(at, a)));
    let statuses = frame.statuses.iter().take(places);
    let statuses = statuses.map(|s| (s.flags, dif::URGENCY_STATUS));
    for (flags, urgency) in alerts.chain(statuses) {
        if let Some(n) = room.get_mut(urgency) {
            *n += usize::from(flags & dif::FLAG_REQUIRED != 0);
        }
    }
    let mut left = dif::REPORT_ITEMS_MAX;
    for n in &mut room {
        *n = left.min(*n);
        left -= *n;
    }
    room
}

/// The place the item of the record at `index` names, taking one of the room of its urgency;
/// `None` when the report has no room for it.
fn item_place(room: &mut [usize; dif::URGENCIES], urgency: usize, index: usize) -> Option<u16> {
    let place = u16::try_from(index).ok()?;
    let left = room.get_mut(urgency)?;
    *left = left.checked_sub(1)?;
    Some(place)
}

/// Fills `out` with the report of the draw of `frame`: one item for each alert and each status the
/// frame marks required, in the frame's order, each with what became of it on this display, the
/// alerts the strip alone names, and the rows of the lists it drew. Where the frame marks more than
/// a report holds, the most urgent have items and the rest are counted as left out. The item and row
/// buffers of `out` are reused.
pub fn build_report(
    out: &mut PresentationReport,
    frame: &dif::PresentationFrame,
    placed: &Placed<'_>,
    id: &ReportId,
) {
    out.display_seq = id.display_seq;
    out.position = id.position;
    out.frame_digest = id.frame_digest;
    out.visible_ns = id.visible_ns;
    out.items.clear();
    out.left_out.clear();
    out.strip_only.clear();
    let order = dif::ReportOrder::of(&frame.alerts);
    let mut room = room_by_urgency(frame, &order);
    // The place of an alert among those of its net, for the nets whose items are matched in order.
    let mut ordinals = [0usize; 16];
    for (index, alert) in frame.alerts.iter().enumerate() {
        let slot = ordinals.get_mut(usize::from(alert.net));
        let ordinal = slot.as_ref().map_or(0, |n| **n);
        if let Some(n) = slot {
            *n += 1;
        }
        if alert.flags & dif::FLAG_REQUIRED == 0 {
            continue;
        }
        let Some(place) = item_place(&mut room, order.urgency(index, alert), index) else {
            out.leave_out(dif::ITEM_ALERT, alert.net);
            continue;
        };
        let mut outcome = alert_outcome(frame, placed, index, alert, ordinal);
        // Not at its aircraft, and named or counted on the strip: shown there, and said apart.
        if outcome.is_err() && placed.scratch.strip_named.contains(&alert.net) {
            outcome = Ok(());
            out.strip_only.push(place);
        }
        let mut item = item_of(dif::ITEM_ALERT, outcome);
        item.class = alert.net;
        item.index = place;
        item.key_a = alert.key_a;
        item.key_b = alert.key_b;
        out.items.push(item);
    }
    let mut banner_slot = 0usize;
    for (index, status) in frame.statuses.iter().enumerate() {
        let slot = banner_slot;
        if crate::scope::banner_line(status.kind).is_some() {
            banner_slot += 1;
        }
        if status.flags & dif::FLAG_REQUIRED == 0 {
            continue;
        }
        let Some(place) = item_place(&mut room, dif::URGENCY_STATUS, index) else {
            out.leave_out(dif::ITEM_STATUS, status.kind);
            continue;
        };
        let mut item = item_of(
            dif::ITEM_STATUS,
            status_outcome(frame, placed, status, slot),
        );
        item.class = status.kind;
        item.subject = status.subject;
        item.index = place;
        out.items.push(item);
    }
    list_rows(out, placed.scratch);
    out.text = Some(text_stated(placed.sizes));
    aural_entries(out, frame, placed.scratch);
}

/// What the display showed of each event of the frame that sounds: its mark on the strip, or no
/// mark where the row had no room or the display has no word for the kind. Stops are not entries.
/// The events past the entries a report holds are counted as left out.
fn aural_entries(
    out: &mut PresentationReport,
    frame: &dif::PresentationFrame,
    scratch: &DisplayScratch,
) {
    let mut entries = out.aural.take().unwrap_or_default();
    entries.clear();
    for (index, event) in frame.aural.iter().enumerate() {
        if event.phase == dif::AURAL_STOP {
            continue;
        }
        let place = u16::try_from(index).ok();
        let Some(index) = place.filter(|_| entries.len() < dif::REPORT_AURAL_MAX) else {
            out.leave_out(dif::LEFT_OUT_AURAL, event.net);
            continue;
        };
        entries.push(dif::ReportAural {
            index,
            outcome: if scratch.aural_shown.contains(&index) {
                dif::AURAL_SHOWN
            } else {
                dif::AURAL_NOT_SHOWN
            },
        });
    }
    out.aural = Some(entries);
}
