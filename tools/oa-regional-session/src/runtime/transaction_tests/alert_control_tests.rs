//! Operator conflict-alert controls through the regional runtime: pair and group suppression and
//! area inhibits, created, expired and removed on the session's own table, with the audit records,
//! the facility preset policy and the strip text.
#![allow(clippy::indexing_slicing, clippy::panic)]

use super::*;
use crate::alert_control::{
    alert_controls_text, AlertControlAudit, AlertControlCommand, AlertControlKind,
    AlertControlRequest, PublishedTarget, NOTICE_MAX_CHARS,
};
use oa_safety::inhibit::{GroupSuppressPurpose, TrackCase};

const S: i64 = 1_000_000_000;
/// Six tracks in three co-located pairs, so three conflicts: (0,1), (2,3) and (4,5).
const TRACKS: [u32; 6] = [0, 1, 2, 3, 4, 5];

/// A preset with the whole globe as its default volume (3 NM, 1000 ft), a 60 s suppression limit,
/// military group suppression allowed, and area inhibits up to 120 s, starting now, 5 degrees
/// across. Test values, not facility minima.
const PRESET: &str = "OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-2000,60000,5556,1000\nmax_alert_suppression_ns=60000000000\nallow_military_group_suppression=true\ninhibit_max_duration_ns=120000000000\ninhibit_max_start_ahead_ns=0\ninhibit_max_extent_e7=50000000\n";

const REGISTRY: &[u8] = b"OACERT-LOCAL-PRINCIPALS-V1\n51\toperate\n52\tmonitor\n53\tconfigure\n";

static NEXT_CONTROL_TEST: AtomicU64 = AtomicU64::new(0);

/// A square 1 degree by 0.8 degree around aircraft 0 and 1, which stand at 41 N, 87 W. The next
/// pair stands 0.5 degree east, outside it.
const AREA_AROUND_PAIR_01: [(i32, i32); 4] = [
    (405_000_000, -875_000_000),
    (415_000_000, -875_000_000),
    (415_000_000, -867_000_000),
    (405_000_000, -867_000_000),
];

pub(in crate::runtime) struct Fixture {
    pub(in crate::runtime) runtime: RegionalRuntime,
    pub(in crate::runtime) audit: AlertControlAudit,
    dir: std::path::PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn runtime_on(preset: Option<&str>, width: u32, height: u32) -> RegionalRuntime {
    let mut profile = DEFAULT_REGIONAL_RUN_PROFILE;
    profile.surveillance.max_tracks = 6;
    profile.surveillance.max_candidate_pairs = 15;
    profile.surveillance.max_open_alerts = 8;
    profile.surveillance.frame_width = width;
    profile.surveillance.frame_height = height;
    profile.max_flights = 6;
    let model = synthetic_model().expect("public synthetic adaptation");
    let snapshot = oa_airspace::core::snapshot::encode(&model).expect("encode synthetic model");
    let cfg = SurveillanceConfig {
        centre_lat_e7: 410_000_000,
        centre_lon_e7: -870_000_000,
        range_nm: 90.0,
    };
    match preset {
        Some(bytes) => regional_new_with_ca_preset_and_profile_for_test(
            model,
            oa_sha256::sha256(&snapshot),
            *b"ZAU1",
            cfg,
            profile,
            bytes.as_bytes(),
        ),
        None => {
            regional_new_with_profile(model, oa_sha256::sha256(&snapshot), *b"ZAU1", cfg, profile)
        }
    }
    .expect("six-track runtime")
}

fn fixture_with(preset: Option<&str>, width: u32, height: u32) -> Fixture {
    let serial = NEXT_CONTROL_TEST.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "oa-regional-alert-control-{}-{serial}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).expect("create synthetic output directory");
    Fixture {
        runtime: runtime_on(preset, width, height),
        audit: AlertControlAudit {
            audit_log: dir.join("alert-control.audit"),
            checkpoint: oa_audit_core::genesis(),
            registry: oa_audit_core::parse_principal_registry(REGISTRY)
                .expect("synthetic principal registry"),
        },
        dir,
    }
}

fn fixture() -> Fixture {
    fixture_with(Some(PRESET), 1200, 604)
}

/// A stationary report of aircraft `k` at 20,000 ft. Aircraft 2p and 2p+1 stand together, and
/// each pair is 0.5 degree east of the previous one.
fn report(runtime: &RegionalRuntime, time_ns: i64, k: u32, sequence: u64) -> NormalizedEvent {
    NormalizedEvent {
        receipt_ns: time_ns,
        input_receipt_ns: time_ns,
        source_ns: time_ns,
        sequence,
        source_message_id: None,
        source: SourceKind::Surveillance,
        identity: Identity {
            flight_gufi: 0,
            aircraft_address: 0x00ac_0000 + k,
        },
        centre: runtime.centre,
        kind: EventKind::Position {
            latitude_e7: 410_000_000,
            longitude_e7: -870_000_000 + 5_000_000 * i32::try_from(k / 2).unwrap(),
            altitude_ft: Some(20_000),
            east_mmps: 0,
            north_mmps: 0,
            vertical_rate_fpm: Some(0),
            track_callsign: None,
            accuracy: crate::input::PositionAccuracy::FIXED_10M,
            squawk: None,
        },
    }
}

fn step(runtime: &mut RegionalRuntime, second: i64) -> RegionalFrame {
    let events = TRACKS
        .iter()
        .map(|k| {
            report(
                runtime,
                second * S,
                *k,
                u64::try_from(second).unwrap() * 100 + u64::from(*k),
            )
        })
        .collect();
    regional_step(
        runtime,
        &ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: second * S,
            source_clock_regressions: 0,
            events,
        },
    )
    .expect("frame")
}

/// Frames at 1 s to 5 s: the three conflicts are open and presented at 5 s.
fn warm(runtime: &mut RegionalRuntime) -> RegionalFrame {
    let mut frame = step(runtime, 1);
    for second in 2..=5 {
        frame = step(runtime, second);
    }
    assert_eq!(frame.surveillance.ca_open.len(), 3, "three open conflicts");
    frame
}

const fn pair(k: u32) -> (u32, u32) {
    (0x00ac_0000 + 2 * k, 0x00ac_0000 + 2 * k + 1)
}

fn command(principal: u64, second: i64, request: AlertControlRequest) -> AlertControlCommand {
    AlertControlCommand {
        principal,
        time_ns: u64::try_from(second * S).unwrap(),
        reason: "SECTOR COORDINATION".to_owned(),
        role: None,
        request,
    }
}

fn pair_request(k: u32, duration_s: i64) -> AlertControlRequest {
    let (addr_a, addr_b) = pair(k);
    AlertControlRequest::PairSuppress {
        addr_a,
        addr_b,
        duration_ns: duration_s * S,
    }
}

fn group_request(duration_s: i64) -> AlertControlRequest {
    AlertControlRequest::GroupSuppress {
        members: vec![0x00ac_0002, 0x00ac_0003, 0x00ac_0004],
        purpose: GroupSuppressPurpose::MilitarySpecialOperation,
        duration_ns: duration_s * S,
    }
}

fn area_request(duration_s: i64) -> AlertControlRequest {
    AlertControlRequest::AreaInhibit {
        vertices: AREA_AROUND_PAIR_01.to_vec(),
        alt_low_ft: 10_000,
        alt_high_ft: 30_000,
        duration_ns: duration_s * S,
    }
}

fn has_pair(frame: &RegionalFrame, k: u32) -> bool {
    let (a, b) = pair(k);
    frame
        .surveillance
        .ca_open
        .iter()
        .any(|alert| (alert.addr_a, alert.addr_b) == (a, b))
}

fn records(fixture: &Fixture) -> Vec<oa_audit_core::Record> {
    let mut out = Vec::new();
    let end = oa_audit_log::shell::read_records(
        &fixture.audit.audit_log,
        fixture.audit.checkpoint,
        &mut |record| out.push(record),
    )
    .expect("the audit log verifies up to the session checkpoint");
    assert_eq!(end, fixture.audit.checkpoint);
    out
}

fn details(record: &oa_audit_core::Record) -> String {
    String::from_utf8(
        record
            .event
            .details
            .get(..usize::from(record.event.details_len))
            .unwrap()
            .to_vec(),
    )
    .unwrap()
}

fn target(record: &oa_audit_core::Record) -> String {
    String::from_utf8(
        record
            .event
            .target
            .get(..usize::from(record.event.target_len))
            .unwrap()
            .to_vec(),
    )
    .unwrap()
}

fn control(f: &mut Fixture, c: &AlertControlCommand) -> crate::alert_control::AlertControlReceipt {
    regional_alert_control(&mut f.runtime, &mut f.audit, c).expect("command is accepted")
}

fn strip_texts(runtime: &RegionalRuntime) -> Vec<String> {
    surveillance::surveillance_text_rows(&runtime.surveillance)
        .expect("runtime text rows")
        .into_iter()
        .map(|row| row.text)
        .filter(|text| text.starts_with("CA SUPPRESSIONS"))
        .collect()
}

/// The strip text with nothing in force and `n` controls ended in the last minute.
fn ended_only(n: u32) -> String {
    format!("CA SUPPRESSIONS 0 INHIBITS 0 ENDED {n}")
}

fn list_marks_suppressed(runtime: &RegionalRuntime) -> usize {
    surveillance::surveillance_text_rows(&runtime.surveillance)
        .expect("runtime text rows")
        .into_iter()
        .filter(|row| row.text.ends_with(" SUPPRESSED"))
        .count()
}

// Derivation: aircraft 0 and 1 stand together at 20,000 ft inside the 3 NM and 1000 ft default
// volume, so the three pairs are in conflict from the second frame. The pair command is given at
// 5 s for 3 s: its window is [5 s, 8 s). Before it takes effect its audit record is the first on
// the chain, by principal 51 in the operate role, for the acknowledge action, with an accepted
// result. At 6 s and 7 s the pair is still detected (three pairs in conflict, one suppressed, one
// receipt of source "pair"), is not presented, is marked SUPPRESSED in the alert list, and the strip
// says one suppression. At 8 s the window is over (end exclusive): the same instance is presented
// again, the flag is clear and the strip text is gone.
// REQ: OA-CA-035, OA-CA-060, OA-SAF-021, OA-SAF-023, OA-AUDIT-001, OA-AUDIT-005
#[test]
fn a_pair_suppression_is_audited_first_stays_detected_and_is_counted_then_expires() {
    let mut f = fixture();
    let before = warm(&mut f.runtime);
    let start = before
        .surveillance
        .ca_open
        .iter()
        .find(|a| (a.addr_a, a.addr_b) == pair(0))
        .unwrap()
        .start_ns;
    let receipt = control(&mut f, &command(51, 5, pair_request(0, 3)));
    assert_eq!(receipt.kind, AlertControlKind::Pair);
    assert!(!receipt.removed);
    assert_eq!((receipt.start_ns, receipt.end_ns), (5 * S, 8 * S));
    assert_eq!(receipt.audit_sequence, 1);
    let log = records(&f);
    assert_eq!(log.len(), 1);
    let record = &log[0];
    assert_eq!(record.event.principal, 51);
    assert_eq!(record.event.role, oa_audit_core::Role::Operate);
    assert_eq!(record.event.action, oa_audit_core::Action::AlertAcknowledge);
    assert_eq!(record.event.time_ns, u64::try_from(5 * S).unwrap());
    assert_eq!(target(record), "CA-PAIR AC0000/AC0001");
    let text = details(record);
    assert!(text.starts_with("ALERT-CONTROL-V1\nop\tcreate\nkind\tpair\nprincipal\t51\n"));
    assert!(
        text.contains(&format!("alert_start_ns\t{start}\n")),
        "{text}"
    );
    assert!(text.contains("duration_ns\t3000000000\n"));
    assert!(text.ends_with(&format!("result\taccepted\nid\t{}\n", receipt.id)));

    for second in [6, 7] {
        let frame = step(&mut f.runtime, second);
        assert!(!has_pair(&frame, 0), "suppressed at {second} s");
        assert!(has_pair(&frame, 1) && has_pair(&frame, 2));
        assert_eq!(frame.surveillance.ca_stats.in_conflict, 3, "still detected");
        assert_eq!(frame.surveillance.ca_stats.suppressed, 1, "and counted");
        assert!(frame
            .surveillance
            .ca_suppressed
            .iter()
            .any(|r| r.source == 1 && r.inhibition_id == receipt.id && r.alert_start_ns == start));
        assert_eq!(
            strip_texts(&f.runtime),
            ["CA SUPPRESSIONS 1 INHIBITS 0 ENDED 0"]
        );
        assert_eq!(list_marks_suppressed(&f.runtime), 1);
    }
    let back = step(&mut f.runtime, 8);
    let alert = back
        .surveillance
        .ca_open
        .iter()
        .find(|a| (a.addr_a, a.addr_b) == pair(0))
        .expect("the pair is presented again at the end instant");
    assert_eq!(alert.start_ns, start, "the same alert instance");
    assert_eq!(alert.flags & oa_ca::AF_SUPPRESSED, 0);
    assert_eq!(back.surveillance.ca_stats.suppressed, 0);
    assert_eq!(strip_texts(&f.runtime), [ended_only(1)]);
    assert_eq!(list_marks_suppressed(&f.runtime), 0);
}

// Derivation: members 2, 3 and 4 are named; only pair (2,3) has both ends in the set, (4,5) has one
// outsider and (0,1) none. The group runs [5 s, 7 s). At 6 s only (2,3) is hidden, by a "group"
// receipt; at 7 s the window is over and it returns.
// REQ: OA-CA-035, OA-CA-060, OA-SAF-022, OA-SAF-023
#[test]
fn a_group_suppression_hides_only_pairs_inside_the_set_and_expires() {
    let mut f = fixture();
    warm(&mut f.runtime);
    let receipt = control(&mut f, &command(53, 5, group_request(2)));
    assert_eq!(receipt.kind, AlertControlKind::Group);
    assert_eq!((receipt.start_ns, receipt.end_ns), (5 * S, 7 * S));
    let log = records(&f);
    assert_eq!(log[0].event.role, oa_audit_core::Role::Configure);
    assert_eq!(target(&log[0]), "CA-GROUP n=3 first=AC0002");
    assert!(details(&log[0]).contains("members\tAC0002,AC0003,AC0004\n"));
    let frame = step(&mut f.runtime, 6);
    assert!(has_pair(&frame, 0) && has_pair(&frame, 2));
    assert!(!has_pair(&frame, 1), "pair (2,3) is inside the group");
    assert_eq!(frame.surveillance.ca_stats.in_conflict, 3);
    assert_eq!(frame.surveillance.ca_stats.suppressed, 1);
    assert!(frame
        .surveillance
        .ca_suppressed
        .iter()
        .any(|r| r.source == 2 && r.inhibition_id == receipt.id));
    assert_eq!(
        strip_texts(&f.runtime),
        ["CA SUPPRESSIONS 1 INHIBITS 0 ENDED 0"]
    );
    let back = step(&mut f.runtime, 7);
    assert!(has_pair(&back, 1));
    assert_eq!(strip_texts(&f.runtime), [ended_only(1)]);
}

// Derivation: the area covers aircraft 0 and 1 (41 N, 87 W) between 10,000 and 30,000 ft; the
// others are 0.5 degree and more east, outside it. It runs [5 s, 9 s). While it is in force pair
// (0,1) is hidden by an area receipt (source 0), still detected, the strip says one inhibit and no
// suppression, and the conflict-alert net reads inhibited; at 9 s it expires, the table is
// cleaned (no review event is left behind) and the pair returns.
// REQ: OA-CA-035, OA-CA-060, OA-SAF-023
#[test]
fn an_area_inhibit_hides_the_alerts_inside_it_and_expires() {
    let mut f = fixture();
    warm(&mut f.runtime);
    let receipt = control(&mut f, &command(51, 5, area_request(4)));
    assert_eq!(receipt.kind, AlertControlKind::Area);
    assert_eq!((receipt.start_ns, receipt.end_ns), (5 * S, 9 * S));
    assert_eq!(target(&records(&f)[0]), "CA-AREA vertices=4");
    let text = details(&records(&f)[0]);
    assert!(
        text.contains("vertices\t405000000:-875000000,415000000:-875000000,415000000:-867000000,405000000:-867000000\n"),
        "{text}"
    );
    assert!(text.contains("alt_ft\t10000..30000\n") && text.contains("duration_ns\t4000000000\n"));
    for second in [6, 8] {
        let frame = step(&mut f.runtime, second);
        assert!(!has_pair(&frame, 0), "inhibited at {second} s");
        assert!(has_pair(&frame, 1) && has_pair(&frame, 2));
        assert_eq!(frame.surveillance.ca_stats.in_conflict, 3);
        assert_eq!(frame.surveillance.ca_stats.suppressed, 1);
        assert!(frame
            .surveillance
            .ca_suppressed
            .iter()
            .any(|r| r.source == 0 && r.inhibition_id == receipt.id));
        assert_eq!(
            strip_texts(&f.runtime),
            ["CA SUPPRESSIONS 0 INHIBITS 1 ENDED 0"]
        );
        assert_eq!(list_marks_suppressed(&f.runtime), 1);
    }
    let back = step(&mut f.runtime, 9);
    assert!(has_pair(&back, 0));
    assert_eq!(back.surveillance.ca_stats.suppressed, 0);
    assert_eq!(strip_texts(&f.runtime), [ended_only(1)]);
    assert!(!back
        .surveillance
        .ca_suppressed
        .iter()
        .any(|r| r.inhibition_id == receipt.id));
}

