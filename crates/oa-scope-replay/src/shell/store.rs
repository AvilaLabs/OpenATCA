//! Building the row store and the callsigns (**shell**, B1, C1, C6): these allocate, and they run
//! once per drain before the frames are made (offline build), so they are not part of the core's
//! per-frame work. The core ([`crate::core::rows`]) owns the data types and [`targets_at`]
//! (crate::core::rows::targets_at) reads them without allocating.
//!
//! The capacities are a parameter ([`StoreCaps`], [`MAX_CALLSIGN_REPORTS`] through
//! [`callsigns_build_with`]) so that a test can use small ones; the production values are the
//! constants of the core.

use crate::adapt::{row_flags, row_vrate_fpm};
use crate::core::rows::{
    alt_to_ft, meas_lag_of, velocity_of, AddrRows, CallsignStats, Callsigns, Row, RowColumns,
    RowStore, RowsError, StoreStats, MAX_CALLSIGN_REPORTS, MAX_ROWS_PER_ADDRESS,
    MAX_STORE_ADDRESSES, MAX_STORE_ROWS, RF_HAS_ALT, RF_REACQUIRED,
};
use oa_display::core::traffic::{NO_ALT, NO_U16};
use oa_track::{
    ident_conflict_emergency, r95_m_of, TrackOutput, IDENT_CONFLICT_MAX, NO_IDENT, NO_IDENT_NS,
};

/// The capacities of the store: addresses, rows of one address, rows in all.
// A7.2: cold struct, size guard waived (one per run).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoreCaps {
    pub addresses: usize,
    pub rows_per_address: usize,
    pub rows: usize,
}

/// The production capacities (see the analysis in the core).
pub const STORE_CAPS: StoreCaps = StoreCaps {
    addresses: MAX_STORE_ADDRESSES,
    rows_per_address: MAX_ROWS_PER_ADDRESS,
    rows: MAX_STORE_ROWS,
};

fn check_len(column: &'static str, got: usize, want: usize) -> Result<(), RowsError> {
    if got == want {
        Ok(())
    } else {
        Err(RowsError::ColumnLength { column, got, want })
    }
}

/// The time of the newest measurement of row `i`: 0 (unknown, OA-DSP-099) when the input has no
/// such column; `None` when the column is shorter than the row index (checked not to happen).
fn meas_at(cols: &RowColumns<'_>, i: usize) -> Option<i64> {
    cols.meas_ns.map_or(Some(0), |m| m.get(i).copied())
}

/// Adds the rows of `cols` at or after `keep_from_ns` (earlier ones are not needed for any frame,
/// and are counted as before the window). The column lengths and the room left in the store are
/// checked before any row is read; a row that cannot be added later (its address would be
/// the store's last, or its address is full) is refused and counted.
pub fn store_add(
    store: &mut RowStore,
    cols: &RowColumns<'_>,
    keep_from_ns: i64,
) -> Result<StoreStats, RowsError> {
    store_add_with(store, cols, keep_from_ns, &STORE_CAPS)
}

/// [`store_add`] with the capacities given.
pub fn store_add_with(
    store: &mut RowStore,
    cols: &RowColumns<'_>,
    keep_from_ns: i64,
    caps: &StoreCaps,
) -> Result<StoreStats, RowsError> {
    let n = cols.t_ns.len();
    check_len("addr", cols.addr.len(), n)?;
    check_len("ident", cols.ident.len(), n)?;
    check_len("ident_ns", cols.ident_ns.len(), n)?;
    check_len("ident_conflict", cols.ident_conflict.len(), n)?;
    check_len("lat_e7", cols.lat_e7.len(), n)?;
    check_len("lon_e7", cols.lon_e7.len(), n)?;
    check_len("vel_east_mps", cols.vel_east_mps.len(), n)?;
    check_len("vel_north_mps", cols.vel_north_mps.len(), n)?;
    check_len("r95_m", cols.r95_m.len(), n)?;
    check_len("alt_ft", cols.alt_ft.len(), n)?;
    check_len("vrate_fpm", cols.vrate_fpm.len(), n)?;
    check_len("flags", cols.flags.len(), n)?;
    cols.meas_ns
        .map_or(Ok(()), |m| check_len("meas_ns", m.len(), n))?;
    // Room, from the sizes the input declares, before the work (C7).
    let wanted = cols.t_ns.iter().filter(|&&t| t >= keep_from_ns).count();
    if store.rows.saturating_add(wanted) > caps.rows {
        return Err(RowsError::TooMany {
            what: "stored tracker rows",
            wanted: store.rows.saturating_add(wanted),
            max: caps.rows,
        });
    }
    let mut st = StoreStats {
        rows_in: n as u64,
        ..StoreStats::default()
    };
    for i in 0..n {
        let (
            Some(&t_ns),
            Some(&addr),
            Some(&ident),
            Some(&ident_ns),
            Some(&ident_conflict),
            Some(&lat_e7),
            Some(&lon_e7),
            Some(&ve),
            Some(&vn),
            Some(&r95),
            Some(&alt),
            Some(&vrate_fpm),
            Some(&flags),
            Some(meas_ns),
        ) = (
            cols.t_ns.get(i),
            cols.addr.get(i),
            cols.ident.get(i),
            cols.ident_ns.get(i),
            cols.ident_conflict.get(i),
            cols.lat_e7.get(i),
            cols.lon_e7.get(i),
            cols.vel_east_mps.get(i),
            cols.vel_north_mps.get(i),
            cols.r95_m.get(i),
            cols.alt_ft.get(i),
            cols.vrate_fpm.get(i),
            cols.flags.get(i),
            meas_at(cols, i),
        )
        else {
            st.missing_column += 1;
            continue;
        };
        add_row(
            store,
            caps,
            &mut st,
            keep_from_ns,
            RawRow {
                t_ns,
                addr,
                ident,
                ident_ns,
                ident_conflict,
                lat_e7,
                lon_e7,
                ve,
                vn,
                r95,
                alt,
                vrate_fpm,
                flags,
                meas_ns,
            },
        );
    }
    Ok(st)
}

