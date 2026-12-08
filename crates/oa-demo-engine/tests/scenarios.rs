//! The three scripted scenarios and free play on the committed cut of the pinned hour (OA-DEMO-009):
//! the alert onsets the product's own conflict alert measured, each scenario reaching its stated
//! outcome with the reference controller's entries, and a session replaying from its input log. The
//! alert volumes of the hour and of each window are measured here, not set.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_demo_engine::*;
use oa_pilot_sim::RESPONSE_DELAY_MS;

/// One session step, milliseconds.
const STEP_MS: u64 = 1_000;
use std::collections::BTreeSet;

const CUT_PATH: &str = "../../validation/demo-cut/denver-evaluation-sector-1.oadc";
const SECTOR_PATH: &str = "../../validation/demo-cut/denver-sector-1.oads";
const SECTOR_SHA256: &str = "ea0f05f29b7ad659dd2fbed968e4b55921fecfb9837894179bad65f101505bcf";
const CUT_SHA256: &str = "5b300d10eaae2abfd72f5170642c8e1306e6a1a99bc44d31c9fd1a7df8f76209";
/// Unix nanoseconds of 21:00:00Z on 17 November 2026, the start of the hour.
const EPOCH_NS: i64 = 1_794_949_200_000_000_000;
/// The hysteresis of the conflict alert, seconds (`demo_ca_config`: 5 s).
const HYSTERESIS_MS: u64 = 5_000;
const DAL530: u32 = 0xA4_3B91;
const UAL1305: u32 = 0xA5_DCDE;
const UAL499: u32 = 0xA1_272F;
const UAL2050: u32 = 0xA0_B867;
const UAL1604: u32 = 0xAD_22E1;

/// The engine of a page choice, at the position the page works it from: the scenarios' own positions, LOW SE for the
/// conflict, LOW NW for the level-off, which clears UAL2050 and watches the other position's UAL1604, and HIGH NW for
/// the handoff, and LOW SE for free play, where the aircraft the entries of
/// these tests are about are.
fn load_at(position: SectorPosition) -> DemoEngine {
    let cut = std::fs::read(CUT_PATH).unwrap();
    let sector = std::fs::read(SECTOR_PATH).unwrap();
    let unhex = |text: &str| {
        let mut want = [0u8; 32];
        for (n, b) in want.iter_mut().enumerate() {
            *b = u8::from_str_radix(&text[n * 2..n * 2 + 2], 16).unwrap();
        }
        want
    };
    from_demo_assets_at(
        &cut,
        unhex(CUT_SHA256),
        &sector,
        unhex(SECTOR_SHA256),
        position,
    )
    .unwrap()
    .0
}

fn load_for(scenario: Option<&Scenario>) -> DemoEngine {
    load_at(scenario.map_or(SectorPosition::LowSe, |sc| {
        match SCENARIOS.iter().position(|s| s.id == sc.id) {
            Some(1) => SectorPosition::HighNw,
            Some(2) => SectorPosition::LowNw,
            _ => SectorPosition::LowSe,
        }
    }))
}

fn ms_of(start_ns: i64) -> u64 {
    u64::try_from((start_ns - EPOCH_NS) / 1_000_000).unwrap()
}

/// Steps a session one second at a time to `to_ms`, making the reference entries when their time
/// comes, and calls `each` after every step.
/// What the engine said to an entry that was taken: a selection says the aircraft (its callsign, altitude and type, no
/// address), any other entry says ACCEPTED.
fn answered(response: &str, line: &str) {
    if line.starts_with("SELECT ") {
        assert!(!response.starts_with("REFUSED"), "{line}: {response}");
        assert!(response.split(' ').count() >= 2, "{line}: {response}");
    } else if line.contains("EAST") && !line.starts_with("HO_ACCEPT")
        || line.starts_with("HO_OFFER")
    {
        assert_eq!(response, "OFFERED TO EAST. EAST TAKES IT IN 10 S", "{line}");
    } else {
        assert_eq!(response, "ACCEPTED", "{line}");
    }
}

