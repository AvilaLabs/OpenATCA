//! The in-trail wake check and its cue in the session (OA-DSP-155 to OA-DSP-158): the config
//! file's every refusal, the required distance and the states at, just under and just over each
//! bound, each reason a pair is not checked, the order of aircraft, an aircraft leaving a region,
//! two finals, the capacity, the status row and the alert log.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::surveillance::ObservedTrack;
use crate::wake_session::table_sha256;
use crate::wake_session::{
    binding_leader, cue_state, cue_state_held, not_checked_name, parse_config, push_log,
    tenths_nm_floor, tenths_nm_round, trail_refusal_name, Ahead, Basis, Binding, EndReason, Member,
    NotChecked, OpenAlertForTests, Tally, WakeConfig, WakeCue, WakeEvent, WakeFrame, WakeLogEntry,
    WakeSession, EMPTY_MEMBER, MAX_CUES, MAX_FINALS, MAX_LOG, MIN_MARGIN_M, NOT_CHECKED, RELEASE_M,
};
use oa_display::core::wake_cue::CueState;
use oa_runway::plane::{plane_new, to_geo, to_local, Geo, Local};
use oa_terminal_aids::crda;
use oa_terminal_aids::in_trail;
use oa_track_core::{to_e7, NONE_I32, O_COAST, O_MOVE_UNCONFIRMED, O_RADAR_DISAGREES, O_UNCERTAIN};

/// Two finals on a 270 degree course (flying west), each 19 km long and 500 m either side, 1.1 km
/// apart; the caution margin is 926 m (0.5 NM).
pub(crate) const GOOD: &str = "\
# two parallel finals; the courses are degrees TRUE in thousandths
caution_margin_m 926
final 28R lat_e7=419000000 lon_e7=-879000000 course_mdeg=270000 length_m=19000 half_width_m=500 floor_ft=0 ceiling_ft=10000

final 28L lat_e7=419100000 lon_e7=-879000000 course_mdeg=270000 length_m=19000 half_width_m=500 floor_ft=0 ceiling_ft=10000
";

const A388: [u8; 4] = *b"A388";
const B744: [u8; 4] = *b"B744";
const B738: [u8; 4] = *b"B738";
const C172: [u8; 4] = *b"C172";
const NONE: [u8; 4] = [0; 4];
/// A designator the order does not list, and one it lists with no CWT (UK-010).
const ZZZZ: [u8; 4] = *b"ZZZZ";
const AG1: [u8; 4] = *b"AG1\0";

/// A388 behind nothing, then B738: category A leader, F follower, 7.0 NM.
const A_F_M: f64 = 12_964.0;
/// B744 (B) then B738 (F), 5.0 NM; B744 then B744, 3.0 NM; B738 (F) then C172 (I), 4.0 NM.
const B_F_M: f64 = 9_260.0;
const B_B_M: f64 = 5_556.0;
const F_I_M: f64 = 7_408.0;
const MARGIN_M: f64 = 926.0;

fn config() -> WakeConfig {
    parse_config(GOOD.as_bytes()).unwrap()
}

fn session() -> Box<WakeSession> {
    WakeSession::new(&config(), 16).unwrap()
}

fn refusal(text: &str) -> String {
    parse_config(text.as_bytes()).unwrap_err()
}

/// The position `distance_m` back from a final's threshold and `lateral_m` right of its course,
/// on the first final (28R) or the second (28L), in 1e-7 degrees.
fn place(final_index: usize, distance_m: f64, lateral_m: f64) -> (i32, i32) {
    let lat = if final_index == 0 { 41.9 } else { 41.91 };
    let plane = plane_new(lat, -87.9).unwrap();
    // The course is 270 degrees: east is back along the final and right of the course is north.
    let geo = to_geo(
        &plane,
        Local {
            east_m: distance_m,
            north_m: lateral_m,
        },
    )
    .unwrap();
    (to_e7(geo.lat_deg).unwrap(), to_e7(geo.lon_deg).unwrap())
}

fn track(address: u32, final_index: usize, distance_m: f64, altitude_ft: i32) -> ObservedTrack {
    let (lat_e7, lon_e7) = place(final_index, distance_m, 0.0);
    ObservedTrack {
        state_ns: 0,
        newest_source_ns: 0,
        address,
        lat_e7,
        lon_e7,
        altitude_ft,
        vertical_rate_fpm: 0,
        // A velocity, though too slow for any prediction: exactly zero is no velocity (OA-DSP-171).
        east_mmps: -1,
        north_mmps: 0,
        r95_mm: 0,
    }
}

/// The distance back from 28R's threshold and the lateral offset of a position, metres.
fn frame_of(lat_e7: i32, lon_e7: i32) -> (f64, f64) {
    let plane = plane_new(41.9, -87.9).unwrap();
    let local = to_local(
        &plane,
        Geo {
            lat_deg: f64::from(lat_e7) / 1e7,
            lon_deg: f64::from(lon_e7) / 1e7,
        },
    )
    .unwrap();
    (local.east_m, local.north_m)
}

fn types(list: &[(u32, [u8; 4])]) -> Vec<(u32, [u8; 4])> {
    let mut v = list.to_vec();
    v.sort_unstable();
    v
}

/// One frame at `time_ns` with every track flagged good.
fn run(
    s: &mut WakeSession,
    time_ns: i64,
    tracks: &[ObservedTrack],
    list: &[(u32, [u8; 4])],
) -> WakeFrame {
    let flags = vec![0u16; tracks.len()];
    s.evaluate_rows(time_ns, true, tracks, &flags, &types(list));
    s.frame().clone()
}

/// [`run`] with the frame's ground column.
fn run_grounded(
    s: &mut WakeSession,
    time_ns: i64,
    tracks: &[ObservedTrack],
    ground: &[u8],
    list: &[(u32, [u8; 4])],
) -> WakeFrame {
    let flags = vec![0u16; tracks.len()];
    s.evaluate_rows_with_ground(time_ns, true, (tracks, &flags, ground), &types(list));
    s.frame().clone()
}

fn one_hot(frame: &WakeFrame, why: NotChecked, count: u32) {
    for other in NOT_CHECKED {
        let want = if other == why { count } else { 0 };
        let at = NOT_CHECKED.iter().position(|w| *w == other).unwrap();
        assert_eq!(frame.not_checked[at], want, "{:?} when {:?}", other, why);
    }
    assert_eq!(frame.not_drawn(), count);
}

// REQ: OA-DSP-155
#[test]
fn the_config_is_read_exactly_and_its_digest_is_the_files() {
    let c = config();
    assert_eq!(c.sha256(), oa_sha256::sha256(GOOD.as_bytes()));
    assert_eq!(c.margin_m(), 926);
    assert_eq!(c.finals().len(), 2);
    let first = &c.finals()[0];
    assert_eq!(&first.name, b"28R\0\0\0\0\0");
    assert_eq!(first.lat_e7, 419_000_000);
    assert_eq!(first.lon_e7, -879_000_000);
    assert_eq!(first.course_mdeg, 270_000);
    assert_eq!(first.length_m, 19_000);
    assert_eq!(first.half_width_m, 500);
    assert_eq!((first.floor_ft, first.ceiling_ft), (0, 10_000));
    assert_eq!(&c.finals()[1].name, b"28L\0\0\0\0\0");
    assert_eq!(c.finals()[1].lat_e7, 419_100_000);
    // One changed byte is another digest, and the same bytes the same one.
    let other = GOOD.replace(
        "length_m=19000 half_width_m=500 floor_ft=0 ceiling_ft=10000\n\n",
        "length_m=19001 half_width_m=500 floor_ft=0 ceiling_ft=10000\n\n",
    );
    assert_ne!(parse_config(other.as_bytes()).unwrap().sha256(), c.sha256());
    assert_eq!(config(), c);
    let text = WakeSession::settings_text(&c);
    assert!(text.starts_with(&format!(
        "wake_config_sha256\t{}\nwake_caution_margin_m\t926\nwake_finals\t2\nwake_final_1\t28R lat_e7=419000000 ",
        oa_sha256::to_hex(&c.sha256())
    )));
    assert!(text.contains(
        "course_mdeg=270000 (true) length_m=19000 half_width_m=500 floor_ft=0 ceiling_ft=10000 (pressure altitude)\nwake_final_2\t28L "
    ));
}

const A: &str = "final A lat_e7=1 lon_e7=2 course_mdeg=3 length_m=4 half_width_m=5 floor_ft=-2000 ceiling_ft=60000";

// REQ: OA-DSP-155
#[test]
fn every_kind_of_bad_line_is_refused_with_its_number() {
    let cases: Vec<(String, &str)> = vec![
        (format!("caution_margin_m 200\n{A}\nrunway 5\n"), "wake config line 3: not caution_margin_m"),
        (format!("{A}\n"), "wake config line 1: final before caution_margin_m; give the margin first"),
        (format!("caution_margin_m 200\ncaution_margin_m 200\n{A}\n"), "wake config line 2: caution_margin_m is repeated; give it once"),
        (format!("caution_margin_m 200\n{A}\ncaution_margin_m 200\n"), "wake config line 3: caution_margin_m is repeated; give it once"),
        (format!("caution_margin_m 200\n{A}\n{A}\n"), "wake config line 3: final A is repeated; name each final once"),
        ("caution_margin_m\n".to_owned(), "wake config line 1: not caution_margin_m"),
        ("caution_margin_m 9 9\n".to_owned(), "wake config line 1: not caution_margin_m"),
        (format!("caution_margin_m 0\n{A}\n"), "wake config line 1: caution_margin_m 0 is not a whole number of metres from 186 to 20000"),
        (format!("caution_margin_m 20001\n{A}\n"), "wake config line 1: caution_margin_m 20001 is not a whole number of metres from 186 to 20000"),
        (format!("caution_margin_m +9\n{A}\n"), "wake config line 1: caution_margin_m +9 is not a whole number"),
        (format!("caution_margin_m 9.5\n{A}\n"), "wake config line 1: caution_margin_m 9.5 is not a whole number"),
        (format!("caution_margin_m -9\n{A}\n"), "wake config line 1: caution_margin_m -9 is not a whole number"),
        ("caution_margin_m 200\nfinal\n".to_owned(), "wake config line 2: approach has no name"),
        ("caution_margin_m 200\nfinal a\n".to_owned(), "wake config line 2: a is not one to eight capital"),
        ("caution_margin_m 200\nfinal A\n".to_owned(), "wake config line 2: lat_e7= is missing"),
        ("caution_margin_m 200\nfinal A lon_e7=2\n".to_owned(), "wake config line 2: expected lat_e7=NUMBER, found lon_e7=2"),
        ("caution_margin_m 200\nfinal A lat_e7=1 lon_e7=2 course_mdeg=360000 length_m=4 half_width_m=5 floor_ft=0 ceiling_ft=9\n".to_owned(), "wake config line 2: course_mdeg=360000 is outside 0 to 359999"),
        ("caution_margin_m 200\nfinal A lat_e7=1 lon_e7=2 course_mdeg=3 length_m=20001 half_width_m=5 floor_ft=0 ceiling_ft=9\n".to_owned(), "wake config line 2: length_m=20001 is outside 1 to 20000"),
        ("caution_margin_m 200\nfinal A lat_e7=1 lon_e7=2 course_mdeg=3 length_m=4 half_width_m=0 floor_ft=0 ceiling_ft=9\n".to_owned(), "wake config line 2: half_width_m=0 is outside 1 to 20000"),
        ("caution_margin_m 200\nfinal A lat_e7=1 lon_e7=2 course_mdeg=3 length_m=4 half_width_m=5 floor_ft=100 ceiling_ft=100\n".to_owned(), "wake config line 2: floor_ft=100 is not below ceiling_ft=100; give a floor below the ceiling"),
        (format!("caution_margin_m 200\n{A} extra=1\n"), "wake config line 2: approach has more than"),
        ("caution_margin_m 200\n".to_owned(), "wake config names no final; add a final and start again"),
        ("# nothing\n\n".to_owned(), "wake config has no caution_margin_m; add it and start again"),
        (String::new(), "wake config has no caution_margin_m; add it and start again"),
        ("caution_margin_m 200\nfinal A lat_e7=1 lon_e7=2 course_mdeg=3 length_m=4 half_width_m=5 floor_ft=0 ceiling_ft=9\nmode tie\n".to_owned(), "wake config line 3: not caution_margin_m"),
    ];
    for (text, want) in &cases {
        let got = refusal(text);
        assert!(got.contains(want), "{text:?}: got {got:?}, want {want:?}");
    }
    // Not UTF-8: the line of the bad byte.
    let mut bytes = b"caution_margin_m 200\n".to_vec();
    bytes.extend_from_slice(b"final \xff\n");
    assert_eq!(
        parse_config(&bytes).unwrap_err(),
        "wake config line 2: not UTF-8"
    );
    // The size limit is the CRDA config's: 4096 bytes are read, 4097 refused.
    let pad = |n: usize| format!("{A}\n# {}\n", "x".repeat(n));
    let base = format!("caution_margin_m 200\n{}", pad(0));
    let fill = 4096 - base.len();
    let at_limit = format!("caution_margin_m 200\n{}", pad(fill));
    assert_eq!(at_limit.len(), 4096);
    assert!(parse_config(at_limit.as_bytes()).is_ok());
    let over = format!("caution_margin_m 200\n{}", pad(fill + 1));
    assert_eq!(
        refusal(&over),
        "wake config is 4097 bytes, over the 4096 allowed; shorten the file and start again"
    );
}

// REQ: OA-DSP-155
#[test]
fn eight_finals_are_read_and_a_ninth_is_refused_and_the_margin_bounds_are_inclusive() {
    let finals = |n: usize| {
        let mut text = String::from("caution_margin_m 200\n");
        for i in 0..n {
            text.push_str(&format!("final F{i} lat_e7=1 lon_e7=2 course_mdeg=3 length_m=4 half_width_m=5 floor_ft=0 ceiling_ft=9\n"));
        }
        text
    };
    assert_eq!(
        parse_config(finals(MAX_FINALS).as_bytes())
            .unwrap()
            .finals()
            .len(),
        8
    );
    assert!(refusal(&finals(MAX_FINALS + 1))
        .contains("wake config line 10: more than 8 finals; remove finals"));
    assert_eq!(
        parse_config(format!("caution_margin_m 20000\n{A}\n").as_bytes())
            .unwrap()
            .margin_m(),
        20_000
    );
    // The least a config may state is the least whole number of metres not under the release
    // margin (185.2 m): 186 is read, 185 is refused, so that the release bound of an alert lies
    // under the caution bound.
    assert_eq!(MIN_MARGIN_M, 186);
    assert!(f64::from(MIN_MARGIN_M) >= RELEASE_M && f64::from(MIN_MARGIN_M - 1) < RELEASE_M);
    assert_eq!(
        parse_config(format!("caution_margin_m 186\n{A}\n").as_bytes())
            .unwrap()
            .margin_m(),
        186
    );
    let under = refusal(&format!("caution_margin_m 185\n{A}\n"));
    assert_eq!(
        under,
        "wake config line 1: caution_margin_m 185 is not a whole number of metres from 186 to 20000"
    );
    for margin in [1, 100, 184] {
        assert!(refusal(&format!("caution_margin_m {margin}\n{A}\n"))
            .contains("is not a whole number of metres from 186 to 20000"));
    }
    // A comment line and blank lines are skipped, and the numbers of later lines count them.
    let text = format!("# one\n\ncaution_margin_m 200\n\n# two\n{A}\nbad\n");
    assert!(refusal(&text).contains("wake config line 7:"));
}

// REQ: OA-DSP-155
#[test]
fn a_final_that_does_not_fit_its_plane_is_refused_and_the_digest_is_checked_by_name() {
    let long = GOOD.replace("length_m=19000", "length_m=20000");
    let error = WakeSession::new(&parse_config(long.as_bytes()).unwrap(), 0)
        .err()
        .unwrap();
    assert!(error.contains("wake final 1 (28R) reaches "), "{error}");
    assert!(
        error.contains("past the plane's 20000 m; shorten the final"),
        "{error}"
    );
    // 19,999 m long and 1 m either side reaches 19,999.00005 m: inside.
    let edge = GOOD.replace(
        "length_m=19000 half_width_m=500",
        "length_m=19999 half_width_m=1",
    );
    assert!(WakeSession::new(&parse_config(edge.as_bytes()).unwrap(), 0).is_ok());
    let wide = GOOD.replace(
        "length_m=19000 half_width_m=500",
        "length_m=1 half_width_m=20000",
    );
    assert!(WakeSession::new(&parse_config(wide.as_bytes()).unwrap(), 0).is_err());
    let s = session();
    assert_eq!(s.config_sha256(), config().sha256());
    assert!(s.check_config(&config().sha256(), &table_sha256()).is_ok());
    let other = [0x5A; 32];
    let error = s.check_config(&other, &table_sha256()).unwrap_err();
    assert_eq!(
        error,
        format!(
            "wake config {} is not the one the log was written under, {}; start with the config the log was written under",
            oa_sha256::to_hex(&config().sha256()),
            oa_sha256::to_hex(&other)
        )
    );
}

// REQ: OA-DSP-157
#[test]
fn the_state_is_decided_at_each_bound_exactly() {
    // Required 7,000 m with a 926 m margin: alert under 7,000, caution from 7,000 to under 7,926,
    // normal from 7,926. Reaching a bound is not under it.
    let at = |gap: f64| cue_state(gap, 7_000.0, 926.0);
    assert_eq!(at(0.0), CueState::Alert);
    assert_eq!(at(6_999.999), CueState::Alert);
    assert_eq!(at(7_000.0), CueState::Caution);
    assert_eq!(at(7_000.001), CueState::Caution);
    assert_eq!(at(7_925.999), CueState::Caution);
    assert_eq!(at(7_926.0), CueState::Normal);
    assert_eq!(at(7_926.001), CueState::Normal);
    assert_eq!(at(50_000.0), CueState::Normal);
    // The margin and the requirement each move their own bound.
    assert_eq!(cue_state(10.0, 10.0, 0.0), CueState::Normal);
    assert_eq!(cue_state(9.0, 10.0, 0.0), CueState::Alert);
    assert_eq!(cue_state(10.0, 10.0, 1.0), CueState::Caution);
    assert_eq!(cue_state(11.0, 10.0, 1.0), CueState::Normal);
}

// REQ: OA-DSP-157
#[test]
fn the_figures_are_tenths_rounded_down_for_the_gap_and_to_the_nearest_for_the_requirement() {
    // 1 NM is 1,852 m, so a tenth is 185.2 m; the gap is floored so that it never reads as the
    // requirement while it is short of it.
    for (metres, floor, round) in [
        (0.0, 0, 0),
        (-5.0, 0, 0),
        (92.5, 0, 0),
        (92.6, 0, 1),
        (185.19, 0, 1),
        (185.2, 1, 1),
        (1_851.9, 9, 10),
        (1_852.0, 10, 10),
        (3_703.9, 19, 20),
        (3_704.0, 20, 20),
        (3_704.1, 20, 20),
        (6_482.0, 35, 35),
        (7_408.0, 40, 40),
        (12_964.0, 70, 70),
        (1.0e9, 65_535, 65_535),
        (f64::NAN, 0, 0),
        (-5.0, 0, 0),
        (f64::INFINITY, 65_535, 65_535),
        (f64::NEG_INFINITY, 0, 0),
        (12_200_000.0, 65_535, 65_535),
    ] {
        assert_eq!(tenths_nm_floor(metres), floor, "floor {metres}");
        assert_eq!(tenths_nm_round(metres), round, "round {metres}");
    }
    // 6,481 m is 34.99 tenths: shown as 3.4 against a requirement of 3.5.
    assert_eq!(tenths_nm_floor(6_481.0), 34);
}

/// The one pair of a frame: a leader at 3,000 m on 28R and a follower `gap` behind it.
fn pair(types_of: [([u8; 4], [u8; 4]); 1], gap: f64) -> (Vec<ObservedTrack>, Vec<(u32, [u8; 4])>) {
    let (leader, follower) = types_of[0];
    (
        vec![
            track(0xA0_0002, 0, 500.0 + gap, 3_000),
            track(0xA0_0001, 0, 500.0, 3_000),
        ],
        vec![(0xA0_0001, leader), (0xA0_0002, follower)],
    )
}