/// [`store_add`] straight from a tracker output: each row's radius, vertical rate and flags are
/// worked out as it goes in, with no column copied first, and the stored result is the one
/// [`store_add`] gives for the columns [`crate::adapt::row_columns`] would make of `out`, with
/// `meas_ns` as the measurement time of each row (`None`: none known). The column lengths and the
/// room left are checked before any row is read, with the names `row_columns` columns would have.
pub fn store_add_output(
    store: &mut RowStore,
    out: &TrackOutput,
    meas_ns: Option<&[i64]>,
    keep_from_ns: i64,
) -> Result<StoreStats, RowsError> {
    let caps = &STORE_CAPS;
    let n = out.t_ns.len();
    check_len("addr", out.addr.len(), n)?;
    check_len("ident", out.ident.len(), n)?;
    check_len("ident_ns", out.ident_ns.len(), n)?;
    check_len("ident_conflict", out.ident_conflict.len(), n)?;
    check_len("lat_e7", out.lat_e7.len(), n)?;
    check_len("lon_e7", out.lon_e7.len(), n)?;
    check_len("vel_east_mps", out.vel_east_mps.len(), n)?;
    check_len("vel_north_mps", out.vel_north_mps.len(), n)?;
    check_len("r95_m", out.pos_cov_m2.len(), n)?;
    check_len("alt_ft", out.alt_ft.len(), n)?;
    // The rate column is as long as the shortest of the three it is made from.
    let vrate_len = out
        .flags
        .len()
        .min(out.vrate_fpm.len())
        .min(out.vrate_var_fps2.len());
    check_len("vrate_fpm", vrate_len, n)?;
    check_len("flags", out.flags.len(), n)?;
    meas_ns.map_or(Ok(()), |m| check_len("meas_ns", m.len(), n))?;
    let wanted = out.t_ns.iter().filter(|&&t| t >= keep_from_ns).count();
    if store.rows.saturating_add(wanted) > caps.rows {
        return Err(RowsError::TooMany {
            what: "stored tracker rows",
            wanted: store.rows.saturating_add(wanted),
            max: caps.rows,
        });
    }
    let mut st = StoreStats {
        rows_in: n as u64,
        ..StoreStats::default()
    };
    for i in 0..n {
        let (
            Some(&t_ns),
            Some(&addr),
            Some(&ident),
            Some(&ident_ns),
            Some(&ident_conflict),
            Some(&lat_e7),
            Some(&lon_e7),
            Some(&ve),
            Some(&vn),
            Some(pos_cov),
            Some(&alt),
            Some(&o_flags),
            Some(&rate),
            Some(&rate_var),
            Some(meas_ns),
        ) = (
            out.t_ns.get(i),
            out.addr.get(i),
            out.ident.get(i),
            out.ident_ns.get(i),
            out.ident_conflict.get(i),
            out.lat_e7.get(i),
            out.lon_e7.get(i),
            out.vel_east_mps.get(i),
            out.vel_north_mps.get(i),
            out.pos_cov_m2.get(i),
            out.alt_ft.get(i),
            out.flags.get(i),
            out.vrate_fpm.get(i),
            out.vrate_var_fps2.get(i),
            meas_ns.map_or(Some(0), |m| m.get(i).copied()),
        )
        else {
            st.missing_column += 1;
            continue;
        };
        add_row(
            store,
            caps,
            &mut st,
            keep_from_ns,
            RawRow {
                t_ns,
                addr,
                ident,
                ident_ns,
                ident_conflict,
                lat_e7,
                lon_e7,
                ve,
                vn,
                r95: r95_m_of(pos_cov),
                alt,
                vrate_fpm: row_vrate_fpm(o_flags, rate, rate_var),
                flags: row_flags(o_flags),
                meas_ns,
            },
        );
    }
    Ok(st)
}

/// One input row as the values [`add_row`] reads, from either column source.
struct RawRow {
    t_ns: i64,
    addr: u32,
    ident: u16,
    ident_ns: i64,
    ident_conflict: u8,
    lat_e7: i32,
    lon_e7: i32,
    ve: f32,
    vn: f32,
    r95: f64,
    alt: f32,
    vrate_fpm: i16,
    flags: u16,
    meas_ns: i64,
}

