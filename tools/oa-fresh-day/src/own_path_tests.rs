#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;

const EAST_400: Motion = (400.0, 90.0);

/// Positions every five seconds of an aircraft going east at 360 kt on the equator: 0.5 NM, or
/// 83,333 units of 1e-7 degree, a step.
fn eastbound() -> Path {
    (0..=10)
        .map(|n| (i64::from(n) * 5_000, 0, n * 83_333))
        .collect()
}

// Derivation: 360 kt is a tenth of a mile a second; of five-second positions, the pair about 25 s
// gives it. A record with a neighbour 30 s after and none before has a path too. Past the end, and
// where the two around the record are over 40 s apart, there is none.
// REQ: OA-MEAS-007
#[test]
fn the_motion_is_made_of_the_positions_around_the_record() {
    let path = eastbound();
    let (kt, deg) = motion(Some(&path), 25_000).unwrap();
    assert!(
        (kt - 360.0).abs() < 0.5 && (deg - 90.0).abs() < 0.1,
        "{kt} {deg}"
    );
    let sparse = vec![path[0], path[6]];
    let (kt, _) = motion(Some(&sparse), 0).unwrap();
    assert!((kt - 360.0).abs() < 0.5, "{kt}");
    assert_eq!(motion(Some(&sparse), 35_000), None);
    assert_eq!(motion(Some(&vec![path[0], path[10]]), 0), None);
    assert_eq!(motion(Some(&path), 70_000), None);
    assert_eq!(motion(None, 25_000), None);
}

// Derivation: the reference's path goes east at 400 kt. A velocity north, or 300 kt, is off it.
// REQ: OA-MEAS-007
#[test]
fn the_velocity_off_the_path_is_named() {
    let north: Motion = (400.0, 0.0);
    let slow: Motion = (300.0, 90.0);
    let said =
        |theirs, ours, our_path| verdict((Some(theirs), Some(ours)), Some(EAST_400), our_path);
    let east = Some(EAST_400);
    assert!(said(north, EAST_400, east).starts_with("the reference's velocity is off"));
    assert!(said(EAST_400, slow, east).starts_with("FINDING"));
    assert!(said(EAST_400, north, Some(north)).starts_with("each agrees with its own"));
    assert!(said(EAST_400, EAST_400, east).starts_with("both velocities agree"));
    assert_eq!(
        verdict((east, east), None, east),
        "too few positions of the reference's track"
    );
}

/// A pair at 25 s: our track eastbound at 360 kt on the equator, the reference's record 0.3 NM
/// north of it saying `theirs` kt east, the aircraft reporting 360 kt east and squawking 1234.
struct Pair {
    check: PathCheck,
    records: Vec<Track>,
    frames: Vec<Update>,
    adsb: AdsbTimes,
}

const ADDR: u32 = 0xAB_C123;
/// 1e-7 degree of latitude in a nautical mile.
const NM_E7: i32 = 166_667;

impl Pair {
    fn new(theirs: f64, addr: Option<u32>, beacon: Option<u16>) -> Self {
        let record = |n: i64, lat: i32, lon: i32, addr| Track {
            time_ms: n * 5_000,
            lat_e7: lat,
            lon_e7: lon,
            alt_ft: Some(35_000),
            vx_e2: Some((theirs * 100.0) as i32),
            vy_e2: Some(0),
            vvert: None,
            addr,
            track_num: Some(1),
            beacon,
            adsb: Some(false),
            src: *b"JAX\0",
        };
        let records: Vec<Track> = eastbound()
            .iter()
            .map(|p| record(p.0 / 5_000, NM_E7 * 3 / 10, p.2, addr))
            .collect();
        let own = |p: &(i64, i32, i32)| Own {
            time_ns: p.0 * 1_000_000,
            lat_e7: p.1,
            lon_e7: p.2,
            alt_ft: 35_000,
            east_mmps: (360.0 * MMPS_PER_KT) as i32,
            north_mmps: 0,
        };
        let frames = eastbound()
            .iter()
            .map(|p| (p.0 * 1_000_000, vec![(ADDR, own(p))]))
            .collect();
        let mut adsb = AdsbTimes::default();
        adsb.gs.insert(ADDR, vec![(25_000, 3_600)]);
        adsb.trk.insert(ADDR, vec![(25_000, 900)]);
        adsb.squawk.insert(ADDR, vec![(0, 1234)]);
        let check = PathCheck {
            output: "tracks",
            suspect: false,
            counted: true,
            record: records[5],
            addr: ADDR,
            own: own(&eastbound()[5]),
            listed: Some(0),
            older: None,
        };
        Self {
            check,
            records,
            frames,
            adsb,
        }
    }