// REQ: OA-DSP-157, OA-DSP-156
#[test]
fn the_required_distance_and_each_state_at_just_under_just_over() {
    for (gap_from_required, state) in [
        (-1.0, CueState::Alert),
        (-0.5, CueState::Alert),
        (0.5, CueState::Caution),
        (1.0, CueState::Caution),
        (MARGIN_M - 1.0, CueState::Caution),
        (MARGIN_M - 0.5, CueState::Caution),
        (MARGIN_M + 0.5, CueState::Normal),
        (MARGIN_M + 1.0, CueState::Normal),
        (5_000.0, CueState::Normal),
    ] {
        let mut s = session();
        let (tracks, list) = pair([(A388, B738)], A_F_M + gap_from_required);
        let frame = run(&mut s, 1, &tracks, &list);
        assert_eq!(frame.cues.len(), 1, "{gap_from_required}");
        let cue = frame.cues[0];
        assert_eq!(cue.state, state, "{gap_from_required}");
        assert_eq!(
            (cue.follower, cue.leader, cue.final_index),
            (0xA0_0002, 0xA0_0001, 0)
        );
        // The table's 7.0 NM, exactly.
        assert_eq!(cue.required_m, A_F_M);
        assert!(
            (cue.gap_m - (A_F_M + gap_from_required)).abs() < 0.05,
            "{}",
            cue.gap_m
        );
        assert_eq!(
            (cue.from_lat_e7, cue.from_lon_e7),
            (tracks[0].lat_e7, tracks[0].lon_e7)
        );
        // The far end is the required distance ahead of the follower, on its own offset.
        let (d_end, l_end) = frame_of(cue.to_lat_e7, cue.to_lon_e7);
        let (d_from, l_from) = frame_of(cue.from_lat_e7, cue.from_lon_e7);
        assert!((d_from - d_end - A_F_M).abs() < 0.05, "{d_from} {d_end}");
        assert!((l_end - l_from).abs() < 0.05);
        assert_eq!(frame.not_drawn(), 0);
        assert_eq!(frame.strip_text(0), None);
    }
}

// The cue's far end keeps the follower's lateral offset and goes past the threshold when the
// requirement is longer than the distance to it.
// REQ: OA-DSP-157
#[test]
fn the_far_end_keeps_the_lateral_offset_and_may_pass_the_threshold() {
    let mut s = session();
    let (lat_e7, lon_e7) = place(0, 4_000.0, 120.0);
    let mut follower = track(0xA0_0002, 0, 4_000.0, 3_000);
    follower.lat_e7 = lat_e7;
    follower.lon_e7 = lon_e7;
    let leader = track(0xA0_0001, 0, 1_000.0, 3_000);
    let frame = run(
        &mut s,
        1,
        &[follower, leader],
        &[(0xA0_0001, A388), (0xA0_0002, B738)],
    );
    let cue = frame.cues[0];
    assert_eq!(cue.state, CueState::Alert);
    let (d_end, l_end) = frame_of(cue.to_lat_e7, cue.to_lon_e7);
    // 4,000 less 12,964 m is 8,964 m past the threshold.
    assert!((d_end - (4_000.0 - A_F_M)).abs() < 0.05, "{d_end}");
    assert!((l_end - 120.0).abs() < 0.05, "{l_end}");
}

// Each aircraft is compared with every aircraft ahead of it, whatever the input order. The A388
// two ahead of the last needs 7.0 NM and has 15,216 m (a margin of 2,252 m), the B744 next ahead
// 5.0 NM and has 9,760 m (500 m): the B744 binds.
// REQ: OA-DSP-156
#[test]
fn each_follower_is_held_to_its_binding_leader_and_the_input_order_does_not_matter() {
    let list = [(1, A388), (2, B744), (3, B738)];
    let a = track(1, 0, 3_000.0, 3_000);
    let b = track(2, 0, 3_000.0 + B_B_M - 100.0, 3_000);
    let c = track(3, 0, 3_000.0 + B_B_M - 100.0 + B_F_M + 500.0, 3_000);
    let reference = {
        let mut s = session();
        run(&mut s, 1, &[a, b, c], &list)
    };
    assert_eq!(reference.cues.len(), 2);
    for order in [[c, b, a], [b, a, c], [c, a, b]] {
        let mut s = session();
        assert_eq!(run(&mut s, 1, &order, &list), reference);
    }
    let first = reference.cues[0];
    assert_eq!((first.leader, first.follower), (1, 2));
    // A388 then B744 is 5.0 NM, and the gap is 5,456 m: an alert.
    assert_eq!(first.required_m, B_F_M);
    assert_eq!(first.state, CueState::Alert);
    let second = reference.cues[1];
    assert_eq!((second.leader, second.follower), (2, 3));
    // B744 then B738 is 5.0 NM, not the 7.0 NM an A388 two ahead would give: 9,760 m is a caution
    // against 9,260 m plus the margin 926 m.
    assert_eq!(second.required_m, B_F_M);
    assert_eq!(second.state, CueState::Caution);
    assert_eq!(reference.not_drawn(), 0);
}

/// Two aircraft with the given types, the follower 100 m behind a leader at 3,000 m, and what the
/// frame counted.
fn reasons(leader: Option<[u8; 4]>, follower: Option<[u8; 4]>) -> WakeFrame {
    let mut s = session();
    let tracks = [track(2, 0, 3_100.0, 3_000), track(1, 0, 3_000.0, 3_000)];
    let mut list = Vec::new();
    if let Some(t) = leader {
        list.push((1, t));
    }
    if let Some(t) = follower {
        list.push((2, t));
    }
    run(&mut s, 1, &tracks, &list)
}

// Each pair that cannot be checked is counted under exactly one reason and gets no cue, and an
// aircraft with no known type is never read as small.
// REQ: OA-DSP-156
#[test]
fn each_reason_a_pair_is_not_checked_is_counted_once() {
    // A flight with no type, a flight with the zero type and no flight at all are the same.
    for (leader, follower) in [
        (Some(A388), None),
        (Some(A388), Some(NONE)),
        (None, Some(B738)),
        (Some(NONE), Some(B738)),
        (None, None),
        // One with no type and the other not in the table is no type, not the table's.
        (Some(ZZZZ), None),
        (None, Some(ZZZZ)),
        (Some(NONE), Some(AG1)),
    ] {
        let frame = reasons(leader, follower);
        assert!(frame.cues.is_empty(), "{leader:?} {follower:?}");
        one_hot(&frame, NotChecked::NoType, 1);
    }
    for (leader, follower) in [
        (Some(ZZZZ), Some(B738)),
        (Some(A388), Some(ZZZZ)),
        (Some(AG1), Some(B738)),
        (Some(A388), Some(AG1)),
        (Some(ZZZZ), Some(AG1)),
    ] {
        let frame = reasons(leader, follower);
        assert!(frame.cues.is_empty(), "{leader:?} {follower:?}");
        one_hot(&frame, NotChecked::TypeNotInTable, 1);
    }
    // Both known, and the table's cell is blank: C172 (I) and B738 (F) leaders have no minimum.
    for (leader, follower) in [
        (C172, B738),
        (C172, A388),
        (B738, B738),
        (A388, A388),
        (*b"A306", B744),
    ] {
        let frame = reasons(Some(leader), Some(follower));
        assert!(frame.cues.is_empty(), "{leader:?} {follower:?}");
        one_hot(&frame, NotChecked::NoWakeMinimum, 1);
    }
    // And the checkable ones have a cue and no count.
    for (leader, follower) in [(A388, B738), (B738, C172), (B744, B744), (*b"A306", B738)] {
        let frame = reasons(Some(leader), Some(follower));
        assert_eq!(frame.cues.len(), 1, "{leader:?} {follower:?}");
        assert_eq!(frame.not_drawn(), 0);
    }
}

// A pair is counted under its own reason, and the counts of a frame are the sum over its pairs.
// REQ: OA-DSP-156
#[test]
fn the_counts_of_a_frame_add_up_over_its_pairs() {
    let mut s = session();
    let tracks = [
        track(1, 0, 3_000.0, 3_000),
        track(2, 0, 4_000.0, 3_000),
        track(3, 0, 5_000.0, 3_000),
        track(4, 0, 6_000.0, 3_000),
        track(5, 0, 7_000.0, 3_000),
    ];
    // 1 to 2 no type, 2 to 3 no type, 3 to 4 not in the table, 4 to 5 not in the table.
    let frame = run(
        &mut s,
        1,
        &tracks,
        &[(1, ZZZZ), (3, ZZZZ), (4, B738), (5, ZZZZ)],
    );
    assert!(frame.cues.is_empty());
    assert_eq!(frame.not_checked[0], 2);
    assert_eq!(frame.not_checked[1], 2);
    assert_eq!(frame.not_drawn(), 4);
    assert_eq!(
        frame.status_text(),
        "WAKE 0 CUES, 4 NOT DRAWN NO TYPE 2 TYPE NOT IN TABLE 2"
    );
    // The same pairs with an A388 first: the same four counts, as an unchecked pair is the pair
    // of two neighbours, and the B738 behind it is held to the A388 three ahead, past the pair
    // that cannot be checked (a non-adjacent binding, counted).
    let mut s = session();
    let frame = run(
        &mut s,
        1,
        &tracks,
        &[(1, A388), (3, ZZZZ), (4, B738), (5, ZZZZ)],
    );
    assert_eq!(frame.cues.len(), 1);
    assert_eq!((frame.cues[0].leader, frame.cues[0].follower), (1, 4));
    assert_eq!((frame.not_checked[0], frame.not_checked[1]), (2, 2));
    assert_eq!(frame.not_drawn(), 4);
    assert_eq!(frame.non_adjacent, 1);
    assert_eq!(
        frame.status_text(),
        "WAKE 1 CUES, 4 NOT DRAWN NO TYPE 2 TYPE NOT IN TABLE 2 BINDING NOT ADJACENT 1 PREDICTION LEADER SLOW 1"
    );
}

// An aircraft whose position the tracker does not vouch for stays in the order and a pair holding
// it is counted under its own reason; it is never the leader of a checked pair, but the aircraft
// ahead of it still lead.
// REQ: OA-DSP-156
#[test]
fn an_untrusted_position_keeps_its_place_and_its_pairs_are_counted_by_reason() {
    let list = [(1, A388), (2, B744), (3, B738)];
    let tracks = [
        track(1, 0, 3_000.0, 3_000),
        track(2, 0, 20_000.0 - 8_000.0, 3_000),
        track(3, 0, 18_500.0, 3_000),
    ];
    for (flag, why) in [
        (O_COAST, NotChecked::Coasting),
        (O_UNCERTAIN, NotChecked::Uncertain),
        (O_MOVE_UNCONFIRMED, NotChecked::MoveUnconfirmed),
        (O_RADAR_DISAGREES, NotChecked::RadarDisagrees),
    ] {
        let mut s = session();
        let flags = [0, flag, 0];
        s.evaluate_rows(1, true, &tracks, &flags, &types(&list));
        let frame = s.frame().clone();
        // Both adjacent pairs hold the middle aircraft and are counted. The third is held to the
        // first, 15,500 m ahead of it against 12,964 m: a normal cue, past the middle one.
        assert_eq!(frame.cues.len(), 1, "{why:?}");
        assert_eq!(
            (
                frame.cues[0].leader,
                frame.cues[0].follower,
                frame.cues[0].state
            ),
            (1, 3, CueState::Normal)
        );
        assert_eq!(frame.non_adjacent, 1);
        assert_eq!(frame.not_drawn(), 2);
        let at = NOT_CHECKED.iter().position(|w| *w == why).unwrap();
        assert_eq!(frame.not_checked[at], 2, "{why:?}");
    }
    // The reason is the leader's first, then the follower's, then the table's: a coasting leader
    // with a follower of no type is coasting.
    let mut s = session();
    s.evaluate_rows(1, true, &tracks[..2], &[O_COAST, 0], &types(&[(1, A388)]));
    one_hot(s.frame(), NotChecked::Coasting, 1);
    // No flag for the track.
    let mut s = session();
    s.evaluate_rows(1, true, &tracks[..2], &[0], &types(&list));
    one_hot(s.frame(), NotChecked::FlagsUnknown, 1);
    // No altitude: inside on the map, so it is in the order and counted.
    let mut s = session();
    let mut no_alt = tracks;
    no_alt[1].altitude_ft = NONE_I32;
    let frame = run(&mut s, 1, &no_alt, &list);
    assert_eq!(frame.not_checked[8], 2);
    assert_eq!(frame.not_drawn(), 2);
}

// An aircraft inside the region that reports on the ground has landed or not left: it is not on the
// final, is left out of every pair and counted by aircraft, and the aircraft behind it is compared
// with the one that is now ahead of it. A ground state that is not known is evaluated.
// REQ: OA-CA-079
#[test]
fn an_aircraft_reporting_on_the_ground_is_left_out_of_the_order_and_counted() {
    let list = [(1, A388), (2, B744), (3, B738)];
    let tracks = [
        track(1, 0, 3_000.0, 3_000),
        track(2, 0, 3_000.0 + 7_000.0, 3_000),
        track(3, 0, 3_000.0 + A_F_M + 500.0, 3_000),
    ];
    let mut s = session();
    let frame = run(&mut s, 1, &tracks, &list);
    assert_eq!(frame.cues.len(), 2);
    assert_eq!(frame.not_drawn(), 0);
    // The middle aircraft on the ground: 3 is now behind 1 directly.
    let mut s = session();
    let frame = run_grounded(
        &mut s,
        1,
        &tracks,
        &[
            oa_ca::GROUND_UNKNOWN,
            oa_ca::ON_GROUND,
            oa_ca::GROUND_UNKNOWN,
        ],
        &list,
    );
    assert_eq!(frame.cues.len(), 1);
    assert_eq!((frame.cues[0].leader, frame.cues[0].follower), (1, 3));
    one_hot(&frame, NotChecked::OnGround, 1);
    // A ground state that is not known, or airborne, is evaluated as before.
    for ground in [oa_ca::GROUND_UNKNOWN, oa_ca::AIRBORNE] {
        let mut s = session();
        let frame = run_grounded(&mut s, 1, &tracks, &[0, ground, 0], &list);
        assert_eq!(frame.cues.len(), 2, "ground {ground}");
        assert_eq!(frame.not_drawn(), 0, "ground {ground}");
    }
}

// An aircraft that leaves the region (above the ceiling, below the floor or past the end) is no
// longer in the order: the aircraft behind it is compared with the one that is now ahead of it.
// REQ: OA-DSP-156
#[test]
fn an_aircraft_leaving_the_region_is_dropped_and_the_next_is_compared_with_the_one_ahead() {
    let list = [(1, A388), (2, B744), (3, B738)];
    let gap_13 = A_F_M + 500.0;
    // The others fly at the middle aircraft's altitude while it is inside the limits, so that the
    // vertical gate (OA-DSP-172) pairs all three and this test is of the limits alone.
    let tracks = |alt: i32, d2: f64| {
        let others = if (0..=10_000).contains(&alt) {
            alt
        } else {
            3_000
        };
        [
            track(1, 0, 3_000.0, others),
            track(2, 0, d2, alt),
            track(3, 0, 3_000.0 + gap_13, others),
        ]
    };
    let mut s = session();
    let inside = run(&mut s, 1, &tracks(3_000, 3_000.0 + 7_000.0), &list);
    assert_eq!(inside.cues.len(), 2);
    assert_eq!((inside.cues[1].leader, inside.cues[1].follower), (2, 3));
    // The altitude limits are inclusive: 0 and 10,000 ft are inside, -1 and 10,001 are not.
    for (alt, inside_region) in [(0, true), (10_000, true), (-1, false), (10_001, false)] {
        let mut s = session();
        let frame = run(&mut s, 1, &tracks(alt, 3_000.0 + 7_000.0), &list);
        if inside_region {
            assert_eq!(frame.cues.len(), 2, "{alt}");
        } else {
            assert_eq!(frame.cues.len(), 1, "{alt}");
            let cue = frame.cues[0];
            // Now 3 is behind 1 directly: 7.0 NM against the gap.
            assert_eq!((cue.leader, cue.follower), (1, 3), "{alt}");
            assert_eq!(cue.required_m, A_F_M);
            assert_eq!(cue.state, CueState::Caution);
            // The aircraft in the region and out of the band is said, by aircraft, on the row.
            assert_eq!(frame.not_drawn(), 1, "{alt}");
            one_hot(&frame, NotChecked::OutOfAltBand, 1);
            assert_eq!(
                frame.strip_text(0).as_deref(),
                Some("WAKE 1 CUES, 1 NOT DRAWN OUT OF ALT BAND 1 PREDICTION LEADER SLOW 1"),
                "{alt}"
            );
        }
    }
    // Past the end of the region (19,000 m), and outside its half-width (500 m), the same.
    for (d, lateral, inside_region) in [
        (18_990.0, 0.0, true),
        (19_010.0, 0.0, false),
        (5_000.0, 499.0, true),
        (5_000.0, 501.0, false),
        (5_000.0, -499.0, true),
        (5_000.0, -501.0, false),
        (-10.0, 0.0, false),
    ] {
        let mut s = session();
        let (lat_e7, lon_e7) = place(0, d, lateral);
        let mut mid = track(2, 0, d, 3_000);
        mid.lat_e7 = lat_e7;
        mid.lon_e7 = lon_e7;
        let frame = run(
            &mut s,
            1,
            &[
                track(1, 0, 3_000.0, 3_000),
                mid,
                track(3, 0, 3_000.0 + gap_13, 3_000),
            ],
            &list,
        );
        // The last is at 16,464 m. At 18,990 m the aircraft is behind it: 3 follows 1 (a cue) and
        // 2 follows 3 (B738 then B744 has no minimum, counted) and 1 (a cue, past the one with no
        // minimum). At 5,000 m it is between: 2 follows 1 and 3 follows 1 past it (a cue each).
        // Outside, 3 follows 1.
        let expected = match (inside_region, d > 10_000.0) {
            (true, true) => 3,
            (true, false) => 2,
            (false, _) => 1,
        };
        assert_eq!(
            frame.cues.len() + frame.not_drawn() as usize,
            expected,
            "{d} {lateral}"
        );
    }
}

// Two finals are checked on their own: an aircraft on one is never the leader of one on the other.
// REQ: OA-DSP-156
#[test]
fn two_finals_are_checked_apart() {
    let mut s = session();
    let tracks = [
        track(1, 0, 3_000.0, 3_000),
        track(2, 0, 3_000.0 + A_F_M + 100.0, 3_000),
        // 28L, 1.1 km north: a leader nearer than the first final's and a follower inside the
        // first's requirement if they were one line.
        track(3, 1, 2_000.0, 3_000),
        track(4, 1, 2_000.0 + B_F_M - 100.0, 3_000),
    ];
    let frame = run(
        &mut s,
        1,
        &tracks,
        &[(1, A388), (2, B738), (3, B744), (4, B738)],
    );
    assert_eq!(frame.cues.len(), 2);
    let on_first = frame.cues[0];
    assert_eq!(
        (on_first.final_index, on_first.leader, on_first.follower),
        (0, 1, 2)
    );
    assert_eq!(on_first.state, CueState::Caution);
    let on_second = frame.cues[1];
    assert_eq!(
        (on_second.final_index, on_second.leader, on_second.follower),
        (1, 3, 4)
    );
    assert_eq!(on_second.required_m, B_F_M);
    assert_eq!(on_second.state, CueState::Alert);
    assert_eq!(frame.not_drawn(), 0);
    // Each final has its own place: the second's near end is on its own centre line.
    let (_, l) = frame_of(on_second.from_lat_e7, on_second.from_lon_e7);
    assert!((l - 1_111.9).abs() < 5.0, "{l}");
    // An aircraft inside neither, and one at the same distance on each, are not paired.
    let mut s = session();
    let frame = run(
        &mut s,
        1,
        &[track(1, 0, 3_000.0, 3_000), track(3, 1, 9_000.0, 3_000)],
        &[(1, A388), (3, B738)],
    );
    assert!(frame.cues.is_empty());
    assert_eq!(frame.not_drawn(), 0);
}

// Sixteen aircraft are checked; a seventeenth leaves the whole final unchecked and counted by pair.
// REQ: OA-DSP-156
#[test]
fn a_full_final_is_checked_and_one_past_it_is_counted_as_a_whole() {
    let all = |n: u32| -> (Vec<ObservedTrack>, Vec<(u32, [u8; 4])>) {
        (
            (0..n)
                .map(|i| track(100 + i, 0, 500.0 + 1_000.0 * f64::from(i), 3_000))
                .collect(),
            (0..n).map(|i| (100 + i, B744)).collect(),
        )
    };
    let mut s = session();
    let (tracks, list) = all(16);
    let frame = run(&mut s, 1, &tracks, &list);
    assert_eq!(frame.cues.len(), 15);
    assert!(frame.cues.iter().all(|c| c.state == CueState::Alert));
    assert_eq!(frame.not_drawn(), 0);
    let (tracks, list) = all(17);
    let frame = run(&mut s, 2, &tracks, &list);
    assert!(frame.cues.is_empty());
    one_hot(&frame, NotChecked::OverCapacity, 16);
    // One final over capacity leaves the other as it was.
    let (mut tracks, mut list) = all(17);
    tracks.push(track(900, 1, 1_000.0, 3_000));
    tracks.push(track(901, 1, 1_000.0 + F_I_M - 10.0, 3_000));
    list.push((900, B738));
    list.push((901, C172));
    let frame = run(&mut s, 3, &tracks, &list);
    assert_eq!(frame.cues.len(), 1);
    assert_eq!(frame.cues[0].final_index, 1);
    assert_eq!(frame.cues[0].required_m, F_I_M);
    assert_eq!(frame.not_checked[10], 16);
    // The frame holds at most 8 finals of 15 pairs.
    assert_eq!(MAX_CUES, 120);
}

