//! What is left of the surveillance beside the tracker, the alert nets and the presentation, as
//! bytes (OA-REG-155). A session that holds a kind of state not written yet is refused by its
//! name, so that nothing is left out in silence.

mod pairing;
mod radar;
mod weather;
#[cfg(test)]
pub(crate) use pairing::test_pairing_drawn;
#[cfg(test)]
pub(crate) use weather::test_passed_over;

use super::ground_records::{CausalOrder, GroundCausality, GroundEvidence};
use super::*;
use crate::separation_mode::state::{separation_decode, separation_encode, separation_over};
use crate::state_column::{
    column_decode, column_encode, map_decode, map_encode, option_decode, option_encode,
    text_decode, text_encode, MAX_STRIP_TEXT,
};
use crate::track_control::state::{track_control_decode, track_control_encode, track_control_over};
use crate::track_counts::{lost_decode, lost_encode};
use oa_display::core::ctl_tools::{ctl_entry, Anchor, CtlCommand, CtlTools, MAX_QUICK};
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};
use oa_track::source_contract::{feed_tracker_decode, feed_tracker_encode};

/// Every field of [`Surveillance`] is named here, so that one added later does not compile until
/// somebody has decided what a state does with it.
#[rustfmt::skip]
fn every_field_is_decided(s: &Surveillance) {
    let Surveillance {
        // Written here.
        seen: _, down: _, input_refused: _, adsb_kinds: _, track_down: _,
        track_measurement_seen_ns: _, raw: _, measurement_rejections: _, previous_ns: _,
        frames: _, completed: _, outage_tracks: _, altitude_out_of_range: _,
        vertical_rate_out_of_range: _, tracks_dropped_in_outage: _, baro_table_full: _,
        baro_expired: _, fast_rates_table_full: _, rate_disagrees: _, baro_seen: _,
        held_reports: _, fast_rates: _, feed_interval: _, work: _, track_callsigns: _,
        identity: _, first_reports: _, first_reports_expired: _, first_reports_overflow: _,
        first_reports_shown: _, ground_transitions: _, ground_transitions_applied: _,
        ground_transitions_unmatched: _, ground_transitions_stale: _, adsb_emergency: _,
        adsb_emergency_refused: _, loss: _, notice_tracks_not_shown: _, notice_flood: _,
        notice_isr: _, notice_lost_tracks: _, notice_refused_inputs: _, notice_log_stopped: _,
        notice_entry_unrecorded: _, notice_log_on_disk: _, notice_log_behind: _,
        notice_alt: _, notice_route: _, notice_hold: _, notice_codes: _,
        notice_flight_table: _, presentation: _, presentation_drawn: _, map_labels_yielded: _,
        data_blocks_not_placed: _, data_blocks_decluttered: _, ownership_clipped: _,
        probe_banner: _, ctl: _, sua: _, scope_sectors: _, pointout_pending: _,
        pointout_unrecorded: _, adsb_check: _, key_renames: _,
        // Of the profile, the brightness and the viewing profile, which a sign-in or a view
        // command changes; the rest of it is the run's own. Of the scope, the centre and range;
        // the rest of it is built again, below.
        profile: _, scope: _,
        // Of the block layout, the place each block had in the last frame, which the next frame
        // keeps while it is clear; the rest of it is of one pass.
        block_grid: _,
        // Of the view, what the next frame or set_mark_view does not set again before a command
        // reads it: the open emergencies and the flights' status. The intruder pairs open, each
        // with when it was first seen, which the next frame keeps.
        controls_view: _,
        // The track entries (their own file), and the separation mode's evidence and rules (its
        // own file, and `controls_encode`).
        control: _, separation: _, ca_run: _,
        // Made again from track_callsigns as it is read.
        scope_callsigns: _,
        // Written here with radar (`radar`); without, the tracker part's.
        tracks: _,
        // Another part's: the alert nets. The wake cues drawn are set again before each frame.
        msaw: _, wake: _,
        ca: _, alerts: _, events: _, states: _, inhibits: _, ended_controls: _,
        emergency_marks: _, alt_conform: _, alt_raised: _, ground: _, route_conform: _, row_notes: _,
        flight_heard_ns: _,
        // Another part's: the presentation.
        frame_unshown: _, published: _, standalone: _,
        // The run's own: from its files and settings, given to it again.
        alert_policy: _, sizes: _, msaw_marker_budget: _, first_reports_enabled: _,
        keep_withheld_rows: _, tracker_drop_after_ns: _,
        defer_published_draw: _, defer_raster_to_controls: _, redraw_check: _, defer_digests: _,
        // The run's own measurements, which no frame reads.
        rate_stats: _, ca_onsets: _,
        // Emptied by surveillance_begin (output_clear) before the next frame fills it.
        drain: _,
        // Built by surveillance_draw_published from the presentation frame, before a redraw of
        // the controls or the next frame draws on them.
        display_scratch: _, traffic_blocks: _, overlay_base: _,
        priority_text_start: _, symbol_only_targets: _, scene_scratch: _,
        // Filled by build_current_frame_rows before the frame reads them.
        frame_scratch: _, frame_index: _, spare_rows: _, withheld_rows: _, withheld_held: _,
        unbuilt: _,
        // Filled by each frame: fill_scope_rows, the CA list and the altitude tags.
        scope_rows: _, names_scratch: _, ca_listed: _, altitude_marks_last: _,
        // Set by the runtime before each redraw of the controls.
        ownership: _,
        // Written here with weather (`weather`) and with a runway pairing (`pairing`).
        weather: _, crda: _,
        // The run's own: the store a replay reads; a staged file is refused by name.
        weather_input: _,
        // Refused by name ([`refused`]).
        failed: _,
        // Written here.
        neighbours: _,
        #[cfg(test)] test_hidden_rows: _,
        #[cfg(test)] test_keep_all_rows: _,
        #[cfg(test)] test_force_data_blocks: _,
        #[cfg(test)] test_prepare_error: _,
        #[cfg(test)] test_products_error: _,
    } = s;
}

