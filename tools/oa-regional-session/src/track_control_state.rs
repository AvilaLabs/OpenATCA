//! The track entries as bytes, part of the rest of the surveillance (OA-REG-155). Written is what
//! controllers entered and what has come of it; the areas themselves are the run's file, named by
//! its digest.

use super::*;
use crate::state_column::{column_decode, column_encode, option_decode, option_encode};
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};

/// The first table holding more than its bound, which no reader takes.
pub(crate) fn track_control_over(control: &TrackControl) -> Option<&'static str> {
    let TrackControl {
        marks,
        points,
        tags,
        tag_points,
        areas,
        releases,
        coasts,
        coast_points,
        acquired,
        acquired_capacity,
        counts: _,
        areas_sha256: _,
    } = control;
    [
        ("control.marks", marks.len(), MAX_MARKS),
        ("control.start_points", points.len(), MAX_START_POINTS),
        ("control.tags", tags.len(), MAX_TAGS),
        ("control.tag_points", tag_points.len(), MAX_TAG_POINTS),
        ("control.areas", areas.len(), MAX_AREAS),
        ("control.releases", releases.len(), MAX_RELEASES),
        ("control.coasts", coasts.len(), MAX_COASTS),
        ("control.coast_points", coast_points.len(), MAX_COASTS),
        ("control.acquired", acquired.len(), *acquired_capacity),
    ]
    .into_iter()
    .find_map(|(name, held, most)| (held > most).then_some(name))
}

/// Appends the track entries. The caller has refused a table over its bound
/// ([`track_control_over`]).
pub(crate) fn track_control_encode(control: &TrackControl, enc: &mut Enc) {
    let TrackControl {
        marks,
        points,
        tags,
        tag_points,
        areas,
        releases,
        coasts,
        coast_points,
        acquired,
        // The run's own: the track capacity `install_areas` is given.
        acquired_capacity: _,
        counts,
        areas_sha256,
    } = control;
    option_encode(enc, *areas_sha256, |e, digest| e.raw(&digest));
    column_encode(enc, areas, |e, area| {
        // The name and the polygon are the file's.
        let Area { id: _, poly: _, on } = area;
        e.bool(on);
    });
    column_encode(enc, marks, |e, mark| {
        let Mark {
            address,
            bits,
            gufi,
            plan_address,
            plan_code,
        } = mark;
        e.u32(address);
        e.u8(bits);
        e.u128(gufi);
        e.u32(plan_address);
        e.u16(plan_code);
    });
    column_encode(enc, points, |e, point| {
        let StartPoint {
            lat_e7,
            lon_e7,
            until_ns,
        } = point;
        e.i32(lat_e7);
        e.i32(lon_e7);
        e.i64(until_ns);
    });
    column_encode(enc, tags, |e, tag| {
        let ManualTag { key, gufi } = tag;
        e.u32(key);
        e.u128(gufi);
    });
    column_encode(enc, tag_points, |e, point| {
        let TagPoint {
            gufi,
            lat_e7,
            lon_e7,
            until_ns,
        } = point;
        e.u128(gufi);
        e.i32(lat_e7);
        e.i32(lon_e7);
        e.i64(until_ns);
    });
    column_encode(enc, releases, release_encode);
    column_encode(enc, coasts, coast_encode);
    column_encode(enc, coast_points, coast_point_encode);
    column_encode(enc, acquired, Enc::u32);
    counts_encode(*counts, enc);
}

fn release_encode(enc: &mut Enc, release: Release) {
    let Release {
        gufi,
        address,
        unit,
        time_ns,
        state,
        delay_min,
        release_at_ns,
        void_at_ns,
    } = release;
    enc.u128(gufi);
    enc.u32(address);
    enc.u8(unit);
    enc.i64(time_ns);
    enc.u8(match state {
        ReleaseState::Released => 0,
        ReleaseState::HoldForRelease => 1,
        ReleaseState::Withdrawn => 2,
    });
    enc.u32(delay_min);
    enc.i64(release_at_ns);
    enc.i64(void_at_ns);
}

fn release_decode(dec: &mut Dec<'_>) -> Result<Release, CodecError> {
    Ok(Release {
        gufi: dec.u128()?,
        address: dec.u32()?,
        unit: dec.u8()?,
        time_ns: dec.i64()?,
        state: match dec.u8()? {
            0 => ReleaseState::Released,
            1 => ReleaseState::HoldForRelease,
            2 => ReleaseState::Withdrawn,
            _ => return Err(CodecError::BadValue("control.releases")),
        },
        delay_min: dec.u32()?,
        release_at_ns: dec.i64()?,
        void_at_ns: dec.i64()?,
    })
}

fn coast_encode(enc: &mut Enc, coast: CoastTrack) {
    let CoastTrack {
        gufi,
        address,
        callsign,
        lat_e7,
        lon_e7,
        report_ns,
        speed_kt,
        unit,
    } = coast;
    enc.u128(gufi);
    enc.u32(address);
    enc.raw(&callsign);
    enc.i32(lat_e7);
    enc.i32(lon_e7);
    enc.i64(report_ns);
    enc.u32(speed_kt);
    enc.u8(unit);
}

fn coast_decode(dec: &mut Dec<'_>) -> Result<CoastTrack, CodecError> {
    Ok(CoastTrack {
        gufi: dec.u128()?,
        address: dec.u32()?,
        callsign: dec.arr()?,
        lat_e7: dec.i32()?,
        lon_e7: dec.i32()?,
        report_ns: dec.i64()?,
        speed_kt: dec.u32()?,
        unit: dec.u8()?,
    })
}

