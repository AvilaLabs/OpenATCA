//! What the reports and plots the fusion applied in a frame say of their aircraft (OA-REG-098), read
//! after the advance that applied them.

use super::*;
use oa_track::fusion_params::KEY_RADAR_BASE;

/// Reads the record of the frame's advance, applies its key changes and empties the record.
pub(super) fn note_fused_frame(s: &mut Surveillance, time_ns: i64) {
    note_fused_altitudes(s);
    key_rename::apply_key_renames(s, time_ns);
    note_radar_altitude_evidence(s);
    note_fused_callsigns(s);
    if let Some(radar) = s.tracks.radar_mut() {
        radar.clear_applied();
    }
}

/// How much older than a plot what is kept of an aircraft's altitude is before the plot's takes its
/// place. Up to then the reports' own altitude and rate are the better ones; with it and the 5 s of
/// a terminal radar's scan the altitude is at most 10 s old.
const PLOT_ALTITUDE_AFTER_NS: i64 = 5_000_000_000;

/// Takes what the reports applied say of altitudes and rates, in the order they were applied. A
/// filter begun again forgets what was kept of the aircraft before; only an altitude the filter took
/// is kept, and none that is older than the one held. When the record had no room for a change,
/// what was kept stands and the loss is counted: dropping the altitude of every aircraft would take
/// the terrain warning from them all. Runs before the key changes, so that an address a radar
/// track takes has forgotten its last aircraft before the radar track's altitude is moved to it.
fn note_fused_altitudes(s: &mut Surveillance) {
    let Some(radar) = s.tracks.radar_mut() else {
        return;
    };
    // The list is taken out and put back, so its room is kept (OA-REG-081).
    let mut plotted = core::mem::take(&mut radar.altitude_scratch);
    plotted.clear();
    let (changes, lost) = radar.applied();
    let count = changes.len();
    s.baro_table_full = s.baro_table_full.saturating_add(lost);
    for index in 0..count {
        let changes = s.tracks.radar().map_or(&[][..], |r| r.applied().0);
        let Some(&change) = changes.get(index) else {
            break;
        };
        if let Some((key, at_ns)) = note_fused_change(s, change) {
            plotted.push((key, at_ns, NONE_I32));
        }
    }
    note_plotted_altitudes(s, &mut plotted);
    if let Some(radar) = s.tracks.radar_mut() {
        radar.altitude_scratch = plotted;
    }
}

/// One change of [`note_fused_altitudes`]. Gives back the address and the time of a plot whose
/// altitude the track of the address took.
pub(super) fn note_fused_change(s: &mut Surveillance, change: TrackChange) -> Option<(u32, i64)> {
    let (key, at_ns, altitude) = match change {
        TrackChange::Began { key, .. } => {
            forget_altitudes(s, key);
            return None;
        }
        TrackChange::ClockStepped { back: true } => {
            clear_after_time_step_back(s);
            return None;
        }
        TrackChange::Plotted { key, at_ns } => return Some((key, at_ns)),
        TrackChange::Taken {
            key,
            at_ns,
            altitude,
        } => (key, at_ns, altitude),
        TrackChange::Applied(report) if matches!(report.source, AppliedSource::Adsb(_)) => {
            (report.key, report.at_ns, report.altitude)
        }
        TrackChange::Applied(plot) => {
            return (plot.altitude.alt_ft != NONE_I32).then_some((plot.key, plot.at_ns));
        }
        TrackChange::Moved { .. } | TrackChange::ClockStepped { .. } => return None,
    };
    let rate_fpm = (altitude.vrate_fpm != NONE_I32).then_some(altitude.vrate_fpm);
    if altitude.alt_ft != NONE_I32 {
        note_baro_evidence(s, key, at_ns, altitude.alt_ft, rate_fpm);
    }
    keep_reported_rate(s, key, at_ns, rate_fpm);
    None
}

/// Keeps, for an aircraft whose reports have given no altitude for [`PLOT_ALTITUDE_AFTER_NS`], the
/// altitude of its track at the time of the newest plot of `plotted` (address, time) that gave it
/// one. It is the track's, as for a track of radar alone, and not the plot's own: from
/// steps of 100 ft over 4 s the rate would be wrong by 1,500 ft/min.
fn note_plotted_altitudes(s: &mut Surveillance, plotted: &mut Vec<(u32, i64, i32)>) {
    plotted.sort_unstable();
    plotted.dedup_by(|later, kept| {
        let same = later.0 == kept.0;
        if same {
            *kept = *later;
        }
        same
    });
    let out = &s.drain;
    for ((&key, &flags), &alt_ft) in out.addr.iter().zip(&out.flags).zip(&out.alt_ft) {
        if flags & O_HAS_ALT == 0 || !alt_ft.is_finite() {
            continue;
        }
        if let Ok(at) = plotted.binary_search_by_key(&key, |p| p.0) {
            if let Some(plot) = plotted.get_mut(at) {
                plot.2 = alt_ft.round() as i32;
            }
        }
    }
    for &(key, at_ns, alt_ft) in plotted.iter().filter(|plot| plot.2 != NONE_I32) {
        let past = |ns: i64| at_ns.saturating_sub(ns) >= PLOT_ALTITUDE_AFTER_NS;
        let silent = s.tracks.radar().and_then(|r| r.last_adsb_ns(key));
        let held = s.baro_seen.get(&key).map(BaroEvidence::source_ns);
        if silent.is_none_or(past) || held.is_none_or(past) {
            note_baro_evidence(s, key, at_ns, alt_ft, None);
        }
    }
}