/// The first kind of state `s` holds that no part writes yet, by name.
fn refused(s: &Surveillance) -> Option<&'static str> {
    [
        // A file whose record has not been applied yet.
        ("weather staged", s.weather_input.staged.is_some()),
        ("failed", s.failed),
    ]
    .into_iter()
    .find_map(|(name, held)| held.then_some(name))
}

/// Appends the rest of the surveillance. `Err` names what the session has that is not written yet,
/// and then nothing is appended.
pub(crate) fn rest_state_encode(s: &Surveillance, enc: &mut Enc) -> Result<(), &'static str> {
    every_field_is_decided(s);
    let over = || track_control_over(&s.control).or_else(|| separation_over(&s.separation));
    if let Some(name) = refused(s).or_else(over) {
        return Err(name);
    }
    inputs_encode(s, enc);
    aircraft_encode(s, enc);
    strip_encode(s, enc);
    controls_encode(s, enc);
    scope_encode(s, enc);
    places_encode(s, enc);
    minimum_encode(s, enc);
    track_control_encode(&s.control, enc);
    separation_encode(&s.separation, enc);
    radar::radar_encode(s, enc)?;
    pairing::pairing_encode(s, enc);
    s.neighbours.state_encode(enc)?;
    weather::weather_encode(s, enc)
}

/// Reads into `s`, new for the run's configuration and given the run's files and settings, what
/// [`rest_state_encode`] wrote. After a refusal the surveillance is not to be used.
pub(crate) fn rest_state_decode(s: &mut Surveillance, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    if let Some(name) = refused(s) {
        return Err(CodecError::BadValue(name));
    }
    inputs_decode(s, dec)?;
    aircraft_decode(s, dec)?;
    strip_decode(s, dec)?;
    controls_decode(s, dec)?;
    scope_decode(s, dec)?;
    places_decode(s, dec)?;
    minimum_decode(s, dec)?;
    track_control_decode(&mut s.control, dec)?;
    separation_decode(&mut s.separation, dec)?;
    radar::radar_decode(s, dec)?;
    pairing::pairing_decode(s, dec)?;
    s.neighbours.state_decode(dec)?;
    weather::weather_decode(s, dec)
}