fn drive(
    session: &mut Session,
    inputs: &[Input],
    to_ms: u64,
    mut each: impl FnMut(&mut Session, u64),
) {
    let mut next = 0;
    while session.now_ms() < to_ms {
        let t = session.now_ms() + STEP_MS;
        session.run_to(t).unwrap();
        while let Some(input) = inputs.get(next).filter(|i| i.at_ms <= t) {
            session.enter(input.line).unwrap();
            answered(session.engine().response(), input.line);
            next += 1;
        }
        each(session, t);
    }
    assert_eq!(next, inputs.len());
}

/// A time, the handoff state of UAL499 then and the ownership counts the frame drew.
type Step = (u64, Option<Handoff>, (u32, u32, u32));

/// The alert records (pair and first time) seen open at any step.
type Records = BTreeSet<(u32, u32, i64)>;

fn note(records: &mut Records, session: &Session) {
    for a in session.engine().active_ca_alerts() {
        records.insert((a.addr_a, a.addr_b, a.start_ns));
    }
}

fn in_window(records: &Records, from_ms: u64, to_ms: u64) -> usize {
    records
        .iter()
        .filter(|r| (from_ms..=to_ms).contains(&ms_of(r.2)))
        .count()
}

// REQ: OA-DEMO-009
#[test]
fn each_scenario_starts_three_minutes_before_its_first_event_and_ends_two_after_its_last() {
    for sc in &SCENARIOS {
        assert_eq!(sc.start_ms() + 180_000, sc.first_event_ms, "{}", sc.id);
        assert_eq!(sc.end_ms(), sc.last_event_ms + 120_000, "{}", sc.id);
        assert!(sc.first_event_ms <= sc.last_event_ms, "{}", sc.id);
        assert!(sc.end_ms() <= 3_600_000, "{}", sc.id);
        assert!(!sc.brief.is_empty() && !sc.title.is_empty());
        let session = Session::new(load_for(Some(sc)), Some(sc)).unwrap();
        assert_eq!(session.now_ms(), sc.start_ms(), "{}", sc.id);
        assert!(sc.events.windows(2).all(|w| w[0].at_ms <= w[1].at_ms));
        assert!(sc.solution.windows(2).all(|w| w[0].at_ms <= w[1].at_ms));
        assert!(sc
            .solution
            .iter()
            .all(|i| (sc.start_ms()..=sc.end_ms()).contains(&i.at_ms)));
    }
    assert_eq!(
        SCENARIOS.map(|s| (s.id, s.start_ms() / 1000, s.end_ms() / 1000)),
        [
            ("conflict", 998, 1_313),
            ("handoff", 570, 1_960),
            ("level-off", 1_366, 1_738)
        ]
    );
}

// The onsets are what the product's conflict alert measures on the cut, not the design's estimates
// (the design said about 19:00 for the first pair).
// REQ: OA-DEMO-009
#[test]
fn the_alert_onsets_are_the_ones_the_product_measures() {
    let mut session = Session::new(load_for(None), None).unwrap();
    let mut onsets: Vec<(&str, u64)> = Vec::new();
    let mut seen: BTreeSet<(&str, i64)> = BTreeSet::new();
    drive(&mut session, &[], 1_900_000, |s, _| {
        for (name, a, b) in [
            ("DAL530/UAL1305", DAL530, UAL1305),
            ("UAL2050/UAL1604", UAL2050, UAL1604),
        ] {
            if let Some(alert) = s.engine().pair_alert(a, b) {
                if seen.insert((name, alert.start_ns)) {
                    onsets.push((name, ms_of(alert.start_ns)));
                }
            }
        }
    });
    assert_eq!(
        onsets,
        [
            // The alert that stays open from 1178 s.
            ("DAL530/UAL1305", 1_178_000),
            ("UAL2050/UAL1604", 1_546_000),
            ("UAL2050/UAL1604", 1_572_000),
            ("UAL2050/UAL1604", 1_593_000),
            ("UAL2050/UAL1604", 1_602_000),
            ("UAL2050/UAL1604", 1_710_000),
            ("UAL2050/UAL1604", 1_743_000),
        ]
    );
}

