#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
//! Exact-value tests of the pilot model: the delay, the turn, the climb and descent, the level-off,
//! the speed limits, the refusals, the coast of a recorded rate and the replay.

use oa_pilot_sim::*;

const SECTOR: Sector = Sector {
    floor_ft: 9_000,
    ceiling_ft: 45_000,
};

fn start(alt: i32, gs_dkt: u16, track_ddeg: u16, vrate: i32) -> Start {
    Start {
        at_ms: 0,
        lat_e7: 394_000_000,
        lon_e7: -1_049_000_000,
        altitude_ft: alt,
        ground_speed_dkt: gs_dkt,
        track_ddeg,
        vertical_rate_fpm: vrate,
    }
}

fn level(alt: i32) -> Pilot {
    Pilot::new(start(alt, 2_600, 2_650, 0), SECTOR)
}

fn say(r: &Readback) -> String {
    r.text("DAL530").as_str().to_owned()
}

fn said(r: &Readbacks) -> Vec<String> {
    r.iter().map(say).collect()
}

/// Steps `n` times and returns the last fix.
fn run(p: &mut Pilot, n: usize) -> Fix {
    let mut last = p.fix();
    for _ in 0..n {
        last = p.step().0;
    }
    last
}

// REQ: OA-DEMO-008
#[test]
fn a_clearance_takes_effect_exactly_five_seconds_after_the_entry() {
    let mut p = level(12_000);
    p.clear(Clearance::Heading(270), 0).unwrap();
    for k in 1..=4 {
        let (fix, r) = p.step();
        assert!(r.is_empty(), "step {k}");
        assert_eq!(fix.track_ddeg, 2_650, "step {k}");
    }
    let (fix, r) = p.step();
    assert_eq!(fix.at_ms, 5_000);
    assert_eq!(said(&r), ["DAL530 HEADING 270"]);
    assert_eq!(fix.track_ddeg, 2_670);
    // A later entry waits from its own time.
    let mut p = level(12_000);
    p.clear(Clearance::Heading(270), 2_500).unwrap();
    assert!(run_readbacks(&mut p, 7).is_empty());
    assert_eq!(said(&p.step().1), ["DAL530 HEADING 270"]);
}

fn run_readbacks(p: &mut Pilot, n: usize) -> Vec<String> {
    let mut all = Vec::new();
    for _ in 0..n {
        all.extend(said(&p.step().1));
    }
    all
}

// REQ: OA-DEMO-008
#[test]
fn the_turn_follows_the_bank_limited_rate_and_ends_exactly_on_the_heading() {
    let mut p = level(12_000);
    p.clear(Clearance::Heading(270), 0).unwrap();
    let tracks: Vec<u16> = (0..8).map(|_| p.step().0.track_ddeg).collect();
    assert_eq!(
        tracks,
        [2_650, 2_650, 2_650, 2_650, 2_670, 2_689, 2_700, 2_700]
    );
    // The rates at the cap and either side of it (170 kt is the first below 3 degrees a second).
    assert_eq!(turn_rate_deg_s(1_690), 3.0);
    assert_eq!(turn_rate_deg_s(1_000), 3.0);
    assert_eq!(turn_rate_deg_s(0), 3.0);
    assert_eq!(turn_rate_deg_s(-5), 3.0);
    assert!((turn_rate_deg_s(1_700) - 2.995_907_863_890_751_7).abs() < 1e-12);
    assert!((turn_rate_deg_s(2_600) - 1.958_862_834_082_482_4).abs() < 1e-12);
    // At the cap a turn is 30 tenths of a degree a second, exactly.
    let mut p = Pilot::new(start(12_000, 1_000, 900, 0), SECTOR);
    p.clear(Clearance::Heading(180), 0).unwrap();
    let tracks: Vec<u16> = (0..8).map(|_| p.step().0.track_ddeg).collect();
    assert_eq!(tracks, [900, 900, 900, 900, 930, 960, 990, 1_020]);
}

// REQ: OA-DEMO-008
#[test]
fn the_turn_takes_the_shorter_way_and_wraps_through_north() {
    let go = |from: u16, to: u16| {
        let mut p = Pilot::new(start(12_000, 1_000, from, 0), SECTOR);
        p.clear(Clearance::Heading(to), 0).unwrap();
        run(&mut p, 5).track_ddeg
    };
    assert_eq!(go(50, 355), 20); // 5 degrees to 355 is to the left, through north
    assert_eq!(go(3_550, 10), 3_580); // 355 degrees to 10 is to the right, through north
    assert_eq!(go(100, 190), 130); // straight behind turns right
    assert_eq!(go(1_000, 190), 1_030); // 90 degrees to the right
    assert_eq!(go(1_000, 10), 970); // 90 degrees to the left
    assert_eq!(go(100, 10), 100); // already there
    assert_eq!(go(0, 180), 30); // straight behind turns right
    assert_eq!(go(1_800, 0), 1_830); // from 180 to 0 turns right
                                     // A turn of exactly 360 is no turn; 0 and 360 are one heading.
    assert_eq!(go(0, 0), 0);
    let mut p = Pilot::new(start(12_000, 1_000, 3_590, 0), SECTOR);
    p.clear(Clearance::Heading(0), 0).unwrap();
    let t: Vec<u16> = (0..6).map(|_| p.step().0.track_ddeg).collect();
    assert_eq!(t, [3_590, 3_590, 3_590, 3_590, 3_600 % 3_600, 0]);
}

