//! The frame state digest sees every field of every list it writes as bytes, the order and the
//! length of those lists, and the rest of the frame as text.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::flight::{AdapterRefusal, FlightApplyOutcome};
use crate::input_log_state::state_digest;
use crate::route::RouteRefusal;
use crate::runtime::{FlightEvidence, VerticalNote};
use oa_display::core::safety::{FeedState, FeedStatus};
use oa_display::interaction::{FlightIdentity, TargetView};
use oa_flight::Outcome;
use oa_safety::inhibit::Suppressed;
use oa_safety::net::NetId;

/// The digest of a copy, so the frame under test is never touched.
fn digest(frame: &RegionalFrame) -> [u8; 32] {
    state_digest(&mut frame.clone())
}
use crate::runtime::{regional_step, RegionalFrame};
use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use crate::scale_run::{centre_for, new_runtime, profile_for};
use crate::surveillance::ObservedTrack;
use oa_ca::{Alert, AltLost};

/// A real frame of a small synthetic run, its canonical lists emptied.
fn base() -> RegionalFrame {
    let load = ScaleLoad::new(LoadSpec {
        seed: 7,
        aircraft: 60,
        variant: LoadVariant::Conus,
    });
    let mut runtime =
        new_runtime(centre_for(LoadVariant::Conus), profile_for(true), false).unwrap();
    let mut frame = None;
    for second in 1..=6 {
        frame = Some(regional_step(&mut runtime, &load.batch(second).unwrap()).unwrap());
    }
    let mut frame = frame.unwrap();
    frame.surveillance.tracks.clear();
    frame.surveillance.flags.clear();
    frame.surveillance.ca_open.clear();
    frame.surveillance.ca_closed.clear();
    frame.surveillance.ca_altitude_lost.clear();
    frame.surveillance.ca_suppressed.clear();
    frame.surveillance.feeds.clear();
    frame.controller_views.clear();
    frame.flight_operations.clear();
    frame.flights.clear();
    frame
}

fn track(n: u8) -> ObservedTrack {
    ObservedTrack {
        state_ns: 1_000 + i64::from(n),
        newest_source_ns: 2_000 + i64::from(n),
        address: 0xabc000 + u32::from(n),
        lat_e7: 410_000_000 + i32::from(n),
        lon_e7: -870_000_000 + i32::from(n),
        altitude_ft: 10_000 + i32::from(n),
        vertical_rate_fpm: 100 + i32::from(n),
        east_mmps: 200 + i32::from(n),
        north_mmps: 300 + i32::from(n),
        r95_mm: 400 + u32::from(n),
    }
}

fn alert(n: u8) -> Alert {
    Alert {
        addr_a: 0xabc000 + u32::from(n),
        addr_b: 0xdef000 + u32::from(n),
        start_ns: 10 + i64::from(n),
        end_ns: 20 + i64::from(n),
        peak_ns: 15 + i64::from(n),
        ttl_first_s: 60.0 + f32::from(n),
        ttl_peak_s: 30.0 + f32::from(n),
        h_now_peak_m: 1000.0 + f32::from(n),
        h_miss_peak_m: 900.0 + f32::from(n),
        min_h_miss_m: 800.0 + f32::from(n),
        min_v_miss_ft: 500.0 + f32::from(n),
        h_eff_m: 5000.0 + f32::from(n),
        v_eff_ft: 1000.0 + f32::from(n),
        alt_ft: 12_000.0 + f32::from(n),
        lat_e7: 410_000_000 + i32::from(n),
        lon_e7: -870_000_000 + i32::from(n),
        ticks_conflict: 5 + u32::from(n),
        ticks_current: 3 + u32::from(n),
        ticks_unevaluated: 1 + u32::from(n),
        flags: 7 + u16::from(n),
        ground_either: 1,
        later_ds: 10 + n,
        area_shown: 9 + u32::from(n),
    }
}

fn lost(n: u8) -> AltLost {
    AltLost {
        t_ns: 50 + i64::from(n),
        addr: 0xabc000 + u32::from(n),
        last_alt_ft: 9000.0 + f32::from(n),
        lat_e7: 410_000_000 + i32::from(n),
        lon_e7: -870_000_000 + i32::from(n),
        flags: 2,
        ground: 0,
    }
}

fn evidence_row(n: u8) -> FlightEvidence {
    FlightEvidence {
        address: 0xabc000 + u32::from(n),
        claimants: usize::from(n),
        view: None,
        trajectory: None,
        vertical_profile: u32::from(n),
        vertical_note: VerticalNote::None,
        refusal: None,
    }
}