/// The feeds, the counts of the input and the frame's clock.
fn inputs_encode(s: &Surveillance, enc: &mut Enc) {
    for seen in s.seen {
        option_encode(enc, seen, Enc::i64);
    }
    for down in s.down.into_iter().chain([s.track_down, s.completed]) {
        enc.bool(down);
    }
    for (count, at_ns) in s.input_refused {
        enc.u64(count);
        enc.i64(at_ns);
    }
    let AdsbKindTally {
        offered,
        rejected,
        feeds,
    } = &s.adsb_kinds;
    for count in offered.iter().chain(rejected) {
        enc.u64(*count);
    }
    feed_tracker_encode(feeds.tracker(), enc);
    option_encode(enc, s.track_measurement_seen_ns, Enc::i64);
    option_encode(enc, s.previous_ns, Enc::i64);
    enc.usize(s.frames);
    for count in [
        s.measurement_rejections,
        s.altitude_out_of_range,
        s.vertical_rate_out_of_range,
        s.tracks_dropped_in_outage,
        s.baro_table_full,
        s.baro_expired,
        s.fast_rates_table_full,
        s.rate_disagrees,
    ] {
        enc.u64(count);
    }
    option_encode(enc, s.outage_tracks.as_deref(), |e, live| {
        column_encode(e, live, Enc::u32);
    });
    s.raw.encode(enc);
    s.feed_interval.encode(enc);
    s.work.encode(enc);
}

fn inputs_decode(s: &mut Surveillance, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    for seen in &mut s.seen {
        *seen = option_decode(dec, |d| d.i64())?;
    }
    for down in &mut s.down {
        *down = dec.bool()?;
    }
    s.track_down = dec.bool()?;
    s.completed = dec.bool()?;
    for refused in &mut s.input_refused {
        *refused = (dec.u64()?, dec.i64()?);
    }
    s.adsb_kinds.offered = dec.u64s()?;
    s.adsb_kinds.rejected = dec.u64s()?;
    feed_tracker_decode(s.adsb_kinds.feeds.tracker_mut(), REPORT_KINDS, dec)?;
    s.track_measurement_seen_ns = option_decode(dec, |d| d.i64())?;
    s.previous_ns = option_decode(dec, |d| d.i64())?;
    s.frames = dec.usize()?;
    for count in [
        &mut s.measurement_rejections,
        &mut s.altitude_out_of_range,
        &mut s.vertical_rate_out_of_range,
        &mut s.tracks_dropped_in_outage,
        &mut s.baro_table_full,
        &mut s.baro_expired,
        &mut s.fast_rates_table_full,
        &mut s.rate_disagrees,
    ] {
        *count = dec.u64()?;
    }
    let max = s.profile.max_tracks;
    s.outage_tracks = option_decode(dec, |d| {
        let mut live = Vec::new();
        column_decode(d, &mut live, 0..=max, "outage_tracks", |d| d.u32())?;
        Ok(live)
    })?;
    s.raw.decode(dec)?;
    s.feed_interval.decode(dec)?;
    s.work.decode(dec)
}

/// The bytes of one aircraft's altitude evidence.
const BARO_BYTES: usize = 20;

