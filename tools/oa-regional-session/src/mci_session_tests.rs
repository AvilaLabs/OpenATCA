//! The Mode C intruder alert in the session (OA-DSP-134): the config's every refusal, the alert
//! for a pair inside, entering and clear, each reason a target is not judged, the tracker's flags,
//! the capacity, the totals and the pair count.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use crate::mci_session::{
    parse_config, report, MciConfig, MciSession, MAX_ALERTS, MAX_CONFIG_BYTES,
};
use crate::surveillance::ObservedTrack;
use oa_terminal_aids::mci::{Reason, State};
use oa_track_core::{NONE_I32, O_COAST, O_MOVE_UNCONFIRMED, O_RADAR_DISAGREES, O_UNCERTAIN};

/// Made-up limits for the tests: 60 s look-ahead, base 1,000 ft, 5,000 m and 1,000 ft.
const GOOD: &str = "# limits\nlook_ahead_s 60\nbase_ft 1000\nhorizontal_m 5000\nvertical_ft 1000\n";

fn config() -> MciConfig {
    parse_config(GOOD.as_bytes()).unwrap()
}

fn refusal(text: &str) -> String {
    parse_config(text.as_bytes()).unwrap_err()
}

fn track(address: u32, lat_e7: i32, lon_e7: i32, altitude_ft: i32) -> ObservedTrack {
    ObservedTrack {
        state_ns: 0,
        newest_source_ns: 0,
        address,
        lat_e7,
        lon_e7,
        altitude_ft,
        vertical_rate_fpm: 0,
        east_mmps: 0,
        north_mmps: 0,
        r95_mm: 50_000,
    }
}

/// A track at 41.3 N 86.0 W, 5,000 ft, still and level; `north_e7` moves it north.
fn at(address: u32, north_e7: i32, altitude_ft: i32) -> ObservedTrack {
    track(address, 413_000_000 + north_e7, -860_000_000, altitude_ft)
}

fn run(
    s: &mut MciSession,
    tracks: &[ObservedTrack],
    flags: &[u16],
    planned: &[u32],
) -> crate::mci_session::MciFrame {
    let mut claims: Vec<u64> = planned.iter().map(|a| u64::from(*a) << 8).collect();
    claims.sort_unstable();
    s.evaluate_rows(true, tracks, flags, &claims);
    s.frame().clone()
}

/// [`run`] with the frame's ground column.
fn run_grounded(
    s: &mut MciSession,
    tracks: &[ObservedTrack],
    ground: &[u8],
    planned: &[u32],
) -> crate::mci_session::MciFrame {
    let mut claims: Vec<u64> = planned.iter().map(|a| u64::from(*a) << 8).collect();
    claims.sort_unstable();
    let flags = vec![0u16; tracks.len()];
    s.evaluate_rows_with_ground(true, (tracks, &flags, ground), &claims);
    s.frame().clone()
}

// REQ: OA-DSP-134
#[test]
fn the_config_is_read_exactly_and_its_digest_is_the_files() {
    let c = config();
    assert_eq!(c.sha256(), oa_sha256::sha256(GOOD.as_bytes()));
    assert_eq!(
        (
            c.look_ahead_s(),
            c.base_ft(),
            c.horizontal_m(),
            c.vertical_ft()
        ),
        (60, 1000, 5000, 1000)
    );
    let other = GOOD.replace("base_ft 1000", "base_ft 1001");
    assert_ne!(parse_config(other.as_bytes()).unwrap().sha256(), c.sha256());
    assert_eq!(c, config());
    assert_eq!(
        MciSession::settings_text(&c),
        format!(
            "mci_config_sha256\t{}\nmci_look_ahead_s\t60\nmci_base_ft\t1000 (pressure altitude)\nmci_horizontal_m\t5000\nmci_vertical_ft\t1000\n",
            oa_sha256::to_hex(&c.sha256())
        )
    );
}

// REQ: OA-DSP-134
#[test]
fn every_kind_of_bad_line_is_refused_with_its_number() {
    let all = "look_ahead_s 60\nbase_ft 0\nhorizontal_m 5000\nvertical_ft 1000\n";
    assert!(parse_config(all.as_bytes()).is_ok());
    let cases: [(String, &str); 12] = [
        (all.replace("look_ahead_s 60\n", ""), "no look_ahead_s"),
        (all.replace("base_ft 0\n", ""), "no base_ft"),
        (all.replace("horizontal_m 5000\n", ""), "no horizontal_m"),
        (all.replace("vertical_ft 1000\n", ""), "no vertical_ft"),
        (
            format!("{all}base_ft 0\n"),
            "line 5: base_ft is repeated; give each key once",
        ),
        (
            all.replace("look_ahead_s 60", "look_ahead_s 601"),
            "line 1: look_ahead_s 601 is outside 0 to 600",
        ),
        (
            all.replace("base_ft 0", "base_ft 60001"),
            "line 2: base_ft 60001 is outside",
        ),
        (
            all.replace("horizontal_m 5000", "horizontal_m 0"),
            "line 3: horizontal_m 0 is outside 1 to 100000",
        ),
        (
            all.replace("vertical_ft 1000", "vertical_ft 20001"),
            "line 4: vertical_ft 20001 is outside",
        ),
        (
            all.replace("vertical_ft 1000", "vertical_ft 1.5"),
            "is not a whole number",
        ),
        (
            all.replace("vertical_ft 1000", "vertical_ft 1 2"),
            "takes one whole number",
        ),
        (format!("{all}wat\n"), "line 5: not look_ahead_s N"),
    ];
    for (text, want) in cases {
        let got = refusal(&text);
        assert!(got.contains(want), "{want}: {got}");
    }
}

// REQ: OA-DSP-134
#[test]
fn the_file_is_bounded_and_must_be_text() {
    assert!(refusal(&"#".repeat(MAX_CONFIG_BYTES + 1)).contains("over the"));
    assert!(parse_config(&[0xff, 0xfe])
        .unwrap_err()
        .contains("not text"));
}

// REQ: OA-DSP-134
#[test]
fn a_controlled_and_an_untracked_target_are_judged_as_a_pair() {
    let mut s = MciSession::new(&config(), 0);
    // 0.01 degree is about 1,110 m: inside 5,000 m, and 4,000 ft above 5,000 ft is outside 1,000 ft.
    let tracks = [
        at(1, 0, 5_000),
        at(2, 100_000, 5_500),
        at(3, 100_000, 9_000),
    ];
    let f = run(&mut s, &tracks, &[0, 0, 0], &[1]);
    assert_eq!((f.controlled.judged(), f.pairs), (1, 2));
    assert_eq!(f.alerts.len(), 1);
    let a = f.alerts[0];
    assert_eq!((a.controlled, a.untracked, a.state), (1, 2, State::Inside));
    assert_eq!((f.untracked.inside, f.untracked.clear), (1, 1));
}

// REQ: OA-DSP-134
#[test]
fn a_pair_that_will_lose_separation_is_entering_with_its_time() {
    let mut s = MciSession::new(&config(), 0);
    // The target is 0.1 degree (11.1 km) north and flies south at 150 m/s: it reaches the 5 km
    // limit after (11,100 - 5,000) / 150 = 40.7 s.
    let mut mover = at(2, 1_000_000, 5_000);
    mover.north_mmps = -150_000;
    mover.east_mmps = 0;
    let f = run(&mut s, &[at(1, 0, 5_000), mover], &[0, 0], &[1]);
    assert_eq!(f.alerts.len(), 1);
    match f.alerts[0].state {
        State::Entering { in_s } => assert!((in_s - 40.7).abs() < 1.0, "{in_s}"),
        State::Inside => panic!("not inside yet"),
    }
    assert_eq!(f.untracked.entering, 1);
}

// REQ: OA-DSP-134
#[test]
fn a_target_at_or_below_the_base_altitude_is_not_judged_and_a_controlled_one_is_not_held_to_it() {
    let mut s = MciSession::new(&config(), 0);
    let tracks = [at(1, 0, 500), at(2, 10_000, 1_000), at(3, 10_000, 1_001)];
    let f = run(&mut s, &tracks, &[0, 0, 0], &[1]);
    // Track 1 is controlled below the base and still judged; 2 is at the base (not judged); 3 is
    // a foot above it and 501 ft above track 1, inside the 1,000 ft limit.
    assert_eq!(f.untracked.count(Reason::BelowBase), 1);
    assert_eq!((f.controlled.judged(), f.untracked.inside), (1, 1));
}

// REQ: OA-DSP-134
#[test]
fn every_target_not_judged_is_counted_by_its_reason() {
    let mut s = MciSession::new(&config(), 0);
    let mut no_alt = at(4, 20_000, 5_000);
    no_alt.altitude_ft = NONE_I32;
    let mut far = at(5, 20_000, 5_000);
    far.lat_e7 = 900_000_000;
    far.lon_e7 = 1_800_000_000;
    let mut fast = at(6, 20_000, 5_000);
    fast.east_mmps = 600_000_000;
    let tracks = [
        at(1, 0, 5_000),
        at(2, 20_000, 70_000),
        no_alt,
        far,
        fast,
        at(3, 20_000, 0),
    ];
    let f = run(&mut s, &tracks, &[0; 6], &[1]);
    assert_eq!(f.untracked.count(Reason::AltitudeOutOfRange), 1);
    assert_eq!(f.untracked.count(Reason::NoAltitude), 1);
    assert_eq!(f.untracked.count(Reason::SpeedOutOfRange), 1);
    assert_eq!(f.untracked.count(Reason::BelowBase), 1);
    // The track at the pole is far from the controlled one: judged, clear, and no pair made.
    assert_eq!(f.untracked.clear, 1);
    assert_eq!(f.pairs, 0);
}

// REQ: OA-DSP-134
#[test]
fn an_unknown_altitude_rate_or_velocity_is_judged_as_the_conflict_alert_judges_it_and_counted() {
    let mut s = MciSession::new(&config(), 0);
    let mut unknown_rate = at(2, 10_000, 9_000);
    unknown_rate.vertical_rate_fpm = NONE_I32;
    let mut still = at(3, 10_000, 5_000);
    still.east_mmps = NONE_I32;
    let f = run(
        &mut s,
        &[at(1, 0, 5_000), unknown_rate, still],
        &[0; 3],
        &[1],
    );
    // The pair with an unknown rate is horizontal only, so it alerts though 4,000 ft apart.
    assert_eq!(
        (f.pairs, f.pairs_horizontal_only, f.velocity_unknown),
        (2, 1, 1)
    );
    assert_eq!(f.alerts.len(), 2);
}