    /// The class the pair is given, or the finding.
    fn judged(&self) -> Option<Judged> {
        let said = self.said();
        said.filter(|s| !matches!(s, Judged::Noted(_) | Judged::Unsettled))
    }

    fn said(&self) -> Option<Judged> {
        let mut report = Report::default();
        let judged = check_paths(
            &[self.check],
            (&self.records, &self.frames),
            (&self.adsb, &HashMap::new()),
            (&mut PathCounts::new(), &mut report),
        );
        judged.first().map(|j| j.1)
    }
}

// Derivation: the path and the report say 360 kt. A reference of 381 kt is 21 kt from both, over
// the 20 kt limit, and ours agrees with both; at 379 kt the reference agrees with them.
// REQ: OA-MEAS-007
#[test]
fn a_reference_velocity_is_disproved_only_by_both_its_path_and_the_report() {
    let said = |theirs, addr, beacon| Pair::new(theirs, addr, beacon).judged();
    assert_eq!(said(381.0, Some(ADDR), None), Some(Judged::Disproved));
    // Shown to be the same aircraft by the code where the record has no address.
    assert_eq!(said(381.0, None, Some(1234)), Some(Judged::Disproved));
    assert_eq!(said(379.0, Some(ADDR), None), None);
    assert_eq!(said(381.0, None, None), None);
    // One reference is not enough: the report agrees with the reference.
    let mut one = Pair::new(381.0, Some(ADDR), None);
    one.adsb.gs.insert(ADDR, vec![(25_000, 3_810)]);
    assert_eq!(one.judged(), None);
    // Nor is a velocity that explains the pair when the positions are over 1 NM apart.
    let mut away = Pair::new(381.0, Some(ADDR), None);
    away.check.record.lat_e7 = NM_E7 * 11 / 10;
    assert_eq!(away.judged(), None);
    // Both references with the reference and neither with ours is ours off.
    let mut ours = Pair::new(360.0, Some(ADDR), None);
    ours.check.own.east_mmps = (300.0 * MMPS_PER_KT) as i32;
    assert_eq!(ours.judged(), Some(Judged::OursOff));
}

// Derivation: another code is another aircraft, but not 1200, which many squawk; so is our address
// standing 1.1 NM from the record (0.3 NM north of us) in the reference, and not 0.9 NM.
// REQ: OA-MEAS-007
#[test]
fn another_aircraft_is_told_only_by_its_code_or_by_our_address_elsewhere() {
    let coded = |beacon| Pair::new(360.0, None, beacon).judged();
    assert_eq!(coded(Some(4321)), Some(Judged::Another));
    assert_eq!(coded(Some(1234)), None);
    assert_eq!(coded(Some(1200)), None);
    let at = |record_tenths: i32, nm_tenths: i32| {
        let mut pair = Pair::new(360.0, None, None);
        pair.check.record.lat_e7 = NM_E7 * record_tenths / 10;
        let mut named = pair.records[5];
        named.addr = Some(ADDR);
        named.track_num = Some(2);
        named.lat_e7 = NM_E7 * nm_tenths / 10;
        pair.records.push(named);
        pair.judged()
    };
    assert_eq!(at(3, 14), Some(Judged::Another));
    assert_eq!(at(3, 12), None);
    // Our address beside us and the record away: another. Both away together, our track off:
    // not told.
    assert_eq!(at(11, 0), Some(Judged::Another));
    assert_eq!(at(20, 20), None);
    // The same in the far west, where two longitudes are past what 32 bits hold.
    let mut west = Pair::new(360.0, None, None);
    let shift = |lon: &mut i32| *lon -= 1_180_000_000;
    let mut named = west.records[5];
    named.addr = Some(ADDR);
    named.track_num = Some(2);
    named.lat_e7 = NM_E7 * 14 / 10;
    west.records.push(named);
    west.records.iter_mut().for_each(|r| shift(&mut r.lon_e7));
    west.check.record.lat_e7 = NM_E7 * 3 / 10;
    shift(&mut west.check.record.lon_e7);
    shift(&mut west.check.own.lon_e7);
    for (_, frame) in &mut west.frames {
        frame.iter_mut().for_each(|(_, own)| shift(&mut own.lon_e7));
    }
    assert_eq!(west.judged(), Some(Judged::Another));
    // Another altitude is not another aircraft.
    let mut high = Pair::new(360.0, None, None);
    high.check.record.alt_ft = Some(20_000);
    assert_eq!(high.judged(), None);
}