/// The tables kept by aircraft address.
fn aircraft_encode(s: &Surveillance, enc: &mut Enc) {
    map_encode(enc, &s.baro_seen, |e, address, evidence| {
        let BaroEvidence { own } = evidence;
        let (newest_ns, packed, reported_fpm, delta_ft) = own.parts();
        e.u32(*address);
        e.i64(newest_ns);
        e.u32(packed);
        e.raw(&reported_fpm.to_le_bytes());
        e.raw(&delta_ft.to_le_bytes());
    });
    enc.usize(s.held_reports.len());
    for (address, at_ns) in &s.held_reports {
        enc.u32(*address);
        enc.i64(*at_ns);
    }
    map_encode(enc, &s.fast_rates, |e, address, rate| {
        let FastRate {
            source_ns,
            rate_fpm,
        } = *rate;
        e.u32(*address);
        e.i64(source_ns);
        e.i32(rate_fpm);
    });
    map_encode(enc, &s.track_callsigns, |e, address, evidence| {
        let TrackCallsignEvidence {
            callsign,
            source_ns,
        } = evidence;
        e.u32(*address);
        e.raw(callsign);
        e.i64(*source_ns);
    });
    s.identity.encode(enc);
    map_encode(enc, &s.first_reports, |e, address, report| {
        let FirstReport {
            lat_e7,
            lon_e7,
            source_ns,
        } = *report;
        e.u32(*address);
        e.i32(lat_e7);
        e.i32(lon_e7);
        e.i64(source_ns);
    });
    enc.u64(s.first_reports_expired);
    enc.u64(s.first_reports_overflow);
    enc.u32(s.first_reports_shown);
    map_encode(enc, &s.ground_transitions, |e, address, record| {
        let GroundCausality { latest, state } = *record;
        let CausalOrder {
            source_ns,
            sequence,
        } = latest;
        e.u32(*address);
        e.i64(source_ns);
        e.u64(sequence);
        e.u8(match state {
            GroundEvidence::Airborne => 0,
            GroundEvidence::OnGround => 1,
            GroundEvidence::Unknown => 2,
        });
    });
    for count in [
        s.ground_transitions_applied,
        s.ground_transitions_unmatched,
        s.ground_transitions_stale,
        s.adsb_emergency_refused,
    ] {
        enc.u64(count);
    }
    map_encode(enc, &s.adsb_emergency, |e, address, held| {
        let AdsbEmergencyStatus {
            status,
            receipt_ns,
            source_ns,
            sequence,
        } = *held;
        e.u32(*address);
        e.u8(status);
        e.i64(receipt_ns);
        e.i64(source_ns);
        e.u64(sequence);
    });
}

fn aircraft_decode(s: &mut Surveillance, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    let max = s.profile.max_tracks;
    // The altitude table has no size limit of its own, so the bytes left bound it.
    let room = dec.remaining() / BARO_BYTES;
    map_decode(dec, &mut s.baro_seen, room, "baro_seen", |d| {
        let address = d.u32()?;
        let newest_ns = d.i64()?;
        let packed = d.u32()?;
        let reported_fpm = i16::from_le_bytes(d.arr()?);
        let delta_ft = i16::from_le_bytes(d.arr()?);
        let own = oa_msaw::OwnRate::from_parts((newest_ns, packed, reported_fpm, delta_ft));
        Ok((address, BaroEvidence { own }))
    })?;
    s.held_reports.clear();
    for _ in 0..dec.len(max.saturating_add(8), "held_reports")? {
        s.held_reports.push((dec.u32()?, dec.i64()?));
    }
    let fast = s.profile.max_baro_evidence;
    map_decode(dec, &mut s.fast_rates, fast, "fast_rates", |d| {
        let address = d.u32()?;
        let rate = FastRate {
            source_ns: d.i64()?,
            rate_fpm: d.i32()?,
        };
        Ok((address, rate))
    })?;
    let mut callsigns = BTreeMap::new();
    map_decode(dec, &mut callsigns, max, "track_callsigns", |d| {
        let address = d.u32()?;
        let evidence = TrackCallsignEvidence {
            callsign: d.arr()?,
            source_ns: d.i64()?,
        };
        Ok((address, evidence))
    })?;
    for (address, evidence) in callsigns {
        track_callsign_set(s, address, evidence);
    }
    s.identity.decode(dec)?;
    map_decode(dec, &mut s.first_reports, max, "first_reports", |d| {
        let address = d.u32()?;
        let report = FirstReport {
            lat_e7: d.i32()?,
            lon_e7: d.i32()?,
            source_ns: d.i64()?,
        };
        Ok((address, report))
    })?;
    s.first_reports_expired = dec.u64()?;
    s.first_reports_overflow = dec.u64()?;
    s.first_reports_shown = dec.u32()?;
    map_decode(
        dec,
        &mut s.ground_transitions,
        max,
        "ground_transitions",
        |d| {
            let address = d.u32()?;
            let latest = CausalOrder {
                source_ns: d.i64()?,
                sequence: d.u64()?,
            };
            let state = match d.u8()? {
                0 => GroundEvidence::Airborne,
                1 => GroundEvidence::OnGround,
                2 => GroundEvidence::Unknown,
                _ => return Err(CodecError::BadValue("ground_transitions.state")),
            };
            Ok((address, GroundCausality { latest, state }))
        },
    )?;
    s.ground_transitions_applied = dec.u64()?;
    s.ground_transitions_unmatched = dec.u64()?;
    s.ground_transitions_stale = dec.u64()?;
    s.adsb_emergency_refused = dec.u64()?;
    map_decode(dec, &mut s.adsb_emergency, max, "adsb_emergency", |d| {
        let address = d.u32()?;
        let held = AdsbEmergencyStatus {
            status: d.u8()?,
            receipt_ns: d.i64()?,
            source_ns: d.i64()?,
            sequence: d.u64()?,
        };
        Ok((address, held))
    })
}