fn coast_point_encode(enc: &mut Enc, point: CoastPoint) {
    let CoastPoint {
        callsign,
        lat_e7,
        lon_e7,
        age_s,
        speed_kt,
        at_route_end,
    } = point;
    enc.raw(&callsign);
    enc.i32(lat_e7);
    enc.i32(lon_e7);
    enc.u32(age_s);
    enc.u32(speed_kt);
    enc.bool(at_route_end);
}

fn coast_point_decode(dec: &mut Dec<'_>) -> Result<CoastPoint, CodecError> {
    Ok(CoastPoint {
        callsign: dec.arr()?,
        lat_e7: dec.i32()?,
        lon_e7: dec.i32()?,
        age_s: dec.u32()?,
        speed_kt: dec.u32()?,
        at_route_end: dec.bool()?,
    })
}

fn counts_encode(counts: ControlCounts, enc: &mut Enc) {
    let ControlCounts {
        acquired_by_area,
        started_at_point,
        acquired_full,
        coast_handed_over,
        tag_joins_refused,
        tagged_at_point,
    } = counts;
    for count in [
        acquired_by_area,
        started_at_point,
        acquired_full,
        coast_handed_over,
        tag_joins_refused,
        tagged_at_point,
    ] {
        enc.u64(count);
    }
}

/// A table of at most `most` rows, given all its room when it holds any, as the entry that first
/// fills it does.
fn table_decode<'a, T>(
    dec: &mut Dec<'a>,
    into: &mut Vec<T>,
    most: usize,
    field: &'static str,
    one: impl Fn(&mut Dec<'a>) -> Result<T, CodecError>,
) -> Result<(), CodecError> {
    column_decode(dec, into, 0..=most, field, one)?;
    if !into.is_empty() {
        into.reserve_exact(most.saturating_sub(into.len()));
    }
    Ok(())
}

/// Whether each row's key is under the next one's, as a search of the table needs.
fn ascending<T, K: PartialOrd>(rows: &[T], key: impl Fn(&T) -> K) -> bool {
    rows.windows(2)
        .all(|pair| matches!(pair, [a, b] if key(a) < key(b)))
}

/// Whether no two rows are of one flight.
fn one_each<T>(rows: &[T], gufi: impl Fn(&T) -> u128) -> bool {
    rows.iter()
        .enumerate()
        .all(|(at, row)| rows.iter().take(at).all(|before| gufi(before) != gufi(row)))
}

/// Reads into `control`, given the run's area file or none as the writer's was, what
/// [`track_control_encode`] wrote.
pub(crate) fn track_control_decode(
    control: &mut TrackControl,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    let digest: Option<[u8; 32]> = option_decode(dec, |d| d.arr())?;
    refuse_unless(digest == control.areas_sha256, "control.areas_sha256")?;
    refuse_unless(dec.usize()? == control.areas.len(), "control.areas")?;
    for area in &mut control.areas {
        area.on = dec.bool()?;
    }
    table_decode(dec, &mut control.marks, MAX_MARKS, "control.marks", |d| {
        Ok(Mark {
            address: d.u32()?,
            bits: d.u8()?,
            gufi: d.u128()?,
            plan_address: d.u32()?,
            plan_code: d.u16()?,
        })
    })?;
    let known = DROPPED | SUSPENDED | FREED;
    refuse_unless(
        ascending(&control.marks, |m| m.address)
            && control
                .marks
                .iter()
                .all(|m| m.bits != 0 && m.bits & !known == 0),
        "control.marks",
    )?;
    let points = &mut control.points;
    table_decode(dec, points, MAX_START_POINTS, "control.start_points", |d| {
        Ok(StartPoint {
            lat_e7: d.i32()?,
            lon_e7: d.i32()?,
            until_ns: d.i64()?,
        })
    })?;
    table_decode(dec, &mut control.tags, MAX_TAGS, "control.tags", |d| {
        Ok(ManualTag {
            key: d.u32()?,
            gufi: d.u128()?,
        })
    })?;
    refuse_unless(ascending(&control.tags, |t| t.key), "control.tags")?;
    let waiting = &mut control.tag_points;
    table_decode(dec, waiting, MAX_TAG_POINTS, "control.tag_points", |d| {
        Ok(TagPoint {
            gufi: d.u128()?,
            lat_e7: d.i32()?,
            lon_e7: d.i32()?,
            until_ns: d.i64()?,
        })
    })?;
    held_decode(control, dec)
}

/// The releases, the coast tracks, the acquired addresses and the counts.
fn held_decode(control: &mut TrackControl, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    let releases = &mut control.releases;
    table_decode(
        dec,
        releases,
        MAX_RELEASES,
        "control.releases",
        release_decode,
    )?;
    refuse_unless(one_each(releases, |r| r.gufi), "control.releases")?;
    let coasts = &mut control.coasts;
    table_decode(dec, coasts, MAX_COASTS, "control.coasts", coast_decode)?;
    refuse_unless(one_each(coasts, |c| c.gufi), "control.coasts")?;
    column_decode(
        dec,
        &mut control.coast_points,
        0..=MAX_COASTS,
        "control.coast_points",
        coast_point_decode,
    )?;
    // `install_areas` reserved the room.
    let most = control.acquired_capacity;
    let acquired = std::sync::Arc::make_mut(&mut control.acquired);
    column_decode(dec, acquired, 0..=most, "control.acquired", |d| d.u32())?;
    refuse_unless(ascending(acquired, |a| *a), "control.acquired")?;
    control.counts = ControlCounts {
        acquired_by_area: dec.u64()?,
        started_at_point: dec.u64()?,
        acquired_full: dec.u64()?,
        coast_handed_over: dec.u64()?,
        tag_joins_refused: dec.u64()?,
        tagged_at_point: dec.u64()?,
    };
    Ok(())
}

#[cfg(test)]
#[path = "track_control_state_tests.rs"]
mod tests;