// REQ: OA-DEMO-009
#[test]
fn the_conflict_alert_ends_within_the_delay_and_the_hysteresis_and_does_not_return() {
    let sc = &SCENARIOS[0];
    // Without the entry the alert is open at every step to 1,320 s and has ended at 1,321 s.
    let mut free = Session::new(load_for(Some(sc)), Some(sc)).unwrap();
    let mut open_until = 0;
    drive(&mut free, &[], 1_400_000, |s, t| {
        if s.engine().pair_alert(DAL530, UAL1305).is_some() {
            open_until = t;
        }
    });
    assert_eq!(open_until, 1_320_000);
    // With it the alert opens at the stated time and has ended within 5 s of the pilot acting.
    let mut session = Session::new(load_for(Some(sc)), Some(sc)).unwrap();
    let entry_ms = sc.solution[1].at_ms;
    let mut onset = None;
    let mut ended = None;
    let mut returned = false;
    drive(&mut session, sc.solution, sc.end_ms(), |s, t| {
        let open = s.engine().pair_alert(DAL530, UAL1305).map(|a| a.start_ns);
        if let (None, Some(start)) = (onset, open) {
            onset = Some(ms_of(start));
        }
        match (open, ended) {
            (None, None) if t > entry_ms => ended = Some(t),
            (Some(_), Some(_)) => returned = true,
            _ => {}
        }
    });
    assert_eq!(onset, Some(1_178_000));
    let ended = ended.unwrap();
    assert_eq!(ended, 1_193_000);
    assert!(ended <= entry_ms + RESPONSE_DELAY_MS as u64 + HYSTERESIS_MS);
    assert!(!returned);
    // DAL530 is level at 11,000 ft, 1,900 ft or more above UAL1305, and says so.
    let fix = session.engine().flown_fix(DAL530).unwrap();
    assert_eq!((fix.altitude_ft, fix.vertical_rate_fpm), (11_000, 0));
    assert_eq!(session.engine().response(), "DAL530 LEVEL 11000");
    assert_eq!(session.now_ms(), sc.end_ms());
}

// REQ: OA-DEMO-009
#[test]
fn the_handoff_changes_the_ownership_drawn_and_says_so_on_the_response_line() {
    let sc = &SCENARIOS[1];
    let mut session = Session::new(load_for(Some(sc)), Some(sc)).unwrap();
    let mut said: Vec<(u64, String)> = Vec::new();
    let mut states: Vec<Step> = Vec::new();
    let mut last = String::new();
    drive(&mut session, sc.solution, sc.end_ms(), |s, t| {
        if s.engine().response() != last {
            last = s.engine().response().to_owned();
            said.push((t, last.clone()));
        }
        if matches!(
            t,
            749_000 | 750_000 | 757_000 | 758_000 | 759_000 | 1_839_000 | 1_840_000
        ) {
            s.frame_digest().unwrap();
            states.push((
                t,
                s.engine().handoff_of(UAL499),
                s.engine().ownership_counts(),
            ));
        }
    });
    assert_eq!(
        said,
        [
            (750_000, "UAL499 HANDOFF OFFERED BY WEST".to_owned()),
            (758_000, "ACCEPTED".to_owned()),
            (
                1_830_000,
                "OFFERED TO EAST. EAST TAKES IT IN 10 S".to_owned()
            ),
            (1_840_000, "UAL499 HANDOFF ACCEPTED BY EAST".to_owned()),
        ]
    );
    // Held by WEST (another position's block), offered, accepted: ours (owned), offered to EAST: still
    // ours until EAST takes it 10 s later, then another position's again.
    let want = [
        (749_000, Some(Handoff::Held(DemoUnit::West)), (0, 1)),
        (750_000, Some(Handoff::OfferedToUs(DemoUnit::West)), (0, 1)),
        (757_000, Some(Handoff::OfferedToUs(DemoUnit::West)), (0, 1)),
        (758_000, Some(Handoff::Ours), (1, 0)),
        (759_000, Some(Handoff::Ours), (1, 0)),
        (
            1_839_000,
            Some(Handoff::OfferedBy {
                to: DemoUnit::East,
                accept_ms: 1_840_000,
            }),
            (1, 0),
        ),
        (1_840_000, Some(Handoff::Given(DemoUnit::East)), (0, 1)),
    ];
    assert_eq!(states.len(), want.len());
    // The other tracks are owned or not by whether they are in our own sector, and move in and out of it, so only
    // the state of UAL499 is exact; the owned count is at least its own track while it is ours.
    for (got, want) in states.iter().zip(want) {
        assert_eq!((got.0, got.1), (want.0, want.1));
        if want.2 .0 == 1 {
            assert!(got.2 .0 >= 1);
        }
    }
}