fn names_encode(enc: &mut Enc, names: &[String]) {
    enc.usize(names.len());
    for name in names {
        text_encode(enc, name);
    }
}

fn names_decode(
    dec: &mut Dec<'_>,
    max: usize,
    field: &'static str,
) -> Result<Vec<String>, CodecError> {
    let mut names = Vec::new();
    for _ in 0..dec.len(max, field)? {
        names.push(text_decode(dec, MAX_STRIP_TEXT, field)?);
    }
    Ok(names)
}

fn line_encode(enc: &mut Enc, line: &Option<String>) {
    option_encode(enc, line.as_deref(), text_encode);
}

/// What the status strip shows between two cutoffs, and the redraws counted.
fn strip_encode(s: &Surveillance, enc: &mut Enc) {
    s.loss.encode(enc);
    let (refused, held) = s.notice_flood;
    for count in [s.notice_tracks_not_shown, refused, held, s.notice_isr] {
        enc.u32(count);
    }
    enc.usize(s.notice_lost_tracks.len());
    for track in &s.notice_lost_tracks {
        lost_encode(track, enc);
    }
    line_encode(enc, &s.notice_refused_inputs);
    option_encode(enc, s.notice_log_stopped, Enc::u64);
    enc.u64(s.notice_entry_unrecorded);
    option_encode(enc, s.notice_log_on_disk, Enc::i64);
    option_encode(enc, s.notice_log_behind, Enc::u32);
    names_encode(enc, &s.notice_alt);
    option_encode(enc, s.notice_route.as_ref(), |e, route| {
        let crate::route_conform::RouteStatus {
            raised,
            changed,
            put_off,
        } = route;
        names_encode(e, raised);
        names_encode(e, changed);
        e.u32(*put_off);
    });
    line_encode(enc, &s.notice_hold);
    line_encode(enc, &s.notice_codes);
    line_encode(enc, &s.notice_flight_table);
    s.presentation.encode(enc);
    enc.bool(s.presentation_drawn);
    enc.bool(s.ownership_clipped);
    enc.usize(s.map_labels_yielded);
    enc.usize(s.data_blocks_not_placed);
    enc.usize(s.data_blocks_decluttered);
}

