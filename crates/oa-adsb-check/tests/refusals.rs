//! Every refusal: its trigger, its place in the fixed order, its limits to the last float, and
//! its count.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use core::f64::consts::TAU;
use oa_adsb_check::*;

#[derive(Clone, Copy)]
struct In {
    r: Report,
    p: Plot,
    c: Config,
}

fn base() -> In {
    In {
        r: report_north(),
        p: plot_north(),
        c: config(),
    }
}

fn res(i: &In) -> Result<Residual, Refusal> {
    residual(&i.r, &i.p, &i.c)
}

type Mutator = fn(&mut In);

macro_rules! step {
    ($v:ident, $i:ident => $body:expr) => {
        (
            Refusal::$v,
            (|$i: &mut In| {
                $body;
            }) as Mutator,
        )
    };
}

/// One input change per refusal, in the documented order of checks. Each change alone triggers
/// its refusal on an otherwise valid input.
fn chain() -> Vec<(Refusal, Mutator)> {
    vec![
        step!(ConfigGateNotFinite, i => i.c.gate_sigmas = f64::NAN),
        step!(ConfigGateOutOfRange, i => i.c.gate_sigmas = 0.0),
        step!(ConfigWindowOutOfRange, i => i.c.window = 0),
        step!(ConfigBadNeededOutOfRange, i => i.c.bad_needed = 0),
        step!(ConfigAgeOutOfRange, i => i.c.max_age_ns = MAX_AGE_NS + 1),
        step!(ConfigRadiusLimitNotFinite, i => i.c.max_radius_95_m = f64::NAN),
        step!(ConfigRadiusLimitOutOfRange, i => i.c.max_radius_95_m = 0.0),
        step!(AddressOutOfRange, i => i.r.address = MAX_ADDRESS + 1),
        step!(ReportPositionNotFinite, i => i.r.latitude_deg = f64::NAN),
        step!(ReportPositionOutOfRange, i => i.r.latitude_deg = 91.0),
        step!(ReportAltitudeNotFinite, i => i.r.altitude_ft = Some(f64::NAN)),
        step!(ReportAltitudeOutOfRange, i => i.r.altitude_ft = Some(MAX_HEIGHT_FT.next_up())),
        step!(ReportVelocityNotFinite, i => i.r.velocity = Some(Velocity { east_mps: f64::NAN, north_mps: 0.0 })),
        step!(ReportVelocityOutOfRange, i => i.r.velocity = Some(Velocity { east_mps: 2000.0, north_mps: 0.0 })),
        step!(RadiusMissing, i => i.r.radius_95_m = None),
        step!(RadiusNotFinite, i => i.r.radius_95_m = Some(f64::NAN)),
        step!(RadiusOutOfRange, i => i.r.radius_95_m = Some(0.0)),
        step!(RadiusImplausible, i => i.r.radius_95_m = Some(2000.0_f64.next_up())),
        step!(SitePositionNotFinite, i => i.p.site_latitude_deg = f64::NAN),
        step!(SitePositionOutOfRange, i => i.p.site_latitude_deg = 91.0),
        step!(SiteHeightNotFinite, i => i.p.site_height_m = f64::NAN),
        step!(SiteHeightOutOfRange, i => i.p.site_height_m = MAX_SITE_HEIGHT_M.next_up()),
        step!(RangeNotFinite, i => i.p.range_m = f64::NAN),
        step!(RangeOutOfRange, i => i.p.range_m = 0.0),
        step!(AzimuthNotFinite, i => i.p.azimuth_rad = f64::NAN),
        step!(AzimuthOutOfRange, i => i.p.azimuth_rad = TAU),
        step!(PlotHeightNotFinite, i => i.p.height_ft = Some(f64::NAN)),
        step!(PlotHeightOutOfRange, i => i.p.height_ft = Some(MAX_HEIGHT_FT.next_up())),
        step!(SigmaNotFinite, i => i.p.range_sigma_m = f64::NAN),
        step!(SigmaOutOfRange, i => i.p.range_sigma_m = 0.0),
        step!(BiasNotFinite, i => i.p.range_bias_bound_m = f64::NAN),
        step!(BiasOutOfRange, i => i.p.range_bias_bound_m = -1.0),
        step!(AgeTooLarge, i => i.p.time_ns = T0 + 10 * SEC + 1),
        step!(StationaryAgeTooLarge, i => {
            i.r.velocity = None;
            i.p.time_ns = T0 + 5 * SEC + 1;
        }),
        step!(NoHeight, i => {
            i.r.altitude_ft = None;
            i.p.height_ft = None;
        }),
    ]
}

