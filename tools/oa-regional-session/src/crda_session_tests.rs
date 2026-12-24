//! The converging-runway ghost in the session (OA-DSP-130): the config file's every refusal, the
//! ghost's position for both approaches and both modes at the region's edges, each reason a ghost
//! is not kept, the capacity, the status row, and the log record of the config's digest.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::crda_session::{
    parse_config, refusal_name, stopped_name, CrdaConfig, CrdaFrame, CrdaGhost, CrdaSession,
    PairMode, Stopped, MAX_CONFIG_BYTES, MAX_GHOSTS, MAX_PAIRS, STOPPED,
};
use crate::input_log::LogInput;
use crate::surveillance::ObservedTrack;
use oa_runway::plane::{plane_new, to_geo, to_local, Geo, Local};
use oa_terminal_aids::crda::REFUSALS;
use oa_track_core::{NONE_I32, O_COAST, O_MOVE_UNCONFIRMED, O_RADAR_DISAGREES, O_UNCERTAIN};

/// Pair 1 is a crossing pair, tie: 28R flies west (270 degrees true) 10 km long and 500 m either
/// side; 33 flies 330 degrees 8 km long and 400 m either side, from a point about 1.1 km north.
/// Pair 2 is far away, stagger 300 m, and runs east on one approach, north on the other.
const GOOD: &str = "\
# a crossing pair and a staggered pair; the courses are degrees TRUE in thousandths
pair
mode tie
approach 28R lat_e7=419500000 lon_e7=-879000000 course_mdeg=270000 length_m=10000 half_width_m=500 floor_ft=-2000 ceiling_ft=60000
approach 33 lat_e7=419600000 lon_e7=-879000000 course_mdeg=330000 length_m=8000 half_width_m=400 floor_ft=-2000 ceiling_ft=60000

pair
mode stagger 300
approach 09 lat_e7=400000000 lon_e7=-1000000000 course_mdeg=90000 length_m=5000 half_width_m=300 floor_ft=-2000 ceiling_ft=60000
approach 18 lat_e7=400100000 lon_e7=-1000000000 course_mdeg=0 length_m=5000 half_width_m=300 floor_ft=-2000 ceiling_ft=60000
";

fn config() -> CrdaConfig {
    parse_config(GOOD.as_bytes()).unwrap()
}

fn session() -> Box<CrdaSession> {
    CrdaSession::new(&config()).unwrap()
}

fn refusal(text: &str) -> String {
    parse_config(text.as_bytes()).unwrap_err()
}

// REQ: OA-FLT-064
#[test]
fn the_config_is_read_exactly_and_its_digest_is_the_files() {
    let c = config();
    assert_eq!(c.sha256(), oa_sha256::sha256(GOOD.as_bytes()));
    assert_eq!(c.pairs().len(), 2);
    let first = &c.pairs()[0];
    assert_eq!(first.mode, PairMode::Tie);
    assert_eq!(&first.approaches[0].name, b"28R\0\0\0\0\0");
    assert_eq!(first.approaches[0].lat_e7, 419_500_000);
    assert_eq!(first.approaches[0].lon_e7, -879_000_000);
    assert_eq!(first.approaches[0].course_mdeg, 270_000);
    assert_eq!(first.approaches[0].length_m, 10_000);
    assert_eq!(first.approaches[0].half_width_m, 500);
    assert_eq!(first.approaches[1].course_mdeg, 330_000);
    assert_eq!(c.pairs()[1].mode, PairMode::Stagger { distance_m: 300 });
    // One changed byte is another digest, and the same bytes the same one.
    let other = GOOD.replace("length_m=8000", "length_m=8001");
    assert_ne!(parse_config(other.as_bytes()).unwrap().sha256(), c.sha256());
    assert_eq!(config(), c);
    let text = CrdaSession::settings_text(&c);
    assert!(text.starts_with(&format!(
        "crda_config_sha256\t{}\ncrda_pairs\t2\ncrda_pair_1\tmode tie | 28R lat_e7=419500000 ",
        oa_sha256::to_hex(&c.sha256())
    )));
    assert!(text.contains(
        "course_mdeg=270000 (true) length_m=10000 half_width_m=500 floor_ft=-2000 ceiling_ft=60000 (pressure altitude)"
    ));
    assert!(text.contains("crda_pair_2\tmode stagger 300 m | 09 "));
}