fn strip_decode(s: &mut Surveillance, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    let max = s.profile.max_tracks;
    s.loss.decode(max, dec)?;
    s.notice_tracks_not_shown = dec.u32()?;
    s.notice_flood = (dec.u32()?, dec.u32()?);
    s.notice_isr = dec.u32()?;
    s.notice_lost_tracks.clear();
    for _ in 0..dec.len(max, "notice_lost_tracks")? {
        s.notice_lost_tracks.push(lost_decode(dec)?);
    }
    s.notice_refused_inputs = option_decode(dec, |d| {
        text_decode(d, MAX_STRIP_TEXT, "notice_refused_inputs")
    })?;
    s.notice_log_stopped = option_decode(dec, |d| d.u64())?;
    s.notice_entry_unrecorded = dec.u64()?;
    s.notice_log_on_disk = option_decode(dec, |d| d.i64())?;
    s.notice_log_behind = option_decode(dec, |d| d.u32())?;
    s.notice_alt = names_decode(dec, max, "notice_alt")?;
    s.notice_route = option_decode(dec, |d| {
        Ok(crate::route_conform::RouteStatus {
            raised: names_decode(d, max, "notice_route")?,
            changed: names_decode(d, max, "notice_route")?,
            put_off: d.u32()?,
        })
    })?;
    s.notice_hold = option_decode(dec, |d| text_decode(d, MAX_STRIP_TEXT, "notice_hold"))?;
    s.notice_codes = option_decode(dec, |d| text_decode(d, MAX_STRIP_TEXT, "notice_codes"))?;
    s.notice_flight_table = option_decode(dec, |d| {
        text_decode(d, MAX_STRIP_TEXT, "notice_flight_table")
    })?;
    s.presentation.decode(dec)?;
    s.presentation_drawn = dec.bool()?;
    s.ownership_clipped = dec.bool()?;
    s.map_labels_yielded = dec.usize()?;
    s.data_blocks_not_placed = dec.usize()?;
    s.data_blocks_decluttered = dec.usize()?;
    Ok(())
}

fn anchor_encode(enc: &mut Enc, anchor: Anchor) {
    match anchor {
        Anchor::Target(address) => {
            enc.u8(0);
            enc.u32(address);
        }
        Anchor::Point { lat_e7, lon_e7 } => {
            enc.u8(1);
            enc.i32(lat_e7);
            enc.i32(lon_e7);
        }
    }
}

fn anchor_decode(dec: &mut Dec<'_>) -> Result<Anchor, CodecError> {
    match dec.u8()? {
        0 => Ok(Anchor::Target(dec.u32()?)),
        1 => Ok(Anchor::Point {
            lat_e7: dec.i32()?,
            lon_e7: dec.i32()?,
        }),
        _ => Err(CodecError::BadValue("ctl.anchor")),
    }
}

/// The controller's tools, one entry after another.
fn ctl_encode(tools: &CtlTools, enc: &mut Enc) {
    let mut count = 0;
    while ctl_entry(tools, count).is_some() {
        count += 1;
    }
    enc.usize(count);
    for entry in (0..count).filter_map(|at| ctl_entry(tools, at)) {
        match entry {
            CtlCommand::Line(a, b) => {
                enc.u8(0);
                anchor_encode(enc, a);
                anchor_encode(enc, b);
            }
            CtlCommand::Halo(address, tenths) => {
                enc.u8(1);
                enc.u32(address);
                enc.u16(tenths);
            }
            CtlCommand::Sep(a, b) => {
                enc.u8(2);
                enc.u32(a);
                enc.u32(b);
            }
            CtlCommand::Look(unit) => {
                enc.u8(3);
                enc.raw(&unit);
            }
            CtlCommand::Trail(n) => {
                enc.u8(4);
                enc.u8(n);
            }
            // Not an entry of the tables.
            CtlCommand::Clear(_) => {}
        }
    }
}

/// Enters each tool again, so that the tables' own limits judge what was read.
fn ctl_decode(s: &mut Surveillance, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    let most = oa_display::core::ctl_tools::MAX_LINES
        + oa_display::core::ctl_tools::MAX_HALOS
        + oa_display::core::ctl_tools::MAX_SEPS
        + MAX_QUICK
        + 1;
    for _ in 0..dec.len(most, "ctl")? {
        let entry = match dec.u8()? {
            0 => CtlCommand::Line(anchor_decode(dec)?, anchor_decode(dec)?),
            1 => CtlCommand::Halo(dec.u32()?, dec.u16()?),
            2 => CtlCommand::Sep(dec.u32()?, dec.u32()?),
            3 => CtlCommand::Look(dec.arr()?),
            4 => CtlCommand::Trail(dec.u8()?),
            _ => return Err(CodecError::BadValue("ctl")),
        };
        surveillance_ctl_apply(s, entry).map_err(|_| CodecError::BadValue("ctl"))?;
    }
    Ok(())
}