// REQ: OA-DEMO-008
#[test]
fn resume_stops_a_turn_on_the_present_heading() {
    let mut p = Pilot::new(start(12_000, 1_000, 900, 0), SECTOR);
    p.clear(Clearance::Heading(270), 0).unwrap();
    p.clear(Clearance::Resume, 3_000).unwrap();
    let mut tracks = Vec::new();
    let mut all = Vec::new();
    for _ in 0..12 {
        let (f, r) = p.step();
        tracks.push(f.track_ddeg);
        all.extend(said(&r));
    }
    // The turn starts at 5 s (930, 960, 990); the resume lands at 8 s, before that step's turn, and holds 99 degrees.
    assert_eq!(&tracks[3..9], &[900, 930, 960, 990, 990, 990]);
    assert_eq!(tracks[11], 990);
    assert_eq!(all, ["DAL530 HEADING 270", "DAL530 PRESENT HEADING"]);
}

// REQ: OA-DEMO-008
#[test]
fn a_descent_runs_at_the_stated_rates_and_levels_off_on_the_altitude() {
    let mut p = level(12_000);
    p.clear(Clearance::Altitude(10_000), 0).unwrap();
    let mut first = None;
    let mut rows = Vec::new();
    for k in 1..=200 {
        let (f, r) = p.step();
        rows.push((k, f.altitude_ft, f.vertical_rate_fpm));
        if first.is_none() && !r.is_empty() {
            first = Some((k, said(&r)));
        }
    }
    assert_eq!(
        first,
        Some((5, vec!["DAL530 DESCENDING 10000".to_string()]))
    );
    // 1,500 ft/min to 1,000 ft above, then 1,000 ft/min. Step 5 is the first move.
    let at = |k: usize| rows[k - 1];
    assert_eq!(at(4), (4, 12_000, 0));
    assert_eq!(at(5), (5, 11_975, -1_500));
    assert_eq!(at(6), (6, 11_950, -1_500));
    // 1,000 ft above is reached after 40 moves (step 44): that move is the last at 1,500.
    assert_eq!(at(44), (44, 11_000, -1_500));
    assert_eq!(at(45), (45, 10_983, -1_000));
    // Within 100 ft: after 54 moves of 1,000 ft/min (step 98) the aircraft is 100 ft above and the
    // next step places it on the altitude.
    assert_eq!(at(98), (98, 10_100, -1_000));
    assert_eq!(at(99), (99, 10_000, 0));
    assert!(rows[99..]
        .iter()
        .all(|&(_, ft, rate)| ft == 10_000 && rate == 0));
}

// REQ: OA-DEMO-008
#[test]
fn the_level_off_is_read_back_once_and_the_aircraft_never_passes_the_altitude() {
    let mut p = level(12_000);
    p.clear(Clearance::Altitude(11_000), 0).unwrap();
    let mut said_all = Vec::new();
    let mut lowest = i32::MAX;
    for _ in 0..300 {
        let (f, r) = p.step();
        lowest = lowest.min(f.altitude_ft);
        said_all.extend(said(&r));
    }
    assert_eq!(lowest, 11_000);
    assert_eq!(said_all, ["DAL530 DESCENDING 11000", "DAL530 LEVEL 11000"]);
    // The same up, from every start, across the rate change at FL240, ending exactly on the target.
    for (from, to) in [
        (9_000, 9_130),
        (23_500, 24_500),
        (23_999, 24_001),
        (30_000, 20_000),
        (9_500, 45_000),
        (45_000, 9_000),
    ] {
        let mut p = level(from);
        p.clear(Clearance::Altitude(to), 0).unwrap();
        let mut prev = from;
        for _ in 0..2_000 {
            let f = p.step().0;
            if to > from {
                assert!(f.altitude_ft >= prev && f.altitude_ft <= to, "{from} {to}");
            } else {
                assert!(f.altitude_ft <= prev && f.altitude_ft >= to, "{from} {to}");
            }
            prev = f.altitude_ft;
        }
        assert_eq!(prev, to, "{from} {to}");
    }
}

// REQ: OA-DEMO-008
#[test]
fn the_capture_is_one_hundred_feet_and_the_rates_change_at_their_boundaries() {
    // At the entry an altitude within 100 ft is taken at once and read back as level.
    for (target, climbs) in [
        (12_100, false),
        (11_900, false),
        (12_101, true),
        (11_899, true),
    ] {
        let mut p = level(12_000);
        p.clear(Clearance::Altitude(target), 0).unwrap();
        let r = run_readbacks(&mut p, 5);
        if climbs {
            let word = if target > 12_000 {
                "CLIMBING"
            } else {
                "DESCENDING"
            };
            assert_eq!(r, [format!("DAL530 {word} {target}")], "{target}");
        } else {
            assert_eq!(r, [format!("DAL530 LEVEL {target}")], "{target}");
        }
    }
    let mut p = level(12_000);
    p.clear(Clearance::Altitude(12_100), 0).unwrap();
    assert_eq!(run(&mut p, 5).altitude_ft, 12_100);
    // The table of rates, both sides of each boundary.
    assert_eq!(vertical_rate_fpm(23_999, 1), 2_000);
    assert_eq!(vertical_rate_fpm(24_000, 1), 1_500);
    assert_eq!(vertical_rate_fpm(24_000, 5_000), 1_500);
    assert_eq!(vertical_rate_fpm(5_000, 5_000), 2_000);
    assert_eq!(vertical_rate_fpm(30_000, -1_001), 1_500);
    assert_eq!(vertical_rate_fpm(30_000, -1_000), 1_000);
    assert_eq!(vertical_rate_fpm(30_000, -1), 1_000);
    // A descent is not slowed by the altitude where a climb is.
    assert_eq!(vertical_rate_fpm(30_000, -5_000), 1_500);
    assert_eq!(vertical_rate_fpm(5_000, -5_000), 1_500);
    // A climb does not slow in its last 1,000 ft.
    assert_eq!(vertical_rate_fpm(5_000, 500), 2_000);
}