// An aircraft whose own report puts it on the ground is neither a controlled track in the air nor
// an intruder: it is counted by its own reason on its side, makes no pair and no alert, and leaves
// nothing near it unjudged; a track whose ground state is not known is judged.
// REQ: OA-CA-079
#[test]
fn a_track_reporting_on_the_ground_is_not_judged_on_either_side_and_an_unknown_one_is() {
    let mut s = MciSession::new(&config(), 0);
    let f = run(
        &mut s,
        &[at(1, 0, 5_000), at(2, 10_000, 5_000)],
        &[0; 2],
        &[1],
    );
    assert_eq!((f.pairs, f.alerts.len()), (1, 1));
    // The intruder on the ground.
    let f = run_grounded(
        &mut s,
        &[at(1, 0, 5_000), at(2, 10_000, 5_000)],
        &[oa_ca::GROUND_UNKNOWN, oa_ca::ON_GROUND],
        &[1],
    );
    assert_eq!(f.untracked.count(Reason::OnGround), 1);
    assert_eq!((f.pairs, f.alerts.len()), (0, 0));
    // The controlled aircraft on the ground: no pair, and the intruder near it is not read as
    // skipped (it is judged against the other tracks, of which there are none).
    let f = run_grounded(
        &mut s,
        &[at(1, 0, 5_000), at(2, 10_000, 5_000)],
        &[oa_ca::ON_GROUND, oa_ca::GROUND_UNKNOWN],
        &[1],
    );
    assert_eq!(f.controlled.count(Reason::OnGround), 1);
    assert_eq!(f.untracked.count(Reason::SkippedNeighbour), 0);
    assert_eq!((f.pairs, f.alerts.len()), (0, 0));
    // A ground state that is not known (the default of a row built without it) is judged.
    let f = run_grounded(
        &mut s,
        &[at(1, 0, 5_000), at(2, 10_000, 5_000)],
        &[oa_ca::GROUND_UNKNOWN; 2],
        &[1],
    );
    assert_eq!(f.untracked.count(Reason::OnGround), 0);
    assert_eq!(f.alerts.len(), 1);
}

// REQ: OA-DSP-134
#[test]
fn a_track_the_tracker_contradicts_is_counted_on_its_side_and_a_coasting_one_is_judged() {
    let mut s = MciSession::new(&config(), 0);
    for flag in [O_MOVE_UNCONFIRMED, O_RADAR_DISAGREES] {
        // Untracked side.
        let f = run(
            &mut s,
            &[at(1, 0, 5_000), at(2, 10_000, 5_000)],
            &[0, flag],
            &[1],
        );
        assert_eq!(f.untracked.count(Reason::TrackUnreliable), 1, "{flag}");
        assert_eq!((f.pairs, f.alerts.len()), (0, 0), "{flag}");
        assert_eq!(
            (f.controlled.total(), f.untracked.total()),
            (1, 1),
            "{flag}"
        );
        // Controlled side: the pair is never formed.
        let f = run(
            &mut s,
            &[at(1, 0, 5_000), at(2, 10_000, 5_000)],
            &[flag, 0],
            &[1],
        );
        assert_eq!(f.controlled.count(Reason::TrackUnreliable), 1, "{flag}");
        assert_eq!((f.pairs, f.untracked.total()), (0, 1), "{flag}");
    }
    // A coasting or uncertain track is judged, as conflict alert judges it.
    for flag in [O_COAST, O_UNCERTAIN] {
        let f = run(
            &mut s,
            &[at(1, 0, 5_000), at(2, 10_000, 5_000)],
            &[0, flag],
            &[1],
        );
        assert_eq!((f.pairs, f.untracked.inside), (1, 1), "{flag}");
    }
    let f = run(&mut s, &[at(1, 0, 5_000), at(2, 10_000, 5_000)], &[0], &[1]);
    assert_eq!(f.untracked.count(Reason::NoFlags), 1);
    assert_eq!(f.alerts.len(), 0);
}

// REQ: OA-DSP-134
#[test]
fn a_poor_track_widens_the_pair_and_every_track_is_on_a_line_of_the_counts() {
    let mut s = MciSession::new(&config(), 0);
    // 1,050 ft apart: clear at the 1,000 ft limit, inside with one coasting track (+ allowance).
    let tracks = [at(1, 0, 5_000), at(2, 10_000, 6_050)];
    let f = run(&mut s, &tracks, &[0, 0], &[1]);
    assert_eq!(f.untracked.clear, 1);
    let f = run(&mut s, &tracks, &[0, O_COAST], &[1]);
    assert_eq!(f.untracked.inside, 1);
    // 1,500 and 3 tracks of every kind: total is the tracks seen.
    let tracks = [
        at(1, 0, 5_000),
        at(2, 10_000, 5_000),
        at(3, 10_000, 5_000),
        at(4, 10_000, 5_000),
        at(5, 10_000, 70_000),
    ];
    let f = run(
        &mut s,
        &tracks,
        &[0, 0, O_RADAR_DISAGREES, O_MOVE_UNCONFIRMED],
        &[1],
    );
    assert_eq!(f.controlled.total() + f.untracked.total(), 5);
    assert_eq!(f.untracked.count(Reason::NoFlags), 1);
    assert_eq!(f.untracked.count(Reason::TrackUnreliable), 2);
}

// REQ: OA-DSP-134
#[test]
fn a_pair_across_180_degrees_is_the_true_distance() {
    let mut s = MciSession::new(&config(), 0);
    // 52 N, 179.995 E and 179.995 W: 0.01 degree of longitude, 0.01 x cos 52 x 111.2 km = 684 m.
    let east = track(1, 520_000_000, 1_799_950_000, 5_000);
    let west = track(2, 520_000_000, -1_799_950_000, 5_000);
    let f = run(&mut s, &[east, west], &[0, 0], &[1]);
    assert_eq!(f.pairs, 1);
    assert_eq!(f.alerts.len(), 1);
    assert_eq!(f.alerts[0].state, State::Inside);
    assert!(
        (f.alerts[0].h_miss_m - 684.0).abs() < 2.0,
        "{}",
        f.alerts[0].h_miss_m
    );
    // The same pair 0.1 degree apart across the line (6.8 km) is clear.
    let west = track(2, 520_000_000, -1_799_050_000, 5_000);
    let f = run(&mut s, &[east, west], &[0, 0], &[1]);
    assert_eq!((f.pairs_formed, f.pairs, f.alerts.len()), (0, 0, 0));
}

// REQ: OA-DSP-134
#[test]
fn the_pair_budget_stops_at_exactly_its_size_and_one_short_of_it_does_not() {
    let budget = crate::mci_session::MAX_PAIRS_PER_FRAME;
    // Two controlled tracks; the first forms exactly `budget` pairs, so the second is not reached.
    let mut s = MciSession::new(&config(), 0);
    let mut tracks = vec![at(1, 0, 5_000), at(2, 0, 5_000)];
    tracks.extend((0..budget).map(|i| at(1_000 + i, 1_000, 30_000)));
    let flags = vec![0; tracks.len()];
    let f = run(&mut s, &tracks, &flags, &[1, 2]);
    assert!(f.budget_hit);
    assert_eq!(f.pairs, budget);
    assert_eq!(f.controlled.count(Reason::PairBudget), 1);
    assert_eq!(f.controlled.total(), 2);
    assert_eq!(s.totals().frames_budget_hit, 1);
    // An ambiguous controlled track the budget did not reach is counted by the budget.
    let mut s = MciSession::new(&config(), 0);
    let mut tracks = vec![at(1, 0, 5_000), at(2, 0, 5_000)];
    tracks.extend((0..budget).map(|i| at(1_000 + i, 1_000, 30_000)));
    let flags = vec![0; tracks.len()];
    let f = run(&mut s, &tracks, &flags, &[1, 2, 2]);
    assert!(f.budget_hit);
    assert_eq!(f.controlled.count(Reason::PairBudget), 1);
    assert_eq!(f.controlled.count(Reason::AmbiguousFlight), 0);
    assert_eq!(f.controlled.total(), 2);
    // One pair short: the second controlled track forms its pairs too.
    let mut s = MciSession::new(&config(), 0);
    let mut tracks = vec![at(1, 0, 5_000), at(2, 0, 5_000)];
    tracks.extend((0..budget - 1).map(|i| at(1_000 + i, 1_000, 30_000)));
    let flags = vec![0; tracks.len()];
    let f = run(&mut s, &tracks, &flags, &[1, 2]);
    assert!(!f.budget_hit);
    assert_eq!(f.pairs, 2 * (budget - 1));
    assert_eq!(f.controlled.count(Reason::PairBudget), 0);
}