// Derivation: the aircraft reported 300 kt at 5 s and reports 360 kt at 24 and 25 s; the reference
// says 300 kt at 25 s, of a record with no address whose track stands 0.3 NM from where the
// aircraft said it was. The velocity is one of 20 s before. Each of the cases below takes away one
// thing the class rests on.
// REQ: OA-MEAS-007
#[test]
fn an_earlier_velocity_of_the_aircraft_is_told_only_when_it_reports_ours_now() {
    let pair = |reports: &[(i64, u16)]| {
        let mut pair = Pair::new(300.0, None, None);
        let mut speeds = reports.to_vec();
        speeds.sort_unstable();
        let tracks = speeds.iter().map(|r| (r.0, 900)).collect();
        pair.adsb.gs.insert(ADDR, speeds);
        pair.adsb.trk.insert(ADDR, tracks);
        pair.adsb.places.insert(ADDR, eastbound());
        pair
    };
    let now = [(24_000, 3_600), (25_000, 3_600)];
    let with = |first: (i64, u16)| pair(&[first, now[0], now[1]]).judged();
    assert_eq!(with((5_000, 3_000)), Some(Judged::Earlier));
    // Older than 30 s, or never said.
    assert_eq!(with((-6_000, 3_000)), None);
    assert_eq!(with((5_000, 3_600)), None);
    // One report now does not say what it flies, nor do the two nearest where they differ; a
    // third, further off, is the turn.
    assert_eq!(pair(&[(5_000, 3_000), now[1]]).judged(), None);
    assert_eq!(with((24_500, 3_000)), None);
    assert_eq!(with((22_000, 3_000)), Some(Judged::Earlier));
    // A track of one position, or positions away from the aircraft, is not shown to be its own.
    let mut one = pair(&[(5_000, 3_000), now[0], now[1]]);
    one.records = vec![one.records[5]];
    assert_eq!(one.judged(), None);
    let mut away = pair(&[(5_000, 3_000), now[0], now[1]]);
    let north = eastbound().iter().map(|p| (p.0, NM_E7 * 2, p.2)).collect();
    away.adsb.places.insert(ADDR, north);
    assert_eq!(away.judged(), None);
}