// The check's own refusals are counted by name: a duplicate address in one final.
// REQ: OA-DSP-156
#[test]
fn a_refused_check_is_counted_by_name_and_gives_no_cue() {
    let mut s = session();
    let frame = run(
        &mut s,
        1,
        &[track(1, 0, 3_000.0, 3_000), track(1, 0, 9_000.0, 3_000)],
        &[(1, A388)],
    );
    assert!(frame.cues.is_empty());
    assert_eq!(
        in_trail::refusal_count(&frame.trail, in_trail::Refusal::DuplicateKey),
        1
    );
    assert_eq!(frame.not_drawn(), 1);
    assert_eq!(
        frame.status_text(),
        "WAKE 0 CUES, 1 NOT DRAWN DUPLICATE ADDRESS 1"
    );
    // The next frame starts over.
    let frame = run(&mut s, 2, &[], &[]);
    assert_eq!(frame.not_drawn(), 0);
    assert_eq!(frame.trail, in_trail::RefusalCounts::default());
}

// With no track product nothing is looked at, the row says so, and every alert in force ends.
// REQ: OA-DSP-158
#[test]
fn no_track_product_is_said_and_ends_the_alerts() {
    let mut s = session();
    let tracks = [
        track(2, 0, 3_000.0 + 1_000.0, 3_000),
        track(1, 0, 3_000.0, 3_000),
    ];
    let list = [(1, A388), (2, B738)];
    assert_eq!(
        run(&mut s, 10, &tracks, &list).cues[0].state,
        CueState::Alert
    );
    s.evaluate_rows(20, false, &tracks, &[0, 0], &types(&list));
    let frame = s.frame();
    assert!(frame.tracks_unavailable && frame.cues.is_empty());
    assert_eq!(frame.status_text(), "WAKE NO TRACK PRODUCT, NO CUES");
    assert_eq!(
        frame.strip_text(0).as_deref(),
        Some("WAKE NO TRACK PRODUCT, NO CUES")
    );
    let log = s.log();
    assert_eq!(log.len(), 2);
    assert_eq!(log[1].event, WakeEvent::End(EndReason::NoCue));
    assert_eq!(log[1].time_ns, 20);
    // Back again: a new alert is a new start.
    run(&mut s, 30, &tracks, &list);
    assert_eq!(s.log().len(), 3);
    assert_eq!(s.log()[2].event, WakeEvent::Start);
}

// The status row speaks only for a cue that cannot be drawn: it names each reason and its count,
// and it is silent for a frame with every cue drawn.
// REQ: OA-DSP-158
#[test]
fn the_status_row_speaks_only_when_a_cue_cannot_be_drawn_and_gives_each_count() {
    let quiet = WakeFrame::new();
    assert_eq!(quiet.strip_text(0), None);
    assert_eq!(quiet.status_text(), "WAKE 0 CUES, 0 NOT DRAWN");
    assert_eq!(
        quiet.strip_text(3).as_deref(),
        Some("WAKE 0 CUES, 0 NOT DRAWN OFF PICTURE 3")
    );
    let mut f = WakeFrame::new();
    for (i, why) in NOT_CHECKED.iter().enumerate() {
        f.not_checked[i] = u32::try_from(i + 1).unwrap();
        assert!(!not_checked_name(*why).is_empty());
    }
    f.region.refused[0] = 4;
    f.region.refused[11] = 5;
    f.trail.refused[1] = 6;
    f.trail.refused[9] = 7;
    f.log_lost = 8;
    let want = "WAKE 0 CUES, 113 NOT DRAWN NO TYPE 1 TYPE NOT IN TABLE 2 NO WAKE MINIMUM 3 COASTING 4 \
UNCERTAIN 5 MOVE UNCONFIRMED 6 RADAR DISAGREES 7 FLAGS UNKNOWN 8 NO ALTITUDE 9 NOT PLACED 10 \
OVER CAPACITY 11 OUT OF ALT BAND 12 ON GROUND 13 POSITION NOT FINITE 4 STAGGER OUT OF RANGE 5 DUPLICATE ADDRESS 6 HORIZON OUT OF RANGE 7 ALERT LOG FULL 8";
    assert_eq!(f.status_text(), want);
    assert_eq!(f.strip_text(0).as_deref(), Some(want));
    // Only a lost log record, or only a refusal, is enough to speak.
    let mut f = WakeFrame::new();
    f.log_lost = 1;
    assert_eq!(
        f.strip_text(0).as_deref(),
        Some("WAKE 0 CUES, 0 NOT DRAWN ALERT LOG FULL 1")
    );
    let mut f = WakeFrame::new();
    f.region.refused[3] = 2;
    assert_eq!(f.not_drawn(), 2);
    assert!(f.strip_text(0).is_some());
    let mut f = WakeFrame::new();
    f.trail.refused[3] = 2;
    assert_eq!(f.not_drawn(), 2);
    assert!(f.strip_text(0).is_some());
    // The counts of cues drawn are not trouble.
    let mut f = WakeFrame::new();
    f.region.ghosts = 9;
    f.region.no_ghosts = 9;
    f.trail.accepted = 9;
    assert_eq!(f.strip_text(0), None);
}

// REQ: OA-DSP-158
#[test]
fn every_refusal_has_its_own_name() {
    let names: Vec<&str> = crda::REFUSALS
        .iter()
        .map(|r| crate::crda_session::refusal_name(*r))
        .collect();
    assert_eq!(names.len(), 12);
    let trail: Vec<&str> = in_trail::REFUSALS
        .iter()
        .map(|r| trail_refusal_name(*r))
        .collect();
    assert_eq!(
        trail,
        [
            "CHECK OVER CAPACITY",
            "DUPLICATE ADDRESS",
            "DISTANCE NOT FINITE",
            "DISTANCE OUT OF RANGE",
            "SPEED NOT FINITE",
            "SPEED OUT OF RANGE",
            "REQUIRED NOT FINITE",
            "REQUIRED OUT OF RANGE",
            "HORIZON NOT FINITE",
            "HORIZON OUT OF RANGE",
        ]
    );
    let all: Vec<&str> = NOT_CHECKED.iter().map(|w| not_checked_name(*w)).collect();
    assert_eq!(
        all,
        [
            "NO TYPE",
            "TYPE NOT IN TABLE",
            "NO WAKE MINIMUM",
            "COASTING",
            "UNCERTAIN",
            "MOVE UNCONFIRMED",
            "RADAR DISAGREES",
            "FLAGS UNKNOWN",
            "NO ALTITUDE",
            "NOT PLACED",
            "OVER CAPACITY",
            "OUT OF ALT BAND",
            "ON GROUND",
        ]
    );
}

// Each alert start and end is in the log, once, in the order it happened.
// REQ: OA-DSP-158
#[test]
fn every_alert_start_and_end_is_logged_once_with_its_reason() {
    let list = [(1, A388), (2, B738), (3, B744)];
    let gap = |extra: f64| {
        vec![
            track(2, 0, 500.0 + A_F_M + extra, 3_000),
            track(1, 0, 500.0, 3_000),
        ]
    };
    let mut s = session();
    // A clear pair, then a caution: nothing is logged.
    run(&mut s, 100, &gap(5_000.0), &list);
    run(&mut s, 200, &gap(500.0), &list);
    assert!(s.log().is_empty());
    // Under the requirement: the start, once, however long it lasts.
    run(&mut s, 300, &gap(-500.0), &list);
    run(&mut s, 400, &gap(-600.0), &list);
    run(&mut s, 500, &gap(-700.0), &list);
    assert_eq!(s.log().len(), 1);
    let start = s.log()[0];
    assert_eq!(
        (
            start.time_ns,
            start.final_index,
            start.follower,
            start.leader,
            start.event
        ),
        (300, 0, 2, 1, WakeEvent::Start)
    );
    assert!((start.gap_m - (A_F_M - 500.0)).abs() < 0.05);
    assert_eq!(start.required_m, A_F_M);
    // Back to a caution, past the release margin: the end, with the values of the last scan the
    // alert held. Short of it (gap(100.0)) the alert is held (OA-DSP-170).
    run(&mut s, 550, &gap(100.0), &list);
    assert_eq!(s.log().len(), 1);
    run(&mut s, 600, &gap(200.0), &list);
    assert_eq!(s.log().len(), 2);
    let end = s.log()[1];
    assert_eq!(end.event, WakeEvent::End(EndReason::Cleared));
    assert_eq!((end.time_ns, end.follower, end.leader), (600, 2, 1));
    // The last scan the alert held was the one at 550, 100 m past the requirement.
    assert!((end.gap_m - (A_F_M + 100.0)).abs() < 0.05, "{}", end.gap_m);
    // Again: a new start. Then the follower leaves the region: its cue is gone.
    run(&mut s, 700, &gap(-100.0), &list);
    assert_eq!(s.log().len(), 3);
    assert_eq!(s.log()[2].event, WakeEvent::Start);
    run(&mut s, 800, &[track(1, 0, 500.0, 3_000)], &list);
    assert_eq!(s.log().len(), 4);
    assert_eq!(s.log()[3].event, WakeEvent::End(EndReason::NoCue));
    assert_eq!(s.log()[3].time_ns, 800);
    // Nothing more while nothing is in force.
    run(&mut s, 900, &[track(1, 0, 500.0, 3_000)], &list);
    assert_eq!(s.log().len(), 4);
}

// The log as the run's file: a header and a line for each start and end, the final by name.
// REQ: OA-DSP-158
#[test]
fn the_log_is_written_as_text_with_the_final_named() {
    let list = [(0xAB_C001, A388), (0xAB_C002, B738)];
    let mut s = session();
    assert_eq!(
        s.log_tsv(),
        "OA_REGIONAL_WAKE_ALERTS\t2\ntime_ns\tfinal\tfollower\tleader\tevent\tend_reason\tgap_m\trequired_m\tbasis\n"
    );
    let tracks = [
        track(0xAB_C002, 1, 500.0 + 1_000.0, 3_000),
        track(0xAB_C001, 1, 500.0, 3_000),
    ];
    run(&mut s, 7, &tracks, &list);
    run(&mut s, 8, &[tracks[1]], &list);
    run(&mut s, 9, &tracks, &list);
    run(
        &mut s,
        10,
        &[tracks[0], tracks[1]].map(|mut t| {
            t.altitude_ft = 20_000;
            t
        }),
        &list,
    );
    let text = s.log_tsv();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2 + 4);
    assert_eq!(
        lines[2],
        "7\t28L\tABC002\tABC001\tSTART\t-\t1000.0\t12964.0\tNOW"
    );
    assert_eq!(
        lines[3],
        "8\t28L\tABC002\tABC001\tEND\tNO CUE\t1000.0\t12964.0\tNOW"
    );
    assert_eq!(
        lines[4],
        "9\t28L\tABC002\tABC001\tSTART\t-\t1000.0\t12964.0\tNOW"
    );
    assert_eq!(
        lines[5],
        "10\t28L\tABC002\tABC001\tEND\tNO CUE\t1000.0\t12964.0\tNOW"
    );
    // A cleared alert is named so.
    let mut s = session();
    run(&mut s, 1, &tracks, &list);
    let mut far = tracks;
    far[0] = track(0xAB_C002, 1, 500.0 + 14_000.0, 3_000);
    run(&mut s, 2, &far, &list);
    assert!(s
        .log_tsv()
        .ends_with("2\t28L\tABC002\tABC001\tEND\tCLEARED\t1000.0\t12964.0\tNOW\n"));
}

// A pair that stops being checkable has no cue, so its alert ends as no cue; a new leader ends the
// alert behind the old one and starts the one behind the new, in that order in the one frame.
// REQ: OA-DSP-158
#[test]
fn an_alert_ends_when_its_pair_cannot_be_checked_and_a_new_leader_is_a_new_alert() {
    let list = [(1, A388), (2, B738), (3, B744)];
    let mut s = session();
    let tracks = [track(2, 0, 4_000.0, 3_000), track(1, 0, 3_000.0, 3_000)];
    run(&mut s, 1, &tracks, &list);
    assert_eq!(s.log().len(), 1);
    // The leader's type is gone: no cue for the follower at all.
    run(&mut s, 2, &tracks, &[(2, B738)]);
    assert_eq!(s.log().len(), 2);
    assert_eq!(s.log()[1].event, WakeEvent::End(EndReason::NoCue));
    run(&mut s, 3, &tracks, &list);
    assert_eq!(s.log().len(), 3);
    // Aircraft 3 (an A388 here, so that the one next ahead binds) comes in between: 2 now follows
    // 3 (alert again, another leader).
    let list = [(1, A388), (2, B738), (3, A388)];
    let tracks = [
        track(2, 0, 4_000.0, 3_000),
        track(3, 0, 3_500.0, 3_000),
        track(1, 0, 3_000.0, 3_000),
    ];
    run(&mut s, 4, &tracks, &list);
    let log = s.log();
    assert_eq!(log.len(), 5);
    // The end of 2 behind 1 comes before the start of 2 behind 3. 3 behind 1 is A388 behind A388,
    // which has no minimum.
    let tail: Vec<_> = log[3..]
        .iter()
        .map(|e| (e.follower, e.leader, e.event))
        .collect();
    assert_eq!(
        tail,
        [
            (2, 1, WakeEvent::End(EndReason::Cleared)),
            (2, 3, WakeEvent::Start),
        ]
    );
}

// A full log counts what it cannot hold, and the row says so.
// REQ: OA-DSP-158
#[test]
fn a_full_log_counts_what_it_loses() {
    let alert = OpenAlertForTests::new();
    let mut log: Vec<WakeLogEntry> = Vec::new();
    let mut frame = WakeFrame::new();
    for _ in 0..MAX_LOG - 1 {
        push_log(&mut log, &mut frame, 1, &alert.0, WakeEvent::Start);
    }
    assert_eq!((log.len(), frame.log_lost), (MAX_LOG - 1, 0));
    push_log(&mut log, &mut frame, 1, &alert.0, WakeEvent::Start);
    assert_eq!((log.len(), frame.log_lost), (MAX_LOG, 0));
    push_log(&mut log, &mut frame, 1, &alert.0, WakeEvent::Start);
    push_log(&mut log, &mut frame, 1, &alert.0, WakeEvent::Start);
    assert_eq!((log.len(), frame.log_lost), (MAX_LOG, 2));
    assert_eq!(
        frame.strip_text(0).as_deref(),
        Some("WAKE 0 CUES, 0 NOT DRAWN ALERT LOG FULL 2")
    );
}

// A cloned session carries its open alerts and its log, so a checkpoint resumes mid-alert.
// REQ: OA-DSP-158
#[test]
fn a_cloned_session_carries_its_alerts_and_log() {
    let list = [(1, A388), (2, B738)];
    let tracks = [track(2, 0, 4_000.0, 3_000), track(1, 0, 3_000.0, 3_000)];
    let mut s = session();
    run(&mut s, 1, &tracks, &list);
    let mut copy = s.clone();
    assert_eq!(copy.log(), s.log());
    assert_eq!(copy.frame(), s.frame());
    // Both end the alert the same way, with one end each and not two.
    let a = run(&mut s, 2, &[], &list);
    let b = run(&mut copy, 2, &[], &list);
    assert_eq!(a, b);
    assert_eq!(copy.log(), s.log());
    assert_eq!(s.log().len(), 2);
    assert!(s.frame().cues.capacity() >= MAX_CUES);
}

// ---- through the runtime: the frame the scope draws ----

/// A runtime centred on the finals, 30 NM across, with the synthetic model.
fn scope_runtime() -> crate::runtime::RegionalRuntime {
    scope_runtime_in(30.0, crate::runtime::DEFAULT_REGIONAL_RUN_PROFILE)
}

fn scope_runtime_in(
    range_nm: f64,
    profile: crate::runtime::RegionalRunProfile,
) -> crate::runtime::RegionalRuntime {
    let model = crate::cli::synthetic_model().unwrap();
    let snapshot = oa_airspace::core::snapshot::encode(&model).unwrap();
    let cfg = crate::surveillance::SurveillanceConfig {
        centre_lat_e7: 419_050_000,
        centre_lon_e7: -878_000_000,
        range_nm,
    };
    crate::runtime::regional_new_with_ca_preset_and_profile_for_test(
        model,
        oa_sha256::sha256(&snapshot),
        *b"ZAU1",
        cfg,
        profile,
        b"OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-2000,60000,5556,1000\nmax_alert_suppression_ns=60000000000\nallow_military_group_suppression=true\ninhibit_max_duration_ns=120000000000\ninhibit_max_start_ahead_ns=0\ninhibit_max_extent_e7=50000000\n",
    )
    .unwrap()
}

/// Six cutoffs of an A388 at 3,000 m and a B738 `REQUIRED + extra_m` behind it on 28R, each with a
/// flight that states its type when `types`; returns the runtime after the last.
fn stepped(wake: bool, extra_m: f64, types: bool) -> crate::runtime::RegionalRuntime {
    stepped_in(scope_runtime(), wake, extra_m, types)
}

/// As [`stepped`], on the given runtime.
fn stepped_in(
    runtime: crate::runtime::RegionalRuntime,
    wake: bool,
    extra_m: f64,
    types: bool,
) -> crate::runtime::RegionalRuntime {
    scene_in(runtime, wake, extra_m, types, 0)
}

/// As [`stepped_in`] with `crowd` aircraft beside the final near the cue's far end, outside the
/// final's region and with no flight, so their data blocks stand around the cue.
fn scene_in(
    mut runtime: crate::runtime::RegionalRuntime,
    wake: bool,
    extra_m: f64,
    types: bool,
    crowd: u32,
) -> crate::runtime::RegionalRuntime {
    use crate::runtime::{regional_enable_wake, regional_step};
    if wake {
        regional_enable_wake(&mut runtime, &config()).unwrap();
    }
    let mut aircraft = vec![
        (1_u128, 0xABC101_u32, 3_000.0, 0.0, "A388"),
        (2, 0xABC102, 3_000.0 + A_F_M + extra_m, 0.0, "B738"),
    ];
    for k in 0..crowd {
        let side = if k % 2 == 0 { -1_500.0 } else { 2_500.0 };
        aircraft.push((
            100 + u128::from(k),
            0xABC300 + k,
            3_000.0 + extra_m + f64::from(k) * 300.0 - 1_000.0,
            side,
            "",
        ));
    }
    let mut n = 0;
    for second in 1..=6_i64 {
        let t = second * 1_000_000_000;
        let mut events = Vec::new();
        for (gufi, address, distance, lateral, _) in &aircraft {
            let (lat, lon) = place(0, *distance, *lateral);
            n += 1;
            events.push(crate::parse_event_line(&format!(
                "v1\t{t}\t{t}\t{n}\tSURVEILLANCE\t{gufi:032X}\t{address:06X}\tZAU1\tPOS\t{lat}\t{lon}\t3000\t0\t0\t0\tCALLSIGN\tABC{gufi:03}\tACCURACY\t3000\t-\t0\tOK"
            ))
            .unwrap());
        }
        if second == 1 {
            for (gufi, address, _, _, ty) in aircraft.iter().filter(|a| a.0 < 100) {
                let mut bodies = vec![
                    format!("FLIGHT\tPLAN\tPLAN{gufi:08}\t2"),
                    "FLIGHT\tADDRESS".to_owned(),
                ];
                if types {
                    bodies.push(format!("FLIGHT\tTYPE\t{ty}"));
                }
                for body in bodies {
                    n += 1;
                    events.push(
                        crate::parse_event_line(&format!(
                            "v1\t{t}\t{t}\t{n}\tFLIGHT\t{gufi:032X}\t{address:06X}\tZAU1\t{body}"
                        ))
                        .unwrap(),
                    );
                }
            }
        }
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
    }
    runtime
}

fn pixels_of(runtime: &crate::runtime::RegionalRuntime) -> Vec<u8> {
    crate::runtime::regional_pixels(runtime).unwrap().to_vec()
}

fn sha_hex(bytes: &[u8]) -> String {
    oa_sha256::to_hex(&oa_sha256::sha256(bytes))
}