// A track two plans claim is still controlled: the intruders near it are alerted, and it is counted
// `AmbiguousFlight` on the controlled side in place of what its pairs came to. One that cannot be
// judged (unconfirmed, no flag row) is counted by its ambiguity too; one the pair budget did not reach is counted
// `PairBudget`.
// REQ: OA-DSP-134
#[test]
fn an_address_two_plans_claim_is_controlled_and_counted_ambiguous() {
    let mut s = MciSession::new(&config(), 0);
    let tracks = [at(1, 0, 5_000), at(2, 10_000, 5_000)];
    let f = run(&mut s, &tracks, &[0, 0], &[1, 1]);
    assert_eq!(f.controlled.count(Reason::AmbiguousFlight), 1);
    assert_eq!(
        (f.controlled.total(), f.untracked.total(), f.pairs),
        (1, 1, 1)
    );
    assert_eq!(f.alerts.len(), 1, "its intruder is alerted");
    assert_eq!((f.alerts[0].controlled, f.alerts[0].untracked), (1, 2));
    assert_eq!(f.untracked.inside, 1);
    assert_eq!(f.controlled.inside, 0, "and its own outcome is not counted");
    // Exactly one claim is not ambiguous, and a third claim is no different from a second.
    assert_eq!(run(&mut s, &tracks, &[0, 0], &[1]).controlled.inside, 1);
    let f = run(&mut s, &tracks, &[0, 0], &[1, 1, 1]);
    assert_eq!(f.controlled.count(Reason::AmbiguousFlight), 1);
    // A claim of a neighbouring address is not a claim.
    let f = run(&mut s, &tracks, &[0, 0], &[0, 3]);
    assert_eq!(f.controlled.total(), 0);
    // An ambiguous track that cannot be judged is counted ambiguous, not by its other reason.
    let f = run(&mut s, &tracks, &[O_MOVE_UNCONFIRMED, 0], &[1, 1]);
    assert_eq!(f.controlled.count(Reason::AmbiguousFlight), 1);
    assert_eq!(f.controlled.count(Reason::TrackUnreliable), 0);
    let f = run(&mut s, &tracks, &[], &[1, 1]);
    assert_eq!(f.controlled.count(Reason::AmbiguousFlight), 1);
    let high = [at(1, 0, 70_000), at(2, 10_000, 5_000)];
    let f = run(&mut s, &high, &[0, 0], &[1, 1]);
    assert_eq!(f.controlled.count(Reason::AmbiguousFlight), 1);
    assert_eq!(f.controlled.count(Reason::AltitudeOutOfRange), 0);
}

// The pair's east offset uses the cosine of the latitude between the two, and the longitude
// difference is the short way round the globe whichever of the two is west of the line.
// REQ: OA-DSP-134
#[test]
fn the_plane_of_a_pair_uses_the_midpoint_latitude_and_the_short_way_round() {
    let m_per_deg = 6_371_008.8_f64 * std::f64::consts::PI / 180.0;
    let mut s = MciSession::new(&config(), 0);
    // 80 N: the cosine changes by 0.1 % over 0.02 degree of latitude, 3.5 m over 3.5 km.
    let c = track(1, 800_000_000, 100_000_000, 5_000);
    let u = track(2, 800_200_000, 100_000_000 + 1_000_000, 5_000);
    let f = run(&mut s, &[c, u], &[0, 0], &[1]);
    let east = 0.1 * (80.01_f64.to_radians()).cos() * m_per_deg;
    let north = 0.02 * m_per_deg;
    assert_eq!(f.alerts.len(), 1);
    let want = (east * east + north * north).sqrt();
    assert!(
        (f.alerts[0].h_miss_m - want).abs() < 0.3,
        "{} {want}",
        f.alerts[0].h_miss_m
    );
    // Across the antimeridian with the controlled aircraft west of the line (-179.995) and the
    // other east of it (179.995), and the other way round: the same 684 m.
    for (west, east) in [(1u32, 2u32), (2, 1)] {
        let (cl, ul) = if west == 1 {
            (-1_799_950_000, 1_799_950_000)
        } else {
            (1_799_950_000, -1_799_950_000)
        };
        let f = run(
            &mut s,
            &[
                track(1, 520_000_000, cl, 5_000),
                track(2, 520_000_000, ul, 5_000),
            ],
            &[0, 0],
            &[1],
        );
        let _ = east;
        assert_eq!(f.alerts.len(), 1);
        assert!(
            (f.alerts[0].h_miss_m - 684.0).abs() < 2.0,
            "{}",
            f.alerts[0].h_miss_m
        );
    }
    // The same with a latitude difference, in both directions: 0.01 degree north and 0.01 degree
    // of longitude across the line at the midpoint latitude 52.005.
    let east = 0.01 * (52.005_f64.to_radians()).cos() * m_per_deg;
    let north = 0.01 * m_per_deg;
    let want = (east * east + north * north).sqrt();
    for (cl, ul) in [
        (-1_799_950_000, 1_799_950_000),
        (1_799_950_000, -1_799_950_000),
    ] {
        let f = run(
            &mut s,
            &[
                track(1, 520_000_000, cl, 5_000),
                track(2, 520_100_000, ul, 5_000),
            ],
            &[0, 0],
            &[1],
        );
        assert_eq!(f.alerts.len(), 1);
        assert!(
            (f.alerts[0].h_miss_m - want).abs() < 0.5,
            "{} {want}",
            f.alerts[0].h_miss_m
        );
    }
}

/// Metres north as a latitude offset in e7 degrees (one degree is 111,194.93 m on the sphere).
fn north_e7(metres: f64) -> i32 {
    (metres / 111_194.926_644_6 * 1.0e7).round() as i32
}

/// A track `metres` north of the 41.3 N reference, still and level at 5,000 ft with the 95 %
/// radius `r95_m`.
fn north_of(address: u32, metres: f64, r95_m: u32) -> ObservedTrack {
    let mut t = at(address, north_e7(metres), 5_000);
    t.r95_mm = r95_m * 1_000;
    t
}

// The reach of a pair adds the controlled track's own 95 % radius and the widest untracked one
// of the frame, each held to 5,000 m, to the 5,000 m limit: the two are not interchangeable, and
// a pair just inside the sum is found while one just past it forms no pair at all.
// REQ: OA-DSP-134
#[test]
fn the_reach_adds_the_controlled_radius_and_the_widest_untracked_radius() {
    let mut s = MciSession::new(&config(), 0);
    // (controlled radius, untracked radius, the limit they make with 5,000 m).
    for (rc, ru, limit) in [
        (3_000, 0, 8_000.0),
        (0, 4_000, 9_000.0),
        (1_000, 4_000, 10_000.0),
        (4_000, 1_000, 10_000.0),
        (5_000, 0, 10_000.0),
        (0, 9_000, 10_000.0),
        (5_000, 9_000, 15_000.0),
    ] {
        let tracks = [north_of(1, 0.0, rc), north_of(2, limit - 100.0, ru)];
        let f = run(&mut s, &tracks, &[0, 0], &[1]);
        assert_eq!(f.pairs_formed, 1, "{rc} {ru}: just inside the reach");
        assert_eq!(f.alerts.len(), 1, "{rc} {ru}: and inside the limit");
        let tracks = [north_of(1, 0.0, rc), north_of(2, limit + 100.0, ru)];
        let f = run(&mut s, &tracks, &[0, 0], &[1]);
        assert_eq!(f.pairs_formed, 0, "{rc} {ru}: just past the reach");
    }
    // A controlled radius over the 5,000 m cap is not held to it: the track is judged on all of it, so
    // a neighbour 12,000 m away is inside its limit of 14,000 m (the cap's would be 10,000 m): an
    // alert the cap would not have given, counted.
    let tracks = [north_of(1, 0.0, 9_000), north_of(2, 12_000.0, 0)];
    let f = run(&mut s, &tracks, &[0, 0], &[1]);
    assert_eq!((f.pairs_formed, f.alerts.len()), (1, 1));
    assert_eq!(
        (
            f.over_cap_judged,
            f.over_cap_alerts,
            f.over_cap_extra_alerts
        ),
        (1, 1, 1)
    );
    assert_eq!(f.controlled.judged(), 1);
    // A neighbour the cap's radius alerts on is an alert of the over-cap track and not an extra one.
    let tracks = [north_of(1, 0.0, 9_000), north_of(2, 8_000.0, 0)];
    let f = run(&mut s, &tracks, &[0, 0], &[1]);
    assert_eq!(
        (
            f.over_cap_judged,
            f.over_cap_alerts,
            f.over_cap_extra_alerts
        ),
        (1, 1, 0)
    );
    // The reach has a metre of margin too: with no radius the limit is 5,000 m, a pair 5,000.5 m
    // north is in the box (formed, predicted, clear) and one 5,001.5 m north is past it.
    let f = run(
        &mut s,
        &[north_of(1, 0.0, 0), north_of(2, 5_000.5, 0)],
        &[0, 0],
        &[1],
    );
    assert_eq!((f.pairs_formed, f.pairs_screened_out, f.pairs), (1, 0, 1));
    let f = run(
        &mut s,
        &[north_of(1, 0.0, 0), north_of(2, 5_001.5, 0)],
        &[0, 0],
        &[1],
    );
    assert_eq!(f.pairs_formed, 0);
    // The widest radius of the frame is the largest of the untracked ones, whichever is nearest.
    let tracks = [
        north_of(1, 0.0, 0),
        north_of(2, 5_100.0, 0),
        north_of(3, 40_000.0, 4_000),
    ];
    let f = run(&mut s, &tracks, &[0, 0, 0], &[1]);
    assert_eq!(f.pairs_formed, 1, "the near target is in reach");
    assert_eq!(f.alerts.len(), 0, "but outside its own limit of 5,000 m");
    assert_eq!(f.pairs_screened_out, 1, "and screened out by its own radii");
}