// Each line kind refused with its number: an unknown line, a repeated mode, a third approach, a
// mode or approach before any pair, a repeated name, a key missing, out of order or repeated, and
// a number that is not a whole number.
// REQ: OA-FLT-064
#[test]
fn every_kind_of_bad_line_is_refused_with_its_number() {
    let a = "approach A lat_e7=1 lon_e7=2 course_mdeg=3 length_m=4 half_width_m=5 floor_ft=-2000 ceiling_ft=60000";
    let b = "approach B lat_e7=1 lon_e7=2 course_mdeg=3 length_m=4 half_width_m=5 floor_ft=-2000 ceiling_ft=60000";
    let c = "approach C lat_e7=1 lon_e7=2 course_mdeg=3 length_m=4 half_width_m=5 floor_ft=-2000 ceiling_ft=60000";
    let cases: Vec<(String, &str)> = vec![
        (format!("pair\nmode tie\n{a}\n{b}\nrunway 5\n"), "line 5: not pair"),
        (format!("pair\nmode tie\nmode tie\n{a}\n{b}\n"), "line 3: the pair's mode is repeated; give it once"),
        (format!("pair\nmode tie\n{a}\n{b}\n{c}\n"), "line 5: the pair has a third approach; name two"),
        (format!("mode tie\npair\n{a}\n{b}\n"), "line 1: mode before any pair; put the mode after its pair"),
        (format!("{a}\n"), "line 1: approach before any pair; put the approach after its pair"),
        (format!("pair\nmode tie\n{a}\n{a}\n"), "line 4: approach A is repeated; name each approach once"),
        (format!("pair\nmode tie\n{a}\n{b}\npair\nmode tie\n{a}\n{c}\n"), "line 7: approach A is repeated; name each approach once"),
        (format!("pair\n{a}\n{b}\n"), "line 1: the pair has no mode"),
        (format!("\n\npair\nmode tie\n{a}\n"), "line 3: the pair has one approach, not two"),
        ("pair\nmode tie\n".to_owned(), "line 1: the pair has no approach, not two"),
        (format!("pair\nmode tie\n{a}\n{b}\npair\nmode tie\n{c}\n"), "line 5: the pair has one approach"),
        ("pair\nmode wide\n".to_owned(), "line 2: mode is not `mode tie`"),
        ("pair\nmode stagger\n".to_owned(), "line 2: mode is not `mode tie`"),
        ("pair\nmode tie 5\n".to_owned(), "line 2: mode is not `mode tie`"),
        ("pair\nmode stagger +5\n".to_owned(), "line 2: stagger +5 is not a whole number"),
        ("pair\nmode stagger 5.5\n".to_owned(), "line 2: stagger 5.5 is not a whole number"),
        ("pair\nmode stagger 0\n".to_owned(), "line 2: stagger 0 is not a whole number"),
        ("pair\nmode stagger 20001\n".to_owned(), "line 2: stagger 20001 is not a whole number"),
        ("pair\nmode tie\napproach\n".to_owned(), "line 3: approach has no name"),
        ("pair\nmode tie\napproach a\n".to_owned(), "line 3: a is not one to eight capital"),
        ("pair\nmode tie\napproach NINECHARS\n".to_owned(), "line 3: NINECHARS is not one to eight"),
        ("pair\nmode tie\napproach A\n".to_owned(), "line 3: lat_e7= is missing"),
        ("pair\nmode tie\napproach A lon_e7=2\n".to_owned(), "line 3: expected lat_e7=NUMBER, found lon_e7=2"),
        ("pair\nmode tie\napproach A lat_e7=1 lat_e7=1\n".to_owned(), "line 3: expected lon_e7=NUMBER, found lat_e7=1"),
        ("pair\nmode tie\napproach A lat_e7=1 lon_e7=2 course_mdeg=3 length_m=4\n".to_owned(), "line 3: half_width_m= is missing"),
        ("pair\nmode tie\napproach A lat_e7=1 lon_e7=2 course_mdeg=3 length_m=4 half_width_m=5\n".to_owned(), "line 3: floor_ft= is missing"),
        ("pair\nmode tie\napproach A lat_e7=1 lon_e7=2 course_mdeg=3 length_m=4 half_width_m=5 floor_ft=0\n".to_owned(), "line 3: ceiling_ft= is missing"),
        ("pair\nmode tie\napproach A lat_e7=1 lon_e7=2 course_mdeg=3 length_m=4 half_width_m=5 ceiling_ft=9 floor_ft=0\n".to_owned(), "line 3: expected floor_ft=NUMBER, found ceiling_ft=9"),
        ("pair\nmode tie\napproach A lat_e7=1 lon_e7=2 course_mdeg=3 length_m=4 half_width_m=5 floor_ft=100 ceiling_ft=100\n".to_owned(), "line 3: floor_ft=100 is not below ceiling_ft=100; give a floor below the ceiling"),
        ("pair\nmode tie\napproach A lat_e7=1 lon_e7=2 course_mdeg=3 length_m=4 half_width_m=5 floor_ft=101 ceiling_ft=100\n".to_owned(), "line 3: floor_ft=101 is not below ceiling_ft=100; give a floor below the ceiling"),
        ("pair\nmode tie\napproach A lat_e7=1 lon_e7=2 course_mdeg=3 length_m=4 half_width_m=5 floor_ft=-2001 ceiling_ft=100\n".to_owned(), "line 3: floor_ft=-2001 is outside -2000 to 60000"),
        ("pair\nmode tie\napproach A lat_e7=1 lon_e7=2 course_mdeg=3 length_m=4 half_width_m=5 floor_ft=0 ceiling_ft=60001\n".to_owned(), "line 3: ceiling_ft=60001 is outside -2000 to 60000"),
        ("pair\nmode tie\napproach A lat_e7=1 lon_e7=2 course_mdeg=3 length_m=4 half_width_m=5 floor_ft=+1 ceiling_ft=60000\n".to_owned(), "line 3: floor_ft=+1 is not a whole number"),
        (format!("pair\nmode tie\n{a} extra=1\n"), "line 3: approach has more than"),
        ("pair\nmode tie\napproach A lat_e7=+1 lon_e7=2 course_mdeg=3 length_m=4 half_width_m=5 floor_ft=-2000 ceiling_ft=60000\n".to_owned(), "line 3: lat_e7=+1 is not a whole number"),
        ("pair\nmode tie\napproach A lat_e7=1.5 lon_e7=2 course_mdeg=3 length_m=4 half_width_m=5 floor_ft=-2000 ceiling_ft=60000\n".to_owned(), "line 3: lat_e7=1.5 is not a whole number"),
        ("pair\nmode tie\napproach A lat_e7= lon_e7=2 course_mdeg=3 length_m=4 half_width_m=5 floor_ft=-2000 ceiling_ft=60000\n".to_owned(), "line 3: lat_e7= is not a whole number"),
        ("pair\nmode tie\napproach A lat_e7=99999999999 lon_e7=2 course_mdeg=3 length_m=4 half_width_m=5 floor_ft=-2000 ceiling_ft=60000\n".to_owned(), "line 3: lat_e7=99999999999 is outside"),
        (String::new(), "crda config names no pair; add a pair and start again"),
        ("# nothing\n\n".to_owned(), "crda config names no pair; add a pair and start again"),
    ];
    for (text, expect) in &cases {
        let got = refusal(text);
        assert!(
            got.contains(expect),
            "{text:?}: expected {expect:?} in {got:?}"
        );
    }
    assert_eq!(
        parse_config(&[0xff, 0xfe]).unwrap_err(),
        "crda config line 1: not UTF-8"
    );
    assert_eq!(
        parse_config(b"# note\n# more\n\npair\xE2\x82\n\xFF\n").unwrap_err(),
        "crda config line 4: not UTF-8"
    );
}

