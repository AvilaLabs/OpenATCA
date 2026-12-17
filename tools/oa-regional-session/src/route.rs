//! Offline route/flight/trajectory bridge (shell, B1/B3/C6). Converted geometry and every
//! restriction remain bound to the snapshot, full flight key and exact admitted route bytes.
//! This adapter never guesses an active leg, identity, airspeed or altitude crossing solution.

use crate::flight::SharedFlightView;
use crate::input::{EventKind, NormalizedEvent, RouteTexts, SourceKind, MAX_FILED_ROUTE_BYTES};
use crate::surveillance::ObservedTrack;
use oa_airspace::core::model::{self, Model};
use oa_airspace::core::route::{
    convert_route, empty_converted_route, ConvertedRoute, RouteFailure, RouteReport, RouteSource,
    RouteStep, CONNECTED_AFTER_VECTORS, CONNECTED_JOINED,
};
use oa_airspace::shell::route_parse::parse_route_steps;
use oa_flight::trajectory::{self as t, AltitudeConstraintKind as A, SpeedConstraintKind as S};

/// C6/C7: one session retains at most 256 route/cursor revisions across all flights, matching
/// the shared selector's bound. Exhaustion stops the run before conversion or storage.
pub const MAX_ROUTE_REVISIONS: usize = 256;
/// Separate current-route pool for explicit high-volume offline replay. The legacy selector,
/// cursor history and quadratic comparison ceilings above remain unchanged.
pub const MAX_CURRENT_ROUTE_PLANS: usize = 8192;
/// Startup-reserved current-route storage budget (~250 MiB payload plus fence/index metadata).
pub const MAX_CURRENT_ROUTE_POOL_BYTES: usize = 320 * 1024 * 1024;
/// One-day as-of horizon for offline full-day replay. Returned frames copy all route-derived
/// values and retain no route-store references, so no reader pin survives a successful frame.
/// Cutoffs and delayed source rows older than this watermark are explicitly refused.
pub const CURRENT_ROUTE_HISTORY_RETENTION_MS: i64 = 24 * 60 * 60 * 1000;
/// Maximum bytes in the versioned canonical route payload encoding. The checked maximum is
/// 91-byte header + 256 active points × 125 bytes per point = 32,091 bytes.
const MAX_ROUTE_HASH_BYTES: usize = 512 * 1024;
const ROUTE_HASH_HEADER_BYTES: usize = 91;
const ROUTE_HASH_POINT_BYTES: usize = 125;
const MAX_CURSOR_COMPARISONS: usize = MAX_ROUTE_REVISIONS * (MAX_ROUTE_REVISIONS - 1) / 2;
const PATH_DF: u8 = 7;
#[cfg(test)]
const PATH_IF: u8 = 15;
const PATH_TF: u8 = 18;

// A3/C6: cold immutable offline revisions, capped above. Complete converter output retains
// airway/procedure/MEA/turn provenance even where the baseline predictor cannot use it.
#[derive(Clone)]
pub struct RouteRevision {
    pub evidence: t::RevisionEvidence,
    pub text_sha256: [u8; 32],
    pub report: RouteReport,
    pub converted: ConvertedRoute,
}

/// A rejected filed-route amendment that still fences stale accepted route evidence.
/// A7.2: cold refusal metadata, distinct from an accepted route payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteRefusalFence {
    pub key: t::FlightKey,
    /// None means the rejected source timestamp could not safely order this amendment. Until a
    /// strictly later source-time revision is available, route queries fail closed.
    pub source_ms: Option<i64>,
    pub available_ms: i64,
    pub message_id: u64,
    pub attempted_text_sha256: [u8; 32],
    pub reason: u16,
}

/// A replaced route's discarded as-of interval. Queries in this interval fail explicitly rather
/// than accidentally selecting the newer current route as historical truth.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteHistoryExpiry {
    pub key: t::FlightKey,
    pub from_available_ms: i64,
    pub until_available_ms: i64,
    pub until_inclusive: bool,
}

// A7.2: cold per-item stage value; inline fixed-size converted route avoids a new allocation.
#[allow(clippy::large_enum_variant)]
pub enum RouteStage {
    Noop,
    Revision(RouteRevision),
    Retire {
        key: t::FlightKey,
        available_ms: i64,
    },
    Cursor(t::ActiveRouteCursor, [u8; 32]),
    Refusal {
        reason: u16,
        fence: Option<RouteRefusalFence>,
    },
}
// A7.2: cold shell container, size guard waived.
pub struct RouteStore {
    pub revisions: Vec<RouteRevision>,
    /// Failed filed-route amendments retained so a later success cannot rewrite past cutoffs.
    pub route_refusals: Vec<RouteRefusalFence>,
    pub history_expiries: Vec<RouteHistoryExpiry>,
    pub revision_capacity: usize,
    pub refusal_capacity: usize,
    pub reclaim_current_by_key: bool,
    pub history_watermark_ms: i64,
    /// The receipt time before which the retirement pass does not run again, so it costs one
    /// scan a minute and none per insert.
    pub next_retire_ms: i64,
    pub cursors: Vec<t::ActiveRouteCursor>,
    pub cursor_text_hashes: Vec<[u8; 32]>,
    pub rejected_legacy_routes: u64,
    pub snapshot_sha256: [u8; 32],
}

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

pub fn route_store_new(snapshot_sha256: [u8; 32]) -> RouteStore {
    route_store_new_with_capacity(snapshot_sha256, MAX_ROUTE_REVISIONS, false)
}

pub fn route_store_new_with_capacity(
    snapshot_sha256: [u8; 32],
    revision_capacity: usize,
    reclaim_current_by_key: bool,
) -> RouteStore {
    RouteStore {
        revisions: Vec::with_capacity(revision_capacity),
        route_refusals: Vec::with_capacity(revision_capacity),
        history_expiries: Vec::with_capacity(revision_capacity),
        revision_capacity,
        refusal_capacity: revision_capacity,
        reclaim_current_by_key,
        history_watermark_ms: 0,
        next_retire_ms: 0,
        cursors: Vec::with_capacity(MAX_ROUTE_REVISIONS),
        cursor_text_hashes: Vec::with_capacity(MAX_ROUTE_REVISIONS),
        rejected_legacy_routes: 0,
        snapshot_sha256,
    }
}

pub fn route_store_reserved_bytes(store: &RouteStore) -> Option<usize> {
    store
        .revisions
        .capacity()
        .checked_mul(core::mem::size_of::<RouteRevision>())?
        .checked_add(
            store
                .route_refusals
                .capacity()
                .checked_mul(core::mem::size_of::<RouteRefusalFence>())?,
        )?
        .checked_add(
            store
                .history_expiries
                .capacity()
                .checked_mul(core::mem::size_of::<RouteHistoryExpiry>())?,
        )?
        .checked_add(
            store
                .cursors
                .capacity()
                .checked_mul(core::mem::size_of::<t::ActiveRouteCursor>())?,
        )?
        .checked_add(
            store
                .cursor_text_hashes
                .capacity()
                .checked_mul(core::mem::size_of::<[u8; 32]>())?,
        )
}

/// The route store's two bounded tables for the fill monitor: `(revisions and refusal fences held,
/// their capacity)` and `(cursors held, cursor capacity)`.
pub(crate) fn route_fill(store: &RouteStore) -> [(usize, usize); 2] {
    let held = if store.reclaim_current_by_key {
        store.revisions.len()
    } else {
        store
            .revisions
            .len()
            .saturating_add(store.route_refusals.len())
    };
    [
        (held, store.revision_capacity),
        (store.cursors.len(), MAX_ROUTE_REVISIONS),
    ]
}

fn revision_capacity_ok(store: &RouteStore) -> bool {
    if store.reclaim_current_by_key {
        store.revisions.len() < store.revision_capacity
    } else {
        store
            .revisions
            .len()
            .saturating_add(store.route_refusals.len())
            < store.revision_capacity
    }
}

fn refusal_capacity_ok(store: &RouteStore) -> bool {
    if store.reclaim_current_by_key {
        store.route_refusals.len() < store.refusal_capacity
    } else {
        store
            .revisions
            .len()
            .saturating_add(store.route_refusals.len())
            < store.refusal_capacity
    }
}