use oa_display::core::console::DemoUnit;

// REQ: OA-DEMO-009
#[test]
fn a_handoff_entry_out_of_turn_is_refused_by_name() {
    let sc = &SCENARIOS[1];
    // A flight of the other half, which no handoff has touched, is not held by this position: it is not offered, and
    // the refusal says whose it is not, why and what to do, in the product's words for it.
    let mut north_west = Session::new(load_at(SectorPosition::LowNw), None).unwrap();
    north_west.run_to(1_184_000).unwrap();
    north_west.enter("SELECT A43B91").unwrap();
    answered(north_west.engine().response(), "SELECT A43B91");
    north_west.enter("HO_OFFER EAST").unwrap();
    assert!(
        north_west
            .engine()
            .response()
            .starts_with("REFUSED: DAL530 NOT OWNED BY THIS POSITION. ASK ITS OWNER"),
        "{}",
        north_west.engine().response()
    );
    assert_eq!(north_west.engine().handoff_of(DAL530), None);
    let mut session = Session::new(load_for(Some(sc)), Some(sc)).unwrap();
    session.run_to(745_000).unwrap();
    session.enter("SELECT A1272F").unwrap();
    answered(session.engine().response(), "SELECT A1272F");
    // Not offered yet; the neighbour that holds it is not the one named; this position does not hold it.
    session.enter("HO_ACCEPT WEST").unwrap();
    assert_eq!(
        session.engine().response(),
        "REFUSED: NO HANDOFF OFFERED BY THAT UNIT"
    );
    session.enter("HO_OFFER EAST").unwrap();
    assert_eq!(
        session.engine().response(),
        "REFUSED: UAL499 NOT OWNED BY THIS POSITION. WEST HOLDS IT. ACCEPT IT WHEN THEY OFFER IT"
    );
    session.run_to(751_000).unwrap();
    session.enter("HO_ACCEPT EAST").unwrap();
    assert_eq!(
        session.engine().response(),
        "REFUSED: NO HANDOFF OFFERED BY THAT UNIT"
    );
    session.enter("HO_ACCEPT WEST").unwrap();
    assert_eq!(session.engine().response(), "ACCEPTED");
    session.enter("HO_ACCEPT WEST").unwrap();
    assert_eq!(
        session.engine().response(),
        "REFUSED: NO HANDOFF OFFERED BY THAT UNIT"
    );
    session.enter("HO_OFFER EAST").unwrap();
    assert_eq!(
        session.engine().response(),
        "OFFERED TO EAST. EAST TAKES IT IN 10 S"
    );
    session.enter("HO_OFFER WEST").unwrap();
    assert_eq!(
        session.engine().response(),
        "REFUSED: HANDOFF ALREADY OFFERED"
    );
}

// REQ: OA-DEMO-009
#[test]
fn the_level_off_ends_on_ten_thousand_and_the_second_alert_comes_from_ual1604() {
    let sc = &SCENARIOS[2];
    let mut session = Session::new(load_for(Some(sc)), Some(sc)).unwrap();
    let entry_ms = sc.solution[1].at_ms;
    let mut level_at = None;
    let mut alerts: Vec<(u64, u64)> = Vec::new();
    let mut open: Option<u64> = None;
    let mut lowest = i32::MAX;
    let mut said: Vec<String> = Vec::new();
    drive(&mut session, sc.solution, sc.end_ms(), |s, t| {
        let fix = s.engine().flown_fix(UAL2050);
        if let Some(f) = fix {
            lowest = lowest.min(f.altitude_ft);
            if level_at.is_none() && f.altitude_ft == 10_000 && f.vertical_rate_fpm == 0 {
                level_at = Some(t);
            }
        }
        if said.last().map(String::as_str) != Some(s.engine().response()) {
            said.push(s.engine().response().to_owned());
        }
        match (s.engine().pair_alert(UAL2050, UAL1604), open) {
            (Some(a), None) => open = Some(ms_of(a.start_ns)),
            (None, Some(from)) => {
                alerts.push((from, t));
                open = None;
            }
            _ => {}
        }
    });
    // The pilot acts 5 s after the entry, descends at 1,500 ft/min and then 1,000, and levels on the
    // altitude, which it never passes.
    assert_eq!(
        said,
        [
            "",
            "UAL2050 106",
            "ACCEPTED",
            "UAL2050 DESCENDING 10000",
            "UAL2050 LEVEL 10000"
        ]
    );
    assert_eq!(lowest, 10_000);
    assert!(level_at.unwrap() > entry_ms + RESPONSE_DELAY_MS as u64);
    assert_eq!(level_at, Some(1_584_000));
    let fix = session.engine().flown_fix(UAL2050).unwrap();
    assert_eq!((fix.altitude_ft, fix.vertical_rate_fpm), (10_000, 0));
    // The pair alerts at 1546 s, before the first entry at 1552 s (the alert has ended by 1560 s,
    // as it does in free play). Level on 10,000 ft, UAL2050 is level with UAL1604 and the pair
    // alerts again at 1584 s and from 1618 s on, the scenario's second alert, still open at the end.
    assert!(alerts[0].0 < sc.solution[0].at_ms);
    assert_eq!(
        alerts,
        [
            (1_546_000, 1_560_000),
            (1_566_000, 1_580_000),
            (1_584_000, 1_613_000)
        ]
    );
    assert_eq!(open, Some(1_618_000));
}