// A formed pair is screened on its own before the solver runs: its distance now against the limit
// plus its two radii plus its relative speed over the look-ahead. A pair in the corner of the
// reach is screened out; the relative velocity and not the sum of the speeds counts; a pair
// just inside the bound is predicted and one just past it is screened out.
// REQ: OA-DSP-134
#[test]
fn a_formed_pair_that_cannot_close_is_screened_out_and_counted_apart_from_the_predicted() {
    let mut s = MciSession::new(&config(), 0);
    // The corner: 5,000 m east and 5,000 m north is 7,071 m, past the 5,100 m limit and radii.
    let mut corner = track(2, 413_000_000 + north_e7(5_000.0), -860_000_000, 5_000);
    let east_deg = 5_000.0 / (111_194.926_644_6 * (41.3_f64 + 0.0225).to_radians().cos());
    corner.lon_e7 += (east_deg * 1.0e7).round() as i32;
    let f = run(&mut s, &[at(1, 0, 5_000), corner], &[0, 0], &[1]);
    assert_eq!(
        (f.pairs_formed, f.pairs_screened_out, f.pairs),
        (1, 1, 0),
        "formed, screened out, not predicted"
    );
    assert_eq!(f.untracked.clear, 1);
    assert_eq!(s.totals().pairs_formed, 1);
    assert_eq!(s.totals().pairs_screened_out, 1);
    // Both moving north together at 100 m/s: the relative speed is nothing, so a pair 8,000 m
    // apart is screened out, though the sum of the speeds would pass it.
    let mut c = north_of(1, 0.0, 0);
    c.north_mmps = 100_000;
    let mut u = north_of(2, 8_000.0, 0);
    u.north_mmps = 100_000;
    let f = run(&mut s, &[c, u], &[0, 0], &[1]);
    assert_eq!((f.pairs_formed, f.pairs_screened_out, f.pairs), (1, 1, 0));
    // The controlled track gains on the other at 50 m/s: the bound is 5,000 m plus 3,000 m in
    // 60 s. 7,950 m apart is predicted (and enters at 59 s); 8,050 m is screened out.
    let mut c = north_of(1, 0.0, 0);
    c.north_mmps = 100_000;
    let mut near = north_of(2, 7_950.0, 0);
    near.north_mmps = 50_000;
    let f = run(&mut s, &[c, near], &[0, 0], &[1]);
    assert_eq!((f.pairs_formed, f.pairs_screened_out, f.pairs), (1, 0, 1));
    assert_eq!(f.alerts.len(), 1);
    let mut far = north_of(2, 8_050.0, 0);
    far.north_mmps = 50_000;
    let f = run(&mut s, &[c, far], &[0, 0], &[1]);
    assert_eq!((f.pairs_formed, f.pairs_screened_out, f.pairs), (1, 1, 0));
    assert_eq!(f.alerts.len(), 0);
    // The bound has a metre of margin: 5,000 m is the limit (no radius). On a diagonal inside
    // the reach box, 5,000.5 m is still predicted (and clear) and 5,001.5 m is screened out.
    let diagonal = |d: f64| {
        let leg = d / std::f64::consts::SQRT_2;
        let mut u = north_of(2, leg, 0);
        let mid_lat = 41.3 + leg / 111_194.926_644_6 / 2.0;
        let east_deg = leg / (111_194.926_644_6 * mid_lat.to_radians().cos());
        u.lon_e7 += (east_deg * 1.0e7).round() as i32;
        u
    };
    let f = run(
        &mut s,
        &[north_of(1, 0.0, 0), diagonal(5_000.5)],
        &[0, 0],
        &[1],
    );
    assert_eq!((f.pairs_formed, f.pairs_screened_out, f.pairs), (1, 0, 1));
    let f = run(
        &mut s,
        &[north_of(1, 0.0, 0), diagonal(5_001.5)],
        &[0, 0],
        &[1],
    );
    assert_eq!((f.pairs_formed, f.pairs_screened_out, f.pairs), (1, 1, 0));
    // The east component of the relative velocity counts too: the controlled track flying east
    // at 100 m/s and the other north at 100 m/s close at 141 m/s, 8,484 m in 60 s.
    let mut c = north_of(1, 0.0, 0);
    c.east_mmps = 100_000;
    let mut u = north_of(2, 8_000.0, 0);
    u.north_mmps = 100_000;
    let f = run(&mut s, &[c, u], &[0, 0], &[1]);
    assert_eq!((f.pairs_screened_out, f.pairs), (0, 1));
    // The report names the three counts.
    let text = report(s.totals());
    assert!(
        text.contains("pairs formed 7, screened out 4, predicted 3"),
        "{text}"
    );
}

// The reach box and the per-pair screen only drop pairs the solver would clear: over seeded scenes
// of one controlled track and many untracked ones, with every radius and velocity varied, the
// alerts are those of the solver run on every pair in the plane of the pair.
// REQ: OA-DSP-134
#[test]
fn the_reach_and_the_screen_drop_no_pair_the_solver_would_alert() {
    use oa_terminal_aids::mci::{judge_pair, Judgement, Params, Point, Target};
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self, lo: f64, hi: f64) -> f64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            lo + (hi - lo) * ((self.0 >> 11) as f64 / (1u64 << 53) as f64)
        }
    }
    let m_per_deg = 6_371_008.8_f64 * std::f64::consts::PI / 180.0;
    let params = Params {
        look_ahead_s: 60.0,
        base_ft: 1_000,
        h_m: 5_000.0,
        v_ft: 1_000.0,
    };
    let mut rng = Lcg(7);
    let mut alerts_seen = 0;
    for scene in 0..3_000 {
        let mut s = MciSession::new(&config(), 0);
        // From the equator to 70 degrees north, so the east scale changes with the scene.
        let lat_c = rng.next(0.0, 700_000_000.0) as i32;
        let mut c = track(1, lat_c, -860_000_000, 5_000);
        c.east_mmps = rng.next(-200.0, 200.0) as i32 * 1_000;
        c.north_mmps = rng.next(-200.0, 200.0) as i32 * 1_000;
        // Past the library's cap on a radius for some, so the held radius is used.
        c.r95_mm = rng.next(0.0, 12_000.0) as u32 * 1_000;
        let mut tracks = vec![c];
        for n in 0..16 {
            let mut u = track(
                10 + n,
                lat_c + rng.next(-1_500_000.0, 1_500_000.0) as i32,
                -860_000_000,
                rng.next(4_800.0, 5_200.0) as i32,
            );
            u.lon_e7 += rng.next(-2_000_000.0, 2_000_000.0) as i32;
            u.east_mmps = rng.next(-250.0, 250.0) as i32 * 1_000;
            u.north_mmps = rng.next(-250.0, 250.0) as i32 * 1_000;
            u.r95_mm = rng.next(0.0, 12_000.0) as u32 * 1_000;
            tracks.push(u);
        }
        let flags = vec![0; tracks.len()];
        let f = run(&mut s, &tracks, &flags, &[1]);
        let target = |t: &ObservedTrack, x: f64, y: f64| Target {
            key: t.address,
            position: Point { x_m: x, y_m: y },
            altitude_ft: Some(t.altitude_ft),
            vx_mps: f64::from(t.east_mmps) / 1_000.0,
            vy_mps: f64::from(t.north_mmps) / 1_000.0,
            rate_fpm: Some(0.0),
            has_plan: t.address == 1,
            code_vfr: false,
            r95_m: f64::from(t.r95_mm) / 1_000.0,
            poor: false,
        };
        let mut want = Vec::new();
        for u in &tracks[1..] {
            let mut dlon = f64::from(u.lon_e7 - c.lon_e7) / 1.0e7;
            if dlon > 180.0 {
                dlon -= 360.0;
            }
            let (lat_c, lat_u) = (f64::from(c.lat_e7) / 1.0e7, f64::from(u.lat_e7) / 1.0e7);
            let (_, cos) = oa_math::sin_cos((lat_c + lat_u) / 2.0 * std::f64::consts::PI / 180.0);
            let east = dlon * cos * m_per_deg;
            let north = (lat_u - lat_c) * m_per_deg;
            if u.altitude_ft <= params.base_ft {
                continue;
            }
            if let Judgement::Alert(_) =
                judge_pair(&target(&c, 0.0, 0.0), &target(u, east, north), &params)
            {
                want.push(u.address);
            }
        }
        let mut got: Vec<u32> = f.alerts.iter().map(|a| a.untracked).collect();
        got.sort_unstable();
        want.sort_unstable();
        assert_eq!(got, want, "scene {scene}");
        assert_eq!(
            f.pairs_formed,
            f.pairs + f.pairs_screened_out,
            "scene {scene}"
        );
        alerts_seen += want.len();
    }
    eprintln!("sweep alerts {alerts_seen}");
    assert!(
        alerts_seen > 1_000,
        "{alerts_seen} alerts: the sweep reaches the edge"
    );
}

// The budget counts the pairs formed, and a screened-out pair is formed.
// REQ: OA-DSP-134
#[test]
fn the_budget_counts_formed_pairs_and_not_only_the_predicted() {
    let budget = crate::mci_session::MAX_PAIRS_PER_FRAME;
    let mut s = MciSession::new(&config(), 0);
    // 5,000 m east and north is in the reach square and past the limit: formed, screened out.
    let mut tracks = vec![at(1, 0, 5_000), at(2, 0, 5_000)];
    let east_deg = 5_000.0 / (111_194.926_644_6 * (41.3_f64 + 0.0225).to_radians().cos());
    tracks.extend((0..budget).map(|i| {
        let mut t = track(
            1_000 + i,
            413_000_000 + north_e7(5_000.0),
            -860_000_000,
            30_000,
        );
        t.lon_e7 += (east_deg * 1.0e7).round() as i32;
        t
    }));
    let flags = vec![0; tracks.len()];
    let f = run(&mut s, &tracks, &flags, &[1, 2]);
    assert!(f.budget_hit);
    assert_eq!((f.pairs_formed, f.pairs), (budget, 0));
    assert_eq!(f.pairs_screened_out, budget);
    assert_eq!(f.controlled.count(Reason::PairBudget), 1);
}

// Controlled track-frames are counted by the plan's state and by whether the track reports an
// altitude above the base (1,000 ft): airborne or not, an unknown altitude is not.
// REQ: OA-DSP-134
#[test]
fn controlled_track_frames_are_counted_by_plan_state_and_altitude() {
    let mut s = MciSession::new(&config(), 0);
    let mut unknown = at(4, 300_000, 5_000);
    unknown.altitude_ft = NONE_I32;
    let tracks = [
        at(1, 0, 5_000),
        at(2, 100_000, 5_000),
        at(3, 200_000, 1_000),
        unknown,
        at(5, 400_000, 5_000),
        at(6, 500_000, 1_001),
    ];
    let claims = [
        1u64 << 8,
        (2 << 8) | crate::flight::CLAIM_DEPARTED,
        3 << 8,
        (4 << 8) | crate::flight::CLAIM_DEPARTED,
        // Address 6 twice, active then departed: counted once, by the first entry.
        6 << 8,
        (6 << 8) | crate::flight::CLAIM_DEPARTED,
    ];
    // Controlled tracks 1 and 2 coast or are uncertain; so is address 5, which is not controlled.
    let flags = [O_COAST, O_UNCERTAIN, 0, 0, O_COAST, 0];
    s.evaluate_rows(true, &tracks, &flags, &claims);
    // [active airborne, active not, departed airborne, departed not]: address 3 is at the base,
    // not above it; address 5 has no claim.
    assert_eq!(s.frame().plan_mix, [2, 1, 1, 1]);
    assert_eq!(s.frame().controlled_poor, 2);
    s.evaluate_rows(true, &tracks, &flags, &claims);
    assert_eq!(s.totals().plan_mix, [4, 2, 2, 2]);
    assert_eq!(s.totals().controlled_poor, 4);
    let text = report(s.totals());
    assert!(
        text.contains(
            "active airborne 4, active not airborne 2, departed airborne 2, departed not airborne 2 (airborne is an altitude above the base); coasting or uncertain 4"
        ),
        "{text}"
    );
}