pub fn route_history_expired(
    store: &RouteStore,
    key: t::FlightKey,
    cutoff_ms: i64,
) -> Result<bool, &'static str> {
    if cutoff_ms < store.history_watermark_ms {
        return Ok(true);
    }
    if store.history_expiries.len() > store.revision_capacity {
        return Err("route history-expiry budget exceeded");
    }
    let mut matching_key_seen = false;
    for expiry in &store.history_expiries {
        if !valid_refusal_key(expiry.key)
            || expiry.from_available_ms < 0
            || expiry.until_available_ms < expiry.from_available_ms
        {
            return Err("invalid route history-expiry interval");
        }
        if expiry.key == key {
            if matching_key_seen {
                return Err("duplicate route history-expiry key");
            }
            matching_key_seen = true;
            if expiry.from_available_ms <= cutoff_ms
                && (cutoff_ms < expiry.until_available_ms
                    || (expiry.until_inclusive && cutoff_ms == expiry.until_available_ms))
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub(crate) fn revision_admission_ok(store: &RouteStore, key: t::FlightKey) -> bool {
    if store.reclaim_current_by_key && store.revisions.iter().any(|r| r.evidence.key == key) {
        return store.history_expiries.len() < store.revision_capacity
            || store.history_expiries.iter().any(|e| e.key == key);
    }
    revision_capacity_ok(store)
}

pub(crate) fn candidate_history_watermark(store: &RouteStore, now_ms: i64) -> i64 {
    if store.reclaim_current_by_key {
        store
            .history_watermark_ms
            .max(now_ms.saturating_sub(CURRENT_ROUTE_HISTORY_RETENTION_MS))
    } else {
        store.history_watermark_ms
    }
}

pub(crate) fn source_time_is_retained(store: &RouteStore, source_ms: i64) -> bool {
    !store.reclaim_current_by_key || source_ms >= store.history_watermark_ms
}

/// How often the retirement pass runs, in receipt milliseconds.
const ROUTE_RETIRE_EVERY_MS: i64 = 60_000;

/// Records that `key` had a route from `from_ms` to `until_ms` that is gone, in the key's one
/// history expiry. False, and nothing recorded, when the table is full and the key has none.
fn expire_route_interval(
    store: &mut RouteStore,
    key: t::FlightKey,
    from_ms: i64,
    until_ms: i64,
) -> bool {
    if let Some(expiry) = store
        .history_expiries
        .iter_mut()
        .find(|expiry| expiry.key == key)
    {
        expiry.from_available_ms = expiry.from_available_ms.min(from_ms);
        if until_ms > expiry.until_available_ms {
            expiry.until_available_ms = until_ms;
            expiry.until_inclusive = false;
        }
        return true;
    }
    if store.history_expiries.len() >= store.revision_capacity {
        return false;
    }
    store.history_expiries.push(RouteHistoryExpiry {
        key,
        from_available_ms: from_ms,
        until_available_ms: until_ms,
        until_inclusive: false,
    });
    true
}

/// Retires what is past the 24 h retention at `now_ms`, so no table of the store counts the
/// session's lifetime: a revision whose availability is older than the retention, a refusal fence
/// as old, and a cursor as old. What goes is not unknown afterwards: its interval is in the key's
/// history expiry (lookups report it expired), and a lookup before the watermark is expired.
/// It runs once every [`ROUTE_RETIRE_EVERY_MS`], one pass over the tables, never per insert.
/// A revision whose key has no room for a history expiry stays until there is room.
pub(crate) fn retire_stale_routes(store: &mut RouteStore, now_ms: i64) {
    if now_ms < store.next_retire_ms {
        return;
    }
    store.next_retire_ms = now_ms.saturating_add(ROUTE_RETIRE_EVERY_MS);
    let watermark = now_ms.saturating_sub(CURRENT_ROUTE_HISTORY_RETENTION_MS);
    if watermark <= 0 {
        return;
    }
    store.history_watermark_ms = store.history_watermark_ms.max(watermark);
    let mut index = 0;
    while let Some(revision) = store.revisions.get(index) {
        let (key, from_ms) = (revision.evidence.key, revision.evidence.available_ms);
        if from_ms >= watermark {
            index += 1;
            continue;
        }
        // The interval ends where the next revision of the key begins, or now if none does. The
        // current-route pool holds one revision a key, so it has no other to look for.
        let until_ms = if store.reclaim_current_by_key {
            now_ms
        } else {
            store
                .revisions
                .iter()
                .filter(|other| other.evidence.key == key && other.evidence.available_ms > from_ms)
                .map(|other| other.evidence.available_ms)
                .min()
                .unwrap_or(now_ms)
        };
        if expire_route_interval(store, key, from_ms, until_ms) {
            store.revisions.swap_remove(index);
        } else {
            index += 1;
        }
    }
    if !store.reclaim_current_by_key {
        // The pool that replaces by key keeps its own fences and cursors (advance_route_history_watermark).
        let mut index = 0;
        while let Some(fence) = store.route_refusals.get(index).copied() {
            if fence.available_ms < watermark
                && expire_route_interval(store, fence.key, fence.available_ms, now_ms)
            {
                store.route_refusals.swap_remove(index);
            } else {
                index += 1;
            }
        }
        let mut index = 0;
        while let Some(cursor) = store.cursors.get(index) {
            if cursor.source_ms < watermark && store.cursor_text_hashes.get(index).is_some() {
                store.cursors.swap_remove(index);
                store.cursor_text_hashes.swap_remove(index);
            } else {
                index += 1;
            }
        }
        store.history_expiries.retain(|expiry| {
            expiry.until_available_ms > watermark
                || (expiry.until_inclusive && expiry.until_available_ms == watermark)
        });
    }
}

pub(crate) fn advance_route_history_watermark(store: &mut RouteStore, now_ms: i64) {
    retire_stale_routes(store, now_ms);
    if !store.reclaim_current_by_key {
        return;
    }
    let watermark = candidate_history_watermark(store, now_ms);
    store.history_watermark_ms = watermark;
    store.history_expiries.retain(|expiry| {
        expiry.until_available_ms > watermark
            || (expiry.until_inclusive && expiry.until_available_ms == watermark)
    });
    let mut index = 0;
    while let Some(cursor) = store.cursors.get(index) {
        if cursor.source_ms < watermark {
            if store.cursor_text_hashes.get(index).is_none() {
                break;
            }
            store.cursors.swap_remove(index);
            store.cursor_text_hashes.swap_remove(index);
        } else {
            index += 1;
        }
    }
    store.route_refusals.retain(|fence| {
        if fence.available_ms > watermark {
            return true;
        }
        let blocked_through = fence.source_ms.unwrap_or(fence.available_ms);
        store.revisions.iter().any(|revision| {
            revision.evidence.key == fence.key && revision.evidence.source_ms <= blocked_through
        })
    });
}

pub(crate) fn route_revision_admission(store: &RouteStore, revision: &RouteRevision) -> bool {
    if !revision_admission_ok(store, revision.evidence.key) {
        return false;
    }
    if !store.reclaim_current_by_key {
        return true;
    }
    let watermark = candidate_history_watermark(store, revision.evidence.available_ms);
    let retained_expiries = store
        .history_expiries
        .iter()
        .filter(|expiry| {
            expiry.until_available_ms > watermark
                || (expiry.until_inclusive && expiry.until_available_ms == watermark)
        })
        .count();
    let existing_expiry = store
        .history_expiries
        .iter()
        .any(|expiry| expiry.key == revision.evidence.key);
    match store
        .revisions
        .iter()
        .find(|current| current.evidence.key == revision.evidence.key)
    {
        Some(current) => {
            revision.evidence.source_ms >= current.evidence.source_ms
                && revision.evidence.available_ms >= current.evidence.available_ms
                && (retained_expiries < store.revision_capacity || existing_expiry)
        }
        None => true,
    }
}

pub(crate) fn route_stage_retirement(
    store: &RouteStore,
    key: t::FlightKey,
    available_ms: i64,
) -> Result<RouteStage, String> {
    if !store.reclaim_current_by_key {
        return Ok(RouteStage::Noop);
    }
    if !valid_refusal_key(key) || available_ms < 0 {
        return Err(
            "route retirement requires the explicit current-route pool and valid identity".into(),
        );
    }
    if let Some(current) = store.revisions.iter().find(|r| r.evidence.key == key) {
        if available_ms < current.evidence.available_ms {
            return Err("route retirement precedes current route availability".into());
        }
        let watermark = candidate_history_watermark(store, available_ms);
        let retained_expiries = store
            .history_expiries
            .iter()
            .filter(|expiry| {
                expiry.until_available_ms > watermark
                    || (expiry.until_inclusive && expiry.until_available_ms == watermark)
            })
            .count();
        if !store
            .history_expiries
            .iter()
            .any(|expiry| expiry.key == key)
            && retained_expiries >= store.revision_capacity
        {
            return Err("route history-expiry capacity exhausted".into());
        }
        Ok(RouteStage::Retire { key, available_ms })
    } else {
        Ok(RouteStage::Noop)
    }
}

/// Build an immutable route-store revision from an already resolved ICAO Item 15.
/// The source message hash, complete flight identity, and snapshot digest stay bound to the
/// existing trajectory consumer's revision evidence.
pub fn icao_route_revision(
    key: t::FlightKey,
    resolved: &oa_airspace::shell::route_parse::ResolvedItem15,
    source_ms: i64,
    available_ms: i64,
    message_id: u64,
    text_sha256: [u8; 32],
    snapshot_sha256: [u8; 32],
) -> Result<RouteRevision, String> {
    if !valid_refusal_key(key) {
        return Err("cannot retain route revision without a valid full flight key".into());
    }
    if source_ms < 0 || available_ms < source_ms {
        return Err("route revision timestamps are invalid or out of order".into());
    }
    if resolved.report.failure != RouteFailure::None {
        return Err("cannot retain a route that did not resolve completely".into());
    }
    let payload_sha256 = canonical_route_digest(
        snapshot_sha256,
        text_sha256,
        resolved.report,
        &resolved.route,
    )?;
    Ok(RouteRevision {
        evidence: t::RevisionEvidence {
            source_ms,
            available_ms,
            message_id,
            payload_sha256,
            key,
            reserved: [0; 4],
        },
        text_sha256,
        report: resolved.report,
        converted: resolved.route.clone(),
    })
}

pub(crate) fn valid_refusal_key(key: t::FlightKey) -> bool {
    key.gufi.iter().any(|&byte| byte != 0)
        // A plan that states no address is keyed with 0: the store keys a route by the plan, the
        // address optional (OA-FLT-084).
        && key.aircraft_address <= 0x00ff_ffff
        && crate::input::is_valid_centre_code(&key.centre)
        && key.plan_id.iter().any(|&byte| byte != 0)
}

fn refusal_fence(
    event: &NormalizedEvent,
    plan_id: [u8; 12],
    available_ms: i64,
    source_ms: Option<i64>,
    text: &[u8],
    reason: u16,
) -> Result<RouteRefusalFence, String> {
    let key = event_key(event, plan_id);
    if !valid_refusal_key(key) {
        return Err("cannot fence failed route amendment without a valid full flight key".into());
    }
    let bytes = text;
    Ok(RouteRefusalFence {
        key,
        source_ms,
        available_ms,
        message_id: event.sequence,
        attempted_text_sha256: oa_sha256::sha256(bytes),
        reason,
    })
}

fn refuse_filed_route(
    store: &RouteStore,
    event: &NormalizedEvent,
    plan_id: [u8; 12],
    text: &[u8],
    reason: u16,
) -> Result<RouteStage, String> {
    if !refusal_capacity_ok(store) {
        return Err(
            "route refusal fence capacity exhausted; refusing to expose stale route".into(),
        );
    }
    let available_ms = ms(event.receipt_ns)
        .map_err(|_| "route refusal has no valid receipt cutoff; session must fail closed")?;
    let source_ms = if event.source_ns >= 0
        && event.source_ns % 1_000_000 == 0
        && event.source_ns <= event.receipt_ns
        && !oa_sealed::in_sealed_window(event.source_ns)
    {
        Some(event.source_ns / 1_000_000)
    } else {
        None
    };
    let fence = refusal_fence(event, plan_id, available_ms, source_ms, text, reason)?;
    Ok(RouteStage::Refusal {
        reason,
        fence: Some(fence),
    })
}

fn cursor_refusal(reason: u16) -> RouteStage {
    RouteStage::Refusal {
        reason,
        fence: None,
    }
}

pub fn route_refusal_blocks(
    store: &RouteStore,
    selected: t::RevisionEvidence,
    cutoff_ms: i64,
) -> Result<bool, &'static str> {
    if store.route_refusals.len() > store.refusal_capacity
        || (!store.reclaim_current_by_key
            && store.revisions.len() + store.route_refusals.len() > store.revision_capacity)
    {
        return Err("route revision/fence budget exceeded");
    }
    for fence in &store.route_refusals {
        if !valid_refusal_key(fence.key)
            || fence.available_ms < 0
            || fence
                .source_ms
                .is_some_and(|source| source < 0 || source > fence.available_ms)
            || fence.reason == 0
        {
            return Err("invalid route refusal fence");
        }
        if fence.available_ms > cutoff_ms || fence.key != selected.key {
            continue;
        }
        let blocked_through_ms = fence.source_ms.unwrap_or(fence.available_ms);
        if selected.source_ms <= blocked_through_ms {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The class i and ii refusals the filed-route events of one cutoff can make, answered before the
/// cutoff applies its first item: a filed route without a full flight key, and room in the revision,
/// refusal-fence and history-expiry tables. Every filed route leaves exactly one revision or one
/// fence, so with the tables in their plain form this is exact. When current routes are reclaimed
/// by key, a batch is judged by its worst case: a new key per event not already held, and a fence
/// and an expiry for every event.
pub(crate) fn route_admit_batch(
    store: &RouteStore,
    events: &[NormalizedEvent],
) -> Result<(), String> {
    let mut filed = 0usize;
    let mut new_keys = 0usize;
    for event in events {
        let EventKind::FiledRoute { plan_id, .. } = event.kind else {
            continue;
        };
        let key = event_key(event, plan_id);
        // A route with no usable full key is quarantined by the step without a fence; it can
        // match no stored route, so it takes no revision or fence slot and never refuses the batch.
        if !valid_refusal_key(key) {
            continue;
        }
        filed += 1;
        if !store
            .revisions
            .iter()
            .any(|revision| revision.evidence.key == key)
        {
            new_keys += 1;
        }
    }
    let fits = if store.reclaim_current_by_key {
        store.revisions.len().saturating_add(new_keys) <= store.revision_capacity
            && store.route_refusals.len().saturating_add(filed) <= store.refusal_capacity
            && store.history_expiries.len().saturating_add(filed) <= store.revision_capacity
    } else {
        store
            .revisions
            .len()
            .saturating_add(store.route_refusals.len())
            .saturating_add(filed)
            <= store.revision_capacity.min(store.refusal_capacity)
    };
    if fits {
        Ok(())
    } else {
        Err("route revision/fence capacity exhausted".into())
    }
}

/// Purely validate and stage a route item. A failed filed amendment produces separate refusal
/// metadata so callers can quarantine it without exposing an older route as current.
pub fn route_stage_event(
    store: &RouteStore,
    model: &Model,
    event: &NormalizedEvent,
    texts: &RouteTexts,
) -> Result<RouteStage, String> {
    route_stage_event_with(store, model, event, texts, None)
}

/// What the NAS route text of a filed route came to (OA-FLT-073).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NasOutcome {
    Resolved,
    /// Refused, named by [`oa_airspace::shell::nas_route::NasRouteReason::name`].
    Refused(&'static str),
}

/// A filed route whose text is NAS route text, to be resolved against the national route
/// reference with the level the runtime chose; the event already carries the flight's full key.
pub struct NasStage<'a> {
    pub level_ft: Option<i32>,
    pub variations: &'a [oa_airspace::shell::route_parse::MagneticVariationSource],
    pub outcome: std::cell::Cell<Option<NasOutcome>>,
}

/// The converted route of a filed route's text: as NAS route text when `nas` is given (its outcome
/// is recorded there), as the instruction grammar otherwise. `Err` is a refusal of the text.
fn convert_text(
    model: &Model,
    text: &str,
    nas: Option<&NasStage<'_>>,
) -> Result<(ConvertedRoute, RouteReport), ()> {
    if let Some(nas) = nas {
        return match oa_airspace::shell::nas_route::resolve_nas_route(
            model,
            text,
            nas.level_ft,
            nas.variations,
        ) {
            Ok(resolved) => {
                nas.outcome.set(Some(NasOutcome::Resolved));
                Ok((resolved.resolved.route, resolved.resolved.report))
            }
            Err(refusal) => {
                nas.outcome
                    .set(Some(NasOutcome::Refused(refusal.reason.name())));
                Err(())
            }
        };
    }
    let plan = parse_route_steps(text).map_err(|_| ())?;
    let mut converted = empty_converted_route();
    let report = convert_route(model, &plan, &mut converted);
    Ok((converted, report))
}

/// [`route_stage_event`], resolving a filed route's text as NAS route text when `nas` is given.
pub fn route_stage_event_with(
    store: &RouteStore,
    model: &Model,
    event: &NormalizedEvent,
    texts: &RouteTexts,
    nas: Option<&NasStage<'_>>,
) -> Result<RouteStage, String> {
    match event.kind {
        EventKind::FiledRoute { plan_id, text, .. } => {
            // A text the batch does not hold is hashed as empty and refused below.
            let text_bytes = texts.get(text).unwrap_or(&[]);
            let refuse = |reason| refuse_filed_route(store, event, plan_id, text_bytes, reason);
            if !valid_refusal_key(event_key(event, plan_id)) {
                // No key, so no stored route to shadow and nothing to fence: quarantine the item
                // alone (a bad plan is set aside, never a reason to stop the step).
                return Ok(cursor_refusal(oa_quarantine::REASON_INPUT_INVALID));
            }
            if event.source != SourceKind::Route {
                return refuse(oa_quarantine::REASON_INPUT_INVALID);
            }
            let source_ms = match ms(event.source_ns) {
                Ok(value) => value,
                Err(_) => return refuse(oa_quarantine::REASON_INPUT_INVALID),
            };
            let available_ms = ms(event.receipt_ns)?;
            if store.reclaim_current_by_key
                && source_ms < candidate_history_watermark(store, available_ms)
            {
                return refuse(oa_quarantine::REASON_INPUT_INVALID);
            }
            if source_ms > available_ms || text_bytes.len() > MAX_FILED_ROUTE_BYTES {
                return refuse(oa_quarantine::REASON_ALTITUDE_ROUTE_INVALID);
            }
            if !revision_admission_ok(store, event_key(event, plan_id)) {
                return Err("route revision/fence capacity exhausted".into());
            }
            let maximum_encoding_size = hash_size(t::MAX_ROUTE_POINTS)?;
            if maximum_encoding_size > MAX_ROUTE_HASH_BYTES {
                return Err("route digest bound invariant".into());
            }
            let text_view = match bounded_text(text_bytes, text.len) {
                Ok(value) => value,
                Err(_) => return refuse(oa_quarantine::REASON_ALTITUDE_ROUTE_INVALID),
            };
            let (converted, report) = match convert_text(model, text_view, nas) {
                Ok(value) => value,
                Err(()) => return refuse(oa_quarantine::REASON_ALTITUDE_ROUTE_INVALID),
            };
            if report.failure == RouteFailure::MalformedModel {
                return Err("route model integrity failure".into());
            }
            if report.failure != RouteFailure::None {
                let reason = if report.failure == RouteFailure::Ambiguous {
                    oa_quarantine::REASON_WAYPOINT_NAME_AMBIGUOUS
                } else {
                    oa_quarantine::REASON_ALTITUDE_ROUTE_INVALID
                };
                return refuse(reason);
            }
            let text_sha256 = oa_sha256::sha256(text_view.as_bytes());
            let payload_sha256 =
                canonical_route_digest(store.snapshot_sha256, text_sha256, report, &converted)?;
            if store.revisions.iter().any(|revision| {
                revision.evidence.key == event_key(event, plan_id)
                    && revision.evidence.source_ms == source_ms
                    && revision.text_sha256 != text_sha256
            }) {
                return refuse(oa_quarantine::REASON_IDENTITY_OR_LOCATION_CONFLICT);
            }
            let revision = RouteRevision {
                evidence: t::RevisionEvidence {
                    source_ms,
                    available_ms,
                    message_id: event.sequence,
                    payload_sha256,
                    key: event_key(event, plan_id),
                    reserved: [0; 4],
                },
                text_sha256,
                report,
                converted,
            };
            if !route_revision_admission(store, &revision) {
                return refuse(oa_quarantine::REASON_INPUT_INVALID);
            }
            Ok(RouteStage::Revision(revision))
        }
        EventKind::ActiveCursor {
            plan_id,
            route_payload_sha256,
            fix: text,
        } => {
            if event.source != SourceKind::Route || event.source_ns > event.receipt_ns {
                return Ok(cursor_refusal(oa_quarantine::REASON_ALTITUDE_ROUTE_INVALID));
            }
            let source_ms = match ms(event.source_ns) {
                Ok(value) => value,
                Err(_) => return Ok(cursor_refusal(oa_quarantine::REASON_INPUT_INVALID)),
            };
            let available_ms = ms(event.receipt_ns)?;
            if store.reclaim_current_by_key
                && source_ms < candidate_history_watermark(store, available_ms)
            {
                return Ok(cursor_refusal(oa_quarantine::REASON_INPUT_INVALID));
            }
            if store.cursors.len() >= MAX_ROUTE_REVISIONS {
                return Ok(cursor_refusal(oa_quarantine::REASON_ALTITUDE_ROUTE_INVALID));
            }
            let text_view = match texts.get(text).map(|bytes| bounded_text(bytes, text.len)) {
                Some(Ok(value)) if usize::from(text.len) <= MAX_FILED_ROUTE_BYTES => value,
                _ => return Ok(cursor_refusal(oa_quarantine::REASON_ALTITUDE_ROUTE_INVALID)),
            };
            let plan = match parse_route_steps(text_view) {
                Ok(value) if value.len == 1 => value,
                _ => return Ok(cursor_refusal(oa_quarantine::REASON_ALTITUDE_ROUTE_INVALID)),
            };
            let next_fix = match plan.steps.first() {
                Some(RouteStep::Fix(key)) => fix(*key),
                _ => return Ok(cursor_refusal(oa_quarantine::REASON_ALTITUDE_ROUTE_INVALID)),
            };
            Ok(RouteStage::Cursor(
                t::ActiveRouteCursor {
                    source_ms,
                    available_ms,
                    message_id: event.sequence,
                    route_payload_sha256: [0; 32],
                    key: event_key(event, plan_id),
                    next_fix,
                    reserved: [0; 5],
                },
                route_payload_sha256,
            ))
        }
        _ => Ok(RouteStage::Noop),
    }
}

pub fn route_commit_stage(store: &mut RouteStore, stage: RouteStage) {
    match stage {
        RouteStage::Noop | RouteStage::Refusal { .. } => {}
        RouteStage::Retire { key, available_ms } => {
            if let Some(index) = store
                .revisions
                .iter()
                .position(|revision| revision.evidence.key == key)
            {
                let old = store.revisions.swap_remove(index).evidence;
                if let Some(expiry) = store
                    .history_expiries
                    .iter_mut()
                    .find(|expiry| expiry.key == key)
                {
                    expiry.until_available_ms = available_ms;
                    expiry.until_inclusive = true;
                } else {
                    store.history_expiries.push(RouteHistoryExpiry {
                        key,
                        from_available_ms: old.available_ms,
                        until_available_ms: available_ms,
                        until_inclusive: true,
                    });
                }
            }
        }
        RouteStage::Revision(revision) => {
            if store.reclaim_current_by_key {
                if let Some(index) = store
                    .revisions
                    .iter()
                    .position(|current| current.evidence.key == revision.evidence.key)
                {
                    let old = store.revisions.swap_remove(index).evidence;
                    if old.available_ms < revision.evidence.available_ms {
                        if let Some(expiry) = store
                            .history_expiries
                            .iter_mut()
                            .find(|expiry| expiry.key == revision.evidence.key)
                        {
                            expiry.until_available_ms = revision.evidence.available_ms;
                            expiry.until_inclusive = false;
                        } else {
                            store.history_expiries.push(RouteHistoryExpiry {
                                key: revision.evidence.key,
                                from_available_ms: old.available_ms,
                                until_available_ms: revision.evidence.available_ms,
                                until_inclusive: false,
                            });
                        }
                    }
                    store.revisions.push(revision);
                } else {
                    if let Some(expiry) = store
                        .history_expiries
                        .iter_mut()
                        .find(|expiry| expiry.key == revision.evidence.key)
                    {
                        expiry.until_available_ms = revision.evidence.available_ms;
                        expiry.until_inclusive = false;
                    }
                    store.revisions.push(revision);
                }
            } else {
                store.revisions.push(revision);
            }
        }
        RouteStage::Cursor(cursor, text_hash) => {
            store.cursors.push(cursor);
            store.cursor_text_hashes.push(text_hash);
        }
    }
}

pub fn route_rejection_fence(
    store: &RouteStore,
    event: &NormalizedEvent,
    stage: &RouteStage,
    reason: u16,
) -> Result<Option<RouteRefusalFence>, String> {
    match stage {
        RouteStage::Refusal { fence, .. } => Ok(fence.map(|mut fence| {
            fence.reason |= reason;
            fence
        })),
        RouteStage::Revision(revision) => {
            let EventKind::FiledRoute { .. } = event.kind else {
                return Ok(None);
            };
            if !refusal_capacity_ok(store) {
                return Err("route refusal fence capacity exhausted".into());
            }
            Ok(Some(RouteRefusalFence {
                key: revision.evidence.key,
                source_ms: Some(revision.evidence.source_ms),
                available_ms: revision.evidence.available_ms,
                message_id: revision.evidence.message_id,
                attempted_text_sha256: revision.text_sha256,
                reason,
            }))
        }
        RouteStage::Noop | RouteStage::Retire { .. } | RouteStage::Cursor(..) => Ok(None),
    }
}

pub fn route_commit_refusal(
    store: &mut RouteStore,
    fence: RouteRefusalFence,
) -> Result<(), String> {
    if !refusal_capacity_ok(store) {
        return Err("route refusal fence capacity exhausted".into());
    }
    store.route_refusals.push(fence);
    Ok(())
}

pub fn flight_key(view: &SharedFlightView) -> t::FlightKey {
    t::FlightKey {
        gufi: view.gufi.to_be_bytes(),
        aircraft_address: view.address,
        centre: view.centre,
        plan_id: view.plan_id,
    }
}

pub(crate) fn event_key(event: &NormalizedEvent, plan_id: [u8; 12]) -> t::FlightKey {
    t::FlightKey {
        gufi: event.identity.flight_gufi.to_be_bytes(),
        aircraft_address: event.identity.aircraft_address,
        centre: event.centre,
        plan_id,
    }
}

fn ms(ns: i64) -> Result<i64, &'static str> {
    if ns < 0 || ns % 1_000_000 != 0 {
        return Err("trajectory evidence requires exact whole milliseconds");
    }
    if oa_sealed::in_sealed_window(ns) {
        return Err("sealed timestamp refused");
    }
    Ok(ns / 1_000_000)
}

fn bounded_text(bytes: &[u8], len: u16) -> Result<&str, String> {
    std::str::from_utf8(
        bytes
            .get(..usize::from(len))
            .ok_or("text length exceeds stored payload")?,
    )
    .map_err(|_| "invalid route text".into())
}

fn hash_size(point_count: usize) -> Result<usize, String> {
    if point_count > t::MAX_ROUTE_POINTS {
        return Err("converted route exceeds trajectory capacity".into());
    }
    let points_bytes = point_count
        .checked_mul(ROUTE_HASH_POINT_BYTES)
        .ok_or("route hash size overflow")?;
    let total = ROUTE_HASH_HEADER_BYTES
        .checked_add(points_bytes)
        .ok_or("route hash size overflow")?;
    if total > MAX_ROUTE_HASH_BYTES {
        return Err("route hash encoding budget exceeded".into());
    }
    Ok(total)
}

fn encode_label<const N: usize>(bytes: &mut Vec<u8>, label: oa_airspace::core::route::Label<N>) {
    bytes.extend_from_slice(&label.bytes);
    bytes.push(label.len);
}

/// Canonical V1 digest input. Integer fields are little-endian; only active point rows are
/// encoded. Every converted source/procedure/MEA/turn field participates in the digest.
pub fn canonical_route_digest(
    snapshot: [u8; 32],
    text_sha256: [u8; 32],
    report: RouteReport,
    route: &ConvertedRoute,
) -> Result<[u8; 32], String> {
    let n = usize::from(route.len);
    let expected = hash_size(n)?;
    let mut bytes = Vec::with_capacity(expected);
    bytes.extend_from_slice(b"OA-ROUTE\x01");
    bytes.extend_from_slice(&snapshot);
    bytes.extend_from_slice(&text_sha256);
    bytes.push(report.failure as u8);
    bytes.extend_from_slice(&[
        report.offered,
        report.resolved,
        report.unsupported,
        report.refused,
        report.unexamined,
    ]);
    bytes.extend_from_slice(&report.work_used.to_le_bytes());
    bytes.extend_from_slice(&report.work_limit.to_le_bytes());
    bytes.extend_from_slice(&route.len.to_le_bytes());
    bytes.extend_from_slice(&route.reserved);
    for i in 0..n {
        bytes.extend_from_slice(&value(&route.lat_e7, i)?.to_le_bytes());
        bytes.extend_from_slice(&value(&route.lon_e7, i)?.to_le_bytes());
        encode_label(&mut bytes, value(&route.ident, i)?);
        encode_label(&mut bytes, value(&route.region, i)?);
        encode_label(&mut bytes, value(&route.scope, i)?);
        bytes.extend_from_slice(&[
            value(&route.class, i)?,
            value(&route.source, i)?,
            value(&route.path_term, i)?,
            value(&route.alt_desc, i)?,
        ]);
        bytes.extend_from_slice(&value(&route.alt1_ft, i)?.to_le_bytes());
        bytes.extend_from_slice(&value(&route.alt2_ft, i)?.to_le_bytes());
        bytes.extend_from_slice(&value(&route.speed_kt, i)?.to_le_bytes());
        bytes.push(value(&route.turn, i)?);
        bytes.extend_from_slice(&value(&route.mea_ft, i)?.to_le_bytes());
        bytes.extend_from_slice(&value(&route.gps_mea_ft, i)?.to_le_bytes());
        bytes.push(value(&route.mea_dir, i)?);
        bytes.push(value(&route.gps_mea_dir, i)?);
        encode_label(&mut bytes, value(&route.airway_designator, i)?);
        bytes.push(value(&route.airway_location, i)?);
        encode_label(&mut bytes, value(&route.procedure_airport_ident, i)?);
        encode_label(&mut bytes, value(&route.procedure_airport_region, i)?);
        encode_label(&mut bytes, value(&route.procedure_ident, i)?);
        encode_label(&mut bytes, value(&route.procedure_transition, i)?);
        bytes.push(value(&route.procedure_kind, i)?);
        bytes.push(value(&route.procedure_route_type, i)?);
        bytes.push(value(&route.connected, i)?);
    }
    if bytes.len() != expected {
        return Err("canonical route encoding size mismatch".into());
    }
    Ok(oa_sha256::sha256(&bytes))
}

fn fix(key: oa_airspace::core::route::FixIdentity) -> t::FixIdentity {
    t::FixIdentity {
        ident: t::RouteIdentifier {
            len: key.ident.len,
            bytes: key.ident.bytes,
        },
        region: key.region.bytes,
        scope: t::RouteIdentifier {
            len: key.scope.len,
            bytes: key.scope.bytes,
        },
        class: key.class,
    }
}

/// Admit route intent only after its receipt batch becomes visible. Bad conversion is retained
/// as a failed revision; it never silently falls back to an older successful route.
pub fn route_event(
    store: &mut RouteStore,
    model: &Model,
    event: &NormalizedEvent,
    texts: &RouteTexts,
) -> Result<(), String> {
    if event.source_ns > event.receipt_ns {
        return Err("route source after availability".into());
    }
    match event.kind {
        EventKind::FiledRoute { plan_id, text, .. } => {
            if event.source != SourceKind::Route {
                return Err("filed route has wrong source kind".into());
            }
            if !revision_admission_ok(store, event_key(event, plan_id)) {
                return Err("route revision capacity exhausted".into());
            }
            let source_ms = ms(event.source_ns)?;
            let available_ms = ms(event.receipt_ns)?;
            if usize::from(text.len) > MAX_FILED_ROUTE_BYTES {
                return Err("filed route text exceeds input limit".into());
            }
            let _maximum_encoding_size = hash_size(t::MAX_ROUTE_POINTS)?;
            let text = bounded_text(
                texts
                    .get(text)
                    .ok_or("filed route text is not in its batch")?,
                text.len,
            )?;
            let plan =
                parse_route_steps(text).map_err(|e| format!("normalized route parse: {e:?}"))?;
            let mut converted = empty_converted_route();
            let report = convert_route(model, &plan, &mut converted);
            let text_sha256 = oa_sha256::sha256(text.as_bytes());
            let payload_sha256 =
                canonical_route_digest(store.snapshot_sha256, text_sha256, report, &converted)?;
            let evidence = t::RevisionEvidence {
                source_ms,
                available_ms,
                message_id: event.sequence,
                payload_sha256,
                key: event_key(event, plan_id),
                reserved: [0; 4],
            };
            route_commit_stage(
                store,
                RouteStage::Revision(RouteRevision {
                    evidence,
                    text_sha256,
                    report,
                    converted,
                }),
            );
        }
        EventKind::ActiveCursor {
            plan_id,
            route_payload_sha256,
            fix: text,
        } => {
            if event.source != SourceKind::Route {
                return Err("active route cursor has wrong source kind".into());
            }
            if store.cursors.len() >= MAX_ROUTE_REVISIONS {
                return Err("route cursor capacity exhausted".into());
            }
            let source_ms = ms(event.source_ns)?;
            let available_ms = ms(event.receipt_ns)?;
            if usize::from(text.len) > MAX_FILED_ROUTE_BYTES {
                return Err("cursor identity text exceeds input limit".into());
            }
            let bytes = texts
                .get(text)
                .ok_or("cursor identity text is not in its batch")?;
            let plan = parse_route_steps(bounded_text(bytes, text.len)?)
                .map_err(|e| format!("cursor identity parse: {e:?}"))?;
            if plan.len != 1 {
                return Err("cursor requires one full FIX identity".into());
            }
            let next = match plan.steps.first() {
                Some(RouteStep::Fix(key)) => fix(*key),
                _ => {
                    return Err(
                        "cursor requires a FIX identity, not a connector or procedure".into(),
                    )
                }
            };
            store.cursors.push(t::ActiveRouteCursor {
                source_ms,
                available_ms,
                message_id: event.sequence,
                route_payload_sha256: [0; 32],
                key: event_key(event, plan_id),
                next_fix: next,
                reserved: [0; 5],
            });
            // The external digest identifies exact filed text. On issue it is resolved to the
            // complete converted payload digest (snapshot + text + all converted fields).
            store.cursor_text_hashes.push(route_payload_sha256);
        }
        EventKind::Route { .. } => {
            store.rejected_legacy_routes = store.rejected_legacy_routes.saturating_add(1);
        }
        _ => {}
    }
    Ok(())
}

fn value<T: Copy>(column: &[T], i: usize) -> Result<T, &'static str> {
    column
        .get(i)
        .copied()
        .ok_or("inconsistent converted route columns")
}

fn same_flight(a: t::FlightKey, b: t::FlightKey) -> bool {
    a.gufi == b.gufi && a.aircraft_address == b.aircraft_address && a.centre == b.centre
}

fn stamp_in_cutoff(stamp: oa_flight::Stamp, cutoff_ms: i64) -> bool {
    stamp.ts_ms >= 0
        && stamp.avail_ms >= 0
        && stamp.ts_ms <= stamp.avail_ms
        && stamp.avail_ms <= cutoff_ms
}

fn flight_view_in_cutoff(view: &SharedFlightView, cutoff_ms: i64) -> bool {
    [
        view.plan_stamp,
        view.assigned_stamp,
        view.interim_stamp,
        view.identity_stamp,
        view.address_stamp,
        view.owner_stamp,
        view.handoff_stamp,
    ]
    .iter()
    .all(|stamp| stamp_in_cutoff(*stamp, cutoff_ms))
}

/// For each point of a converted route, whether an open or vector procedure leg stands before
/// it (route conformance reads the same marks, OA-FLT-085).
pub fn after_vectors_of(route: &ConvertedRoute) -> Vec<bool> {
    route
        .connected
        .iter()
        .take(usize::from(route.len))
        .map(|joined| *joined == CONNECTED_AFTER_VECTORS)
        .collect()
}

pub fn trajectory_points(route: &ConvertedRoute) -> Result<Vec<t::RoutePoint>, &'static str> {
    let n = usize::from(route.len);
    if n > t::MAX_ROUTE_POINTS {
        return Err("converted route exceeds trajectory capacity");
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let source = value(&route.source, i)?;
        let path_term = value(&route.path_term, i)?;
        let connected = value(&route.connected, i)?;
        let turn = value(&route.turn, i)?;
        if turn != model::turn::NONE {
            return Err("route turn constraint is unsupported by the trajectory model");
        }
        let source_is_direct_fix = source == RouteSource::DirectFix as u8;
        // A filed coordinate point is joined to the point before it by an explicit direct, as a
        // direct connector is (it carries the same DF path term).
        let source_is_direct_connector =
            source == RouteSource::DirectConnector as u8 || source == RouteSource::Coordinate as u8;
        let source_is_airway = source == RouteSource::Airway as u8;
        let source_is_procedure = source == RouteSource::Procedure as u8;
        if !(source_is_direct_fix
            || source_is_direct_connector
            || source_is_airway
            || source_is_procedure)
        {
            return Err("converted route has an unknown source code");
        }
        if connected > CONNECTED_AFTER_VECTORS {
            return Err("converted route has invalid connected flag");
        }
        // A point after an open or vector leg is joined to nothing, as 0 is: a vectors gap.
        let connected = u8::from(connected == CONNECTED_JOINED);
        if (source_is_direct_fix || source_is_airway) && path_term != model::path_term::NONE {
            return Err("non-procedure route point has a procedure path term");
        }
        if source_is_direct_connector && path_term != PATH_DF {
            return Err("explicit direct connector requires its converted DF path term");
        }
        // A procedure point of any leg kind is a position of the data; the kinds whose path in
        // is no great-circle or direct leg (course, arc, hold, manual) are never `connected`, so
        // the geometry below is a gap for them (OA-RTE-015).
        if source_is_procedure && path_term == model::path_term::NONE {
            return Err("procedure point has no path term");
        }
        let gps_mea = value(&route.gps_mea_ft, i)?;
        let gps_mea_dir = value(&route.gps_mea_dir, i)?;
        if gps_mea != model::ALT_NONE || gps_mea_dir != model::compass::NONE {
            return Err("GPS MEA cannot be applied without aircraft equipment evidence");
        }
        let mut low = t::NO_ALTITUDE_FT;
        let mut high = t::NO_ALTITUDE_FT;
        let mut altitude_kind = match value(&route.alt_desc, i)? {
            model::alt_desc::NONE => A::None,
            model::alt_desc::AT_OR_ABOVE => {
                low = value(&route.alt1_ft, i)?;
                A::Minimum
            }
            model::alt_desc::BETWEEN => {
                low = value(&route.alt2_ft, i)?;
                high = value(&route.alt1_ft, i)?;
                A::Window
            }
            _ => A::Unsupported,
        };
        let mea = value(&route.mea_ft, i)?;
        // A direction-scoped conventional MEA is conservatively enforced in every direction.
        // This can refuse a route that would not need the MEA in its actual direction, but never
        // weakens the bound. The exact direction remains in the canonical route evidence.
        if mea != model::ALT_NONE {
            low = if low == t::NO_ALTITUDE_FT {
                mea
            } else {
                low.max(mea)
            };
            altitude_kind = if altitude_kind == A::Unsupported {
                A::Unsupported
            } else if high != t::NO_ALTITUDE_FT {
                A::Window
            } else {
                A::Minimum
            };
        }
        let speed = value(&route.speed_kt, i)?;
        let has_speed = speed != model::NONE_U16;
        // Exact rational kt -> mm/s, rounded to nearest integer before checked narrowing.
        let speed_mmps = if has_speed {
            u32::from(speed)
                .checked_mul(463_000)
                .and_then(|v| v.checked_add(450))
                .map(|v| v / 900)
                .ok_or("speed conversion overflow")?
        } else {
            t::NO_SPEED_MMPS
        };
        // `connected` records a supported coded edge. Convert only path/source pairs whose
        // geometry is represented by the trajectory model. IF is a fix initializer, not an
        // incoming segment; DF and explicit direct connectors are direct-to, TF and airway legs
        // are great-circle legs. A first route point has no preceding route edge.
        let geometry = if i == 0 {
            t::PathGeometry::GreatCircleLeg
        } else if connected == 0 {
            t::PathGeometry::VectorsGap
        } else if source_is_direct_connector {
            t::PathGeometry::DirectTo
        } else if source_is_airway || (source_is_procedure && path_term == PATH_TF) {
            t::PathGeometry::GreatCircleLeg
        } else if source_is_procedure && path_term == PATH_DF {
            t::PathGeometry::DirectTo
        } else if source_is_procedure {
            // Only a leg that is neither TF nor DF remains, and a converted route never joins one.
            return Err("procedure leg of this kind cannot claim a connected incoming path");
        } else {
            return Err("connected route source/path-term has unsupported geometry");
        };
        out.push(t::RoutePoint {
            lat_e7: value(&route.lat_e7, i)?,
            lon_e7: value(&route.lon_e7, i)?,
            min_altitude_ft: low,
            max_altitude_ft: high,
            min_speed_mmps: t::NO_SPEED_MMPS,
            max_speed_mmps: speed_mmps,
            fix: fix(oa_airspace::core::route::FixIdentity {
                ident: value(&route.ident, i)?,
                region: value(&route.region, i)?,
                scope: value(&route.scope, i)?,
                class: value(&route.class, i)?,
            }),
            altitude_constraint_kind: altitude_kind,
            speed_constraint_kind: if has_speed { S::Maximum } else { S::None },
            speed_reference: if has_speed {
                t::SpeedReference::IndicatedAirspeed
            } else {
                t::SpeedReference::Unknown
            },
            geometry,
            reserved: [0; 1],
        });
    }
    Ok(out)
}