// REQ: OA-TRK-426
#[test]
fn the_base_input_is_accepted() {
    assert!(res(&base()).is_ok());
}

// REQ: OA-TRK-426
#[test]
fn the_chain_lists_every_refusal_but_the_table_one_in_order() {
    let reasons: Vec<Refusal> = chain().iter().map(|(r, _)| *r).collect();
    assert_eq!(reasons.len(), REFUSAL_COUNT - 1);
    assert_eq!(reasons.as_slice(), &REFUSALS[..REFUSAL_COUNT - 1]);
    assert_eq!(REFUSALS[REFUSAL_COUNT - 1], Refusal::TableFull);
}

// REQ: OA-TRK-426
#[test]
fn each_change_alone_gives_its_refusal() {
    for (reason, change) in chain() {
        let mut i = base();
        change(&mut i);
        assert_eq!(res(&i), Err(reason));
    }
}

// REQ: OA-TRK-426
#[test]
fn of_two_faults_the_earlier_in_the_order_is_reported() {
    let steps = chain();
    for (a, (reason_a, change_a)) in steps.iter().enumerate() {
        for (reason_b, change_b) in steps.iter().skip(a + 1) {
            // The later fault is applied first so that, on a shared field, the earlier one stands.
            let mut i = base();
            change_b(&mut i);
            change_a(&mut i);
            assert_eq!(res(&i), Err(*reason_a), "{reason_a:?} then {reason_b:?}");
        }
    }
}

// REQ: OA-TRK-426
#[test]
fn fields_of_one_group_are_checked_in_struct_order() {
    // Latitude out of range comes before longitude not finite.
    let mut i = base();
    i.r.latitude_deg = 91.0;
    i.r.longitude_deg = f64::NAN;
    assert_eq!(res(&i), Err(Refusal::ReportPositionOutOfRange));
    let mut i = base();
    i.p.site_latitude_deg = 91.0;
    i.p.site_longitude_deg = f64::NAN;
    assert_eq!(res(&i), Err(Refusal::SitePositionOutOfRange));
    let mut i = base();
    i.r.velocity = Some(Velocity {
        east_mps: 2000.0,
        north_mps: f64::NAN,
    });
    assert_eq!(res(&i), Err(Refusal::ReportVelocityOutOfRange));
    let mut i = base();
    i.p.range_sigma_m = 0.0;
    i.p.azimuth_sigma_rad = f64::NAN;
    assert_eq!(res(&i), Err(Refusal::SigmaOutOfRange));
    let mut i = base();
    i.p.range_bias_bound_m = -1.0;
    i.p.azimuth_bias_bound_rad = f64::NAN;
    assert_eq!(res(&i), Err(Refusal::BiasOutOfRange));
    let mut i = base();
    i.c.window = 0;
    i.c.bad_needed = 0;
    assert_eq!(res(&i), Err(Refusal::ConfigWindowOutOfRange));
    // And the second field of a pair is checked too.
    let mut i = base();
    i.p.azimuth_sigma_rad = f64::NAN;
    assert_eq!(res(&i), Err(Refusal::SigmaNotFinite));
    let mut i = base();
    i.p.azimuth_bias_bound_rad = f64::NAN;
    assert_eq!(res(&i), Err(Refusal::BiasNotFinite));
    let mut i = base();
    i.c.stationary_age_ns = MAX_AGE_NS + 1;
    assert_eq!(res(&i), Err(Refusal::ConfigAgeOutOfRange));
}