// A pair is formed only when the other is within reach on both axes: 25 km east alone, or 25 km
// north alone, is out of reach of 5 km + the travel in 60 s of two still aircraft.
// REQ: OA-DSP-134
#[test]
fn a_target_far_in_one_axis_only_forms_no_pair() {
    let mut s = MciSession::new(&config(), 0);
    let c = at(1, 0, 5_000);
    let east = track(2, 413_000_000, -860_000_000 + 3_000_000, 5_000);
    let f = run(&mut s, &[c, east], &[0, 0], &[1]);
    assert_eq!((f.pairs, f.untracked.clear), (0, 1));
    let north = at(2, 3_000_000, 5_000);
    let f = run(&mut s, &[c, north], &[0, 0], &[1]);
    assert_eq!((f.pairs, f.untracked.clear), (0, 1));
}

// REQ: OA-DSP-134
#[test]
fn the_velocity_and_the_horizontal_only_counts_are_separate() {
    let mut s = MciSession::new(&config(), 0);
    // Unknown velocity only: judged still, not horizontal only.
    let mut no_velocity = at(2, 10_000, 5_000);
    no_velocity.north_mmps = NONE_I32;
    let f = run(&mut s, &[at(1, 0, 5_000), no_velocity], &[0, 0], &[1]);
    assert_eq!((f.velocity_unknown, f.pairs_horizontal_only), (1, 0));
    // Unknown rate only: horizontal only, velocity known.
    let mut no_rate = at(2, 10_000, 5_000);
    no_rate.vertical_rate_fpm = NONE_I32;
    let f = run(&mut s, &[at(1, 0, 5_000), no_rate], &[0, 0], &[1]);
    assert_eq!((f.velocity_unknown, f.pairs_horizontal_only), (0, 1));
    // The controlled track's unknown rate: horizontal only too.
    let mut c = at(1, 0, 5_000);
    c.vertical_rate_fpm = NONE_I32;
    let f = run(&mut s, &[c, at(2, 10_000, 5_000)], &[0, 0], &[1]);
    assert_eq!((f.velocity_unknown, f.pairs_horizontal_only), (0, 1));
}

// REQ: OA-DSP-134
#[test]
fn a_pair_at_the_edge_of_the_look_ahead_with_velocity_is_found_only_inside_it() {
    let mut s = MciSession::new(&config(), 0);
    // 41.3 N: the target is north and flies south at 100 m/s; the 5 km limit is reached after
    // (d - 5,000) / 100 s. 111,195 m per degree: 0.0719 degree north is 7,995 m (29.95 s).
    let mut near = at(2, 719_000, 5_000);
    near.north_mmps = -100_000;
    let f = run(&mut s, &[at(1, 0, 5_000), near], &[0, 0], &[1]);
    assert_eq!(f.alerts.len(), 1);
    // 11,000 m is 60 s away at 100 m/s: just past the look-ahead.
    let mut far = at(2, 1_000_000, 5_000);
    far.north_mmps = -100_000;
    far.lat_e7 = 413_000_000 + 1_000_000;
    let f = run(&mut s, &[at(1, 0, 5_000), far], &[0, 0], &[1]);
    assert_eq!(f.alerts.len(), 0);
    assert_eq!(f.untracked.clear, 1);
}

// An unavailable frame, which is what a frame whose tracker output cannot be built is to the alert,
// clears the pairs: the pair in alert before it is a new episode when the tracks come back, as after
// any unavailable frame.
// REQ: OA-DSP-146
#[test]
fn a_pair_in_alert_before_an_unavailable_frame_is_a_new_episode_after_it() {
    let mut s = MciSession::new(&config(), 0);
    let tracks = [at(1, 0, 5_000), at(2, 10_000, 5_000)];
    for _ in 0..3 {
        run(&mut s, &tracks, &[0, 0], &[1]);
    }
    assert_eq!(s.totals().episodes, 1);
    s.evaluate_rows(false, &[], &[], &[]);
    assert!(s.frame().tracks_unavailable);
    assert!(s.frame().alerts.is_empty());
    let f = run(&mut s, &tracks, &[0, 0], &[1]);
    assert_eq!(f.alerts.len(), 1);
    assert_eq!((s.totals().episodes, s.totals().unavailable_frames), (2, 1));
}

// REQ: OA-DSP-134
#[test]
fn episodes_count_a_pair_newly_in_alert_and_the_cap_is_counted() {
    let mut s = MciSession::new(&config(), 0);
    let tracks = [at(1, 0, 5_000), at(2, 10_000, 5_000)];
    for _ in 0..3 {
        run(&mut s, &tracks, &[0, 0], &[1]);
    }
    assert_eq!((s.totals().episodes, s.totals().inside_frames), (1, 3));
    run(
        &mut s,
        &[at(1, 0, 5_000), at(2, 4_000_000, 5_000)],
        &[0, 0],
        &[1],
    );
    run(&mut s, &tracks, &[0, 0], &[1]);
    assert_eq!(s.totals().episodes, 2);
    // More pairs than the frame keeps: every one is counted, the rest are dropped by count.
    let mut many = vec![at(1, 0, 5_000)];
    let n = u32::try_from(MAX_ALERTS).unwrap() + 5;
    many.extend((0..n).map(|i| at(100 + i, 5_000, 5_000)));
    let flags = vec![0; many.len()];
    let f = run(&mut s, &many, &flags, &[1]);
    assert_eq!((f.alerts.len(), f.alerts_dropped), (MAX_ALERTS, 5));
    assert_eq!(s.totals().peak_alerts, n);
}

// REQ: OA-DSP-134
#[test]
fn the_report_names_every_reason_with_its_count() {
    let mut s = MciSession::new(&config(), 0);
    run(
        &mut s,
        &[at(1, 0, 5_000), at(2, 10_000, 500)],
        &[0, 0],
        &[1],
    );
    let text = report(s.totals());
    assert!(text.contains("alert episodes 0"), "{text}");
    assert!(text.contains("BelowBase 1"), "{text}");
    for reason in oa_terminal_aids::mci::REASONS {
        assert!(text.contains(&format!("{reason:?}")), "{reason:?}");
    }
    assert!(
        text.contains("pairs formed 0, screened out 0, predicted 0"),
        "{text}"
    );
    assert!(text.contains("controlled target-frames"), "{text}");
}

// REQ: OA-DSP-134
#[test]
fn the_runtime_holds_the_config_once_and_a_run_without_one_holds_nothing() {
    use crate::runtime::{regional_enable_mci, regional_mci_frame, regional_mci_totals};
    let mut runtime = mci_runtime();
    assert!(regional_mci_frame(&runtime).is_none() && regional_mci_totals(&runtime).is_none());
    regional_enable_mci(&mut runtime, &config()).unwrap();
    assert_eq!(
        regional_enable_mci(&mut runtime, &config()).unwrap_err(),
        "mci config is already set"
    );
    assert_eq!(regional_mci_frame(&runtime).unwrap().alerts.len(), 0);
}

fn mci_runtime() -> crate::runtime::RegionalRuntime {
    let model = crate::cli::synthetic_model().unwrap();
    let snapshot = oa_airspace::core::snapshot::encode(&model).unwrap();
    let cfg = crate::surveillance::SurveillanceConfig {
        centre_lat_e7: 410_000_000,
        centre_lon_e7: -870_000_000,
        range_nm: 90.0,
    };
    crate::runtime::regional_new_with_ca_preset_and_profile_for_test(
        model,
        oa_sha256::sha256(&snapshot),
        *b"ZAU1",
        cfg,
        crate::runtime::DEFAULT_REGIONAL_RUN_PROFILE,
        b"OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-2000,60000,5556,1000\nmax_alert_suppression_ns=60000000000\nallow_military_group_suppression=true\ninhibit_max_duration_ns=120000000000\ninhibit_max_start_ahead_ns=0\ninhibit_max_extent_e7=50000000\n",
    )
    .unwrap()
}

// A frame in a lowered mode keeps the rows the alert reads in a buffer that is kept from frame to
// frame: after the first frames have grown it, the buffer is the same one and no larger.
// REQ: OA-DSP-134
#[test]
fn the_withheld_rows_reuse_one_buffer_across_frames() {
    use crate::runtime::{
        regional_enable_mci, regional_mci_frame, regional_select_automation_mode, regional_step,
        regional_withheld_buffer, RegionalAutomationMode,
    };
    let mut runtime = mci_runtime();
    regional_enable_mci(&mut runtime, &config()).unwrap();
    regional_select_automation_mode(&mut runtime, RegionalAutomationMode::FlightDataOnly).unwrap();
    let mut seen = Vec::new();
    let mut n = 0;
    for second in 1..=8_i64 {
        let t = second * 1_000_000_000;
        let events = (0..6_u32)
            .map(|k| {
                n += 1;
                crate::parse_event_line(&format!(
                    "v1\t{t}\t{t}\t{n}\tSURVEILLANCE\t{:032X}\t{:06X}\tZAU1\tPOS\t{}\t-870000000\t10000\t0\t0\t0\tCALLSIGN\tABC10{k}",
                    0,
                    0xabc100 + k,
                    410_000_000 + 10_000 * i64::from(k),
                ))
                .unwrap()
            })
            .collect();
        regional_step(
            &mut runtime,
            &crate::ReceiptBatch {
                route_text: Default::default(),
                receipt_ns: t,
                source_clock_regressions: 0,
                events,
            },
        )
        .unwrap();
        seen.push(regional_withheld_buffer(&runtime));
        assert!(!regional_mci_frame(&runtime).unwrap().tracks_unavailable);
    }
    let later = seen.get(3..).unwrap();
    assert!(later.iter().all(|b| *b == later[0]), "{seen:?}");
    assert!(later[0].1 >= 6);
}