fn later_stamp(a: oa_flight::Stamp, b: oa_flight::Stamp) -> oa_flight::Stamp {
    if (a.avail_ms, a.ts_ms, a.msg) >= (b.avail_ms, b.ts_ms, b.msg) {
        a
    } else {
        b
    }
}

/// The predictor's clearance evidence plus whether the clearance is in doubt. A clearance is in
/// doubt when the assigned or the interim altitude is marked unreadable: an unreadable interim
/// could override the assigned value, so either bit makes the whole result unsure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClearanceEvidence {
    pub clearance: t::Clearance,
    pub in_doubt: bool,
}

/// Build the predictor's effective-clearance evidence from the separately stamped assigned and
/// interim fields. Explicit interim NIL uses assigned value with the later field stamp.
pub fn clearance_evidence(view: &SharedFlightView) -> ClearanceEvidence {
    ClearanceEvidence {
        clearance: clearance_value(view),
        in_doubt: view.in_doubt(oa_flight::DOUBT_ASSIGNED)
            || view.in_doubt(oa_flight::DOUBT_INTERIM),
    }
}

fn clearance_value(view: &SharedFlightView) -> t::Clearance {
    // SharedFlightView retains assigned and interim values and stamps independently. Its
    // effective_clearance is a convenience summary; derive the supported form here from those
    // source fields so unsupported non-NIL interim forms cannot fall back to assigned. For an
    // explicit interim NIL, the effective value is assigned while the later assigned/clear stamp
    // preserves when that effective state became current.
    let (alt, stamp) = match view.interim.form {
        oa_flight::ALT_NONE => (view.assigned, view.assigned_stamp),
        oa_flight::ALT_NIL => (
            view.assigned,
            later_stamp(view.assigned_stamp, view.interim_stamp),
        ),
        _ => (view.interim, view.interim_stamp),
    };
    let (form, low, high, at_fix) = match alt.form {
        oa_flight::ALT_SIMPLE => (
            t::ClearanceForm::Exact,
            alt.a_ft,
            alt.a_ft,
            t::NO_ALTITUDE_FT,
        ),
        oa_flight::ALT_BLOCK => (
            t::ClearanceForm::Block,
            alt.a_ft,
            alt.b_ft,
            t::NO_ALTITUDE_FT,
        ),
        oa_flight::ALT_AT_FIX => (
            t::ClearanceForm::AltitudeAtFix,
            t::NO_ALTITUDE_FT,
            t::NO_ALTITUDE_FT,
            alt.a_ft,
        ),
        oa_flight::ALT_NONE | oa_flight::ALT_NIL => (
            t::ClearanceForm::Absent,
            t::NO_ALTITUDE_FT,
            t::NO_ALTITUDE_FT,
            t::NO_ALTITUDE_FT,
        ),
        oa_flight::ALT_VFR => (
            t::ClearanceForm::Vfr,
            t::NO_ALTITUDE_FT,
            t::NO_ALTITUDE_FT,
            t::NO_ALTITUDE_FT,
        ),
        _ => (
            t::ClearanceForm::Unsupported,
            t::NO_ALTITUDE_FT,
            t::NO_ALTITUDE_FT,
            t::NO_ALTITUDE_FT,
        ),
    };
    t::Clearance {
        source_ms: stamp.ts_ms,
        available_ms: stamp.avail_ms,
        message_id: stamp.msg,
        min_altitude_ft: low,
        max_altitude_ft: high,
        altitude_at_fix_ft: at_fix,
        form,
        reserved: [0; 3],
    }
}