/// Barometric evidence for the radar-keyed tracks of the drain (OA-REG-098). An address-keyed
/// track has its ADS-B reports' altitude and time; a radar-keyed track has none, so MSAW would
/// read its altitude age as unknown. Its Mode C altitude is the row's altitude and the time of
/// the newest measurement applied to it is the row's `meas_ns`, so that is what is noted, only
/// for a row with an altitude. A row whose track last took a plot with no altitude is aged by
/// that plot, not by the altitude: the radar path cannot tell them apart here, and the age is
/// never older than the true one.
fn note_radar_altitude_evidence(s: &mut Surveillance) {
    let Some(radar) = s.tracks.radar_mut() else {
        return;
    };
    // The scratch is taken out and put back, so the pass makes no allocation (OA-REG-081).
    let mut found = core::mem::take(&mut radar.altitude_scratch);
    found.clear();
    let out = &s.drain;
    for (i, &addr) in out.addr.iter().enumerate() {
        if addr < KEY_RADAR_BASE {
            continue;
        }
        let (Some(&flags), Some(&alt), Some(&meas)) =
            (out.flags.get(i), out.alt_ft.get(i), out.meas_ns.get(i))
        else {
            continue;
        };
        if flags & O_HAS_ALT != 0 && alt.is_finite() && meas != i64::MIN {
            found.push((addr, meas, alt.round() as i32));
        }
    }
    for &(addr, meas, alt) in &found {
        note_baro_evidence(s, addr, meas, alt, None);
    }
    if let Some(radar) = s.tracks.radar_mut() {
        radar.altitude_scratch = found;
    }
}

/// Takes the callsigns of the reports the fusion applied in the frame's advance, by the rule of a
/// session without radar: the one of the newest report of each track. A filter the fusion began
/// again is the track of the aircraft that reports there now: what was said before is dropped at
/// once, and only a report applied since is read. Of two reports of one time only the one the
/// fusion took is read.
pub(super) fn note_fused_callsigns(s: &mut Surveillance) {
    let Some(radar) = s.tracks.radar_mut() else {
        return;
    };
    // The lists are taken out and put back, so their room is kept (OA-REG-081).
    let mut offered = core::mem::take(&mut radar.offered);
    let mut begun = core::mem::take(&mut radar.begun);
    let mut same_time = core::mem::take(&mut radar.same_time);
    let (changes, lost) = radar.applied();
    if lost > 0 {
        // A change that did not fit could be a restart of any track: no callsign held stands, and
        // none is read before the next report (OA-CA-090 has the same rule).
        s.track_callsigns.clear();
        s.scope_callsigns = Callsigns::default();
        s.held_reports
            .extend(offered.iter().map(|r| (r.address, r.source_ns)));
        offered.clear();
    }
    // A track that begins with nothing applied to its address before has nothing to forget.
    begun.extend(changes.iter().filter_map(|change| match *change {
        TrackChange::Began { key, at_ns } | TrackChange::Moved { key, at_ns } => {
            radar.last_adsb_ns(key).map(|_| (key, at_ns))
        }
        _ => None,
    }));
    begun.sort_unstable();
    for &(address, _) in &begun {
        track_callsign_drop(s, address);
    }
    offered.sort_unstable_by_key(|report| (report.address, report.source_ns));
    mark_applied(s, &mut offered);
    for reports in offered.chunk_by(|a, b| a.address == b.address) {
        read_newest_callsign(s, reports, &begun, &mut same_time);
    }
    read_same_time(s, &offered, &mut same_time);
    offered.clear();
    begun.clear();
    same_time.clear();
    if let Some(radar) = s.tracks.radar_mut() {
        radar.offered = offered;
        radar.begun = begun;
        radar.same_time = same_time;
    }
    note_unread(s, []);
}