/// The stored row of an input row and its address, or `None` (counted in `stats`) when the row is
/// before the window or not one to keep.
fn make_row(stats: &mut StoreStats, keep_from_ns: i64, raw: RawRow) -> Option<(u32, Row)> {
    let RawRow {
        t_ns,
        addr,
        ident,
        ident_ns,
        ident_conflict,
        lat_e7,
        lon_e7,
        ve,
        vn,
        r95,
        alt,
        vrate_fpm,
        flags,
        meas_ns,
    } = raw;
    if t_ns < keep_from_ns {
        stats.before_window += 1;
        return None;
    }
    let unavailable = ident == NO_IDENT && ident_ns == NO_IDENT_NS && ident_conflict == 0;
    let conflicted = ident == NO_IDENT
        && ident_ns != NO_IDENT_NS
        && (1..=IDENT_CONFLICT_MAX).contains(&ident_conflict);
    let observed = ident <= 0o7777 && ident_ns != NO_IDENT_NS && ident_conflict == 0;
    if !(unavailable || conflicted || observed) {
        stats.invalid_identity = stats.invalid_identity.saturating_add(1);
        return None;
    }
    stats.velocity_not_finite += u64::from(!ve.is_finite() || !vn.is_finite());
    let (gs_dkt, track_ddeg) = velocity_of(ve, vn);
    if gs_dkt >= NO_U16 - 1 {
        stats.speed_clamped += 1;
    }
    let alt_ft = if flags & RF_HAS_ALT != 0 {
        if alt.is_finite() {
            let (a, clamped) = alt_to_ft(alt);
            stats.alt_clamped += u64::from(clamped);
            a
        } else {
            stats.alt_not_finite += 1;
            NO_ALT
        }
    } else {
        NO_ALT
    };
    let r95_m = if r95.is_finite() && r95 <= f64::from(f32::MAX) {
        r95 as f32
    } else {
        stats.r95_bad += 1;
        f32::NAN
    };
    // A conflict carries the emergency code among the conflicting ones (or `NO_IDENT`), so the
    // display can mark it instead of hiding it.
    let ident = if conflicted {
        ident_conflict_emergency(ident_conflict)
    } else {
        ident
    };
    let row = Row {
        t_ns,
        ident,
        ident_ns,
        meas_lag_ms: meas_lag_of(t_ns, meas_ns),
        ident_conflict,
        lat_e7,
        lon_e7,
        alt_ft,
        r95_m,
        gs_dkt,
        track_ddeg,
        vrate_fpm,
        flags,
    };
    Some((addr, row))
}

/// Puts a row at the end of the columns of its address.
fn push_row(v: &mut AddrRows, row: &Row) {
    v.t_ns.push(row.t_ns);
    v.ident.push(row.ident);
    v.ident_ns.push(row.ident_ns);
    v.meas_lag_ms.push(row.meas_lag_ms);
    v.ident_conflict.push(row.ident_conflict);
    v.lat_e7.push(row.lat_e7);
    v.lon_e7.push(row.lon_e7);
    v.alt_ft.push(row.alt_ft);
    v.r95_m.push(row.r95_m);
    v.gs_dkt.push(row.gs_dkt);
    v.track_ddeg.push(row.track_ddeg);
    v.vrate_fpm.push(row.vrate_fpm);
    v.flags.push(row.flags);
    if row.flags & RF_REACQUIRED != 0 {
        v.reacq_t.push(row.t_ns);
    }
}

/// Adds one row to the store, or counts why not in `stats`.
fn add_row(
    store: &mut RowStore,
    caps: &StoreCaps,
    stats: &mut StoreStats,
    keep_from_ns: i64,
    raw: RawRow,
) {
    let Some((addr, row)) = make_row(stats, keep_from_ns, raw) else {
        return;
    };
    // An address whose rows `store_reset` cleared and that has none yet is not known: it counts
    // for no address of the table, as it would not in a store built from nothing. With room left in
    // the table the address is taken either way, in one lookup.
    let room = store.by_addr.len() < caps.addresses || {
        let known = store.by_addr.get(&addr).is_some_and(|v| !v.t_ns.is_empty());
        known || room_for_address(store, caps)
    };
    if !room {
        stats.address_table_full += 1;
        return;
    }
    let Some(v) = store.by_addr.get_or_insert(addr) else {
        stats.missing_column += 1;
        return;
    };
    if v.t_ns.len() >= caps.rows_per_address {
        stats.address_rows_full += 1;
        return;
    }
    push_row(v, &row);
    store.rows += 1;
    stats.kept += 1;
}

/// Whether the table has room for one more address, taking out the addresses with no rows first
/// when it has none.
fn room_for_address(store: &mut RowStore, caps: &StoreCaps) -> bool {
    if store.by_addr.len() < caps.addresses {
        return true;
    }
    store_drop_unused(store);
    store.by_addr.len() < caps.addresses
}