// Derivation: the reference's positions go east at 360 kt. A velocity of 370 kt is theirs within
// the limit; ours at 330 kt is not, at 345 kt it is. So 330 takes back a speed class, which the
// earlier velocity then takes, the aircraft having said 370 before and 330 now; 345 leaves it.
// REQ: OA-MEAS-007
#[test]
fn a_class_of_the_report_alone_stands_unless_the_reference_path_contradicts_it() {
    let speed = |theirs: f64, ours: f64, before: u16| {
        let mut pair = Pair::new(theirs, Some(ADDR), None);
        pair.check.older = Some(Class::ReferenceSpeedOff);
        pair.check.own.east_mmps = (ours * MMPS_PER_KT) as i32;
        let now = (ours * 10.0) as u16;
        let said = vec![(5_000, before), (24_000, now), (25_000, now)];
        let east = said.iter().map(|r| (r.0, 900)).collect();
        pair.adsb.gs.insert(ADDR, said);
        pair.adsb.trk.insert(ADDR, east);
        pair.said()
    };
    assert_eq!(speed(370.0, 330.0, 3_700), Some(Judged::Earlier));
    assert_eq!(speed(370.0, 330.0, 3_300), Some(Judged::Unsettled));
    assert_eq!(speed(370.0, 345.0, 3_700), None);
    assert_eq!(speed(385.0, 330.0, 3_850), None);
    // The angle for the track class: their 100 degrees is within 15 of the path's 90, ours 70 is
    // not, 80 is.
    let track = |ours_deg: f64| {
        let mut pair = Pair::new(360.0, Some(ADDR), None);
        pair.check.older = Some(Class::ReferenceTrackOff);
        let at = |deg: f64| {
            (
                360.0 * deg.to_radians().sin(),
                360.0 * deg.to_radians().cos(),
            )
        };
        let (east, north) = at(100.0);
        pair.check.record.vx_e2 = Some((east * 100.0) as i32);
        pair.check.record.vy_e2 = Some((north * 100.0) as i32);
        let (east, north) = at(ours_deg);
        pair.check.own.east_mmps = (east * MMPS_PER_KT) as i32;
        pair.check.own.north_mmps = (north * MMPS_PER_KT) as i32;
        pair.said()
    };
    assert!(track(70.0).is_some());
    assert_eq!(track(80.0), None);
}

// Derivation: each reason on the pair that has it, and the pair just outside it.
// REQ: OA-MEAS-007
#[test]
fn what_cannot_be_judged_says_why_and_what_points_at_us_does_not() {
    let why = |w| Some(Judged::Noted(w));
    // No address, no code, no places: not shown to be ours.
    assert_eq!(Pair::new(300.0, None, None).said(), why(Why::NotShownSame));
    let with = |theirs: f64, ours: f64, reports: &[(i64, u16)]| {
        let mut pair = Pair::new(theirs, Some(ADDR), None);
        pair.check.own.east_mmps = (ours * MMPS_PER_KT) as i32;
        let east = reports.iter().map(|r| (r.0, 900)).collect();
        pair.adsb.gs.insert(ADDR, reports.to_vec());
        pair.adsb.trk.insert(ADDR, east);
        pair.said()
    };
    // No report near: ours on the last one, or away from it.
    assert_eq!(with(381.0, 360.0, &[(15_000, 3_600)]), why(Why::FewReports));
    assert_eq!(with(381.0, 360.0, &[(15_000, 3_000)]), why(Why::OursLeft));
    // Theirs is the second nearest report and ours the nearest; then theirs is neither.
    let turning = [(24_000, 3_600), (25_000, 3_500)];
    assert_eq!(with(376.0, 345.0, &turning), why(Why::EachInTurn));
    assert_eq!(
        with(376.0, 345.0, &[(24_000, 3_500), (25_000, 3_500)]),
        None
    );
    // Positions over 1 NM apart are given no reason.
    let mut away = Pair::new(300.0, None, None);
    away.check.record.lat_e7 = NM_E7 * 11 / 10;
    assert_eq!(away.said(), None);
}

// Derivation: two of one reason and one of the finding, of the independent figure with 5 left
// unexplained: 2 cannot be judged, 3 have no cause and no reason.
// REQ: OA-MEAS-007
#[test]
fn the_reasons_are_counted_apart_from_what_points_at_us() {
    let mut said = Said::default();
    for why in [Why::FewReports, Why::FewReports, Why::OursLeft] {
        assert_eq!(said.note(true, Judged::Noted(why)), Class::Unexplained);
    }
    let lines = said.lines(true, 5);
    let n = |start: &str| lines.iter().find(|l| l.0.ends_with(start)).map(|l| l.1);
    assert_eq!(n("in all"), Some(2));
    assert_eq!(n("no cause and no reason"), Some(3));
    assert_eq!(n("ours has left the last one"), Some(1));
    assert!(said.lines(false, 0).iter().all(|l| l.1 == 0));
}