struct Field {
    set: fn(&mut In, f64),
    not_finite: Refusal,
    out_of_range: Refusal,
    ok_low: f64,
    ok_high: f64,
    bad_low: f64,
    bad_high: f64,
    bad_high_reason: Refusal,
}

/// A field with inclusive limits `[lo, hi]`.
fn closed(set: fn(&mut In, f64), nf: Refusal, oor: Refusal, lo: f64, hi: f64) -> Field {
    Field {
        set,
        not_finite: nf,
        out_of_range: oor,
        ok_low: lo,
        ok_high: hi,
        bad_low: lo.next_down(),
        bad_high: hi.next_up(),
        bad_high_reason: oor,
    }
}

/// A field above zero and up to `hi`.
fn positive(set: fn(&mut In, f64), nf: Refusal, oor: Refusal, hi: f64) -> Field {
    Field {
        set,
        not_finite: nf,
        out_of_range: oor,
        ok_low: f64::MIN_POSITIVE,
        ok_high: hi,
        bad_low: 0.0,
        bad_high: hi.next_up(),
        bad_high_reason: oor,
    }
}

fn fields() -> Vec<Field> {
    use Refusal::*;
    let mut radius = positive(
        |i, v| i.r.radius_95_m = Some(v),
        RadiusNotFinite,
        RadiusOutOfRange,
        2000.0,
    );
    radius.bad_high_reason = RadiusImplausible;
    let mut all = vec![
        positive(
            |i, v| i.c.gate_sigmas = v,
            ConfigGateNotFinite,
            ConfigGateOutOfRange,
            MAX_GATE_SIGMAS,
        ),
        positive(
            |i, v| {
                // Keep the report's radius within the limit being tried.
                i.c.max_radius_95_m = v;
                i.r.radius_95_m = Some(if v < 100.0 { v } else { 100.0 });
            },
            ConfigRadiusLimitNotFinite,
            ConfigRadiusLimitOutOfRange,
            MAX_RADIUS_LIMIT_M,
        ),
        closed(
            |i, v| i.r.latitude_deg = v,
            ReportPositionNotFinite,
            ReportPositionOutOfRange,
            -90.0,
            90.0,
        ),
        closed(
            |i, v| i.r.longitude_deg = v,
            ReportPositionNotFinite,
            ReportPositionOutOfRange,
            -180.0,
            180.0,
        ),
        closed(
            |i, v| i.r.altitude_ft = Some(v),
            ReportAltitudeNotFinite,
            ReportAltitudeOutOfRange,
            MIN_HEIGHT_FT,
            MAX_HEIGHT_FT,
        ),
        closed(
            |i, v| {
                i.r.velocity = Some(Velocity {
                    east_mps: v,
                    north_mps: 0.0,
                })
            },
            ReportVelocityNotFinite,
            ReportVelocityOutOfRange,
            -MAX_SPEED_MPS,
            MAX_SPEED_MPS,
        ),
        closed(
            |i, v| {
                i.r.velocity = Some(Velocity {
                    east_mps: 0.0,
                    north_mps: v,
                })
            },
            ReportVelocityNotFinite,
            ReportVelocityOutOfRange,
            -MAX_SPEED_MPS,
            MAX_SPEED_MPS,
        ),
        radius,
    ];
    all.extend(plot_fields());
    all
}