// Derivation: each kind is created at 5 s for the longest window the preset allows and removed at
// 6 s by a different principal (52 is a monitor and is refused, 53 may). The removal is audited as
// its own record before it takes effect, names the principal and the kind; at the 7 s frame the
// alert is presented again, the strip text is gone, and a second removal of the same id is
// refused, audited, with the reason "no such control in force; check the id".
// REQ: OA-CA-060, OA-SAF-021, OA-SAF-022, OA-AUDIT-002, OA-AUDIT-005
#[test]
fn each_kind_of_control_can_be_removed_and_the_alert_returns() {
    let cases = [
        (AlertControlKind::Pair, pair_request(0, 60), 0u32),
        (AlertControlKind::Group, group_request(60), 1),
        (AlertControlKind::Area, area_request(60), 0),
    ];
    for (kind, request, hidden_pair) in cases {
        let mut f = fixture();
        warm(&mut f.runtime);
        let made = control(&mut f, &command(51, 5, request));
        let hidden = step(&mut f.runtime, 6);
        assert!(
            !has_pair(&hidden, hidden_pair),
            "{kind:?} hides pair {hidden_pair}"
        );
        assert_eq!(strip_texts(&f.runtime).len(), 1);

        let checkpoint_before = f.audit.checkpoint;
        let monitor = regional_alert_control(
            &mut f.runtime,
            &mut f.audit,
            &command(52, 6, AlertControlRequest::Remove { kind, id: made.id }),
        )
        .expect_err("a monitor may not remove");
        assert!(!monitor.audited);
        assert_eq!(f.audit.checkpoint, checkpoint_before);

        let removed = control(
            &mut f,
            &command(53, 6, AlertControlRequest::Remove { kind, id: made.id }),
        );
        assert!(removed.removed);
        assert_eq!((removed.kind, removed.id), (kind, made.id));
        assert_eq!(removed.audit_sequence, 2);
        let log = records(&f);
        assert_eq!(log.len(), 2);
        assert_eq!(log[1].event.principal, 53);
        assert_eq!(
            target(&log[1]),
            format!(
                "CA-REMOVE {} id={}",
                match kind {
                    AlertControlKind::Pair => "pair",
                    AlertControlKind::Group => "group",
                    AlertControlKind::Area => "area",
                    AlertControlKind::Terrain => "terrain",
                    AlertControlKind::TerrainAircraft => "terrain-aircraft",
                    AlertControlKind::TerrainAll => "terrain-all",
                    AlertControlKind::Emergency => "emergency",
                    AlertControlKind::EmergencyMark => "emergency-mark",
                },
                made.id
            )
        );
        let text = details(&log[1]);
        assert!(
            text.contains("op\tremove\n") && text.contains("principal\t53\n"),
            "{text}"
        );
        assert!(text.ends_with(&format!("result\taccepted\nid\t{}\n", made.id)));

        let frame = step(&mut f.runtime, 7);
        assert!(
            has_pair(&frame, hidden_pair),
            "{kind:?} removed, alert is back"
        );
        assert_eq!(frame.surveillance.ca_stats.suppressed, 0);
        assert_eq!(strip_texts(&f.runtime), [ended_only(1)]);

        let again = regional_alert_control(
            &mut f.runtime,
            &mut f.audit,
            &command(53, 7, AlertControlRequest::Remove { kind, id: made.id }),
        )
        .expect_err("a removed control cannot be removed again");
        assert!(again.audited);
        assert_eq!(again.reason, "no such control in force; check the id");
        let log = records(&f);
        assert_eq!(log.len(), 3);
        assert!(details(&log[2])
            .ends_with("result\trefused\nrefusal\tno such control in force; check the id\n"));
    }
}

// Derivation: each refusal comes from the facility policy or the request and is returned with its
// reason, appended to the chain as a refused record that names the principal, and changes nothing:
// the next frame still presents the alert. The preset allows 60 s of suppression, military groups,
// and areas of 120 s and 5 degrees.
// REQ: OA-CA-060, OA-SAF-021, OA-SAF-022, OA-AUDIT-001, OA-AUDIT-005
#[test]
fn a_command_the_facility_policy_refuses_is_refused_with_its_reason_and_audited_as_refused() {
    let mut f = fixture();
    warm(&mut f.runtime);
    let wide: Vec<(i32, i32)> = vec![
        (300_000_000, -900_000_000),
        (400_000_000, -900_000_000),
        (400_000_000, -800_000_000),
    ];
    let cases: Vec<(AlertControlRequest, &str)> = vec![
        (
            pair_request(0, 61),
            "the duration exceeds the facility maximum suppression; give a shorter duration",
        ),
        (pair_request(0, 0), "the duration must be positive"),
        (
            AlertControlRequest::PairSuppress {
                addr_a: 0x00ac_0000,
                addr_b: 0x00ac_0002,
                duration_ns: S,
            },
            "no open conflict alert between those tracks; check the two ids",
        ),
        (
            AlertControlRequest::GroupSuppress {
                members: vec![0x00ac_0002, 0x00ac_0003],
                purpose: GroupSuppressPurpose::Other,
                duration_ns: S,
            },
            "group suppression is permitted only for a military special operation",
        ),
        (
            AlertControlRequest::GroupSuppress {
                members: vec![0x00ac_0002],
                purpose: GroupSuppressPurpose::MilitarySpecialOperation,
                duration_ns: S,
            },
            "a group needs two to 64 tracks",
        ),
        (
            AlertControlRequest::GroupSuppress {
                members: vec![0x00ac_0002, 0x00ac_0002],
                purpose: GroupSuppressPurpose::MilitarySpecialOperation,
                duration_ns: S,
            },
            "the group has a zero or repeated track, or the same group is already suppressed; check the tracks",
        ),
        (
            area_request(121),
            "the duration exceeds the facility maximum; give a shorter duration",
        ),
        (
            AlertControlRequest::AreaInhibit {
                vertices: wide,
                alt_low_ft: 0,
                alt_high_ft: 40_000,
                duration_ns: S,
            },
            "the area exceeds the facility extent limit; give a smaller area",
        ),
        (
            AlertControlRequest::AreaInhibit {
                vertices: AREA_AROUND_PAIR_01.to_vec(),
                alt_low_ft: 30_000,
                alt_high_ft: 10_000,
                duration_ns: S,
            },
            "the altitude band is inverted; give the lower altitude first",
        ),
    ];
    for (n, (request, why)) in cases.into_iter().enumerate() {
        let refusal =
            regional_alert_control(&mut f.runtime, &mut f.audit, &command(51, 5, request))
                .expect_err(why);
        assert_eq!(refusal.reason, why);
        assert!(refusal.audited, "{why}");
        let log = records(&f);
        assert_eq!(log.len(), n + 1);
        let record = log.last().unwrap();
        assert_eq!(record.event.principal, 51);
        assert!(
            details(record).ends_with(&format!("result\trefused\nrefusal\t{why}\n")),
            "{why}"
        );
    }
    let log = records(&f);
    let no_open = details(&log[2]);
    assert!(no_open.contains("alert_start_ns\tnone\n"), "{no_open}");
    let first = details(&log[0]);
    assert!(first.contains("addrs\tAC0000,AC0001\n"));
    assert!(first.contains("alert_start_ns\t") && !first.contains("alert_start_ns\tnone"));
    let frame = step(&mut f.runtime, 6);
    assert_eq!(
        frame.surveillance.ca_open.len(),
        3,
        "nothing was suppressed"
    );
    assert_eq!(frame.surveillance.ca_stats.suppressed, 0);
    assert!(strip_texts(&f.runtime).is_empty());
}

// Derivation: a preset with no group permission, no inhibit limits and a 5 s suppression limit
// refuses group suppression, area inhibit (no duration limit configured) and a 6 s pair
// suppression, each with the reason read from the policy; a session with no issued preset (the
// development settings) holds no policy and refuses a pair suppression for want of one. The same
// 5 s pair suppression is accepted on the preset session.
// REQ: OA-CA-036, OA-CA-060, OA-SAF-021, OA-SAF-022
#[test]
fn the_preset_policy_decides_what_the_session_accepts() {
    let narrow = "OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-2000,60000,5556,1000\nmax_alert_suppression_ns=5000000000\nallow_military_group_suppression=false\n";
    let mut f = fixture_with(Some(narrow), 1200, 604);
    warm(&mut f.runtime);
    let refused = |f: &mut Fixture, request| {
        regional_alert_control(&mut f.runtime, &mut f.audit, &command(51, 5, request))
            .expect_err("refused")
            .reason
    };
    assert_eq!(
        refused(&mut f, group_request(2)),
        "facility policy does not permit group suppression; REPORT TO TECHNICIAN"
    );
    assert_eq!(
        refused(&mut f, area_request(2)),
        "facility policy sets no area inhibit duration limit; REPORT TO TECHNICIAN"
    );
    assert_eq!(
        refused(&mut f, pair_request(0, 6)),
        "the duration exceeds the facility maximum suppression; give a shorter duration"
    );
    let ok = control(&mut f, &command(51, 5, pair_request(0, 5)));
    assert_eq!(ok.end_ns, 10 * S);

    let mut dev = fixture_with(None, 1200, 604);
    warm(&mut dev.runtime);
    let refusal = regional_alert_control(
        &mut dev.runtime,
        &mut dev.audit,
        &command(51, 5, pair_request(0, 1)),
    )
    .expect_err("no policy without an issued preset");
    assert_eq!(
        refusal.reason,
        "facility policy permits no alert suppression; REPORT TO TECHNICIAN"
    );
    assert!(refusal.audited);
}

// Derivation: an unknown principal, a disabled-role (monitor) principal, principal 0 and time 0 are
// refused before any record can be made (the registry yields no valid role), so the log is not
// created; operate (51) and configure (53) are accepted.
// REQ: OA-CA-060, OA-AUDIT-002
#[test]
fn only_a_registered_principal_with_an_acknowledge_role_may_command() {
    let mut f = fixture();
    warm(&mut f.runtime);
    let positive = "audit principal and timestamp must be positive; REPORT TO TECHNICIAN";
    for (principal, second, why) in [
        (
            99,
            5,
            "alert control principal refused: UnknownPrincipal; REPORT TO TECHNICIAN",
        ),
        (
            52,
            5,
            "alert control principal refused: RoleDenied; REPORT TO TECHNICIAN",
        ),
        (0, 5, positive),
        (51, 0, positive),
    ] {
        let refusal = regional_alert_control(
            &mut f.runtime,
            &mut f.audit,
            &command(principal, second, pair_request(0, 3)),
        )
        .expect_err("refused");
        assert!(
            !refusal.audited,
            "principal {principal}: {}",
            refusal.reason
        );
        assert_eq!(refusal.reason, why);
    }
    assert!(
        !f.audit.audit_log.exists(),
        "no record without a valid role"
    );
    assert_eq!(f.audit.checkpoint, oa_audit_core::genesis());
    assert!(has_pair(&step(&mut f.runtime, 6), 0));
    control(&mut f, &command(51, 6, pair_request(0, 3)));
    control(&mut f, &command(53, 6, pair_request(1, 3)));
    assert_eq!(records(&f).len(), 2);
}

// Derivation: a command is audited before it takes effect, so when the audit append fails the
// control does not exist. The log path sits in a protected location the sealed guard refuses, so
// the append fails; the alert is still presented and no suppression is counted.
// REQ: OA-CA-060, OA-AUDIT-005, OA-AUDIT-006
#[test]
fn a_command_whose_audit_record_cannot_be_written_does_not_take_effect() {
    let mut f = fixture();
    warm(&mut f.runtime);
    f.audit.audit_log = f
        .dir
        .join("scds")
        .join("rec-20261119")
        .join("day2-synthetic")
        .join("audit.log");
    let refusal = regional_alert_control(
        &mut f.runtime,
        &mut f.audit,
        &command(51, 5, pair_request(0, 3)),
    )
    .expect_err("the audit append fails");
    assert!(!refusal.audited);
    assert!(
        refusal.reason.starts_with("alert control audit append"),
        "{}",
        refusal.reason
    );
    assert!(!f.audit.audit_log.exists());
    assert_eq!(f.audit.checkpoint, oa_audit_core::genesis());
    let frame = step(&mut f.runtime, 6);
    assert!(has_pair(&frame, 0));
    assert_eq!(frame.surveillance.ca_stats.suppressed, 0);
    assert!(strip_texts(&f.runtime).is_empty());
}

// Derivation: a command dated before the session clock (the last frame, 5 s) is refused and
// audited; dated at the clock it is accepted.
// REQ: OA-CA-060, OA-AUDIT-005
#[test]
fn a_command_dated_before_the_session_clock_is_refused() {
    let mut f = fixture();
    warm(&mut f.runtime);
    let refusal = regional_alert_control(
        &mut f.runtime,
        &mut f.audit,
        &command(51, 4, pair_request(0, 3)),
    )
    .expect_err("dated before the clock");
    assert_eq!(
        refusal.reason,
        "the command is dated before the session clock; REPORT TO TECHNICIAN"
    );
    assert!(refusal.audited);
    control(&mut f, &command(51, 5, pair_request(0, 3)));
}

// Derivation: pair suppression records spent at their end stay in the 128-slot table unless they
// are dropped, and area inhibits stay in the 64-slot table unless they are cleaned each cycle. 140
// back-to-back one-second pair suppressions and 70 one-second area inhibits all succeed, so
// neither table fills; the conflict-alert net's event log is drained, so an area inhibit is never
// refused for a full log. The strip counts the 60 that ended in the last minute.
// REQ: OA-CA-060, OA-SAF-021
#[test]
fn spent_controls_do_not_fill_the_tables_in_a_long_session() {
    let mut f = fixture();
    warm(&mut f.runtime);
    for second in 5..145 {
        control(&mut f, &command(51, second, pair_request(0, 1)));
        let frame = step(&mut f.runtime, second + 1);
        assert!(has_pair(&frame, 0), "the control ended at {} s", second + 1);
    }
    for second in 145..215 {
        control(&mut f, &command(51, second, area_request(1)));
        let frame = step(&mut f.runtime, second + 1);
        assert!(has_pair(&frame, 0));
    }
    // One control ended each second; those of the last minute (ending 156 s to 215 s) are counted.
    assert_eq!(strip_texts(&f.runtime), [ended_only(60)]);
}

// Derivation: the strip text appears on the mode row, right-aligned, while a control is in force
// or ended in the last minute, and is at most `NOTICE_MAX_CHARS` characters. The longest it can
// be, 144 suppressions (128 pair and 16 group), 64 inhibits and 64 ended, is 40 characters; on the
// 1200 px minimum width the mode row's longest possible text (its 77-character reservation) ends at
// 8 + 77 * 7 + 2 = 549 px, and the notice starts at 1200 - 8 - 40 * 7 = 912 px, so the two
// never meet. The strict helper then finds no overlap among every row actually drawn on a 1200 px
// frame holding a suppression and an inhibit at once.
// REQ: OA-CA-060, OA-DSP-097
#[test]
fn the_strip_notice_fits_its_row_beside_the_mode_label_at_the_minimum_width() {
    let longest = alert_controls_text(144, 64, 64).expect("controls in force");
    assert_eq!(longest, "CA SUPPRESSIONS 144 INHIBITS 64 ENDED 64");
    assert_eq!(longest.len(), 40);
    assert!(longest.len() <= NOTICE_MAX_CHARS);
    assert_eq!(alert_controls_text(0, 0, 0), None);
    assert_eq!(
        alert_controls_text(1, 0, 0).as_deref(),
        Some("CA SUPPRESSIONS 1 INHIBITS 0 ENDED 0")
    );
    assert_eq!(
        alert_controls_text(0, 1, 2).as_deref(),
        Some("CA SUPPRESSIONS 0 INHIBITS 1 ENDED 2")
    );

    let plan = oa_display::status_strip::regional_status_plan().unwrap();
    let mode_row = plan
        .row(oa_display::status_strip::StatusStripRow::Mode)
        .unwrap();
    assert_eq!(mode_row.size(), 7);
    let mode_right = mode_row.bounds_for(&"W".repeat(77)).unwrap().x1;
    assert_eq!(mode_right, 8 + 77 * 7 + 2);
    assert_eq!(mode_right, 549);
    assert!(mode_row.bounds_for(&"W".repeat(78)).is_err());
    let notice_left = oa_display::core::font::text_block_bounds_px(
        ((1200 - 8) * 16, mode_row.y_px() * 16),
        mode_row.size(),
        oa_display::core::list::ALIGN_RIGHT,
        longest.len(),
        1,
        mode_row.pitch_px(),
    )
    .x0;
    assert_eq!(notice_left, 1200 - 8 - 40 * 7);
    assert_eq!(notice_left, 912);
    assert!(mode_right < notice_left, "{mode_right} {notice_left}");

    let mut f = fixture_with(Some(PRESET), 1200, 604);
    warm(&mut f.runtime);
    control(&mut f, &command(51, 5, pair_request(1, 30)));
    control(&mut f, &command(51, 5, area_request(30)));
    step(&mut f.runtime, 6);
    assert_eq!(
        strip_texts(&f.runtime),
        ["CA SUPPRESSIONS 1 INHIBITS 1 ENDED 0"]
    );
    let rows = surveillance::surveillance_text_rows(&f.runtime.surveillance).unwrap();
    let notice = rows
        .iter()
        .find(|row| row.text == "CA SUPPRESSIONS 1 INHIBITS 1 ENDED 0")
        .unwrap();
    let mode = rows
        .iter()
        .find(|row| row.text.starts_with("MODE "))
        .expect("mode row is drawn");
    assert!(
        mode.bounds.x1 <= notice.bounds.x0,
        "{:?} {:?}",
        mode.bounds,
        notice.bounds
    );
    // Anchored 8 px in from the edge (770), the padded bounds end 4 px past the anchor.
    assert_eq!(notice.bounds.x1, 1200 - 8 + 4);
    assert_eq!(notice.bounds.y0, mode.bounds.y0);
    assert_eq!(
        surveillance::surveillance_text_colour(&f.runtime.surveillance, &notice.text),
        Some(oa_display::palette::ALERT)
    );
    super::overflow_pixels::assert_all_text_disjoint(&f.runtime);
}

// Derivation: a pair control given at 5 s for 3 s ends at 8 s. At the 8 s frame the strip reads
// ENDED 1 with nothing in force, so the end is shown for review rather than discarded; the count
// stays through 67 s (59 s after the end) and is gone at 68 s (60 s after it), when no text is
// left at all.
// REQ: OA-SAF-012, OA-DSP-068, OA-CA-060
#[test]
fn an_expired_control_is_shown_as_ended_for_sixty_seconds() {
    let mut f = fixture();
    warm(&mut f.runtime);
    control(&mut f, &command(51, 5, pair_request(0, 3)));
    step(&mut f.runtime, 7);
    assert_eq!(
        strip_texts(&f.runtime),
        ["CA SUPPRESSIONS 1 INHIBITS 0 ENDED 0"]
    );
    step(&mut f.runtime, 8);
    assert_eq!(strip_texts(&f.runtime), [ended_only(1)]);
    step(&mut f.runtime, 67);
    assert_eq!(strip_texts(&f.runtime), [ended_only(1)]);
    step(&mut f.runtime, 68);
    assert!(strip_texts(&f.runtime).is_empty());
}

