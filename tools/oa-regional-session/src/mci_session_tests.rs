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
    s.evaluate_rows(true, tracks, flags, planned);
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
        (format!("{all}base_ft 0\n"), "line 5: base_ft is repeated"),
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
    let mut s = MciSession::new(&config());
    // 0.01 degree is about 1,110 m: inside 5,000 m, and 4,000 ft above 5,000 ft is outside 1,000 ft.
    let tracks = [
        at(1, 0, 5_000),
        at(2, 100_000, 5_500),
        at(3, 100_000, 9_000),
    ];
    let f = run(&mut s, &tracks, &[0, 0, 0], &[1]);
    assert_eq!((f.controlled, f.pairs), (1, 2));
    assert_eq!(f.alerts.len(), 1);
    let a = f.alerts[0];
    assert_eq!((a.controlled, a.untracked, a.state), (1, 2, State::Inside));
    assert_eq!((f.untracked.inside, f.untracked.clear), (1, 1));
}

// REQ: OA-DSP-134
#[test]
fn a_pair_that_will_lose_separation_is_entering_with_its_time() {
    let mut s = MciSession::new(&config());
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
    let mut s = MciSession::new(&config());
    let tracks = [at(1, 0, 500), at(2, 10_000, 1_000), at(3, 10_000, 1_001)];
    let f = run(&mut s, &tracks, &[0, 0, 0], &[1]);
    // Track 1 is controlled below the base and still judged; 2 is at the base (not judged); 3 is
    // a foot above it and 501 ft above track 1, inside the 1,000 ft limit.
    assert_eq!(f.untracked.count(Reason::BelowBase), 1);
    assert_eq!((f.controlled, f.untracked.inside), (1, 1));
}

// REQ: OA-DSP-134
#[test]
fn every_target_not_judged_is_counted_by_its_reason() {
    let mut s = MciSession::new(&config());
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
    let mut s = MciSession::new(&config());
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

// REQ: OA-DSP-134
#[test]
fn a_track_nobody_trusts_is_counted_by_the_tracker_flag_and_not_judged() {
    let mut s = MciSession::new(&config());
    for flag in [O_COAST, O_UNCERTAIN, O_MOVE_UNCONFIRMED, O_RADAR_DISAGREES] {
        let f = run(
            &mut s,
            &[at(1, 0, 5_000), at(2, 10_000, 5_000)],
            &[0, flag],
            &[1],
        );
        assert_eq!((f.unreliable, f.pairs, f.alerts.len()), (1, 0, 0), "{flag}");
    }
    let f = run(&mut s, &[at(1, 0, 5_000), at(2, 10_000, 5_000)], &[0], &[1]);
    assert_eq!((f.flags_unknown, f.alerts.len()), (1, 0));
}

// REQ: OA-DSP-134
#[test]
fn episodes_count_a_pair_newly_in_alert_and_the_cap_is_counted() {
    let mut s = MciSession::new(&config());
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
    let mut s = MciSession::new(&config());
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
    assert!(text.contains("pairs predicted 0"), "{text}");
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