// REQ: OA-DEMO-009
#[test]
fn a_session_replays_from_its_input_log_to_the_same_frames() {
    for sc in &SCENARIOS {
        let mut session = Session::new(load_for(Some(sc)), Some(sc)).unwrap();
        drive(&mut session, sc.solution, sc.end_ms(), |_, _| {});
        let digest = session.frame_digest().unwrap();
        let log = session.log();
        assert_eq!(log.entries.len(), sc.solution.len());
        assert_eq!(log.end_ms, sc.end_ms());
        // Through the bytes a page would download.
        let bytes = log.encode().unwrap();
        let decoded = InputLog::decode(&bytes).unwrap();
        assert_eq!(decoded, log);
        let mut again = Session::replay(load_for(Some(sc)), Some(sc), &decoded).unwrap();
        assert_eq!(again.frame_digest().unwrap(), digest, "{}", sc.id);
        assert_eq!(again.log(), log);
        assert_eq!(again.engine().response(), session.engine().response());
    }
}

// A different entry gives a different frame: two sessions that each make one entry at the same time,
// a different aircraft each, end on different frames.
// REQ: OA-DEMO-009
#[test]
fn a_different_entry_gives_a_different_frame() {
    let others = ["SELECT A5DCDE", "SELECT UAL1981", "SELECT AD22E1"];
    for (sc, other) in SCENARIOS.iter().zip(others) {
        let first = sc.solution[0];
        assert_ne!(first.line, other, "{}", sc.id);
        let end_with = |line: &str| {
            let mut s = Session::new(load_for(Some(sc)), Some(sc)).unwrap();
            s.run_to(first.at_ms).unwrap();
            s.enter(line).unwrap();
            answered(s.engine().response(), line);
            assert_eq!(s.log().entries.len(), 1);
            s.run_to(sc.end_ms()).unwrap();
            s.frame_digest().unwrap()
        };
        assert_ne!(end_with(first.line), end_with(other), "{}", sc.id);
    }
}

// A page draws every second; a recording of it is replayed drawing only at the entries. The frames
// are the same.
// REQ: OA-DEMO-009
#[test]
fn a_session_drawing_every_second_replays_to_the_frames_of_one_drawing_only_at_entries() {
    for sc in &SCENARIOS {
        let checkpoints = |t: u64| t % 60_000 == 0 || t == sc.end_ms();
        let mut every = Session::new(load_for(Some(sc)), Some(sc)).unwrap();
        let mut seen: Vec<(u64, [u8; 32])> = Vec::new();
        drive(&mut every, sc.solution, sc.end_ms(), |s, t| {
            let digest = s.frame_digest().unwrap();
            if checkpoints(t) {
                seen.push((t, digest));
            }
        });
        let log = every.log();
        // Drawing only at the entries (the entry itself draws) and at the checkpoints.
        let mut sparse = Session::new(load_for(Some(sc)), Some(sc)).unwrap();
        let mut again: Vec<(u64, [u8; 32])> = Vec::new();
        drive(&mut sparse, sc.solution, sc.end_ms(), |s, t| {
            if checkpoints(t) {
                again.push((t, s.frame_digest().unwrap()));
            }
        });
        assert!(!seen.is_empty());
        assert_eq!(seen, again, "{}", sc.id);
        assert_eq!(sparse.log(), log);
        // And the replay of the log, which draws only at the entries.
        let mut replayed = Session::replay(load_for(Some(sc)), Some(sc), &log).unwrap();
        assert_eq!(
            replayed.frame_digest().unwrap(),
            seen.last().unwrap().1,
            "{}",
            sc.id
        );
    }
}

