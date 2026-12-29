//! Logs of earlier rules on two flights with routes: one whose run probed every pair at 1,000 ft (rules
//! 1), replayed on a preset with an upper volume, and one whose strip had no `SUA` line.

use super::*;

/// How the notice of a log of rules before 2 begins (OA-REG-136).
pub(super) const CHANGED: &str = "CONFLICT PROBE RULE CHANGED: ";

const EAST: (&str, &str) = (
    "FIX:FIXA:K1:1:- DCT:FIXB:K1:1:-",
    "2f6fb15ca1faf3d7d3f4f082096b670efc91dbe6f4d44c0ac4a57c713e181840",
);
const WEST: (&str, &str) = (
    "FIX:FIXB:K1:1:- DCT:FIXA:K1:1:-",
    "d3df3b47d6d0208e687f8a22e4a3362d84e53e9068789988f2416f3fad24feea",
);

/// Second `second` of two level flights head-on on one airway, 91 NM apart at the start, at 42,000 and
/// 43,500 ft. The first second files their plans and routes.
fn crossing(second: i64) -> crate::ReceiptBatch {
    let receipt_ns = second * 1_000_000_000;
    let (mut tracks, mut plans, mut routes) = (Vec::new(), Vec::new(), Vec::new());
    for (number, lon_e7, east_mmps, altitude_ft, (route, hash), next) in [
        (1, -870_000_000, 100_000, 42_000, EAST, "FIXB"),
        (2, -850_000_000, -100_000, 43_500, WEST, "FIXA"),
    ] {
        // 100 m/s at 41 degrees north is 11,903e-7 degree of longitude a second.
        let lon = lon_e7 + (second - 1) * east_mmps * 11_903 / 100_000;
        let row = |sequence: i64, source: &str, gufi: i64, body: String| {
            crate::test_texts::parse(&format!(
                "v1\t{receipt_ns}\t{receipt_ns}\t{sequence}\t{source}\t{gufi:032X}\tABC10{number}\tZAU1\t{body}"
            ))
            .unwrap()
        };
        tracks.push(row(
            second * 2 + number,
            "SURVEILLANCE",
            0,
            format!(
                "POS\t410000000\t{lon}\t{altitude_ft}\t{east_mmps}\t0\t0\tCALLSIGN\tABC{number:03}"
            ),
        ));
        if second > 1 {
            continue;
        }
        for (index, body) in [
            format!("FLIGHT\tPLAN\tPLAN{number:08}\t2"),
            "FLIGHT\tADDRESS".to_owned(),
            format!("FLIGHT\tIDENTITY_PARTIAL\tABC{number:03}\t-\t-"),
            "FLIGHT\tASSIGNED\t45000".to_owned(),
            "FLIGHT\tOWNER\tSECTOR1".to_owned(),
        ]
        .into_iter()
        .enumerate()
        {
            let sequence = (number - 1) * 5 + i64::try_from(index).unwrap() + 1;
            plans.push(row(sequence, "FLIGHT", number, body));
        }
        for (index, body) in [
            format!("FILED_ROUTE\tPLAN{number:08}\tFIXB\t{route}"),
            format!("CURSOR\tPLAN{number:08}\t{hash}\tFIX:{next}:K1:1:-"),
        ]
        .into_iter()
        .enumerate()
        {
            let sequence = (number - 1) * 2 + i64::try_from(index).unwrap() + 1;
            routes.push(row(sequence, "ROUTE", number, body));
        }
    }
    tracks.extend(plans);
    tracks.extend(routes);
    let route_text = crate::test_texts::compact(&mut tracks);
    crate::ReceiptBatch {
        receipt_ns,
        source_clock_regressions: 0,
        events: tracks,
        route_text,
    }
}