/// Empties the store of its rows for the next frame but keeps the room its columns grew to, so the
/// next frame's rows go in without allocating. What a store holds after [`store_add`] and
/// [`store_finish`] on a reset store, and [`store_drop_unused`], is what a store built from nothing
/// holds, whatever the store held before (when no address is given room for no rows).
pub fn store_reset(store: &mut RowStore) {
    for v in store.by_addr.slots_mut() {
        v.t_ns.clear();
        v.ident.clear();
        v.ident_ns.clear();
        v.meas_lag_ms.clear();
        v.ident_conflict.clear();
        v.lat_e7.clear();
        v.lon_e7.clear();
        v.alt_ft.clear();
        v.r95_m.clear();
        v.gs_dkt.clear();
        v.track_ddeg.clear();
        v.vrate_fpm.clear();
        v.flags.clear();
        v.reacq_t.clear();
    }
    store.rows = 0;
}

/// Takes out the addresses with no rows (those a reset store kept room for and the frame did not
/// give a row), which frees their columns.
pub fn store_drop_unused(store: &mut RowStore) {
    store.by_addr.drop_empty();
}

/// The bytes the store's columns have room for.
pub fn store_reserved_bytes(store: &RowStore) -> usize {
    use std::mem::size_of;
    store
        .by_addr
        .slots()
        .map(|v| {
            v.t_ns.capacity() * size_of::<i64>()
                + v.ident.capacity() * size_of::<u16>()
                + v.ident_ns.capacity() * size_of::<i64>()
                + v.meas_lag_ms.capacity() * size_of::<u32>()
                + v.ident_conflict.capacity() * size_of::<u8>()
                + v.lat_e7.capacity() * size_of::<i32>()
                + v.lon_e7.capacity() * size_of::<i32>()
                + v.alt_ft.capacity() * size_of::<i32>()
                + v.r95_m.capacity() * size_of::<f32>()
                + v.gs_dkt.capacity() * size_of::<u16>()
                + v.track_ddeg.capacity() * size_of::<u16>()
                + v.vrate_fpm.capacity() * size_of::<i16>()
                + v.flags.capacity() * size_of::<u16>()
                + v.reacq_t.capacity() * size_of::<i64>()
        })
        .sum()
}

/// `col` reordered by `order` (the old index of each new position), in place, with `work` as the
/// room for the cycles; false, with `col` unchanged, when `col` is not as long as `order` or an
/// index is out of range (cannot happen: the order is built from the time column, and every column
/// has its length).
fn gather<T: Copy>(col: &mut [T], order: &[(i64, u32)], work: &mut Vec<u32>) -> bool {
    let n = order.len();
    if col.len() != n || order.iter().any(|k| k.1 as usize >= n) {
        return false;
    }
    work.clear();
    work.extend(order.iter().map(|k| k.1));
    for start in 0..n {
        if work.get(start) == u32::try_from(start).ok().as_ref() {
            continue;
        }
        let Some(&held) = col.get(start) else {
            return false;
        };
        let mut at = start;
        loop {
            let Some(from) = work.get(at).map(|&k| k as usize) else {
                return false;
            };
            if let Some(w) = work.get_mut(at) {
                *w = u32::try_from(at).unwrap_or(u32::MAX);
            }
            if from == start {
                if let Some(c) = col.get_mut(at) {
                    *c = held;
                }
                break;
            }
            let Some(&moved) = col.get(from) else {
                return false;
            };
            if let Some(c) = col.get_mut(at) {
                *c = moved;
            }
            at = from;
        }
    }
    true
}

/// Puts every address's rows in time order (stable, so equal times keep the tracker's order).
/// Returns the number of addresses whose rows could not be ordered (cannot happen; it is a count,
/// not a panic, and the caller fails the run on it). An address whose rows are in order is left
/// as it is, and the others are reordered in place with the store's own room, so a frame of
/// ordered rows allocates nothing.
pub fn store_finish(store: &mut RowStore) -> u64 {
    let mut failed = 0u64;
    let RowStore {
        by_addr,
        order,
        work,
        ..
    } = store;
    for v in by_addr.slots_mut() {
        if v.t_ns.is_sorted() {
            continue;
        }
        order.clear();
        order.extend(v.t_ns.iter().copied().zip(0u32..));
        order.sort_by_key(|k| k.0);
        let ok = gather(&mut v.t_ns, order, work)
            && gather(&mut v.ident, order, work)
            && gather(&mut v.ident_ns, order, work)
            && gather(&mut v.meas_lag_ms, order, work)
            && gather(&mut v.ident_conflict, order, work)
            && gather(&mut v.lat_e7, order, work)
            && gather(&mut v.lon_e7, order, work)
            && gather(&mut v.alt_ft, order, work)
            && gather(&mut v.r95_m, order, work)
            && gather(&mut v.gs_dkt, order, work)
            && gather(&mut v.track_ddeg, order, work)
            && gather(&mut v.vrate_fpm, order, work)
            && gather(&mut v.flags, order, work);
        v.reacq_t.sort_unstable();
        failed += u64::from(!ok);
    }
    failed
}

/// `cs` with its trailing spaces and NULs all NUL, so that padding does not make two spellings
/// of one callsign differ.
fn normalise_callsign(cs: [u8; 8]) -> [u8; 8] {
    let mut out = cs;
    let mut tail = true;
    for b in out.iter_mut().rev() {
        if tail && (*b == b' ' || *b == 0) {
            *b = 0;
        } else {
            tail = false;
        }
    }
    out
}