/// The least a track may age, in milliseconds, before the probe will not predict from it: the
/// bound of a source that reports every second (OA-REG-073, Connor 12 Dec 2026).
pub const MIN_TRACK_AGE_MS: i64 = 5_000;
/// A track is stale once its age is over this many of its source's expected update intervals.
pub const STALE_INTERVALS: i64 = 2;
/// Live ADS-B and MLAT report about once a second (**ours**, a feed's own rate; no radar scan).
pub const LIVE_ADSB_INTERVAL_MS: i64 = 1_000;
/// An en-route radar turns about once in 12 s (**Estimate**: the 12 s is the usual long-range
/// antenna period, recalled and not yet checked against a published FAA figure; next step: cite
/// the ARSR performance specification or the FAA en-route surveillance order for the period).
pub const EN_ROUTE_RADAR_INTERVAL_MS: i64 = 12_000;
/// The thinned adsb.lol archive keeps a report at most every 20 s on a straight, level flight
/// (measured per aircraft over the ZJX hour of 10 Dec 2026, OA-REG-097).
pub const ADSBLOL_ARCHIVE_INTERVAL_MS: i64 = 20_000;

/// The oldest a track may be at the cutoff and still be predicted from: the larger of
/// [`MIN_TRACK_AGE_MS`] and [`STALE_INTERVALS`] of the source's declared update interval.
pub const fn max_track_age_ms(source_interval_ms: i64) -> i64 {
    let scaled = source_interval_ms.saturating_mul(STALE_INTERVALS);
    if scaled > MIN_TRACK_AGE_MS {
        scaled
    } else {
        MIN_TRACK_AGE_MS
    }
}