/// Marks the reports of `offered`, which is by address and time, that the fusion's record says it
/// applied: by address and time.
fn mark_applied(s: &Surveillance, offered: &mut [OfferedCallsign]) {
    let changes = s.tracks.radar().map_or(&[][..], |r| r.applied().0);
    for change in changes {
        let TrackChange::Applied(report) = change else {
            continue;
        };
        if !matches!(report.source, AppliedSource::Adsb(_)) {
            continue;
        }
        let of = (report.key, report.at_ns);
        let from = offered.partition_point(|r| (r.address, r.source_ns) < of);
        for offer in offered.iter_mut().skip(from) {
            if (offer.address, offer.source_ns) != of {
                break;
            }
            offer.applied = true;
        }
    }
}

/// Reads the callsign of those one aircraft gave in the frame: of the newest report applied that
/// names one, by time, and that the track was heard at its newest. `begun` has the filters begun in
/// the frame. Names of that time that do not agree go to `same_time`, and a newest report that is
/// not read to the list of the unread.
fn read_newest_callsign(
    s: &mut Surveillance,
    reports: &[OfferedCallsign],
    begun: &[(u32, i64)],
    same_time: &mut Vec<SameTime>,
) {
    let Some(last) = reports.last() else {
        return;
    };
    let address = last.address;
    let newest = s.tracks.radar().and_then(|r| r.last_adsb_ns(address));
    if newest.is_none_or(|read| read < last.source_ns) {
        // Refused, held by the clock gate, or the first of a track: not read.
        s.held_reports.push((address, last.source_ns));
    }
    let Some(newest) = newest else {
        return;
    };
    let after = begun.partition_point(|b| b.0 <= address);
    let began = after.checked_sub(1).and_then(|at| begun.get(at));
    let since = began.filter(|b| b.0 == address).map_or(i64::MIN, |b| b.1);
    if since > newest {
        // It was applied to the filter before the one the track has now.
        s.held_reports.push((address, newest));
        return;
    }
    let named = reports.iter().rev().find(|r| {
        r.callsign.is_some()
            && (since..=newest).contains(&r.source_ns)
            && (r.applied || r.source_ns == newest)
    });
    if let Some(at) = named.map(|r| r.source_ns) {
        let mut taken = reports.iter().filter(|r| r.source_ns == at);
        let first = taken.next().and_then(|r| r.callsign);
        if taken.all(|r| r.callsign == first) {
            read_fused_callsign(s, address, first, at);
        } else {
            same_time.push(SameTime {
                address,
                source_ns: at,
                applied_e7: None,
            });
        }
    }
    if named.is_none_or(|r| r.source_ns < newest) {
        read_fused_callsign(s, address, None, newest);
    }
}

/// Reads, of the reports of one address and time that say different things, the one whose position
/// the fusion's record says it applied. Where the record has none, or two of them gave that
/// position, which was taken is not known and none is read. Both lists are by address.
fn read_same_time(s: &mut Surveillance, offered: &[OfferedCallsign], same_time: &mut [SameTime]) {
    if same_time.is_empty() {
        return;
    }
    let changes = s.tracks.radar().map_or(&[][..], |r| r.applied().0);
    for change in changes {
        if let TrackChange::Applied(report) = change {
            let of = same_time.binary_search_by_key(&report.key, |t| t.address);
            let of = of.ok().and_then(|at| same_time.get_mut(at));
            if let (Some(of), AppliedSource::Adsb(_)) = (of, report.source) {
                if of.source_ns == report.at_ns {
                    of.applied_e7 = Some((report.lat_e7, report.lon_e7));
                }
            }
        }
    }
    for of in same_time.iter() {
        let from =
            offered.partition_point(|r| (r.address, r.source_ns) < (of.address, of.source_ns));
        let mut taken = offered
            .iter()
            .skip(from)
            .take_while(|r| (r.address, r.source_ns) == (of.address, of.source_ns))
            .filter(|r| Some(r.lat_lon_e7) == of.applied_e7)
            .peekable();
        let found = taken.peek().is_some();
        // One that names none says nothing against the one that does.
        let mut names = taken.filter_map(|r| r.callsign);
        let first = names.next();
        if found && names.all(|name| Some(name) == first) {
            read_fused_callsign(s, of.address, first, of.source_ns);
        } else {
            s.held_reports.push((of.address, of.source_ns));
        }
    }
}

/// Notes what the newest report applied of `address` says. What was said before a gap that ends a
/// track was said by the aircraft then on that address, and is no conflict.
fn read_fused_callsign(
    s: &mut Surveillance,
    address: u32,
    callsign: Option<[u8; 8]>,
    source_ns: i64,
) {
    let ended = s
        .track_callsigns
        .get(&address)
        .is_some_and(|held| source_ns.saturating_sub(held.source_ns) > s.tracker_drop_after_ns);
    if ended {
        track_callsign_drop(s, address);
    }
    track_callsign_note(s, address, callsign, source_ns);
}