// The frames of a run with the config in each state. A frame without the config is the frame
// the run was; with it only the cue's pixels differ (the status row stays empty), and each state
// is its own picture. The frames' digests are pinned (the new pins of the wake cue).
// Re-recorded (17 Dec 2026) for the status-strip safety row 8 -> 10 px for legibility (OA-DIF-030), frame 1200 x 604; the
// pictures move, the cue is drawn as before.
// Re-recorded (22 Dec 2026, OA-DSP-181): the scene's preset is 3 NM by default and its ADS-B tracks
// are held at 5 NM, so the frames of this test and of the one below carry `ISR` and its count. With
// the default volume left out of the mode the old pins come back (checked).
// REQ: OA-DSP-157, OA-DSP-158
#[test]
fn the_frame_of_each_state_is_drawn_and_pinned() {
    use crate::runtime::{regional_wake_frame, regional_wake_log};
    let off = stepped(false, 0.0, true);
    assert!(regional_wake_frame(&off).is_none() && regional_wake_log(&off).is_none());
    let off_pixels = pixels_of(&off);
    let mut digests = Vec::new();
    for (extra, state) in [
        (3_000.0, CueState::Normal),
        (400.0, CueState::Caution),
        (-400.0, CueState::Alert),
    ] {
        let on = stepped(true, extra, true);
        let frame = regional_wake_frame(&on).unwrap();
        assert_eq!(frame.cues.len(), 1);
        assert_eq!(frame.cues[0].state, state);
        // The scene's aircraft state no velocity, which the row says (OA-DSP-158) and nothing else.
        assert_eq!(
            frame.strip_text(0).as_deref(),
            Some("WAKE 1 CUES, 0 NOT DRAWN PREDICTION NO VELOCITY 1")
        );
        let on_pixels = pixels_of(&on);
        let reference = pixels_of(&stepped(false, extra, true));
        assert_eq!(on_pixels.len(), reference.len());
        assert_ne!(on_pixels, reference, "{state:?}: the cue is drawn");
        digests.push((sha_hex(&on_pixels), sha_hex(&reference)));
        assert_eq!(
            regional_wake_log(&on).unwrap().len(),
            usize::from(state == CueState::Alert)
        );
    }
    assert_ne!(off_pixels.len(), 0);
    // Normal, caution and alert: the frame of the scene with the cue drawn. The scene's aircraft
    // state no velocity, so the track-loss row also says `PREDICTION NO VELOCITY 1` (OA-DSP-158);
    // that row text is the only change from the earlier pins, and the cue drawing is the same.
    let want = [
        "32342d10aef45f9e31c17f6f68d934af9ac4e80717fd9119da24cce156876229",
        "d37cd2b9e97aa24edfd997c5d627fce49f1a967d168c97462f25d0aefebe748e",
        "b1b67ce38875ff81a3a3fc1acbd9dac358a8f568774b084f7824710bc344888a",
    ];
    for ((got, _), pin) in digests.iter().zip(want) {
        assert_eq!(got, pin);
    }
}

// A pair whose flights state no type is given no cue: the row says why and the digest of the frame
// is pinned, and an unavailable cue draws only on the row.
// REQ: OA-DSP-156, OA-DSP-158
#[test]
fn a_pair_with_no_type_has_no_cue_and_the_row_says_so() {
    use crate::runtime::regional_wake_frame;
    let on = stepped(true, -400.0, false);
    let frame = regional_wake_frame(&on).unwrap();
    assert!(frame.cues.is_empty());
    assert_eq!(
        frame.strip_text(0).as_deref(),
        Some("WAKE 0 CUES, 1 NOT DRAWN NO TYPE 1")
    );
    let on_pixels = pixels_of(&on);
    let off_pixels = pixels_of(&stepped(false, -400.0, false));
    assert_ne!(on_pixels, off_pixels, "the row is drawn");
    assert_eq!(
        sha_hex(&on_pixels),
        "51abd934918f500d5f9e88bd46f16cd705380ab2c01db4923f27d5043e4273cc"
    );
}

// The runtime holds the config once, a log record for the same digest is accepted and for another
// refused by name, and a session without a config refuses it.
// REQ: OA-DSP-155
#[test]
fn the_runtime_holds_the_config_once_and_checks_the_logged_digest() {
    use crate::input_log::{apply_input, Evidence, LogInput};
    use crate::runtime::{
        regional_enable_wake, regional_wake_config_sha256, regional_wake_frame, regional_wake_log,
        regional_wake_log_tsv,
    };
    let mut runtime = scope_runtime();
    let c = config();
    assert!(regional_wake_config_sha256(&runtime).is_none());
    assert!(regional_wake_frame(&runtime).is_none());
    assert!(regional_wake_log(&runtime).is_none() && regional_wake_log_tsv(&runtime).is_none());
    let record = LogInput::WakeConfig {
        sha256: c.sha256(),
        table_sha256: table_sha256(),
    };
    assert_eq!(
        apply_input(&mut runtime, &record).evidence,
        Evidence::Refused(format!(
            "the log was written under wake config {} and this session was given none",
            oa_sha256::to_hex(&c.sha256())
        ))
    );
    regional_enable_wake(&mut runtime, &c).unwrap();
    assert_eq!(
        regional_enable_wake(&mut runtime, &c).unwrap_err(),
        "wake config is already set"
    );
    assert_eq!(regional_wake_config_sha256(&runtime), Some(c.sha256()));
    assert_eq!(
        regional_wake_frame(&runtime).unwrap().status_text(),
        "WAKE 0 CUES, 0 NOT DRAWN"
    );
    assert_eq!(regional_wake_log(&runtime).unwrap().len(), 0);
    assert_eq!(
        apply_input(&mut runtime, &record).evidence,
        Evidence::Done(format!("wake config {}", oa_sha256::to_hex(&c.sha256())))
    );
    let mut other = c.sha256();
    other[0] ^= 0x80;
    assert!(matches!(
        apply_input(
            &mut runtime,
            &LogInput::WakeConfig {
                sha256: other,
                table_sha256: table_sha256()
            }
        )
        .evidence,
        Evidence::Refused(text) if text.contains("is not the one the log was written under")
    ));
}

// The leader's threshold crossing ends the pair (JO 7110.65BB 5-5-4h asks for the minimum at the
// time the preceding aircraft is over the landing threshold): at 0 m it still leads and has its
// cue, just short of the threshold (past it) it is not on the final and the follower has none.
// REQ: OA-DSP-156
#[test]
fn a_leader_holds_its_cue_at_the_threshold_and_ends_it_just_past() {
    let list = [(1, B744), (2, B738)];
    for (leader_d, cues) in [(0.0, 1), (0.5, 1), (-0.5, 0), (-1.0, 0)] {
        let mut s = session();
        let tracks = [track(1, 0, leader_d, 3_000), track(2, 0, 12_000.0, 3_000)];
        let frame = run(&mut s, 1, &tracks, &list);
        assert_eq!(frame.cues.len(), cues, "{leader_d}");
        assert_eq!(frame.not_drawn(), 0, "{leader_d}");
        if cues == 1 {
            assert_eq!((frame.cues[0].leader, frame.cues[0].follower), (1, 2));
            assert_eq!(frame.cues[0].state, CueState::Normal);
        }
    }
}

// The wake table's digest is its own text's, and it is what a log records.
// REQ: OA-DSP-148
#[test]
fn the_table_digest_is_that_of_the_tables_text_and_a_session_holds_it() {
    let mut text = [0u8; oa_terminal_aids::wake::TABLE_TEXT_MAX];
    let n = oa_terminal_aids::wake::table_text(&mut text).unwrap();
    assert!(n > 100);
    assert_eq!(table_sha256(), oa_sha256::sha256(&text[..n]));
    assert_ne!(table_sha256(), oa_sha256::sha256(b""));
    assert_eq!(session().table_sha256(), table_sha256());
}

// A log written under another table is refused by name, and the config is checked first.
// REQ: OA-DSP-148, OA-DSP-155
#[test]
fn a_log_written_under_another_table_is_refused_naming_both_digests() {
    let s = session();
    let c = config();
    assert_eq!(s.check_config(&c.sha256(), &table_sha256()), Ok(()));
    let mut other = table_sha256();
    other[31] ^= 1;
    assert_eq!(
        s.check_config(&c.sha256(), &other).unwrap_err(),
        format!(
            "wake table {} is not the one the log was written under, {}; replay with the build the log was written under",
            oa_sha256::to_hex(&table_sha256()),
            oa_sha256::to_hex(&other)
        )
    );
    let mut other_config = c.sha256();
    other_config[0] ^= 1;
    let error = s.check_config(&other_config, &other).unwrap_err();
    assert!(error.starts_with("wake config "), "{error}");
}

// A session whose profile draws no scope reserves no rows, draws no cue and still evaluates:
// the frame has its cues and counts and the log its alerts; nothing is drawn.
// REQ: OA-DSP-157, OA-DSP-158
#[test]
fn a_run_that_draws_no_scope_evaluates_the_cue_and_draws_nothing() {
    use crate::runtime::{regional_pixels, regional_wake_frame, regional_wake_log};
    let mut profile = crate::runtime::DEFAULT_REGIONAL_RUN_PROFILE;
    profile.surveillance.render_scope = false;
    let on = stepped_in(scope_runtime_in(30.0, profile), true, -400.0, true);
    let frame = regional_wake_frame(&on).unwrap();
    assert_eq!(frame.cues.len(), 1);
    assert_eq!(frame.cues[0].state, CueState::Alert);
    assert_eq!(regional_wake_log(&on).unwrap().len(), 1);
    assert!(regional_pixels(&on).is_err());
    // The same with no type: the row's text is kept in the frame.
    let on = stepped_in(scope_runtime_in(30.0, profile), true, -400.0, false);
    assert_eq!(
        regional_wake_frame(&on).unwrap().strip_text(0).as_deref(),
        Some("WAKE 0 CUES, 1 NOT DRAWN NO TYPE 1")
    );
}

// A cue off the picture with every pair checked is said on the row with the cues it has, not none.
// REQ: OA-DSP-158
#[test]
fn a_cue_off_the_picture_is_said_with_the_real_count_of_cues() {
    use crate::runtime::regional_wake_frame;
    // 1 NM across: the trailing aircraft is past the edge.
    let on = stepped_in(
        scope_runtime_in(1.0, crate::runtime::DEFAULT_REGIONAL_RUN_PROFILE),
        true,
        3_000.0,
        true,
    );
    let frame = regional_wake_frame(&on).unwrap();
    assert_eq!(frame.cues.len(), 1);
    assert_eq!(
        frame.strip_text(0).as_deref(),
        Some("WAKE 1 CUES, 0 NOT DRAWN PREDICTION NO VELOCITY 1")
    );
    let notice = crate::runtime::regional_wake_notice(&on).expect("the row speaks");
    assert_eq!(
        notice,
        "WAKE 1 CUES, 0 NOT DRAWN PREDICTION NO VELOCITY 1 OFF PICTURE 1"
    );
}

// A replay that ended in a fault leaves live evidence unread because of it: that is not an error of
// its own, so the fault is the one a caller reports. Without a fault the same leftover is an error.
// REQ: OA-DSP-155
#[test]
fn live_evidence_left_after_a_fault_is_not_an_error_of_its_own() {
    use crate::input_log_file::EvidenceCompare;
    let live = || std::io::BufReader::new(&b"0\tstep\n1\tframe\n"[..]);
    let mut a = EvidenceCompare::new(live());
    a.push("0\tstep");
    assert_eq!(
        a.finish_after(false).unwrap_err(),
        "record 1: replay ends before the live evidence"
    );
    let mut b = EvidenceCompare::new(live());
    b.push("0\tstep");
    assert_eq!(b.finish_after(true), Ok(1));
    // A difference is reported either way.
    let mut c = EvidenceCompare::new(live());
    c.push("0\tother");
    assert!(c.finish_after(true).unwrap_err().contains("differs"));
    let mut d = EvidenceCompare::new(live());
    d.push("0\tstep");
    d.push("1\tframe");
    assert_eq!(d.finish(), Ok(2));
}

// The types buffer is the one reserved when the session was made and is given back after each
// frame, so a frame allocates nothing.
// REQ: OA-DSP-156
#[test]
fn the_types_buffer_is_reserved_once_and_given_back_after_every_frame() {
    let on = stepped(true, 3_000.0, true);
    let (capacity, reserved) = crate::runtime::regional_wake_types_room(&on).unwrap();
    assert!(reserved >= 2, "{reserved}");
    assert!(capacity >= reserved, "{capacity} < {reserved}");
    let mut s = session();
    assert!(s.types_capacity() >= 16);
    let mut buffer = s.take_types();
    assert!(buffer.capacity() >= 16);
    assert_eq!(s.types_capacity(), 0);
    buffer.push((1, B744));
    s.put_types(buffer);
    assert_eq!(s.take_types(), vec![(1, B744)]);
}

// A frame keeps at most MAX_CUES cues: it has room below that and none at it.
// REQ: OA-DSP-156
#[test]
fn a_frame_has_room_for_a_cue_below_the_maximum_and_none_at_it() {
    let mut frame = WakeFrame::new();
    let cue = WakeCue {
        final_index: 0,
        follower: 2,
        leader: 1,
        state: CueState::Normal,
        basis: Basis::Now,
        gap_m: 1.0,
        basis_gap_m: 1.0,
        required_m: 1.0,
        from_lat_e7: 0,
        from_lon_e7: 0,
        to_lat_e7: 0,
        to_lon_e7: 0,
    };
    assert!(frame.has_room());
    for _ in 0..MAX_CUES - 1 {
        frame.cues.push(cue);
    }
    assert!(frame.has_room());
    frame.cues.push(cue);
    assert!(!frame.has_room());
    frame.cues.push(cue);
    assert!(!frame.has_room());
}

// A final whose region reaches exactly the plane's extent is accepted and one metre longer is
// refused: the reach is the diagonal of the length and the half-width (12,000 and 16,000 give 20,000).
// REQ: OA-DSP-155
#[test]
fn a_region_reaching_exactly_the_planes_extent_is_accepted() {
    let text = |length: u32| {
        format!(
            "caution_margin_m 926\nfinal 28R lat_e7=419000000 lon_e7=-879000000 course_mdeg=270000 length_m={length} half_width_m=16000 floor_ft=0 ceiling_ft=10000\n"
        )
    };
    let at = parse_config(text(12_000).as_bytes()).unwrap();
    assert!(WakeSession::new(&at, 1).is_ok());
    let over = parse_config(text(12_001).as_bytes()).unwrap();
    assert!(WakeSession::new(&over, 1)
        .err()
        .unwrap()
        .contains("past the plane's 20000 m"));
}

// The cue ends ahead of the follower, on the follower's own side of the final, whatever the course:
// on a final of course 300 degrees with the pair 250 m right of it, the far end is where an
// independent rotation puts a point 4,000 m closer to the threshold at the same offset.
// REQ: OA-DSP-157
#[test]
fn the_far_end_is_on_the_followers_own_line_along_an_oblique_course() {
    let course_deg = 300.0_f64;
    let text = "caution_margin_m 926\nfinal OBL lat_e7=419000000 lon_e7=-879000000 course_mdeg=300000 length_m=19000 half_width_m=1000 floor_ft=0 ceiling_ft=10000\n";
    let mut s = WakeSession::new(&parse_config(text.as_bytes()).unwrap(), 4).unwrap();
    let plane = plane_new(41.9, -87.9).unwrap();
    let (sin, cos) = (course_deg.to_radians().sin(), course_deg.to_radians().cos());
    // A position `back` metres behind the threshold along the course and `right` of it.
    let at = |back: f64, right: f64| {
        let geo = to_geo(
            &plane,
            Local {
                east_m: -back * sin + right * cos,
                north_m: -back * cos - right * sin,
            },
        )
        .unwrap();
        (to_e7(geo.lat_deg).unwrap(), to_e7(geo.lon_deg).unwrap())
    };
    let with = |address: u32, back: f64| {
        let (lat_e7, lon_e7) = at(back, 250.0);
        let mut t = track(address, 0, 0.0, 3_000);
        t.lat_e7 = lat_e7;
        t.lon_e7 = lon_e7;
        t
    };
    let tracks = [with(1, 2_000.0), with(2, 2_000.0 + B_F_M + 4_000.0)];
    let frame = run(&mut s, 1, &tracks, &[(1, B744), (2, B738)]);
    assert_eq!(frame.cues.len(), 1);
    let cue = frame.cues[0];
    assert_eq!(cue.required_m, B_F_M);
    let (want_lat, want_lon) = at(2_000.0 + 4_000.0, 250.0);
    assert!(
        (cue.to_lat_e7 - want_lat).abs() <= 2,
        "{} {want_lat}",
        cue.to_lat_e7
    );
    assert!(
        (cue.to_lon_e7 - want_lon).abs() <= 2,
        "{} {want_lon}",
        cue.to_lon_e7
    );
    let (from_lat, from_lon) = at(2_000.0 + B_F_M + 4_000.0, 250.0);
    assert_eq!((cue.from_lat_e7, cue.from_lon_e7), (from_lat, from_lon));
}

/// The frame of six cutoffs with no traffic: the map and the furniture alone.
fn empty_scene_pixels() -> Vec<u8> {
    let mut runtime = scope_runtime();
    for second in 1..=6_i64 {
        crate::runtime::regional_step(
            &mut runtime,
            &crate::ReceiptBatch {
                route_text: Default::default(),
                receipt_ns: second * 1_000_000_000,
                source_clock_regressions: 0,
                events: Vec::new(),
            },
        )
        .unwrap();
    }
    pixels_of(&runtime)
}

/// The scene with and without the wake config: the figures' boxes, and for each whether a pixel
/// the cue changed inside it was on aircraft ink of the frame without the config.
fn figure_ink(
    extra_m: f64,
    crowd: u32,
) -> (Vec<oa_display::core::font::TextBounds>, Vec<bool>, u32) {
    use crate::runtime::{
        regional_frame_spec, regional_pixels, regional_wake_figures, regional_wake_text_boxes,
    };
    let on = scene_in(scope_runtime(), true, extra_m, true, crowd);
    let off = scene_in(scope_runtime(), false, extra_m, true, crowd);
    let spec = regional_frame_spec(&on).unwrap();
    let bytes = (spec.stride / spec.width) as usize;
    let (a, b) = (
        regional_pixels(&on).unwrap(),
        regional_pixels(&off).unwrap(),
    );
    // The map alone, the same frame with no aircraft: what is not in it is aircraft ink (symbols,
    // leaders, trails and blocks), which the figures must not touch.
    let map = empty_scene_pixels();
    let background = b[..bytes].to_vec();
    let pixel = |buf: &[u8], x: usize, y: usize| {
        let at = y * spec.stride as usize + x * bytes;
        buf[at..at + bytes].to_vec()
    };
    let boxes = regional_wake_figures(&on);
    // `ISR` is written after the figures and gives way to them (OA-DSP-181), so where it stands in
    // the frame without them is not ink they cover.
    let gives_way: Vec<_> = regional_wake_text_boxes(&off)
        .into_iter()
        .filter(|(text, _)| text == "ISR")
        .map(|(_, bounds)| bounds)
        .collect();
    let isr = |x: usize, y: usize| {
        let (x, y) = (x as i32, y as i32);
        gives_way
            .iter()
            .any(|b| (b.x0..b.x1).contains(&x) && (b.y0..b.y1).contains(&y))
    };
    // For each figure box: whether a pixel the cue changed in it was on ink of the frame without.
    let mut overlapped = Vec::new();
    let mut changed = 0u32;
    for b0 in &boxes {
        let mut hit = false;
        for y in b0.y0.max(0) as usize..(b0.y1 as usize).min(spec.height as usize) {
            for x in b0.x0.max(0) as usize..(b0.x1 as usize).min(spec.width as usize) {
                if pixel(a, x, y) != pixel(b, x, y) {
                    changed += 1;
                    let base = pixel(b, x, y);
                    hit |= !isr(x, y) && base != background && base != pixel(&map, x, y);
                }
            }
        }
        overlapped.push(hit);
    }
    (boxes, overlapped, changed)
}

// The cue's figures are drawn only on pixels that were not aircraft ink, in a normal, a caution
// and an alert scene and in a crowded one with four more aircraft around the cue: their ink touches
// no block, leader or other text. In the crowded scene they stand at another place than the clear
// scene's, and in one with eight more aircraft no place is clear, so the line and tick stay, the
// figures are dropped and the row says so.
// REQ: OA-DSP-157, OA-DSP-158
#[test]
fn the_figures_never_overlap_a_block_a_leader_or_other_text_in_a_frame() {
    let mut first_place = Vec::new();
    for (extra, crowd) in [
        (3_000.0, 0),
        (400.0, 0),
        (-400.0, 0),
        (-400.0, 4),
        (400.0, 4),
    ] {
        let (boxes, overlapped, changed) = figure_ink(extra, crowd);
        assert_eq!(boxes.len(), 1, "{extra} {crowd}");
        assert!(
            changed > 20,
            "the figures are drawn: {extra} {crowd} {changed}"
        );
        assert_eq!(overlapped, [false], "{extra} {crowd}");
        if extra == 400.0 {
            first_place.push((boxes[0].x0, boxes[0].y0));
        }
    }
    // The crowd moved the figures to another place.
    assert_ne!(first_place[0], first_place[1]);
    for extra in [400.0, -400.0] {
        let (boxes, overlapped, changed) = figure_ink(extra, 8);
        assert!(
            boxes.is_empty() && overlapped.is_empty() && changed == 0,
            "{extra}"
        );
        let on = scene_in(scope_runtime(), true, extra, true, 8);
        let off = scene_in(scope_runtime(), false, extra, true, 8);
        assert_eq!(
            crate::runtime::regional_wake_notice(&on).as_deref(),
            Some("WAKE 1 CUES, 0 NOT DRAWN PREDICTION NO VELOCITY 1 FIGURES NOT PLACED 1")
        );
        // The line and tick are drawn (the frame differs from the one without the config) and no
        // figures are.
        assert_ne!(pixels_of(&on), pixels_of(&off), "{extra}");
    }
}