// A7.2: cold one-receipt adapter value, used only to call both pure issue-time modes on identical inputs.
pub(crate) struct PreparedRouteIssue {
    key: t::FlightKey,
    route: t::RouteProvenance,
    cutoff_ms: i64,
    max_track_age_ms: i64,
    owner: t::OwnerProvenance,
    route_cursor: Option<t::ActiveRouteCursor>,
    track: t::CurrentTrack,
    clearance: t::Clearance,
    eta_target: t::EtaTarget,
    points: Vec<t::RoutePoint>,
    /// The index of the next fix when the cursor was derived from the track (no source cursor):
    /// the route's payload digest and the index, which the probe holds for the next cycle.
    derived_leg: Option<([u8; 32], usize)>,
}

impl PreparedRouteIssue {
    /// The key the issue is made under: the plan's, its address the track's when the plan states none.
    pub(crate) fn key(&self) -> t::FlightKey {
        self.key
    }

    /// The route digest and next-fix index of a derived cursor, `None` for a source cursor or none.
    pub(crate) fn derived_leg(&self) -> Option<([u8; 32], usize)> {
        self.derived_leg
    }

    /// The same issue with the oldest track it will predict from (`max_track_age_ms`).
    pub(crate) fn with_max_track_age_ms(mut self, limit_ms: i64) -> Self {
        self.max_track_age_ms = limit_ms;
        self
    }

    /// Whether the flight has a cursor, from its source or derived.
    pub(crate) fn has_cursor(&self) -> bool {
        self.route_cursor.is_some()
    }
}

/// How a flight with no source cursor is given one (`active_leg`, OA-REG-073): the lateral limit
/// of the route conformance in metres, and the leg held from the last cycle.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LegDerive {
    pub(crate) limit_m: f64,
    pub(crate) held: Option<([u8; 32], usize)>,
}

pub(crate) fn prepared_input(prepared: &PreparedRouteIssue) -> t::TrajectoryIssueInput<'_> {
    t::TrajectoryIssueInput {
        key: prepared.key,
        route: prepared.route,
        cutoff_ms: prepared.cutoff_ms,
        max_track_age_ms: prepared.max_track_age_ms,
        owner: prepared.owner,
        route_cursor: prepared.route_cursor,
        track: prepared.track,
        clearance: prepared.clearance,
        eta_target: prepared.eta_target,
        points: &prepared.points,
    }
}

/// Why a route issue was refused: a fixed message or a fixed-size record, never a heap string.
/// `Display` prints exactly the text the evidence rows carried before they were made fixed-size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteRefusal {
    Static(&'static str),
    /// The counts are the selector's own, narrowed to `u32` (each is bounded by the route store).
    Evidence {
        refusal: t::EvidenceRefusal,
        counts: [u32; 11],
    },
    Conversion(RouteReport),
}

impl RouteRefusal {
    /// The refusal's kind without its counts, for a tally of reasons.
    pub(crate) fn class(&self) -> String {
        match self {
            Self::Static(text) => (*text).to_owned(),
            Self::Evidence { refusal, .. } => format!("route evidence {refusal:?}"),
            Self::Conversion(report) => format!("route conversion {:?}", report.failure),
        }
    }

    fn evidence(refusal: t::EvidenceRefusal, counts: t::EvidenceCounts) -> Self {
        let narrow = |value: u64| u32::try_from(value).unwrap_or(u32::MAX);
        Self::Evidence {
            refusal,
            counts: [
                narrow(counts.examined),
                narrow(counts.foreign_gufi),
                narrow(counts.foreign_aircraft_address),
                narrow(counts.foreign_reporting_centre),
                narrow(counts.future_source),
                narrow(counts.future_availability),
                narrow(counts.invalid_time_order),
                narrow(counts.invalid_identity),
                narrow(counts.duplicates),
                narrow(counts.conflicts),
                narrow(counts.over_capacity_unexamined),
            ],
        }
    }
}

impl From<&'static str> for RouteRefusal {
    fn from(text: &'static str) -> Self {
        Self::Static(text)
    }
}

impl core::fmt::Display for RouteRefusal {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Static(text) => f.write_str(text),
            Self::Evidence { refusal, counts } => {
                let [examined, foreign_gufi, foreign_aircraft_address, foreign_reporting_centre, future_source, future_availability, invalid_time_order, invalid_identity, duplicates, conflicts, over_capacity_unexamined] =
                    counts.map(u64::from);
                let counts = t::EvidenceCounts {
                    examined,
                    foreign_gufi,
                    foreign_aircraft_address,
                    foreign_reporting_centre,
                    future_source,
                    future_availability,
                    invalid_time_order,
                    invalid_identity,
                    duplicates,
                    conflicts,
                    over_capacity_unexamined,
                };
                write!(f, "route evidence: {refusal:?}; counts={counts:?}")
            }
            Self::Conversion(report) => write!(f, "route conversion: {report:?}"),
        }
    }
}

/// The owner a flight view holds, unit then sector in four bytes each and each zero padded, as the
/// one zero-padded identifier the predictor checks: the unit's letters and then the sector's, with
/// the padding of the unit left out. A unit of fewer than four letters would otherwise leave a zero
/// before the sector, which the predictor reads as a malformed identifier.
pub(crate) fn owner_identifier(owner: [u8; 8]) -> [u8; 8] {
    let mut out = [0u8; 8];
    let mut next = 0;
    for half in [owner.get(..4), owner.get(4..)].into_iter().flatten() {
        for byte in half.iter().take_while(|byte| **byte != 0) {
            if let Some(slot) = out.get_mut(next) {
                *slot = *byte;
            }
            next += 1;
        }
    }
    out
}

/// Converts one receipt into the exact issue-time values shared by horizontal and optional
/// vertical forecasting. Both modes use this selector, cursor, track, clearance and route slice.
pub(crate) fn prepare_route_issue(
    store: &RouteStore,
    view: &SharedFlightView,
    observed: &ObservedTrack,
    cutoff_ns: i64,
    frame_sequence: u64,
) -> Result<PreparedRouteIssue, RouteRefusal> {
    prepare_route_issue_with_leg(store, view, observed, cutoff_ns, frame_sequence, None)
}