fn plot_fields() -> Vec<Field> {
    use Refusal::*;
    vec![
        closed(
            |i, v| i.p.site_latitude_deg = v,
            SitePositionNotFinite,
            SitePositionOutOfRange,
            -90.0,
            90.0,
        ),
        closed(
            |i, v| i.p.site_longitude_deg = v,
            SitePositionNotFinite,
            SitePositionOutOfRange,
            -180.0,
            180.0,
        ),
        closed(
            |i, v| i.p.site_height_m = v,
            SiteHeightNotFinite,
            SiteHeightOutOfRange,
            MIN_SITE_HEIGHT_M,
            MAX_SITE_HEIGHT_M,
        ),
        positive(
            |i, v| i.p.range_m = v,
            RangeNotFinite,
            RangeOutOfRange,
            MAX_RANGE_M,
        ),
        closed(
            |i, v| i.p.azimuth_rad = v,
            AzimuthNotFinite,
            AzimuthOutOfRange,
            0.0,
            TAU.next_down(),
        ),
        closed(
            |i, v| i.p.height_ft = Some(v),
            PlotHeightNotFinite,
            PlotHeightOutOfRange,
            MIN_HEIGHT_FT,
            MAX_HEIGHT_FT,
        ),
        positive(
            |i, v| i.p.range_sigma_m = v,
            SigmaNotFinite,
            SigmaOutOfRange,
            MAX_RANGE_ERROR_M,
        ),
        positive(
            |i, v| i.p.azimuth_sigma_rad = v,
            SigmaNotFinite,
            SigmaOutOfRange,
            MAX_AZIMUTH_ERROR_RAD,
        ),
        closed(
            |i, v| i.p.range_bias_bound_m = v,
            BiasNotFinite,
            BiasOutOfRange,
            0.0,
            MAX_RANGE_ERROR_M,
        ),
        closed(
            |i, v| i.p.azimuth_bias_bound_rad = v,
            BiasNotFinite,
            BiasOutOfRange,
            0.0,
            MAX_AZIMUTH_ERROR_RAD,
        ),
    ]
}

// REQ: OA-TRK-426
#[test]
fn every_float_field_at_its_limits_and_the_next_float_beyond() {
    for (n, f) in fields().iter().enumerate() {
        for v in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut i = base();
            (f.set)(&mut i, v);
            assert_eq!(res(&i), Err(f.not_finite), "field {n}, value {v}");
        }
        for v in [f.ok_low, f.ok_high] {
            let mut i = base();
            (f.set)(&mut i, v);
            assert!(res(&i).is_ok(), "field {n}, value {v} should be accepted");
        }
        let mut i = base();
        (f.set)(&mut i, f.bad_low);
        assert_eq!(
            res(&i),
            Err(f.out_of_range),
            "field {n}, value {}",
            f.bad_low
        );
        let mut i = base();
        (f.set)(&mut i, f.bad_high);
        assert_eq!(
            res(&i),
            Err(f.bad_high_reason),
            "field {n}, value {}",
            f.bad_high
        );
    }
}

// REQ: OA-TRK-426
#[test]
fn a_negative_zero_radius_and_sigma_are_zero() {
    let mut i = base();
    i.r.radius_95_m = Some(-0.0);
    assert_eq!(res(&i), Err(Refusal::RadiusOutOfRange));
    let mut i = base();
    i.p.range_sigma_m = -0.0;
    assert_eq!(res(&i), Err(Refusal::SigmaOutOfRange));
}