// REQ: OA-DEMO-008
#[test]
fn a_climb_uses_the_slower_rate_from_flight_level_240() {
    let mut p = level(23_990);
    p.clear(Clearance::Altitude(26_000), 0).unwrap();
    let rates: Vec<i32> = (0..40).map(|_| p.step().0.vertical_rate_fpm).collect();
    assert_eq!(rates[4], 2_000);
    assert!(rates[5..9].iter().all(|&r| r == 2_000 || r == 1_500));
    assert_eq!(rates[39], 1_500);
}

// REQ: OA-DEMO-008
#[test]
fn a_speed_is_flown_at_one_knot_a_second_and_stops_on_the_value() {
    let mut p = level(12_000);
    p.clear(Clearance::Speed(250), 0).unwrap();
    let speeds: Vec<u16> = (0..16).map(|_| p.step().0.ground_speed_dkt).collect();
    assert_eq!(&speeds[3..6], &[2_600, 2_590, 2_580]);
    assert_eq!(&speeds[13..], &[2_500, 2_500, 2_500]);
    // A gap smaller than a second's change is closed exactly, from either side.
    let mut p = Pilot::new(start(12_000, 2_605, 2_650, 0), SECTOR);
    p.clear(Clearance::Speed(260), 0).unwrap();
    assert_eq!(run(&mut p, 5).ground_speed_dkt, 2_600);
    let mut p = Pilot::new(start(12_000, 2_595, 2_650, 0), SECTOR);
    p.clear(Clearance::Speed(260), 0).unwrap();
    assert_eq!(run(&mut p, 5).ground_speed_dkt, 2_600);
    // Faster.
    let mut p = level(12_000);
    p.clear(Clearance::Speed(280), 0).unwrap();
    assert_eq!(run(&mut p, 25).ground_speed_dkt, 2_800);
    // Without a speed clearance the speed is the recorded one.
    let mut p = level(12_000);
    assert_eq!(run(&mut p, 60).ground_speed_dkt, 2_600);
}

// REQ: OA-DEMO-008
#[test]
fn a_speed_outside_the_limits_is_flown_at_the_limit_and_the_readback_says_so() {
    let asked = |alt: i32, kt: u16| {
        let mut p = level(alt);
        p.clear(Clearance::Speed(kt), 0).unwrap();
        let r = run_readbacks(&mut p, 5);
        assert_eq!(r.len(), 1);
        r[0].clone()
    };
    assert_eq!(asked(12_000, 160), "DAL530 SPEED 160");
    assert_eq!(asked(12_000, 159), "DAL530 SPEED 160 MINIMUM");
    assert_eq!(asked(12_000, 100), "DAL530 SPEED 160 MINIMUM");
    assert_eq!(asked(12_000, 340), "DAL530 SPEED 340");
    assert_eq!(asked(12_000, 341), "DAL530 SPEED 340 MAXIMUM");
    assert_eq!(asked(12_000, 500), "DAL530 SPEED 340 MAXIMUM");
    assert_eq!(asked(10_000, 300), "DAL530 SPEED 300");
    assert_eq!(asked(9_999, 300), "DAL530 SPEED 250 MAXIMUM");
    assert_eq!(asked(9_999, 250), "DAL530 SPEED 250");
    assert_eq!(asked(9_999, 251), "DAL530 SPEED 250 MAXIMUM");
    assert_eq!(speed_ceiling_dkt(9_999), 2_500);
    assert_eq!(speed_ceiling_dkt(10_000), 3_400);
    // The limit follows the altitude: 300 kt ordered at 10,200 ft slows once the aircraft is below 10,000.
    let mut p = Pilot::new(start(10_200, 3_000, 2_650, 0), SECTOR);
    p.clear(Clearance::Speed(300), 0).unwrap();
    p.clear(Clearance::Altitude(9_500), 0).unwrap();
    let mut last = 3_000;
    let mut slowed = false;
    for _ in 0..140 {
        let f = p.step().0;
        if f.altitude_ft >= 10_000 {
            assert_eq!(f.ground_speed_dkt, 3_000);
        } else if f.ground_speed_dkt < last {
            slowed = true;
        }
        last = f.ground_speed_dkt;
    }
    assert!(slowed);
    assert_eq!(last, 2_500);
}