/// As [`prepare_route_issue`], and a flight whose source sent no cursor is given one derived from
/// the track against its route when `derive` says how (the conformance's own search and limit);
/// with none derivable the cursor stays missing and the predictor answers `ActiveLegUnknown`.
pub(crate) fn prepare_route_issue_with_leg(
    store: &RouteStore,
    view: &SharedFlightView,
    observed: &ObservedTrack,
    cutoff_ns: i64,
    frame_sequence: u64,
    derive: Option<LegDerive>,
) -> Result<PreparedRouteIssue, RouteRefusal> {
    let cutoff_ms = ms(cutoff_ns)?;
    if !flight_view_in_cutoff(view, cutoff_ms) {
        return Err("flight view has invalid or future-stamped state at cutoff".into());
    }
    let store_key = flight_key(view);
    // A plan that states no address is keyed with address 0 in the store; the trajectory library
    // needs the aircraft's own, so the issue is made under the track's (OA-FLT-084).
    let key = if store_key.aircraft_address == 0 {
        t::FlightKey {
            aircraft_address: observed.address,
            ..store_key
        }
    } else {
        store_key
    };
    if store.revisions.len() > store.revision_capacity
        || store.route_refusals.len() > store.refusal_capacity
        || (!store.reclaim_current_by_key
            && store.revisions.len() + store.route_refusals.len() > store.revision_capacity)
        || store.cursors.len() > MAX_ROUTE_REVISIONS
        || store.cursors.len() != store.cursor_text_hashes.len()
    {
        return Err("route store budget exceeded or cursor columns inconsistent".into());
    }
    if route_history_expired(store, store_key, cutoff_ms)? {
        return Err("route as-of history expired after current-route reclamation".into());
    }
    // The selector's quadratic evidence contract remains capped at 256 candidates. The current
    // route pool is indexed by full FlightKey, so only this aircraft's current evidence enters it.
    let evidence: Vec<_> = store
        .revisions
        .iter()
        .filter(|r| r.evidence.key == store_key)
        .map(|r| t::RevisionEvidence { key, ..r.evidence })
        .collect();
    let selected = t::select_revision_evidence(key, cutoff_ms, &evidence);
    if selected.available == t::Availability::Unavailable {
        return Err(RouteRefusal::evidence(selected.refusal, selected.counts));
    }
    if selected.selected.key != key {
        return Err("newest route revision does not match frozen flight plan".into());
    }
    let stored = t::RevisionEvidence {
        key: store_key,
        ..selected.selected
    };
    if route_refusal_blocks(store, stored, cutoff_ms)? {
        return Err("route refusal fence makes selected revision unavailable".into());
    }
    let revision = store
        .revisions
        .iter()
        .find(|r| r.evidence == stored)
        .ok_or("selected revision unavailable")?;
    if revision.report.failure != RouteFailure::None {
        return Err(RouteRefusal::Conversion(revision.report));
    }
    let pairs = store
        .cursors
        .len()
        .checked_mul(store.cursors.len().saturating_sub(1))
        .map(|n| n / 2)
        .ok_or("route cursor comparison count overflow")?;
    if pairs > MAX_CURSOR_COMPARISONS {
        return Err("route cursor comparison budget exceeded".into());
    }
    // Detect same-source conflicts across the entire eligible history before selecting its newest
    // row. Comparing only against the current winner can hide an older conflict behind a newer
    // cursor, which would make selection depend on storage order.
    for (i, (left, left_hash)) in store
        .cursors
        .iter()
        .zip(&store.cursor_text_hashes)
        .enumerate()
    {
        if left.available_ms > cutoff_ms || !same_flight(left.key, store_key) {
            continue;
        }
        if left.source_ms > left.available_ms
            || left.available_ms < 0
            || left.source_ms < 0
            || left.reserved != [0; 5]
        {
            return Err("invalid active cursor evidence".into());
        }
        for (right, right_hash) in store
            .cursors
            .iter()
            .zip(&store.cursor_text_hashes)
            .skip(i + 1)
        {
            if right.available_ms > cutoff_ms
                || !same_flight(right.key, store_key)
                || right.source_ms != left.source_ms
            {
                continue;
            }
            if right.source_ms > right.available_ms
                || right.available_ms < 0
                || right.source_ms < 0
                || right.reserved != [0; 5]
            {
                return Err("invalid active cursor evidence".into());
            }
            if right.key != left.key || right.next_fix != left.next_fix || right_hash != left_hash {
                return Err("same-source cursor conflict".into());
            }
        }
    }
    let mut selected_cursor: Option<(t::ActiveRouteCursor, [u8; 32])> = None;
    for (candidate, text_hash) in store.cursors.iter().zip(&store.cursor_text_hashes) {
        if candidate.available_ms > cutoff_ms || !same_flight(candidate.key, store_key) {
            continue;
        }
        if candidate.source_ms > candidate.available_ms
            || candidate.available_ms < 0
            || candidate.source_ms < 0
            || candidate.reserved != [0; 5]
        {
            return Err("invalid active cursor evidence".into());
        }
        if selected_cursor.is_some_and(|(prior, _)| {
            (candidate.source_ms, candidate.message_id) <= (prior.source_ms, prior.message_id)
        }) {
            continue;
        }
        selected_cursor = Some((*candidate, *text_hash));
    }
    let cursor = match selected_cursor {
        Some((mut chosen, text_hash)) => {
            if chosen.key != store_key {
                return Err("newest active cursor belongs to a different plan revision".into());
            }
            chosen.key = key;
            if text_hash != revision.text_sha256 {
                return Err("active cursor binds a different filed-route payload".into());
            }
            chosen.route_payload_sha256 = revision.evidence.payload_sha256;
            Some(chosen)
        }
        None => None,
    };
    let points = trajectory_points(&revision.converted)?;
    let east = f64::from(observed.east_mmps);
    let north = f64::from(observed.north_mmps);
    let speed = oa_ieee::round(oa_ieee::sqrt(east * east + north * north));
    if !speed.is_finite() || speed < 0.0 || speed >= f64::from(u32::MAX) {
        return Err("observed groundspeed unrepresentable".into());
    }
    let state_ms = ms(observed.state_ns)?;
    let newest_source_ms = ms(observed.newest_source_ns)?;
    if state_ms > cutoff_ms || newest_source_ms > cutoff_ms || newest_source_ms > state_ms {
        return Err("observed track is future-stamped or has source after state".into());
    }
    let track = t::CurrentTrack {
        state_ms,
        newest_source_ms,
        available_ms: cutoff_ms,
        message_id: frame_sequence,
        aircraft_address: observed.address,
        lat_e7: observed.lat_e7,
        lon_e7: observed.lon_e7,
        altitude_ft: observed.altitude_ft,
        vertical_rate_fpm: observed.vertical_rate_fpm,
        groundspeed_mmps: speed as u32,
    };
    let mut derived_leg = None;
    let cursor = match cursor {
        Some(source) => Some(source),
        None => derive.and_then(|d| {
            let payload = revision.evidence.payload_sha256;
            let held = d.held.filter(|(held, _)| *held == payload).map(|(_, i)| i);
            let position = oa_route_conform::LatLon::new(
                f64::from(observed.lat_e7) / 1e7,
                f64::from(observed.lon_e7) / 1e7,
            )
            .ok()?;
            let next = crate::active_leg::next_fix_index(
                &points,
                position,
                f64::from(observed.r95_mm) / 1000.0,
                d.limit_m,
                held,
                &after_vectors_of(&revision.converted),
            )?;
            derived_leg = Some((payload, next));
            Some(t::ActiveRouteCursor {
                source_ms: newest_source_ms,
                available_ms: cutoff_ms,
                message_id: frame_sequence,
                route_payload_sha256: payload,
                key,
                next_fix: points.get(next)?.fix,
                reserved: [0; 5],
            })
        }),
    };
    // An owner marked in doubt is reported as unknown, which the predictor already degrades on.
    let owner_in_doubt = view.in_doubt(oa_flight::DOUBT_OWNER);
    let owner = t::OwnerProvenance {
        source_ms: view.owner_stamp.ts_ms,
        available_ms: view.owner_stamp.avail_ms,
        message_id: view.owner_stamp.msg,
        owner_unit: if owner_in_doubt {
            [0; 8]
        } else {
            owner_identifier(view.owner_unit)
        },
        owner_state: if owner_in_doubt || view.owner_unit == [0; 8] {
            t::OwnerState::Unknown
        } else {
            t::OwnerState::Known
        },
        reserved: [0; 7],
    };
    let r = revision.evidence;
    let route = t::RouteProvenance {
        key,
        source_ms: r.source_ms,
        available_ms: r.available_ms,
        message_id: r.message_id,
        payload_sha256: r.payload_sha256,
        reserved: [0; 4],
    };
    let target = points.last().ok_or("converted route is empty")?.fix;
    let evidence = clearance_evidence(view);
    let mut clearance = evidence.clearance;
    if evidence.in_doubt {
        // Never hand a doubtful altitude to the predictor as a sure clearance: the unsupported
        // form keeps the stamps, drops the levels, degrades the issue and refuses the vertical
        // profile.
        clearance.form = t::ClearanceForm::Unsupported;
        clearance.min_altitude_ft = t::NO_ALTITUDE_FT;
        clearance.max_altitude_ft = t::NO_ALTITUDE_FT;
        clearance.altitude_at_fix_ft = t::NO_ALTITUDE_FT;
    }
    Ok(PreparedRouteIssue {
        key,
        route,
        cutoff_ms,
        max_track_age_ms: max_track_age_ms(LIVE_ADSB_INTERVAL_MS),
        owner,
        route_cursor: cursor,
        track,
        clearance,
        eta_target: t::EtaTarget {
            present: true,
            fix: target,
        },
        points,
        derived_leg,
    })
}

/// Returns one issue-time horizontal result using the same prepared input as optional vertical mode.
pub fn route_issue(
    store: &RouteStore,
    view: &SharedFlightView,
    observed: &ObservedTrack,
    cutoff_ns: i64,
    frame_sequence: u64,
) -> Result<t::TrajectoryIssueOutput, RouteRefusal> {
    let prepared = prepare_route_issue(store, view, observed, cutoff_ns, frame_sequence)?;
    Ok(t::issue_trajectory(&prepared_input(&prepared)))
}

/// As [`route_issue`], with the oldest track the issue predicts from set by the run's declared
/// update interval for its surveillance source ([`max_track_age_ms`]), as the conflict probe does.
pub fn route_issue_for_source(
    store: &RouteStore,
    view: &SharedFlightView,
    observed: &ObservedTrack,
    cutoff_ns: i64,
    frame_sequence: u64,
    source_interval_ms: i64,
) -> Result<t::TrajectoryIssueOutput, RouteRefusal> {
    let prepared = prepare_route_issue(store, view, observed, cutoff_ns, frame_sequence)?
        .with_max_track_age_ms(max_track_age_ms(source_interval_ms));
    Ok(t::issue_trajectory(&prepared_input(&prepared)))
}

/// As [`route_issue`], and a flight whose source sent no cursor is given one derived from the track
/// against its route, as the conflict probe does (`active_leg`): the leg nearest the track, within
/// the route conformance's `lateral_limit_m` less the track's own radius. With no leg the cursor is
/// missing and the issue answers `ActiveLegUnknown`.
pub fn route_issue_deriving_leg(
    store: &RouteStore,
    view: &SharedFlightView,
    observed: &ObservedTrack,
    cutoff_ns: i64,
    frame_sequence: u64,
    lateral_limit_m: f64,
) -> Result<t::TrajectoryIssueOutput, RouteRefusal> {
    let derive = LegDerive {
        limit_m: lateral_limit_m,
        held: None,
    };
    let prepared = prepare_route_issue_with_leg(
        store,
        view,
        observed,
        cutoff_ns,
        frame_sequence,
        Some(derive),
    )?;
    Ok(t::issue_trajectory(&prepared_input(&prepared)))
}

/// Returns the horizontal baseline and bounded vertical profile from one shared prepared input.
pub fn route_issue_with_performance(
    store: &RouteStore,
    view: &SharedFlightView,
    observed: &ObservedTrack,
    cutoff_ns: i64,
    frame_sequence: u64,
    performance: t::PerformanceEnvelope,
) -> Result<(t::TrajectoryIssueOutput, t::VerticalProfileOutput), RouteRefusal> {
    let prepared = prepare_route_issue(store, view, observed, cutoff_ns, frame_sequence)?;
    let input = prepared_input(&prepared);
    Ok((
        t::issue_trajectory(&input),
        t::issue_vertical_profile(&input, performance),
    ))
}

/// The latitude and longitude of the points of the route a flight's plan has at `now_ns`, in
/// order, for a coast track (OA-TRK-457): the newest route revision the store holds for the flight
/// that is usable. Why it is not usable, in the words of the coast entry's refusals. A leg the route
/// leaves open or vectored is read as the straight line between its points, which the coast track
/// states as its basis.
pub(crate) fn coast_route_points(
    store: &RouteStore,
    view: &SharedFlightView,
    now_ns: i64,
) -> Result<Vec<(i32, i32)>, &'static str> {
    use crate::track_control as tc;
    let cutoff_ms = now_ns.div_euclid(1_000_000);
    let key = flight_key(view);
    let evidence: Vec<_> = store
        .revisions
        .iter()
        .filter(|r| r.evidence.key == key)
        .map(|r| r.evidence)
        .collect();
    let selected = t::select_revision_evidence(key, cutoff_ms, &evidence);
    if selected.available == t::Availability::Unavailable || selected.selected.key != key {
        return Err(tc::COAST_NO_ROUTE);
    }
    if route_refusal_blocks(store, selected.selected, cutoff_ms).unwrap_or(true) {
        return Err(tc::COAST_ROUTE_BLOCKED);
    }
    let revision = store
        .revisions
        .iter()
        .find(|r| r.evidence == selected.selected)
        .ok_or(tc::COAST_NO_ROUTE)?;
    if revision.report.failure != RouteFailure::None {
        return Err(tc::COAST_ROUTE_UNRESOLVED);
    }
    let n = usize::from(revision.converted.len);
    let points: Vec<(i32, i32)> = revision
        .converted
        .lat_e7
        .iter()
        .zip(&revision.converted.lon_e7)
        .take(n)
        .map(|(lat, lon)| (*lat, *lon))
        .collect();
    if points.len() < 2 {
        return Err(tc::COAST_ROUTE_SHORT);
    }
    Ok(points)
}

/// Converts a receipt nanosecond timestamp through the shared exact-millisecond gate.
pub(crate) fn receipt_cutoff_ms(cutoff_ns: i64) -> Result<i64, String> {
    ms(cutoff_ns).map_err(String::from)
}