/// A388 (A) then C172 (I), 8.0 NM; B738 (F) then C172 (I), 4.0 NM; A388 then B738, 7.0 NM.
const A_I_M: f64 = 14_816.0;

/// The state after one more step of a gap, one unit (the next float) either side of a bound.
fn below(x: f64) -> f64 {
    f64::from_bits(x.to_bits() - 1)
}

fn above(x: f64) -> f64 {
    f64::from_bits(x.to_bits() + 1)
}

/// An A388, a B738 and a C172 in trail: the B738 `g12` metres behind the A388 and the C172 `g23`
/// behind the B738, on 28R.
fn heavy_small_small(g12: f64, g23: f64) -> WakeFrame {
    let mut s = session();
    let tracks = [
        track(3, 0, 500.0 + g12 + g23, 3_000),
        track(2, 0, 500.0 + g12, 3_000),
        track(1, 0, 500.0, 3_000),
    ];
    run(&mut s, 1, &tracks, &[(1, A388), (2, B738), (3, C172)])
}

// A leader past the one next ahead binds only when its minimum less the gap the aircraft between
// already gives is more than that aircraft's own minimum: A388 then B738 then C172, where the
// C172 is short of the A388's 8.0 NM but fine behind the B738's 4.0 NM.
// REQ: OA-DSP-156
#[test]
fn a_leader_past_the_next_one_binds_only_when_it_needs_more_than_the_aircraft_between_gives() {
    assert_eq!(A_I_M - F_I_M, 7_408.0);
    // The C172 is 7,500 m behind the B738 (fine: 7,408 m) and the B738 is 7,000 m behind the A388,
    // so the C172 is 14,500 m behind the A388, 316 m short of its 14,816 m: it binds, an alert.
    let frame = heavy_small_small(7_000.0, 7_500.0);
    assert_eq!(frame.cues.len(), 2);
    let second = frame.cues[1];
    assert_eq!((second.leader, second.follower), (1, 3));
    assert_eq!(second.required_m, A_I_M);
    assert!((second.gap_m - 14_500.0).abs() < 0.05, "{}", second.gap_m);
    assert_eq!(second.state, CueState::Alert);
    assert_eq!(frame.non_adjacent, 1);
    // The B738 behind the A388 is the adjacent pair and is its own.
    assert_eq!((frame.cues[0].leader, frame.cues[0].follower), (1, 2));
    assert_eq!(frame.cues[0].required_m, A_F_M);
    // The A388 needs 14,816 m less the gap its B738 gives to the C172's 7,408 m: at a gap of
    // 7,408 m they tie and the nearer binds (below, exactly); inside it the A388 binds, outside
    // it the B738. 4 and 8 m either side.
    for (g12, far_binds) in [
        (7_400.0, true),
        (7_404.0, true),
        (7_412.0, false),
        (7_416.0, false),
        (9_000.0, false),
    ] {
        let frame = heavy_small_small(g12, 7_500.0);
        let c = frame.cues[1];
        assert_eq!(c.follower, 3, "{g12}");
        assert_eq!(c.leader, if far_binds { 1 } else { 2 }, "{g12}");
        assert_eq!(c.required_m, if far_binds { A_I_M } else { F_I_M }, "{g12}");
        assert_eq!(frame.non_adjacent, u32::from(far_binds), "{g12}");
    }
    // At exactly 7,408 m the shortfalls tie (14,816 less 14,908 and 7,408 less 7,500, both -92 m)
    // and the nearer leader, the B738, binds. The frame's positions are rounded to a centimetre
    // and cannot be put on a tie, so the members are given exact distances.
    let tie = [
        member(1, 500.0, A388),
        member(2, 500.0 + 7_408.0, B738),
        member(3, 500.0 + 7_408.0 + 7_500.0, C172),
    ];
    let r = required_of(&[(0, 2, A_I_M), (1, 2, F_I_M)]);
    let b = bl(&tie, &r, &[0, 1], 2, true, None).unwrap();
    assert_eq!((b.leader, b.adjacent), (1, true));
    assert_eq!((b.gap_m, b.required_m), (7_500.0, F_I_M));
    // A metre either side of it the far leader and the near leader bind.
    for (g12, far) in [(7_407.0, true), (7_409.0, false)] {
        let m = [
            member(1, 500.0, A388),
            member(2, 500.0 + g12, B738),
            member(3, 500.0 + g12 + 7_500.0, C172),
        ];
        assert_eq!(bl(&m, &r, &[0, 1], 2, true, None).unwrap().leader == 0, far);
    }
    // The binding leader is the largest shortfall even where no pair is short: a far leader
    // 184 m from its minimum is the cue over an adjacent one 592 m from its own.
    let frame = heavy_small_small(7_000.0, 8_000.0);
    assert_eq!(frame.cues[1].leader, 1);
    assert_eq!(frame.cues[1].state, CueState::Caution);
}

/// `binding_leader` with the config's margin and the counts thrown away.
fn bl(
    members: &[Member],
    required: &oa_terminal_aids::in_trail::Required,
    order: &[usize],
    follower: usize,
    adjacent_ok: bool,
    held: Option<u32>,
) -> Option<Binding> {
    binding_leader(
        &Ahead {
            members,
            required,
            order,
            follower,
            adjacent_ok,
            held,
            margin_m: MARGIN_M,
            final_index: 0,
            paired: &[],
        },
        &mut in_trail::RefusalCounts::default(),
        &mut Tally::default(),
        &mut Vec::new(),
    )
}

fn member(address: u32, distance_m: f64, ty: [u8; 4]) -> Member {
    Member {
        address,
        distance_m,
        ty,
        ..EMPTY_MEMBER
    }
}

fn required_of(cells: &[(usize, usize, f64)]) -> oa_terminal_aids::in_trail::Required {
    let mut r =
        [[0.0; oa_terminal_aids::in_trail::MAX_AIRCRAFT]; oa_terminal_aids::in_trail::MAX_AIRCRAFT];
    for &(l, f, m) in cells {
        r[l][f] = m;
    }
    r
}

// The binding leader of a follower: the largest shortfall, the nearer on a tie and then the lower
// address, and a pair that cannot be checked is not a candidate.
// REQ: OA-DSP-156
#[test]
fn the_binding_leader_is_the_largest_shortfall_then_the_nearer_then_the_lower_address() {
    // Leaders 0 (at 0 m), 1 (at 1,000 m), follower 2 (at 3,000 m).
    let at = |d0: f64, d1: f64| {
        [
            member(10, d0, A388),
            member(11, d1, B744),
            member(12, 3_000.0, B738),
        ]
    };
    let pick = |m: &[Member], r: &oa_terminal_aids::in_trail::Required, ok: bool| {
        bl(m, r, &[0, 1], 2, ok, None)
    };
    // Gaps 3,000 (leader 0) and 2,000 (leader 1). Minima 5,000 and 4,000: shortfalls 2,000 and
    // 2,000, a tie: the nearer, leader 1.
    let m = at(0.0, 1_000.0);
    let r = required_of(&[(0, 2, 5_000.0), (1, 2, 4_000.0)]);
    let b = pick(&m, &r, true).unwrap();
    assert_eq!(
        (b.leader, b.adjacent, b.gap_m, b.required_m),
        (1, true, 2_000.0, 4_000.0)
    );
    // One metre more for the far leader and it binds, one less and the near one does.
    let r = required_of(&[(0, 2, 5_001.0), (1, 2, 4_000.0)]);
    let b = pick(&m, &r, true).unwrap();
    assert_eq!(
        (b.leader, b.adjacent, b.gap_m, b.required_m),
        (0, false, 3_000.0, 5_001.0)
    );
    let r = required_of(&[(0, 2, 4_999.0), (1, 2, 4_000.0)]);
    assert_eq!(pick(&m, &r, true).unwrap().leader, 1);
    // The next float either side of the tie.
    let r = required_of(&[(0, 2, above(5_000.0)), (1, 2, 4_000.0)]);
    assert_eq!(pick(&m, &r, true).unwrap().leader, 0);
    let r = required_of(&[(0, 2, below(5_000.0)), (1, 2, 4_000.0)]);
    assert_eq!(pick(&m, &r, true).unwrap().leader, 1);
    // Both leaders at one distance and one shortfall: the lower address, whichever is listed first.
    for (a0, a1) in [(10, 11), (11, 10)] {
        let m = [
            member(a0, 1_000.0, A388),
            member(a1, 1_000.0, B744),
            member(12, 3_000.0, B738),
        ];
        let r = required_of(&[(0, 2, 4_000.0), (1, 2, 4_000.0)]);
        let b = pick(&m, &r, true).unwrap();
        assert_eq!(m[b.leader].address, 10, "{a0} {a1}");
    }
    // The same address at one distance and one shortfall (not a case the session gives, as it
    // refuses a duplicate address): the nearer, the adjacent one, is kept.
    let m = [
        member(10, 1_000.0, A388),
        member(10, 1_000.0, B744),
        member(12, 3_000.0, B738),
    ];
    let r = required_of(&[(0, 2, 4_000.0), (1, 2, 4_000.0)]);
    assert!(pick(&m, &r, true).unwrap().adjacent);
    // At one distance with different shortfalls the larger binds, whatever the address.
    let m = [
        member(10, 1_000.0, A388),
        member(11, 1_000.0, B744),
        member(12, 3_000.0, B738),
    ];
    let r = required_of(&[(0, 2, 4_000.0), (1, 2, 4_001.0)]);
    assert_eq!(pick(&m, &r, true).unwrap().leader, 1);
    // The adjacent pair cannot be checked: the other leader is the only candidate; both: none.
    let m = at(0.0, 1_000.0);
    let r = required_of(&[(0, 2, 1.0), (1, 2, 4_000.0)]);
    assert_eq!(pick(&m, &r, true).unwrap().leader, 1);
    let b = pick(&m, &r, false).unwrap();
    assert_eq!((b.leader, b.adjacent), (0, false));
    // A leader with a trouble, no type or a type with no minimum to this follower is skipped.
    let mut m = at(0.0, 1_000.0);
    m[0].trouble = Some(NotChecked::Coasting);
    let r = required_of(&[(0, 2, 9_000.0), (1, 2, 4_000.0)]);
    assert_eq!(pick(&m, &r, true).unwrap().leader, 1);
    assert_eq!(pick(&m, &r, false), None);
    let mut m = at(0.0, 1_000.0);
    m[0].ty = NONE;
    assert_eq!(pick(&m, &r, true).unwrap().leader, 1);
    let mut m = at(0.0, 1_000.0);
    m[0].ty = C172;
    assert_eq!(pick(&m, &r, true).unwrap().leader, 1);
    // A minimum that is not finite or past the library's largest is no candidate; the largest
    // itself and zero are.
    let m = at(0.0, 1_000.0);
    for (value, binds_far) in [
        (f64::NAN, false),
        (f64::INFINITY, false),
        (-1.0, false),
        (in_trail::MAX_REQUIRED_M, true),
        (above(in_trail::MAX_REQUIRED_M), false),
    ] {
        let r = required_of(&[(0, 2, value), (1, 2, 4_000.0)]);
        let b = pick(&m, &r, true).unwrap();
        assert_eq!(b.leader == 0, binds_far, "{value}");
    }
    let r = required_of(&[(0, 2, 0.0), (1, 2, 0.0)]);
    let b: Binding = pick(&m, &r, true).unwrap();
    // Both clear by their whole gap; the smaller gap is the larger shortfall.
    assert_eq!((b.leader, b.required_m), (1, 0.0));
    // Nothing ahead.
    assert_eq!(bl(&m, &r, &[], 2, true, None), None);
}

// The state a pair holds: entered at its bound, left past the bound plus the release margin, and
// the same as the stateless state from a pair with no hold.
// REQ: OA-DSP-170
#[test]
fn a_held_state_is_left_only_past_the_release_bound_exactly() {
    let (req, margin) = (7_000.0, 926.0);
    let st = |held, gap| cue_state_held(held, gap, req, margin);
    assert_eq!(RELEASE_M, 185.2);
    // From normal the entry bounds are the stateless ones, a unit either side.
    assert_eq!(st(CueState::Normal, below(req)), CueState::Alert);
    assert_eq!(st(CueState::Normal, req), CueState::Caution);
    assert_eq!(st(CueState::Normal, above(req)), CueState::Caution);
    assert_eq!(st(CueState::Normal, below(req + margin)), CueState::Caution);
    assert_eq!(st(CueState::Normal, req + margin), CueState::Normal);
    // The release bounds are not entry bounds: a normal pair at them stays as it is.
    assert_eq!(st(CueState::Normal, req + RELEASE_M), CueState::Caution);
    assert_eq!(
        st(CueState::Normal, req + margin + RELEASE_M),
        CueState::Normal
    );
    // An alert is kept under the required distance plus the release margin and left at it.
    assert_eq!(st(CueState::Alert, 0.0), CueState::Alert);
    assert_eq!(st(CueState::Alert, below(req)), CueState::Alert);
    assert_eq!(st(CueState::Alert, req), CueState::Alert);
    assert_eq!(st(CueState::Alert, above(req)), CueState::Alert);
    assert_eq!(st(CueState::Alert, below(req + RELEASE_M)), CueState::Alert);
    assert_eq!(st(CueState::Alert, req + RELEASE_M), CueState::Caution);
    assert_eq!(
        st(CueState::Alert, above(req + RELEASE_M)),
        CueState::Caution
    );
    assert_eq!(st(CueState::Alert, below(req + margin)), CueState::Caution);
    // Past the caution bound too, an alert leaves for normal (it is not held in a caution).
    assert_eq!(st(CueState::Alert, req + margin), CueState::Normal);
    assert_eq!(st(CueState::Alert, req + margin + 1.0), CueState::Normal);
    // A caution is kept under the caution bound plus the release margin and left at it, and an
    // alert is entered from it at the required distance as from any state.
    assert_eq!(st(CueState::Caution, below(req)), CueState::Alert);
    assert_eq!(st(CueState::Caution, req), CueState::Caution);
    assert_eq!(
        st(CueState::Caution, below(req + margin)),
        CueState::Caution
    );
    assert_eq!(st(CueState::Caution, req + margin), CueState::Caution);
    assert_eq!(
        st(CueState::Caution, above(req + margin)),
        CueState::Caution
    );
    assert_eq!(
        st(CueState::Caution, below(req + margin + RELEASE_M)),
        CueState::Caution
    );
    assert_eq!(
        st(CueState::Caution, req + margin + RELEASE_M),
        CueState::Normal
    );
    assert_eq!(
        st(CueState::Caution, above(req + margin + RELEASE_M)),
        CueState::Normal
    );
    // A caution margin under the release margin, outside the range a config may state (the pure
    // function is tested out there): the release bounds do not change. With 100 m,
    // an alert is left at 185.2 m (past the caution bound, so for normal) and a caution at 285.2 m.
    let small = |held, gap| cue_state_held(held, gap, req, 100.0);
    assert_eq!(
        small(CueState::Alert, below(req + RELEASE_M)),
        CueState::Alert
    );
    assert_eq!(small(CueState::Alert, req + RELEASE_M), CueState::Normal);
    assert_eq!(
        small(CueState::Caution, below(req + 100.0 + RELEASE_M)),
        CueState::Caution
    );
    assert_eq!(
        small(CueState::Caution, req + 100.0 + RELEASE_M),
        CueState::Normal
    );
    // A margin of one metre, the least a config states.
    assert_eq!(
        cue_state_held(CueState::Alert, below(req + RELEASE_M), req, 1.0),
        CueState::Alert
    );
    assert_eq!(
        cue_state_held(CueState::Alert, req + RELEASE_M, req, 1.0),
        CueState::Normal
    );
}

/// A388 behind nothing and a B738 `extra` metres past the 7.0 NM behind it, at `time_ns`.
fn scan(s: &mut WakeSession, time_ns: i64, extra: f64) -> WakeFrame {
    run(
        s,
        time_ns,
        &[
            track(2, 0, 500.0 + A_F_M + extra, 3_000),
            track(1, 0, 500.0, 3_000),
        ],
        &[(1, A388), (2, B738)],
    )
}

// A pair holding at a bound does not flicker, and each alert is logged once.
// REQ: OA-DSP-170, OA-DSP-158
#[test]
fn a_pair_at_a_bound_holds_its_state_and_the_log_holds_one_start_and_one_end() {
    let mut s = session();
    let mut t = 0;
    let mut go = |s: &mut WakeSession, extra: f64| {
        t += 1;
        let f = scan(s, t, extra);
        assert_eq!(f.cues.len(), 1, "{extra}");
        f.cues[0].state
    };
    // Entry at the bound as before: half a metre under, an alert.
    assert_eq!(go(&mut s, 3_000.0), CueState::Normal);
    assert_eq!(go(&mut s, 0.5), CueState::Caution);
    assert_eq!(go(&mut s, -0.5), CueState::Alert);
    // Oscillating across the entry bound, 50 m either side, for twenty scans: always an alert.
    for i in 0..20 {
        let extra = if i % 2 == 0 { 50.0 } else { -50.0 };
        assert_eq!(go(&mut s, extra), CueState::Alert, "{i}");
    }
    assert_eq!(s.log().len(), 1);
    assert_eq!(s.log()[0].event, WakeEvent::Start);
    // Just inside the release bound it is held; just outside it is a caution and ends.
    assert_eq!(go(&mut s, RELEASE_M - 0.5), CueState::Alert);
    assert_eq!(s.log().len(), 1);
    assert_eq!(go(&mut s, RELEASE_M + 0.5), CueState::Caution);
    assert_eq!(s.log().len(), 2);
    assert_eq!(s.log()[1].event, WakeEvent::End(EndReason::Cleared));
    // The caution holds across the caution bound, 50 m either side, and leaves past its release.
    for i in 0..20 {
        let extra = MARGIN_M + if i % 2 == 0 { 50.0 } else { -50.0 };
        assert_eq!(go(&mut s, extra), CueState::Caution, "{i}");
    }
    assert_eq!(go(&mut s, MARGIN_M + RELEASE_M - 0.5), CueState::Caution);
    assert_eq!(go(&mut s, MARGIN_M + RELEASE_M + 0.5), CueState::Normal);
    // Once normal it is entered again at the caution bound as at the first, not held.
    assert_eq!(go(&mut s, MARGIN_M + 0.5), CueState::Normal);
    assert_eq!(go(&mut s, MARGIN_M - 0.5), CueState::Caution);
    // And an alert again is a second start, after the end.
    assert_eq!(go(&mut s, -0.5), CueState::Alert);
    assert_eq!(s.log().len(), 3);
    assert_eq!(s.log()[2].event, WakeEvent::Start);
    // The log holds each of its records once: starts and ends alternate.
    let events: Vec<_> = s.log().iter().map(|e| e.event).collect();
    assert_eq!(
        events,
        [
            WakeEvent::Start,
            WakeEvent::End(EndReason::Cleared),
            WakeEvent::Start
        ]
    );
}

// A pair that dissolves loses its hold: a follower that leaves and comes back, and a pair with a
// new leader, start from the entry bounds.
// REQ: OA-DSP-170
#[test]
fn a_pair_that_dissolves_holds_nothing() {
    let mut s = session();
    assert_eq!(scan(&mut s, 1, -100.0).cues[0].state, CueState::Alert);
    // 100 m past the requirement is held.
    assert_eq!(scan(&mut s, 2, 100.0).cues[0].state, CueState::Alert);
    // The follower is gone for a scan, the alert ends, and it comes back 100 m past: a caution.
    run(&mut s, 3, &[track(1, 0, 500.0, 3_000)], &[(1, A388)]);
    assert_eq!(s.log().len(), 2);
    assert_eq!(s.log()[1].event, WakeEvent::End(EndReason::NoCue));
    assert_eq!(scan(&mut s, 4, 100.0).cues[0].state, CueState::Caution);
    assert_eq!(s.log().len(), 2);
    // A frame with no track product dissolves every pair too.
    let mut s = session();
    assert_eq!(scan(&mut s, 1, -100.0).cues[0].state, CueState::Alert);
    s.evaluate_rows(2, false, &[], &[], &[]);
    assert_eq!(scan(&mut s, 3, 100.0).cues[0].state, CueState::Caution);
    // A new leader: an A388 comes between, 100 m past its requirement behind it, while the pair
    // with the old leader was in alert. The pair with the new leader is a caution, not held.
    let mut s = session();
    assert_eq!(scan(&mut s, 1, -100.0).cues[0].state, CueState::Alert);
    let list = [(1, A388), (2, B738), (3, A388)];
    let frame = run(
        &mut s,
        2,
        &[
            track(2, 0, 500.0 + 1_000.0 + A_F_M + 100.0, 3_000),
            track(3, 0, 500.0 + 1_000.0, 3_000),
            track(1, 0, 500.0, 3_000),
        ],
        &list,
    );
    let c = frame.cues.iter().find(|c| c.follower == 2).unwrap();
    assert_eq!((c.leader, c.state), (3, CueState::Caution));
    // The pair (2, 1) alert ended, once.
    let ends = s
        .log()
        .iter()
        .filter(|e| matches!(e.event, WakeEvent::End(_)))
        .count();
    assert_eq!(ends, 1);
}