// Both sides of every number's limit: the last value accepted and the first refused.
// REQ: OA-FLT-064
#[test]
fn every_number_is_refused_one_past_its_limit_and_accepted_at_it() {
    let line = |lat: i64, lon: i64, course: i64, length: i64, half: i64| {
        format!(
            "pair\nmode tie\napproach A lat_e7={lat} lon_e7={lon} course_mdeg={course} length_m={length} half_width_m={half} floor_ft=-2000 ceiling_ft=60000\napproach B lat_e7=0 lon_e7=0 course_mdeg=0 length_m=1 half_width_m=1 floor_ft=-2000 ceiling_ft=60000\n"
        )
    };
    let ok = |lat, lon, course, length, half| {
        parse_config(line(lat, lon, course, length, half).as_bytes())
    };
    assert!(ok(800_000_000, 1_800_000_000, 359_999, 20_000, 20_000).is_ok());
    assert!(ok(-800_000_000, -1_800_000_000, 0, 1, 1).is_ok());
    for (text, key) in [
        (
            line(800_000_001, 0, 0, 1, 1),
            "lat_e7=800000001 is outside -800000000 to 800000000",
        ),
        (
            line(-800_000_001, 0, 0, 1, 1),
            "lat_e7=-800000001 is outside",
        ),
        (
            line(0, 1_800_000_001, 0, 1, 1),
            "lon_e7=1800000001 is outside",
        ),
        (
            line(0, -1_800_000_001, 0, 1, 1),
            "lon_e7=-1800000001 is outside",
        ),
        (
            line(0, 0, 360_000, 1, 1),
            "course_mdeg=360000 is outside 0 to 359999",
        ),
        (line(0, 0, -1, 1, 1), "course_mdeg=-1 is outside"),
        (line(0, 0, 0, 0, 1), "length_m=0 is outside 1 to 20000"),
        (line(0, 0, 0, 20_001, 1), "length_m=20001 is outside"),
        (line(0, 0, 0, 1, 0), "half_width_m=0 is outside 1 to 20000"),
        (line(0, 0, 0, 1, 20_001), "half_width_m=20001 is outside"),
    ] {
        let got = refusal(&text);
        assert!(
            got.starts_with("crda config line 3: ") && got.contains(key),
            "{key}: {got}"
        );
    }
    // The stagger.
    let stagger = |m: u32| {
        parse_config(format!("pair\nmode stagger {m}\napproach A lat_e7=0 lon_e7=0 course_mdeg=0 length_m=1 half_width_m=1 floor_ft=-2000 ceiling_ft=60000\napproach B lat_e7=0 lon_e7=0 course_mdeg=0 length_m=1 half_width_m=1 floor_ft=-2000 ceiling_ft=60000\n").as_bytes())
    };
    assert!(stagger(1).is_ok() && stagger(20_000).is_ok());
    assert!(stagger(0).is_err() && stagger(20_001).is_err());
}

// The byte limit and the pair limit, one under and one over.
// REQ: OA-FLT-064
#[test]
fn the_file_and_the_pair_count_are_bounded() {
    let pair = |n: usize| {
        format!(
            "pair\nmode tie\napproach A{n} lat_e7=0 lon_e7=0 course_mdeg=0 length_m=1 half_width_m=1 floor_ft=-2000 ceiling_ft=60000\napproach B{n} lat_e7=0 lon_e7=0 course_mdeg=0 length_m=1 half_width_m=1 floor_ft=-2000 ceiling_ft=60000\n"
        )
    };
    let many = |count: usize| (0..count).map(pair).collect::<String>();
    assert_eq!(
        parse_config(many(MAX_PAIRS).as_bytes())
            .unwrap()
            .pairs()
            .len(),
        MAX_PAIRS
    );
    let nine = refusal(&many(MAX_PAIRS + 1));
    assert!(
        nine.contains(&format!(
            "line {}: more than {MAX_PAIRS} pairs; remove pairs",
            MAX_PAIRS * 4 + 1
        )),
        "{nine}"
    );
    let mut exact = many(1);
    while exact.len() < MAX_CONFIG_BYTES {
        exact.insert(0, '\n');
    }
    assert_eq!(exact.len(), MAX_CONFIG_BYTES);
    assert!(parse_config(exact.as_bytes()).is_ok());
    exact.insert(0, '\n');
    assert!(refusal(&exact).contains("4097 bytes, over the 4096 allowed"));
}

// A pair whose region does not fit its local plane, or whose approaches are too far apart, is
// refused by the session, naming the pair and approach.
// REQ: OA-FLT-064
#[test]
fn a_region_that_does_not_fit_the_local_plane_is_refused_by_name() {
    let far = GOOD.replace("lat_e7=419600000", "lat_e7=425600000");
    let got = CrdaSession::new(&parse_config(far.as_bytes()).unwrap())
        .err()
        .unwrap();
    assert!(got.contains("crda pair 1 approach"), "{got}");
    // The midpoint is 33 km from each; one more metre of length changes nothing there, but a
    // region that reaches past 20 km from the midpoint is refused by its reach.
    let long = GOOD.replace(
        "length_m=10000 half_width_m=500",
        "length_m=20000 half_width_m=500",
    );
    let got = CrdaSession::new(&parse_config(long.as_bytes()).unwrap())
        .err()
        .unwrap();
    assert!(got.contains("crda pair 1 approach 28R reaches"), "{got}");
    assert!(got.contains("past the plane's 20000 m"), "{got}");
}

/// The test's own oracle for pair 1 or 2: the plane about the midpoint of the two references.
struct Oracle {
    plane: oa_runway::plane::Plane,
    refs: [(f64, f64); 2],
    courses: [f64; 2],
}

fn oracle(pair: usize) -> Oracle {
    let all = config();
    let spec = &all.pairs()[pair];
    let [a, b] = spec.approaches;
    let mid = |x: i32, y: i32| f64::from(((i64::from(x) + i64::from(y)) / 2) as i32) / 1e7;
    let plane = plane_new(mid(a.lat_e7, b.lat_e7), mid(a.lon_e7, b.lon_e7)).unwrap();
    let local = |s: &crate::crda_session::ApproachSpec| {
        let l = to_local(
            &plane,
            Geo {
                lat_deg: f64::from(s.lat_e7) / 1e7,
                lon_deg: f64::from(s.lon_e7) / 1e7,
            },
        )
        .unwrap();
        (l.east_m, l.north_m)
    };
    Oracle {
        refs: [local(&a), local(&b)],
        courses: [
            f64::from(a.course_mdeg) / 1000.0,
            f64::from(b.course_mdeg) / 1000.0,
        ],
        plane,
    }
}

impl Oracle {
    /// The plane position `distance` back and `lateral` right of the course on approach `which`.
    fn at(&self, which: usize, distance: f64, lateral: f64) -> (f64, f64) {
        let (s, c) = oa_math::sin_cos(self.courses[which].to_radians());
        let (re, rn) = self.refs[which];
        (
            re - distance * s + lateral * c,
            rn - distance * c - lateral * s,
        )
    }

    /// An aircraft there, as a track at the nearest 1e-7 degree.
    fn track(&self, address: u32, which: usize, distance: f64, lateral: f64) -> ObservedTrack {
        let (east_m, north_m) = self.at(which, distance, lateral);
        let g = to_geo(&self.plane, Local { east_m, north_m }).unwrap();
        track(
            address,
            oa_track_core::to_e7(g.lat_deg).unwrap(),
            oa_track_core::to_e7(g.lon_deg).unwrap(),
        )
    }

    /// Where a kept ghost is, in the plane.
    fn local(&self, ghost: &CrdaGhost) -> (f64, f64) {
        let l = to_local(
            &self.plane,
            Geo {
                lat_deg: f64::from(ghost.lat_e7) / 1e7,
                lon_deg: f64::from(ghost.lon_e7) / 1e7,
            },
        )
        .unwrap();
        (l.east_m, l.north_m)
    }
}