// REQ: OA-TRK-426
#[test]
fn integer_limits() {
    let try_with = |change: fn(&mut In)| {
        let mut i = base();
        change(&mut i);
        res(&i)
    };
    assert!(try_with(|i| i.c.window = 1).is_err()); // bad_needed 3 > window 1
    assert!(try_with(|i| {
        i.c.window = 1;
        i.c.bad_needed = 1;
    })
    .is_ok());
    assert!(try_with(|i| i.c.window = 16).is_ok());
    assert_eq!(
        try_with(|i| i.c.window = 17),
        Err(Refusal::ConfigWindowOutOfRange)
    );
    assert!(try_with(|i| i.c.bad_needed = 1).is_ok());
    assert!(try_with(|i| i.c.bad_needed = 5).is_ok());
    assert_eq!(
        try_with(|i| i.c.bad_needed = 6),
        Err(Refusal::ConfigBadNeededOutOfRange)
    );
    assert!(try_with(|i| i.c.max_age_ns = MAX_AGE_NS).is_ok());
    assert_eq!(
        try_with(|i| i.c.max_age_ns = MAX_AGE_NS + 1),
        Err(Refusal::ConfigAgeOutOfRange)
    );
    assert!(try_with(|i| i.c.stationary_age_ns = MAX_AGE_NS).is_ok());
    assert_eq!(
        try_with(|i| i.c.stationary_age_ns = MAX_AGE_NS + 1),
        Err(Refusal::ConfigAgeOutOfRange)
    );
    assert!(try_with(|i| i.r.address = MAX_ADDRESS).is_ok());
    assert!(try_with(|i| i.r.address = 0).is_ok());
    assert_eq!(
        try_with(|i| i.r.address = MAX_ADDRESS + 1),
        Err(Refusal::AddressOutOfRange)
    );
    assert_eq!(
        try_with(|i| i.r.address = u32::MAX),
        Err(Refusal::AddressOutOfRange)
    );
}

// REQ: OA-TRK-426
#[test]
fn the_age_limits_to_the_nanosecond_in_both_directions() {
    for later in [true, false] {
        let at = |dt: u64, velocity: bool| {
            let mut i = base();
            if !velocity {
                i.r.velocity = None;
            }
            i.p.time_ns = if later { T0 + dt } else { T0 - dt };
            res(&i)
        };
        // With a velocity, only the age limit applies (10 s).
        assert!(at(10 * SEC, true).is_ok());
        assert_eq!(at(10 * SEC + 1, true), Err(Refusal::AgeTooLarge));
        assert!(at(0, true).is_ok());
        // Without one, the stationary limit (5 s) applies as well.
        assert!(at(5 * SEC, false).is_ok());
        assert_eq!(at(5 * SEC + 1, false), Err(Refusal::StationaryAgeTooLarge));
        // Where the stationary limit is the larger, the age limit still comes first.
        let mut i = base();
        i.r.velocity = None;
        i.c.stationary_age_ns = 20 * SEC;
        i.p.time_ns = if later { T0 + 15 * SEC } else { T0 - 15 * SEC };
        assert_eq!(res(&i), Err(Refusal::AgeTooLarge));
    }
}

// REQ: OA-TRK-426
#[test]
fn a_height_from_either_source_is_enough() {
    let mut i = base();
    i.r.altitude_ft = None;
    assert_eq!(res(&i), Err(Refusal::NoHeight));
    i.p.height_ft = Some(10_000.0);
    assert!(res(&i).is_ok());
    let mut i = base();
    i.p.height_ft = None;
    assert!(res(&i).is_ok());
}

// REQ: OA-TRK-426
#[test]
fn a_missing_radius_is_never_zero() {
    let mut i = base();
    i.r.radius_95_m = None;
    assert_eq!(res(&i), Err(Refusal::RadiusMissing));
}

// REQ: OA-TRK-426
#[test]
fn each_refusal_is_counted_on_its_own_slot_and_nothing_is_recorded() {
    for (reason, change) in chain() {
        let mut table = CheckTable::<4>::new();
        let mut i = base();
        change(&mut i);
        for n in 1..=2_u32 {
            assert_eq!(table.observe(&i.r, &i.p, &i.c), Err(reason));
            assert_eq!(table.counts().count(reason), n);
        }
        let others: u32 = REFUSALS
            .iter()
            .filter(|r| **r != reason)
            .map(|r| table.counts().count(*r))
            .sum();
        assert_eq!(others, 0, "{reason:?}");
        assert_eq!(table.counts().accepted, 0);
        assert_eq!(table.counts().refused[reason.index()], 2);
        assert!(table.is_empty());
        assert!(table.list(T0, &i.c).entries().is_empty());
    }
}
