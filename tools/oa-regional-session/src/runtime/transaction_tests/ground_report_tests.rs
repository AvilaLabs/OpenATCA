//! One ordinary report never refuses a second (OA-REG-018): a ground report for a track that has no
//! ground record, with the radar fusion and without.
use super::*;
use crate::radar_fusion::RadarFusionOptions;

const SECOND: i64 = surveillance::SECOND_NS;
const ADDRESS: u32 = 0xabc;

/// A session on the small edge profile, with one radar that sees nothing when `radar`.
fn session(radar: bool) -> RegionalRuntime {
    let mut runtime = runtime_with_profile_and_centre(SMALL_EDGE_TEST_PROFILE, *b"ZAU1");
    if radar {
        let sites = format!(
            "{}\n1\t0\tA\t40.50000\t-87.80000\t30.0\t5\t200\t0.000\t0.00000\n",
            crate::radar_input::SITES_HEADER
        );
        regional_attach_radar(
            &mut runtime,
            &crate::radar_input::parse_sites(sites.as_bytes()).unwrap(),
            [7; 32],
            RadarFusionOptions {
                registration: false,
            },
        )
        .unwrap();
    }
    runtime
}

/// A report of [`ADDRESS`] received in `second` and timed at `source`; `kind` is the rest of its line.
fn report(second: i64, source: i64, sequence: u64, kind: &str) -> NormalizedEvent {
    crate::test_texts::parse(&format!(
        "v1\t{}\t{}\t{sequence}\tSURVEILLANCE\t{:032x}\t{ADDRESS:06x}\tZAU1\t{kind}",
        second * SECOND,
        source * SECOND,
        0
    ))
    .unwrap()
}

const POSITION: &str = "POS\t410000000\t-870000000\t10000\t0\t0\t0";

fn step(
    runtime: &mut RegionalRuntime,
    second: i64,
    mut events: Vec<NormalizedEvent>,
) -> Result<RegionalFrame, String> {
    let batch = ReceiptBatch {
        route_text: crate::test_texts::compact(&mut events),
        receipt_ns: second * SECOND,
        source_clock_regressions: 0,
        events,
    };
    regional_step(runtime, &batch)
}

/// A session whose track two positions have confirmed. With radar that is at the advance after the
/// second of them, so the track then has no ground record.
fn confirmed(radar: bool) -> RegionalRuntime {
    let mut engine = session(radar);
    for second in 1..=2 {
        let position = report(second, second, second as u64, POSITION);
        step(&mut engine, second, vec![position]).unwrap();
    }
    engine
}

/// The ground report of the next second is used as its time says: on the ground when it is later
/// than the last position, not known when at the same time, stale when before it.
// REQ: OA-REG-018, OA-REG-022, OA-REG-098
#[test]
fn a_ground_report_right_after_the_track_is_confirmed_is_used_with_radar_and_without() {
    let unknown = oa_ca::GROUND_UNKNOWN;
    for (source, counted, state) in [
        (3, (1, 0), oa_ca::ON_GROUND),
        (2, (1, 0), unknown),
        (1, (0, 1), unknown),
    ] {
        for radar in [false, true] {
            let mut engine = confirmed(radar);
            let events = vec![
                report(3, source, 3, "GROUND"),
                report(3, 3, 4, "EMERGENCY\t0"),
            ];
            let frame = step(&mut engine, 3, events).unwrap();
            let seen = &frame.surveillance;
            assert_eq!(
                (
                    seen.ground_transitions_applied,
                    seen.ground_transitions_stale
                ),
                counted,
                "{source} {radar}"
            );
            assert_eq!(
                surveillance::surveillance_ground(&engine.surveillance),
                [state]
            );
            step(&mut engine, 4, vec![report(4, 4, 5, POSITION)]).unwrap();
        }
    }
}

/// With no room for the record it would need, the report is set aside alone with its reason; the
/// track goes on, and the next frame's records have room for the next report.
// REQ: OA-REG-018, OA-REG-098
#[test]
fn a_ground_report_with_no_room_for_its_record_is_set_aside_and_the_step_goes_on() {
    for radar in [false, true] {
        let mut engine = confirmed(radar);
        surveillance::fill_ground_records(&mut engine.surveillance);
        let frame = step(&mut engine, 3, vec![report(3, 3, 3, "GROUND")]).unwrap();
        assert_eq!(frame.quarantine.records.len(), 1);
        let record = frame.quarantine.records.first().unwrap();
        assert_eq!(
            (record.item_index, record.reasons.0),
            (0, REASON_RESOURCE_LIMIT)
        );
        assert_eq!(frame.surveillance.ground_transitions_applied, 0);
        assert_eq!(frame.surveillance.tracks.len(), 1);
        let frame = step(&mut engine, 4, vec![report(4, 4, 4, "GROUND")]).unwrap();
        assert_eq!(frame.surveillance.ground_transitions_applied, 1);
        assert!(frame.quarantine.records.is_empty());
    }
}

/// A report the stage refuses for what it says, which no parser gives, is set aside alone too, and
/// what stands beside it is applied.
// REQ: OA-REG-018
#[test]
fn a_ground_report_of_no_address_is_set_aside_alone() {
    for radar in [false, true] {
        let mut engine = confirmed(radar);
        let mut nobody = report(3, 3, 3, "GROUND_UNKNOWN");
        nobody.identity.aircraft_address = 0;
        let events = vec![nobody, report(3, 3, 4, POSITION)];
        let frame = step(&mut engine, 3, events).unwrap();
        assert_eq!(frame.quarantine.records.len(), 1);
        let record = frame.quarantine.records.first().unwrap();
        assert_eq!(
            (record.item_index, record.reasons.0),
            (0, REASON_SURVEILLANCE_INVALID)
        );
        assert_eq!(frame.input.input_events, 2);
        step(&mut engine, 4, Vec::new()).unwrap();
    }
}