fn track(address: u32, lat_e7: i32, lon_e7: i32) -> ObservedTrack {
    ObservedTrack {
        state_ns: 0,
        newest_source_ns: 0,
        address,
        lat_e7,
        lon_e7,
        altitude_ft: 1_500,
        vertical_rate_fpm: 0,
        east_mmps: 0,
        north_mmps: 0,
        r95_mm: 50_000,
    }
}

fn run(session: &mut CrdaSession, tracks: &[ObservedTrack], flags: &[u16]) -> CrdaFrame {
    session.evaluate_rows(true, tracks, flags);
    session.frame().clone()
}

fn assert_near(got: (f64, f64), want: (f64, f64), why: &str) {
    assert!(
        (got.0 - want.0).abs() < 0.05 && (got.1 - want.1).abs() < 0.05,
        "{why}: got {got:?} want {want:?}"
    );
}

// An aircraft on the reference point, on the inside edges and one metre outside each, for the tie
// pair and the stagger pair, on each approach in turn: the ghost is on the other approach at the
// same distance (plus the stagger) and the same lateral offset, or there is none.
// Derivation: the oracle puts a track `d` back and `l` right on approach `a` by the course's sine
// and cosine; the ghost must be `d` (+300 for pair 2) back and `l` right on the other approach.
// The edge cases sit 0.05 m inside the region, because a position is rounded to 1e-7 degree
// (1.1 cm); the library's own tests hold the exact edge.
// REQ: OA-DSP-130
#[test]
fn a_ghost_is_where_the_geometry_puts_it_on_both_approaches_and_both_modes() {
    let mut s = session();
    for (pair, offset, length, half) in [
        (0usize, 0.0, [10_000.0, 8_000.0], [500.0, 400.0]),
        (1, 300.0, [5_000.0; 2], [300.0; 2]),
    ] {
        let o = oracle(pair);
        for own in 0..2usize {
            let other = 1 - own;
            let (len, hw) = (length[own], half[own]);
            // (distance, lateral, expect a ghost, label)
            let cases = [
                (0.0, 0.0, true, "on the reference point"),
                (len - 0.05, 0.0, true, "far edge"),
                (len + 1.0, 0.0, false, "1 m past the far edge"),
                (-1.0, 0.0, false, "1 m past the reference point"),
                (100.0, hw - 0.05, true, "right edge"),
                (100.0, -(hw - 0.05), true, "left edge"),
                (100.0, hw + 1.0, false, "1 m past the right edge"),
                (100.0, -(hw + 1.0), false, "1 m past the left edge"),
                (2_345.5, -123.25, true, "inside"),
            ];
            for (distance, lateral, expect, why) in cases {
                let t = o.track(7, own, distance, lateral);
                let frame = run(&mut s, &[t], &[0]);
                let label = format!("pair {pair} own {own} {why}");
                // Only ghosts on the other approach are this aircraft's own region's ghosts; a
                // crossing pair's regions overlap, so the aircraft may also be in the other one.
                let on_other = frame
                    .ghosts
                    .iter()
                    .find(|g| usize::from(g.pair) == pair && usize::from(g.on_approach) == other);
                if !expect {
                    assert!(on_other.is_none(), "{label}");
                    continue;
                }
                let ghost = on_other.expect(&label);
                assert_eq!(
                    (ghost.address, usize::from(ghost.pair)),
                    (7, pair),
                    "{label}"
                );
                assert_near(
                    o.local(ghost),
                    o.at(other, distance + offset, lateral),
                    &label,
                );
            }
        }
    }
}

// An aircraft whose own report puts it on the ground in a region (within its altitude limits) is no
// traffic on the approach: no ghost, and counted as `ON GROUND`. One whose ground state is unknown, or
// that reports airborne, keeps its ghost.
// REQ: OA-CA-079, OA-DSP-130
#[test]
fn an_aircraft_reporting_on_the_ground_gets_no_ghost_and_is_counted() {
    let mut s = session();
    let o = oracle(0);
    for (ground, ghosts, counted) in [
        (oa_ca::GROUND_UNKNOWN, 1, 0),
        (oa_ca::AIRBORNE, 1, 0),
        (oa_ca::ON_GROUND, 0, 1),
    ] {
        let t = o.track(7, 0, 2_000.0, 0.0);
        s.evaluate_rows_with_ground(true, (&[t], &[0], &[ground]));
        let frame = s.frame().clone();
        let on_pair = frame.ghosts.iter().filter(|g| g.pair == 0).count();
        assert!(
            on_pair >= ghosts && (ghosts == 0) == (on_pair == 0),
            "{ground}"
        );
        let at = STOPPED
            .iter()
            .position(|w| *w == Stopped::OnGround)
            .unwrap();
        assert!(
            frame.stopped[at] >= counted && (counted == 0) == (frame.stopped[at] == 0),
            "{ground}"
        );
    }
}

// A track outside every region has no ghost and is not a count of any kind.
// REQ: OA-DSP-130
#[test]
fn an_aircraft_far_from_every_pair_is_neither_a_ghost_nor_a_count() {
    let mut s = session();
    let frame = run(
        &mut s,
        &[track(1, 0, 0), track(2, 600_000_000, 100_000_000)],
        &[0, 0],
    );
    assert!(frame.ghosts.is_empty());
    assert_eq!(frame.not_drawn(), 0);
    assert_eq!(frame.status_text(), "CRDA 0 GHOSTS, 0 NOT DRAWN");
}

