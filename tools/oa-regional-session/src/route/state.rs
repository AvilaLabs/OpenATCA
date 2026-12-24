//! The route store as a copy, and as bytes, and the counts of the NAS route texts with it
//! (OA-REG-152). Not written: what the adaptation and the run give again. A point resolved from the
//! model is written as the store holds it.

use oa_airspace::core::route::{
    empty_converted_route, ConvertedRoute, Label, RouteFailure, RouteReport, MAX_ROUTE_POINTS,
};
use oa_airspace::shell::nas_route::NasRouteReason;
use oa_airspace::shell::route_parse::Item15Reject;
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};
use oa_flight::{
    cursor_decode, cursor_encode, evidence_decode, evidence_encode, route_key_decode,
    route_key_encode,
};

use super::{
    RouteHistoryExpiry, RouteRefusalFence, RouteRevision, RouteStore, MAX_ROUTE_REVISIONS,
};
use crate::nas_route_stage::{NasRouteCounts, NasRouteState};
use crate::state_column::{column_decode, column_encode};

/// Owned checkpoint; fixed buffer reservations are retained.
pub(crate) fn checkpoint_clone(store: &RouteStore) -> Result<RouteStore, String> {
    Ok(RouteStore {
        revisions: crate::checkpoint::clone_vec(&store.revisions, store.revisions.capacity())?,
        route_refusals: crate::checkpoint::clone_vec(
            &store.route_refusals,
            store.route_refusals.capacity(),
        )?,
        history_expiries: crate::checkpoint::clone_vec(
            &store.history_expiries,
            store.history_expiries.capacity(),
        )?,
        revision_capacity: store.revision_capacity,
        refusal_capacity: store.refusal_capacity,
        reclaim_current_by_key: store.reclaim_current_by_key,
        history_watermark_ms: store.history_watermark_ms,
        next_retire_ms: store.next_retire_ms,
        cursors: crate::checkpoint::clone_vec(&store.cursors, store.cursors.capacity())?,
        cursor_text_hashes: crate::checkpoint::clone_vec(
            &store.cursor_text_hashes,
            store.cursor_text_hashes.capacity(),
        )?,
        rejected_legacy_routes: store.rejected_legacy_routes,
        snapshot_sha256: store.snapshot_sha256,
    })
}

fn label_encode<const N: usize>(label: Label<N>, enc: &mut Enc) {
    let Label { bytes, len } = label;
    enc.raw(&bytes);
    enc.u8(len);
}

fn label_decode<const N: usize>(dec: &mut Dec<'_>) -> Result<Label<N>, CodecError> {
    Ok(Label {
        bytes: dec.arr()?,
        len: dec.u8()?,
    })
}

/// Writes the points in use of each column; what lies past them is blank.
fn converted_encode(route: &ConvertedRoute, enc: &mut Enc) {
    let ConvertedRoute {
        lat_e7,
        lon_e7,
        ident,
        region,
        scope,
        class,
        source,
        path_term,
        alt_desc,
        alt1_ft,
        alt2_ft,
        speed_kt,
        turn,
        mea_ft,
        gps_mea_ft,
        mea_dir,
        gps_mea_dir,
        airway_designator,
        airway_location,
        procedure_airport_ident,
        procedure_airport_region,
        procedure_ident,
        procedure_transition,
        procedure_kind,
        procedure_route_type,
        connected,
        len,
        // Always zero.
        reserved: _,
    } = route;
    enc.u16(*len);
    let n = usize::from(*len).min(MAX_ROUTE_POINTS);
    for column in [lat_e7, lon_e7, alt1_ft, alt2_ft, mea_ft, gps_mea_ft] {
        for value in column.iter().take(n) {
            enc.i32(*value);
        }
    }
    for column in [
        ident,
        airway_designator,
        procedure_airport_ident,
        procedure_ident,
    ] {
        for label in column.iter().take(n) {
            label_encode(*label, enc);
        }
    }
    for column in [scope, procedure_transition] {
        for label in column.iter().take(n) {
            label_encode(*label, enc);
        }
    }
    for column in [region, procedure_airport_region] {
        for label in column.iter().take(n) {
            label_encode(*label, enc);
        }
    }
    for column in [
        class,
        source,
        path_term,
        alt_desc,
        turn,
        mea_dir,
        gps_mea_dir,
        airway_location,
        procedure_kind,
        procedure_route_type,
        connected,
    ] {
        for value in column.iter().take(n) {
            enc.u8(*value);
        }
    }
    for value in speed_kt.iter().take(n) {
        enc.u16(*value);
    }
}