// A frame whose tracker output cannot be built has no rows to judge: the alert is told the tracks are
// unavailable, in the raw picture and in a lowered mode, and not shown zero tracks as available.
// A frame after it with rows is judged as before.
// REQ: OA-DSP-146
#[test]
fn an_unbuilt_frame_is_unavailable_to_the_alert_in_every_mode() {
    use crate::runtime::{
        regional_enable_mci, regional_inject_output_failure, regional_mci_frame,
        regional_select_automation_mode, regional_step, RegionalAutomationMode,
    };
    for mode in [
        RegionalAutomationMode::Surveillance,
        RegionalAutomationMode::FlightDataOnly,
    ] {
        let mut runtime = mci_runtime();
        regional_enable_mci(&mut runtime, &config()).unwrap();
        regional_select_automation_mode(&mut runtime, mode).unwrap();
        let mut n = 0;
        for second in 1..=6_i64 {
            let t = second * 1_000_000_000;
            regional_inject_output_failure(&mut runtime, second == 4);
            let events = (0..6_u32)
                .map(|k| {
                    n += 1;
                    crate::parse_event_line(&format!(
                        "v1\t{t}\t{t}\t{n}\tSURVEILLANCE\t{:032X}\t{:06X}\tZAU1\tPOS\t{}\t-870000000\t10000\t0\t0\t0\tCALLSIGN\tABC10{k}",
                        0,
                        0xabc100 + k,
                        410_000_000 + 10_000 * i64::from(k),
                    ))
                    .unwrap()
                })
                .collect();
            regional_step(
                &mut runtime,
                &crate::ReceiptBatch {
                    route_text: Default::default(),
                    receipt_ns: t,
                    source_clock_regressions: 0,
                    events,
                },
            )
            .unwrap();
            assert_eq!(
                regional_mci_frame(&runtime).unwrap().tracks_unavailable,
                second == 4,
                "{mode:?} second {second}"
            );
        }
    }
}

/// `at` with the 95 % radius `r95_m` metres, `north_m` metres north of the reference.
fn radius_at(address: u32, north_m: f64, r95_m: u32) -> ObservedTrack {
    north_of(address, north_m, r95_m)
}

// A target near a controlled track that was not judged is not read as clear: the tracker's
// flags, the library's refusal of the radius, and the edge of the reach of the skipped track.
// REQ: OA-DSP-134
#[test]
fn an_untracked_target_near_a_track_not_judged_is_never_clear() {
    use oa_terminal_aids::mci::Reason::{SkippedNeighbour, TrackUnreliable};
    // Reach of the skipped track: the 5,000 m limit, its own 50 m, the untracked 50 m and a metre.
    let (inside, outside) = (5_100.0, 5_103.0);
    for flag in [O_MOVE_UNCONFIRMED, O_RADAR_DISAGREES] {
        let mut s = MciSession::new(&config(), 0);
        let tracks = [
            at(1, 0, 5_000),
            radius_at(2, inside, 50),
            radius_at(3, outside, 50),
        ];
        let f = run(&mut s, &tracks, &[flag, 0, 0], &[1]);
        assert_eq!(f.controlled.count(TrackUnreliable), 1);
        assert_eq!(f.untracked.count(SkippedNeighbour), 1, "{flag}");
        assert_eq!(
            f.untracked.clear, 1,
            "the one beyond the reach is judged clear"
        );
        assert_eq!((f.skipped_neighbour_marks, f.over_cap_judged), (1, 0));
    }
    // No flag row: the same.
    let mut s = MciSession::new(&config(), 0);
    let f = run(
        &mut s,
        &[radius_at(2, inside, 50), at(1, 0, 5_000)],
        &[0],
        &[1],
    );
    assert_eq!(f.untracked.count(SkippedNeighbour), 1);
    assert_eq!(f.untracked.clear, 0);
    // A radius over the cap is judged, on all of it: a target 24,000 m away is inside 5,000 m, the
    // 20,000 m of the radius and 50 m of its own, and one 25,200 m away is outside it.
    let mut s = MciSession::new(&config(), 0);
    let mut big = at(1, 0, 5_000);
    big.r95_mm = 20_000_000;
    let tracks = [big, radius_at(2, 24_000.0, 50), radius_at(3, 25_200.0, 50)];
    let f = run(&mut s, &tracks, &[0, 0, 0], &[1]);
    assert_eq!(f.controlled.judged(), 1);
    assert_eq!((f.over_cap_judged, f.skipped_neighbour_marks), (1, 0));
    assert_eq!(f.alerts.len(), 1);
    assert_eq!(f.alerts[0].untracked, 2);
    assert_eq!(f.untracked.clear, 1);
    // Near a skipped and a judged track: an alert stays an alert, no alert is not clear.
    let mut s = MciSession::new(&config(), 0);
    let tracks = [
        at(1, 0, 5_000),
        radius_at(2, 1_000.0, 50),
        at(4, 4_000_000 + north_e7(0.0), 5_000),
    ];
    let f = run(&mut s, &tracks, &[O_RADAR_DISAGREES, 0, 0], &[1, 4]);
    assert_eq!(f.untracked.count(SkippedNeighbour), 1);
    let mut s = MciSession::new(&config(), 0);
    let tracks = [at(1, 0, 5_000), at(2, 0, 5_000), radius_at(3, 1_000.0, 50)];
    let f = run(&mut s, &tracks, &[O_RADAR_DISAGREES, 0, 0], &[1, 2]);
    assert_eq!(f.alerts.len(), 1, "judged track alerts");
    assert_eq!(
        f.untracked.count(SkippedNeighbour),
        0,
        "its alert outranks the mark"
    );
    assert_eq!(f.untracked.inside + f.untracked.entering, 1);
}

// The budget goes to the track with most untracked targets in reach, ties to the lower address,
// whatever the table's order; a track the budget does not reach marks its neighbours.
// REQ: OA-DSP-134
#[test]
fn a_budget_that_binds_is_spent_on_the_most_exposed_track_first() {
    use oa_terminal_aids::mci::Reason::{PairBudget, SkippedNeighbour};
    // Quiet track (address 1) first in the table with one target near it, busy (address 2) with six.
    let busy_north = 200_000.0;
    let mut tracks = vec![at(1, 0, 5_000), radius_at(2, busy_north, 50)];
    tracks.push(radius_at(100, 1_000.0, 50));
    tracks.extend((0..6).map(|i| radius_at(200 + i, busy_north + 1_000.0, 50)));
    let flags = vec![0; tracks.len()];
    let mut s = MciSession::new(&config(), 0);
    s.set_pair_budget(5);
    let f = run(&mut s, &tracks, &flags, &[1, 2]);
    assert!(f.budget_hit);
    assert_eq!(f.pairs, 6, "the busy track is judged first");
    assert_eq!(f.controlled.count(PairBudget), 1);
    assert_eq!(f.controlled.judged(), 1);
    assert_eq!(f.alerts.len(), 6);
    assert!(f.alerts.iter().all(|a| a.controlled == 2));
    assert_eq!(
        f.untracked.count(SkippedNeighbour),
        1,
        "the quiet track's neighbour is not clear"
    );
    assert_eq!(f.untracked.clear, 0);
    // The budget not binding: the table's order, and nothing marked.
    let mut s = MciSession::new(&config(), 0);
    s.set_pair_budget(7);
    let f = run(&mut s, &tracks, &flags, &[1, 2]);
    assert!(!f.budget_hit);
    assert_eq!(f.alerts.first().map(|a| a.controlled), Some(1));
    // Equal exposure: the lower address first, the table's order reversed.
    let mut tracks = vec![radius_at(9, 0.0, 50), radius_at(2, 100_000.0, 50)];
    tracks.extend((0..3).map(|i| radius_at(300 + i, 1_000.0, 50)));
    tracks.extend((0..3).map(|i| radius_at(400 + i, 101_000.0, 50)));
    let flags = vec![0; tracks.len()];
    let mut s = MciSession::new(&config(), 0);
    s.set_pair_budget(3);
    let f = run(&mut s, &tracks, &flags, &[9, 2]);
    assert!(f.budget_hit);
    assert_eq!(f.alerts.len(), 3);
    assert!(f.alerts.iter().all(|a| a.controlled == 2), "{:?}", f.alerts);
    assert_eq!(f.controlled.count(PairBudget), 1);
    assert_eq!(f.untracked.count(SkippedNeighbour), 3);
}

// The rejection by the longitude bound drops no pair the exact test forms: the pairs formed are
// those of the plane of each pair, on a seeded sweep across 180 degrees, at the equator and high up.
// REQ: OA-DSP-134
#[test]
fn the_cheap_rejection_forms_exactly_the_pairs_of_the_exact_plane() {
    let mut state = 20_261_209_u64;
    let mut rnd = move || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((state >> 11) as f64) / ((1u64 << 53) as f64)
    };
    let mut formed_total = 0u64;
    for (lat0, lon0) in [(60.0, 179.7), (0.0, 0.0), (80.0, -179.9), (-45.0, 90.0)] {
        let mut tracks: Vec<ObservedTrack> = Vec::new();
        let mut planned = Vec::new();
        for k in 0..400u32 {
            let controlled = k < 40;
            let lat = lat0 + (rnd() - 0.5) * 1.6;
            let mut lon = lon0 + (rnd() - 0.5) * 1.6 / (lat.to_radians().cos().max(0.05));
            if lon > 180.0 {
                lon -= 360.0;
            } else if lon < -180.0 {
                lon += 360.0;
            }
            let mut t = track(
                k + 1,
                (lat * 1.0e7) as i32,
                (lon * 1.0e7) as i32,
                5_000 + (rnd() * 800.0) as i32,
            );
            t.east_mmps = ((rnd() - 0.5) * 500_000.0) as i32;
            t.north_mmps = ((rnd() - 0.5) * 500_000.0) as i32;
            t.r95_mm = (rnd() * 4_000_000.0) as u32;
            if controlled {
                planned.push(k + 1);
            }
            tracks.push(t);
        }
        let flags = vec![0; tracks.len()];
        let mut s = MciSession::new(&config(), 0);
        let f = run(&mut s, &tracks, &flags, &planned);
        // The reference: every pair, in the plane of the midpoint latitude, against the reach.
        let held = |t: &ObservedTrack| (f64::from(t.r95_mm) / 1000.0).min(5_000.0);
        let speed = |t: &ObservedTrack| {
            oa_math::hypot(
                f64::from(t.east_mmps) / 1000.0,
                f64::from(t.north_mmps) / 1000.0,
            )
        };
        let (ctl, unt) = tracks.split_at(40);
        let fastest = unt.iter().map(speed).fold(0.0, f64::max);
        let widest = unt.iter().map(held).fold(0.0, f64::max);
        let m = 6_371_008.8 * std::f64::consts::PI / 180.0;
        let mut formed = 0u32;
        for c in ctl {
            let reach = (5_000.0 + held(c) + widest + (speed(c) + fastest) * 60.0 + 1.0)
                .min(oa_terminal_aids::mci::MAX_COORD_M);
            for u in unt {
                let (cl, ul) = (f64::from(c.lat_e7) / 1e7, f64::from(u.lat_e7) / 1e7);
                let (co, uo) = (f64::from(c.lon_e7) / 1e7, f64::from(u.lon_e7) / 1e7);
                let mut dlon = uo - co;
                if dlon > 180.0 {
                    dlon -= 360.0;
                } else if dlon < -180.0 {
                    dlon += 360.0;
                }
                let (_, cos) = oa_math::sin_cos((cl + ul) / 2.0 * std::f64::consts::PI / 180.0);
                let scale = cos.abs().max(0.05);
                let (east, north) = (dlon * scale * m, (ul - cl) * m);
                if east.abs() <= reach && north.abs() <= reach {
                    formed += 1;
                }
            }
        }
        assert_eq!(f.pairs_formed, formed, "{lat0} {lon0}");
        formed_total += u64::from(formed);
    }
    assert!(formed_total > 500, "{formed_total}");
}