// REQ: OA-DEMO-008
#[test]
fn clearances_that_cannot_be_taken_are_refused_by_name() {
    let mut p = level(12_000);
    assert_eq!(
        p.clear(Clearance::Altitude(8_999), 0),
        Err(Refusal::AltitudeOutsideSector)
    );
    assert_eq!(
        p.clear(Clearance::Altitude(45_001), 0),
        Err(Refusal::AltitudeOutsideSector)
    );
    assert_eq!(p.clear(Clearance::Altitude(9_000), 0), Ok(()));
    let mut p = level(12_000);
    assert_eq!(p.clear(Clearance::Altitude(45_000), 0), Ok(()));
    assert_eq!(
        p.clear(Clearance::Heading(360), 0),
        Err(Refusal::HeadingOutOfRange)
    );
    assert_eq!(p.clear(Clearance::Heading(359), 0), Ok(()));
    assert_eq!(
        p.clear(Clearance::Speed(0), 0),
        Err(Refusal::SpeedOutOfRange)
    );
    assert_eq!(p.clear(Clearance::Speed(1), 0), Ok(()));
    // Four wait; the fifth is refused and nothing of it is kept.
    assert_eq!(p.clear(Clearance::Resume, 0), Ok(()));
    assert_eq!(p.clear(Clearance::Resume, 0), Err(Refusal::Busy));
    assert_eq!(said(&p.step().1), Vec::<String>::new());
    let all = run_readbacks(&mut p, 5);
    assert_eq!(all.len(), 4);
    // Once they have been acted on there is room again.
    assert_eq!(p.clear(Clearance::Resume, 10_000), Ok(()));
    assert_eq!(
        Refusal::AltitudeOutsideSector.text(),
        "ALTITUDE OUTSIDE THE SECTOR"
    );
    assert_eq!(Refusal::HeadingOutOfRange.text(), "HEADING OUT OF RANGE");
    assert_eq!(Refusal::SpeedOutOfRange.text(), "SPEED OUT OF RANGE");
    assert_eq!(Refusal::Busy.text(), "PILOT BUSY");
}

// REQ: OA-DEMO-008
#[test]
fn clearances_are_acted_on_in_the_order_given_and_a_step_can_hold_several_readbacks() {
    let mut p = level(12_000);
    p.clear(Clearance::Heading(270), 0).unwrap();
    p.clear(Clearance::Speed(250), 0).unwrap();
    p.clear(Clearance::Altitude(12_050), 0).unwrap();
    let (_, r) = {
        run(&mut p, 4);
        p.step()
    };
    assert_eq!(
        said(&r),
        [
            "DAL530 HEADING 270",
            "DAL530 SPEED 250",
            "DAL530 LEVEL 12050"
        ]
    );
    assert_eq!(r.len(), 3);
    assert_eq!(p.fix().altitude_ft, 12_050);
}

// REQ: OA-DEMO-008
#[test]
fn a_recorded_vertical_rate_continues_for_the_delay_and_then_the_aircraft_levels() {
    let mut p = Pilot::new(start(12_000, 2_600, 2_650, -1_000), SECTOR);
    let rows: Vec<(i32, i32)> = (0..7)
        .map(|_| {
            let f = p.step().0;
            (f.altitude_ft, f.vertical_rate_fpm)
        })
        .collect();
    // 1,000 ft/min is 16.67 ft a second, rounded; the fifth second still moves, the sixth does not.
    assert_eq!(
        rows,
        [
            (11_983, -1_000),
            (11_967, -1_000),
            (11_950, -1_000),
            (11_933, -1_000),
            (11_917, -1_000),
            (11_917, 0),
            (11_917, 0)
        ]
    );
    // An aircraft that was level stays level.
    let mut p = level(12_000);
    assert_eq!(run(&mut p, 10).altitude_ft, 12_000);
    // The coast stops at the sector floor and does not go below it.
    let mut p = Pilot::new(start(9_005, 2_600, 2_650, -3_000), SECTOR);
    let f = p.step().0;
    assert_eq!((f.altitude_ft, f.vertical_rate_fpm), (9_000, 0));
    assert_eq!(run(&mut p, 10).altitude_ft, 9_000);
    // And at the ceiling.
    let mut p = Pilot::new(start(44_995, 2_600, 2_650, 3_000), SECTOR);
    let f = p.step().0;
    assert_eq!((f.altitude_ft, f.vertical_rate_fpm), (45_000, 0));
    // A clearance that lands at the end of the coast takes over from it.
    let mut p = Pilot::new(start(12_000, 2_600, 2_650, -1_000), SECTOR);
    p.clear(Clearance::Altitude(11_000), 0).unwrap();
    let f = run(&mut p, 5);
    assert_eq!((f.altitude_ft, f.vertical_rate_fpm), (11_917, -1_000));
}

// REQ: OA-DEMO-008
#[test]
fn the_aircraft_moves_along_its_track_at_its_speed() {
    let mut p = Pilot::new(start(12_000, 2_600, 900, 0), SECTOR);
    let f = p.step().0;
    assert_eq!(f.lat_e7, 394_000_000);
    assert_eq!(f.lon_e7, -1_048_984_472);
    let mut p = level(12_000);
    let f = p.step().0;
    assert_eq!((f.lat_e7, f.lon_e7), (393_998_950, -1_049_015_469));
    // 260 kt for a minute is 4.333 NM, the same whatever the heading.
    let mut p = Pilot::new(start(12_000, 2_600, 0, 0), SECTOR);
    let f = run(&mut p, 60);
    assert_eq!(f.lon_e7, -1_049_000_000);
    let moved_m = f64::from(f.lat_e7 - 394_000_000) * 1e-7 * 111_000.0;
    assert!((moved_m - 8_025.0).abs() < 100.0, "{moved_m}");
    assert_eq!(f.at_ms, 60_000);
}