fn converted_decode(dec: &mut Dec<'_>) -> Result<ConvertedRoute, CodecError> {
    let mut route = empty_converted_route();
    route.len = dec.u16()?;
    let n = usize::from(route.len);
    refuse_unless(n <= MAX_ROUTE_POINTS, "routes.converted.len")?;
    let r = &mut route;
    for column in [
        &mut r.lat_e7,
        &mut r.lon_e7,
        &mut r.alt1_ft,
        &mut r.alt2_ft,
        &mut r.mea_ft,
        &mut r.gps_mea_ft,
    ] {
        for value in column.iter_mut().take(n) {
            *value = dec.i32()?;
        }
    }
    for column in [
        &mut r.ident,
        &mut r.airway_designator,
        &mut r.procedure_airport_ident,
        &mut r.procedure_ident,
    ] {
        for label in column.iter_mut().take(n) {
            *label = label_decode(dec)?;
        }
    }
    for column in [&mut r.scope, &mut r.procedure_transition] {
        for label in column.iter_mut().take(n) {
            *label = label_decode(dec)?;
        }
    }
    for column in [&mut r.region, &mut r.procedure_airport_region] {
        for label in column.iter_mut().take(n) {
            *label = label_decode(dec)?;
        }
    }
    for column in [
        &mut r.class,
        &mut r.source,
        &mut r.path_term,
        &mut r.alt_desc,
        &mut r.turn,
        &mut r.mea_dir,
        &mut r.gps_mea_dir,
        &mut r.airway_location,
        &mut r.procedure_kind,
        &mut r.procedure_route_type,
        &mut r.connected,
    ] {
        for value in column.iter_mut().take(n) {
            *value = dec.u8()?;
        }
    }
    for value in r.speed_kt.iter_mut().take(n) {
        *value = dec.u16()?;
    }
    Ok(route)
}

fn failure_decode(tag: u8) -> Result<RouteFailure, CodecError> {
    use RouteFailure as F;
    [
        F::None,
        F::InvalidInput,
        F::MalformedModel,
        F::WorkLimit,
        F::PointLimit,
        F::NotFound,
        F::Ambiguous,
        F::AirwayGap,
        F::BorderCrossing,
        F::MeaNotSatisfied,
        F::ProcedureConflict,
        F::UnsupportedPath,
        F::UnsupportedConstraint,
        F::UnsupportedUnresolved,
    ]
    .into_iter()
    .find(|failure| *failure as u8 == tag)
    .ok_or(CodecError::UnknownTag("route failure", tag))
}

fn revision_encode(revision: &RouteRevision, enc: &mut Enc) {
    let RouteRevision {
        evidence,
        text_sha256,
        report,
        converted,
    } = revision;
    evidence_encode(evidence, enc);
    enc.raw(text_sha256);
    let RouteReport {
        failure,
        offered,
        resolved,
        unsupported,
        refused,
        unexamined,
        work_used,
        work_limit,
    } = report;
    for value in [
        *failure as u8,
        *offered,
        *resolved,
        *unsupported,
        *refused,
        *unexamined,
    ] {
        enc.u8(value);
    }
    enc.u32(*work_used);
    enc.u32(*work_limit);
    converted_encode(converted, enc);
}

fn revision_decode(dec: &mut Dec<'_>) -> Result<RouteRevision, CodecError> {
    Ok(RouteRevision {
        evidence: evidence_decode(dec)?,
        text_sha256: dec.arr()?,
        report: RouteReport {
            failure: failure_decode(dec.u8()?)?,
            offered: dec.u8()?,
            resolved: dec.u8()?,
            unsupported: dec.u8()?,
            refused: dec.u8()?,
            unexamined: dec.u8()?,
            work_used: dec.u32()?,
            work_limit: dec.u32()?,
        },
        converted: converted_decode(dec)?,
    })
}