fn ident(n: u8) -> FlightIdentity {
    FlightIdentity {
        gufi: [n; 16],
        aircraft_address: 0xabc000 + u32::from(n),
        centre: *b"ZAU1",
        plan_id: [n.wrapping_add(1); 12],
    }
}

fn view(n: u8) -> TargetView {
    TargetView {
        address: 0xabc000 + u32::from(n),
        generation: 1 + u32::from(n),
        identity_claims: 1 + u16::from(n),
        identity_present: 1,
        reserved: 0,
        identity: ident(n),
    }
}

fn operation(n: u8) -> FlightApplyOutcome {
    FlightApplyOutcome {
        operation: Some(Outcome::Refused(n)),
        adapter_refusal: Some(AdapterRefusal::OfferRequiresCurrentOwner),
        ignored_non_flight_event: false,
    }
}

fn suppressed(n: u8) -> Suppressed {
    Suppressed {
        time_ns: 70 + i64::from(n),
        alert_start_ns: 60 + i64::from(n),
        inhibition_id: 5 + u32::from(n),
        addr_a: 0xabc000 + u32::from(n),
        addr_b: 0xdef000 + u32::from(n),
        lat_e7: 410_000_000 + i32::from(n),
        lon_e7: -870_000_000 + i32::from(n),
        net: NetId::Msaw,
        source: 1,
    }
}

fn feed(n: u8) -> FeedStatus {
    FeedStatus {
        name: [b'A' + n, b'B', 0, 0, 0, 0, 0, 0],
        state: FeedState::Slow {
            age_ms: 100 + u32::from(n),
        },
    }
}

/// A frame with two of each list, so a change to the first element is a change inside a list.
fn full() -> RegionalFrame {
    let mut frame = base();
    let s = &mut frame.surveillance;
    s.tracks = vec![track(1), track(2)];
    s.flags = vec![0x0101, 0x0202];
    s.ca_open = vec![alert(1), alert(2)];
    s.ca_closed = vec![alert(3), alert(4)];
    s.ca_altitude_lost = vec![lost(1), lost(2)];
    s.ca_suppressed = vec![suppressed(1), suppressed(2)];
    s.feeds = vec![feed(1), feed(2)];
    frame.controller_views = vec![view(1), view(2)];
    frame.flight_operations = vec![operation(1), operation(2)];
    frame.flights = vec![evidence_row(1), evidence_row(2)];
    frame
}

/// A change to one field, the smallest that changes its bits.
trait Nudge {
    fn nudge(self) -> Self;
}

macro_rules! nudge_int {
    ($($t:ty),+) => { $( impl Nudge for $t { fn nudge(self) -> Self { self ^ 1 } } )+ };
}
nudge_int!(u8, u16, u32, i32, i64, usize);

impl Nudge for bool {
    fn nudge(self) -> Self {
        !self
    }
}

impl<const N: usize> Nudge for [u8; N] {
    fn nudge(mut self) -> Self {
        self[0] ^= 1;
        self
    }
}

impl Nudge for f32 {
    fn nudge(self) -> Self {
        f32::from_bits(self.to_bits() ^ 1)
    }
}

/// For each listed field of `$ty`, the digest changes when only that field of the first element
/// of `$list` changes. The pattern has no `..`, so a field missing from the list does not compile.
macro_rules! every_field_counts {
    ($ty:ident, $list:ident, [$($field:ident),+ $(,)?]) => {{
        fn all_listed(value: &$ty) {
            let $ty { $($field: _),+ } = value;
        }
        let frame = full();
        all_listed(&frame.surveillance.$list[0]);
        let before = digest(&frame);
        $(
            let mut changed = frame.clone();
            changed.surveillance.$list[0].$field = changed.surveillance.$list[0].$field.nudge();
            assert_ne!(
                digest(&changed),
                before,
                concat!(stringify!($ty), ".", stringify!($field), " is not in the digest")
            );
        )+
    }};
}

/// As above for an element reached by `$pick`; `nested` names fields that are not nudged here
/// (an enum or option, or a struct tested on its own).
macro_rules! every_field_counts_at {
    ($ty:ident, $pick:expr, [$($field:ident),* $(,)?] $(, nested [$($nested:ident),+ $(,)?])?) => {{
        fn all_listed(value: &$ty) {
            let $ty { $($field: _,)* $($($nested: _,)+)? } = value;
        }
        let pick: fn(&mut RegionalFrame) -> &mut $ty = $pick;
        let mut frame = full();
        all_listed(pick(&mut frame));
        let before = digest(&frame);
        $(
            let mut changed = frame.clone();
            let item = pick(&mut changed);
            item.$field = item.$field.nudge();
            assert_ne!(
                digest(&changed),
                before,
                concat!(stringify!($ty), ".", stringify!($field), " is not in the digest")
            );
        )*
    }};
}