// Derivation: the three kinds end together at 8 s (a 3 s window from 5 s): the strip reads ENDED 3,
// with no suppressions or inhibits in force, and the ended record holds one of each kind with the
// control ids the commands returned and the end time 8 s.
// REQ: OA-SAF-012, OA-DSP-068, OA-CA-060
#[test]
fn every_kind_that_expires_is_recorded_with_its_id_and_end_time() {
    let mut f = fixture();
    warm(&mut f.runtime);
    let pair_id = control(&mut f, &command(51, 5, pair_request(0, 3))).id;
    let group_id = control(&mut f, &command(51, 5, group_request(3))).id;
    let area_id = control(&mut f, &command(51, 5, area_request(3))).id;
    step(&mut f.runtime, 7);
    assert!(f.runtime.surveillance.ended_controls().items().is_empty());
    step(&mut f.runtime, 8);
    assert_eq!(strip_texts(&f.runtime), [ended_only(3)]);
    let mut got: Vec<_> = f
        .runtime
        .surveillance
        .ended_controls()
        .items()
        .iter()
        .map(|c| (c.kind, c.id, c.end_ns))
        .collect();
    got.sort_by_key(|c| c.1);
    let mut want = vec![
        (AlertControlKind::Pair, pair_id, 8 * S),
        (AlertControlKind::Group, group_id, 8 * S),
        (AlertControlKind::Area, area_id, 8 * S),
    ];
    want.sort_by_key(|c| c.1);
    assert_eq!(got, want);
}

// Derivation: a removal at 6 s is recorded at once, at the command's time, without waiting for the
// next frame: the strip, drawn at the 6 s frame, reads ENDED 1; and the ended record holds the
// control with end 6 s. The same holds for each kind.
// REQ: OA-SAF-012, OA-DSP-068, OA-CA-060
#[test]
fn a_removed_control_is_recorded_at_the_command_time() {
    for (kind, request) in [
        (AlertControlKind::Pair, pair_request(0, 60)),
        (AlertControlKind::Group, group_request(60)),
        (AlertControlKind::Area, area_request(60)),
    ] {
        let mut f = fixture();
        warm(&mut f.runtime);
        let made = control(&mut f, &command(51, 5, request));
        assert!(f.runtime.surveillance.ended_controls().items().is_empty());
        control(
            &mut f,
            &command(53, 6, AlertControlRequest::Remove { kind, id: made.id }),
        );
        let items = f.runtime.surveillance.ended_controls().items();
        assert_eq!(items.len(), 1, "{kind:?}");
        assert_eq!(
            (items[0].kind, items[0].id, items[0].end_ns),
            (kind, made.id, 6 * S)
        );
    }
}

// Derivation: a pair control that ended at 8 s is dropped from the table by the next command's own
// expiry pass; the command first notes it, so a second command given after the end and before
// any frame does not lose the review. Both the ended pair and the new group are then counted.
// REQ: OA-SAF-012, OA-DSP-068
#[test]
fn a_command_does_not_drop_an_end_it_has_not_recorded() {
    let mut f = fixture();
    warm(&mut f.runtime);
    let pair_id = control(&mut f, &command(51, 5, pair_request(0, 3))).id;
    control(&mut f, &command(51, 9, group_request(30)));
    let items = f.runtime.surveillance.ended_controls().items();
    assert_eq!(items.len(), 1);
    assert_eq!(
        (items[0].kind, items[0].id, items[0].end_ns),
        (AlertControlKind::Pair, pair_id, 8 * S)
    );
}

fn ci_tag_rows(runtime: &RegionalRuntime) -> usize {
    surveillance::surveillance_text_rows(&runtime.surveillance)
        .expect("runtime text rows")
        .into_iter()
        .filter(|row| row.text.split(' ').any(|word| word == "CI"))
        .count()
}

// Derivation: the pair (0,1) is suppressed over [5 s, 8 s). While it is in force both data blocks
// carry the `CI` tag and the open alert is still the same instance; at 8 s the window is over and
// no block carries it. Another pair's aircraft are not marked by it.
// REQ: OA-CA-035, OA-CA-061
#[test]
fn both_data_blocks_of_a_suppressed_pair_carry_the_ci_mark_until_it_expires() {
    let mut f = fixture();
    warm(&mut f.runtime);
    assert_eq!(ci_tag_rows(&f.runtime), 0, "nothing marked before an entry");
    control(&mut f, &command(51, 5, pair_request(0, 3)));
    step(&mut f.runtime, 6);
    assert_eq!(ci_tag_rows(&f.runtime), 2);
    step(&mut f.runtime, 8);
    assert_eq!(ci_tag_rows(&f.runtime), 0);
}

/// A fixture whose runtime keeps `f.audit`'s log as its entry chain, so the end of a suppression
/// that nobody commanded lands on the chain the entry went on.
pub(in crate::runtime) fn chained() -> Fixture {
    chained_with(PRESET)
}

fn chained_with(preset: &str) -> Fixture {
    let mut f = fixture_with(Some(preset), 1200, 604);
    regional_set_entry_audit(
        &mut f.runtime,
        AlertControlAudit {
            audit_log: f.audit.audit_log.clone(),
            checkpoint: f.audit.checkpoint,
            registry: oa_audit_core::parse_principal_registry(REGISTRY)
                .expect("synthetic principal registry"),
        },
    );
    f
}

/// The chain records, read up to the checkpoint the runtime keeps.
fn chain_records(f: &Fixture) -> Vec<oa_audit_core::Record> {
    let checkpoint = regional_entry_checkpoint(&f.runtime).expect("the runtime keeps a chain");
    let mut out = Vec::new();
    oa_audit_log::shell::read_records(&f.audit.audit_log, checkpoint, &mut |record| {
        out.push(record);
    })
    .expect("the chain verifies up to the runtime's checkpoint");
    out
}

fn enter(f: &mut Fixture, principal: u64, second: i64, request: AlertControlRequest) {
    regional_ca_control(&mut f.runtime, &command(principal, second, request))
        .expect("command is accepted");
}

/// The reason a command through the session's own chain is refused for.
fn enter_refused(
    f: &mut Fixture,
    principal: u64,
    second: i64,
    request: AlertControlRequest,
) -> String {
    regional_ca_control(&mut f.runtime, &command(principal, second, request))
        .expect_err("command is refused")
        .reason
}

/// The end records (`op end`) among the chain records.
fn end_records(f: &Fixture) -> Vec<oa_audit_core::Record> {
    chain_records(f)
        .into_iter()
        .filter(|r| details(r).contains("\nop\tend\n"))
        .collect()
}

/// A stationary report like [`report`] with the aircraft `k` moved `east_e7` in longitude.
fn report_moved(
    runtime: &RegionalRuntime,
    time_ns: i64,
    k: u32,
    sequence: u64,
    east_e7: i32,
) -> NormalizedEvent {
    let mut event = report(runtime, time_ns, k, sequence);
    if let EventKind::Position { longitude_e7, .. } = &mut event.kind {
        *longitude_e7 += east_e7;
    }
    event
}

// Derivation: the pair (0,1) is suppressed by principal 51 at 5 s for 3 s; it runs out at 8 s. The
// frame that finds it appends exactly one end record on the chain after the entry: reason EXPIRED,
// principal 51, dated 8 s, naming the pair. Later frames append nothing more.
// REQ: OA-CA-060, OA-CA-061, OA-AUDIT-001, OA-AUDIT-005
#[test]
fn an_expired_suppression_is_audited_once_under_its_principal_at_its_end() {
    let mut f = chained();
    warm(&mut f.runtime);
    enter(&mut f, 51, 5, pair_request(0, 3));
    step(&mut f.runtime, 7);
    assert!(end_records(&f).is_empty(), "still in force at 7 s");
    step(&mut f.runtime, 8);
    step(&mut f.runtime, 9);
    step(&mut f.runtime, 10);
    let ends = end_records(&f);
    assert_eq!(ends.len(), 1);
    let record = &ends[0];
    assert_eq!(record.event.principal, 51);
    assert_eq!(record.event.role, oa_audit_core::Role::Operate);
    assert_eq!(record.event.time_ns, u64::try_from(8 * S).unwrap());
    assert_eq!(target(record), "CA-PAIR AC0000/AC0001");
    let text = details(record);
    assert!(text.contains("\noperator_reason\tEXPIRED\n"), "{text}");
    assert!(text.contains(&format!("end_ns\t{}\n", 8 * S)), "{text}");
    assert_eq!(chain_records(&f).len(), 2, "the entry, then the end");
}

// Derivation: a 60 s suppression of pair (0,1) is entered at 5 s, then aircraft 1 is reported a degree
// east (about 45 NM, past the 3 NM volume) from 6 s on. The alert is closed into the log, with both
// tracks still held, 120 s after its last cycle in conflict, which the logged alert dates; the alert
// leaves the scope 3 s after that cycle (OA-CA-076) and the suppression ends then, not at 65 s, with
// one record, reason ALERT CLOSED, under principal 51.
// REQ: OA-CA-060, OA-CA-061, OA-AUDIT-001, OA-AUDIT-005, OA-CA-076
#[test]
fn a_suppression_whose_pair_parted_is_audited_as_alert_closed() {
    let mut f = chained();
    warm(&mut f.runtime);
    enter(&mut f, 51, 5, pair_request(0, 60));
    let (a, b) = pair(0);
    let mut logged = None;
    for second in 6..=140 {
        let frame = step_moved(&mut f, second, &[1]);
        if logged.is_none() {
            logged = frame
                .surveillance
                .ca_closed
                .iter()
                .find(|alert| (alert.addr_a, alert.addr_b) == (a, b))
                .map(|alert| (second, alert.end_ns));
        }
    }
    let (logged_at, last_conflict_ns) = logged.expect("the alert is closed into the log");
    assert_eq!(logged_at * S, last_conflict_ns + 120 * S);
    let ends = end_records(&f);
    assert_eq!(ends.len(), 1);
    assert_eq!(ends[0].event.principal, 51);
    let text = details(&ends[0]);
    assert!(text.contains("\noperator_reason\tALERT CLOSED\n"), "{text}");
    assert_eq!(
        ends[0].event.time_ns,
        u64::try_from(last_conflict_ns + 3 * S).unwrap()
    );
}

/// One second of the six aircraft, the aircraft in `moved` reported a degree east of where they sit.
fn step_moved(f: &mut Fixture, second: i64, moved: &[u32]) -> RegionalFrame {
    let events = TRACKS
        .iter()
        .map(|k| {
            let east = if moved.contains(k) { 10_000_000 } else { 0 };
            report_moved(
                &f.runtime,
                second * S,
                *k,
                u64::try_from(second).unwrap() * 100 + u64::from(*k),
                east,
            )
        })
        .collect();
    regional_step(
        &mut f.runtime,
        &ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: second * S,
            source_clock_regressions: 0,
            events,
        },
    )
    .expect("frame")
}

// Derivation: pair 1 is in conflict through 5 s; aircraft 2 is then reported a degree east until 40 s and
// back. While the pair is in conflict its alert is on the frame; the first frame without it is 3 s or more
// after the last cycle in conflict, which the last frame that had it dates (OA-CA-076, the display hold);
// the alert is held open, not shown, and is the same alert, with the same start, when its pair is in
// conflict again inside the hold of 120 s.
// REQ: OA-CA-076
#[test]
fn a_pair_out_of_conflict_is_off_the_frame_after_3_s_and_back_as_the_same_alert_inside_the_hold() {
    let mut f = chained();
    let warmed = warm(&mut f.runtime);
    let (a, b) = pair(1);
    let find = |frame: &RegionalFrame| {
        frame
            .surveillance
            .ca_open
            .iter()
            .find(|alert| (alert.addr_a, alert.addr_b) == (a, b))
            .copied()
    };
    let start = find(&warmed).expect("the pair's alert").start_ns;
    let (mut last_seen, mut hidden_from) = (None, None);
    for second in 6..=40 {
        let frame = step_moved(&mut f, second, &[2]);
        if let Some(alert) = find(&frame) {
            assert!(
                hidden_from.is_none(),
                "shown again at {second} s while the aircraft is apart"
            );
            assert!(second * S - alert.end_ns < 3 * S, "{second} s");
            last_seen = Some(alert.end_ns);
        } else {
            hidden_from.get_or_insert(second);
        }
    }
    let hidden = hidden_from.expect("the alert leaves the frame");
    let end = last_seen.expect("the alert was shown after 5 s");
    // The frame before it was shown, so its last cycle in conflict is under 3 s before it; this one is
    // 3 s or more after.
    assert!(hidden * S - end >= 3 * S && (hidden - 1) * S - end < 3 * S);
    let mut shown_again = None;
    for second in 41..=100 {
        let frame = step_moved(&mut f, second, &[]);
        if shown_again.is_none() {
            shown_again = find(&frame);
        }
    }
    let again = shown_again.expect("the pair is shown again inside the hold");
    assert_eq!(again.start_ns, start, "the same alert");
}

// Derivation: a 60 s suppression of pair (0,1) is entered at 5 s, then aircraft 1 is reported a degree
// east from 6 s to 40 s and back from 41 s. The suppression ends when the alert leaves the scope, 3 s
// after its last cycle in conflict, at 8 s (OA-CA-076); a command naming the pair while the alert is
// only held is refused as naming no open alert. When the pair is in conflict again, inside the hold of
// 120 s, it is the same alert, with its original start, shown and not suppressed.
// REQ: OA-CA-076, OA-CA-060
#[test]
fn a_suppression_ends_when_the_alert_leaves_the_scope_and_the_pair_back_is_shown_unsuppressed() {
    let mut f = chained();
    let warmed = warm(&mut f.runtime);
    let (a, b) = pair(0);
    let find = |frame: &RegionalFrame| {
        frame
            .surveillance
            .ca_open
            .iter()
            .find(|alert| (alert.addr_a, alert.addr_b) == (a, b))
            .copied()
    };
    let start = find(&warmed).expect("the pair's alert").start_ns;
    enter(&mut f, 51, 5, pair_request(0, 60));
    let mut again = None;
    for second in 6..=60 {
        let moved: &[u32] = if second <= 40 { &[1] } else { &[] };
        let frame = step_moved(&mut f, second, moved);
        let suppressed = frame
            .surveillance
            .ca_suppressed
            .iter()
            .any(|r| r.alert_start_ns == start && r.source == 1);
        if second == 20 {
            assert!(!suppressed && find(&frame).is_none(), "off the scope");
            assert_eq!(end_records(&f).len(), 1, "the suppression ended");
            let refusal =
                regional_ca_control(&mut f.runtime, &command(51, 20, pair_request(0, 60)))
                    .expect_err("no alert is shown");
            assert_eq!(
                refusal.reason,
                "no open conflict alert between those tracks; check the two ids"
            );
        }
        if second > 40 && again.is_none() {
            again = find(&frame).map(|alert| (second, alert));
        }
    }
    // The pair was last in conflict at 10 s (the tracks coast on the last report), as the test above
    // finds, so the alert left the scope and the suppression ended at 13 s.
    let ends = end_records(&f);
    assert_eq!(ends[0].event.time_ns, u64::try_from(13 * S).unwrap());
    let (second, alert) = again.expect("the pair is shown again inside the hold");
    assert!(second <= 60);
    assert_eq!(alert.start_ns, start, "the same alert");
    assert_eq!(alert.flags & oa_ca::AF_SUPPRESSED, 0, "unsuppressed");
    assert_eq!(end_records(&f).len(), 1, "no second end");
}

// Derivation: a 60 s suppression of pair (0,1) is entered at 5 s, then neither aircraft of it is
// reported again while the other pairs are, until the tracker drops them. The alert closes with
// the tracks gone; the suppression ends then with one record, reason TRACK LOST.
// REQ: OA-CA-060, OA-CA-061, OA-AUDIT-001, OA-AUDIT-005
#[test]
fn a_suppression_whose_track_was_lost_is_audited_as_track_lost() {
    // A preset allowing 120 s, so the suppression is still in force when the tracker drops the pair.
    let mut f = chained_with(&PRESET.replace(
        "max_alert_suppression_ns=60000000000",
        "max_alert_suppression_ns=120000000000",
    ));
    // Aircraft 0 and 1 last report at 2 s, so the tracker drops them at 63 s (age over 60 s) and
    // the alert closes a few frames later, inside a suppression entered at 5 s that runs to 125 s.
    for second in 1..=70 {
        let events = TRACKS
            .iter()
            .filter(|k| **k >= 2 || second <= 2)
            .map(|k| {
                report(
                    &f.runtime,
                    second * S,
                    *k,
                    u64::try_from(second).unwrap() * 100 + u64::from(*k),
                )
            })
            .collect();
        let frame = regional_step(
            &mut f.runtime,
            &ReceiptBatch {
                route_text: Default::default(),
                receipt_ns: second * S,
                source_clock_regressions: 0,
                events,
            },
        )
        .expect("frame");
        if second == 5 {
            assert_eq!(
                frame.surveillance.ca_open.len(),
                3,
                "the pair's alert is open"
            );
            enter(&mut f, 51, 5, pair_request(0, 120));
        }
    }
    let ends = end_records(&f);
    assert_eq!(ends.len(), 1);
    let end_ns = ends[0].event.time_ns;
    assert!(end_ns >= u64::try_from(63 * S).unwrap() && end_ns < u64::try_from(125 * S).unwrap());
    assert_eq!(ends[0].event.principal, 51);
    let text = details(&ends[0]);
    assert!(text.contains("\noperator_reason\tTRACK LOST\n"), "{text}");
}

/// The strip rows that say pair-end audit records are not on the chain, each without the count of
/// the aircraft held at 5 NM, which only ever follows the notice (OA-DSP-140): what is compared
/// is the notice's full text at the head of its row.
fn unaudited_rows(runtime: &RegionalRuntime) -> Vec<String> {
    surveillance::surveillance_text_rows(&runtime.surveillance)
        .expect("runtime text rows")
        .into_iter()
        .map(|row| row.text)
        .map(|text| match text.split_once(" | ISR ") {
            Some((notice, _)) => notice.to_owned(),
            None => text,
        })
        .filter(|text| text.contains("ALERT END NOT AUDITED"))
        .collect()
}