// Each reason a ghost is stopped, in the order the checks run, with its count.
// REQ: OA-DSP-130
#[test]
fn a_ghost_of_a_position_nobody_trusts_is_counted_by_name_and_not_kept() {
    let mut s = session();
    let o = oracle(0);
    // Far enough from the other region, which crosses this one near the references.
    let t = o.track(5, 0, 5_000.0, 0.0);
    for (flags, why) in [
        (O_COAST, Stopped::Coasting),
        (O_UNCERTAIN, Stopped::Uncertain),
        (O_MOVE_UNCONFIRMED, Stopped::MoveUnconfirmed),
        (O_RADAR_DISAGREES, Stopped::RadarDisagrees),
        // Coasting wins over the others, uncertain over the jump, the jump over the radar.
        (
            O_COAST | O_UNCERTAIN | O_MOVE_UNCONFIRMED | O_RADAR_DISAGREES,
            Stopped::Coasting,
        ),
        (
            O_UNCERTAIN | O_MOVE_UNCONFIRMED | O_RADAR_DISAGREES,
            Stopped::Uncertain,
        ),
        (
            O_MOVE_UNCONFIRMED | O_RADAR_DISAGREES,
            Stopped::MoveUnconfirmed,
        ),
    ] {
        let frame = run(&mut s, &[t], &[flags]);
        assert!(frame.ghosts.is_empty(), "{why:?}");
        let counted: Vec<u32> = STOPPED
            .iter()
            .map(|w| frame.stopped[STOPPED.iter().position(|x| x == w).unwrap()])
            .collect();
        let mut want = vec![0u32; STOPPED.len()];
        want[STOPPED.iter().position(|x| *x == why).unwrap()] = 1;
        assert_eq!(counted, want, "{why:?}");
        assert_eq!(frame.not_drawn(), 1);
        assert_eq!(
            frame.status_text(),
            format!("CRDA 0 GHOSTS, 1 NOT DRAWN {} 1", stopped_name(why))
        );
    }
    // Flags that say nothing about the position do not stop it: low quality alone (the tracker
    // also sets uncertain for it), tick, has-altitude.
    let frame = run(&mut s, &[t], &[2 | 4 | 16 | 64 | 256]);
    assert_eq!(frame.ghosts.len(), 1);
    assert_eq!(frame.status_text(), "CRDA 1 GHOSTS, 0 NOT DRAWN");
    // A track with no flag at all is not trusted.
    let frame = run(&mut s, &[t], &[]);
    assert!(frame.ghosts.is_empty());
    assert_eq!(
        frame.status_text(),
        "CRDA 0 GHOSTS, 1 NOT DRAWN FLAGS UNKNOWN 1"
    );
    // An aircraft outside the region has no ghost to stop, whatever its flags.
    let outside = o.track(6, 0, 10_500.0, 0.0);
    let frame = run(&mut s, &[outside], &[O_COAST]);
    assert_eq!(frame.not_drawn(), 0);
}

// The most kept is 32 and the lowest keys are the ones kept, whatever order the tracks arrive in.
// REQ: OA-DSP-130
#[test]
fn at_most_32_ghosts_are_kept_the_lowest_keys_first_and_the_rest_are_counted() {
    let mut s = session();
    let o = oracle(0);
    // 33 aircraft in pair 1's first region; each also puts a ghost in the second region's
    // approach, but only the first region holds them.
    let all: Vec<ObservedTrack> = (1..=33u32)
        .map(|a| o.track(a * 10, 0, 3_000.0 + f64::from(a) * 100.0, 0.0))
        .collect();
    let flags = vec![0u16; 33];
    let addresses = |f: &CrdaFrame| f.ghosts.iter().map(|g| g.address).collect::<Vec<_>>();
    let frame = run(&mut s, &all[..32], &flags[..32]);
    assert_eq!(frame.ghosts.len(), MAX_GHOSTS);
    assert_eq!(frame.over_capacity, 0);
    assert_eq!(frame.status_text(), "CRDA 32 GHOSTS, 0 NOT DRAWN");
    let frame = run(&mut s, &all, &flags);
    assert_eq!(frame.ghosts.len(), MAX_GHOSTS);
    assert_eq!(frame.over_capacity, 1);
    assert_eq!(
        addresses(&frame),
        (1..=32u32).map(|a| a * 10).collect::<Vec<_>>()
    );
    assert_eq!(
        frame.status_text(),
        "CRDA 32 GHOSTS, 1 NOT DRAWN OVER CAPACITY 1"
    );
    // The same tracks in the reverse order keep the same ghosts: a lower key evicts a higher one.
    let reversed: Vec<ObservedTrack> = all.iter().rev().copied().collect();
    let frame = run(&mut s, &reversed, &flags);
    assert_eq!(
        addresses(&frame),
        (1..=32u32).map(|a| a * 10).collect::<Vec<_>>()
    );
    assert_eq!(frame.over_capacity, 1);
    // And a frame after those is not made fuller by them.
    let frame = run(&mut s, &all[..1], &flags[..1]);
    assert_eq!((frame.ghosts.len(), frame.over_capacity), (1, 0));
    assert_eq!(frame.status_text(), "CRDA 1 GHOSTS, 0 NOT DRAWN");
    let frame = run(&mut s, &[], &[]);
    assert_eq!(frame.status_text(), "CRDA 0 GHOSTS, 0 NOT DRAWN");
}

// A frame with no track product shows that, not a healthy empty row; the next one is evaluated.
// REQ: OA-DSP-130
#[test]
fn a_frame_without_a_track_product_says_so() {
    let mut s = session();
    let o = oracle(0);
    s.evaluate_rows(false, &[o.track(1, 0, 10.0, 0.0)], &[0]);
    assert!(s.frame().tracks_unavailable && s.frame().ghosts.is_empty());
    assert_eq!(s.frame().status_text(), "CRDA NO TRACK PRODUCT, NO GHOSTS");
    s.evaluate_rows(true, &[o.track(1, 0, 10.0, 0.0)], &[0]);
    assert!(!s.frame().tracks_unavailable);
    assert_eq!(s.frame().ghosts.len(), 1);
}

// The text of every name in the row, each reason once, and the counts of 0, 1, 32 and 33 ghosts.
// REQ: OA-DSP-130
#[test]
fn the_status_row_names_every_reason_with_its_count() {
    let mut f = {
        let mut s = session();
        s.evaluate_rows(true, &[], &[]);
        s.frame().clone()
    };
    for (n, want) in [
        (0usize, "CRDA 0 GHOSTS, 0 NOT DRAWN"),
        (1, "CRDA 1 GHOSTS, 0 NOT DRAWN"),
        (32, "CRDA 32 GHOSTS, 0 NOT DRAWN"),
    ] {
        f.ghosts = (0..n as u32)
            .map(|a| CrdaGhost {
                address: a,
                pair: 0,
                on_approach: 0,
                lat_e7: 0,
                lon_e7: 0,
            })
            .collect();
        assert_eq!(f.status_text(), want);
    }
    f.over_capacity = 1;
    assert_eq!(
        f.status_text(),
        "CRDA 32 GHOSTS, 1 NOT DRAWN OVER CAPACITY 1"
    );
    f.over_capacity = 0;
    for (i, why) in STOPPED.iter().enumerate() {
        f.stopped[i] = 2 + i as u32;
        let _ = why;
    }
    for (i, r) in REFUSALS.iter().enumerate() {
        f.counts.refused[i] = 20 + i as u32;
        let _ = r;
    }
    f.over_capacity = 7;
    let total: u32 = (0..STOPPED.len() as u32).map(|i| 2 + i).sum::<u32>()
        + 7
        + (0..REFUSALS.len() as u32).map(|i| 20 + i).sum::<u32>();
    let mut want = format!("CRDA 32 GHOSTS, {total} NOT DRAWN");
    for (i, why) in STOPPED.iter().enumerate() {
        want.push_str(&format!(" {} {}", stopped_name(*why), 2 + i));
    }
    want.push_str(" OVER CAPACITY 7");
    for (i, r) in REFUSALS.iter().enumerate() {
        want.push_str(&format!(" {} {}", refusal_name(*r), 20 + i));
    }
    assert_eq!(f.status_text(), want);
    // The names themselves, written out.
    let stopped: Vec<&str> = STOPPED.iter().map(|w| stopped_name(*w)).collect();
    assert_eq!(
        stopped,
        [
            "COASTING",
            "UNCERTAIN",
            "MOVE UNCONFIRMED",
            "RADAR DISAGREES",
            "FLAGS UNKNOWN",
            "NO ALTITUDE",
            "NOT PLACED",
            "ON GROUND"
        ]
    );
    let refused: Vec<&str> = REFUSALS.iter().map(|r| refusal_name(*r)).collect();
    assert_eq!(
        refused,
        [
            "POSITION NOT FINITE",
            "POSITION OUT OF RANGE",
            "REFERENCE NOT FINITE",
            "REFERENCE OUT OF RANGE",
            "COURSE NOT FINITE",
            "COURSE OUT OF RANGE",
            "LENGTH NOT FINITE",
            "LENGTH OUT OF RANGE",
            "HALF WIDTH NOT FINITE",
            "HALF WIDTH OUT OF RANGE",
            "STAGGER NOT FINITE",
            "STAGGER OUT OF RANGE",
        ]
    );
}