// REQ: OA-REG-077
#[test]
fn every_field_of_an_observed_track_is_in_the_state_digest() {
    every_field_counts!(
        ObservedTrack,
        tracks,
        [
            state_ns,
            newest_source_ns,
            address,
            lat_e7,
            lon_e7,
            altitude_ft,
            vertical_rate_fpm,
            east_mmps,
            north_mmps,
            r95_mm
        ]
    );
}

// REQ: OA-REG-077
#[test]
fn every_field_of_an_open_alert_is_in_the_state_digest() {
    every_field_counts!(
        Alert,
        ca_open,
        [
            addr_a,
            addr_b,
            start_ns,
            end_ns,
            peak_ns,
            ttl_first_s,
            ttl_peak_s,
            h_now_peak_m,
            h_miss_peak_m,
            min_h_miss_m,
            min_v_miss_ft,
            h_eff_m,
            v_eff_ft,
            alt_ft,
            lat_e7,
            lon_e7,
            ticks_conflict,
            ticks_current,
            ticks_unevaluated,
            flags,
            ground_either,
            later_ds,
            area_shown
        ]
    );
}

// REQ: OA-REG-077
#[test]
fn every_field_of_a_closed_alert_is_in_the_state_digest() {
    every_field_counts!(
        Alert,
        ca_closed,
        [
            addr_a,
            addr_b,
            start_ns,
            end_ns,
            peak_ns,
            ttl_first_s,
            ttl_peak_s,
            h_now_peak_m,
            h_miss_peak_m,
            min_h_miss_m,
            min_v_miss_ft,
            h_eff_m,
            v_eff_ft,
            alt_ft,
            lat_e7,
            lon_e7,
            ticks_conflict,
            ticks_current,
            ticks_unevaluated,
            flags,
            ground_either,
            later_ds,
            area_shown
        ]
    );
}

// REQ: OA-REG-077
#[test]
fn every_field_of_an_altitude_loss_is_in_the_state_digest() {
    every_field_counts!(
        AltLost,
        ca_altitude_lost,
        [t_ns, addr, last_alt_ft, lat_e7, lon_e7, flags, ground]
    );
}

// REQ: OA-REG-077
#[test]
fn every_flag_word_is_in_the_state_digest() {
    let frame = full();
    let before = digest(&frame);
    for index in 0..2 {
        let mut changed = frame.clone();
        changed.surveillance.flags[index] ^= 1;
        assert_ne!(digest(&changed), before, "flag {index}");
    }
}

// REQ: OA-REG-077
#[test]
fn order_length_and_the_list_an_element_is_in_are_in_the_state_digest() {
    let frame = full();
    let before = digest(&frame);
    let edited = |edit: &dyn Fn(&mut RegionalFrame)| {
        let mut changed = frame.clone();
        edit(&mut changed);
        digest(&changed)
    };
    let mut seen = vec![before];
    let mut differs = |value: [u8; 32], what: &str| {
        assert!(!seen.contains(&value), "{what} did not change the digest");
        seen.push(value);
    };
    differs(
        edited(&|f| f.surveillance.tracks.swap(0, 1)),
        "tracks reordered",
    );
    differs(
        edited(&|f| f.surveillance.tracks.truncate(1)),
        "tracks shortened",
    );
    differs(
        edited(&|f| f.surveillance.flags.swap(0, 1)),
        "flags reordered",
    );
    differs(
        edited(&|f| f.surveillance.flags.truncate(1)),
        "flags shortened",
    );
    differs(
        edited(&|f| f.surveillance.ca_open.swap(0, 1)),
        "open reordered",
    );
    differs(
        edited(&|f| f.surveillance.ca_open.truncate(1)),
        "open shortened",
    );
    differs(
        edited(&|f| f.surveillance.ca_closed.swap(0, 1)),
        "closed reordered",
    );
    differs(
        edited(&|f| f.surveillance.ca_altitude_lost.swap(0, 1)),
        "altitude losses reordered",
    );
    differs(
        edited(&|f| f.surveillance.ca_altitude_lost.truncate(1)),
        "altitude losses shortened",
    );
    // The last open alert moved to the front of the closed list: the two lists hold the same
    // elements in the same order overall, and still differ.
    differs(
        edited(&|f| {
            let moved = f.surveillance.ca_open.pop().unwrap();
            f.surveillance.ca_closed.insert(0, moved);
        }),
        "an alert moved from open to closed",
    );
    // The first closed alert moved to the end of the open list.
    differs(
        edited(&|f| {
            let moved = f.surveillance.ca_closed.remove(0);
            f.surveillance.ca_open.push(moved);
        }),
        "an alert moved from closed to open",
    );
}