#[cfg(test)]
mod refusal_fence_tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn key(plan_id: [u8; 12]) -> t::FlightKey {
        t::FlightKey {
            gufi: 1u128.to_be_bytes(),
            aircraft_address: 0x00ab_cdef,
            centre: *b"ZAU1",
            plan_id,
        }
    }

    fn revision(key: t::FlightKey, source_ms: i64, available_ms: i64) -> t::RevisionEvidence {
        t::RevisionEvidence {
            source_ms,
            available_ms,
            message_id: 1,
            payload_sha256: [1; 32],
            key,
            reserved: [0; 4],
        }
    }

    fn stored_revision(key: t::FlightKey, source_ms: i64, available_ms: i64) -> RouteRevision {
        RouteRevision {
            evidence: revision(key, source_ms, available_ms),
            text_sha256: [source_ms as u8; 32],
            report: RouteReport {
                failure: RouteFailure::None,
                offered: 0,
                resolved: 0,
                unsupported: 0,
                refused: 0,
                unexamined: 0,
                work_used: 0,
                work_limit: oa_airspace::core::route::MAX_ROUTE_WORK,
            },
            converted: empty_converted_route(),
        }
    }

    // REQ: OA-REG-018
    #[test]
    fn route_refusal_fence_is_scoped_and_preserved_for_historical_cutoffs() {
        let plan_a = key(*b"PLAN00000001");
        let plan_b = key(*b"PLAN00000002");
        let mut store = route_store_new([0; 32]);
        store.route_refusals.push(RouteRefusalFence {
            key: plan_a,
            source_ms: Some(2_000),
            available_ms: 2_000,
            message_id: 2,
            attempted_text_sha256: [2; 32],
            reason: oa_quarantine::REASON_ALTITUDE_ROUTE_INVALID,
        });

        assert!(!route_refusal_blocks(&store, revision(plan_a, 1_000, 1_000), 1_000).unwrap());
        assert!(route_refusal_blocks(&store, revision(plan_a, 1_000, 2_000), 2_000).unwrap());
        assert!(route_refusal_blocks(&store, revision(plan_a, 2_000, 2_000), 2_000).unwrap());
        assert!(!route_refusal_blocks(&store, revision(plan_a, 3_000, 3_000), 3_000).unwrap());
        // A later success changes only cutoffs where it is available. The retained refusal still
        // blocks the older revision at the prior cutoff.
        assert!(route_refusal_blocks(&store, revision(plan_a, 1_000, 1_000), 2_000).unwrap());
        assert!(!route_refusal_blocks(&store, revision(plan_b, 1_000, 1_000), 2_000).unwrap());

        store.route_refusals.first_mut().unwrap().source_ms = None;
        assert!(route_refusal_blocks(&store, revision(plan_a, 1_999, 2_000), 2_000).unwrap());
        assert!(!route_refusal_blocks(&store, revision(plan_a, 2_001, 2_001), 2_001).unwrap());
    }

    // REQ: OA-REG-020
    #[test]
    fn current_route_reuse_expires_old_as_of_queries_and_bounds_churn() {
        let plan = key(*b"PLAN00000001");
        let mut store = route_store_new_with_capacity([0; 32], 2, true);
        route_commit_stage(
            &mut store,
            RouteStage::Revision(stored_revision(plan, 10, 10)),
        );
        route_commit_stage(
            &mut store,
            RouteStage::Revision(stored_revision(plan, 20, 20)),
        );
        assert_eq!(store.revisions.len(), 1);
        assert_eq!(store.history_expiries.len(), 1);
        assert!(!route_history_expired(&store, plan, 9).unwrap());
        assert!(route_history_expired(&store, plan, 10).unwrap());
        assert!(route_history_expired(&store, plan, 19).unwrap());
        assert!(!route_history_expired(&store, plan, 20).unwrap());

        for source_ms in 21..=100 {
            route_commit_stage(
                &mut store,
                RouteStage::Revision(stored_revision(plan, source_ms, source_ms)),
            );
        }
        assert_eq!(
            store.revisions.len(),
            1,
            "replacement reuses the current slot"
        );
        assert_eq!(
            store.history_expiries.len(),
            1,
            "expiry index remains per full key"
        );
        assert!(route_history_expired(&store, plan, 50).unwrap());
        assert!(!route_history_expired(&store, plan, 100).unwrap());

        let retirement = route_stage_retirement(&store, plan, 100).unwrap();
        route_commit_stage(&mut store, retirement);
        assert!(store.revisions.is_empty());
        assert!(route_history_expired(&store, plan, 100).unwrap());
        route_commit_stage(
            &mut store,
            RouteStage::Revision(stored_revision(plan, 120, 120)),
        );
        assert_eq!(store.revisions.len(), 1);
        assert!(route_history_expired(&store, plan, 119).unwrap());
        assert!(!route_history_expired(&store, plan, 120).unwrap());
        advance_route_history_watermark(&mut store, CURRENT_ROUTE_HISTORY_RETENTION_MS + 120);
        assert_eq!(store.history_watermark_ms, 120);
        assert!(store.history_expiries.is_empty());
        assert!(route_history_expired(&store, plan, 119).unwrap());
        assert!(!route_history_expired(&store, plan, 120).unwrap());
    }

    // REQ: OA-REG-020
    #[test]
    fn expiry_index_exhaustion_refuses_retirement_without_mutation() {
        let first = key(*b"PLAN00000001");
        let second = key(*b"PLAN00000002");
        let mut store = route_store_new_with_capacity([0; 32], 1, true);
        route_commit_stage(
            &mut store,
            RouteStage::Revision(stored_revision(first, 10, 10)),
        );
        let retirement = route_stage_retirement(&store, first, 11).unwrap();
        route_commit_stage(&mut store, retirement);
        route_commit_stage(
            &mut store,
            RouteStage::Revision(stored_revision(second, 20, 20)),
        );

        let before_revision_count = store.revisions.len();
        let before_expiry_count = store.history_expiries.len();
        assert!(route_stage_retirement(&store, second, 21).is_err());
        assert_eq!(store.revisions.len(), before_revision_count);
        assert_eq!(store.history_expiries.len(), before_expiry_count);
        assert_eq!(
            store.revisions.first().map(|r| r.evidence.key),
            Some(second)
        );
    }

    // REQ: OA-REG-020
    #[test]
    fn history_watermark_reclaims_only_rows_outside_supported_asof_window() {
        let plan = key(*b"PLAN00000001");
        let mut store = route_store_new_with_capacity([0; 32], 4, true);
        // Current at the watermark: a revision available before it is retired (OA-REG-028).
        store.revisions.push(stored_revision(plan, 10, 130));
        store.route_refusals.push(RouteRefusalFence {
            key: plan,
            source_ms: Some(11),
            available_ms: 20,
            message_id: 1,
            attempted_text_sha256: [1; 32],
            reason: oa_quarantine::REASON_INPUT_INVALID,
        });
        store.cursors.push(t::ActiveRouteCursor {
            source_ms: 10,
            available_ms: 20,
            message_id: 1,
            route_payload_sha256: [0; 32],
            key: plan,
            next_fix: t::FixIdentity {
                ident: t::RouteIdentifier {
                    len: 0,
                    bytes: [0; 12],
                },
                region: [0; 4],
                scope: t::RouteIdentifier {
                    len: 0,
                    bytes: [0; 12],
                },
                class: 0,
            },
            reserved: [0; 5],
        });
        store.cursor_text_hashes.push([2; 32]);

        let watermark = CURRENT_ROUTE_HISTORY_RETENTION_MS + 120;
        advance_route_history_watermark(&mut store, watermark);
        assert_eq!(store.history_watermark_ms, 120);
        assert!(store.cursors.is_empty());
        assert!(store.cursor_text_hashes.is_empty());
        // The expired refusal still protects an older current route, so it cannot be reclaimed.
        assert_eq!(store.route_refusals.len(), 1);
        assert!(!source_time_is_retained(&store, 119));
        assert!(route_history_expired(&store, plan, 119).unwrap());

        assert!(store.revisions.pop().is_some());
        store.revisions.push(stored_revision(plan, 12, watermark));
        advance_route_history_watermark(&mut store, watermark + 1);
        assert!(store.route_refusals.is_empty());
    }

    const HOUR_MS: i64 = 3_600_000;
    const DAY_MS: i64 = 24 * HOUR_MS;

    fn plan_key(n: u32) -> t::FlightKey {
        let mut id = [0u8; 12];
        id[..4].copy_from_slice(&n.to_be_bytes());
        key(id)
    }

    // One flight amended every six minutes for thirty hours (300 revisions, over the 256 of the
    // table): the table holds only what is inside the retention, the old intervals are expired,
    // and no revision is ever refused. Both profiles.
    // REQ: OA-REG-018
    #[test]
    fn a_flight_amended_for_thirty_hours_never_fills_the_route_store() {
        for reclaim in [false, true] {
            let mut store = route_store_new_with_capacity([0; 32], 256, reclaim);
            let plan = plan_key(1);
            let base = 2 * DAY_MS;
            let mut most = 0;
            for n in 0..300i64 {
                let at = base + n * 6 * 60_000;
                advance_route_history_watermark(&mut store, at);
                assert!(
                    revision_admission_ok(&store, plan),
                    "revision {n} refused (reclaim {reclaim})"
                );
                route_commit_stage(
                    &mut store,
                    RouteStage::Revision(stored_revision(plan, at, at)),
                );
                most = most.max(store.revisions.len());
            }
            let end = base + 299 * 6 * 60_000;
            // Under 24 h of six-minute amendments (240) and the ten between the passes.
            assert!(
                most <= 24 * 10 + 11,
                "{most} revisions held at most (reclaim {reclaim})"
            );
            assert!(store.history_expiries.len() <= 1);
            // A time the retired revisions covered is expired, not unknown or current.
            assert!(route_history_expired(&store, plan, base + HOUR_MS).unwrap());
            assert!(route_history_expired(&store, plan, end - 25 * HOUR_MS).unwrap());
            assert!(!route_history_expired(&store, plan, end).unwrap());
        }
    }

    // Many flights, each filed once and never heard of again, for three days at one a minute
    // (4,320, more than a table of 3,000 would hold if nothing were retired): the revisions, the fences and the
    // history expiries stay within a bound of what 48 hours holds, and nothing is refused.
    // REQ: OA-REG-018
    #[test]
    fn many_flights_over_three_days_hold_every_route_table_to_a_bound() {
        for reclaim in [false, true] {
            let capacity = 3_000;
            let mut store = route_store_new_with_capacity([0; 32], capacity, reclaim);
            let base = 2 * DAY_MS;
            let (mut most_rev, mut most_exp) = (0, 0);
            let mut refused = 0;
            for n in 0..4_320u32 {
                let at = base + i64::from(n) * 60_000;
                // A flight a minute: 1,440 a day, so 24 h of them are held, and the expiries
                // of the day before.
                let plan = plan_key(n);
                advance_route_history_watermark(&mut store, at);
                if !revision_admission_ok(&store, plan) {
                    refused += 1;
                    continue;
                }
                route_commit_stage(
                    &mut store,
                    RouteStage::Revision(stored_revision(plan, at, at)),
                );
                most_rev = most_rev.max(store.revisions.len());
                most_exp = most_exp.max(store.history_expiries.len());
            }
            // A flight is held for a day and its expiry for another, 2,880 of them: inside 3,000.
            assert_eq!(refused, 0, "reclaim {reclaim}");
            assert!(
                most_rev <= capacity,
                "{most_rev} revisions (reclaim {reclaim})"
            );
            assert!(
                most_exp <= capacity,
                "{most_exp} expiries (reclaim {reclaim})"
            );
            assert!(
                store.revisions.len() <= 1_440 + 2,
                "{}",
                store.revisions.len()
            );
            // The first flight's route is gone and its interval expired.
            assert!(route_history_expired(&store, plan_key(0), base + 60_000).unwrap());
        }
    }

    // The pass runs once a minute, not on every call.
    // REQ: OA-REG-018
    #[test]
    fn the_retirement_pass_runs_once_a_minute() {
        let mut store = route_store_new_with_capacity([0; 32], 256, false);
        let plan = plan_key(1);
        let base = 3 * DAY_MS;
        route_commit_stage(
            &mut store,
            RouteStage::Revision(stored_revision(plan, 10, 10)),
        );
        retire_stale_routes(&mut store, base);
        assert!(store.revisions.is_empty());
        route_commit_stage(
            &mut store,
            RouteStage::Revision(stored_revision(plan, 20, 20)),
        );
        retire_stale_routes(&mut store, base + 59_999);
        assert_eq!(store.revisions.len(), 1, "not yet a minute on");
        retire_stale_routes(&mut store, base + 60_000);
        assert!(store.revisions.is_empty());
    }
}