// REQ: OA-DEMO-008
#[test]
fn readbacks_are_written_as_the_pilot_would_say_them() {
    let w = |r: Readback| say(&r);
    assert_eq!(w(Readback::Heading(90)), "DAL530 HEADING 090");
    assert_eq!(w(Readback::Heading(5)), "DAL530 HEADING 005");
    assert_eq!(w(Readback::Heading(0)), "DAL530 HEADING 360");
    assert_eq!(w(Readback::Heading(359)), "DAL530 HEADING 359");
    assert_eq!(
        w(Readback::Speed {
            kt: 250,
            limit: SpeedLimit::AsAsked
        }),
        "DAL530 SPEED 250"
    );
    assert_eq!(w(Readback::Climbing(13_000)), "DAL530 CLIMBING 13000");
    assert_eq!(w(Readback::Descending(11_000)), "DAL530 DESCENDING 11000");
    assert_eq!(w(Readback::Level(11_000)), "DAL530 LEVEL 11000");
    assert_eq!(w(Readback::PresentHeading), "DAL530 PRESENT HEADING");
}

// REQ: OA-DEMO-008
#[test]
fn the_same_clearances_give_the_same_flight_every_time() {
    let log = [
        (0_i64, Clearance::Heading(310)),
        (2_000, Clearance::Altitude(10_500)),
        (9_000, Clearance::Speed(230)),
        (30_000, Clearance::Heading(90)),
        (31_000, Clearance::Resume),
    ];
    let fly = || {
        let mut p = Pilot::new(start(13_000, 2_700, 1_000, -500), SECTOR);
        let mut out = Vec::new();
        for k in 1..=240_i64 {
            for &(at, c) in &log {
                if at == (k - 1) * 1_000 {
                    p.clear(c, at).unwrap();
                }
            }
            let (f, r) = p.step();
            out.push((f, said(&r)));
        }
        out
    };
    let a = fly();
    assert_eq!(a, fly());
    // It flew: it turned, descended, slowed and said things.
    let last = a.last().unwrap().0;
    assert_eq!(last.altitude_ft, 10_500);
    assert_eq!(last.ground_speed_dkt, 2_300);
    assert!(a.iter().filter(|(_, r)| !r.is_empty()).count() >= 5);
}

// REQ: OA-DEMO-008
#[test]
fn every_number_of_the_model_has_a_source_and_matches_the_constants() {
    for (n, p) in PARAMETERS.iter().enumerate() {
        assert!(!p.name.is_empty() && !p.unit.is_empty() && !p.source.is_empty());
        assert!(
            p.source == "demo assumption"
                || p.source.starts_with("demo assumption (")
                || p.source.contains("14 CFR")
                || p.source.contains("AIM")
                || p.source.contains("CGPM"),
            "{}",
            p.source
        );
        assert!(PARAMETERS[n + 1..].iter().all(|q| q.name != p.name));
    }
    let value = |name: &str| PARAMETERS.iter().find(|p| p.name == name).unwrap().value;
    assert_eq!(value("response delay"), RESPONSE_DELAY_MS as f64 / 1_000.0);
    assert_eq!(value("turn rate limit"), TURN_RATE_CAP_DEG_S);
    assert_eq!(value("climb rate below FL240"), f64::from(CLIMB_FPM));
    assert_eq!(value("climb rate from FL240"), f64::from(CLIMB_HIGH_FPM));
    assert_eq!(value("descent rate"), f64::from(DESCENT_FPM));
    assert_eq!(
        value("descent rate in the last 1,000 ft"),
        f64::from(DESCENT_LAST_FPM)
    );
    assert_eq!(value("slow descent from"), f64::from(DESCENT_LAST_FT));
    assert_eq!(value("level-off capture"), f64::from(CAPTURE_FT));
    assert_eq!(value("acceleration") * 10.0, f64::from(ACCEL_DKT_S));
    assert_eq!(value("lowest speed") * 10.0, f64::from(SPEED_MIN_DKT));
    assert_eq!(value("highest speed") * 10.0, f64::from(SPEED_MAX_DKT));
    assert_eq!(
        value("highest speed below 10,000 ft") * 10.0,
        f64::from(SPEED_MAX_LOW_DKT)
    );
    assert_eq!(
        value("altitude of that limit"),
        f64::from(SPEED_LIMIT_ALT_FT)
    );
    assert_eq!(
        value("altitude of the slower climb"),
        f64::from(CLIMB_SLOW_FROM_FT)
    );
    assert_eq!(value("standard gravity"), STANDARD_GRAVITY_MS2);
    // The bank constant is the tangent of the stated angle.
    assert!((BANK_TAN - 0.466_307_658_154_998_6).abs() < 1e-15);
    assert_eq!(value("bank angle of a turn"), 25.0);
}

// REQ: OA-DEMO-008
#[test]
fn a_readback_line_is_cut_at_its_buffer_and_never_overruns_it() {
    let long = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789ABCDEFGHIJKL";
    assert_eq!(long.len(), MAX_READBACK_BYTES);
    assert_eq!(Readback::Level(1).text(long).as_str(), long);
    let cut = Readback::Level(1).text(long);
    assert_eq!(cut.as_str().len(), MAX_READBACK_BYTES);
    assert_eq!(Readback::Level(11_000).text("").as_str(), " LEVEL 11000");
    // The longest line of the model fits.
    let w = Readback::Speed {
        kt: 340,
        limit: SpeedLimit::Maximum,
    }
    .text("ABCDEFGH");
    assert_eq!(w.as_str(), "ABCDEFGH SPEED 340 MAXIMUM");
}