// REQ: OA-REG-077
#[test]
fn the_rest_of_the_frame_is_in_the_state_digest_as_text() {
    let frame = full();
    let before = digest(&frame);
    let mut changed = frame.clone();
    changed.sequence ^= 1;
    assert_ne!(digest(&changed), before, "sequence");
    let mut changed = frame.clone();
    changed.surveillance.time_ns ^= 1;
    assert_ne!(digest(&changed), before, "surveillance.time_ns");
    let mut changed = frame.clone();
    changed.console_text.push('x');
    assert_ne!(digest(&changed), before, "console_text");
    assert_eq!(digest(&frame), before, "a copy digests the same");
}

// REQ: OA-REG-077
#[test]
fn the_state_digest_is_not_the_digest_of_the_debug_text() {
    let frame = full();
    assert_ne!(
        digest(&frame),
        oa_sha256::sha256(format!("{frame:?}").as_bytes())
    );
}

// REQ: OA-REG-077
#[test]
fn every_field_of_the_new_lists_is_in_the_state_digest() {
    every_field_counts_at!(
        TargetView,
        |f| &mut f.controller_views[0],
        [
            address,
            generation,
            identity_claims,
            identity_present,
            reserved
        ],
        nested[identity]
    );
    every_field_counts_at!(
        FlightIdentity,
        |f| &mut f.controller_views[0].identity,
        [gufi, aircraft_address, centre, plan_id]
    );
    every_field_counts_at!(
        FlightApplyOutcome,
        |f| &mut f.flight_operations[0],
        [ignored_non_flight_event],
        nested [operation, adapter_refusal]
    );
    every_field_counts_at!(
        Suppressed,
        |f| &mut f.surveillance.ca_suppressed[0],
        [
            time_ns,
            alert_start_ns,
            inhibition_id,
            addr_a,
            addr_b,
            lat_e7,
            lon_e7,
            source
        ],
        nested[net]
    );
    every_field_counts_at!(
        FeedStatus,
        |f| &mut f.surveillance.feeds[0],
        [name],
        nested[state]
    );
}

/// Every value in `values` gives a digest no other value gives.
fn all_distinct<T: Copy>(set: impl Fn(&mut RegionalFrame, T), values: &[T], what: &str) {
    let mut seen: Vec<[u8; 32]> = Vec::new();
    for value in values {
        let mut frame = full();
        set(&mut frame, *value);
        let d = digest(&frame);
        assert!(!seen.contains(&d), "{what}: two values give one digest");
        seen.push(d);
    }
}

// REQ: OA-REG-077
#[test]
fn every_enum_variant_and_option_state_is_distinct_in_the_state_digest() {
    all_distinct(
        |f, state| f.surveillance.feeds[0].state = state,
        &[
            FeedState::Live,
            FeedState::Slow { age_ms: 0 },
            FeedState::Slow { age_ms: 1 },
            FeedState::Lost { age_ms: 0 },
            FeedState::Lost { age_ms: 1 },
            FeedState::NoMessageSeen,
            FeedState::RejectedInput { count: 0 },
            FeedState::RejectedInput { count: 1 },
            FeedState::ClockMismatch,
            FeedState::SlowAgeOverflow,
            FeedState::LostAgeOverflow,
            FeedState::Disconnected,
            FeedState::CoverageLimited,
            FeedState::InvalidHealth,
            FeedState::RegistrationSuspect { events: 0 },
            FeedState::RegistrationSuspect { events: 1 },
            FeedState::RegistrationNotConverging { events: 0 },
            FeedState::RegistrationNotConverging { events: 1 },
            FeedState::RegistrationMore { radars: 0 },
            FeedState::RegistrationMore { radars: 1 },
            FeedState::NoticesMore { notices: 0 },
            FeedState::NoticesMore { notices: 1 },
        ],
        "feed state",
    );
    all_distinct(
        |f, net| f.surveillance.ca_suppressed[0].net = net,
        &[
            NetId::ConflictAlert,
            NetId::Msaw,
            NetId::AreaProximity,
            NetId::ApproachPath,
        ],
        "net",
    );
    all_distinct(
        |f, operation| f.flight_operations[0].operation = operation,
        &[
            None,
            Some(Outcome::Applied),
            Some(Outcome::Unchanged),
            Some(Outcome::Refused(0)),
            Some(Outcome::Refused(1)),
        ],
        "outcome and none",
    );
    all_distinct(
        |f, refusal| f.flight_operations[0].adapter_refusal = refusal,
        &[
            None,
            Some(AdapterRefusal::OwnerChangeRequiresTake),
            Some(AdapterRefusal::AcceptingUnitIsNotOfferedTarget),
            Some(AdapterRefusal::TakingUnitIsNotOfferedTarget),
            Some(AdapterRefusal::OfferRequiresCurrentOwner),
            Some(AdapterRefusal::FailingUnitIsNotOfferingOwner),
        ],
        "adapter refusal and none",
    );
}