/// [`Pair`] with a reference of 360 kt east, ours on `ours_deg` at the same speed, and the aircraft
/// reporting 360 kt on the track angle said at each time.
fn turning(ours_deg: f64, reports: &[(i64, u16)]) -> Pair {
    let mut pair = Pair::new(360.0, Some(ADDR), None);
    let (sin, cos) = ours_deg.to_radians().sin_cos();
    pair.check.own.east_mmps = (360.0 * MMPS_PER_KT * sin) as i32;
    pair.check.own.north_mmps = (360.0 * MMPS_PER_KT * cos) as i32;
    let speeds = reports.iter().map(|r| (r.0, 3_600)).collect();
    pair.adsb.gs.insert(ADDR, speeds);
    pair.adsb.trk.insert(ADDR, reports.to_vec());
    pair
}

// Derivation: the record is at 25 s. The aircraft turned from 040 to 070 and last reported at 18 s,
// 7 s before; ours says 120, off that report and off the reference's 090. Each other case takes
// away one thing the class rests on.
// REQ: OA-MEAS-007
#[test]
fn a_turn_carried_on_without_reports_is_named_as_ours() {
    let ours = Some(Judged::Ours(Class::OursCoastedTurn));
    let turn = [(6_000, 400), (18_000, 700)];
    assert_eq!(turning(120.0, &turn).judged(), ours);
    // No turn before.
    assert_eq!(
        turning(120.0, &[(6_000, 700), (18_000, 700)]).judged(),
        None
    );
    // A report within 5 s.
    assert_eq!(
        turning(120.0, &[(16_000, 400), (20_000, 700)]).judged(),
        None
    );
    // Ours is on the next report, or on the last one where none follows.
    let next = [turn[0], turn[1], (28_000, 1_200)];
    assert_eq!(turning(120.0, &next).judged(), None);
    assert_eq!(turning(70.0, &turn).judged(), None);
    // No difference of velocity, or not shown to be the same aircraft.
    assert_eq!(turning(90.0, &turn).judged(), None);
    let mut unshown = turning(120.0, &turn);
    unshown.check.record.addr = None;
    assert_eq!(unshown.judged(), None);
}

// Derivation: 090 at 10 s, nothing for 12 s, 120 at 22 s: a turn to the right. Ours says 140, 20
// degrees further right than the report. Ours short of the report, or the same numbers with no gap,
// is not the turn carried past it.
// REQ: OA-MEAS-007
#[test]
fn a_turn_carried_past_the_report_after_a_gap_is_named_as_ours() {
    let ours = Some(Judged::Ours(Class::OursTurnAcrossGap));
    let gap = [(10_000, 900), (22_000, 1_200)];
    assert_eq!(turning(140.0, &gap).judged(), ours);
    assert_eq!(turning(64.0, &gap).judged(), None);
    let unbroken = [(18_000, 900), (22_000, 1_200)];
    assert_eq!(turning(140.0, &unbroken).judged(), None);
}

// Derivation: the reference's path goes east at 360 kt. It says 300 and ours 400, which the
// aircraft reported 1 s before the record and 2 s after: ours follows the reports. With one side
// only that is not said; and where the reference is on its own path and ours is not, the path takes
// it back.
// REQ: OA-MEAS-007
#[test]
fn a_velocity_borne_out_by_the_reports_on_both_sides_only_is_said_to_follow_them() {
    let said = |theirs: f64, times: &[i64]| {
        let mut pair = Pair::new(theirs, Some(ADDR), None);
        pair.check.own.east_mmps = (400.0 * MMPS_PER_KT) as i32;
        let speeds = times.iter().map(|t| (*t, 4_000)).collect();
        let tracks = times.iter().map(|t| (*t, 900)).collect();
        pair.adsb.gs.insert(ADDR, speeds);
        pair.adsb.trk.insert(ADDR, tracks);
        pair.judged()
    };
    assert_eq!(said(300.0, &[24_000, 27_000]), Some(Judged::Followed));
    assert_eq!(said(300.0, &[24_000]), None);
    assert_eq!(said(300.0, &[27_000]), None);
    assert_eq!(said(300.0, &[19_000, 27_000]), None);
    assert_eq!(said(360.0, &[24_000, 27_000]), None);
}