/// The callsigns heard: the report columns of one length. An empty callsign is not a change. Two
/// different callsigns at one (address, time) are a conflict at that instant (E6), whatever the
/// order they came in; the next report with a callsign ends it.
pub fn callsigns_build(
    time_ns: &[i64],
    icao: &[u32],
    callsign: &[[u8; 8]],
) -> Result<(Callsigns, CallsignStats), RowsError> {
    callsigns_build_with(time_ns, icao, callsign, MAX_CALLSIGN_REPORTS)
}

/// [`callsigns_build`] taking at most `max_reports` reports.
pub fn callsigns_build_with(
    time_ns: &[i64],
    icao: &[u32],
    callsign: &[[u8; 8]],
    max_reports: usize,
) -> Result<(Callsigns, CallsignStats), RowsError> {
    check_len("icao", icao.len(), time_ns.len())?;
    check_len("callsign", callsign.len(), time_ns.len())?;
    if time_ns.len() > max_reports {
        return Err(RowsError::TooMany {
            what: "reports for callsigns",
            wanted: time_ns.len(),
            max: max_reports,
        });
    }
    let mut st = CallsignStats {
        reports_in: time_ns.len() as u64,
        ..CallsignStats::default()
    };
    let mut all: Vec<(i64, u32, [u8; 8])> = Vec::new();
    for ((&t, &a), &cs) in time_ns.iter().zip(icao).zip(callsign) {
        // A callsign padded with spaces and one padded with NULs are the same callsign, and a
        // callsign of spaces only is none.
        let cs = normalise_callsign(cs);
        if cs.first().is_some_and(|&b| b != 0) {
            all.push((t, a, cs));
        } else {
            st.empty += 1;
        }
    }
    all.sort_unstable();
    let mut out = Callsigns::default();
    let mut at = 0usize;
    while let Some(&(t, a, first)) = all.get(at) {
        // The group of this (time, address), sorted by callsign: two ends that differ mean a
        // conflict, whatever else is between them.
        let mut end = at;
        while all.get(end).is_some_and(|x| x.0 == t && x.1 == a) {
            end += 1;
        }
        let last = end
            .checked_sub(1)
            .and_then(|e| all.get(e))
            .map_or(first, |x| x.2);
        let conflict = last != first;
        st.conflicts += u64::from(conflict);
        let cs = if conflict { [0; 8] } else { first };
        let v = out.by_addr.entry(a).or_default();
        let same = v.callsign.last() == Some(&cs) && v.conflict.last() == Some(&conflict);
        if !same {
            v.t_ns.push(t);
            v.callsign.push(cs);
            v.conflict.push(conflict);
            st.changes += 1;
        }
        at = end;
    }
    Ok((out, st))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

    use super::*;
    use crate::core::rows::{store_addresses, store_rows, AddrRows};

    /// Rows of one address in time order 3, 1, 2, every column carrying the row's own number.
    fn unsorted() -> AddrRows {
        let by = |v: [i64; 3]| v.to_vec();
        AddrRows {
            t_ns: by([3, 1, 2]),
            ident: vec![13, 11, 12],
            ident_ns: by([23, 21, 22]),
            meas_lag_ms: vec![33, 31, 32],
            ident_conflict: vec![3, 1, 2],
            lat_e7: vec![43, 41, 42],
            lon_e7: vec![53, 51, 52],
            alt_ft: vec![63, 61, 62],
            r95_m: vec![73.0, 71.0, 72.0],
            gs_dkt: vec![83, 81, 82],
            track_ddeg: vec![93, 91, 92],
            vrate_fpm: vec![103, 101, 102],
            flags: vec![113, 111, 112],
            reacq_t: by([9, 5, 7]),
        }
    }

    fn store_of(rows: AddrRows) -> RowStore {
        let mut s = RowStore::default();
        s.by_addr.insert(1, rows);
        s
    }

    // REQ: OA-DSP-099
    #[test]
    fn finishing_puts_every_column_in_time_order_together() {
        let mut s = store_of(unsorted());
        assert_eq!(store_finish(&mut s), 0);
        let v = &s.by_addr[&1];
        assert_eq!(v.t_ns, [1, 2, 3]);
        assert_eq!(v.ident, [11, 12, 13]);
        assert_eq!(v.ident_ns, [21, 22, 23]);
        assert_eq!(v.meas_lag_ms, [31, 32, 33]);
        assert_eq!(v.ident_conflict, [1, 2, 3]);
        assert_eq!(v.lat_e7, [41, 42, 43]);
        assert_eq!(v.lon_e7, [51, 52, 53]);
        assert_eq!(v.alt_ft, [61, 62, 63]);
        assert_eq!(v.r95_m, [71.0, 72.0, 73.0]);
        assert_eq!(v.gs_dkt, [81, 82, 83]);
        assert_eq!(v.track_ddeg, [91, 92, 93]);
        assert_eq!(v.vrate_fpm, [101, 102, 103]);
        assert_eq!(v.flags, [111, 112, 113]);
        assert_eq!(v.reacq_t, [5, 7, 9]);
    }

    // REQ: OA-DSP-099
    #[test]
    fn a_column_that_cannot_be_ordered_is_counted_for_its_address() {
        // Each column, short by one row, fails its address (and only that one).
        type Cut = fn(&mut AddrRows);
        let cuts: [Cut; 12] = [
            |v| {
                v.ident.pop();
            },
            |v| {
                v.ident_ns.pop();
            },
            |v| {
                v.meas_lag_ms.pop();
            },
            |v| {
                v.ident_conflict.pop();
            },
            |v| {
                v.lat_e7.pop();
            },
            |v| {
                v.lon_e7.pop();
            },
            |v| {
                v.alt_ft.pop();
            },
            |v| {
                v.r95_m.pop();
            },
            |v| {
                v.gs_dkt.pop();
            },
            |v| {
                v.track_ddeg.pop();
            },
            |v| {
                v.vrate_fpm.pop();
            },
            |v| {
                v.flags.pop();
            },
        ];
        for (k, cut) in cuts.iter().enumerate() {
            let mut bad = unsorted();
            cut(&mut bad);
            let mut s = store_of(bad);
            s.by_addr.insert(2, unsorted());
            assert_eq!(store_finish(&mut s), 1, "column {k}");
            assert_eq!(s.by_addr[&2].t_ns, [1, 2, 3], "column {k}");
        }
    }

    // REQ: OA-DSP-099
    #[test]
    fn a_column_longer_than_the_time_column_is_counted_too() {
        let mut bad = unsorted();
        bad.flags.push(0);
        let mut s = store_of(bad);
        assert_eq!(store_finish(&mut s), 1);
    }

    /// One row of a random frame, a value for each column of [`RowColumns`] in turn.
    type Raw = (
        i64,
        u32,
        u16,
        i64,
        u8,
        i32,
        i32,
        f32,
        f32,
        f64,
        f32,
        i16,
        u16,
        i64,
    );

    /// A pseudo-random sequence for the frames below.
    fn next(state: &mut u64) -> u64 {
        *state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        *state >> 33
    }

    /// The columns of one random frame: rows over a pool of addresses, out of time order, some
    /// before the window, some with a bad identity, a bad speed or no altitude.
    fn random_frame(state: &mut u64, pool: u64) -> Vec<Raw> {
        let n = next(state) % 60;
        (0..n)
            .map(|_| {
                let r = next(state);
                let bad_identity = r % 11 == 0;
                (
                    i64::try_from(next(state) % 40).unwrap_or(0),
                    u32::try_from(next(state) % pool).unwrap_or(0) + 1,
                    if bad_identity { 0o7777 + 1 } else { 0o1200 },
                    5,
                    0,
                    i32::try_from(next(state) % 1_000_000).unwrap_or(0),
                    i32::try_from(next(state) % 1_000_000).unwrap_or(0),
                    if r % 13 == 0 { f32::NAN } else { 100.0 },
                    -30.0,
                    if r % 17 == 0 { f64::NAN } else { 300.0 },
                    30_000.0,
                    0,
                    (if r % 5 == 0 { RF_REACQUIRED } else { 0 })
                        | (if r % 3 == 0 { RF_HAS_ALT } else { 0 }),
                    i64::try_from(next(state) % 40).unwrap_or(0),
                )
            })
            .collect()
    }

    fn add_frame(store: &mut RowStore, rows: &[Raw], caps: &StoreCaps) -> StoreStats {
        let col = |f: fn(&Raw) -> i64| -> Vec<i64> { rows.iter().map(f).collect() };
        let t_ns = col(|r| r.0);
        let addr: Vec<u32> = rows.iter().map(|r| r.1).collect();
        let ident: Vec<u16> = rows.iter().map(|r| r.2).collect();
        let ident_ns = col(|r| r.3);
        let ident_conflict: Vec<u8> = rows.iter().map(|r| r.4).collect();
        let lat: Vec<i32> = rows.iter().map(|r| r.5).collect();
        let lon: Vec<i32> = rows.iter().map(|r| r.6).collect();
        let ve: Vec<f32> = rows.iter().map(|r| r.7).collect();
        let vn: Vec<f32> = rows.iter().map(|r| r.8).collect();
        let r95: Vec<f64> = rows.iter().map(|r| r.9).collect();
        let alt: Vec<f32> = rows.iter().map(|r| r.10).collect();
        let vr: Vec<i16> = rows.iter().map(|r| r.11).collect();
        let flags: Vec<u16> = rows.iter().map(|r| r.12).collect();
        let meas = col(|r| r.13);
        let cols = RowColumns {
            t_ns: &t_ns,
            addr: &addr,
            ident: &ident,
            ident_ns: &ident_ns,
            ident_conflict: &ident_conflict,
            lat_e7: &lat,
            lon_e7: &lon,
            vel_east_mps: &ve,
            vel_north_mps: &vn,
            r95_m: &r95,
            alt_ft: &alt,
            vrate_fpm: &vr,
            flags: &flags,
            meas_ns: Some(&meas),
        };
        store_add_with(store, &cols, 10, caps).expect("the frame fits the store")
    }

    // A store kept from frame to frame holds, after each frame, what a store built from nothing
    // holds: the same rows in the same order, the same addresses, the same counts of what was
    // refused, whatever the frames before it held, and with the tables small enough to be full.
    // REQ: OA-DSP-099
    #[test]
    fn a_kept_store_holds_what_a_fresh_one_holds_after_every_random_frame() {
        let small = StoreCaps {
            addresses: 12,
            rows_per_address: 2,
            rows: 1_000,
        };
        for (caps, pool) in [(STORE_CAPS, 30u64), (small, 30), (small, 8), (small, 100)] {
            let mut state = 0x5eed_u64 ^ pool;
            let mut kept = RowStore::default();
            let (mut refused, mut table_full, mut shrank, mut regrown) = (0u64, 0u64, false, false);
            let mut reserved = 0usize;
            for frame in 0..300 {
                let rows = random_frame(&mut state, pool);
                let mut fresh = RowStore::default();
                let want = add_frame(&mut fresh, &rows, &caps);
                assert_eq!(store_finish(&mut fresh), 0);
                store_reset(&mut kept);
                let got = add_frame(&mut kept, &rows, &caps);
                assert_eq!(store_finish(&mut kept), 0);
                store_drop_unused(&mut kept);
                assert_eq!(got, want, "frame {frame}, caps {caps:?}");
                // Compared by what they print: a NaN column value is not equal to itself.
                assert!(
                    format!("{kept:?}") == format!("{fresh:?}"),
                    "frame {frame}, caps {caps:?}"
                );
                refused += got.address_table_full + got.address_rows_full;
                table_full += got.address_table_full;
                let now = store_reserved_bytes(&kept);
                shrank |= now < reserved;
                regrown |= now > reserved;
                reserved = now;
            }
            // The small tables were full in some frames, and the kept room went both ways.
            assert!(
                caps.addresses == STORE_CAPS.addresses || refused > 0,
                "{caps:?} {pool}"
            );
            assert!(shrank && regrown, "{caps:?} {pool}");
            assert!(
                caps.addresses == STORE_CAPS.addresses || table_full > 0 || pool < 12,
                "{caps:?} {pool}"
            );
        }
    }

    // Resetting keeps the room: the same frame again adds no room, and a store nothing was ever
    // added to has none.
    // REQ: OA-DSP-099
    #[test]
    fn a_reset_store_keeps_the_room_its_columns_grew_to() {
        let mut state = 7u64;
        let mut kept = RowStore::default();
        assert_eq!(store_reserved_bytes(&kept), 0);
        let rows = random_frame(&mut state, 20);
        let rows: Vec<_> = rows.into_iter().filter(|r| r.0 >= 10).collect();
        add_frame(&mut kept, &rows, &STORE_CAPS);
        assert_eq!(store_finish(&mut kept), 0);
        let grown = store_reserved_bytes(&kept);
        assert!(grown > 0);
        store_reset(&mut kept);
        assert_eq!(store_rows(&kept), 0);
        assert_eq!(store_reserved_bytes(&kept), grown);
        add_frame(&mut kept, &rows, &STORE_CAPS);
        assert_eq!(store_finish(&mut kept), 0);
        assert_eq!(store_reserved_bytes(&kept), grown);
        // An address with no row this frame is dropped with its room.
        store_reset(&mut kept);
        store_drop_unused(&mut kept);
        assert_eq!(store_addresses(&kept), 0);
        assert_eq!(store_reserved_bytes(&kept), 0);
    }

    // The room is the sum of every column's capacity times its element: ten of each is 47 bytes a
    // row (the thirteen columns) and 8 more for the reacquired time.
    // REQ: OA-DSP-099
    #[test]
    fn the_room_of_a_store_is_every_columns_capacity_times_its_element() {
        let mut s = RowStore::default();
        let ten = |n: usize| AddrRows {
            t_ns: Vec::with_capacity(n),
            ident: Vec::with_capacity(n),
            ident_ns: Vec::with_capacity(n),
            meas_lag_ms: Vec::with_capacity(n),
            ident_conflict: Vec::with_capacity(n),
            lat_e7: Vec::with_capacity(n),
            lon_e7: Vec::with_capacity(n),
            alt_ft: Vec::with_capacity(n),
            r95_m: Vec::with_capacity(n),
            gs_dkt: Vec::with_capacity(n),
            track_ddeg: Vec::with_capacity(n),
            vrate_fpm: Vec::with_capacity(n),
            flags: Vec::with_capacity(n),
            reacq_t: Vec::with_capacity(n),
        };
        s.by_addr.insert(1, ten(10));
        assert_eq!(store_reserved_bytes(&s), 10 * (47 + 8));
        s.by_addr.insert(2, ten(3));
        assert_eq!(store_reserved_bytes(&s), 13 * (47 + 8));
    }

    /// The store as it was when its addresses were a tree map: the oracle of the sorted table.
    #[derive(Default)]
    struct MapStore {
        by_addr: std::collections::BTreeMap<u32, AddrRows>,
        rows: usize,
    }

    fn map_add(m: &mut MapStore, caps: &StoreCaps, stats: &mut StoreStats, raw: RawRow) {
        let Some((addr, row)) = make_row(stats, 10, raw) else {
            return;
        };
        let known = m.by_addr.get(&addr).is_some_and(|v| !v.t_ns.is_empty());
        if !known && m.by_addr.len() >= caps.addresses {
            m.by_addr.retain(|_, v| !v.t_ns.is_empty());
            if m.by_addr.len() >= caps.addresses {
                stats.address_table_full += 1;
                return;
            }
        }
        let v = m.by_addr.entry(addr).or_default();
        if v.t_ns.len() >= caps.rows_per_address {
            stats.address_rows_full += 1;
            return;
        }
        push_row(v, &row);
        m.rows += 1;
        stats.kept += 1;
    }

    /// `col` reordered by `order` into a new vector, as the store did before it went in place.
    fn map_gather<T: Copy>(col: &mut Vec<T>, order: &[(i64, u32)]) -> bool {
        let new: Vec<T> = order
            .iter()
            .filter_map(|k| col.get(k.1 as usize).copied())
            .collect();
        if col.len() != order.len() || new.len() != order.len() {
            return false;
        }
        *col = new;
        true
    }

    fn map_finish(m: &mut MapStore) -> u64 {
        let mut failed = 0;
        for v in m.by_addr.values_mut() {
            if v.t_ns.is_sorted() {
                continue;
            }
            let mut order: Vec<(i64, u32)> = v.t_ns.iter().copied().zip(0u32..).collect();
            order.sort_by_key(|k| k.0);
            let ok = map_gather(&mut v.t_ns, &order)
                && map_gather(&mut v.ident, &order)
                && map_gather(&mut v.ident_ns, &order)
                && map_gather(&mut v.meas_lag_ms, &order)
                && map_gather(&mut v.ident_conflict, &order)
                && map_gather(&mut v.lat_e7, &order)
                && map_gather(&mut v.lon_e7, &order)
                && map_gather(&mut v.alt_ft, &order)
                && map_gather(&mut v.r95_m, &order)
                && map_gather(&mut v.gs_dkt, &order)
                && map_gather(&mut v.track_ddeg, &order)
                && map_gather(&mut v.vrate_fpm, &order)
                && map_gather(&mut v.flags, &order);
            v.reacq_t.sort_unstable();
            failed += u64::from(!ok);
        }
        failed
    }

    // REQ: OA-DSP-140
    #[test]
    fn the_sorted_table_equals_the_map_it_replaced_over_2000_random_sequences() {
        let small = StoreCaps {
            addresses: 9,
            rows_per_address: 3,
            rows: 1_000_000,
        };
        let big = StoreCaps {
            rows: 1_000_000,
            ..STORE_CAPS
        };
        let mut state = 0xA11C_E5ED_u64;
        let (mut full_table, mut full_address, mut inserted_between) = (0u64, 0u64, 0u64);
        for case in 0..2_000u64 {
            let caps = if case % 3 == 0 { small } else { big };
            let pool = [4, 9, 30, 200][(case % 4) as usize];
            let mut table = RowStore::default();
            let mut map = MapStore::default();
            for frame in 0..6 {
                if next(&mut state) % 4 != 0 {
                    store_reset(&mut table);
                    map.rows = 0;
                    for v in map.by_addr.values_mut() {
                        *v = AddrRows::default();
                    }
                }
                let mut rows = random_frame(&mut state, pool);
                // A frame in address order, as the session's are, and one in any order.
                if next(&mut state) % 2 == 0 {
                    rows.sort_by_key(|r| r.1);
                }
                let got = add_frame(&mut table, &rows, &caps);
                let mut want = StoreStats {
                    rows_in: rows.len() as u64,
                    ..StoreStats::default()
                };
                for r in &rows {
                    map_add(
                        &mut map,
                        &caps,
                        &mut want,
                        RawRow {
                            t_ns: r.0,
                            addr: r.1,
                            ident: r.2,
                            ident_ns: r.3,
                            ident_conflict: r.4,
                            lat_e7: r.5,
                            lon_e7: r.6,
                            ve: r.7,
                            vn: r.8,
                            r95: r.9,
                            alt: r.10,
                            vrate_fpm: r.11,
                            flags: r.12,
                            meas_ns: r.13,
                        },
                    );
                }
                assert_eq!(got, want, "case {case} frame {frame}");
                full_table += got.address_table_full;
                full_address += got.address_rows_full;
                assert_eq!(store_finish(&mut table), map_finish(&mut map));
                if next(&mut state) % 2 == 0 {
                    store_drop_unused(&mut table);
                    map.by_addr.retain(|_, v| !v.t_ns.is_empty());
                }
                assert_eq!(table.rows, map.rows, "case {case} frame {frame}");
                assert_eq!(store_addresses(&table), map.by_addr.len());
                // By what they print: a NaN column value is not equal to itself. The sorted table
                // lists its addresses ascending, as the map does.
                let have = format!("{:?}", table.by_addr);
                assert!(
                    have == format!("{:?}", map.by_addr),
                    "case {case} frame {frame}"
                );
                inserted_between += u64::from(frame > 0 && pool > 30);
            }
        }
        // The small tables were full both ways, and an empty store and an empty frame were met.
        assert!(full_table > 0 && full_address > 0 && inserted_between > 0);
        let mut empty = RowStore::default();
        assert_eq!(store_finish(&mut empty), 0);
        store_reset(&mut empty);
        store_drop_unused(&mut empty);
        assert_eq!(store_addresses(&empty), 0);
        assert_eq!(empty, RowStore::default());
    }
}