// REQ: OA-DEMO-008
#[test]
fn a_level_with_nothing_left_takes_the_slow_rate_and_the_boundaries_are_exact() {
    // Nothing left to climb is a descent branch: the 1,000 ft/min of the last 1,000 ft, at any altitude.
    assert_eq!(vertical_rate_fpm(20_000, 0), 1_000);
    assert_eq!(vertical_rate_fpm(5_000, 0), 1_000);
    assert_eq!(vertical_rate_fpm(30_000, 0), 1_000);
    assert_eq!(vertical_rate_fpm(20_000, 1), 2_000);
    assert_eq!(vertical_rate_fpm(20_000, -1), 1_000);
    // The slow-down point of a descent: 1,000 ft above is slow, 1,001 ft above is not.
    assert_eq!(vertical_rate_fpm(20_000, -1_000), 1_000);
    assert_eq!(vertical_rate_fpm(20_000, -1_001), 1_500);
    // The speed ceiling changes at 10,000 ft.
    assert_eq!(speed_ceiling_dkt(9_999), 2_500);
    assert_eq!(speed_ceiling_dkt(10_000), 3_400);
}

// REQ: OA-DEMO-008
#[test]
fn the_altitude_readback_is_silent_inside_the_capture_and_names_the_way_outside_it() {
    let said_at = |from: i32, to: i32| {
        let mut p = level(from);
        p.clear(Clearance::Altitude(to), 0).unwrap();
        run_readbacks(&mut p, 5)
    };
    assert_eq!(said_at(12_000, 12_100), ["DAL530 LEVEL 12100"]);
    assert_eq!(said_at(12_000, 11_900), ["DAL530 LEVEL 11900"]);
    assert_eq!(said_at(12_000, 12_101), ["DAL530 CLIMBING 12101"]);
    assert_eq!(said_at(12_000, 11_899), ["DAL530 DESCENDING 11899"]);
    assert_eq!(said_at(12_000, 12_000), ["DAL530 LEVEL 12000"]);
    assert_eq!(said_at(12_000, 45_000), ["DAL530 CLIMBING 45000"]);
    assert_eq!(said_at(45_000, 12_000), ["DAL530 DESCENDING 12000"]);
}

// REQ: OA-DEMO-008
#[test]
fn a_turn_across_north_goes_the_short_way_in_both_directions_and_ends_on_the_heading() {
    // At the cap a turn is 3 degrees a second; the clearance is acted on at step 5.
    let turn = |from: u16, to: u16, steps: usize| {
        let mut p = Pilot::new(start(12_000, 1_000, from, 0), SECTOR);
        p.clear(Clearance::Heading(to), 0).unwrap();
        (0..steps)
            .map(|_| p.step().0.track_ddeg)
            .collect::<Vec<u16>>()
    };
    // 357 to 10: right, through exactly 360 (357 + 3) and on.
    assert_eq!(
        turn(3_570, 10, 9),
        [3_570, 3_570, 3_570, 3_570, 3_600 % 3_600, 30, 60, 90, 100]
    );
    // 358 to 20: right, over 360 at the first turned step.
    assert_eq!(turn(3_580, 20, 6), [3_580, 3_580, 3_580, 3_580, 10, 40]);
    // 3 to 350: left, through exactly 0 (3 - 3) and on.
    assert_eq!(
        turn(30, 350, 9),
        [30, 30, 30, 30, 0, 3_570, 3_540, 3_510, 3_500]
    );
    // 2 to 350: left, under 0 at the first turned step.
    assert_eq!(turn(20, 350, 6), [20, 20, 20, 20, 3_590, 3_560]);
    // Exactly behind, from either side, is a turn to the right.
    assert_eq!(turn(900, 270, 6), [900, 900, 900, 900, 930, 960]);
    assert_eq!(
        turn(2_700, 90, 6),
        [2_700, 2_700, 2_700, 2_700, 2_730, 2_760]
    );
    // One degree over and under behind goes the short way.
    assert_eq!(turn(900, 272, 6), [900, 900, 900, 900, 870, 840]);
    assert_eq!(turn(900, 268, 6), [900, 900, 900, 900, 930, 960]);
}

// REQ: OA-DEMO-008
#[test]
fn a_step_can_hold_four_clearances_and_a_level_off_which_is_five_readbacks() {
    let mut p = level(12_150);
    p.clear(Clearance::Altitude(12_000), 0).unwrap();
    // Step 5 takes the altitude; the level-off follows at step 8 (150 ft down at 1,000 ft/min).
    let r = run_readbacks(&mut p, 5);
    assert_eq!(r, ["DAL530 DESCENDING 12000"]);
    for c in [
        Clearance::Heading(270),
        Clearance::Speed(250),
        Clearance::Resume,
        Clearance::Heading(180),
    ] {
        // Due at 8 s, the step of the level-off.
        p.clear(c, 3_000).unwrap();
    }
    assert_eq!(p.clear(Clearance::Resume, 3_000), Err(Refusal::Busy));
    for _ in 6..8 {
        assert!(p.step().1.is_empty());
    }
    let (fix, r) = p.step();
    assert_eq!(r.len(), 5);
    assert_eq!(
        said(&r),
        [
            "DAL530 HEADING 270",
            "DAL530 SPEED 250",
            "DAL530 PRESENT HEADING",
            "DAL530 HEADING 180",
            "DAL530 LEVEL 12000"
        ]
    );
    assert_eq!(fix.altitude_ft, 12_000);
}