/// What controllers have set, and what a command between two cutoffs reads of the last frame.
fn controls_encode(s: &Surveillance, enc: &mut Enc) {
    ctl_encode(&s.ctl, enc);
    option_encode(enc, s.sua.as_deref(), |e, sua| sua.status_encode(e));
    let oa_display::core::safety::ProbeBanner {
        pairs_not_evaluated,
        sua_not_loaded,
        sua_inactive,
    } = s.probe_banner;
    for count in [pairs_not_evaluated, sua_not_loaded, sua_inactive] {
        enc.u32(count);
    }
    option_encode(enc, s.scope_sectors.as_deref(), |e, sectors| {
        column_encode(e, sectors, |e, sector| e.raw(&sector));
    });
    enc.usize(s.pointout_pending.len());
    for pointout in &s.pointout_pending {
        let crate::commands::PendingPointOut { address, from, to } = pointout;
        enc.u32(*address);
        enc.raw(from);
        enc.raw(to);
    }
    column_encode(enc, &s.pointout_unrecorded, |e, (from, to)| {
        e.raw(&from);
        e.raw(&to);
    });
    column_encode(
        enc,
        &s.controls_view.emergency_open,
        |e, (address, code)| {
            e.u32(address);
            e.u16(code);
        },
    );
    column_encode(
        enc,
        &s.controls_view.flight_status,
        |e, (address, active)| {
            e.u32(address);
            e.bool(active);
        },
    );
    column_encode(enc, &s.controls_view.mci_open, |e, open| {
        let McOpen { lo, hi, start_ns } = open;
        e.u32(lo);
        e.u32(hi);
        e.i64(start_ns);
    });
    let crate::session_rules::SessionRules {
        named,
        area_inhibit,
        long_gap,
        rules_10_differ: _,
        coast_held: _,
    } = s.separation.rules;
    enc.u16(named);
    enc.bool(area_inhibit);
    enc.bool(long_gap);
}

fn controls_decode(s: &mut Surveillance, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    let max = s.profile.max_tracks;
    // Only a session with the intruder monitor, which keeps the withheld rows, has pairs open.
    let max_mci = if s.keep_withheld_rows {
        crate::mci_session::MAX_ALERTS
    } else {
        0
    };
    ctl_decode(s, dec)?;
    refuse_unless(dec.bool()? == s.sua.is_some(), "sua.configured")?;
    if let Some(sua) = s.sua.as_deref_mut() {
        sua.status_decode(dec)?;
    }
    s.probe_banner = oa_display::core::safety::ProbeBanner {
        pairs_not_evaluated: dec.u32()?,
        sua_not_loaded: dec.u32()?,
        sua_inactive: dec.u32()?,
    };
    s.scope_sectors = option_decode(dec, |d| {
        let mut sectors = Vec::new();
        column_decode(d, &mut sectors, 0..=max, "scope_sectors", |d| d.arr())?;
        Ok(sectors)
    })?;
    s.pointout_pending.clear();
    for _ in 0..dec.len(max, "pointout_pending")? {
        s.pointout_pending.push(crate::commands::PendingPointOut {
            address: dec.u32()?,
            from: dec.arr()?,
            to: dec.arr()?,
        });
    }
    column_decode(
        dec,
        &mut s.pointout_unrecorded,
        0..=max,
        "pointout_unrecorded",
        |d| Ok((d.arr()?, d.arr()?)),
    )?;
    let view = &mut s.controls_view;
    column_decode(
        dec,
        &mut view.emergency_open,
        0..=max,
        "emergency_open",
        |d| Ok((d.u32()?, d.u16()?)),
    )?;
    column_decode(
        dec,
        &mut view.flight_status,
        0..=max,
        "flight_status",
        |d| Ok((d.u32()?, d.bool()?)),
    )?;
    column_decode(dec, &mut view.mci_open, 0..=max_mci, "mci_open", |d| {
        Ok(McOpen {
            lo: d.u32()?,
            hi: d.u32()?,
            start_ns: d.i64()?,
        })
    })?;
    s.separation.rules = crate::session_rules::SessionRules {
        named: dec.u16()?,
        area_inhibit: dec.bool()?,
        long_gap: dec.bool()?,
        rules_10_differ: false,
        coast_held: false,
    };
    Ok(())
}