fn fence_encode(fence: RouteRefusalFence, enc: &mut Enc) {
    let RouteRefusalFence {
        key,
        source_ms,
        available_ms,
        message_id,
        attempted_text_sha256,
        reason,
    } = fence;
    route_key_encode(&key, enc);
    enc.bool(source_ms.is_some());
    enc.i64(source_ms.unwrap_or(0));
    enc.i64(available_ms);
    enc.u64(message_id);
    enc.raw(&attempted_text_sha256);
    enc.u16(reason);
}

fn fence_decode(dec: &mut Dec<'_>) -> Result<RouteRefusalFence, CodecError> {
    let key = route_key_decode(dec)?;
    let dated = dec.bool()?;
    let source_ms = dec.i64()?;
    Ok(RouteRefusalFence {
        key,
        source_ms: dated.then_some(source_ms),
        available_ms: dec.i64()?,
        message_id: dec.u64()?,
        attempted_text_sha256: dec.arr()?,
        reason: dec.u16()?,
    })
}

fn expiry_encode(expiry: RouteHistoryExpiry, enc: &mut Enc) {
    let RouteHistoryExpiry {
        key,
        from_available_ms,
        until_available_ms,
        until_inclusive,
    } = expiry;
    route_key_encode(&key, enc);
    enc.i64(from_available_ms);
    enc.i64(until_available_ms);
    enc.bool(until_inclusive);
}

fn expiry_decode(dec: &mut Dec<'_>) -> Result<RouteHistoryExpiry, CodecError> {
    Ok(RouteHistoryExpiry {
        key: route_key_decode(dec)?,
        from_available_ms: dec.i64()?,
        until_available_ms: dec.i64()?,
        until_inclusive: dec.bool()?,
    })
}

/// Appends the store's state.
pub(crate) fn route_store_encode(store: &RouteStore, enc: &mut Enc) {
    let RouteStore {
        revisions,
        route_refusals,
        history_expiries,
        revision_capacity,
        refusal_capacity,
        reclaim_current_by_key,
        history_watermark_ms,
        next_retire_ms,
        cursors,
        cursor_text_hashes,
        rejected_legacy_routes,
        snapshot_sha256,
    } = store;
    enc.usize(*revision_capacity);
    enc.usize(*refusal_capacity);
    enc.bool(*reclaim_current_by_key);
    enc.raw(snapshot_sha256);
    enc.i64(*history_watermark_ms);
    enc.i64(*next_retire_ms);
    enc.u64(*rejected_legacy_routes);
    enc.usize(revisions.len());
    for revision in revisions {
        revision_encode(revision, enc);
    }
    column_encode(enc, route_refusals, |e, f| fence_encode(f, e));
    column_encode(enc, history_expiries, |e, x| expiry_encode(x, e));
    column_encode(enc, cursors, |e, c| cursor_encode(&c, e));
    column_encode(enc, cursor_text_hashes, |e, h| e.raw(&h));
}

/// Reads into `store`, new for this configuration, what [`route_store_encode`] wrote. After a
/// refusal the store is not to be used.
pub(crate) fn route_store_decode(
    store: &mut RouteStore,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    let same = dec.usize()? == store.revision_capacity
        && dec.usize()? == store.refusal_capacity
        && dec.bool()? == store.reclaim_current_by_key;
    refuse_unless(same, "config")?;
    refuse_unless(dec.arr()? == store.snapshot_sha256, "snapshot_sha256")?;
    store.history_watermark_ms = dec.i64()?;
    store.next_retire_ms = dec.i64()?;
    store.rejected_legacy_routes = dec.u64()?;
    let held = dec.usize()?;
    refuse_unless(held <= store.revision_capacity, "routes.revisions")?;
    store.revisions.clear();
    for _ in 0..held {
        let revision = revision_decode(dec)?;
        store.revisions.push(revision);
    }
    let fences = 0..=store.refusal_capacity;
    column_decode(
        dec,
        &mut store.route_refusals,
        fences,
        "routes.refusals",
        fence_decode,
    )?;
    let expiries = 0..=store.revision_capacity;
    column_decode(
        dec,
        &mut store.history_expiries,
        expiries,
        "routes.expiries",
        expiry_decode,
    )?;
    let cursors = 0..=MAX_ROUTE_REVISIONS;
    column_decode(
        dec,
        &mut store.cursors,
        cursors,
        "routes.cursors",
        cursor_decode,
    )?;
    let hashes = store.cursors.len();
    column_decode(
        dec,
        &mut store.cursor_text_hashes,
        hashes..=hashes,
        "routes.cursor_text_hashes",
        Dec::arr,
    )
}