/// `f.runtime` keeping its entry chain in `entry.audit` beside the fixture's own chain, with
/// `registry` as that chain's principals. `f.audit` (principals 51, 52, 53 and 54) is the chain
/// that commands go through in the test, so the suppression's author need not be in `registry`.
fn entry_chain_with(registry: &[u8]) -> Fixture {
    let mut f = fixture();
    f.audit.registry = oa_audit_core::parse_principal_registry(
        b"OACERT-LOCAL-PRINCIPALS-V1\n51\toperate\n52\tmonitor\n53\tconfigure\n54\toperate\n",
    )
    .expect("synthetic principal registry");
    regional_set_entry_audit(
        &mut f.runtime,
        AlertControlAudit {
            audit_log: f.dir.join("entry.audit"),
            checkpoint: oa_audit_core::genesis(),
            registry: oa_audit_core::parse_principal_registry(registry)
                .expect("synthetic principal registry"),
        },
    );
    f
}

// Derivation: the suppression of pair (0,1) is entered by principal 51 at 5 s for 3 s, on a chain
// whose registry does not know 51; the runtime's entry chain knows only 53. It ends at 8 s and its
// end record cannot be written (principal refused). The frame at 8 s is still produced and the
// alert is presented again at 8 s, not later. The strip shows ALERT END NOT AUDITED 1 from the
// next frame (the failure is found after the 8 s frame is drawn), and still 1 at 9 s and 10 s: the
// record stays pending, is tried each frame, is counted once. Before the end the strip has no such
// line (count 0). The entry chain holds no record.
// REQ: OA-CA-060, OA-CA-061, OA-AUDIT-001
#[test]
fn an_end_record_that_cannot_be_written_does_not_fail_the_step_or_keep_the_alert_hidden() {
    let mut f = entry_chain_with(b"OACERT-LOCAL-PRINCIPALS-V1\n53\tconfigure\n");
    warm(&mut f.runtime);
    control(&mut f, &command(51, 5, pair_request(0, 3)));
    for second in [6, 7] {
        let frame = step(&mut f.runtime, second);
        assert!(!has_pair(&frame, 0), "still suppressed at {second} s");
        assert!(unaudited_rows(&f.runtime).is_empty());
    }
    let back = step(&mut f.runtime, 8);
    assert!(has_pair(&back, 0), "the alert is presented again at 8 s");
    assert_eq!(back.surveillance.ca_stats.suppressed, 0);
    assert_eq!(f.runtime.surveillance.ended_controls().audit_unwritten(), 1);
    for second in [9, 10] {
        step(&mut f.runtime, second);
        assert_eq!(unaudited_rows(&f.runtime), ["ALERT END NOT AUDITED 1"]);
    }
    assert!(!f.runtime.failed);
    assert_eq!(
        regional_entry_checkpoint(&f.runtime).map(|c| c.count),
        Some(0)
    );
}

// Derivation: pair (0,1) is entered by principal 54 and pair 1 (aircraft 2 and 3) by principal 51, both
// ending at 8 s, and the runtime's entry chain knows 51 and not 54. The failing first item does
// not hold back the second: after 8 s the chain holds exactly one end record, for 51, and the strip
// counts 1 (the 54 record), which stays 1 while later frames write nothing more.
// REQ: OA-CA-060, OA-CA-061, OA-AUDIT-001
#[test]
fn a_failing_end_record_does_not_block_a_later_one_that_can_be_written() {
    let mut f = entry_chain_with(b"OACERT-LOCAL-PRINCIPALS-V1\n51\toperate\n");
    warm(&mut f.runtime);
    control(&mut f, &command(54, 5, pair_request(0, 3)));
    control(&mut f, &command(51, 5, pair_request(1, 3)));
    for second in 8..=11 {
        step(&mut f.runtime, second);
    }
    let ends: Vec<_> = {
        let checkpoint = regional_entry_checkpoint(&f.runtime).expect("chain");
        let mut out = Vec::new();
        oa_audit_log::shell::read_records(&f.dir.join("entry.audit"), checkpoint, &mut |r| {
            out.push(r);
        })
        .expect("the chain verifies");
        out
    };
    assert_eq!(ends.len(), 1);
    assert_eq!(ends[0].event.principal, 51);
    assert_eq!(target(&ends[0]), "CA-PAIR AC0002/AC0003");
    assert_eq!(unaudited_rows(&f.runtime), ["ALERT END NOT AUDITED 1"]);
}

// Derivation: two suppressions (pairs 0 and 1) by principal 51 end at 8 s while the directory of
// the chain is gone. The steps at 8 s and 9 s succeed, the strip says 2 from 9 s and stays 2 past
// the 60 s notice time (a frame at 69 s, 61 s after the ends: the pending records are not
// dropped). With the directory back, the next frame writes both records, once each, and the line is
// gone; a further frame writes nothing more (chain: 2 entries, 2 ends).
// REQ: OA-CA-060, OA-CA-061, OA-AUDIT-001, OA-AUDIT-005
#[test]
fn end_records_wait_for_the_chain_and_are_written_once_when_it_returns() {
    let mut f = chained();
    warm(&mut f.runtime);
    enter(&mut f, 51, 5, pair_request(0, 3));
    enter(&mut f, 51, 5, pair_request(1, 3));
    let away = f.dir.with_extension("away");
    std::fs::rename(&f.dir, &away).expect("move the chain's directory away");
    step(&mut f.runtime, 8);
    step(&mut f.runtime, 9);
    assert_eq!(unaudited_rows(&f.runtime), ["ALERT END NOT AUDITED 2"]);
    step(&mut f.runtime, 68);
    step(&mut f.runtime, 69);
    assert_eq!(unaudited_rows(&f.runtime), ["ALERT END NOT AUDITED 2"]);
    std::fs::rename(&away, &f.dir).expect("restore the chain's directory");
    step(&mut f.runtime, 70);
    assert!(unaudited_rows(&f.runtime).is_empty());
    assert_eq!(end_records(&f).len(), 2);
    step(&mut f.runtime, 71);
    assert_eq!(end_records(&f).len(), 2);
    // The two commands, the gap record that closes the appends lost while the directory was away,
    // and the two end records after it.
    let records = chain_records(&f);
    let actions: Vec<_> = records.iter().map(|r| r.event.action).collect();
    assert_eq!(records.len(), 5);
    assert_eq!(actions[2], oa_audit_core::Action::ChainGap);
    assert!(actions[..2]
        .iter()
        .chain(&actions[3..])
        .all(|a| *a != oa_audit_core::Action::ChainGap));
    assert!(unaudited_rows(&f.runtime).is_empty());
}

/// The terrain net's line on the scope: this session has no terrain provider, so the net never
/// reported; an inhibit in force adds its count.
const MSAW_PLAIN: &[&str] = &["MSAW UNAVAILABLE: NEVER REPORTED - REPORT TO TECHNICIAN, AGE --"];
const MSAW_INHIBITED: &[&str] = &[
    "MSAW NO END BY P51: SECTOR COORDINAT",
    "MSAW UNAVAILABLE: NEVER REPORTED - REPORT TO TECHNICIAN, AGE --, INH 1",
];

/// The facility's adapted volumes of these tests: volume 7 is the square around aircraft 0 and 1
/// and 10,000 to 30,000 ft, volume 9 a square far from every aircraft.
const VOLUMES: &str = "volume 7 10000 30000 40.5,-87.5/41.5,-87.5/41.5,-86.7/40.5,-86.7\nvolume 9 0 5000 10.5,-87.5/11.5,-87.5/11.5,-86.7/10.5,-86.7\n";

fn adapt_volumes(f: &mut Fixture) {
    let config = crate::terrain_volumes::parse_volumes_file(VOLUMES.as_bytes()).expect("volumes");
    crate::runtime::regional_enable_terrain_volumes(&mut f.runtime, &config).expect("volumes set");
}

fn terrain_request(volume: u32) -> AlertControlRequest {
    AlertControlRequest::TerrainVolume { volume }
}

fn aircraft_request(k: u32, case: TrackCase) -> AlertControlRequest {
    AlertControlRequest::TerrainAircraft {
        addr: 0x00ac_0000 + k,
        case,
    }
}

fn msaw_rows(runtime: &RegionalRuntime) -> Vec<String> {
    surveillance::surveillance_text_rows(&runtime.surveillance)
        .expect("runtime text rows")
        .into_iter()
        .map(|row| row.text)
        .filter(|text| text.starts_with("MSAW "))
        .collect()
}

fn refusal(f: &mut Fixture, c: &AlertControlCommand) -> crate::alert_control::AlertControlRefusal {
    regional_alert_control(&mut f.runtime, &mut f.audit, c).expect_err("command is refused")
}

// Derivation: the facility's volumes are adapted before the run. A session given none refuses
// volume 7 as unknown, audited as refused. Given the volumes, volume 7 is accepted at 7 s with no
// end (the receipt's end is the open end), the scope shows the terrain net inhibited with "NO END" at
// 8 s, at 10 s and at 100,000 s (no clock ends it), and conflict alert is untouched: the pair inside the
// area is still presented and the conflict-alert strip notice does not appear. A volume the
// facility did not adapt (8) is refused and audited, and creates nothing.
// REQ: OA-CA-062
#[test]
fn a_terrain_inhibit_names_an_adapted_volume_shows_on_the_scope_and_has_no_end() {
    let mut f = fixture();
    warm(&mut f.runtime);
    let refused = refusal(&mut f, &command(51, 5, terrain_request(7)));
    assert_eq!(
        refused.reason,
        "no adapted volume has that number; give a volume the facility adapted"
    );
    assert!(refused.audited);
    let log = records(&f);
    assert_eq!(log.len(), 1);
    assert_eq!(target(&log[0]), "TERRAIN-VOLUME 7");
    assert!(details(&log[0]).contains("result\trefused\n"));
    let frame = step(&mut f.runtime, 6);
    assert_eq!(msaw_rows(&f.runtime), MSAW_PLAIN);
    assert!(has_pair(&frame, 0));

    adapt_volumes(&mut f);
    let unknown = refusal(&mut f, &command(51, 6, terrain_request(8)));
    assert_eq!(
        unknown.reason,
        "no adapted volume has that number; give a volume the facility adapted"
    );
    assert!(unknown.audited);
    let receipt = control(&mut f, &command(51, 7, terrain_request(7)));
    assert_eq!(receipt.kind, AlertControlKind::Terrain);
    assert_eq!((receipt.start_ns, receipt.end_ns), (7 * S, i64::MAX));
    let log = records(&f);
    assert_eq!(log.len(), 3);
    assert_eq!(target(&log[2]), "TERRAIN-VOLUME 7");
    let text = details(&log[2]);
    assert!(
        text.contains("kind\tterrain\n")
            && text.contains("volume\t7\n")
            && text.contains("end\tnone\n")
            && text.contains("result\taccepted\n"),
        "{text}"
    );
    for second in [8, 10, 60, 110] {
        let frame = step(&mut f.runtime, second);
        assert_eq!(msaw_rows(&f.runtime), MSAW_INHIBITED, "at {second} s");
        assert!(has_pair(&frame, 0), "conflict alert is not inhibited");
        assert!(strip_texts(&f.runtime).is_empty());
        let published = &frame.surveillance.terrain_inhibits;
        assert_eq!(published.len(), 1, "published to every position");
        assert_eq!(
            (published[0].id, published[0].target, published[0].principal),
            (receipt.id, PublishedTarget::Volume(7), 51)
        );
        assert_eq!(published[0].start_ns, 7 * S);
    }
    // Once is enough.
    let again = refusal(&mut f, &command(51, 110, terrain_request(7)));
    assert_eq!(
        again.reason,
        "that volume is already inhibited; remove its inhibit first"
    );
}

// Derivation: a terrain inhibit made at 5 s is removed at 6 s by principal 53: the record names the
// terrain kind and the id, the scope stops showing it at the next frame, and removing it a second
// time is refused, audited, with "no such control in force; check the id". The volume can then be
// inhibited again.
// REQ: OA-CA-062
#[test]
fn a_terrain_inhibit_is_removed_by_id_at_any_time() {
    let mut f = fixture();
    warm(&mut f.runtime);
    adapt_volumes(&mut f);
    let receipt = control(&mut f, &command(51, 5, terrain_request(7)));
    step(&mut f.runtime, 6);
    assert_eq!(msaw_rows(&f.runtime), MSAW_INHIBITED);
    let remove = AlertControlRequest::Remove {
        kind: AlertControlKind::Terrain,
        id: receipt.id,
    };
    let removed = control(&mut f, &command(53, 6, remove.clone()));
    assert!(removed.removed && removed.id == receipt.id);
    let text = details(records(&f).last().unwrap());
    assert!(
        text.contains("op\tremove\n") && text.contains("kind\tterrain\n"),
        "{text}"
    );
    assert_eq!(
        target(records(&f).last().unwrap()),
        format!("CA-REMOVE terrain id={}", receipt.id)
    );
    step(&mut f.runtime, 7);
    assert_eq!(msaw_rows(&f.runtime), MSAW_PLAIN);
    let again = refusal(&mut f, &command(53, 7, remove));
    assert_eq!(again.reason, "no such control in force; check the id");
    assert!(again.audited);
    control(&mut f, &command(51, 8, terrain_request(7)));
}

// Derivation: the whole terrain warning function is the facility manager's: principal 53 holds the
// configure role in the registry, 51 operate. 51 claiming configure is refused as a claim; 51
// claiming its own role is refused for the role and the refusal is on the chain with the principal's
// role named and nothing is in force; 53 is accepted, the net shows one inhibit, a second is
// refused, and the removal by an operator ends it (restoring alerts is no one's privilege).
// REQ: OA-CA-062
#[test]
fn only_the_facility_manager_inhibits_the_whole_terrain_warning_function() {
    use oa_audit_core::Role;
    let mut f = fixture();
    warm(&mut f.runtime);
    let with_role = |principal, role, second| AlertControlCommand {
        role: Some(role),
        ..command(principal, second, AlertControlRequest::TerrainAll)
    };
    let claimed = refusal(&mut f, &with_role(51, Role::Configure, 6));
    assert_eq!(
        claimed.reason,
        "the principal's role is Operate, not the Configure claimed; REPORT TO TECHNICIAN"
    );
    let operator = refusal(&mut f, &with_role(51, Role::Operate, 6));
    assert_eq!(
        operator.reason,
        "only the facility manager (configure role) may inhibit all terrain warning; role is Operate"
    );
    assert!(operator.audited);
    let log = records(&f);
    assert_eq!(log.len(), 2, "both refusals are on the chain");
    assert_eq!(target(&log[1]), "TERRAIN-ALL");
    assert_eq!(log[1].event.principal, 51);
    assert_eq!(log[1].event.role, Role::Operate);
    let text = details(&log[1]);
    assert!(
        text.contains("result\trefused\n") && text.contains("claimed_role\tOperate\n"),
        "{text}"
    );
    step(&mut f.runtime, 7);
    assert_eq!(msaw_rows(&f.runtime), MSAW_PLAIN, "nothing is inhibited");

    let made = control(&mut f, &with_role(53, Role::Configure, 7));
    assert_eq!(made.kind, AlertControlKind::TerrainAll);
    assert_eq!(made.end_ns, i64::MAX);
    step(&mut f.runtime, 8);
    assert_eq!(
        msaw_rows(&f.runtime).last().map(String::as_str),
        Some("MSAW UNAVAILABLE: NEVER REPORTED - REPORT TO TECHNICIAN, AGE --, INH 1")
    );
    let second = refusal(&mut f, &command(53, 8, AlertControlRequest::TerrainAll));
    assert_eq!(
        second.reason,
        "the terrain warning function is already inhibited; remove its inhibit first"
    );
    let removed = control(
        &mut f,
        &command(
            51,
            9,
            AlertControlRequest::Remove {
                kind: AlertControlKind::TerrainAll,
                id: made.id,
            },
        ),
    );
    assert!(removed.removed);
    step(&mut f.runtime, 10);
    assert_eq!(msaw_rows(&f.runtime), MSAW_PLAIN);
}

// Derivation: aircraft 0 and 2 are inhibited at 5 s for the cases VFR and BELOW_MIN_KNOWN, the
// scope counting two. Aircraft 0 is then not reported again while the others are, until the
// tracker drops it (a report older than 60 s, at 63 s): exactly the inhibit of aircraft 0 ends, once,
// with one record on the chain dated at its end, under principal 51 with the reason TRACK DROPPED,
// and aircraft 2's stays: the net counts one. A second inhibit of the same aircraft is refused
// while it holds one, and an address of zero is refused.
// REQ: OA-CA-062
#[test]
fn an_aircraft_inhibit_ends_with_its_dropped_track_and_nothing_else_does() {
    let mut f = chained();
    for second in 1..=70 {
        let events = TRACKS
            .iter()
            .filter(|k| **k != 0 || second <= 2)
            .map(|k| {
                report(
                    &f.runtime,
                    second * S,
                    *k,
                    u64::try_from(second).unwrap() * 100 + u64::from(*k),
                )
            })
            .collect();
        let frame = regional_step(
            &mut f.runtime,
            &ReceiptBatch {
                route_text: Default::default(),
                receipt_ns: second * S,
                source_clock_regressions: 0,
                events,
            },
        )
        .expect("frame");
        // Every position is shown the same list: each inhibit with its aircraft, case, principal
        // and reason, and none that has ended.
        let published: Vec<_> = frame
            .surveillance
            .terrain_inhibits
            .iter()
            .map(|i| (i.target, i.principal, i.reason.as_str()))
            .collect();
        let held = |k: u32, case| PublishedTarget::Aircraft {
            addr: 0x00ac_0000 + k,
            case,
        };
        if (6..=62).contains(&second) {
            assert_eq!(
                published,
                [
                    (held(0, TrackCase::Vfr), 51, "SECTOR COORDINATION"),
                    (held(2, TrackCase::BelowMinKnown), 51, "SECTOR COORDINATION"),
                ],
                "at {second} s"
            );
        } else if second == 70 {
            assert_eq!(
                published,
                [(held(2, TrackCase::BelowMinKnown), 51, "SECTOR COORDINATION")]
            );
        }
        if second == 5 {
            enter(&mut f, 51, 5, aircraft_request(0, TrackCase::Vfr));
            enter(&mut f, 51, 5, aircraft_request(2, TrackCase::BelowMinKnown));
            let again = enter_refused(&mut f, 51, 5, aircraft_request(0, TrackCase::Vfr));
            assert_eq!(
                again,
                "that aircraft is already inhibited; remove its inhibit first"
            );
            let zero = AlertControlRequest::TerrainAircraft {
                addr: 0,
                case: TrackCase::Vfr,
            };
            assert_eq!(
                enter_refused(&mut f, 51, 5, zero),
                "the aircraft address is zero; check the address"
            );
        }
        let counted = msaw_rows(&f.runtime).last().cloned().unwrap_or_default();
        if second == 6 {
            assert!(counted.ends_with("INH 2"), "{counted}");
        }
        if second == 62 {
            assert!(counted.ends_with("INH 2"), "still held at 62 s: {counted}");
        }
    }
    let counted = msaw_rows(&f.runtime).last().cloned().unwrap_or_default();
    assert!(counted.ends_with("INH 1"), "{counted}");
    let ends = end_records(&f);
    assert_eq!(ends.len(), 1, "one end, once");
    assert_eq!(ends[0].event.principal, 51);
    assert_eq!(target(&ends[0]), "TERRAIN-AIRCRAFT AC0000");
    let text = details(&ends[0]);
    assert!(
        text.contains("op\tend\n")
            && text.contains("kind\tterrain-aircraft\n")
            && text.contains("case\tVFR\n")
            && text.contains("operator_reason\tTRACK DROPPED\n"),
        "{text}"
    );
    let end_ns = ends[0].event.time_ns;
    assert!(end_ns > u64::try_from(62 * S).unwrap() && end_ns <= u64::try_from(70 * S).unwrap());
}