// REQ: OA-DEMO-008
#[test]
fn the_coast_ends_when_it_would_pass_the_floor_or_ceiling_and_not_when_it_reaches_them() {
    // 9,010 ft at 600 ft/min is 10 ft a second: the first step is exactly the floor and still coasting.
    let mut p = Pilot::new(start(9_010, 2_600, 2_650, -600), SECTOR);
    let f = p.step().0;
    assert_eq!((f.altitude_ft, f.vertical_rate_fpm), (9_000, -600));
    let f = p.step().0;
    assert_eq!((f.altitude_ft, f.vertical_rate_fpm), (9_000, 0));
    // And exactly the ceiling.
    let mut p = Pilot::new(start(44_990, 2_600, 2_650, 600), SECTOR);
    let f = p.step().0;
    assert_eq!((f.altitude_ft, f.vertical_rate_fpm), (45_000, 600));
    let f = p.step().0;
    assert_eq!((f.altitude_ft, f.vertical_rate_fpm), (45_000, 0));
    // One unit short of each does not stop it.
    let mut p = Pilot::new(start(9_011, 2_600, 2_650, -600), SECTOR);
    let f = p.step().0;
    assert_eq!((f.altitude_ft, f.vertical_rate_fpm), (9_001, -600));
}

// REQ: OA-DEMO-008
#[test]
fn a_speed_the_readback_clamped_stays_the_clamped_value_across_ten_thousand_feet() {
    // 300 kt asked at 9,500 ft is read back as 250 MAXIMUM; the aircraft then climbs through 10,000 ft
    // and must not accelerate to the 300 kt that was asked.
    let mut p = Pilot::new(start(9_500, 2_400, 2_650, 0), SECTOR);
    p.clear(Clearance::Speed(300), 0).unwrap();
    p.clear(Clearance::Altitude(12_000), 0).unwrap();
    let mut said_all = Vec::new();
    let mut fastest = 0;
    let mut above = false;
    for _ in 0..400 {
        let (f, r) = p.step();
        said_all.extend(said(&r));
        fastest = fastest.max(f.ground_speed_dkt);
        above |= f.altitude_ft > 10_000;
    }
    assert!(above);
    assert_eq!(said_all[0], "DAL530 SPEED 250 MAXIMUM");
    assert_eq!(fastest, 2_500);
    assert_eq!(p.fix().ground_speed_dkt, 2_500);
    assert_eq!(p.fix().altitude_ft, 12_000);
    // An asked speed that the altitude allows is flown to, also after the altitude changes.
    let mut p = Pilot::new(start(10_000, 2_400, 2_650, 0), SECTOR);
    p.clear(Clearance::Speed(300), 0).unwrap();
    assert_eq!(run(&mut p, 80).ground_speed_dkt, 3_000);
    // A speed below the lowest is flown at the lowest and stays there.
    let mut p = level(12_000);
    p.clear(Clearance::Speed(100), 0).unwrap();
    assert_eq!(run(&mut p, 120).ground_speed_dkt, 1_600);
}

// REQ: OA-DEMO-008
#[test]
fn an_aircraft_below_the_floor_or_above_the_ceiling_coasts_from_its_own_altitude() {
    // 8,990 ft is below the 9,000 ft floor: descending, it stops where it is and does not jump up.
    let mut p = Pilot::new(start(8_990, 2_600, 2_650, -600), SECTOR);
    let f = p.step().0;
    assert_eq!((f.altitude_ft, f.vertical_rate_fpm), (8_990, 0));
    assert_eq!(run(&mut p, 10).altitude_ft, 8_990);
    // Climbing from there it coasts into the sector.
    let mut p = Pilot::new(start(8_990, 2_600, 2_650, 600), SECTOR);
    let f = p.step().0;
    assert_eq!((f.altitude_ft, f.vertical_rate_fpm), (9_000, 600));
    // Above the 45,000 ft ceiling, climbing, it stops where it is; descending it coasts back.
    let mut p = Pilot::new(start(45_010, 2_600, 2_650, 600), SECTOR);
    let f = p.step().0;
    assert_eq!((f.altitude_ft, f.vertical_rate_fpm), (45_010, 0));
    let mut p = Pilot::new(start(45_010, 2_600, 2_650, -600), SECTOR);
    let f = p.step().0;
    assert_eq!((f.altitude_ft, f.vertical_rate_fpm), (45_000, -600));
    // A clearance does not move such an aircraft before it takes effect.
    let mut p = Pilot::new(start(8_990, 2_600, 2_650, -600), SECTOR);
    p.clear(Clearance::Altitude(9_500), 0).unwrap();
    assert_eq!(run(&mut p, 4).altitude_ft, 8_990);
}