#[cfg(test)]
mod admit_batch_tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn filed(gufi: u128, plan: u8) -> NormalizedEvent {
        let mut event = crate::input::parse_event_line(&format!(
            "v1\t2000000000\t2000000000\t1\tROUTE\t{gufi:032x}\tABCDEF\tZAU1\tFILED_ROUTE\tPLAN0000000{plan}\tFIXB\tNOT A ROUTE"
        ))
        .unwrap();
        event.identity.flight_gufi = gufi;
        event
    }

    fn fence(key: t::FlightKey) -> RouteRefusalFence {
        RouteRefusalFence {
            key,
            source_ms: Some(1),
            available_ms: 1,
            message_id: 1,
            attempted_text_sha256: [0; 32],
            reason: 1,
        }
    }

    fn key_of(event: &NormalizedEvent) -> t::FlightKey {
        let EventKind::FiledRoute { plan_id, .. } = event.kind else {
            unreachable!()
        };
        event_key(event, plan_id)
    }

    // Derivation: unit then sector, each zero padded to four bytes, become one zero-padded
    // identifier of the unit's letters and then the sector's, and a unit of four letters or a
    // sector of none changes nothing.
    // REQ: OA-REG-097
    #[test]
    fn an_owner_of_unit_and_sector_is_one_padded_identifier() {
        let of = |unit: &[u8], sector: &[u8]| {
            let mut owner = [0u8; 8];
            for (slot, byte) in owner.iter_mut().zip(unit) {
                *slot = *byte;
            }
            for (slot, byte) in owner.iter_mut().skip(4).zip(sector) {
                *slot = *byte;
            }
            owner
        };
        assert_eq!(owner_identifier(of(b"ZJX", b"43")), *b"ZJX43\0\0\0");
        assert_eq!(owner_identifier(of(b"ZJX1", b"")), *b"ZJX1\0\0\0\0");
        assert_eq!(owner_identifier(of(b"ZAU", b"")), *b"ZAU\0\0\0\0\0");
        assert_eq!(owner_identifier(of(b"ZAU1", b"1234")), *b"ZAU11234");
        assert_eq!(owner_identifier([0; 8]), [0; 8]);
    }

    // REQ: OA-REG-018
    // Derivation: the class of a refusal is its text or its kind, never the counts, so a tally of
    // reasons does not split by the counts of one flight.
    // REQ: OA-REG-097
    #[test]
    fn a_route_refusal_class_names_its_kind_without_its_counts() {
        let named: RouteRefusal = "no route for the flight".into();
        assert_eq!(named.class(), "no route for the flight");
        let evidence = RouteRefusal::Evidence {
            refusal: t::EvidenceRefusal::NoAvailableEvidence,
            counts: [9; 11],
        };
        let class = evidence.class();
        assert!(class.starts_with("route evidence "), "{class}");
        assert!(!class.contains('9'), "{class}");
    }

    #[test]
    fn plain_tables_admit_up_to_exactly_their_free_rows() {
        let event = filed(1, 1);
        let mut store = route_store_new_with_capacity([0; 32], 4, false);
        // 2 free rows: one event fits, two fit, three do not.
        store.route_refusals.resize(3, fence(key_of(&event)));
        store.route_refusals.truncate(2);
        let two = [filed(1, 1), filed(2, 1)];
        let three = [filed(1, 1), filed(2, 1), filed(3, 1)];
        assert!(route_admit_batch(&store, &two[..1]).is_ok());
        assert!(route_admit_batch(&store, &two).is_ok());
        assert_eq!(
            route_admit_batch(&store, &three).unwrap_err(),
            "route revision/fence capacity exhausted"
        );
        // Other items never count.
        let mut mixed = three.to_vec();
        mixed.truncate(2);
        mixed.push(crate::input::parse_event_line(
            "v1\t2000000000\t2000000000\t2\tSURVEILLANCE\t00000000000000000000000000000000\tABCDEF\tZAU1\tGROUND_UNKNOWN",
        ).unwrap());
        assert!(route_admit_batch(&store, &mixed).is_ok());
    }

    // REQ: OA-REG-018
    #[test]
    fn refusals_and_revisions_share_the_smaller_capacity() {
        let event = filed(1, 1);
        let mut store = route_store_new_with_capacity([0; 32], 4, false);
        store.refusal_capacity = 3;
        store.route_refusals.resize(2, fence(key_of(&event)));
        // Refusal capacity 3 binds below revision capacity 4: one free row.
        assert!(route_admit_batch(&store, &[filed(1, 1)]).is_ok());
        assert!(route_admit_batch(&store, &[filed(1, 1), filed(2, 1)]).is_err());
        store.refusal_capacity = 5;
        store.revision_capacity = 3;
        assert!(route_admit_batch(&store, &[filed(1, 1)]).is_ok());
        assert!(route_admit_batch(&store, &[filed(1, 1), filed(2, 1)]).is_err());
    }

    // REQ: OA-REG-018
    #[test]
    fn reclaimed_tables_judge_new_keys_fences_and_expiries_separately() {
        let event = filed(1, 1);
        let key = key_of(&event);
        let revision = |k| RouteRevision {
            evidence: t::RevisionEvidence {
                source_ms: 1,
                available_ms: 1,
                message_id: 1,
                payload_sha256: [0; 32],
                key: k,
                reserved: [0; 4],
            },
            text_sha256: [0; 32],
            report: RouteReport {
                failure: RouteFailure::None,
                offered: 0,
                resolved: 0,
                unsupported: 0,
                refused: 0,
                unexamined: 0,
                work_used: 0,
                work_limit: oa_airspace::core::route::MAX_ROUTE_WORK,
            },
            converted: empty_converted_route(),
        };
        // Revisions: capacity 2, one held for key 1. A second new key fits, a third does not;
        // an amendment of the held key needs no revision row.
        let mut store = route_store_new_with_capacity([0; 32], 2, true);
        store.revisions.push(revision(key));
        assert!(route_admit_batch(&store, &[filed(1, 1), filed(1, 1)]).is_ok());
        assert!(route_admit_batch(&store, &[filed(2, 1)]).is_ok());
        assert!(route_admit_batch(&store, &[filed(2, 1), filed(3, 1)]).is_err());
        // Fences: capacity 2 with one held leaves one.
        let mut store = route_store_new_with_capacity([0; 32], 2, true);
        store.route_refusals.push(fence(key));
        assert!(route_admit_batch(&store, &[filed(1, 1)]).is_ok());
        assert!(route_admit_batch(&store, &[filed(1, 1), filed(1, 2)]).is_err());
        // Expiries: capacity 2 with one held leaves one.
        let mut store = route_store_new_with_capacity([0; 32], 2, true);
        store.history_expiries.push(RouteHistoryExpiry {
            key,
            from_available_ms: 0,
            until_available_ms: 9,
            until_inclusive: false,
        });
        assert!(route_admit_batch(&store, &[filed(1, 1)]).is_ok());
        assert!(route_admit_batch(&store, &[filed(1, 1), filed(1, 2)]).is_err());
    }

    // REQ: OA-REG-018
    #[test]
    fn a_filed_route_without_a_full_key_takes_no_room_and_does_not_refuse_the_batch() {
        let store = route_store_new_with_capacity([0; 32], 1, false);
        let mut event = filed(1, 1);
        event.identity.flight_gufi = 0;
        // Room for one fenced route remains whatever number of keyless routes are offered.
        assert!(route_admit_batch(&store, &[event, event, filed(1, 1)]).is_ok());
        let mut event = filed(1, 1);
        // An address above 24 bits is anonymous and keys nothing; address 0 (a plan stating none)
        // is keyed by the plan (OA-FLT-084).
        event.identity.aircraft_address = 0x0100_0000;
        assert!(route_admit_batch(&store, &[event]).is_ok());
        assert!(matches!(
            route_stage_event(
                &store,
                &crate::cli::synthetic_model().unwrap(),
                &event,
                &Default::default()
            ),
            Ok(RouteStage::Refusal { fence: None, .. })
        ));
        assert!(route_admit_batch(&store, &[]).is_ok());
    }
}

#[cfg(test)]
mod route_refusal_text_tests {
    use super::*;

    // REQ: OA-REG-014
    #[test]
    fn evidence_refusal_prints_every_count_in_its_own_place() {
        // Eleven distinct values: a count read from, or written to, the wrong slot changes the text.
        let counts = t::EvidenceCounts {
            examined: 1,
            foreign_gufi: 2,
            foreign_aircraft_address: 3,
            foreign_reporting_centre: 4,
            future_source: 5,
            future_availability: 6,
            invalid_time_order: 7,
            invalid_identity: 8,
            duplicates: 9,
            conflicts: 10,
            over_capacity_unexamined: 11,
        };
        let refusal = RouteRefusal::evidence(t::EvidenceRefusal::NoAvailableEvidence, counts);
        assert_eq!(
            refusal.to_string(),
            format!(
                "route evidence: {:?}; counts={:?}",
                t::EvidenceRefusal::NoAvailableEvidence,
                counts
            )
        );
        assert_eq!(
            refusal,
            RouteRefusal::Evidence {
                refusal: t::EvidenceRefusal::NoAvailableEvidence,
                counts: [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
            }
        );
    }

    // REQ: OA-REG-014
    #[test]
    fn evidence_counts_narrow_at_the_u32_edge() {
        let at_edge = t::EvidenceCounts {
            examined: u64::from(u32::MAX),
            foreign_gufi: u64::from(u32::MAX) + 1,
            foreign_aircraft_address: 0,
            foreign_reporting_centre: 0,
            future_source: 0,
            future_availability: 0,
            invalid_time_order: 0,
            invalid_identity: 0,
            duplicates: 0,
            conflicts: 0,
            over_capacity_unexamined: 0,
        };
        assert_eq!(
            RouteRefusal::evidence(t::EvidenceRefusal::TooManyCandidates, at_edge),
            RouteRefusal::Evidence {
                refusal: t::EvidenceRefusal::TooManyCandidates,
                // The largest representable count is exact; one past it saturates, never wraps.
                counts: [u32::MAX, u32::MAX, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            }
        );
    }

    // REQ: OA-REG-014
    #[test]
    fn conversion_and_static_refusals_print_their_exact_words() {
        let report = RouteReport {
            failure: RouteFailure::None,
            offered: 1,
            resolved: 2,
            unsupported: 3,
            refused: 4,
            unexamined: 5,
            work_used: 6,
            work_limit: 7,
        };
        assert_eq!(
            RouteRefusal::Conversion(report).to_string(),
            format!("route conversion: {report:?}")
        );
        assert_eq!(
            RouteRefusal::from("same-source cursor conflict").to_string(),
            "same-source cursor conflict"
        );
    }
}

#[cfg(test)]
mod static_refusal_fence_tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn valid_key() -> t::FlightKey {
        t::FlightKey {
            gufi: 1u128.to_be_bytes(),
            aircraft_address: 0x00ab_cdef,
            centre: *b"ZAU1",
            plan_id: *b"PLAN00000001",
        }
    }

    // REQ: OA-REG-014
    #[test]
    fn the_history_expiry_budget_is_exact_at_the_capacity_edge() {
        let mut store = route_store_new_with_capacity([0; 32], 1, true);
        store.history_expiries.push(RouteHistoryExpiry {
            key: valid_key(),
            from_available_ms: 0,
            until_available_ms: 10,
            until_inclusive: false,
        });
        let mut other = valid_key();
        other.plan_id[0] ^= 1;
        assert_eq!(route_history_expired(&store, other, 5), Ok(false));
        store.history_expiries.push(RouteHistoryExpiry {
            key: other,
            from_available_ms: 0,
            until_available_ms: 10,
            until_inclusive: false,
        });
        assert_eq!(
            route_history_expired(&store, other, 5),
            Err("route history-expiry budget exceeded")
        );
    }

    // REQ: OA-REG-014
    #[test]
    fn exact_millisecond_conversion_refuses_negative_and_fractional_times() {
        const EXACT: &str = "trajectory evidence requires exact whole milliseconds";
        assert_eq!(ms(1_000_000_000), Ok(1_000));
        assert_eq!(ms(0), Ok(0));
        assert_eq!(ms(-1_000_000), Err(EXACT), "negative whole milliseconds");
        assert_eq!(ms(1_000_000_001), Err(EXACT), "positive fractional");
        assert_eq!(ms(-1), Err(EXACT), "negative fractional");
    }

    fn two_point_route(source: u8, path_term: u8, connected: u8) -> ConvertedRoute {
        let mut route = empty_converted_route();
        route.len = 2;
        route.source[0] = RouteSource::DirectFix as u8;
        route.source[1] = source;
        route.path_term[1] = path_term;
        route.connected[1] = connected;
        route
    }

    // REQ: OA-REG-014
    #[test]
    fn route_point_capacity_is_exact_at_the_edge() {
        const FULL: &str = "converted route exceeds trajectory capacity";
        let mut route = empty_converted_route();
        route.len = u16::try_from(t::MAX_ROUTE_POINTS).unwrap();
        assert_ne!(trajectory_points(&route).err(), Some(FULL));
        route.len += 1;
        assert_eq!(trajectory_points(&route).err(), Some(FULL));
    }

    // REQ: OA-REG-014
    #[test]
    fn path_terms_are_refused_for_each_non_procedure_source_on_its_own() {
        const MSG: &str = "non-procedure route point has a procedure path term";
        let direct_fix = two_point_route(RouteSource::DirectFix as u8, PATH_DF, 1);
        assert_eq!(trajectory_points(&direct_fix).err(), Some(MSG));
        let airway = two_point_route(RouteSource::Airway as u8, PATH_DF, 1);
        assert_eq!(trajectory_points(&airway).err(), Some(MSG));
    }

    // REQ: OA-REG-014
    #[test]
    fn each_source_and_path_term_pair_maps_to_its_own_geometry() {
        let geometry = |source: RouteSource, path_term: u8| {
            let route = two_point_route(source as u8, path_term, 1);
            trajectory_points(&route).map(|points| points.get(1).map(|point| point.geometry))
        };
        let none = oa_airspace::core::model::path_term::NONE;
        assert_eq!(
            geometry(RouteSource::Airway, none),
            Ok(Some(t::PathGeometry::GreatCircleLeg))
        );
        assert_eq!(
            geometry(RouteSource::Procedure, PATH_TF),
            Ok(Some(t::PathGeometry::GreatCircleLeg))
        );
        assert_eq!(
            geometry(RouteSource::Procedure, PATH_DF),
            Ok(Some(t::PathGeometry::DirectTo))
        );
        assert_eq!(
            geometry(RouteSource::DirectConnector, PATH_DF),
            Ok(Some(t::PathGeometry::DirectTo))
        );
        assert_eq!(
            geometry(RouteSource::Procedure, PATH_IF),
            Err("procedure leg of this kind cannot claim a connected incoming path")
        );
    }

    // REQ: OA-RTE-016
    #[test]
    fn a_point_after_an_open_or_vector_leg_is_a_vectors_gap_and_a_value_past_it_is_refused() {
        // Derivation: `connected` 2 is unjoined like 0, so the geometry is the gap, for any
        // procedure leg kind; 3 is no value of the column.
        let geometry = |term: u8, connected: u8| {
            let route = two_point_route(RouteSource::Procedure as u8, term, connected);
            trajectory_points(&route).map(|points| points.get(1).map(|point| point.geometry))
        };
        for term in [4, 7, 18] {
            assert_eq!(
                geometry(term, CONNECTED_AFTER_VECTORS),
                Ok(Some(t::PathGeometry::VectorsGap)),
                "{term}"
            );
        }
        assert_eq!(
            geometry(18, 3),
            Err("converted route has invalid connected flag")
        );
        let mut route = two_point_route(RouteSource::Procedure as u8, 18, 1);
        route.connected[1] = CONNECTED_AFTER_VECTORS;
        assert_eq!(after_vectors_of(&route), [false, true]);
        route.len = 1;
        assert_eq!(after_vectors_of(&route), [false]);
    }

    // REQ: OA-RTE-015
    #[test]
    fn a_procedure_point_of_a_leg_that_is_no_direct_or_track_leg_is_a_gap_not_a_refusal() {
        // Derivation: a course to fix (CF, code 4), a hold to manual termination (HM, 14) and an
        // arc (RF, 17) end at a fix of the data but are joined to nothing before it, so the
        // converted route marks them not connected and the trajectory reads a vectors gap.
        let gap = |term: u8| {
            let route = two_point_route(RouteSource::Procedure as u8, term, 0);
            trajectory_points(&route).map(|points| points.get(1).map(|point| point.geometry))
        };
        for term in [4, 14, 17] {
            assert_eq!(gap(term), Ok(Some(t::PathGeometry::VectorsGap)), "{term}");
        }
        let none = oa_airspace::core::model::path_term::NONE;
        assert_eq!(
            trajectory_points(&two_point_route(RouteSource::Procedure as u8, none, 0)).err(),
            Some("procedure point has no path term")
        );
    }
}