// The log record of the config digest is tag 27 followed by the 32 bytes, and it is refused by
// name when the session holds another config or none.
// REQ: OA-FLT-064, OA-REG-078
#[test]
fn the_config_digest_record_is_tag_27_and_a_replay_with_another_file_is_refused_by_name() {
    let c = config();
    let input = LogInput::CrdaConfig { sha256: c.sha256() };
    let (tag, bytes) = crate::input_log::encode_input(&input).unwrap();
    assert_eq!(tag, 27);
    assert_eq!(bytes, c.sha256().to_vec());
    let mut s = session();
    assert!(s.check_config(&c.sha256()).is_ok());
    let other = parse_config(GOOD.replace("length_m=8000", "length_m=8001").as_bytes()).unwrap();
    let refused = s.check_config(&other.sha256()).unwrap_err();
    assert_eq!(
        refused,
        format!(
            "crda config {} is not the one the log was written under, {}; start with the config the log was written under",
            oa_sha256::to_hex(&c.sha256()),
            oa_sha256::to_hex(&other.sha256())
        )
    );
    // One flipped bit of the digest is refused too.
    let mut bit = c.sha256();
    bit[31] ^= 1;
    assert!(s.check_config(&bit).is_err());
    s.evaluate_rows(true, &[], &[]);
    // A truncated record, trailing bytes and an unknown tag are not read as a digest.
    let decode = |tag: u8, body: &[u8]| crate::input_log::decode_input(tag, body);
    assert_eq!(decode(27, &bytes).unwrap(), input);
    assert!(decode(27, &bytes[..31]).is_err());
    let mut longer = bytes.clone();
    longer.push(0);
    assert!(decode(27, &longer).is_err());
    assert!(decode(29, &bytes).is_err());
}