/// A flight row of the session's input: `body` for the flight `flight`, aircraft `k`, at `second`.
fn flight_row(second: i64, sequence: u64, flight: u128, k: u32, body: &str) -> NormalizedEvent {
    let t = second * S;
    let address = 0x00ac_0000 + k;
    oa_regional_input::test_texts::parse(&format!(
        "v1\t{t}\t{t}\t{sequence}\tFLIGHT\t{flight:032X}\t{address:06X}\tZAU1\t{body}"
    ))
    .expect("valid flight row")
}

// Derivation: aircraft 0 and aircraft 2 each have an active plan from 2 s and both are inhibited at
// 5 s (the first for a cancelled IFR flight, the second for a flight below the minimum). The track
// sweep sees both active at 6 s. The first flight is cancelled at 10 s: its inhibit ends then, at
// that frame's sweep and not before, with one end record `STATUS ENDED` under the principal that made it,
// and the other inhibit stays in force and published to the end of the run at 40 s, with its
// track still held, so nothing but the cancelled flight's status ended it.
// REQ: OA-CA-062
#[test]
fn an_aircraft_inhibit_ends_when_its_flights_active_status_ends_and_only_that_one() {
    let mut f = chained();
    for second in 1..=40 {
        let mut events: Vec<NormalizedEvent> = TRACKS
            .iter()
            .map(|k| {
                report(
                    &f.runtime,
                    second * S,
                    *k,
                    u64::try_from(second).unwrap() * 100 + u64::from(*k),
                )
            })
            .collect();
        let base = u64::try_from(second).unwrap() * 100 + 50;
        if second == 2 {
            for (n, (flight, k)) in [(1u128, 0u32), (3, 2)].into_iter().enumerate() {
                let plan = format!("FLIGHT\tPLAN\tPLAN0000000{flight}\t2");
                let n = u64::try_from(n).unwrap() * 2;
                events.push(flight_row(second, base + n, flight, k, &plan));
                events.push(flight_row(
                    second,
                    base + n + 1,
                    flight,
                    k,
                    "FLIGHT\tADDRESS",
                ));
            }
        }
        if second == 10 {
            events.push(flight_row(second, base, 1, 0, "FLIGHT\tCANCEL"));
        }
        let frame = regional_step(
            &mut f.runtime,
            &ReceiptBatch {
                route_text: oa_regional_input::test_texts::all(),
                receipt_ns: second * S,
                source_clock_regressions: 0,
                events,
            },
        )
        .expect("frame");
        let held: Vec<u32> = frame
            .surveillance
            .terrain_inhibits
            .iter()
            .filter_map(|i| match i.target {
                PublishedTarget::Aircraft { addr, .. } => Some(addr - 0x00ac_0000),
                _ => None,
            })
            .collect();
        if second == 5 {
            enter(&mut f, 51, 5, aircraft_request(0, TrackCase::IfrCancelled));
            enter(&mut f, 51, 5, aircraft_request(2, TrackCase::BelowMinKnown));
        }
        match second {
            1..=5 => {}
            6..=9 => {
                assert_eq!(held, [0, 2], "both held at {second} s");
                assert!(
                    end_records(&f).is_empty(),
                    "no end before the cancel at 10 s, {second} s"
                );
            }
            10..=40 => assert_eq!(held, [2], "only the second held at {second} s"),
            _ => {}
        }
    }
    let ends = end_records(&f);
    assert_eq!(ends.len(), 1, "one end, once");
    assert_eq!(ends[0].event.principal, 51);
    assert_eq!(target(&ends[0]), "TERRAIN-AIRCRAFT AC0000");
    let text = details(&ends[0]);
    assert!(
        text.contains("case\tIFR_CANCELLED\n") && text.contains("operator_reason\tSTATUS ENDED\n"),
        "{text}"
    );
    let end_ns = ends[0].event.time_ns;
    assert!(end_ns >= u64::try_from(10 * S).unwrap() && end_ns <= u64::try_from(11 * S).unwrap());
}

// Derivation: principal 51 is `operate`, 53 `configure`, 52 `monitor` in the registry. A command
// that claims the role the registry holds is accepted and its record says what was claimed; a
// command that claims the other one is refused and audited as refused with both roles named, and
// creates nothing; a monitor claiming monitor is refused as a principal without the acknowledge
// role, unaudited; no claim is accepted as before.
// REQ: OA-CA-062
#[test]
fn a_claimed_role_must_be_the_role_the_registry_holds() {
    use oa_audit_core::Role;
    let mut f = fixture();
    warm(&mut f.runtime);
    let with_role = |principal, second, role, request| AlertControlCommand {
        role,
        ..command(principal, second, request)
    };
    let wrong = refusal(
        &mut f,
        &with_role(51, 5, Some(Role::Configure), group_request(10)),
    );
    assert_eq!(
        wrong.reason,
        "the principal's role is Operate, not the Configure claimed; REPORT TO TECHNICIAN"
    );
    assert!(wrong.audited);
    let wrong = refusal(
        &mut f,
        &with_role(53, 5, Some(Role::Operate), group_request(10)),
    );
    assert_eq!(
        wrong.reason,
        "the principal's role is Configure, not the Operate claimed; REPORT TO TECHNICIAN"
    );
    assert_eq!(records(&f).len(), 2);
    assert_eq!(strip_texts(&f.runtime).len(), 0, "nothing was created");
    let step_frame = step(&mut f.runtime, 6);
    assert!(has_pair(&step_frame, 1), "no group hides pair 1");

    let ok = |f: &mut Fixture, principal, role, request| {
        control(f, &with_role(principal, 6, role, request));
    };
    ok(&mut f, 51, Some(Role::Operate), group_request(10));
    let record = *records(&f).last().unwrap();
    assert!(details(&record).contains("claimed_role\tOperate\n"));
    assert_eq!(record.event.role, Role::Operate);
    ok(&mut f, 53, Some(Role::Configure), pair_request(0, 10));
    let record = *records(&f).last().unwrap();
    assert!(details(&record).contains("claimed_role\tConfigure\n"));
    assert_eq!(record.event.role, Role::Configure);
    ok(&mut f, 51, None, area_request(10));
    assert!(!details(records(&f).last().unwrap()).contains("claimed_role"));

    let before = records(&f).len();
    let monitor = refusal(
        &mut f,
        &with_role(52, 6, Some(Role::Monitor), group_request(10)),
    );
    assert!(monitor.reason.contains("RoleDenied"), "{}", monitor.reason);
    assert!(!monitor.audited);
    assert_eq!(records(&f).len(), before);
}

// Derivation: at 5 s four controls are made, a pair suppression, a group suppression, a terrain
// inhibit and a conflict-alert area inhibit, so each kind of removal has a control of another kind
// to hit. A removal that names a number held by the other kind of its table (pair for group,
// group for pair, terrain for area, area for terrain) is refused with the actual kind, audited as
// refused under the kind it named, and ends nothing: the strip counts and the terrain line are
// as before. The same four numbers with their own kinds are then removed.
// REQ: OA-CA-062
#[test]
fn a_removal_names_the_kind_of_the_control_it_ends() {
    let mut f = fixture();
    warm(&mut f.runtime);
    adapt_volumes(&mut f);
    let pair = control(&mut f, &command(51, 5, pair_request(0, 60))).id;
    let group = control(&mut f, &command(51, 5, group_request(60))).id;
    let terrain = control(&mut f, &command(51, 5, terrain_request(7))).id;
    let aircraft = control(&mut f, &command(51, 5, aircraft_request(4, TrackCase::Vfr))).id;
    let function = control(&mut f, &command(53, 5, AlertControlRequest::TerrainAll)).id;
    let area = control(&mut f, &command(51, 5, area_request(60))).id;
    let remove = |kind, id| AlertControlRequest::Remove { kind, id };
    let before = records(&f).len();
    let wrong = [
        (AlertControlKind::Group, pair, "pair", "group"),
        (AlertControlKind::Pair, group, "group", "pair"),
        (AlertControlKind::Area, terrain, "terrain", "area"),
        (AlertControlKind::Terrain, area, "area", "terrain"),
        (
            AlertControlKind::Terrain,
            aircraft,
            "terrain-aircraft",
            "terrain",
        ),
        (
            AlertControlKind::Terrain,
            function,
            "terrain-all",
            "terrain",
        ),
        (
            AlertControlKind::TerrainAircraft,
            terrain,
            "terrain",
            "terrain-aircraft",
        ),
        (
            AlertControlKind::TerrainAll,
            aircraft,
            "terrain-aircraft",
            "terrain-all",
        ),
        (
            AlertControlKind::TerrainAircraft,
            pair,
            "pair",
            "terrain-aircraft",
        ),
        (AlertControlKind::Area, function, "terrain-all", "area"),
    ];
    for (n, (named, id, actual, word)) in wrong.into_iter().enumerate() {
        let refused = refusal(&mut f, &command(53, 6, remove(named, id)));
        assert_eq!(
            refused.reason,
            format!("control {id} is a {actual} control, not a {word} control; give the control's own kind")
        );
        assert!(refused.audited);
        let log = records(&f);
        assert_eq!(log.len(), before + n + 1);
        let text = details(log.last().unwrap());
        assert!(
            text.contains(&format!("kind\t{word}\n")) && text.contains("result\trefused\n"),
            "{text}"
        );
    }
    let frame = step(&mut f.runtime, 7);
    assert!(!has_pair(&frame, 0), "the area still hides pair 0");
    assert_eq!(
        strip_texts(&f.runtime),
        ["CA SUPPRESSIONS 2 INHIBITS 1 ENDED 0"]
    );
    assert_eq!(
        msaw_rows(&f.runtime).last().map(String::as_str),
        Some("MSAW UNAVAILABLE: NEVER REPORTED - REPORT TO TECHNICIAN, AGE --, INH 3"),
        "the three terrain inhibits stand"
    );
    for (kind, id) in [
        (AlertControlKind::Pair, pair),
        (AlertControlKind::Group, group),
        (AlertControlKind::Terrain, terrain),
        (AlertControlKind::TerrainAircraft, aircraft),
        (AlertControlKind::TerrainAll, function),
        (AlertControlKind::Area, area),
    ] {
        let removed = control(&mut f, &command(53, 7, remove(kind, id)));
        assert!(removed.removed && removed.id == id && removed.kind == kind);
    }
}

/// The aural events of the frame the runtime last published.
fn aural_of(runtime: &RegionalRuntime) -> Vec<oa_display_interface::AuralEvent> {
    runtime.presentation_frame().expect("a frame").aural.clone()
}

/// The event of the pair `k` among `events`.
fn pair_event(
    events: &[oa_display_interface::AuralEvent],
    k: u32,
) -> Option<&oa_display_interface::AuralEvent> {
    let (a, b) = pair(k);
    events.iter().find(|e| (e.key_a, e.key_b) == (a, b))
}

// Derivation: the three stationary pairs each open one alert, and each sounds from the frame it
// opens in. A pair suppression at 5 s (the control of the console's `CA_SUPPRESS`, audited first)
// makes the pair's alert listed as suppressed in the frame of 6 s: one stop, acknowledged, in
// that frame and no other; the other two pairs go on. The suppression ends at 8 s, the same
// alert instance is presented again and its sound starts again from that frame, with the alert's
// own start. The pairs keep one position, so no pair is diverging.
// REQ: OA-CA-083, OA-CA-035
#[test]
fn a_pair_suppression_stops_its_sound_once_and_the_sound_returns_with_the_alert() {
    use oa_display_interface as dif;
    let mut f = fixture();
    let before = warm(&mut f.runtime);
    let start = before
        .surveillance
        .ca_open
        .iter()
        .find(|a| (a.addr_a, a.addr_b) == pair(0))
        .unwrap()
        .start_ns;
    let events = aural_of(&f.runtime);
    assert_eq!(events.len(), 3, "each open alert sounds");
    for k in 0..3 {
        let e = pair_event(&events, k).expect("the pair sounds");
        assert_eq!(e.kind, dif::AURAL_CONFLICT_ALERT);
        assert_eq!(e.phase, dif::AURAL_CONTINUING, "since the frames before");
        assert!(e.start_ns <= 5 * S && e.start_ns >= start);
    }
    control(&mut f, &command(51, 5, pair_request(0, 3)));
    // The act is audited as an acknowledgement of an alert, before the sound stops.
    assert_eq!(
        records(&f).last().unwrap().event.action,
        oa_audit_core::Action::AlertAcknowledge
    );
    let sounding_since = pair_event(&events, 0).unwrap().start_ns;
    let frame = step(&mut f.runtime, 6);
    assert!(!has_pair(&frame, 0));
    let events = aural_of(&f.runtime);
    let stop = pair_event(&events, 0).expect("the sound of the suppressed pair stops");
    assert_eq!(
        (stop.phase, stop.stop_reason),
        (dif::AURAL_STOP, dif::AURAL_STOP_ACKNOWLEDGED)
    );
    assert_eq!(
        (stop.alert_start_ns, stop.start_ns),
        (start, sounding_since)
    );
    assert!(f
        .runtime
        .presentation_frame()
        .unwrap()
        .alerts
        .iter()
        .any(|a| (a.key_a, a.key_b) == pair(0) && a.ack == dif::ACK_SUPPRESSED));
    for k in 1..3 {
        assert_eq!(pair_event(&events, k).unwrap().phase, dif::AURAL_CONTINUING);
    }
    // Not stated again while the suppression stands.
    step(&mut f.runtime, 7);
    let events = aural_of(&f.runtime);
    assert!(pair_event(&events, 0).is_none());
    assert_eq!(events.len(), 2);
    // The alert is presented again as the same instance and sounds from this frame.
    step(&mut f.runtime, 8);
    let events = aural_of(&f.runtime);
    let back = pair_event(&events, 0).expect("the sound returns");
    assert_eq!((back.phase, back.start_ns), (dif::AURAL_START, 8 * S));
    assert_eq!(back.alert_start_ns, start);
}

// Derivation: an area inhibit that covers pair 0 is audited as an acknowledgement and the pair's
// alert is listed as suppressed, so its sound stops, acknowledged, in the frame of 6 s (the area
// holds 5 s to 7 s); the other two pairs go on.
// REQ: OA-CA-083, OA-CA-035
#[test]
fn an_area_inhibit_over_a_pair_stops_its_sound_as_the_controllers_act() {
    use oa_display_interface as dif;
    let mut f = fixture();
    warm(&mut f.runtime);
    control(&mut f, &command(53, 5, area_request(2)));
    step(&mut f.runtime, 6);
    let events = aural_of(&f.runtime);
    let stop = pair_event(&events, 0).expect("the sound of the hidden pair stops");
    assert_eq!(
        (stop.phase, stop.stop_reason),
        (dif::AURAL_STOP, dif::AURAL_STOP_ACKNOWLEDGED)
    );
    assert_eq!(events.len(), 3);
}

// Derivation: the terrain inhibit of an aircraft counts as acknowledging its terrain warning, so
// the frame lists an alert of that aircraft as acknowledged. The aircraft is inhibited from the
// receipt of the control until the control is removed and for no other aircraft.
// REQ: OA-MSAW-208
#[test]
fn an_aircraft_terrain_inhibit_is_what_acknowledges_its_terrain_warning() {
    let mut f = fixture();
    warm(&mut f.runtime);
    let (held, other) = (0x00ac_0000, 0x00ac_0002);
    assert!(!surveillance::surveillance_aircraft_inhibited(
        &f.runtime.surveillance,
        held
    ));
    let receipt = control(&mut f, &command(51, 5, aircraft_request(0, TrackCase::Vfr)));
    assert!(surveillance::surveillance_aircraft_inhibited(
        &f.runtime.surveillance,
        held
    ));
    assert!(!surveillance::surveillance_aircraft_inhibited(
        &f.runtime.surveillance,
        other
    ));
    let removed = control(
        &mut f,
        &command(
            51,
            5,
            AlertControlRequest::Remove {
                kind: AlertControlKind::TerrainAircraft,
                id: receipt.id,
            },
        ),
    );
    assert!(removed.removed);
    assert!(!surveillance::surveillance_aircraft_inhibited(
        &f.runtime.surveillance,
        held
    ));
}

/// The controlled aircraft of the intruder tests, which holds a flight owned by `SECTOR1`.
pub(super) const CONTROLLED: u32 = 0x00ac_0010;
/// The aircraft with no flight, 10 km east of it: outside the conflict alert's 5 NM, which is what
/// two aircraft that are not eligible for the preset's 3 NM are held to (OA-CA-070), inside the
/// intruder config's 12 km.
pub(super) const INTRUDER: u32 = 0x00ac_0011;