// REQ: OA-REG-077
#[test]
fn order_and_length_of_the_new_lists_are_in_the_state_digest() {
    let frame = full();
    let before = digest(&frame);
    let mut seen = vec![before];
    let mut check = |edit: &dyn Fn(&mut RegionalFrame), what: &str| {
        let mut changed = frame.clone();
        edit(&mut changed);
        let d = digest(&changed);
        assert!(!seen.contains(&d), "{what} did not change the digest");
        seen.push(d);
    };
    check(&|f| f.controller_views.swap(0, 1), "views reordered");
    check(&|f| f.controller_views.truncate(1), "views shortened");
    check(&|f| f.flight_operations.swap(0, 1), "operations reordered");
    check(&|f| f.flight_operations.truncate(1), "operations shortened");
    check(
        &|f| f.surveillance.ca_suppressed.swap(0, 1),
        "suppressed reordered",
    );
    check(
        &|f| f.surveillance.ca_suppressed.truncate(1),
        "suppressed shortened",
    );
    check(&|f| f.surveillance.feeds.swap(0, 1), "feeds reordered");
    check(&|f| f.surveillance.feeds.truncate(1), "feeds shortened");
}

// REQ: OA-REG-077
#[test]
fn the_digest_leaves_the_frame_as_it_found_it() {
    let mut frame = full();
    let before = format!("{frame:?}");
    let lens = (
        frame.surveillance.tracks.len(),
        frame.controller_views.len(),
        frame.flight_operations.len(),
        frame.surveillance.feeds.len(),
        frame.surveillance.ca_suppressed.len(),
    );
    let first = state_digest(&mut frame);
    assert_eq!(format!("{frame:?}"), before);
    assert_eq!(lens.0, frame.surveillance.tracks.len());
    assert_eq!(lens.1, frame.controller_views.len());
    assert_eq!(lens.2, frame.flight_operations.len());
    assert_eq!(lens.3, frame.surveillance.feeds.len());
    assert_eq!(lens.4, frame.surveillance.ca_suppressed.len());
    assert_eq!(state_digest(&mut frame), first);
}

// REQ: OA-REG-077
#[test]
fn every_field_of_a_flight_evidence_row_is_in_the_state_digest() {
    every_field_counts_at!(
        FlightEvidence,
        |f| &mut f.flights[0],
        [address, claimants, vertical_profile],
        nested [view, trajectory, vertical_note, refusal]
    );
    all_distinct(
        |f, note| f.flights[0].vertical_note = note,
        &[
            VerticalNote::None,
            VerticalNote::Static("a"),
            VerticalNote::Static("b"),
            VerticalNote::Static(""),
            VerticalNote::RouteInputUnavailable,
            VerticalNote::Refused(oa_flight::trajectory::Refusal::RouteTooLong),
            VerticalNote::Refused(oa_flight::trajectory::Refusal::WorkLimit),
        ],
        "vertical note",
    );
    all_distinct(
        |f, refusal| f.flights[0].refusal = refusal,
        &[
            None,
            Some(RouteRefusal::Static("")),
            Some(RouteRefusal::Static("x")),
            Some(RouteRefusal::Static("y")),
        ],
        "route refusal and none",
    );
    let frame = full();
    let before = digest(&frame);
    let mut swapped = frame.clone();
    swapped.flights.swap(0, 1);
    assert_ne!(digest(&swapped), before, "flights reordered");
    let mut shorter = frame.clone();
    shorter.flights.truncate(1);
    assert_ne!(digest(&shorter), before, "flights shortened");
}