fn runtime() -> crate::runtime::RegionalRuntime {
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

// A session without the config holds nothing and refuses the log's digest by name; the config is
// given once, its digest and frame are readable, the record is accepted for the same digest and
// refused for another, and a checkpoint is an equal copy that still holds room for 32 ghosts.
// REQ: OA-FLT-064, OA-DSP-130
#[test]
fn the_runtime_holds_the_config_once_and_checks_the_logged_digest() {
    use crate::input_log::{apply_input, Evidence};
    use crate::runtime::{regional_crda_config_sha256, regional_crda_frame, regional_enable_crda};
    let mut runtime = runtime();
    let c = config();
    assert!(regional_crda_config_sha256(&runtime).is_none());
    assert!(regional_crda_frame(&runtime).is_none());
    let record = LogInput::CrdaConfig { sha256: c.sha256() };
    let refused = apply_input(&mut runtime, &record).evidence;
    assert_eq!(
        refused,
        Evidence::Refused(format!(
            "the log was written under crda config {} and this session was given none",
            oa_sha256::to_hex(&c.sha256())
        ))
    );
    regional_enable_crda(&mut runtime, &c).unwrap();
    assert_eq!(
        regional_enable_crda(&mut runtime, &c).unwrap_err(),
        "crda config is already set"
    );
    assert_eq!(regional_crda_config_sha256(&runtime), Some(c.sha256()));
    assert_eq!(
        regional_crda_frame(&runtime).unwrap().status_text(),
        "CRDA 0 GHOSTS, 0 NOT DRAWN"
    );
    assert_eq!(
        apply_input(&mut runtime, &record).evidence,
        Evidence::Done(format!("crda config {}", oa_sha256::to_hex(&c.sha256())))
    );
    let mut other = c.sha256();
    other[0] ^= 0x80;
    assert!(matches!(
        apply_input(&mut runtime, &LogInput::CrdaConfig { sha256: other }).evidence,
        Evidence::Refused(text) if text.contains("is not the one the log was written under")
    ));
    let mut s = session();
    let o = oracle(0);
    s.evaluate_rows(true, &[o.track(3, 0, 5_000.0, 0.0)], &[0]);
    let copy = s.clone();
    assert_eq!(copy.frame(), s.frame());
    assert_eq!(copy.config_sha256(), s.config_sha256());
    assert!(copy.frame().ghosts.capacity() >= MAX_GHOSTS);
}

// The width of a number and a lone minus sign.
// REQ: OA-FLT-064
#[test]
fn a_number_is_digits_with_one_optional_minus_and_at_most_eleven() {
    let at = |value: &str| {
        parse_config(
            format!("pair\nmode tie\napproach A lat_e7={value} lon_e7=0 course_mdeg=0 length_m=1 half_width_m=1 floor_ft=-2000 ceiling_ft=60000\napproach B lat_e7=0 lon_e7=0 course_mdeg=0 length_m=1 half_width_m=1 floor_ft=-2000 ceiling_ft=60000\n").as_bytes(),
        )
    };
    assert!(at("-0").is_ok() && at("00000000000").is_ok());
    assert!(at("000000000000")
        .unwrap_err()
        .contains("is not a whole number"));
    assert!(at("-").unwrap_err().contains("is not a whole number"));
    assert!(at("--1").unwrap_err().contains("is not a whole number"));
    assert!(at("1-").unwrap_err().contains("is not a whole number"));
    assert!(at("0x10").unwrap_err().contains("is not a whole number"));
}

// Two tracks with one address (a tracker never gives it, but the session does not rely on that)
// are two ghosts with one key: kept in arrival order, and a full frame keeps the one it has.
// REQ: OA-DSP-130
#[test]
fn ghosts_with_one_key_keep_their_arrival_order_and_a_full_frame_keeps_the_held_one() {
    let mut s = session();
    let o = oracle(0);
    let (a, b) = (o.track(5, 0, 5_000.0, 0.0), o.track(5, 0, 5_100.0, 0.0));
    let frame = run(&mut s, &[a, b], &[0, 0]);
    assert_eq!(frame.ghosts.len(), 2);
    assert_ne!(frame.ghosts[0].lat_e7, frame.ghosts[1].lat_e7);
    let first = run(&mut s, &[a], &[0]).ghosts[0];
    let second = run(&mut s, &[b], &[0]).ghosts[0];
    assert_eq!(frame.ghosts, vec![first, second]);
    // 32 ghosts, the last of them address 320; a 33rd track with address 320 is over capacity and
    // does not take the held ghost's place.
    let mut tracks: Vec<ObservedTrack> = (1..=32u32)
        .map(|n| o.track(n * 10, 0, 3_000.0 + f64::from(n) * 100.0, 0.0))
        .collect();
    let held = run(&mut s, &tracks, &[0; 32]).ghosts[31];
    tracks.push(o.track(320, 0, 9_000.0, 0.0));
    let frame = run(&mut s, &tracks, &[0; 33]);
    assert_eq!((frame.ghosts.len(), frame.over_capacity), (32, 1));
    assert_eq!(frame.ghosts[31], held);
}

/// The good config with the first approach limited to 1,000 to 3,000 ft and the second to
/// 500 to 2,500 ft.
fn limited() -> Box<CrdaSession> {
    let text = GOOD
        .replacen(
            "half_width_m=500 floor_ft=-2000 ceiling_ft=60000",
            "half_width_m=500 floor_ft=1000 ceiling_ft=3000",
            1,
        )
        .replacen(
            "half_width_m=400 floor_ft=-2000 ceiling_ft=60000",
            "half_width_m=400 floor_ft=500 ceiling_ft=2500",
            1,
        );
    CrdaSession::new(&parse_config(text.as_bytes()).unwrap()).unwrap()
}

// The altitude is the frame's own (pressure altitude, uncorrected). At the limit the aircraft is
// inside, one foot outside it is outside the region: no ghost and no count. Each approach has its
// own limits. An aircraft inside with no altitude is stopped and counted by name.
// REQ: OA-DSP-130
// REQ: OA-FLT-064
#[test]
fn the_altitude_limits_are_inclusive_and_outside_them_is_not_counted() {
    let o = oracle(0);
    let mut s = limited();
    let at = |address: u32, which: usize, altitude_ft: i32| ObservedTrack {
        altitude_ft,
        ..o.track(address, which, 4_000.0, 0.0)
    };
    for (which, floor, ceiling) in [(0usize, 1_000, 3_000), (1, 500, 2_500)] {
        for (altitude, kept) in [
            (floor - 1, false),
            (floor, true),
            (ceiling, true),
            (ceiling + 1, false),
        ] {
            let frame = run(&mut s, &[at(1, which, altitude)], &[0]);
            assert_eq!(frame.ghosts.len(), usize::from(kept), "{which} {altitude}");
            assert_eq!(frame.not_drawn(), 0, "{which} {altitude}");
            assert_eq!(
                frame.status_text(),
                format!("CRDA {} GHOSTS, 0 NOT DRAWN", u8::from(kept))
            );
        }
    }
    // Outside the limits, even a coasting track is not counted: it is outside the region.
    let frame = run(&mut s, &[at(1, 0, 3_001)], &[O_COAST]);
    assert_eq!(frame.not_drawn(), 0);
    // No altitude: inside by position, so stopped and counted.
    let frame = run(&mut s, &[at(1, 0, NONE_I32)], &[0]);
    assert!(frame.ghosts.is_empty());
    assert_eq!(frame.not_drawn(), 1);
    assert_eq!(
        frame.status_text(),
        "CRDA 0 GHOSTS, 1 NOT DRAWN NO ALTITUDE 1"
    );
    // No altitude outside the region by position is still not a count.
    let far = ObservedTrack {
        altitude_ft: NONE_I32,
        ..o.track(2, 0, 10_500.0, 0.0)
    };
    assert_eq!(run(&mut s, &[far], &[0]).not_drawn(), 0);
}

// The row's text is for trouble only (red is for alerts): nothing while every ghost is drawn or
// no aircraft is in any region; text when a ghost was not drawn, was off the picture, or the
// tracks were unavailable.
// REQ: OA-DSP-130
#[test]
fn the_strip_text_is_for_trouble_only() {
    let mut f = CrdaFrame::new();
    assert_eq!(f.strip_text(0), None);
    assert_eq!(
        f.strip_text(2).as_deref(),
        Some("CRDA 0 GHOSTS, 0 NOT DRAWN OFF PICTURE 2")
    );
    f.stopped[0] = 1;
    assert_eq!(
        f.strip_text(0).as_deref(),
        Some("CRDA 0 GHOSTS, 1 NOT DRAWN COASTING 1")
    );
    f.stopped[0] = 0;
    f.over_capacity = 1;
    assert!(f.strip_text(0).is_some());
    f.over_capacity = 0;
    f.ghosts.push(CrdaGhost {
        address: 1,
        pair: 0,
        on_approach: 1,
        lat_e7: 0,
        lon_e7: 0,
    });
    // Every ghost drawn: the ghosts are the status and the row shows nothing.
    assert_eq!(f.strip_text(0), None);
    assert_eq!(
        f.strip_text(1).as_deref(),
        Some("CRDA 1 GHOSTS, 0 NOT DRAWN OFF PICTURE 1")
    );
    f.ghosts.clear();
    f.tracks_unavailable = true;
    assert_eq!(
        f.strip_text(0).as_deref(),
        Some("CRDA NO TRACK PRODUCT, NO GHOSTS")
    );
}

// The ghosts' text is the lowest priority on the track-loss row: it comes last, it is the first to
// be dropped for room and then `+1 MORE NOTICES` says so, and it never pushes out the lost-alert
// line, ALT, RTE or the holds notice.
// REQ: OA-DSP-130
#[test]
fn the_ghost_text_gives_way_to_every_other_part_of_the_row() {
    use crate::route_conform::RouteStatus;
    use crate::strip_row::{fit_row, RowParts};
    let crda = "CRDA 2 GHOSTS, 0 NOT DRAWN".to_owned();
    let alt = vec!["UAL1".to_owned()];
    let route = RouteStatus {
        raised: vec!["DAL2".to_owned()],
        ..RouteStatus::default()
    };
    let row = |max: usize| {
        fit_row(
            &RowParts {
                isr: None,
                lead: Vec::new(),
                alt: &alt,
                route: &route,
                sua: &[],
                hold: Some("HOLDS 1"),
                rest: vec![("LOST UAL9".to_owned(), true), (crda.clone(), false)],
            },
            max,
        )
    };
    let full = row(200);
    assert_eq!(
        full,
        "ALT UAL1 | RTE DAL2 | HOLDS 1 | LOST UAL9 | CRDA 2 GHOSTS, 0 NOT DRAWN"
    );
    // One character short of everything: the ghost text goes, the rest stays whole.
    let short = row(full.len() - 1);
    assert_eq!(
        short,
        "ALT UAL1 | RTE DAL2 | HOLDS 1 | LOST UAL9 | +1 MORE NOTICES"
    );
    // Alone on the row it is shown as it is, and dropped when there is no room for it.
    let alone = |max: usize| {
        fit_row(
            &RowParts {
                isr: None,
                lead: Vec::new(),
                alt: &[],
                route: &RouteStatus::default(),
                sua: &[],
                hold: None,
                rest: vec![(crda.clone(), false)],
            },
            max,
        )
    };
    assert_eq!(alone(crda.len()), crda);
    assert_eq!(alone(crda.len() - 1), "+1 MORE NOTICES");
}

// The ghost shows line 1 of its aircraft's data block, from the same displayed target: the
// callsign, but the hex address when the target says the callsign is in doubt (E7), and the hex
// address for an aircraft with no displayed target.
// REQ: OA-DSP-130
#[test]
fn the_ghost_identity_is_the_data_blocks_and_a_callsign_in_doubt_is_the_hex_address() {
    use crate::surveillance::ghost_identity;
    use oa_display::core::text::text_str;
    use oa_display::core::traffic::{
        targets_columns, targets_new, targets_push, Target, MAX_TRAIL, NO_ALT, NO_REACQ, NO_U16,
        NO_VRATE, T_CS_CONFLICT, T_UNCERTAIN,
    };
    let target = |addr: u32, callsign: &[u8; 8], flags: u16| Target {
        lat_e7: 0,
        lon_e7: 0,
        alt_ft: NO_ALT,
        addr,
        ident_age_s: u32::MAX,
        r95_m: f32::NAN,
        trail: [(0, 0); MAX_TRAIL],
        callsign: *callsign,
        track_ddeg: NO_U16,
        gs_dkt: NO_U16,
        reacq_age_s: NO_REACQ,
        ident: oa_display::core::traffic::NO_IDENT,
        flags,
        vrate_fpm: NO_VRATE,
        trail_len: 0,
        ident_state: 0,
        meas_age_s: 0,
    };
    let mut set = targets_new(4).unwrap();
    targets_push(&mut set, &target(0xABC101, b"UAL123\0\0", 0)).unwrap();
    targets_push(&mut set, &target(0xABC102, b"UAL456\0\0", T_CS_CONFLICT)).unwrap();
    targets_push(&mut set, &target(0xABC103, b"UAL789\0\0", T_UNCERTAIN)).unwrap();
    targets_push(&mut set, &target(0xABC104, &[0; 8], 0)).unwrap();
    let cols = targets_columns(&set);
    let id = |addr: u32| text_str(&ghost_identity(&cols, addr)).to_owned();
    assert_eq!(id(0xABC101), "UAL123");
    assert_eq!(
        id(0xABC102),
        "ABC102",
        "a callsign in doubt is the hex address"
    );
    assert_eq!(
        id(0xABC103),
        "UAL789",
        "other flags do not change the identity"
    );
    assert_eq!(id(0xABC104), "ABC104");
    assert_eq!(
        id(0xABC999),
        "ABC999",
        "no displayed target: the hex address"
    );
}

// A ghost off the picture, with every pair checked, is said on the row with the ghosts it has: the
// row once read "0 GHOSTS" whatever the count.
// REQ: OA-DSP-130
#[test]
fn a_ghost_off_the_picture_is_said_with_the_real_count_of_ghosts() {
    use crate::runtime::{
        regional_crda_frame, regional_crda_notice, regional_enable_crda, regional_step,
    };
    let o = oracle(0);
    let aircraft = o.track(0xABC101, 0, 5_000.0, 0.0);
    let model = crate::cli::synthetic_model().unwrap();
    let snapshot = oa_airspace::core::snapshot::encode(&model).unwrap();
    // The picture is 1 NM across and centred on the aircraft, so its ghost on the other approach,
    // 5 km from that approach's reference point, is outside it.
    let cfg = crate::surveillance::SurveillanceConfig {
        centre_lat_e7: aircraft.lat_e7,
        centre_lon_e7: aircraft.lon_e7,
        range_nm: 1.0,
    };
    let mut runtime = crate::runtime::regional_new_with_ca_preset_and_profile_for_test(
        model,
        oa_sha256::sha256(&snapshot),
        *b"ZAU1",
        cfg,
        crate::runtime::DEFAULT_REGIONAL_RUN_PROFILE,
        b"OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-2000,60000,5556,1000\nmax_alert_suppression_ns=60000000000\nallow_military_group_suppression=true\ninhibit_max_duration_ns=120000000000\ninhibit_max_start_ahead_ns=0\ninhibit_max_extent_e7=50000000\n",
    )
    .unwrap();
    regional_enable_crda(&mut runtime, &config()).unwrap();
    for second in 1..=6_i64 {
        let t = second * 1_000_000_000;
        let line = format!(
            "v1\t{t}\t{t}\t{second}\tSURVEILLANCE\t{:032X}\t{:06X}\tZAU1\tPOS\t{}\t{}\t3000\t0\t0\t0\tCALLSIGN\tABC101\tACCURACY\t3000\t-\t0\tOK",
            1, 0xABC101, aircraft.lat_e7, aircraft.lon_e7
        );
        regional_step(
            &mut runtime,
            &crate::ReceiptBatch {
                route_text: Default::default(),
                receipt_ns: t,
                source_clock_regressions: 0,
                events: vec![crate::parse_event_line(&line).unwrap()],
            },
        )
        .unwrap();
    }
    assert_eq!(regional_crda_frame(&runtime).unwrap().ghosts.len(), 1);
    assert_eq!(
        regional_crda_notice(&runtime).as_deref(),
        Some("CRDA 1 GHOSTS, 0 NOT DRAWN OFF PICTURE 1")
    );
}