/// A runtime with the intruder alert on and the two aircraft reported from 1 s to `until`; the
/// flight of the controlled one is entered with the first report.
pub(super) fn intruder_fixture(until: i64) -> Fixture {
    let mut f = fixture();
    let config = crate::mci_session::parse_config(
        b"look_ahead_s 60\nbase_ft 0\nhorizontal_m 12000\nvertical_ft 1000\n",
    )
    .unwrap();
    crate::runtime::regional_enable_mci(&mut f.runtime, &config).unwrap();
    for second in 1..=until {
        intruder_step(&mut f.runtime, second);
    }
    f
}

pub(super) fn intruder_step(runtime: &mut RegionalRuntime, second: i64) -> RegionalFrame {
    let t = second * S;
    let mut events = Vec::new();
    for (k, (address, lon)) in [(CONTROLLED, -870_000_000), (INTRUDER, -868_810_000)]
        .into_iter()
        .enumerate()
    {
        let mut e = report(
            runtime,
            t,
            0,
            u64::try_from(second).unwrap() * 100 + k as u64,
        );
        e.identity.aircraft_address = address;
        if let EventKind::Position { longitude_e7, .. } = &mut e.kind {
            *longitude_e7 = lon;
        }
        events.push(e);
    }
    if second == 1 {
        for (n, body) in [
            "FLIGHT\tPLAN\tPLAN00000001\t2",
            "FLIGHT\tADDRESS",
            "FLIGHT\tIDENTITY_PARTIAL\tABC101\t-\t-",
            "FLIGHT\tASSIGNED\t12000",
            "FLIGHT\tOWNER\tSECTOR1",
        ]
        .iter()
        .enumerate()
        {
            events.push(
                crate::parse_event_line(&format!(
                    "v1\t{t}\t{t}\t{}\tFLIGHT\t{:032X}\t{CONTROLLED:06X}\tZAU1\t{body}",
                    900 + n,
                    1
                ))
                .unwrap(),
            );
        }
    }
    regional_step(
        runtime,
        &ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: t,
            source_clock_regressions: 0,
            events,
        },
    )
    .expect("frame")
}

/// The sound of the intruder alert among `events`.
fn intruder_event(
    events: &[oa_display_interface::AuralEvent],
) -> Option<&oa_display_interface::AuralEvent> {
    events
        .iter()
        .find(|e| e.kind == oa_display_interface::AURAL_MODE_C_INTRUDER)
}

// Derivation: the controlled aircraft holds a flight; the other has none and stands 7 km from it,
// inside the intruder config (8 km, 1,000 ft) and outside the conflict alert (3 NM), so one
// intruder alert opens and no conflict alert does, and it sounds. Suppressing the pair at 5 s for
// 3 s is audited as an acknowledgement (principal 51, the operate role) and the alert is listed
// suppressed in the frame of 6 s: its sound stops once, reason acknowledged, with the alert's own
// start. It is not stated at 7 s. At 8 s the suppression has ended, the same instance is shown
// again and sounds again from that frame. Naming a pair that is no intruder alert refuses.
// REQ: OA-CA-085, OA-CA-083, OA-CA-035
#[test]
fn an_intruder_suppression_acknowledges_the_alert_and_stops_its_sound() {
    use oa_display_interface as dif;
    let mut f = intruder_fixture(5);
    let sounding = aural_of(&f.runtime);
    let first = intruder_event(&sounding).expect("the intruder alert sounds");
    assert_eq!(first.phase, dif::AURAL_CONTINUING);
    assert!(f
        .runtime
        .presentation_frame()
        .unwrap()
        .alerts
        .iter()
        .all(|a| a.net != dif::NET_CONFLICT_ALERT));
    assert!(crate::runtime::regional_pair_is_mci(
        &f.runtime, CONTROLLED, INTRUDER
    ));
    // A pair with no alert is refused, audited, and nothing is suppressed.
    let nothing = AlertControlRequest::PairSuppress {
        addr_a: CONTROLLED,
        addr_b: 0x00ac_0099,
        duration_ns: 3 * S,
    };
    assert!(
        regional_alert_control(&mut f.runtime, &mut f.audit, &command(51, 5, nothing)).is_err()
    );
    let receipt = control(
        &mut f,
        &command(
            51,
            5,
            AlertControlRequest::PairSuppress {
                addr_a: INTRUDER,
                addr_b: CONTROLLED,
                duration_ns: 3 * S,
            },
        ),
    );
    assert!(!receipt.removed);
    let last = records(&f).last().unwrap().event.action;
    assert_eq!(last, oa_audit_core::Action::AlertAcknowledge);
    intruder_step(&mut f.runtime, 6);
    let events = aural_of(&f.runtime);
    let stop = intruder_event(&events).expect("the sound stops");
    assert_eq!(
        (stop.phase, stop.stop_reason),
        (dif::AURAL_STOP, dif::AURAL_STOP_ACKNOWLEDGED)
    );
    assert_eq!(stop.alert_start_ns, first.alert_start_ns);
    assert!(f
        .runtime
        .presentation_frame()
        .unwrap()
        .alerts
        .iter()
        .any(|a| a.net == dif::NET_MODE_C_INTRUDER && a.ack == dif::ACK_SUPPRESSED));
    intruder_step(&mut f.runtime, 7);
    assert!(intruder_event(&aural_of(&f.runtime)).is_none());
    intruder_step(&mut f.runtime, 8);
    let events = aural_of(&f.runtime);
    let back = intruder_event(&events).expect("the sound returns");
    assert_eq!((back.phase, back.start_ns), (dif::AURAL_START, 8 * S));
    assert_eq!(back.alert_start_ns, first.alert_start_ns);
}

// Derivation: the suppression follows the alert. When the intruder's track is lost (no more reports
// for it) the alert closes and the control ends at the next frame with the track lost, so a
// later alert between the same aircraft is a new instance the control does not cover.
// REQ: OA-CA-085
#[test]
fn an_intruder_suppression_ends_when_the_pair_parts() {
    let mut f = intruder_fixture(5);
    control(
        &mut f,
        &command(
            51,
            5,
            AlertControlRequest::PairSuppress {
                addr_a: CONTROLLED,
                addr_b: INTRUDER,
                duration_ns: 60 * S,
            },
        ),
    );
    assert!(crate::surveillance::surveillance_mci_suppressed(
        &f.runtime.surveillance,
        CONTROLLED,
        INTRUDER,
        5 * S
    ));
    // The intruder is no longer reported from 6 s on; the tracker drops it and the alert closes.
    let mut parted = None;
    for second in 6..=90 {
        let t = second * S;
        let mut stays = report(&f.runtime, t, 0, u64::try_from(second).unwrap() * 100 + 1);
        stays.identity.aircraft_address = CONTROLLED;
        if let EventKind::Position { longitude_e7, .. } = &mut stays.kind {
            *longitude_e7 = -870_000_000;
        }
        regional_step(
            &mut f.runtime,
            &ReceiptBatch {
                route_text: Default::default(),
                receipt_ns: t,
                source_clock_regressions: 0,
                events: vec![stays],
            },
        )
        .expect("frame");
        if parted.is_none()
            && !crate::runtime::regional_pair_is_mci(&f.runtime, CONTROLLED, INTRUDER)
        {
            parted = Some(second);
        } else if parted.is_some() {
            // One frame after the alert is gone, the control ends with it.
            break;
        }
    }
    let parted = parted.expect("the alert closes once the intruder is dropped");
    assert!(!crate::runtime::regional_pair_is_mci(
        &f.runtime, CONTROLLED, INTRUDER
    ));
    assert!(!crate::surveillance::surveillance_mci_suppressed(
        &f.runtime.surveillance,
        CONTROLLED,
        INTRUDER,
        (parted + 1) * S
    ));
    assert!(
        !strip_texts(&f.runtime)
            .iter()
            .any(|text| text.contains("CA SUPPRESSIONS 1")),
        "the control no longer counts as in force"
    );
}

// Derivation: the position that holds the flight of either aircraft may suppress its intruder
// alert (JO 7110.65BB 5-14-6c.4 and 5-13-1c.3: not applied for another position without
// coordination). SECTOR1 owns the controlled aircraft; unit 1 holds it, unit 2 does not, and an
// address no flight claims, or no unit at all, is not held.
// REQ: OA-CA-085
#[test]
fn the_position_that_owns_either_flight_may_suppress_and_no_other() {
    use crate::operator::position_holds_a_flight as holds;
    let frame = intruder_step(&mut intruder_fixture(5).runtime, 6);
    let held = |unit, a, b| holds(&frame, Default::default(), unit, [a, b]);
    assert!(held(1, CONTROLLED, INTRUDER));
    assert!(held(1, INTRUDER, CONTROLLED));
    assert!(!held(2, CONTROLLED, INTRUDER));
    assert!(!held(0, CONTROLLED, INTRUDER));
    assert!(!held(3, CONTROLLED, INTRUDER));
    assert!(!held(1, INTRUDER, 0x00ac_0099));
}

/// One second's reports of the six aircraft, `squawks` giving the code of each aircraft that
/// squawks one (by index), and `statuses` the ADS-B emergency status events sent with them.
pub(in crate::runtime) fn step_emergency(
    runtime: &mut RegionalRuntime,
    second: i64,
    squawks: &[(u32, u16)],
    statuses: &[(u32, u8)],
) -> RegionalFrame {
    let mut events: Vec<NormalizedEvent> = TRACKS
        .iter()
        .map(|k| {
            let mut e = report(
                runtime,
                second * S,
                *k,
                u64::try_from(second).unwrap() * 100 + u64::from(*k),
            );
            if let EventKind::Position { squawk, .. } = &mut e.kind {
                *squawk = squawks.iter().find(|(a, _)| a == k).map(|(_, c)| *c);
            }
            e
        })
        .collect();
    for (n, (k, status)) in statuses.iter().enumerate() {
        let mut e = report(
            runtime,
            second * S,
            *k,
            u64::try_from(second).unwrap() * 100 + 50 + n as u64,
        );
        e.kind = EventKind::EmergencyStatus { status: *status };
        e.identity.flight_gufi = 0;
        events.push(e);
    }
    regional_step(
        runtime,
        &ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: second * S,
            source_clock_regressions: 0,
            events,
        },
    )
    .expect("frame")
}

/// The emergency alerts of the runtime's last presentation frame: (aircraft, code, sources, ack).
fn emergency_alerts_of(runtime: &RegionalRuntime) -> Vec<(u32, u32, u8, u8)> {
    runtime
        .presentation_frame()
        .expect("a presentation frame")
        .alerts
        .iter()
        .filter(|a| a.net == oa_display_interface::NET_EMERGENCY_CODE)
        .map(|a| (a.key_a, a.key_b, a.state, a.ack))
        .collect()
}

/// The emergency sounds of the last frame: (kind, phase, stop reason), in the frame's order.
pub(in crate::runtime) fn emergency_sounds_of(runtime: &RegionalRuntime) -> Vec<(u8, u8, u8)> {
    runtime
        .presentation_frame()
        .expect("a presentation frame")
        .aural
        .iter()
        .filter(|e| e.kind == oa_display_interface::AURAL_EMERGENCY_CODE)
        .map(|e| (e.kind, e.phase, e.stop_reason))
        .collect()
}

// Derivation: an ADS-B emergency status event reaches the session as its own input event and makes
// the aircraft's alert by itself (sources: the status), joins the code when both state one (the
// higher stands, sources both), lapses when no message renews it, and a status that states none
// (none, lifeguard, minimum fuel) makes no alert. Aircraft 0x00AC0000 is the one with a status.
// REQ: OA-TRK-460, OA-CA-086
#[test]
fn an_adsb_emergency_status_event_makes_the_alert_and_lapses_when_it_is_not_renewed() {
    use oa_display_interface::{EMERGENCY_SOURCE_ADSB as ADSB, EMERGENCY_SOURCE_CODE as CODE};
    let mut f = fixture();
    let a = 0x00ac_0000;
    // Seconds 1 to 5, no status yet: no alert. Then a general emergency status each second.
    for second in 1..=3 {
        step_emergency(&mut f.runtime, second, &[], &[]);
    }
    assert!(emergency_alerts_of(&f.runtime).is_empty());
    for second in 4..=5 {
        step_emergency(&mut f.runtime, second, &[], &[(0, 1)]);
    }
    assert_eq!(emergency_alerts_of(&f.runtime), [(a, 0o7700, ADSB, 0)]);
    assert_eq!(
        emergency_sounds_of(&f.runtime),
        [(4, oa_display_interface::AURAL_CONTINUING, 0)]
    );
    // A code of the lower radio failure joins it: the status still stands and both state one.
    step_emergency(&mut f.runtime, 6, &[(0, 0o7600)], &[(0, 1)]);
    assert_eq!(
        emergency_alerts_of(&f.runtime),
        [(a, 0o7700, CODE | ADSB, 0)]
    );
    // A hijack status over the 7600 code: the status stands, both state one.
    step_emergency(&mut f.runtime, 7, &[(0, 0o7600)], &[(0, 5)]);
    assert_eq!(
        emergency_alerts_of(&f.runtime),
        [(a, 0o7500, CODE | ADSB, 0)]
    );
    // A status that states none ends the status; the code alone states the radio failure.
    step_emergency(&mut f.runtime, 8, &[(0, 0o7600)], &[(0, 2)]);
    assert_eq!(emergency_alerts_of(&f.runtime), [(a, 0o7600, CODE, 0)]);
    // An ordinary code replaces the held 7600 (a report with no code would not), so the status alone
    // states the emergency, and it lapses after the hold: sent at 9 s it stands at 38 s and not at
    // 40 s.
    step_emergency(&mut f.runtime, 9, &[(0, 0o1200)], &[(0, 4)]);
    assert_eq!(emergency_alerts_of(&f.runtime), [(a, 0o7600, ADSB, 0)]);
    step_emergency(&mut f.runtime, 38, &[], &[]);
    assert_eq!(emergency_alerts_of(&f.runtime), [(a, 0o7600, ADSB, 0)]);
    step_emergency(&mut f.runtime, 40, &[], &[]);
    assert!(emergency_alerts_of(&f.runtime).is_empty());
    assert_eq!(
        emergency_sounds_of(&f.runtime)
            .iter()
            .map(|s| (s.1, s.2))
            .collect::<Vec<_>>(),
        [(
            oa_display_interface::AURAL_STOP,
            oa_display_interface::AURAL_STOP_ALERT_CLOSED
        )]
    );
}

// Derivation: a controller's acknowledgment of an emergency alert is audited before it takes effect
// (an audit record of the aircraft and code), refused with its reason when no such alert is listed
// or the aircraft is already acknowledged, and silences only the sound: the next frame lists the
// same alert (the same start) as acknowledged with its words, and its sound stops once, reason
// acknowledged. The aircraft under a new code is a new alert that sounds again, and the old
// acknowledgment ends with its alert, its end on the audit chain.
// REQ: OA-CA-086
#[test]
fn an_acknowledgment_of_an_emergency_alert_silences_its_sound_only_and_ends_with_the_alert() {
    use oa_display_interface::{
        AURAL_CONTINUING, AURAL_START, AURAL_STOP, AURAL_STOP_ACKNOWLEDGED,
        EMERGENCY_SOURCE_CODE as CODE,
    };
    let mut f = chained();
    let a = 0x00ac_0000;
    for second in 1..=5 {
        step_emergency(&mut f.runtime, second, &[(0, 0o7700)], &[]);
    }
    assert_eq!(emergency_alerts_of(&f.runtime), [(a, 0o7700, CODE, 0)]);
    let start = f.runtime.presentation_frame().unwrap().alerts[0].start_ns;
    let ack = |code: u16| AlertControlRequest::EmergencyAcknowledge { addr: a, code };
    // No alert of that code: refused, and audited as refused.
    let reason = enter_refused(&mut f, 51, 6, ack(0o7600));
    assert!(
        reason.starts_with("no emergency alert for that aircraft and code"),
        "{reason}"
    );
    assert_eq!(chain_records(&f).len(), 1);
    // The acknowledgment: audited first, with the aircraft and the code.
    enter(&mut f, 51, 6, ack(0o7700));
    let log = chain_records(&f);
    assert_eq!(log.len(), 2);
    assert_eq!(target(&log[1]), "EMERGENCY-ACK AC0000 7700");
    let text = details(&log[1]);
    assert!(
        text.contains("op\tcreate\n")
            && text.contains("kind\temergency\n")
            && text.contains("principal\t51\n")
            && text.contains("code\t7700\n")
            && text.contains("result\taccepted\n"),
        "{text}"
    );
    // A second acknowledgment of it is refused.
    let again = enter_refused(&mut f, 51, 6, ack(0o7700));
    assert!(again.contains("already acknowledged"), "{again}");
    // The next frame: the same alert, acknowledged, its words kept; its sound stops, acknowledged.
    step_emergency(&mut f.runtime, 7, &[(0, 0o7700)], &[]);
    let frame = f.runtime.presentation_frame().unwrap();
    let alert = frame
        .alerts
        .iter()
        .find(|x| x.net == oa_display_interface::NET_EMERGENCY_CODE)
        .unwrap();
    assert_eq!(
        (alert.key_b, alert.ack, alert.start_ns, alert.text.as_str()),
        (
            0o7700,
            oa_display_interface::ACK_ACKNOWLEDGED,
            start,
            "AC0000 EMERGENCY 7700"
        )
    );
    assert_eq!(
        emergency_sounds_of(&f.runtime),
        [(4, AURAL_STOP, AURAL_STOP_ACKNOWLEDGED)]
    );
    step_emergency(&mut f.runtime, 8, &[(0, 0o7700)], &[]);
    assert!(emergency_sounds_of(&f.runtime).is_empty());
    assert!(end_records(&f).is_empty(), "the alert still stands");
    // A new code on the aircraft is a new alert: it sounds again, and the old acknowledgment ends
    // with its end on the audit chain, under the principal that made it.
    step_emergency(&mut f.runtime, 9, &[(0, 0o7500)], &[]);
    assert_eq!(emergency_alerts_of(&f.runtime), [(a, 0o7500, CODE, 0)]);
    assert_eq!(emergency_sounds_of(&f.runtime), [(4, AURAL_START, 0)]);
    step_emergency(&mut f.runtime, 10, &[(0, 0o7500)], &[]);
    assert_eq!(emergency_sounds_of(&f.runtime), [(4, AURAL_CONTINUING, 0)]);
    assert!(!surveillance::surveillance_emergency_acknowledged(
        &f.runtime.surveillance,
        a,
        0o7700
    ));
    let ends = end_records(&f);
    assert_eq!(ends.len(), 1);
    assert_eq!(target(&ends[0]), "EMERGENCY-ACK AC0000 7700");
    assert_eq!(ends[0].event.principal, 51);
    assert!(details(&ends[0]).contains("op\tend\n"));
}