// A pair at normal holds nothing, so the hold list is only the pairs in alert or caution, and the
// buffers a frame writes keep their address and room through frames of a full final.
// REQ: OA-DSP-170
#[test]
fn a_frame_of_a_full_final_allocates_nothing() {
    let mut s = session();
    let before = s.buffers();
    let list: Vec<(u32, [u8; 4])> = (1..=16)
        .map(|a| (a, [A388, B744, B738, C172][a as usize % 4]))
        .collect();
    for (t, step) in [
        (1, 600.0),
        (2, 900.0),
        (3, 1_200.0),
        (4, 700.0),
        (5, 1_100.0),
    ] {
        let tracks: Vec<ObservedTrack> = (0..16u32)
            .map(|i| track(i + 1, 0, 500.0 + f64::from(i) * step, 3_000))
            .collect();
        let frame = run(&mut s, t, &tracks, &list);
        assert!(frame.cues.len() + frame.not_drawn() as usize >= 15);
        assert_eq!(s.buffers(), before, "frame {t}");
    }
    // A clone reserves its own and keeps them too.
    let mut copy = s.clone();
    let before = copy.buffers();
    run(&mut copy, 6, &[track(1, 0, 500.0, 3_000)], &list);
    assert_eq!(copy.buffers(), before);
}

// Over synthetic scenes of A388, B738, C172 repeating, count the cues whose binding leader is not
// the aircraft next ahead. Each C172 is held to the A388 two ahead of it past the B738 between.
// REQ: OA-DSP-156
#[test]
fn a_synthetic_final_counts_the_cues_not_bound_by_the_aircraft_next_ahead() {
    let scene = |count: u32, step: f64| {
        let mut s = session();
        let list: Vec<(u32, [u8; 4])> = (1..=count)
            .map(|a| (a, [A388, B738, C172][(a as usize - 1) % 3]))
            .collect();
        let tracks: Vec<ObservedTrack> = (0..count)
            .map(|i| track(i + 1, 0, 500.0 + f64::from(i) * step, 3_000))
            .collect();
        run(&mut s, 1, &tracks, &list)
    };
    // Six aircraft 3,000 m (1.6 NM) apart: C172s 3 and 6 are held to the A388s two and three
    // ahead (14,816 m against 6,000 and 9,000 m), not to the B738 next ahead (7,408 m against 3,000).
    let six = scene(6, 3_000.0);
    assert_eq!(six.non_adjacent, 2);
    let far: Vec<_> = six
        .cues
        .iter()
        .filter(|c| c.leader + 1 != c.follower)
        .map(|c| (c.leader, c.follower))
        .collect();
    assert_eq!(far, [(1, 3), (4, 6)]);
    assert_eq!(
        six.not_checked[2], 1,
        "the A388 behind the C172 has no minimum"
    );
    assert_eq!(
        six.status_text(),
        "WAKE 4 CUES, 1 NOT DRAWN NO WAKE MINIMUM 1 BINDING NOT ADJACENT 2 PREDICTION LEADER SLOW 9"
    );
    // Fifteen aircraft 1,200 m (0.65 NM) apart, as many as a 19 km final holds in a crowd: the five
    // C172s are all held past the B738 next ahead.
    let fifteen = scene(15, 1_200.0);
    assert_eq!(fifteen.non_adjacent, 5);
    assert!(fifteen
        .cues
        .iter()
        .filter(|c| c.leader + 1 != c.follower)
        .all(|c| c.follower % 3 == 0));
    assert!(fifteen.status_text().contains("BINDING NOT ADJACENT 5"));
    // None of it without a leader that needs more than the one between: B738s alone have no
    // minimum, and a pair of A388 then B738 repeated is held to the A388 next ahead.
    let two = scene(2, 3_000.0);
    assert_eq!(two.non_adjacent, 0);
    assert!(!two.status_text().contains("BINDING"));
}

/// The least required distance, metres, whose shortfall at `gap_m` is at least `bound`.
fn least_required(gap_m: f64, bound: f64) -> f64 {
    let mut r = gap_m + bound;
    while r - gap_m < bound {
        r = above(r);
    }
    while below(r) - gap_m >= bound {
        r = below(r);
    }
    r
}

// The leader a follower was held to stays binding until another's shortfall is at least the
// release margin more than its own, or it is no longer a candidate.
// REQ: OA-DSP-170
#[test]
fn a_held_leader_stays_binding_until_another_exceeds_it_by_the_release_margin() {
    // Leaders 10 at 0 m (gap 3,000) and 11 at 1,000 m (gap 2,000) of follower 12 at 3,000 m.
    let m = [
        member(10, 0.0, A388),
        member(11, 1_000.0, B744),
        member(12, 3_000.0, B738),
    ];
    let pick = |r: &oa_terminal_aids::in_trail::Required, held: Option<u32>| {
        bl(&m, r, &[0, 1], 2, true, held).unwrap().leader
    };
    // Held to the adjacent 11 (shortfall 2,000 against the far one's).
    let exact = least_required(3_000.0, 2_000.0 + RELEASE_M);
    for (far, want_far) in [
        (exact, true),
        (below(exact), false),
        (3_000.0 + 2_000.0 + 100.0, false),
        (3_000.0 + 2_000.0 + RELEASE_M - 0.5, false),
        (3_000.0 + 2_000.0 + RELEASE_M + 0.5, true),
        (3_000.0 + 2_000.0 + 1.0, false),
        (3_000.0 + 2_000.0 - 50.0, false),
    ] {
        let r = required_of(&[(0, 2, far), (1, 2, 4_000.0)]);
        assert_eq!(pick(&r, Some(11)) == 0, want_far, "{far}");
        // With no leader held the larger shortfall binds as before.
        assert_eq!(pick(&r, None) == 0, far > 5_000.0, "{far}");
    }
    // Held to the far one (shortfall 2,000), the adjacent one must exceed it by the same margin.
    let exact = least_required(2_000.0, 2_000.0 + RELEASE_M);
    for (near, want_near) in [
        (exact, true),
        (below(exact), false),
        (2_000.0 + 2_000.0 + 100.0, false),
        (2_000.0 + 2_000.0 + RELEASE_M + 0.5, true),
    ] {
        let r = required_of(&[(0, 2, 5_000.0), (1, 2, near)]);
        assert_eq!(pick(&r, Some(10)) == 1, want_near, "{near}");
    }
    // A held address that is not a candidate (not ahead, no type, no minimum) is no hold.
    let r = required_of(&[(0, 2, 9_000.0), (1, 2, 4_000.0)]);
    assert_eq!(pick(&r, Some(99)), 0);
    assert_eq!(pick(&r, Some(12)), 0);
    let mut gone = m;
    gone[1].ty = NONE;
    assert_eq!(bl(&gone, &r, &[0, 1], 2, true, Some(11)).unwrap().leader, 0);
    let mut troubled = m;
    troubled[0].trouble = Some(NotChecked::Coasting);
    let r = required_of(&[(0, 2, 5_000.0), (1, 2, 1.0)]);
    assert_eq!(
        bl(&troubled, &r, &[0, 1], 2, true, Some(10))
            .unwrap()
            .leader,
        1
    );
}

// The cue of a follower is never less severe than any candidate's: a leader held at a caution
// or a normal gives way to one that is in alert or caution, whatever the margin between their
// shortfalls, and the one that gives way to it is a new alert in the log.
// REQ: OA-DSP-170, OA-DSP-156
#[test]
fn a_held_leader_never_hides_a_more_severe_pair() {
    let r = required_of(&[(0, 2, A_I_M), (1, 2, F_I_M)]);
    let at = |d1: f64, d2: f64| {
        [
            member(10, 0.0, A388),
            member(11, d1, B738),
            member(12, d2, C172),
        ]
    };
    // Held to the B738 at a caution (7,458 m against 7,408 m: shortfall -50 m); the A388 is in
    // alert (14,716 m against 14,816 m: +100 m). 100 m is less than the release margin over -50 m,
    // and the A388 binds all the same.
    let m = at(7_258.0, 14_716.0);
    assert_eq!(bl(&m, &r, &[0, 1], 2, true, Some(11)).unwrap().leader, 0);
    assert_eq!(bl(&m, &r, &[0, 1], 2, true, None).unwrap().leader, 0);
    // Held to the A388 at an alert, the B738 at a caution does not take the cue.
    let m = at(7_208.0, 14_716.0);
    assert_eq!(bl(&m, &r, &[0, 1], 2, true, Some(10)).unwrap().leader, 0);
    // Held to the B738 at a normal (8,408 m: shortfall -1,000 m, past the 926 m margin) and the
    // A388 at a caution (15,716 m: -900 m): the A388 binds although -900 is under -1,000 + 185.2.
    let m = at(7_308.0, 15_716.0);
    let b = bl(&m, &r, &[0, 1], 2, true, Some(11)).unwrap();
    assert_eq!(b.leader, 0);
    assert_eq!(
        cue_state(b.gap_m, b.required_m, MARGIN_M),
        CueState::Caution
    );
    // At the margin exactly a pair is a normal and not a caution: held to the B738 at -1,000 m,
    // the A388 at -926 m (a normal) is no more severe, and 74 m is under the release margin.
    let m = at(7_308.0, 14_816.0 + 926.0);
    assert_eq!(bl(&m, &r, &[0, 1], 2, true, Some(11)).unwrap().leader, 1);
    // One metre short of it the A388 is a caution and binds.
    let m = at(7_308.0, 14_816.0 + 925.0);
    assert_eq!(bl(&m, &r, &[0, 1], 2, true, Some(11)).unwrap().leader, 0);
    // Through the session: the C172 is held to the B738 at a caution, then the gap to the A388
    // closes into an alert and the alert is logged as a start.
    let mut s = session();
    let scan = |s: &mut WakeSession, t: i64, g12: f64| {
        run(
            s,
            t,
            &[
                track(3, 0, 500.0 + g12 + 7_458.0, 3_000),
                track(2, 0, 500.0 + g12, 3_000),
                track(1, 0, 500.0, 3_000),
            ],
            &[(1, A388), (2, B738), (3, C172)],
        )
    };
    let f = scan(&mut s, 1, 7_608.0);
    let c = f.cues.iter().find(|c| c.follower == 3).unwrap();
    assert_eq!((c.leader, c.state), (2, CueState::Caution));
    assert!(s.log().iter().all(|e| e.follower != 3));
    let f = scan(&mut s, 2, 7_258.0);
    let c = f.cues.iter().find(|c| c.follower == 3).unwrap();
    assert_eq!((c.leader, c.state), (1, CueState::Alert));
    let starts: Vec<_> = s
        .log()
        .iter()
        .filter(|e| e.follower == 3)
        .map(|e| (e.leader, e.event))
        .collect();
    assert_eq!(starts, [(1, WakeEvent::Start)]);
}