// REQ: OA-DEMO-009
#[test]
fn free_play_runs_the_whole_hour_takes_entries_and_replays() {
    let mut session = Session::new(load_for(None), None).unwrap();
    assert_eq!(session.now_ms(), 0);
    session.run_to(600_000).unwrap();
    session.enter("SELECT A43B91").unwrap();
    answered(session.engine().response(), "SELECT A43B91");
    session.run_to(1_000_000).unwrap();
    // DAL530 is on its way into the sector: the neighbour has offered it, and it is the controller's once accepted.
    assert!(session.engine().offered_to_us().contains(&0xA4_3B91));
    session.enter("ACCEPT").unwrap();
    session.enter("HEADING 180").unwrap();
    session.enter("SPEED 250").unwrap();
    session.run_to(3_600_000).unwrap();
    let counters = session.engine().counters();
    assert_eq!(counters.reports_supplied, 26_765);
    assert_eq!(counters.pilot_clearances, 2);
    assert_eq!(counters.tracker_output_overflow, 0);
    let digest = session.frame_digest().unwrap();
    let log = session.log();
    assert_eq!(log.entries.len(), 4);
    let mut again = Session::replay(load_for(None), None, &log).unwrap();
    assert_eq!(again.frame_digest().unwrap(), digest);
    // Time only runs forward by whole seconds.
    assert!(session.run_to(3_599_000).is_err());
    let mut s = Session::new(load_for(None), None).unwrap();
    assert!(s.run_to(1_500).is_err());
    assert!(s.enter(&"A".repeat(97)).is_err());
    assert!(s.enter("HEADING 361").is_ok());
    assert_eq!(
        s.engine().response(),
        "REFUSED: HEADING REQUIRES 1 TO 360 DEGREES"
    );
    assert!(s.enter("HEADING 1.5").is_err());
    assert!(s.enter("go;").is_err());
}

// The alert volume of the demo setting (5 NM, 1,000 ft, 60 s): measured on the cut and reported.
// REQ: OA-DEMO-009
#[test]
fn the_alert_volume_of_the_hour_and_of_each_window_is_measured() {
    let mut session = Session::new(load_for(None), None).unwrap();
    let mut records = Records::new();
    let mut concurrent = [0u32; 64];
    drive(&mut session, &[], 3_600_000, |s, _| {
        note(&mut records, s);
        let n = s.engine().active_ca_alerts().len();
        concurrent[n.min(63)] += 1;
    });
    let seconds_with_alert: u32 = concurrent[1..].iter().sum();
    let most = concurrent.iter().rposition(|&n| n > 0).unwrap();
    assert_eq!(
        (records.len(), seconds_with_alert, most),
        (204, 3_600 - 622, 10),
        "records in the hour, seconds of the hour with an alert open, most open at once"
    );
    let windows: Vec<usize> = SCENARIOS
        .iter()
        .map(|sc| in_window(&records, sc.start_ms(), sc.end_ms()))
        .collect();
    assert_eq!(windows, [25, 134, 25]);
    // With the reference entries the windows hold these many.
    let solved: Vec<usize> = SCENARIOS
        .iter()
        .map(|sc| {
            let mut s = Session::new(load_for(Some(sc)), Some(sc)).unwrap();
            let mut r = Records::new();
            note(&mut r, &s);
            drive(&mut s, sc.solution, sc.end_ms(), |s, _| note(&mut r, s));
            in_window(&r, sc.start_ms(), sc.end_ms())
        })
        .collect();
    assert_eq!(solved, [21, 134, 23]);
}