// Derivation: an acknowledgment removed by command is in that command's audit record and no more:
// the housekeeping that reads the table's events does not mistake its removal for the end of an
// area inhibit, so the chain holds the acknowledgment, its removal and nothing else, the list of
// ended controls the display reviews stays empty, and the alert is listed unacknowledged (and
// sounds) again.
// REQ: OA-CA-086
#[test]
fn a_removed_emergency_acknowledgment_is_not_reported_as_the_end_of_another_control() {
    let mut f = chained();
    let a = 0x00ac_0000;
    for second in 1..=5 {
        step_emergency(&mut f.runtime, second, &[(0, 0o7700)], &[]);
    }
    let made = regional_ca_control(
        &mut f.runtime,
        &command(
            51,
            6,
            AlertControlRequest::EmergencyAcknowledge {
                addr: a,
                code: 0o7700,
            },
        ),
    )
    .expect("accepted");
    enter(
        &mut f,
        51,
        7,
        AlertControlRequest::Remove {
            kind: AlertControlKind::Emergency,
            id: made.id,
        },
    );
    for second in 8..=10 {
        step_emergency(&mut f.runtime, second, &[(0, 0o7700)], &[]);
    }
    assert_eq!(
        chain_records(&f).len(),
        2,
        "the acknowledgment and its removal"
    );
    assert!(end_records(&f).is_empty());
    assert!(
        f.runtime.surveillance.ended_controls().items().is_empty(),
        "no area inhibit is listed as ended"
    );
    assert_eq!(
        emergency_alerts_of(&f.runtime),
        [(a, 0o7700, oa_display_interface::EMERGENCY_SOURCE_CODE, 0)]
    );
}

/// The control entry of an action that is one.
fn control_of(action: crate::operator::Action) -> crate::ca_console::ControlEntry {
    match action {
        crate::operator::Action::CaControl(entry) => Some(entry),
        _ => None,
    }
    .expect("a control entry")
}

// Derivation: a display's request (kind 56, written as a typed line or built from its arguments) is
// read as the controller's acknowledgment of one aircraft's emergency alert, and run through the
// audited path it stops the sound, acknowledged, as the request of the library does; a code with no alert is
// refused and audited as refused. Aircraft 0x00AC0000 squawks
// 7700 from 1 s.
// REQ: OA-CA-086
#[test]
fn a_display_entry_acknowledges_an_emergency_alert_and_the_sound_stops() {
    use crate::entry_request::{action_for, parse_request, request_for};
    use oa_display_interface::{decode_request, encode_request, request_kind, Arg};
    let mut f = chained();
    for second in 1..=5 {
        step_emergency(&mut f.runtime, second, &[(0, 0o7700)], &[]);
    }
    let line = "EMERGENCY_ACK 51 operate AC0000 7700 SEEN";
    let request = parse_request(line, 7, 1, *b"ALICE\0\0\0").expect("the entry reads");
    assert_eq!(request.kind, request_kind::EMERGENCY_ACK);
    assert_eq!(
        request.args[3..],
        [Arg::U32(0x00ac_0000), Arg::U32(0o7700)],
        "the address and the code are the last two arguments"
    );
    let mut bytes = Vec::new();
    encode_request(&request, &mut bytes).expect("the wire carries it");
    let request = decode_request(&bytes).expect("and reads it back");
    let entry = control_of(action_for(&request).expect("an action"));
    assert_eq!(
        request_for(
            &crate::operator::Action::CaControl(entry),
            7,
            1,
            *b"ALICE\0\0\0"
        )
        .args,
        request.args
    );
    // A code that has no alert is refused, audited as refused.
    let bad = parse_request(
        "EMERGENCY_ACK 51 operate AC0000 1200 SEEN",
        8,
        1,
        *b"ALICE\0\0\0",
    )
    .unwrap();
    let bad = control_of(action_for(&bad).unwrap());
    let refused =
        regional_ca_control(&mut f.runtime, &command(51, 6, bad.request())).expect_err("refused");
    assert!(
        refused.reason.contains("no emergency alert"),
        "{}",
        refused.reason
    );
    regional_ca_control(&mut f.runtime, &command(51, 6, entry.request())).expect("accepted");
    step_emergency(&mut f.runtime, 7, &[(0, 0o7700)], &[]);
    assert_eq!(
        emergency_sounds_of(&f.runtime),
        [(
            4,
            oa_display_interface::AURAL_STOP,
            oa_display_interface::AURAL_STOP_ACKNOWLEDGED
        )]
    );
    assert_eq!(
        chain_records(&f).len(),
        2,
        "the refusal and the acknowledgment"
    );
}

// ---- the entry records off the step thread (OA-REG-116): the alert-control family ----

/// A chained fixture whose runtime defers its entry records, warmed to the second frame.
fn deferred() -> Fixture {
    let mut f = chained();
    warm(&mut f.runtime);
    crate::runtime::regional_defer_entries(&mut f.runtime).expect("defer");
    f
}

/// The ticket of a command that waits for its record.
fn waits(taken: crate::runtime::CaTaken) -> u64 {
    match taken {
        crate::runtime::CaTaken::Waiting(ticket) => ticket,
        crate::runtime::CaTaken::Done(result) => panic!("the command did not wait: {result:?}"),
    }
}

fn admit(f: &mut Fixture, request: AlertControlRequest) -> u64 {
    admit_at(f, 5, request)
}

fn admit_at(f: &mut Fixture, second: i64, request: AlertControlRequest) -> u64 {
    waits(crate::runtime::regional_ca_control_deferred(
        &mut f.runtime,
        &command(51, second, request),
    ))
}

/// The chain's records, none when the file does not exist yet.
fn on_chain(f: &Fixture) -> Vec<oa_audit_core::Record> {
    if f.audit.audit_log.exists() {
        chain_records(f)
    } else {
        Vec::new()
    }
}

fn queued(f: &Fixture) -> (usize, usize) {
    let pending = crate::runtime::regional_pending_entries(&f.runtime).expect("deferred");
    (pending.len(), pending.outbox_len())
}

fn flush(f: &mut Fixture, rows: usize, lost: u64) {
    crate::runtime::regional_flush_chain(&mut f.runtime, rows, lost).expect("flush");
}

fn inhibits_in_force(f: &Fixture) -> usize {
    strip_texts(&f.runtime)
        .iter()
        .map(|text| {
            text.split_whitespace()
                .skip_while(|word| *word != "INHIBITS")
                .nth(1)
                .and_then(|n| n.parse::<usize>().ok())
                .unwrap_or(0)
        })
        .sum()
}

// Derivation: an inhibit that waits for its record is checked and its record queued at its input,
// and nothing is in force and nothing is on the chain until the flush and its own input after it.
// Frames pass meanwhile. What it leaves is what the same command leaves when its record is
// appended in its step: the same record (principal, role, action, time, target, details) and the
// same inhibit in force.
// REQ: OA-REG-116, OA-CA-060, OA-AUDIT-001
#[test]
fn a_deferred_inhibit_waits_for_its_record_and_leaves_what_an_inline_one_leaves() {
    let mut f = deferred();
    let ticket = admit(&mut f, area_request(60));
    assert_eq!(ticket, 1);
    assert_eq!(queued(&f), (1, 1), "one entry, one row");
    assert_eq!(inhibits_in_force(&f), 0, "nothing in force while it waits");
    assert!(on_chain(&f).is_empty(), "nothing on the chain");
    step(&mut f.runtime, 6);
    assert_eq!(inhibits_in_force(&f), 0, "a frame does not apply it");
    flush(&mut f, 1, 0);
    assert_eq!(inhibits_in_force(&f), 0, "recorded is not yet applied");
    let text = crate::runtime::regional_apply_entry_result(&mut f.runtime, ticket).expect("apply");
    assert_eq!(text, "ACCEPTED 1 AUDIT 1");
    step(&mut f.runtime, 7);
    assert_eq!(inhibits_in_force(&f), 1);
    assert_eq!(queued(&f), (0, 0));

    let mut inline = chained();
    warm(&mut inline.runtime);
    let receipt = regional_ca_control(&mut inline.runtime, &command(51, 5, area_request(60)))
        .expect("inline");
    assert_eq!(receipt.audit_sequence, 1);
    let (a, b) = (chain_records(&f), chain_records(&inline));
    assert_eq!((a.len(), b.len()), (1, 1));
    let (a, b) = (&a[0].event, &b[0].event);
    assert_eq!(
        (a.principal, a.role, a.action, a.time_ns),
        (b.principal, b.role, b.action, b.time_ns)
    );
    assert_eq!(
        (
            &a.target[..usize::from(a.target_len)],
            &a.details[..usize::from(a.details_len)]
        ),
        (
            &b.target[..usize::from(b.target_len)],
            &b.details[..usize::from(b.details_len)]
        ),
        "the same record, byte for byte"
    );
}

// Derivation: pass 1 works on a trial copy, so a second command on the table would be checked
// against a table the first has not changed. It is held as entered, unchecked, with no row queued,
// and is checked inside the input that applies the first: the outbox holds one row until then.
// Both then take effect, in order, and the table holds both.
// REQ: OA-REG-116
#[test]
fn a_second_command_on_the_alert_table_is_held_unchecked_until_the_first_is_applied() {
    let mut f = deferred();
    let (first, second) = (
        admit(&mut f, area_request(60)),
        admit(&mut f, area_request(30)),
    );
    assert_eq!((first, second), (1, 2));
    assert_eq!(
        queued(&f),
        (2, 1),
        "two entries, one row: the second is unchecked"
    );
    {
        let pending = crate::runtime::regional_pending_entries(&f.runtime).unwrap();
        assert!(matches!(
            &pending.rows[1].body,
            crate::commands::Body::Held(held) if held.plan.is_none()
        ));
    }
    flush(&mut f, 1, 0);
    let text = crate::runtime::regional_apply_entry_result(&mut f.runtime, first).unwrap();
    assert_eq!(text, "ACCEPTED 1 AUDIT 1");
    assert_eq!(
        queued(&f),
        (1, 1),
        "the second is checked and queued in that input"
    );
    step(&mut f.runtime, 6);
    assert_eq!(inhibits_in_force(&f), 1);
    flush(&mut f, 1, 0);
    let text = crate::runtime::regional_apply_entry_result(&mut f.runtime, second).unwrap();
    assert_eq!(text, "ACCEPTED 2 AUDIT 2");
    step(&mut f.runtime, 7);
    assert_eq!(inhibits_in_force(&f), 2);
    assert_eq!(chain_records(&f).len(), 2);
}

// Derivation: the second command's time limit counts from its own admission, and it can run out
// while still unchecked. It is then refused with nothing applied and only its refusal queued, and
// the first goes on to take effect alone.
// REQ: OA-REG-116
#[test]
fn a_second_command_that_runs_out_of_time_unchecked_is_refused_and_the_first_is_unharmed() {
    let mut f = deferred();
    let (first, second) = (
        admit(&mut f, area_request(60)),
        admit(&mut f, area_request(30)),
    );
    let text = crate::runtime::regional_refuse_entry_result(
        &mut f.runtime,
        second,
        "the entry was not recorded in time; REPORT TO TECHNICIAN",
    )
    .expect("refuse");
    assert!(
        text.starts_with("REFUSED: THE ENTRY WAS NOT RECORDED IN TIME"),
        "{text}"
    );
    assert_eq!(
        queued(&f),
        (1, 2),
        "the first's record and the second's refusal"
    );
    flush(&mut f, 2, 0);
    let text = crate::runtime::regional_apply_entry_result(&mut f.runtime, first).unwrap();
    assert_eq!(text, "ACCEPTED 1 AUDIT 1");
    step(&mut f.runtime, 6);
    assert_eq!(inhibits_in_force(&f), 1, "only the first took effect");
    let records = chain_records(&f);
    assert_eq!(records.len(), 2);
    assert!(details(&records[0]).contains("result\taccepted"));
    assert!(details(&records[1]).contains("result\trefused"));
}

// Derivation: a command whose record is lost at the flush is refused, and the one held behind it
// is checked and queued in the same input, so a replay does the same. The controller is told of
// the first through the display list.
// REQ: OA-REG-116
#[test]
fn a_command_held_behind_one_whose_record_was_lost_is_checked_in_the_input_that_refuses_it() {
    let mut f = deferred();
    let (first, second) = (
        admit(&mut f, area_request(60)),
        admit(&mut f, area_request(30)),
    );
    flush(&mut f, 1, 1);
    step(&mut f.runtime, 6);
    assert_eq!(inhibits_in_force(&f), 0, "the lost one changed nothing");
    assert_eq!(queued(&f), (1, 2), "its refusal and the second's record");
    let told = crate::runtime::regional_take_display(&mut f.runtime);
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].0, first);
    assert!(
        told[0]
            .1
            .starts_with("REFUSED: THE ENTRY COULD NOT BE RECORDED"),
        "{told:?}"
    );
    flush(&mut f, 2, 0);
    let text = crate::runtime::regional_apply_entry_result(&mut f.runtime, second).unwrap();
    assert!(text.starts_with("ACCEPTED 1 AUDIT"), "{text}");
    step(&mut f.runtime, 7);
    assert_eq!(inhibits_in_force(&f), 1);
}

// Derivation: a removal brings a warning back, so it never waits for the disk: it takes effect at
// its own input with its row queued and no ticket, and a full outbox does not stop it. A row that
// is lost at the flush is told to the controller in words that say the warning is back on and the
// removal is not recorded; one that never fitted says so in its receipt.
// REQ: OA-REG-116
#[test]
fn a_removal_takes_effect_at_its_own_input_whatever_the_disk_and_a_lost_record_is_told() {
    let mut f = deferred();
    let ticket = admit(&mut f, area_request(60));
    flush(&mut f, 1, 0);
    crate::runtime::regional_apply_entry_result(&mut f.runtime, ticket).unwrap();
    step(&mut f.runtime, 6);
    assert_eq!(inhibits_in_force(&f), 1);
    let remove = |id, second| {
        command(
            51,
            second,
            AlertControlRequest::Remove {
                kind: AlertControlKind::Area,
                id,
            },
        )
    };
    let taken = crate::runtime::regional_ca_control_deferred(&mut f.runtime, &remove(1, 6));
    let receipt = took(taken);
    assert!(receipt.removed);
    assert_eq!(receipt.audit_sequence, crate::alert_control::AUDIT_QUEUED);
    step(&mut f.runtime, 7);
    assert_eq!(inhibits_in_force(&f), 0, "the warning is back at once");
    assert_eq!(queued(&f), (0, 1), "no entry waits; its row is queued");
    flush(&mut f, 1, 1);
    let told = crate::runtime::regional_take_display(&mut f.runtime);
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(
        told[0].1,
        "CA-REMOVE area id=1 TAKEN EFFECT, NOT RECORDED; REPORT TO TECHNICIAN"
    );
    assert_eq!(on_chain(&f).len(), 1, "the removal is not on the chain");

    // A full outbox does not stop it either: the row is counted lost.
    let ticket = admit_at(&mut f, 7, area_request(60));
    flush(&mut f, 1, 0);
    crate::runtime::regional_apply_entry_result(&mut f.runtime, ticket).unwrap();
    {
        let pending = crate::runtime::regional_pending_entries_mut(&mut f.runtime).unwrap();
        let event = audit_filler();
        for _ in 0..crate::entry_pending::MAX_OUTBOX {
            let row = crate::entry_pending::Queued::from_event(&event, None, None).unwrap();
            pending.queue_engine(row);
        }
    }
    let taken = crate::runtime::regional_ca_control_deferred(&mut f.runtime, &remove(2, 8));
    let receipt = took(taken);
    assert_eq!(
        receipt.audit_sequence,
        crate::alert_control::AUDIT_NOT_RECORDED
    );
    step(&mut f.runtime, 8);
    assert_eq!(inhibits_in_force(&f), 0);
    let pending = crate::runtime::regional_pending_entries(&f.runtime).unwrap();
    assert!(
        pending.tally().is_some(),
        "the loss is counted for the gap marker"
    );
}

/// The receipt of a command that took effect at its own input.
fn took(taken: crate::runtime::CaTaken) -> crate::alert_control::AlertControlReceipt {
    match taken {
        crate::runtime::CaTaken::Done(Ok(receipt)) => receipt,
        crate::runtime::CaTaken::Done(Err(refusal)) => panic!("refused: {refusal:?}"),
        crate::runtime::CaTaken::Waiting(ticket) => panic!("waiting under ticket {ticket}"),
    }
}

fn audit_filler() -> oa_audit_core::Event {
    let (target, target_len) = oa_audit_core::target(b"FILLER").unwrap();
    let (details, details_len) = oa_audit_core::details(b"filler").unwrap();
    oa_audit_core::Event {
        principal: 51,
        role: oa_audit_core::Role::Operate,
        action: oa_audit_core::Action::AlertAcknowledge,
        target,
        target_len,
        time_ns: 5,
        details,
        details_len,
    }
}

// Derivation: the end of a pair suppression brings the alert back, so its record is queued by the
// frame and never appended on the step thread, and the strip does not call it unwritten while it
// is queued. A queued record that is lost at the flush is counted on the strip from the next frame,
// so "ALERT END NOT AUDITED" means what it did.
// REQ: OA-REG-116, OA-CA-060
#[test]
fn an_end_record_is_queued_by_the_frame_and_one_lost_at_the_flush_is_counted_on_the_strip() {
    let mut f = deferred();
    let ticket = admit(&mut f, pair_request(0, 3));
    flush(&mut f, 1, 0);
    crate::runtime::regional_apply_entry_result(&mut f.runtime, ticket).unwrap();
    for second in 6..=9 {
        step(&mut f.runtime, second);
    }
    assert_eq!(queued(&f), (0, 1), "the end record is queued by the frame");
    assert_eq!(f.runtime.surveillance.ended_controls().audit_unwritten(), 0);
    flush(&mut f, 1, 1);
    assert!(
        crate::runtime::regional_take_display(&mut f.runtime).is_empty(),
        "the strip says it"
    );
    step(&mut f.runtime, 10);
    assert_eq!(f.runtime.surveillance.ended_controls().audit_unwritten(), 1);
}