// The marks of the neighbours of a track not judged are those of the exact plane, with the
// rejection by the longitude bound before the trigonometry; on a seeded case that binds the
// budget, across 180 degrees and high up, the marks equal the unfiltered loop's count, and the
// calls of the trigonometry fall to the neighbours that can be in reach.
// REQ: OA-DSP-134
#[test]
fn the_marks_of_the_neighbours_of_a_skipped_track_equal_the_unfiltered_loops_with_fewer_trig_calls()
{
    let mut state = 20_261_210_u64;
    let mut rnd = move || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((state >> 11) as f64) / ((1u64 << 53) as f64)
    };
    let (mut before_calls, mut after_calls, mut marks_total) = (0u64, 0u64, 0u64);
    for (lat0, lon0) in [(60.0, 179.7), (0.0, 0.0), (80.0, -179.9), (-45.0, 90.0)] {
        let mut tracks: Vec<ObservedTrack> = Vec::new();
        let mut planned = Vec::new();
        for k in 0..600u32 {
            let controlled = k < 40;
            // The band is wide in latitude (the lookup is by latitude) and the whole turn of
            // longitude: most of what the latitude lets through is far away to the east.
            let lat = lat0 + (rnd() - 0.5) * 1.0;
            let lon = if controlled {
                let l = lon0 + (rnd() - 0.5) * 0.4 / lat.to_radians().cos().max(0.05);
                if l > 180.0 {
                    l - 360.0
                } else if l < -180.0 {
                    l + 360.0
                } else {
                    l
                }
            } else {
                rnd() * 360.0 - 180.0
            };
            let mut t = track(
                k + 1,
                (lat * 1.0e7) as i32,
                (lon * 1.0e7) as i32,
                5_000 + (rnd() * 800.0) as i32,
            );
            t.east_mmps = ((rnd() - 0.5) * 500_000.0) as i32;
            t.north_mmps = ((rnd() - 0.5) * 500_000.0) as i32;
            t.r95_mm = (rnd() * 4_000_000.0) as u32;
            if controlled {
                planned.push(k + 1);
            }
            tracks.push(t);
        }
        // Every controlled track is skipped (the tracker has an unconfirmed move on it).
        let flags: Vec<u16> = (0..tracks.len())
            .map(|k| if k < 40 { O_MOVE_UNCONFIRMED } else { 0 })
            .collect();
        let mut s = MciSession::new(&config(), 0);
        crate::mci_session::OFFSET_CALLS.with(|n| n.set(0));
        let f = run(&mut s, &tracks, &flags, &planned);
        let calls = crate::mci_session::OFFSET_CALLS.with(|n| n.get());
        // The reference: every target in the latitude range of each skipped track, in the plane
        // of the midpoint latitude, against the reach of that track (its own radius, uncapped).
        let held = |t: &ObservedTrack| (f64::from(t.r95_mm) / 1000.0).min(5_000.0);
        let speed = |t: &ObservedTrack| {
            oa_math::hypot(
                f64::from(t.east_mmps) / 1000.0,
                f64::from(t.north_mmps) / 1000.0,
            )
        };
        let (ctl, unt) = tracks.split_at(40);
        let fastest = unt.iter().map(speed).fold(0.0, f64::max);
        let widest = unt.iter().map(held).fold(0.0, f64::max);
        let m = 6_371_008.8 * std::f64::consts::PI / 180.0;
        let (mut marks, mut candidates) = (0u32, 0u64);
        for c in ctl {
            let radius = f64::from(c.r95_mm) / 1000.0;
            let reach = (5_000.0 + radius + widest + (speed(c) + fastest) * 60.0 + 1.0)
                .min(oa_terminal_aids::mci::MAX_COORD_M);
            let cl = f64::from(c.lat_e7) / 1e7;
            for u in unt {
                let ul = f64::from(u.lat_e7) / 1e7;
                if (ul - cl).abs() * m > reach {
                    continue;
                }
                candidates += 1;
                let (co, uo) = (f64::from(c.lon_e7) / 1e7, f64::from(u.lon_e7) / 1e7);
                let mut dlon = uo - co;
                if dlon > 180.0 {
                    dlon -= 360.0;
                } else if dlon < -180.0 {
                    dlon += 360.0;
                }
                let (_, cos) = oa_math::sin_cos((cl + ul) / 2.0 * std::f64::consts::PI / 180.0);
                let scale = cos.abs().max(0.05);
                let (east, north) = (dlon * scale * m, (ul - cl) * m);
                if east.abs() <= reach && north.abs() <= reach {
                    marks += 1;
                }
            }
        }
        assert_eq!(f.skipped_neighbour_marks, marks, "{lat0} {lon0}");
        // The calls are the candidates the longitude bound lets through, fewer than the
        // candidates of the unfiltered loop, which called for every one.
        assert!(
            calls >= u64::from(marks) && calls < candidates,
            "{calls} {candidates} {marks}"
        );
        before_calls += candidates;
        after_calls += calls;
        marks_total += u64::from(marks);
    }
    assert!(marks_total > 50, "{marks_total}");
    // Measured on this seeded case (4 frames of 40 skipped tracks and 560 targets): the calls of
    // the trigonometry per frame fall from the candidates to those within the longitude bound.
    eprintln!("MCI-TRIG before {before_calls} after {after_calls} marks {marks_total}");
    assert!(
        after_calls * 4 < before_calls,
        "{after_calls} {before_calls}"
    );
}

// A controlled track whose radius makes its reach longer than the range of the solver (1,000 km)
// is judged on the part within it, and an untracked target in the part beyond is not judged and
// is never clear; a target beyond the reach is clear.
// REQ: OA-DSP-134
#[test]
fn a_target_beyond_the_range_of_the_solver_but_in_the_reach_of_a_huge_radius_is_not_judged() {
    use oa_terminal_aids::mci::Reason::PositionOutOfRange;
    let mut s = MciSession::new(&config(), 0);
    let mut huge = at(1, 0, 5_000);
    // The reach: 5,000 m, the 999,000 m radius, the widest untracked 50 m and a metre.
    huge.r95_mm = 999_000_000;
    let tracks = [
        huge,
        radius_at(2, 500_000.0, 50),
        radius_at(3, 1_002_000.0, 50),
        radius_at(4, 1_010_000.0, 50),
    ];
    let f = run(&mut s, &tracks, &[0, 0, 0, 0], &[1]);
    assert_eq!(f.controlled.judged(), 1);
    assert_eq!(f.over_cap_judged, 1);
    // The target at 500 km is judged (an alert, inside 1,004,050 m); the one at 1,002 km is in
    // the reach and past the range: not judged; the one at 1,010 km is past the reach: clear.
    assert_eq!(f.alerts.len(), 1);
    assert_eq!(f.alerts[0].untracked, 2);
    assert_eq!(f.untracked.count(PositionOutOfRange), 1);
    assert_eq!(f.untracked.clear, 1);
    assert_eq!(f.untracked.inside + f.untracked.entering, 1);
    // A track with the radius of the cap has none of it: the same targets are clear.
    let mut small = at(1, 0, 5_000);
    small.r95_mm = 5_000_000;
    let tracks = [small, radius_at(3, 1_002_000.0, 50)];
    let f = run(&mut s, &tracks, &[0, 0], &[1]);
    assert_eq!(
        (f.untracked.count(PositionOutOfRange), f.untracked.clear),
        (0, 1)
    );
}

// A frame whose tracks are unavailable judges nothing and the report says how many.
// REQ: OA-DSP-134
#[test]
fn an_unavailable_frame_judges_nothing_and_is_counted_in_the_report() {
    let mut s = MciSession::new(&config(), 0);
    s.evaluate_rows(
        false,
        &[at(1, 0, 5_000), at(2, 0, 5_000)],
        &[0, 0],
        &[1 << 8],
    );
    assert!(s.frame().tracks_unavailable);
    assert_eq!(
        s.frame().controlled.total() + s.frame().untracked.total(),
        0
    );
    s.evaluate_rows(false, &[], &[], &[]);
    assert_eq!(s.totals().unavailable_frames, 2);
    assert!(report(s.totals()).contains("product unavailable frames 2"));
}