// Derivation: the two flights pass 1,500 ft apart about 14 minutes ahead, which is a conflict at 2,000 ft
// and none at 1,000, and conflict alert, which looks 120 s ahead, has nothing to say of them. So what a
// run under rules 1 recorded on the preset with 2,000 ft above 41,300 ft is what a run records now on
// the preset with 1,000 ft there. Its log, naming rules 1, replays on the 2,000 ft preset with the notice
// first, then that of rules 7. The probe's list is in no digest, so the evidence matches although two flights have an alert the
// run did not give them. With no work allowed the pair is one the banner counts as not evaluated, which
// the run's did not, and the evidence differs from the first probe cycle, the fifth frame. On the
// 1,000 ft preset the old log replays with nothing said, and so does one of the present rules on the
// 2,000 ft preset.
// REQ: OA-REG-136, OA-REG-073
#[test]
fn a_log_of_rules_1_says_the_probe_rule_changed_and_what_the_evidence_leaves_out() {
    let dir = std::env::temp_dir().join(format!("oa-probe-rules-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir(&dir).unwrap();
    let upper = |vertical_ft: u32| {
        format!(
            "{}volume=box,-900000000,900000000,-1800000000,1800000000,41300,60000,9260,{vertical_ft}\n",
            ACCEPTING_PRESET.replace(",5556,1000", ",9260,1000")
        )
    };
    let (flat, two) = (upper(1_000), upper(2_000));
    let session = |preset: &str, work: bool| {
        let mut runtime = runtime_on(preset);
        if !work {
            crate::runtime::regional_set_probe_solve_budget(&mut runtime, 0).unwrap();
        }
        runtime
    };
    // The log, and how many alerts and pairs not evaluated its one probe cycle had.
    let written = |name: &str, preset: &str, work: bool, number: u16| {
        let log = dir.join(name);
        let mut runtime = session(preset, work);
        let model = crate::runtime::regional_adaptation_sha256(&runtime);
        let mut file = FileLog::create(&log, model).unwrap();
        file.apply_strict(&mut runtime, &LogInput::SessionRules { number })
            .unwrap();
        let mut found = Vec::new();
        for second in 1..=5 {
            let step = LogInput::Step {
                batch: crossing(second),
                stamp: Default::default(),
            };
            let frame = file.apply(&mut runtime, &step).frame.unwrap();
            if let Some(cycle) = &frame.conflict_probe {
                assert_eq!((second, cycle.probed_flights), (5, 2));
                let predicted = cycle.aircraft.iter().flat_map(|row| &row.alerts);
                let predicted = predicted.filter(|a| a.time_to_loss_ms.is_some());
                found.push((predicted.count(), cycle.pairs_deferred));
            }
        }
        assert_eq!(file.finish().stop, None);
        (log, found)
    };
    let replay = |log: &Path, preset: &str, work: bool| {
        crate::cli::replay_runtime_log(
            session(preset, work),
            log,
            &crate::cli::MsawSource::Disabled,
            Some(&crate::input_log_file::evidence_path(log)),
        )
    };
    let present = crate::session_rules::PRESENT;
    let (old, found) = written("old.oalog", &flat, true, 1);
    assert_eq!(found, [(0, 0)]);
    let (new, found) = written("new.oalog", &two, true, present);
    assert_eq!(found, [(2, 0)]);
    let (old_no_work, found) = written("old-no-work.oalog", &flat, false, 1);
    assert_eq!(found, [(0, 0)]);
    let (_, found) = written("new-no-work.oalog", &two, false, present);
    assert_eq!(found, [(0, 1)]);

    let matched = replay(&old, &two, true).unwrap();
    assert!(
        matched.contains("replay matches live evidence"),
        "{matched}"
    );
    let differs = replay(&old_no_work, &two, false).unwrap_err();
    assert!(differs.contains("(frame 5) differs"), "{differs}");
    // Four notices are true of a log of rules 1 here: the probe rule, the conflict alert rule (before
    // rules 7), the callsign and flight rule (before rules 10, the full block at any center) and the
    // speed after a gap (before rules 19, said of any session that updated a track).
    for said in [&matched, &differs] {
        assert!(said.starts_with(CHANGED), "{said}");
        for notice in [
            CHANGED,
            "CONFLICT ALERT RULE CHANGED: ",
            "CALLSIGN AND FLIGHT RULE CHANGED: ",
            "TRACK GAP SPEED RULE CHANGED: ",
        ] {
            assert_eq!(said.matches(notice).count(), 1, "{notice}: {said}");
        }
        assert_eq!(said.matches("RULE CHANGED").count(), 4, "{said}");
    }
    // With one minimum everywhere the old log hears only of the callsign and flight rule and of the
    // speed after a gap; a log of the present rules hears of none.
    for (log, preset, notices) in [(&old, &flat, 2), (&new, &two, 0)] {
        let said = replay(log, preset, true).unwrap();
        assert!(said.contains("replay matches live evidence"), "{said}");
        assert_eq!(said.matches("RULE CHANGED").count(), notices, "{said}");
        let named = said.matches("CALLSIGN AND FLIGHT RULE CHANGED: ").count();
        assert_eq!(named, notices / 2, "{said}");
    }
    let _ = fs::remove_dir_all(&dir);
}

// Derivation: the first flight's route crosses the area at its 42,000 ft, about 7 minutes ahead, so the
// probe cycle of second 5 has a special use airspace alert; without the area there is none. The notice is
// said of a log of earlier rules, or of none named, that has the alert.
// REQ: OA-REG-136, OA-DSP-202
#[test]
fn a_replay_says_the_sua_line_is_new_only_for_a_log_of_earlier_rules_with_such_an_alert() {
    use crate::probe_cycle::{SuaSchedule, SuaVolume};
    use crate::session_rules::{PRESENT, SUA_LINE, SUA_LINE_ADDED};
    let ring = [
        (409_000_000, -865_000_000),
        (409_000_000, -863_000_000),
        (411_000_000, -863_000_000),
        (411_000_000, -865_000_000),
    ];
    let rings: [&[(i32, i32)]; 1] = [&ring];
    let session = |area: bool| {
        let mut runtime = accepting_runtime();
        let volume = SuaVolume {
            designation: "R-TEST".into(),
            area: oa_airspace::core::geom::build_area_e7(&rings, 0.0).unwrap(),
            floor_msl_ft: 41_000,
            ceiling_msl_ft: 43_000,
            agl: Default::default(),
            schedule: SuaSchedule::Continuous,
            sua_id: None,
            controller: None,
        };
        let volumes = if area { vec![volume] } else { Vec::new() };
        crate::runtime::regional_set_sua_volumes(&mut runtime, volumes).unwrap();
        runtime
    };
    for (number, area, said) in [
        (None, true, true),
        (Some(SUA_LINE - 1), true, true),
        (Some(SUA_LINE - 1), false, false),
        (Some(PRESENT), true, false),
    ] {
        let name = format!("oa-sua-rule-{}-{number:?}-{area}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        let path = dir.join("run.oalog");
        let mut runtime = session(area);
        let model = crate::runtime::regional_adaptation_sha256(&runtime);
        let mut log = FileLog::create(&path, model).unwrap();
        if let Some(number) = number {
            log.apply_strict(&mut runtime, &LogInput::SessionRules { number })
                .unwrap();
        }
        for second in 1..=5 {
            let (batch, stamp) = (crossing(second), Default::default());
            log.apply_strict(&mut runtime, &LogInput::Step { batch, stamp })
                .unwrap();
        }
        assert_eq!(log.finish().stop, None);
        assert_eq!(runtime.alerts_sent().0, area, "{number:?}");
        let msaw = crate::cli::MsawSource::Disabled;
        let text = crate::cli::replay_runtime_log(session(area), &path, &msaw, None).unwrap();
        assert_eq!(text.contains(SUA_LINE_ADDED), said, "{number:?} {area}");
        let _ = fs::remove_dir_all(&dir);
    }
}