// A candidate whose minimum the in-trail check cannot take is left out and counted by the
// library's reason, as an adjacent pair is.
// REQ: OA-DSP-156
#[test]
fn a_candidate_past_the_next_with_a_minimum_the_check_cannot_take_is_counted() {
    let m = [
        member(10, 0.0, A388),
        member(11, 1_000.0, B744),
        member(12, 3_000.0, B738),
    ];
    for (value, reason) in [
        (f64::NAN, in_trail::Refusal::RequiredNotFinite),
        (f64::INFINITY, in_trail::Refusal::RequiredNotFinite),
        (-1.0, in_trail::Refusal::RequiredOutOfRange),
        (
            above(in_trail::MAX_REQUIRED_M),
            in_trail::Refusal::RequiredOutOfRange,
        ),
    ] {
        let r = required_of(&[(0, 2, value), (1, 2, 4_000.0)]);
        let mut counts = in_trail::RefusalCounts::default();
        let b = binding_leader(
            &Ahead {
                members: &m,
                required: &r,
                order: &[0, 1],
                follower: 2,
                adjacent_ok: true,
                held: None,
                margin_m: MARGIN_M,
                final_index: 0,
                paired: &[],
            },
            &mut counts,
            &mut Tally::default(),
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(b.leader, 1);
        for other in in_trail::REFUSALS {
            let want = u32::from(other == reason);
            assert_eq!(
                in_trail::refusal_count(&counts, other),
                want,
                "{value} {other:?}"
            );
        }
        assert_eq!(counts.accepted, 0);
    }
    // The least and the greatest minimum it takes are not counted.
    for value in [0.0, in_trail::MAX_REQUIRED_M] {
        let r = required_of(&[(0, 2, value), (1, 2, 4_000.0)]);
        let mut counts = in_trail::RefusalCounts::default();
        let _ = binding_leader(
            &Ahead {
                members: &m,
                required: &r,
                order: &[0, 1],
                follower: 2,
                adjacent_ok: true,
                held: None,
                margin_m: MARGIN_M,
                final_index: 0,
                paired: &[],
            },
            &mut counts,
            &mut Tally::default(),
            &mut Vec::new(),
        );
        assert_eq!(counts, in_trail::RefusalCounts::default(), "{value}");
    }
}

fn three_scan(s: &mut WakeSession, t: i64, g12: f64) -> (u32, usize) {
    let f = run(
        s,
        t,
        &[
            track(3, 0, 500.0 + g12 + 7_000.0, 3_000),
            track(2, 0, 500.0 + g12, 3_000),
            track(1, 0, 500.0, 3_000),
        ],
        &[(1, A388), (2, B738), (3, C172)],
    );
    let cue = f.cues.iter().find(|c| c.follower == 3).unwrap();
    assert_eq!(cue.state, CueState::Alert);
    let logged = s.log().iter().filter(|e| e.follower == 3).count();
    (cue.leader, logged)
}

// Two leaders whose shortfalls trade places by less than the release margin do not swap the
// cue, and the log holds one start; a swap past it is one end and one start.
// REQ: OA-DSP-170
#[test]
fn leaders_trading_the_largest_shortfall_do_not_swap_the_cue_or_the_log() {
    // The B738 g12 behind the A388 and the C172 7,000 m behind it. The A388 binds by 14,816 -
    // (g12 + 7,000) and the B738 by 7,408 - 7,000 = 408: equal at g12 = 7,408.
    let mut s = session();
    let mut t = 0;
    let mut go = |s: &mut WakeSession, g12: f64| {
        t += 1;
        three_scan(s, t, g12)
    };
    // The first scan chooses the A388 (50 m more), then 50 m either side of equal: no swap.
    assert_eq!(go(&mut s, 7_358.0), (1, 1));
    for i in 0..10 {
        let g12 = if i % 2 == 0 { 7_458.0 } else { 7_358.0 };
        assert_eq!(go(&mut s, g12), (1, 1), "{i}");
    }
    // 184.7 m more for the B738: held. 185.5 m more: it binds, the A388's alert ends and the
    // B738's starts.
    assert_eq!(go(&mut s, 7_408.0 + 184.7), (1, 1));
    assert_eq!(go(&mut s, 7_408.0 + 185.5), (2, 3));
    let tail: Vec<_> = s
        .log()
        .iter()
        .filter(|e| e.follower == 3)
        .map(|e| (e.leader, e.event))
        .collect();
    assert_eq!(
        tail,
        [
            (1, WakeEvent::Start),
            (1, WakeEvent::End(EndReason::Cleared)),
            (2, WakeEvent::Start)
        ]
    );
    // Now held to the B738: oscillating around equal does not swap back, and the A388 binds again
    // only 185.5 m past it.
    for i in 0..10 {
        let g12 = if i % 2 == 0 { 7_358.0 } else { 7_458.0 };
        assert_eq!(go(&mut s, g12), (2, 3), "{i}");
    }
    assert_eq!(go(&mut s, 7_408.0 - 184.7), (2, 3));
    assert_eq!(go(&mut s, 7_408.0 - 185.5), (1, 5));
    // A held leader that leaves the final gives its place to the one that is left.
    let f = run(
        &mut s,
        99,
        &[
            track(3, 0, 500.0 + 14_400.0, 3_000),
            track(1, 0, 500.0, 3_000),
        ],
        &[(1, A388), (3, C172)],
    );
    assert_eq!((f.cues[0].leader, f.cues[0].follower), (1, 3));
}

// ---- the predicted gap at the leader's crossing and the gate (OA-DSP-171, OA-DSP-172) ----

/// A track `speed_mps` toward the threshold along 28R (flying west, so east is negative).
fn track_v(
    address: u32,
    distance_m: f64,
    altitude_ft: i32,
    speed_mps: f64,
    lateral_m: f64,
) -> ObservedTrack {
    let (lat_e7, lon_e7) = place(0, distance_m, lateral_m);
    ObservedTrack {
        east_mmps: (-speed_mps * 1000.0) as i32,
        ..ObservedTrack {
            lat_e7,
            lon_e7,
            ..track(address, 0, distance_m, altitude_ft)
        }
    }
}

/// A session over one wide final, 4 km either side, 19 km long, so that aircraft on lines far apart
/// are in one region (the gate is what pairs them or not).
fn wide_session() -> Box<WakeSession> {
    let text = "caution_margin_m 926\nfinal WIDE lat_e7=419000000 lon_e7=-879000000 course_mdeg=270000 length_m=19000 half_width_m=4000 floor_ft=0 ceiling_ft=10000\n";
    WakeSession::new(&parse_config(text.as_bytes()).unwrap(), 16).unwrap()
}

// The gap at the leader's crossing: the leader's time to the threshold at its speed, the follower
// that much nearer at its own, and not predicted where it is not to be trusted.
// REQ: OA-DSP-171
#[test]
fn the_gap_at_the_crossing_is_predicted_and_each_refusal_is_its_own() {
    use crate::wake_session::{predicted_gap, Prediction};
    let at = |l, vl, f, vf| predicted_gap(l, vl, f, vf);
    // 3,000 m at 50 m/s is 60 s; the follower at 60 m/s closes 3,600 m: 9,000 to 5,400.
    assert_eq!(
        at(3_000.0, Some(50.0), 9_000.0, Some(60.0)),
        Prediction::Gap(5_400.0)
    );
    // A follower that is not closing is not credited with opening: standing still or moving away.
    assert_eq!(
        at(3_000.0, Some(50.0), 9_000.0, Some(0.0)),
        Prediction::Gap(9_000.0)
    );
    assert_eq!(
        at(3_000.0, Some(50.0), 9_000.0, Some(-10.0)),
        Prediction::Gap(9_000.0)
    );
    // A leader on the threshold has crossed: the gap now, with or without a velocity.
    assert_eq!(at(0.0, None, 9_000.0, None), Prediction::Gap(9_000.0));
    assert_eq!(
        at(0.0, Some(0.0), 9_000.0, Some(80.0)),
        Prediction::Gap(9_000.0)
    );
    assert_eq!(
        at(-1.0, Some(50.0), 9_000.0, Some(80.0)),
        Prediction::Gap(9_001.0)
    );
    assert_ne!(
        at(0.5, Some(50.0), 9_000.0, Some(80.0)),
        Prediction::Gap(9_000.0)
    );
    // No velocity for either.
    assert_eq!(
        at(3_000.0, None, 9_000.0, Some(60.0)),
        Prediction::NoVelocity
    );
    assert_eq!(
        at(3_000.0, Some(50.0), 9_000.0, None),
        Prediction::NoVelocity
    );
    assert_eq!(at(3_000.0, None, 9_000.0, None), Prediction::NoVelocity);
    // The least leader speed is 20 m/s, inclusive; under it, zero and receding are slow.
    assert_eq!(
        at(1_000.0, Some(20.0), 9_000.0, Some(60.0)),
        Prediction::Gap(9_000.0 - 3_000.0)
    );
    for v in [below(20.0), 19.9, 0.0, -5.0] {
        assert_eq!(
            at(1_000.0, Some(v), 9_000.0, Some(60.0)),
            Prediction::LeaderSlow,
            "{v}"
        );
    }
    // The horizon is 120 s, inclusive: 2,400 m at 20 m/s is exactly 120 s.
    assert_eq!(
        at(2_400.0, Some(20.0), 9_000.0, Some(60.0)),
        Prediction::Gap(9_000.0 - 7_200.0)
    );
    assert_eq!(
        at(above(2_400.0), Some(20.0), 9_000.0, Some(60.0)),
        Prediction::OverHorizon
    );
    assert_eq!(
        at(12_000.0, Some(100.0), 19_000.0, Some(60.0)),
        Prediction::Gap(19_000.0 - 7_200.0)
    );
    assert_eq!(
        at(12_001.0, Some(100.0), 19_000.0, Some(60.0)),
        Prediction::OverHorizon
    );
    // No velocity is said before a slow leader.
    assert_eq!(
        at(1_000.0, Some(1.0), 9_000.0, None),
        Prediction::NoVelocity
    );
    // A slow leader is said before the horizon.
    assert_eq!(
        at(19_000.0, Some(1.0), 9_000.0, Some(60.0)),
        Prediction::LeaderSlow
    );
}

// The state from the gap now and the predicted gap: the prediction raises an alert and never lowers
// anything, and a predicted alert is held to the required distance plus the release margin.
// REQ: OA-DSP-171
#[test]
fn a_predicted_alert_is_entered_at_the_minimum_held_to_the_release_and_never_lowers_the_gap_now() {
    use crate::wake_session::cue_state_predicted;
    let (req, margin) = (7_000.0, 926.0);
    let st = |held, gap, pred| cue_state_predicted(held, Basis::Predicted, gap, pred, req, margin);
    // A gap now of 20,000 m is normal; the predicted gap raises it exactly under the minimum.
    assert_eq!(
        st(CueState::Normal, 20_000.0, Some(below(req))),
        (CueState::Alert, Basis::Predicted)
    );
    assert_eq!(
        st(CueState::Normal, 20_000.0, Some(req)),
        (CueState::Normal, Basis::Now)
    );
    assert_eq!(
        st(CueState::Normal, 20_000.0, Some(above(req))),
        (CueState::Normal, Basis::Now)
    );
    assert_eq!(
        st(CueState::Normal, 20_000.0, None),
        (CueState::Normal, Basis::Now)
    );
    // Over a caution now it is still raised, and not lowered by a predicted gap that is long.
    assert_eq!(
        st(CueState::Normal, 7_500.0, Some(below(req))),
        (CueState::Alert, Basis::Predicted)
    );
    assert_eq!(
        st(CueState::Normal, 7_500.0, Some(50_000.0)),
        (CueState::Caution, Basis::Now)
    );
    // An alert from the gap now is an alert on that basis, whatever the prediction.
    assert_eq!(
        st(CueState::Normal, below(req), Some(50_000.0)),
        (CueState::Alert, Basis::Now)
    );
    assert_eq!(
        st(CueState::Normal, below(req), Some(below(req))),
        (CueState::Alert, Basis::Now)
    );
    assert_eq!(
        st(CueState::Normal, below(req), None),
        (CueState::Alert, Basis::Now)
    );
    assert_eq!(
        st(CueState::Normal, 0.0, Some(-5.0)),
        (CueState::Alert, Basis::Now)
    );
    // Held: the gap now keeps an alert to the release bound, and the predicted gap alone keeps it
    // under the same bound, a unit either side.
    assert_eq!(
        st(CueState::Alert, 20_000.0, Some(below(req + RELEASE_M))),
        (CueState::Alert, Basis::Predicted)
    );
    assert_eq!(
        st(CueState::Alert, 20_000.0, Some(req + RELEASE_M)),
        (CueState::Normal, Basis::Now)
    );
    assert_eq!(
        st(CueState::Alert, 20_000.0, Some(above(req + RELEASE_M))),
        (CueState::Normal, Basis::Now)
    );
    assert_eq!(
        st(CueState::Alert, 20_000.0, None),
        (CueState::Normal, Basis::Now)
    );
    // The held alert is not given to a pair that held none, nor to a caution.
    assert_eq!(
        st(CueState::Normal, 20_000.0, Some(req + RELEASE_M - 1.0)),
        (CueState::Normal, Basis::Now)
    );
    assert_eq!(
        st(CueState::Caution, 20_000.0, Some(req + RELEASE_M - 1.0)),
        (CueState::Normal, Basis::Now)
    );
    // The gap now holds an alert to its own release bound on its own basis.
    assert_eq!(
        st(CueState::Alert, req + RELEASE_M - 1.0, Some(50_000.0)),
        (CueState::Alert, Basis::Now)
    );
    assert_eq!(
        st(CueState::Alert, req + RELEASE_M, Some(50_000.0)),
        (CueState::Caution, Basis::Now)
    );
}

fn member_at(address: u32, lateral_m: f64, altitude_ft: i32, ty: [u8; 4]) -> Member {
    Member {
        address,
        lateral_m,
        altitude_ft,
        ty,
        ..EMPTY_MEMBER
    }
}

// The gate: a follower more than 2,500 ft (762 m) from the leader's path, or 1,000 ft (500 ft for
// a category E leader) or more below its altitude, is not paired; above it, never.
// REQ: OA-DSP-172
#[test]
fn the_gate_refuses_at_762_m_and_at_1000_ft_below_and_500_for_category_e() {
    use crate::wake_session::{gate, Gated};
    const B752: [u8; 4] = *b"B752"; // category E
    let g = |l: &Member, f: &Member| gate(l, f, false);
    let lead = member_at(1, 0.0, 3_000, A388);
    // Lateral: 762 m is within, a unit over is not, either side of the leader's path.
    for (lateral, want) in [
        (0.0, None),
        (761.999, None),
        (762.0, None),
        (above(762.0), Some(Gated::Lateral)),
        (763.0, Some(Gated::Lateral)),
        (-762.0, None),
        (-above(762.0), Some(Gated::Lateral)),
    ] {
        assert_eq!(
            g(&lead, &member_at(2, lateral, 3_000, B738)),
            want,
            "{lateral}"
        );
    }
    // The offset is the difference of the two aircraft's, not the follower's alone.
    let off = member_at(1, 400.0, 3_000, A388);
    assert_eq!(g(&off, &member_at(2, 400.0 + 762.0, 3_000, B738)), None);
    assert_eq!(g(&off, &member_at(2, 400.0 - 762.0, 3_000, B738)), None);
    assert_eq!(
        g(&off, &member_at(2, 400.0 + 763.0, 3_000, B738)),
        Some(Gated::Lateral)
    );
    assert_eq!(
        g(&off, &member_at(2, -363.0, 3_000, B738)),
        Some(Gated::Lateral)
    );
    // Vertical, leader A to D: 999 ft below is paired, 1,000 is not; above is never refused.
    for (alt, want) in [
        (3_000, None),
        (2_001, None),
        (2_000, Some(Gated::Vertical)),
        (1_999, Some(Gated::Vertical)),
        (0, Some(Gated::Vertical)),
        (3_001, None),
        (9_000, None),
    ] {
        assert_eq!(g(&lead, &member_at(2, 0.0, alt, B738)), want, "{alt}");
    }
    // A category E leader: 499 ft below is paired, 500 is not.
    let e = member_at(1, 0.0, 3_000, B752);
    assert_eq!(g(&e, &member_at(2, 0.0, 2_501, C172)), None);
    assert_eq!(
        g(&e, &member_at(2, 0.0, 2_500, C172)),
        Some(Gated::Vertical)
    );
    // Leaders of the other categories: 1,000.
    for ty in [B744, *b"A306", B738, C172] {
        let l = member_at(1, 0.0, 3_000, ty);
        assert_eq!(g(&l, &member_at(2, 0.0, 2_001, B738)), None, "{ty:?}");
        assert_eq!(
            g(&l, &member_at(2, 0.0, 2_000, B738)),
            Some(Gated::Vertical),
            "{ty:?}"
        );
    }
    // Both at once is the lateral reason.
    assert_eq!(
        g(&lead, &member_at(2, 800.0, 0, B738)),
        Some(Gated::Lateral)
    );
    // Pressure altitudes far apart do not overflow.
    assert_eq!(
        g(
            &member_at(1, 0.0, i32::MAX, A388),
            &member_at(2, 0.0, i32::MIN, B738)
        ),
        Some(Gated::Vertical)
    );
}

// The gate counts the pairs it refuses, once each, only for pairs that could otherwise be checked,
// in each direction and for aircraft past the one next ahead.
// REQ: OA-DSP-172
#[test]
fn the_gate_counts_each_refused_pair_once_and_only_a_pair_that_could_be_checked() {
    let r = required_of(&[(0, 2, 5_000.0), (1, 2, 4_000.0)]);
    let tally = |m: &[Member], ok: bool| {
        let mut t = Tally::default();
        let b = binding_leader(
            &Ahead {
                members: m,
                required: &r,
                order: &[0, 1],
                follower: 2,
                adjacent_ok: ok,
                held: None,
                margin_m: MARGIN_M,
                final_index: 0,
                paired: &[],
            },
            &mut in_trail::RefusalCounts::default(),
            &mut t,
            &mut Vec::new(),
        );
        (b.map(|b| b.leader), t)
    };
    let at = |lat0: f64, alt0: i32, lat1: f64, alt1: i32| {
        [
            Member {
                distance_m: 0.0,
                ..member_at(10, lat0, alt0, A388)
            },
            Member {
                distance_m: 1_000.0,
                ..member_at(11, lat1, alt1, B744)
            },
            Member {
                distance_m: 3_000.0,
                ..member_at(12, 0.0, 3_000, B738)
            },
        ]
    };
    // Nothing refused.
    let (b, t) = tally(&at(0.0, 3_000, 0.0, 3_000), true);
    assert_eq!((b, t.gated_lateral, t.gated_vertical), (Some(1), 0, 0));
    // The adjacent leader refused laterally: the far one binds and the refusal is counted once.
    let (b, t) = tally(&at(0.0, 3_000, 800.0, 3_000), true);
    assert_eq!((b, t.gated_lateral, t.gated_vertical), (Some(0), 1, 0));
    // Both refused: no leader, two counted, one for each reason.
    let (b, t) = tally(&at(900.0, 3_000, 0.0, 4_100), true);
    assert_eq!((b, t.gated_lateral, t.gated_vertical), (None, 1, 1));
    // The adjacent pair that cannot be checked is not a pair to gate: only the far one is counted.
    let (b, t) = tally(&at(900.0, 3_000, 0.0, 3_000), false);
    assert_eq!((b, t.gated_lateral, t.gated_vertical), (None, 1, 0));
    // A far leader that cannot be checked (no type) is not gated or counted.
    let mut m = at(900.0, 3_000, 0.0, 3_000);
    m[0].ty = NONE;
    let (b, t) = tally(&m, true);
    assert_eq!((b, t.gated_lateral, t.gated_vertical), (Some(1), 0, 0));
}

fn gate_frame(s: &mut WakeSession, t: i64, tracks: &[ObservedTrack]) -> WakeFrame {
    run(s, t, tracks, &[(1, A388), (2, B738)])
}

// Aircraft on parallel lines in one wide region are paired only within the gate, and the pairs
// refused are counted and said on the row.
// REQ: OA-DSP-172
#[test]
fn aircraft_on_parallel_lines_in_one_region_are_paired_only_inside_the_gate() {
    // A388 then B738, 3,000 m apart: an alert if paired.
    let lines = |lateral: f64, alt: i32| {
        [
            track_v(2, 6_000.0, alt, 0.0, lateral),
            track_v(1, 3_000.0, 3_000, 0.0, 0.0),
        ]
    };
    let mut s = wide_session();
    let f = gate_frame(&mut s, 1, &lines(0.0, 3_000));
    assert_eq!((f.cues.len(), f.cues[0].state), (1, CueState::Alert));
    assert_eq!(
        f.tally,
        Tally {
            no_velocity: 1,
            ..Tally::default()
        }
    );
    // 700 m apart (a single runway): paired. 762 m: paired. A metre over: refused and counted.
    for (lateral, paired) in [
        (700.0, true),
        (762.0, true),
        (763.0, false),
        (1_000.0, false),
        (-763.0, false),
    ] {
        let mut s = wide_session();
        let f = gate_frame(&mut s, 1, &lines(lateral, 3_000));
        assert_eq!(f.cues.len(), usize::from(paired), "{lateral}");
        assert_eq!(f.tally.gated_lateral, u32::from(!paired), "{lateral}");
        assert_eq!(f.not_drawn(), 0, "a pair refused is not an unchecked pair");
        if !paired {
            assert!(
                f.status_text().contains("GATED LATERAL 1"),
                "{}",
                f.status_text()
            );
            assert!(s.log().is_empty());
        }
    }
    // Stacked: the follower 1,000 ft below the leader is refused, 999 is paired.
    for (alt, paired) in [(2_001, true), (2_000, false), (0, false), (4_000, true)] {
        let mut s = wide_session();
        let f = gate_frame(&mut s, 1, &lines(0.0, alt));
        assert_eq!(f.cues.len(), usize::from(paired), "{alt}");
        assert_eq!(f.tally.gated_vertical, u32::from(!paired), "{alt}");
    }
    // An alert in force ends, as no cue, when the pair is refused.
    let mut s = wide_session();
    gate_frame(&mut s, 1, &lines(0.0, 3_000));
    assert_eq!(s.log().len(), 1);
    gate_frame(&mut s, 2, &lines(1_000.0, 3_000));
    assert_eq!(s.log().len(), 2);
    assert_eq!(s.log()[1].event, WakeEvent::End(EndReason::NoCue));
}

// The leader is 2,000 m from the threshold at 50 m/s, 40 s from it. The follower 14,000 m behind it
// is normal now, and closing at 80 m/s it is 12,800 m behind at the crossing, 164 m under the
// 12,964 m of an A388 then a B738: an alert from the prediction alone.
fn predicted_frame(s: &mut WakeSession, t: i64, follower_mps: f64, gap_m: f64) -> WakeFrame {
    run(
        s,
        t,
        &[
            track_v(2, 2_000.0 + gap_m, 3_000, follower_mps, 0.0),
            track_v(1, 2_000.0, 3_000, 50.0, 0.0),
        ],
        &[(1, A388), (2, B738)],
    )
}

// The cue alerts on the predicted gap as well as on the gap now, with its basis, in the log.
// REQ: OA-DSP-171, OA-DSP-158
#[test]
fn a_gap_that_will_be_short_at_the_crossing_is_an_alert_on_the_prediction_and_logged_so() {
    let mut s = session();
    let f = predicted_frame(&mut s, 1, 80.0, 14_000.0);
    let cue = f.cues[0];
    assert_eq!((cue.state, cue.basis), (CueState::Alert, Basis::Predicted));
    assert!((cue.gap_m - 14_000.0).abs() < 0.1, "{}", cue.gap_m);
    assert!(
        (cue.basis_gap_m - 12_800.0).abs() < 0.1,
        "{}",
        cue.basis_gap_m
    );
    assert_eq!(f.tally, Tally::default());
    assert_eq!(s.log().len(), 1);
    let e = s.log()[0];
    assert_eq!((e.event, e.basis), (WakeEvent::Start, Basis::Predicted));
    assert!((e.gap_m - 12_800.0).abs() < 0.1);
    assert!(s
        .log_tsv()
        .ends_with(&format!("\t{:.1}\t12964.0\tPREDICTED\n", e.gap_m)));
    // The same aircraft with the follower no faster than the leader is normal now and then.
    let mut s = session();
    let f = predicted_frame(&mut s, 1, 50.0, 14_000.0);
    assert_eq!(
        (f.cues[0].state, f.cues[0].basis),
        (CueState::Normal, Basis::Now)
    );
    assert!(s.log().is_empty());
    // At the edge: the gap at the crossing is 16,000 - 40 vF, under 12,964 m from 75.9 m/s.
    for (vf, alert) in [(80.0, true), (76.0, true), (75.8, false), (70.0, false)] {
        let mut s = session();
        let f = predicted_frame(&mut s, 1, vf, 14_000.0);
        assert_eq!(f.cues[0].basis == Basis::Predicted, alert, "{vf}");
    }
}

// The prediction never lowers the gap now: a pair under its minimum now is an alert whatever the
// aircraft's speeds, and the basis is the gap now.
// REQ: OA-DSP-171
#[test]
fn the_prediction_never_drops_an_alert_on_the_gap_now() {
    // 12,000 m behind an A388 under 12,964 m, but the follower is far slower than the leader, so
    // the gap at the crossing would be much more.
    for vf in [0.0, 10.0, 30.0, 50.0, 80.0] {
        let mut s = session();
        let f = predicted_frame(&mut s, 1, vf, 12_000.0);
        let c = f.cues[0];
        assert_eq!((c.state, c.basis), (CueState::Alert, Basis::Now), "{vf}");
        assert!((c.basis_gap_m - 12_000.0).abs() < 0.1, "{vf}");
    }
    // Over a caution now, the prediction raises it and a long predicted gap leaves it.
    let mut s = session();
    let f = predicted_frame(&mut s, 1, 0.0, 13_500.0);
    assert_eq!(
        (f.cues[0].state, f.cues[0].basis),
        (CueState::Caution, Basis::Now)
    );
    let mut s = session();
    let f = predicted_frame(&mut s, 1, 80.0, 13_500.0);
    assert_eq!(
        (f.cues[0].state, f.cues[0].basis),
        (CueState::Alert, Basis::Predicted)
    );
}

// A predicted alert is held, one start and one end however the predicted gap wanders by less than
// the release margin, and a basis that changes inside one alert is the same alert.
// REQ: OA-DSP-171, OA-DSP-170
#[test]
fn a_predicted_alert_is_held_and_the_log_holds_it_once() {
    let mut s = session();
    let mut t = 0;
    let mut go = |s: &mut WakeSession, vf: f64, gap: f64| {
        t += 1;
        predicted_frame(s, t, vf, gap).cues[0]
    };
    // The gap at the crossing is gap - (vF - 50) x 40: 12,800 at 80 m/s from 14,000.
    assert_eq!(go(&mut s, 80.0, 14_000.0).basis, Basis::Predicted);
    // 100 m over the minimum (13,064): held, then under it again, ten times.
    for i in 0..10 {
        let gap = if i % 2 == 0 { 14_264.0 } else { 14_000.0 };
        let c = go(&mut s, 80.0, gap);
        assert_eq!(
            (c.state, c.basis),
            (CueState::Alert, Basis::Predicted),
            "{i}"
        );
    }
    assert_eq!(s.log().len(), 1);
    // Past the release bound (predicted 13,149.2): released.
    let c = go(&mut s, 80.0, 14_000.0 + 400.0);
    assert_ne!(c.state, CueState::Alert);
    assert_eq!(s.log().len(), 2);
    assert_eq!(s.log()[1].event, WakeEvent::End(EndReason::Cleared));
    assert_eq!(s.log()[1].basis, Basis::Predicted);
    // The gap now falls under the minimum while the prediction holds: the same alert, now on the gap
    // now, no second start.
    let mut s = session();
    assert_eq!(
        predicted_frame(&mut s, 1, 80.0, 14_000.0).cues[0].basis,
        Basis::Predicted
    );
    assert_eq!(
        predicted_frame(&mut s, 2, 80.0, 12_900.0).cues[0].basis,
        Basis::Now
    );
    assert_eq!(s.log().len(), 1);
    assert_eq!(s.log()[0].basis, Basis::Predicted);
}

// A crossing not predicted is counted under its own reason, once for each pair, and said on the status
// row. No velocity is a degradation and reaches the track-loss row by itself; a slow leader and one over
// the horizon are normal operation and are on the status row only.
// REQ: OA-DSP-171
#[test]
fn a_crossing_not_predicted_is_counted_by_reason_and_only_no_velocity_reaches_the_track_loss_row() {
    let run_with = |leader_mps: f64, follower_mps: f64, leader_d: f64| {
        let mut s = session();
        run(
            &mut s,
            1,
            &[
                track_v(2, leader_d + 14_000.0, 3_000, follower_mps, 0.0),
                track_v(1, leader_d, 3_000, leader_mps, 0.0),
            ],
            &[(1, A388), (2, B738)],
        )
    };
    let f = run_with(0.0, 50.0, 2_000.0);
    assert_eq!(f.tally.no_velocity, 1);
    assert_eq!(
        f.status_text(),
        "WAKE 1 CUES, 0 NOT DRAWN PREDICTION NO VELOCITY 1"
    );
    let f = run_with(19.0, 50.0, 2_000.0);
    assert_eq!(
        (
            f.tally.slow_leader,
            f.tally.no_velocity,
            f.tally.over_horizon
        ),
        (1, 0, 0)
    );
    assert_eq!(
        f.status_text(),
        "WAKE 1 CUES, 0 NOT DRAWN PREDICTION LEADER SLOW 1"
    );
    let f = run_with(-30.0, 50.0, 2_000.0);
    assert_eq!(f.tally.slow_leader, 1);
    let f = run_with(20.0, 50.0, 2_000.0);
    assert_eq!(f.tally, Tally::default());
    // 2,400 m at 20 m/s is 120 s; 2,420 m is over. (Positions are to a centimetre: the margin is 10 m.)
    let f = run_with(20.0, 50.0, 2_390.0);
    assert_eq!(f.tally, Tally::default());
    let f = run_with(20.0, 50.0, 2_410.0);
    assert_eq!(f.tally.over_horizon, 1);
    assert_eq!(
        f.status_text(),
        "WAKE 1 CUES, 0 NOT DRAWN PREDICTION OVER HORIZON 1"
    );
    // The track-loss row (OA-DSP-158): no velocity alone reaches it; the rest are the status row's.
    let f = run_with(0.0, 50.0, 2_000.0);
    assert_eq!(
        f.strip_text(0).as_deref(),
        Some("WAKE 1 CUES, 0 NOT DRAWN PREDICTION NO VELOCITY 1")
    );
    assert_eq!(
        f.strip_text(2).as_deref(),
        Some("WAKE 1 CUES, 0 NOT DRAWN PREDICTION NO VELOCITY 1 OFF PICTURE 2")
    );
    for f in [
        run_with(19.0, 50.0, 2_000.0),
        run_with(20.0, 50.0, 2_410.0),
        run_with(20.0, 50.0, 2_000.0),
    ] {
        assert_eq!(f.tally.no_velocity, 0);
        assert_eq!(f.strip_text(0), None, "{}", f.status_text());
    }
    assert!(run_with(19.0, 50.0, 2_000.0)
        .status_text()
        .ends_with("PREDICTION LEADER SLOW 1"));
    // The gate's refusals are the status row's too.
    let mut s = wide_session();
    let f = gate_frame(
        &mut s,
        1,
        &[
            track_v(2, 6_000.0, 3_000, 60.0, 900.0),
            track_v(1, 3_000.0, 3_000, 50.0, 0.0),
        ],
    );
    assert_eq!(f.tally.gated_lateral, 1);
    assert_eq!(f.strip_text(0), None, "{}", f.status_text());
    assert_eq!(f.status_text(), "WAKE 0 CUES, 0 NOT DRAWN GATED LATERAL 1");
}

// The speed along the final is the east and north velocity projected on the course, and exactly
// zero east and north is no velocity.
// REQ: OA-DSP-171
#[test]
fn the_speed_along_the_final_is_the_velocity_on_the_course() {
    use crate::wake_session::{along_speed, geometry, project_speed};
    // A course with sin 0.6 and cos 0.8: east 1 and north 2 m/s is 2.2 m/s along it.
    for (east, north, want) in [
        (1.0, 2.0, 2.2),
        (-1.0, 2.0, 1.0),
        (1.0, -2.0, -1.0),
        (5.0, 0.0, 3.0),
        (0.0, 5.0, 4.0),
        (0.0, 0.0, 0.0),
    ] {
        let v = project_speed(0.6, 0.8, east, north);
        assert!((v - want).abs() < 1e-12, "{east} {north} {v}");
    }
    // On the first final (course 270) flying toward the threshold is east to west: 60 m/s west is
    // 60 m/s along it, and the same velocity the other way is -60. Exactly zero is none.
    let cfg = config();
    let fin = geometry(0, &cfg.finals()[0]).unwrap();
    let at = Geo {
        lat_deg: 41.9,
        lon_deg: -87.9,
    };
    let along = |e, n| along_speed(&fin, at, e, n);
    assert!((along(-60_000, 0).unwrap() - 60.0).abs() < 1e-6);
    assert!((along(60_000, 0).unwrap() + 60.0).abs() < 1e-6);
    assert!(along(0, 60_000).unwrap().abs() < 1e-6);
    assert_eq!(along(0, 0), None);
    assert!(along(0, 1).is_some());
    assert!(along(1, 0).is_some());
}

// The velocity is mapped to the final's plane as the final monitor does, so that the two read one
// velocity: at 19 km from the threshold the mapping differs from the true east and north by
// the plane's own scale, and the speed is the mapped one.
// REQ: OA-DSP-171
#[test]
fn the_speed_is_the_velocity_mapped_to_the_plane_at_the_aircraft() {
    use crate::wake_session::{along_speed, geometry, project_speed};
    use oa_runway::plane::true_velocity_to_local;
    let cfg = config();
    let fin = geometry(0, &cfg.finals()[0]).unwrap();
    let plane = plane_new(41.9, -87.9).unwrap();
    // 19 km back along the final and 6 km north of its line.
    let geo = to_geo(
        &plane,
        Local {
            east_m: 12_000.0,
            north_m: 12_000.0,
        },
    )
    .unwrap();
    let (east, north) = (-100.0, 30.0);
    let mapped = true_velocity_to_local(&plane, geo, east, north).unwrap();
    let want = project_speed(-1.0, 0.0, mapped.east_m, mapped.north_m);
    let got = along_speed(&fin, geo, -100_000, 30_000).unwrap();
    assert!((got - want).abs() < 1e-9, "{got} {want}");
    // And it is not the unmapped one: the scale at that place is worth over 0.03 m/s here.
    assert!((got - 100.0).abs() > 0.03, "{got}");
}

// The prediction makes a candidate an alert and its shortfall the greater of the two: the leader
// that binds is the one with the greatest shortfall at the crossing, and a predicted gap exactly at
// the minimum is no alert.
// REQ: OA-DSP-171
#[test]
fn the_binding_leader_is_the_greater_shortfall_at_the_crossing_and_a_gap_at_the_minimum_is_none() {
    let moving = |address, distance_m, speed_mps| Member {
        distance_m,
        speed_mps: Some(speed_mps),
        ..member_at(address, 0.0, 3_000, if address == 12 { B738 } else { A388 })
    };
    let bind = |m: &[Member], r: &[(usize, usize, f64)]| {
        let required = required_of(r);
        binding_leader(
            &Ahead {
                members: m,
                required: &required,
                order: &[0, 1],
                follower: 2,
                adjacent_ok: true,
                held: None,
                margin_m: MARGIN_M,
                final_index: 0,
                paired: &[],
            },
            &mut in_trail::RefusalCounts::default(),
            &mut Tally::default(),
            &mut Vec::new(),
        )
        .unwrap()
    };
    // The follower at 14,000 m and 100 m/s, the leaders at 50 m/s, normal now. Leader 0 will be
    // 1,000 m short (8,000 against 9,000) and leader 1 900 m short (3,100 against 4,000), but the
    // ratio of the two figures is the other way about.
    let m = [
        moving(10, 3_000.0, 50.0),
        moving(11, 5_450.0, 50.0),
        moving(12, 14_000.0, 100.0),
    ];
    let b = bind(&m, &[(0, 2, 9_000.0), (1, 2, 4_000.0)]);
    assert_eq!(b.leader, 0);
    assert!((b.predicted_m.unwrap() - 8_000.0).abs() < 1e-9);
    // A predicted gap exactly the minimum is no alert and so no more severe than a caution now:
    // leader 1 is 8,000 at the crossing against 8,000 and leader 0 is in caution now.
    let m = [
        moving(10, 500.0, 50.0),
        moving(11, 3_000.0, 50.0),
        moving(12, 14_000.0, 100.0),
    ];
    let b = bind(&m, &[(0, 2, 12_900.0), (1, 2, 8_000.0)]);
    assert_eq!(b.leader, 0);
    // A unit under the minimum is an alert and binds.
    let b = bind(&m, &[(0, 2, 12_900.0), (1, 2, above(8_000.0))]);
    assert_eq!(b.leader, 1);
}

// An alert is held on the prediction only if it entered or was last raised on it: one held on the
// gap now is released as without the prediction.
// REQ: OA-DSP-171, OA-DSP-170
#[test]
fn an_alert_held_on_the_gap_now_is_not_held_on_the_prediction() {
    use crate::wake_session::cue_state_predicted;
    let (req, margin) = (13_064.0, 926.0);
    let st = |held, basis, gap, pred| cue_state_predicted(held, basis, gap, pred, req, margin);
    let hold = req + RELEASE_M;
    // Held on the gap now: a predicted gap inside the release bound does not keep it, whatever the
    // gap now (released to caution here, and to normal beyond the caution margin).
    assert_eq!(
        st(CueState::Alert, Basis::Now, 13_300.0, Some(13_100.0)),
        (CueState::Caution, Basis::Now)
    );
    assert_eq!(
        st(CueState::Alert, Basis::Now, 20_000.0, Some(13_100.0)),
        (CueState::Normal, Basis::Now)
    );
    // Held on the prediction: kept to the release bound, exactly, and not past it.
    assert_eq!(
        st(CueState::Alert, Basis::Predicted, 13_300.0, Some(13_100.0)),
        (CueState::Alert, Basis::Predicted)
    );
    assert_eq!(
        st(
            CueState::Alert,
            Basis::Predicted,
            13_300.0,
            Some(below(hold))
        ),
        (CueState::Alert, Basis::Predicted)
    );
    assert_eq!(
        st(CueState::Alert, Basis::Predicted, 13_300.0, Some(hold)),
        (CueState::Caution, Basis::Now)
    );
    // Either basis is raised again by a predicted gap under the minimum.
    for basis in [Basis::Now, Basis::Predicted] {
        assert_eq!(
            st(CueState::Alert, basis, 20_000.0, Some(below(req))),
            (CueState::Alert, Basis::Predicted)
        );
    }
    // A basis means nothing without an alert held.
    for held in [CueState::Normal, CueState::Caution] {
        assert_eq!(
            st(held, Basis::Predicted, 20_000.0, Some(13_100.0)),
            (CueState::Normal, Basis::Now)
        );
    }
}

// The same through frames: the gap at the crossing is the follower's distance less its speed over
// the leader's 40 s, so a follower speed sets it.
fn at_prediction(s: &mut WakeSession, t: i64, gap_m: f64, predicted_m: f64) -> WakeCue {
    let vf = (2_000.0 + gap_m - predicted_m) / 40.0;
    predicted_frame(s, t, vf, gap_m).cues[0]
}

// An alert from the gap now, released as on main although the prediction stays inside the release
// bound; an alert raised on the prediction is held on it; and each way between the two.
// REQ: OA-DSP-171, OA-DSP-170
#[test]
fn the_basis_of_a_held_alert_decides_whether_the_prediction_holds_it() {
    // 12,964 m is the minimum: now 12,900 (alert), then 13,300 (past the release bound of 13,149.2
    // and within the caution margin) with 13,100 predicted throughout (inside the release bound).
    let mut s = session();
    let c = at_prediction(&mut s, 1, 12_900.0, 13_100.0);
    assert_eq!((c.state, c.basis), (CueState::Alert, Basis::Now));
    let c = at_prediction(&mut s, 2, 13_300.0, 13_100.0);
    assert_eq!(
        (c.state, c.basis),
        (CueState::Caution, Basis::Now),
        "released as on main"
    );
    assert_eq!(s.log().len(), 2);
    assert_eq!(s.log()[1].event, WakeEvent::End(EndReason::Cleared));
    assert_eq!(s.log()[1].basis, Basis::Now);
    // Now to predicted: raised by a predicted gap under the minimum (12,900), then held on it.
    let mut s = session();
    assert_eq!(
        at_prediction(&mut s, 1, 12_900.0, 20_000.0).basis,
        Basis::Now
    );
    let c = at_prediction(&mut s, 2, 13_300.0, 12_900.0);
    assert_eq!((c.state, c.basis), (CueState::Alert, Basis::Predicted));
    let c = at_prediction(&mut s, 3, 13_300.0, 13_100.0);
    assert_eq!(
        (c.state, c.basis),
        (CueState::Alert, Basis::Predicted),
        "held on it"
    );
    let c = at_prediction(&mut s, 4, 13_300.0, 13_150.0);
    assert_eq!(
        (c.state, c.basis),
        (CueState::Caution, Basis::Now),
        "released past it"
    );
    // One alert throughout, started on the gap now.
    assert_eq!(s.log().len(), 2);
    assert_eq!(
        (s.log()[0].event, s.log()[0].basis),
        (WakeEvent::Start, Basis::Now)
    );
    // Predicted to now: the gap now falls under the minimum while it is held on the prediction,
    // and from then on it is held on the gap now.
    let mut s = session();
    assert_eq!(
        at_prediction(&mut s, 1, 13_300.0, 12_900.0).basis,
        Basis::Predicted
    );
    let c = at_prediction(&mut s, 2, 12_900.0, 13_100.0);
    assert_eq!((c.state, c.basis), (CueState::Alert, Basis::Now));
    let c = at_prediction(&mut s, 3, 13_300.0, 13_100.0);
    assert_eq!(
        (c.state, c.basis),
        (CueState::Caution, Basis::Now),
        "no longer held on it"
    );
    assert_eq!(s.log().len(), 2);
    assert_eq!(s.log()[0].basis, Basis::Predicted);
}

/// One frame of the gate's pair: the leader (A388) 3,000 m on the final and the follower (B738)
/// 3,000 m behind it, the follower `lateral_m` to one side and at `altitude_ft`.
fn gate_pair(s: &mut WakeSession, t: i64, lateral_m: f64, altitude_ft: i32) -> WakeFrame {
    gate_frame(
        s,
        t,
        &[
            track_v(2, 6_000.0, altitude_ft, 0.0, lateral_m),
            track_v(1, 3_000.0, 3_000, 0.0, 0.0),
        ],
    )
}

// A pair paired on the last scan stays paired until it is clearly outside the gate; a new pair
// enters only inside it.
// REQ: OA-DSP-172
#[test]
fn a_paired_pair_leaves_the_gate_only_100_m_or_100_ft_past_it() {
    use crate::wake_session::{gate, Gated};
    let lead = member_at(1, 0.0, 3_000, A388);
    let e = member_at(1, 0.0, 3_000, *b"B752");
    let f = |lateral, alt| member_at(2, lateral, alt, B738);
    // Lateral, was paired: 862 m is in, a unit over is out; a new pair's edge is 762 m.
    assert_eq!(gate(&lead, &f(862.0, 3_000), true), None);
    assert_eq!(
        gate(&lead, &f(above(862.0), 3_000), true),
        Some(Gated::Lateral)
    );
    assert_eq!(gate(&lead, &f(-862.0, 3_000), true), None);
    assert_eq!(
        gate(&lead, &f(-above(862.0), 3_000), true),
        Some(Gated::Lateral)
    );
    assert_eq!(gate(&lead, &f(762.0, 3_000), false), None);
    assert_eq!(
        gate(&lead, &f(above(762.0), 3_000), false),
        Some(Gated::Lateral)
    );
    assert_eq!(gate(&lead, &f(800.0, 3_000), false), Some(Gated::Lateral));
    // Vertical, was paired: 1,099 ft below is in, 1,100 is out; a new pair's edge is 1,000.
    assert_eq!(gate(&lead, &f(0.0, 1_901), true), None);
    assert_eq!(gate(&lead, &f(0.0, 1_900), true), Some(Gated::Vertical));
    assert_eq!(gate(&lead, &f(0.0, 2_001), false), None);
    assert_eq!(gate(&lead, &f(0.0, 2_000), false), Some(Gated::Vertical));
    assert_eq!(gate(&lead, &f(0.0, 1_950), false), Some(Gated::Vertical));
    // Category E: 599 below is in, 600 is out, once paired; 500 for a new pair.
    assert_eq!(gate(&e, &f(0.0, 2_401), true), None);
    assert_eq!(gate(&e, &f(0.0, 2_400), true), Some(Gated::Vertical));
    assert_eq!(gate(&e, &f(0.0, 2_501), false), None);
    assert_eq!(gate(&e, &f(0.0, 2_500), false), Some(Gated::Vertical));
    // The lateral reason is still first.
    assert_eq!(gate(&lead, &f(900.0, 0), true), Some(Gated::Lateral));
}

// Through frames: a pair at the edge of the gate that jitters across it keeps one alert, one start
// and no end, laterally and vertically; one that has left the gate clearly is out until it is
// inside the gate again; and a pair that was not there on the last scan is new.
// REQ: OA-DSP-172
#[test]
fn a_pair_jittering_at_the_edge_of_the_gate_keeps_one_alert_and_one_that_left_is_new_again() {
    // 760 and 764 m either side of the 762 m edge.
    let mut s = wide_session();
    for (t, lateral) in [760.0, 764.0, 760.0, 764.0, 764.0, 760.0]
        .into_iter()
        .enumerate()
    {
        let f = gate_pair(&mut s, t as i64 + 1, lateral, 3_000);
        assert_eq!(f.cues.len(), 1, "{lateral}");
        assert_eq!(f.tally.gated_lateral, 0, "{lateral}");
    }
    assert_eq!(s.log().len(), 1);
    assert_eq!(s.log()[0].event, WakeEvent::Start);
    // 900 and 1,000 ft below the leader's 3,000 ft, either side of the 1,000 ft edge.
    let mut s = wide_session();
    for (t, alt) in [2_100, 2_000, 2_100, 2_000, 2_000, 2_100]
        .into_iter()
        .enumerate()
    {
        let f = gate_pair(&mut s, t as i64 + 1, 0.0, alt);
        assert_eq!(f.cues.len(), 1, "{alt}");
        assert_eq!(f.tally.gated_vertical, 0, "{alt}");
    }
    assert_eq!(s.log().len(), 1);
    // A pair first seen over the edge is not paired, however it came: 764 m, then 1,000 ft.
    let mut s = wide_session();
    let f = gate_pair(&mut s, 1, 764.0, 3_000);
    assert_eq!((f.cues.len(), f.tally.gated_lateral), (0, 1));
    let f = gate_pair(&mut s, 2, 0.0, 2_000);
    assert_eq!((f.cues.len(), f.tally.gated_vertical), (0, 1));
    assert!(s.log().is_empty());
    // Clearly out (900 m) ends the alert; then 800 m is a new pair and is refused; 760 is paired.
    let mut s = wide_session();
    gate_pair(&mut s, 1, 760.0, 3_000);
    let f = gate_pair(&mut s, 2, 900.0, 3_000);
    assert_eq!((f.cues.len(), f.tally.gated_lateral), (0, 1));
    assert_eq!(s.log().len(), 2);
    assert_eq!(s.log()[1].event, WakeEvent::End(EndReason::NoCue));
    let f = gate_pair(&mut s, 3, 800.0, 3_000);
    assert_eq!((f.cues.len(), f.tally.gated_lateral), (0, 1));
    let f = gate_pair(&mut s, 4, 760.0, 3_000);
    assert_eq!(f.cues.len(), 1);
    assert_eq!(s.log().len(), 3);
    // A frame without the pair forgets it: after 760, nobody, then 800 is a new pair and refused.
    let mut s = wide_session();
    gate_pair(&mut s, 1, 760.0, 3_000);
    gate_frame(&mut s, 2, &[]);
    let f = gate_pair(&mut s, 3, 800.0, 3_000);
    assert_eq!((f.cues.len(), f.tally.gated_lateral), (0, 1));
    // And 860 m and 1,090 ft are kept when paired (and the same pairs are refused when new).
    let mut s = wide_session();
    gate_pair(&mut s, 1, 760.0, 3_000);
    assert_eq!(gate_pair(&mut s, 2, 860.0, 3_000).cues.len(), 1);
    assert_eq!(gate_pair(&mut s, 3, 864.0, 3_000).cues.len(), 0);
    let mut s = wide_session();
    gate_pair(&mut s, 1, 0.0, 2_100);
    assert_eq!(gate_pair(&mut s, 2, 0.0, 1_910).cues.len(), 1);
    assert_eq!(gate_pair(&mut s, 3, 0.0, 1_899).cues.len(), 0);
}

// The pair lists hold every pair of a full frame: 120 pairs of 16 aircraft on a final, on
// the 8 finals 960, and the session reserves exactly that so that a frame allocates nothing.
// REQ: OA-DSP-172
#[test]
fn the_pair_lists_are_reserved_for_every_pair_of_a_full_frame() {
    use crate::wake_session::MAX_PAIRS;
    use oa_terminal_aids::in_trail::MAX_AIRCRAFT;
    assert_eq!(MAX_PAIRS, 960);
    assert_eq!(
        MAX_PAIRS,
        MAX_FINALS * (MAX_AIRCRAFT * (MAX_AIRCRAFT - 1) / 2)
    );
    let s = session();
    let b = s.buffers();
    assert!(b[4].1 >= 960 && b[5].1 >= 960, "{b:?}");
    assert!(b[4].1 < 2 * 960 && b[5].1 < 2 * 960, "{b:?}");
}

// The pairs that passed the gate are kept within the list's reserve and never grow it: with room
// for one, two pairs keep the first and the list is not reallocated.
// REQ: OA-DSP-172
#[test]
fn the_passed_pairs_never_grow_the_list_past_its_reserve() {
    let r = required_of(&[(0, 2, 5_000.0), (1, 2, 4_000.0)]);
    let m = [
        Member {
            distance_m: 0.0,
            ..member_at(10, 0.0, 3_000, A388)
        },
        Member {
            distance_m: 1_000.0,
            ..member_at(11, 0.0, 3_000, B744)
        },
        Member {
            distance_m: 9_000.0,
            ..member_at(12, 0.0, 3_000, B738)
        },
    ];
    let mut now = Vec::with_capacity(1);
    let (cap, ptr) = (now.capacity(), now.as_ptr());
    let b = binding_leader(
        &Ahead {
            members: &m,
            required: &r,
            order: &[0, 1],
            follower: 2,
            adjacent_ok: true,
            held: None,
            margin_m: MARGIN_M,
            final_index: 0,
            paired: &[],
        },
        &mut in_trail::RefusalCounts::default(),
        &mut Tally::default(),
        &mut now,
    );
    assert!(b.is_some());
    assert_eq!((now.len(), now.capacity(), now.as_ptr()), (1, cap, ptr));
    // With room for both, both are kept.
    let mut now = Vec::with_capacity(2);
    let _ = binding_leader(
        &Ahead {
            members: &m,
            required: &r,
            order: &[0, 1],
            follower: 2,
            adjacent_ok: true,
            held: None,
            margin_m: MARGIN_M,
            final_index: 0,
            paired: &[],
        },
        &mut in_trail::RefusalCounts::default(),
        &mut Tally::default(),
        &mut now,
    );
    assert_eq!(now.len(), 2);
}