/// The reason counted after `reason`: the `match` names every one, so a new reason does not
/// compile until it has its place here.
fn reason_after(reason: NasRouteReason) -> Option<NasRouteReason> {
    use Item15Reject as I;
    use NasRouteReason as R;
    Some(match reason {
        R::Text => R::NoAirports,
        R::NoAirports => R::NoPoints,
        R::NoPoints => R::Element(I::MalformedGroup),
        R::Element(reject) => R::Element(match reject {
            I::MalformedGroup => I::UnknownPoint,
            I::UnknownPoint => I::AmbiguousPoint,
            I::AmbiguousPoint => I::UnknownAirway,
            I::UnknownAirway => I::AirwayDoesNotContainPoint,
            I::AirwayDoesNotContainPoint => I::UnsupportedAirwayConstraint,
            I::UnsupportedAirwayConstraint => I::Discontinuity,
            I::Discontinuity => I::UnsupportedProcedure,
            I::UnsupportedProcedure => I::MissingVariation,
            I::MissingVariation => I::InvalidVariation,
            I::InvalidVariation => I::MissingRouteLevel,
            I::MissingRouteLevel => I::AltitudeBelowMea,
            I::AltitudeBelowMea => I::Capacity,
            I::Capacity => I::Model,
            I::Model => return None,
        }),
    })
}

/// The refusal reason of this name.
fn reason_named(name: &[u8]) -> Option<&'static str> {
    core::iter::successors(Some(NasRouteReason::Text), |reason| reason_after(*reason))
        .map(NasRouteReason::name)
        .find(|known| known.as_bytes() == name)
}

/// Appends the counts of the NAS route texts.
pub(crate) fn nas_counts_encode(state: &NasRouteState, enc: &mut Enc) {
    let NasRouteState {
        // The adaptation's.
        variations: _,
        counts,
        // A run's diagnosis of its own texts: nothing reads it back into the session.
        kept: _,
    } = state;
    let NasRouteCounts {
        texts,
        resolved,
        refused,
        route_for_unknown_flight,
        route_for_flight_without_key,
        level_requested,
        level_assigned,
        level_neither,
    } = counts;
    for value in [
        texts,
        resolved,
        route_for_unknown_flight,
        route_for_flight_without_key,
        level_requested,
        level_assigned,
        level_neither,
    ] {
        enc.u64(*value);
    }
    enc.usize(refused.len());
    for (name, count) in refused {
        enc.usize(name.len());
        enc.raw(name.as_bytes());
        enc.u64(*count);
    }
}

/// Reads into `state` the counts [`nas_counts_encode`] wrote.
pub(crate) fn nas_counts_decode(
    state: &mut NasRouteState,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    let mut counts = NasRouteCounts {
        texts: dec.u64()?,
        resolved: dec.u64()?,
        route_for_unknown_flight: dec.u64()?,
        route_for_flight_without_key: dec.u64()?,
        level_requested: dec.u64()?,
        level_assigned: dec.u64()?,
        level_neither: dec.u64()?,
        refused: Default::default(),
    };
    for _ in 0..dec.usize()? {
        let len = dec.usize()?;
        let name = reason_named(dec.rest(len)?);
        let name = name.ok_or(CodecError::BadValue("nas_routes.refused"))?;
        let count = dec.u64()?;
        refuse_unless(
            counts.refused.insert(name, count).is_none(),
            "nas_routes.refused",
        )?;
    }
    state.counts = counts;
    Ok(())
}