// The distribution of the radii the cap is judged against: quantiles by 100 m bin, the largest
// seen, and the count over the cap, for each side.
// REQ: OA-DSP-134
#[test]
fn the_radius_distribution_names_its_quantiles_and_the_count_over_the_cap() {
    let mut tracks: Vec<ObservedTrack> = (0..98)
        .map(|i| radius_at(100 + i, 100_000.0 + f64::from(i), 50))
        .collect();
    tracks.push(radius_at(300, 0.0, 1_234));
    tracks.push(radius_at(301, 0.0, 250_000));
    let mut s = MciSession::new(&config(), 0);
    let flags = vec![0; tracks.len()];
    run(&mut s, &tracks, &flags, &[]);
    let t = s.totals();
    assert_eq!(t.r95_quantile_m(1, 0.99), Some(1_300.0));
    assert_eq!(t.r95_quantile_m(1, 0.999), Some(250_000.0));
    assert_eq!(t.r95_quantile_m(1, 0.5), Some(100.0));
    assert_eq!(t.r95_quantile_m(0, 0.5), None);
    assert_eq!((t.r95_above(1, 5_000.0), t.r95_above(1, 1_100.0)), (1, 2));
    assert_eq!(t.r95_max_m, [0.0, 250_000.0]);
    let text = report(t);
    assert!(
        text.contains(
            "untracked 95 % radius, metres (bins of 100): p99 1300 p99.9 250000 max 250000"
        ),
        "{text}"
    );
    assert!(
        text.contains("controlled 95 % radius, metres (bins of 100): p99 none"),
        "{text}"
    );
}

/// A track `lat_deg` north and `lon_deg` east (negative west), still at 5,000 ft with
/// the 95 % radius `r95_m` metres.
fn high_at(address: u32, lat_deg: f64, lon_deg: f64, r95_m: u32) -> ObservedTrack {
    // A longitude past the line is the same longitude the other side of it.
    let lon_deg = if lon_deg > 180.0 {
        lon_deg - 360.0
    } else if lon_deg < -180.0 {
        lon_deg + 360.0
    } else {
        lon_deg
    };
    let mut t = track(
        address,
        (lat_deg * 1.0e7).round() as i32,
        (lon_deg * 1.0e7).round() as i32,
        5_000,
    );
    t.r95_mm = r95_m * 1_000;
    t
}

// The totals add what each frame counted, the over-cap counts and the neighbours marked among them.
// REQ: OA-DSP-134
#[test]
fn the_totals_add_the_over_cap_and_skipped_neighbour_counts_of_every_frame() {
    let mut s = MciSession::new(&config(), 0);
    let mut huge = at(1, 0, 5_000);
    huge.r95_mm = 999_000_000;
    let wide = [huge, radius_at(2, 500_000.0, 50)];
    let skipped = [at(1, 0, 5_000), radius_at(2, 5_100.0, 50)];
    for _ in 0..2 {
        let f = run(&mut s, &wide, &[0, 0], &[1]);
        assert_eq!(
            (
                f.over_cap_judged,
                f.over_cap_alerts,
                f.over_cap_extra_alerts
            ),
            (1, 1, 1)
        );
        let f = run(&mut s, &skipped, &[O_RADAR_DISAGREES, 0], &[1]);
        assert_eq!(f.skipped_neighbour_marks, 1);
    }
    let t = s.totals();
    assert_eq!(
        (
            t.over_cap_judged,
            t.over_cap_alerts,
            t.over_cap_extra_alerts,
            t.skipped_neighbour_marks
        ),
        (2, 2, 2, 2)
    );
}

// The budget goes to the track with the most targets in its band, by the number in it and not by
// where the band lies in the list sorted by latitude.
// REQ: OA-DSP-134
#[test]
fn the_budget_orders_the_tracks_by_the_size_of_their_band_and_not_its_place_in_the_list() {
    use oa_terminal_aids::mci::Reason::PairBudget;
    // Track 1 in the south with three targets near it, track 2 200 km north with two: the targets
    // sorted by latitude put the band of track 2 at 3 to 5, which a sum of its ends would rank first.
    let mut tracks = vec![at(1, 0, 5_000), radius_at(2, 200_000.0, 50)];
    tracks.extend((0..3).map(|i| radius_at(300 + i, 1_000.0 + 100.0 * f64::from(i), 50)));
    tracks.extend((0..2).map(|i| radius_at(400 + i, 201_000.0 + 100.0 * f64::from(i), 50)));
    let flags = vec![0; tracks.len()];
    let mut s = MciSession::new(&config(), 0);
    s.set_pair_budget(3);
    let f = run(&mut s, &tracks, &flags, &[1, 2]);
    assert!(f.budget_hit);
    assert_eq!(f.alerts.len(), 3);
    assert!(f.alerts.iter().all(|a| a.controlled == 1), "{:?}", f.alerts);
    assert_eq!(f.controlled.count(PairBudget), 1);
}

// The rejection before the trigonometry drops every target the exact test would drop, and only
// those: the calls of the plane's offsets are exactly the targets in the band that the longitude
// bound lets through. Each frame has a target far along the latitude (and east, and across the
// line) that must cost no call.
// REQ: OA-DSP-134
#[test]
fn the_rejections_before_the_offsets_cost_a_call_only_for_the_targets_that_can_be_in_reach() {
    use oa_terminal_aids::mci::Reason::PositionOutOfRange;
    let calls = |s: &mut MciSession, tracks: &[ObservedTrack], flags: &[u16]| {
        crate::mci_session::OFFSET_CALLS.with(|n| n.set(0));
        let planned: Vec<u32> = vec![1];
        let f = run(s, tracks, flags, &planned);
        (crate::mci_session::OFFSET_CALLS.with(|n| n.get()), f)
    };
    // A judged track: one target near, one 333 km east in the band, one 200 km north and one south
    // (out of the band): one call.
    let tracks = [
        at(1, 0, 5_000),
        radius_at(2, 1_000.0, 50),
        track(3, 413_000_000, -830_000_000, 5_000),
        radius_at(4, 200_000.0, 50),
        radius_at(5, -200_000.0, 50),
    ];
    let mut s = MciSession::new(&config(), 0);
    let (n, f) = calls(&mut s, &tracks, &[0; 5]);
    assert_eq!((n, f.pairs_formed), (1, 1));
    // The same track not judged: its neighbours are looked for, one call and one mark.
    let (n, f) = calls(&mut s, &tracks, &[O_RADAR_DISAGREES, 0, 0, 0, 0]);
    assert_eq!((n, f.skipped_neighbour_marks), (1, 1));
    // A radius that makes the reach longer than the solver's range: the targets in the part past
    // it are marked, and the work is the targets the bound lets through, here three in judging (two
    // refused by the exact test) and three in marking. 18 degrees east at 60 N is 1,000,755 m, past
    // the range and inside the reach; 40 degrees is past the reach.
    for (c_lon, sign) in [(30.0, 1.0), (179.0, 1.0), (-179.0, -1.0)] {
        let tracks = [
            high_at(1, 60.0, c_lon, 999_000),
            high_at(2, 60.0, c_lon + sign * 4.0, 50),
            high_at(3, 60.0, c_lon + sign * 18.0, 50),
            high_at(4, 60.0, c_lon + sign * 40.0, 50),
            high_at(5, 72.0, c_lon, 50),
            high_at(6, 48.0, c_lon, 50),
            // 4 m past the reach: the bound lets it through (it is a bound), the exact test does not.
            high_at(7, 60.0, c_lon + sign * 18.06, 50),
        ];
        let mut s = MciSession::new(&config(), 0);
        let (n, f) = calls(&mut s, &tracks, &[0; 7]);
        assert_eq!(n, 6, "{c_lon}");
        assert_eq!(f.pairs_formed, 1, "{c_lon}");
        assert_eq!(f.untracked.count(PositionOutOfRange), 1, "{c_lon}");
        // The one in range is inside the alert of the huge radius, the one past the range is not
        // judged, and the three beyond the reach are clear.
        assert_eq!(f.untracked.inside + f.untracked.entering, 1, "{c_lon}");
        assert_eq!(f.untracked.clear, 4, "{c_lon}");
    }
}

/// One frame of two controlled tracks, each with an untracked target that comes near and goes.
fn passing_frame(s: &mut MciSession, second: i32) -> crate::mci_session::MciFrame {
    let near = |from: i32, to: i32| {
        if (from..to).contains(&second) {
            0
        } else {
            3_000_000
        }
    };
    let tracks = [
        at(1, 0, 5_000),
        at(2, near(5, 40) + 50_000, 5_200),
        at(3, 10_000_000, 5_000),
        at(4, 10_050_000 + near(30, 60), 5_000),
    ];
    run(s, &tracks, &[0; 4], &[1, 3])
}

fn state_bytes(s: &MciSession) -> Vec<u8> {
    let mut enc = oa_field_codec::Enc::new();
    s.encode(&mut enc);
    enc.bytes
}

// Derivation: at 20 s the first untracked target is near its controlled track, so a pair is in
// alert in the frame before. The 60 frames after it see that pair end and a second begin and end:
// read back, the same frames, and no episode counted twice.
// REQ: OA-REG-153
#[test]
fn the_intruder_alert_read_back_counts_in_sixty_frames_what_the_written_one_does() {
    use oa_field_codec::{CodecError, Dec};
    let mut s = MciSession::new(&config(), 8);
    for second in 1..=20 {
        passing_frame(&mut s, second);
    }
    assert_eq!(s.totals().episodes, 1);
    let written = state_bytes(&s);
    let mut back = MciSession::new(&config(), 8);
    let mut dec = Dec::new(&written);
    back.decode(&mut dec).unwrap();
    dec.finish().unwrap();
    assert!(state_bytes(&back) == written);
    for second in 21..=80 {
        let frame = passing_frame(&mut s, second);
        assert_eq!(passing_frame(&mut back, second), frame, "{second} s");
        assert_eq!(back.totals(), s.totals(), "{second} s");
    }
    assert_eq!(s.totals().episodes, 2);
    assert!(state_bytes(&back) == state_bytes(&s));
    // More pairs than the bytes hold, and a byte short.
    let mut bad = written.clone();
    bad[7] = 1;
    let refused = back.decode(&mut Dec::new(&bad));
    assert_eq!(refused, Err(CodecError::BadValue("mci.previous")));
    let cut = written.len() - 1;
    let refused = back.decode(&mut Dec::new(&written[..cut]));
    assert_eq!(refused, Err(CodecError::Truncated));
}