// ---- fixes to the pattern ----

/// The number after `word` in the strip text of the alert controls.
fn strip_count(f: &Fixture, word: &str) -> usize {
    strip_texts(&f.runtime)
        .iter()
        .map(|text| {
            text.split_whitespace()
                .skip_while(|w| *w != word)
                .nth(1)
                .and_then(|n| n.parse::<usize>().ok())
                .unwrap_or(0)
        })
        .sum()
}

const LATER_FIRST: &str = "REFUSED: A LATER ENTRY TOOK EFFECT FIRST; ENTER IT AGAIN";

// Derivation: a controller turns a warning back on with a removal, which takes effect at once. An
// earlier command that was held, planned or not, was checked against a table that still had the
// suppression; had it taken effect after the removal it would turn the warning off again, which the
// controller did not enter after the removal. So a command that takes effect at once refuses every
// earlier held command on its subject (for alert control, the whole table: a group or an area can
// cover the pair), inside its own logged input, and the record of one that had its record queued is
// followed by its refusal. The pair stays free and nothing waits.
// REQ: OA-REG-116, OA-CA-060
#[test]
fn a_removal_refuses_every_earlier_held_command_planned_or_not_and_the_warning_stays_on() {
    let mut f = deferred();
    let first = admit(&mut f, pair_request(0, 60));
    flush(&mut f, 1, 0);
    crate::runtime::regional_apply_entry_result(&mut f.runtime, first).unwrap();
    step(&mut f.runtime, 6);
    assert_eq!(strip_count(&f, "SUPPRESSIONS"), 1);
    // One planned (its record queued) and one held unchecked behind it.
    let planned = admit_at(&mut f, 6, area_request(60));
    let unplanned = admit_at(&mut f, 6, pair_request(0, 30));
    assert_eq!(queued(&f), (2, 1));
    let removal = command(
        51,
        6,
        AlertControlRequest::Remove {
            kind: AlertControlKind::Pair,
            id: 1,
        },
    );
    let receipt = took(crate::runtime::regional_ca_control_deferred(
        &mut f.runtime,
        &removal,
    ));
    assert!(receipt.removed);
    assert_eq!(queued(&f).0, 0, "no entry waits after the removal");
    let told = crate::runtime::regional_take_display(&mut f.runtime);
    let mut tickets: Vec<u64> = told.iter().map(|(t, _)| *t).collect();
    tickets.sort_unstable();
    assert_eq!(tickets, [planned, unplanned], "{told:?}");
    assert!(told.iter().all(|(_, text)| text == LATER_FIRST), "{told:?}");
    // Whatever the disk does now, neither takes effect.
    let rows = queued(&f).1;
    flush(&mut f, rows, 0);
    step(&mut f.runtime, 7);
    assert_eq!(strip_count(&f, "SUPPRESSIONS"), 0, "the warning stays on");
    assert_eq!(strip_count(&f, "INHIBITS"), 0);
    // The planned one's record is on the chain, accepted, and its refusal follows it.
    let texts: Vec<String> = chain_records(&f).iter().map(details).collect();
    let accepted = texts
        .iter()
        .filter(|t| t.contains("result\taccepted"))
        .count();
    let refused = texts
        .iter()
        .filter(|t| t.contains("result\trefused"))
        .count();
    assert_eq!((accepted, refused), (3, 2), "{texts:#?}");
}

// Derivation: an end record that finds the outbox full is kept and tried again at the next frame, so
// it is not a loss: nothing is counted for it, and the tally of the chain's gap marker is left
// alone however many frames pass. Once there is room the record is queued.
// REQ: OA-REG-116
#[test]
fn an_end_record_that_waits_for_room_adds_nothing_to_the_loss_tally() {
    let mut f = deferred();
    let ticket = admit(&mut f, pair_request(0, 3));
    flush(&mut f, 1, 0);
    crate::runtime::regional_apply_entry_result(&mut f.runtime, ticket).unwrap();
    {
        let pending = crate::runtime::regional_pending_entries_mut(&mut f.runtime).unwrap();
        let event = audit_filler();
        for _ in 0..crate::entry_pending::MAX_OUTBOX {
            let row = crate::entry_pending::Queued::from_event(&event, None, None).unwrap();
            assert!(pending.queue_engine(row).is_some());
        }
    }
    for second in 6..=12 {
        step(&mut f.runtime, second);
    }
    let pending = crate::runtime::regional_pending_entries(&f.runtime).unwrap();
    assert_eq!(pending.tally(), None, "waiting is not losing");
    assert_eq!(f.runtime.surveillance.ended_controls().audit_unwritten(), 1);
    flush(&mut f, crate::entry_pending::MAX_OUTBOX, 0);
    step(&mut f.runtime, 13);
    assert_eq!(queued(&f), (0, 1), "queued once there is room");
    assert_eq!(f.runtime.surveillance.ended_controls().audit_unwritten(), 0);
}

// Derivation: a suppression is entered for the alert between two aircraft; while it waits for its
// record the alert ends and a new one opens, so the record the command builds again names another
// alert instance. The chain has the first record, which says "result accepted", and nothing took
// effect; the rule is that every accepted record that did not take effect is followed by a refusal
// record, so the chain does not leave the controller's entry standing as applied.
// REQ: OA-REG-116, OA-CA-060
#[test]
fn a_command_whose_alert_changed_while_it_waited_is_refused_after_its_record() {
    let mut f = deferred();
    let ticket = admit(&mut f, pair_request(0, 60));
    // The alert ends and a new one opens while the record is written.
    for second in 6..=140 {
        step_moved(&mut f, second, &[1]);
    }
    let frame = (142..=150).fold(step_moved(&mut f, 141, &[]), |_, second| {
        step_moved(&mut f, second, &[])
    });
    assert!(has_pair(&frame, 0), "the alert is open again");
    flush(&mut f, 1, 0);
    let text = crate::runtime::regional_apply_entry_result(&mut f.runtime, ticket).unwrap();
    // The table's own check refuses the old command against the new alert before the record
    // is compared; either way the chain says accepted and a refusal follows.
    assert!(text.starts_with("REFUSED"), "{text}");
    assert_eq!(strip_count(&f, "SUPPRESSIONS"), 0);
    let rows = queued(&f).1;
    flush(&mut f, rows, 0);
    let texts: Vec<String> = chain_records(&f).iter().map(details).collect();
    assert_eq!(texts.len(), 2, "{texts:#?}");
    assert!(texts[0].contains("result\taccepted"));
    assert!(texts[1].contains("result\trefused"), "{}", texts[1]);
}

// Derivation: the second pass builds the record again and takes effect only if it is the record
// that was admitted. Here the admitted record is changed after the first pass (as a table that
// changed under the command would change it, in a way the table's own checks accept): the command is
// refused with the text of the changed table, nothing takes effect, and the refusal is queued
// behind the accepted record, so the chain does not stand as applied.
// REQ: OA-REG-116
#[test]
fn a_record_that_is_not_the_one_admitted_is_followed_by_its_refusal() {
    let mut f = deferred();
    let ticket = admit(&mut f, area_request(60));
    {
        let pending = crate::runtime::regional_pending_entries_mut(&mut f.runtime).unwrap();
        let entry = pending
            .rows
            .iter_mut()
            .find(|e| e.ticket == ticket)
            .unwrap();
        let crate::commands::Body::Held(held) = &mut entry.body else {
            panic!("a held command");
        };
        let mut event = *held.plan.as_ref().unwrap().event();
        event.time_ns += 1;
        held.plan =
            Some(crate::entry_pending::Queued::from_event(&event, Some(ticket), None).unwrap());
    }
    flush(&mut f, 1, 0);
    let text = crate::runtime::regional_apply_entry_result(&mut f.runtime, ticket).unwrap();
    assert_eq!(
        text,
        "REFUSED: THE TABLE CHANGED WHILE THE COMMAND WAS RECORDING; ENTER IT AGAIN"
    );
    step(&mut f.runtime, 6);
    assert_eq!(strip_count(&f, "INHIBITS"), 0);
    let rows = queued(&f).1;
    assert_eq!(rows, 1, "its refusal is queued");
    flush(&mut f, rows, 0);
    let texts: Vec<String> = chain_records(&f).iter().map(details).collect();
    assert_eq!(texts.len(), 2, "{texts:#?}");
    assert!(texts[0].contains("result\taccepted"));
    assert!(texts[1].contains("result\trefused"), "{}", texts[1]);
}

/// Reports like [`step_emergency`] of every aircraft but `silent`.
fn step_without(runtime: &mut RegionalRuntime, second: i64, silent: u32) -> RegionalFrame {
    let events = TRACKS
        .iter()
        .filter(|k| **k != silent)
        .map(|k| {
            report(
                runtime,
                second * S,
                *k,
                u64::try_from(second).unwrap() * 100 + u64::from(*k),
            )
        })
        .collect();
    regional_step(
        runtime,
        &ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: second * S,
            source_clock_regressions: 0,
            events,
        },
    )
    .expect("frame")
}

fn mark_track(address: u32) -> AlertControlRequest {
    AlertControlRequest::EmergencyMark { key: address }
}

/// The end of the emergency `id` with `selected` selected, `named` naming it otherwise.
fn end_mark(id: u32, selected: Option<u32>, named: Option<&str>) -> AlertControlRequest {
    AlertControlRequest::EmergencyEnd {
        id,
        selected,
        named: named.map(|word| {
            let mut name = [0; 8];
            name[..word.len()].copy_from_slice(word.as_bytes());
            name
        }),
    }
}

/// The words of the emergency alerts of the last frame.
fn emergency_words_of(runtime: &RegionalRuntime) -> Vec<String> {
    runtime
        .presentation_frame()
        .expect("a presentation frame")
        .alerts
        .iter()
        .filter(|a| a.net == oa_display_interface::NET_EMERGENCY_CODE)
        .map(|a| a.text.as_str().to_owned())
        .collect()
}

fn marks_of_runtime(runtime: &RegionalRuntime) -> usize {
    surveillance::surveillance_emergency_marks(&runtime.surveillance)
        .rows()
        .len()
}

// Derivation: a mark of an aircraft that squawks nothing is audited before it takes effect; the
// next frame lists a general emergency for it, sources the controller's, acknowledged, in words
// that name the position, with no sound; section 13 holds its record with nothing obtained. A
// transponder that then squawks 7700 is the same emergency: still no sound. A status that states a
// hijack raises it: a new alert, unacknowledged, which sounds.
// REQ: OA-CA-094, OA-CA-095, OA-CA-096
#[test]
fn a_mark_is_a_quiet_general_emergency_and_only_a_higher_one_sounds() {
    use oa_display_interface::{
        AURAL_START, EMERGENCY_SOURCE_ADSB as ADSB, EMERGENCY_SOURCE_CODE as CODE,
        EMERGENCY_SOURCE_CONTROLLER as CTL, NOT_OBTAINED,
    };
    let mut f = chained();
    let a = 0x00ac_0000;
    for second in 1..=5 {
        step_emergency(&mut f.runtime, second, &[], &[]);
    }
    enter(&mut f, 51, 6, mark_track(a));
    let log = chain_records(&f);
    assert_eq!(log.len(), 1);
    assert_eq!(target(&log[0]), "EMERGENCY track AC0000");
    assert!(details(&log[0]).contains("result\taccepted\n"));
    step_emergency(&mut f.runtime, 7, &[], &[]);
    assert_eq!(emergency_alerts_of(&f.runtime), [(a, 0o7700, CTL, 1)]);
    assert_eq!(
        emergency_words_of(&f.runtime),
        ["AC0000 EMERGENCY STATED P51"]
    );
    assert!(emergency_sounds_of(&f.runtime).is_empty());
    let frame = f.runtime.presentation_frame().unwrap();
    let record = frame.emergencies[0];
    assert_eq!((record.id, record.key, record.alert_key), (1, a, a));
    assert_eq!(record.fuel_minutes.value, NOT_OBTAINED);
    assert_eq!(record.persons.value, NOT_OBTAINED);
    assert_eq!((record.nature.text.len(), record.wishes.text.len()), (0, 0));
    step_emergency(&mut f.runtime, 8, &[(0, 0o7700)], &[]);
    assert_eq!(
        emergency_alerts_of(&f.runtime),
        [(a, 0o7700, CODE | CTL, 1)]
    );
    assert!(emergency_sounds_of(&f.runtime).is_empty());
    step_emergency(&mut f.runtime, 9, &[(0, 0o7700)], &[(0, 5)]);
    assert_eq!(
        emergency_alerts_of(&f.runtime),
        [(a, 0o7500, CODE | ADSB | CTL, 0)]
    );
    assert_eq!(emergency_sounds_of(&f.runtime), [(4, AURAL_START, 0)]);
}

// Derivation: an aircraft that squawks 7700 and sounds is then marked: the mark acknowledges what
// it states, so the sound stops, reason acknowledged. Ending the mark while the aircraft still
// squawks leaves the squawked emergency, unacknowledged, which sounds again.
// REQ: OA-CA-096, OA-CA-097
#[test]
fn a_mark_quiets_the_same_emergency_and_its_end_leaves_the_squawked_one() {
    use oa_display_interface::{
        AURAL_START, AURAL_STOP, AURAL_STOP_ACKNOWLEDGED, EMERGENCY_SOURCE_CODE as CODE,
    };
    let mut f = chained();
    let a = 0x00ac_0000;
    for second in 1..=5 {
        step_emergency(&mut f.runtime, second, &[(0, 0o7700)], &[]);
    }
    enter(&mut f, 51, 6, mark_track(a));
    step_emergency(&mut f.runtime, 7, &[(0, 0o7700)], &[]);
    assert_eq!(
        emergency_sounds_of(&f.runtime),
        [(4, AURAL_STOP, AURAL_STOP_ACKNOWLEDGED)]
    );
    step_emergency(&mut f.runtime, 8, &[(0, 0o7700)], &[]);
    enter(&mut f, 51, 9, end_mark(1, Some(a), None));
    let log = chain_records(&f);
    assert_eq!(target(log.last().unwrap()), "EMERGENCY-END 1");
    assert!(details(log.last().unwrap()).contains("SECTOR COORDINATION"));
    step_emergency(&mut f.runtime, 10, &[(0, 0o7700)], &[]);
    assert_eq!(emergency_alerts_of(&f.runtime), [(a, 0o7700, CODE, 0)]);
    assert_eq!(emergency_words_of(&f.runtime), ["AC0000 EMERGENCY 7700"]);
    assert_eq!(emergency_sounds_of(&f.runtime), [(4, AURAL_START, 0)]);
    assert!(f
        .runtime
        .presentation_frame()
        .unwrap()
        .emergencies
        .is_empty());
}

// Derivation: a principal that may only monitor is refused and marks nothing; so is a command
// whose record cannot be written. A key with no track and a mark that is not there are refused
// with their reasons and audited as refused.
// REQ: OA-CA-095
#[test]
fn a_mark_that_is_refused_or_not_audited_does_not_take_effect() {
    let mut f = chained();
    for second in 1..=5 {
        step_emergency(&mut f.runtime, second, &[], &[]);
    }
    enter_refused(&mut f, 52, 6, mark_track(0x00ac_0000));
    assert_eq!(marks_of_runtime(&f.runtime), 0);
    let reason = enter_refused(&mut f, 51, 6, mark_track(0x00ac_0099));
    assert_eq!(reason, crate::emergency_marks::NO_SUCH_TRACK);
    let reason = enter_refused(&mut f, 51, 6, end_mark(4, None, None));
    assert_eq!(reason, crate::emergency_marks::NO_SUCH_EMERGENCY);
    let log = chain_records(&f);
    assert!(details(log.last().unwrap()).contains("result\trefused\n"));
    assert_eq!(marks_of_runtime(&f.runtime), 0);

    let mut f = fixture();
    for second in 1..=5 {
        step_emergency(&mut f.runtime, second, &[], &[]);
    }
    f.audit.audit_log = f.dir.clone();
    regional_alert_control(
        &mut f.runtime,
        &mut f.audit,
        &command(51, 6, mark_track(0x00ac_0000)),
    )
    .expect_err("no record, no mark");
    assert_eq!(marks_of_runtime(&f.runtime), 0);
}

// Derivation: the marked aircraft stops being reported and its track is dropped. The emergency is
// still listed: an alert under the mark's own number, acknowledged, and a record with the last
// position and its time and no track. A controller then ends it and nothing is left.
// REQ: OA-CA-097
#[test]
fn a_mark_whose_track_is_lost_stays_listed_until_a_controller_ends_it() {
    use oa_display_interface::{
        EMERGENCY_HAS_POSITION, EMERGENCY_ON_TRACK, EMERGENCY_UNATTACHED_KEY,
    };
    let mut f = chained();
    let a = 0x00ac_0000;
    for second in 1..=5 {
        step_emergency(&mut f.runtime, second, &[], &[]);
    }
    enter(&mut f, 51, 5, mark_track(a));
    for second in 6..=90 {
        step_without(&mut f.runtime, second, 0);
    }
    let key = EMERGENCY_UNATTACHED_KEY | 1;
    assert_eq!(
        emergency_alerts_of(&f.runtime)
            .iter()
            .map(|a| (a.0, a.1, a.3))
            .collect::<Vec<_>>(),
        [(key, 0o7700, 1)]
    );
    let record = f.runtime.presentation_frame().unwrap().emergencies[0];
    assert_eq!((record.key, record.alert_key), (0, key));
    assert_eq!(
        record.flags & (EMERGENCY_ON_TRACK | EMERGENCY_HAS_POSITION),
        EMERGENCY_HAS_POSITION
    );
    assert!((5 * S..90 * S).contains(&record.position_ns));
    let reason = enter_refused(&mut f, 51, 90, end_mark(1, Some(a), None));
    assert_eq!(reason, crate::emergency_marks::WRONG_AIRCRAFT);
    enter(&mut f, 51, 93, end_mark(1, None, Some("AC0000")));
    step_emergency(&mut f.runtime, 93, &[], &[]);
    assert!(emergency_alerts_of(&f.runtime).is_empty());
    assert_eq!(marks_of_runtime(&f.runtime), 0);
}

#[path = "emergency_session_tests.rs"]
mod emergency_session;