// REQ: OA-DEMO-008
#[test]
fn a_position_the_geodesic_refuses_is_reported_unable_once_and_the_aircraft_flies_on() {
    // 95 degrees north is not a position: the pilot says so, once, puts the aircraft inside the range
    // and keeps the heading.
    let bad = Start {
        lat_e7: 950_000_000,
        ..start(12_000, 2_600, 2_650, 0)
    };
    let mut p = Pilot::new(bad, SECTOR);
    let (f1, r1) = p.step();
    assert_eq!(said(&r1), ["DAL530 UNABLE"]);
    assert!(f1.lat_e7 <= 900_000_000);
    assert_eq!(f1.track_ddeg, 2_650);
    let (f2, r2) = p.step();
    assert!(r2.is_empty());
    assert_ne!((f1.lat_e7, f1.lon_e7), (f2.lat_e7, f2.lon_e7));
    assert_eq!(f2.track_ddeg, 2_650);
    // A longitude that is in range is left where it is, at the very edge as well: flying south from
    // the pole it is the meridian the aircraft leaves along (and -180 is written 180).
    for lon_e7 in [-1_049_000_000, 1_800_000_000, -1_800_000_000, 0] {
        let bad = Start {
            lat_e7: 950_000_000,
            lon_e7,
            track_ddeg: 1_800,
            ..start(12_000, 2_600, 2_650, 0)
        };
        let (f, r) = Pilot::new(bad, SECTOR).step();
        assert_eq!(said(&r), ["DAL530 UNABLE"], "{lon_e7}");
        assert_eq!(f.lat_e7, 899_988_025, "{lon_e7}");
        assert_eq!(
            f.lon_e7,
            if lon_e7 == -1_800_000_000 {
                1_800_000_000
            } else {
                lon_e7
            }
        );
    }
    // South of the range, the same way.
    let bad = Start {
        lat_e7: -950_000_000,
        ..start(12_000, 2_600, 2_650, 0)
    };
    let (f, r) = Pilot::new(bad, SECTOR).step();
    assert_eq!(said(&r), ["DAL530 UNABLE"]);
    assert!(
        (-900_000_000..-899_000_000).contains(&f.lat_e7),
        "{}",
        f.lat_e7
    );
    let bad = Start {
        lat_e7: 950_000_000,
        ..start(12_000, 2_600, 2_650, 0)
    };
    let (f, _) = Pilot::new(bad, SECTOR).step();
    assert!(
        (899_000_000..=900_000_000).contains(&f.lat_e7),
        "{}",
        f.lat_e7
    );
    // Longitude past the range is the same meridian turned once round: 190 degrees east is 170 west
    // and 190 west is 170 east, and one unit past the edge is one unit past the other.
    for (lon_e7, want) in [
        (1_900_000_000, -1_700_000_000),
        (-1_900_000_000, 1_700_000_000),
        (1_800_000_001, -1_799_999_999),
        (-1_800_000_001, 1_799_999_999),
    ] {
        let bad = Start {
            lon_e7,
            ..start(12_000, 2_600, 2_650, 0)
        };
        let mut p = Pilot::new(bad, SECTOR);
        let (f, r) = p.step();
        assert_eq!(said(&r), ["DAL530 UNABLE"], "{lon_e7}");
        // A step of 134 m at 260 kt is about 15,000 units of longitude at 39.4 degrees north.
        let apart = (i64::from(f.lon_e7) - i64::from(want)).rem_euclid(3_600_000_000);
        assert!(
            apart.min(3_600_000_000 - apart) < 20_000,
            "{lon_e7} {}",
            f.lon_e7
        );
    }
    // A valid position is never unable, and a position on the very edge of the range is valid.
    for (lat_e7, lon_e7) in [
        (900_000_000, 0),
        (-900_000_000, 0),
        (0, 1_800_000_000),
        (0, -1_800_000_000),
    ] {
        let edge = Start {
            lat_e7,
            lon_e7,
            ..start(12_000, 2_600, 2_650, 0)
        };
        let mut p = Pilot::new(edge, SECTOR);
        assert!(p.step().1.is_empty(), "{lat_e7} {lon_e7}");
    }
    let mut p = level(12_000);
    for _ in 0..5 {
        assert!(p.step().1.is_empty());
    }
}

// REQ: OA-DEMO-008
#[test]
fn a_time_at_the_end_of_the_clock_does_not_overflow() {
    // The coast end is the start plus the delay: exactly the largest time is taken, and one past it too.
    for at_ms in [
        i64::MAX - RESPONSE_DELAY_MS,
        i64::MAX - RESPONSE_DELAY_MS + 1,
        i64::MAX - 1_000,
        i64::MAX,
    ] {
        let s = Start {
            at_ms,
            ..start(12_000, 2_600, 2_650, -600)
        };
        let mut p = Pilot::new(s, SECTOR);
        let f = p.step().0;
        assert_eq!(f.at_ms, at_ms.saturating_add(1_000), "{at_ms}");
        assert_eq!(f.altitude_ft, 11_990, "{at_ms}");
    }
}

// REQ: OA-DEMO-008
#[test]
fn a_first_step_can_hold_three_clearances_a_level_off_and_an_unable_which_is_five_readbacks() {
    assert_eq!(MAX_READBACKS, MAX_PENDING + 1);
    assert_eq!(MAX_READBACKS, 5);
    let bad = Start {
        lat_e7: 950_000_000,
        ..start(12_050, 2_600, 2_650, 0)
    };
    let mut p = Pilot::new(bad, SECTOR);
    // All four are due at the first step. The altitude is inside the capture, so it says nothing of
    // its own and the aircraft is placed on it.
    for c in [
        Clearance::Altitude(12_000),
        Clearance::Heading(270),
        Clearance::Speed(250),
        Clearance::Resume,
    ] {
        p.clear(c, -4_000).unwrap();
    }
    let (fix, r) = p.step();
    assert_eq!(r.len(), 5);
    assert_eq!(
        said(&r),
        [
            "DAL530 HEADING 270",
            "DAL530 SPEED 250",
            "DAL530 PRESENT HEADING",
            "DAL530 LEVEL 12000",
            "DAL530 UNABLE"
        ]
    );
    assert_eq!(fix.altitude_ft, 12_000);
}