/// The place each data block had in the last frame, by address.
fn places_encode(s: &Surveillance, enc: &mut Enc) {
    column_encode(enc, &s.block_grid.prev_places, |e, (address, place)| {
        e.u32(address);
        e.u8(place);
    });
}

fn places_decode(s: &mut Surveillance, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    let max = s.profile.max_tracks;
    let places = &mut s.block_grid.prev_places;
    column_decode(dec, places, 0..=max, "block_places", |d| {
        Ok((d.u32()?, d.u8()?))
    })?;
    refuse_unless(
        places.windows(2).all(|p| matches!(p, [a, b] if a.0 < b.0)),
        "block_places",
    )
}

/// The conflict-alert minimum the session runs: the preset's digest and the default volume.
fn minimum_encode(s: &Surveillance, enc: &mut Enc) {
    option_encode(enc, s.ca_run.preset_sha256, |e, digest| e.raw(&digest));
    enc.f64(s.ca_run.default_h_m);
    enc.f64(s.ca_run.default_v_ft);
}

/// Refuses a reader run with another minimum than the writer's.
fn minimum_decode(s: &Surveillance, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    let preset = option_decode(dec, |d| d.arr::<32>())?;
    let h_m = dec.f64()?;
    let v_ft = dec.f64()?;
    let ran = (
        s.ca_run.preset_sha256,
        s.ca_run.default_h_m.to_bits(),
        s.ca_run.default_v_ft.to_bits(),
    );
    refuse_unless(
        (preset, h_m.to_bits(), v_ft.to_bits()) == ran,
        "separation minimum",
    )
}

/// The scope's settings a controller may keep (OA-FLT-066).
fn scope_encode(s: &Surveillance, enc: &mut Enc) {
    option_encode(enc, s.profile.brightness_pct, Enc::u8);
    option_encode(enc, s.profile.pitch_um, Enc::u16);
    option_encode(enc, s.profile.distance_mm, Enc::u16);
    let (lat_e7, lon_e7, range_nm) = surveillance_view(s);
    enc.i32(lat_e7);
    enc.i32(lon_e7);
    enc.f64(range_nm);
}

/// Gives the scope the settings as the commands that made them did. A value the display refuses,
/// and a viewing profile the reader cannot come to, are refused by name.
fn scope_decode(s: &mut Surveillance, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    let brightness = option_decode(dec, Dec::u8)?;
    surveillance_set_brightness(s, brightness).map_err(|_| CodecError::BadValue("brightness"))?;
    let written = (option_decode(dec, Dec::u16)?, option_decode(dec, Dec::u16)?);
    if written != (s.profile.pitch_um, s.profile.distance_mm) {
        let (Some(pitch_um), Some(distance_mm)) = written else {
            return Err(CodecError::BadValue("viewing profile"));
        };
        surveillance_set_profile(s, pitch_um, distance_mm)
            .map_err(|_| CodecError::BadValue("viewing profile"))?;
    }
    let (lat_e7, lon_e7, range_nm) = (dec.i32()?, dec.i32()?, dec.f64()?);
    let (lat_now, lon_now, range_now) = surveillance_view(s);
    if (lat_e7, lon_e7, range_nm.to_bits()) != (lat_now, lon_now, range_now.to_bits()) {
        surveillance_set_view(s, lat_e7, lon_e7, range_nm)
            .map_err(|_| CodecError::BadValue("view"))?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "rest_state_tests.rs"]
mod tests;