// Derivation: ours is at the reported place of 25 s, between those of 23 and 27 s; the record is
// 2 NM north of both. With a report on one side only, ours away from the reports, the record beside
// them, or no address or code, that is not said.
// REQ: OA-MEAS-007
#[test]
fn a_position_the_reports_put_the_aircraft_at_is_told_from_one_over_the_limit_away() {
    let said = |record_nm: i32, ours_nm: i32, times: &[i64], addr| {
        let mut pair = Pair::new(360.0, addr, None);
        let here = eastbound()[5].2;
        pair.check.record.lat_e7 = NM_E7 * record_nm;
        pair.check.own.lat_e7 = NM_E7 * ours_nm;
        let places = times.iter().map(|t| (*t, 0, here)).collect();
        pair.adsb.places.insert(ADDR, places);
        pair.judged()
    };
    let both = [23_000, 27_000];
    assert_eq!(said(2, 0, &both, Some(ADDR)), Some(Judged::Placed));
    assert_ne!(said(2, 0, &both[..1], Some(ADDR)), Some(Judged::Placed));
    assert_ne!(
        said(2, 0, &[18_000, 27_000], Some(ADDR)),
        Some(Judged::Placed)
    );
    assert_ne!(said(2, 1, &both, Some(ADDR)), Some(Judged::Placed));
    assert_ne!(said(-2, -2, &both, Some(ADDR)), Some(Judged::Placed));
    assert_ne!(said(2, 0, &both, None), Some(Judged::Placed));
}

// Derivation: one report at 20 s, on 090, which ours was on when it took it; 5 s later with none
// since ours says 120. Ours off that report already when it took it is not a turn carried on.
// REQ: OA-MEAS-007
#[test]
fn a_turn_made_since_the_last_report_with_none_after_is_named_as_ours() {
    let ours = Some(Judged::Ours(Class::OursCoastedTurn));
    assert_eq!(turning(120.0, &[(20_000, 900)]).judged(), ours);
    assert_ne!(turning(120.0, &[(20_000, 700)]).judged(), ours);
    assert_ne!(turning(120.0, &[(23_000, 900)]).judged(), ours);
}

// Derivation: a report at 5 s and the next at 20 s. Carried from our row of 15 s ours would be on
// the path at 20 s; the report is 1 NM north of it and our row that took it says 500 kt for 360.
// Each other case takes away one thing the class rests on.
// REQ: OA-MEAS-007
#[test]
fn a_speed_moved_by_a_far_report_after_a_gap_is_named_as_ours() {
    let pair = |first: i64, north: i32, took: f64| {
        let mut pair = turning(90.0, &[(first, 900), (20_000, 900)]);
        let fast = (500.0 * MMPS_PER_KT) as i32;
        pair.check.own.east_mmps = fast;
        pair.frames[4].1[0].1.east_mmps = (took * MMPS_PER_KT) as i32;
        let place = eastbound()[4];
        pair.adsb
            .places
            .insert(ADDR, vec![(20_000, north, place.2)]);
        pair.judged()
    };
    let ours = Some(Judged::Ours(Class::OursSpeedFromMiss));
    assert_eq!(pair(5_000, NM_E7, 500.0), ours);
    assert_ne!(pair(5_000, 0, 500.0), ours);
    assert_ne!(pair(5_000, NM_E7, 360.0), ours);
    assert_ne!(pair(18_000, NM_E7, 500.0), ours);
}
