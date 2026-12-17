//! What a track entry and an auto-acquisition file never do (row w4-34, OA-TRK-455 to 459): stop an
//! aircraft's reports from being tracked, drawn or read by the nets that cover aircraft with no
//! flight. The drop, the suspend and the area file change the association and the picture only.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::cli::synthetic_model;
use oa_regional_session::runtime::{
    regional_enable_acquisition, regional_enable_mci, regional_mci_frame, regional_new,
    regional_set_entry_audit, regional_step, regional_track_entry, RegionalFrame, RegionalRuntime,
};
use oa_regional_session::surveillance::SurveillanceConfig;
use oa_regional_session::track_control::{parse_file, TrackCommand, TrackOp};
use oa_regional_session::{parse_event_line, ReceiptBatch};

const SECOND: i64 = 1_000_000_000;
const MCI_FILE: &str = "look_ahead_s 60
base_ft 0
horizontal_m 5000
vertical_ft 1000
";
/// An area around the aircraft (41.3 N, -85.99 W), and one a long way from them.
const HERE: &str = "AREA HERE 41.0,-86.5 41.0,-85.5 41.6,-85.5 41.6,-86.5\n";
const FAR: &str = "AREA FAR 10,10 10,11 11,11\n";
const FIRST: u32 = 0x00ab_c101;
const SECOND_ADDRESS: u32 = 0x00ab_c102;

fn runtime(areas: Option<&str>) -> RegionalRuntime {
    let model = synthetic_model().unwrap();
    let bytes = oa_airspace::core::snapshot::encode(&model).unwrap();
    let mut runtime = regional_new(
        model,
        oa_sha256::sha256(&bytes),
        *b"ZAU1",
        SurveillanceConfig {
            centre_lat_e7: 413_000_000,
            centre_lon_e7: -860_000_000,
            range_nm: 180.0,
        },
    )
    .unwrap();
    regional_enable_mci(
        &mut runtime,
        &oa_regional_session::mci_session::parse_config(MCI_FILE.as_bytes()).unwrap(),
    )
    .unwrap();
    if let Some(text) = areas {
        regional_enable_acquisition(&mut runtime, &parse_file(text.as_bytes()).unwrap()).unwrap();
    }
    let dir = std::env::temp_dir().join(format!(
        "oa-track-control-nets-{}-{}",
        std::process::id(),
        text_id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    regional_set_entry_audit(
        &mut runtime,
        oa_regional_session::alert_control::AlertControlAudit {
            audit_log: dir.join("entry-audit.log"),
            checkpoint: oa_audit_core::genesis(),
            registry: oa_regional_session::entry_audit::local_unit_registry().unwrap(),
        },
    );
    runtime
}

fn text_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// What a frame says of the nets: the open conflict alerts, the intruder alert's pairs and which
/// tracks the frame holds.
#[derive(Debug, PartialEq, Eq)]
struct Nets {
    alerts: String,
    intruders: String,
    tracks: Vec<u32>,
    with_flight: Vec<u32>,
}

fn nets(runtime: &RuntimeRef<'_>, frame: &RegionalFrame) -> Nets {
    Nets {
        alerts: format!("{:?}", frame.surveillance.ca_open),
        intruders: format!("{:?}", runtime.mci_alerts()),
        tracks: frame
            .surveillance
            .tracks
            .iter()
            .map(|t| t.address)
            .collect(),
        with_flight: frame
            .flights
            .iter()
            .filter(|row| row.view.is_some())
            .map(|row| row.address)
            .collect(),
    }
}

struct RuntimeRef<'a>(&'a RegionalRuntime);

impl RuntimeRef<'_> {
    fn mci_alerts(&self) -> String {
        regional_mci_frame(self.0).map_or_else(String::new, |f| format!("{:?}", f.alerts))
    }
}

/// Six seconds of two aircraft 556 m apart; the first has an active plan owned by SECTOR1, the
/// second has one too when `second_plan`. `enter` runs on the runtime after the frame of the
/// second it names, and the nets after every frame are returned.
fn drive(
    runtime: &mut RegionalRuntime,
    second_plan: bool,
    enter: &mut dyn FnMut(&mut RegionalRuntime, i64),
) -> Vec<Nets> {
    let event = |t: i64, n: u64, source: &str, gufi: u128, address: u32, body: &str| {
        parse_event_line(&format!(
            "v1\t{t}\t{t}\t{n}\t{source}\t{gufi:032X}\t{address:06X}\tZAU1\t{body}"
        ))
        .unwrap()
    };
    let (mut surveillance, mut flights) = (0, 0);
    let mut out = Vec::new();
    for second in 1..=8 {
        let t = second * SECOND;
        let mut events = Vec::new();
        for (a, lat, name) in [
            (FIRST, 413_000_000, "ABC101"),
            (SECOND_ADDRESS, 413_050_000, "ABC102"),
        ] {
            surveillance += 1;
            events.push(event(
                t,
                surveillance,
                "SURVEILLANCE",
                0,
                a,
                &format!("POS\t{lat}\t-859958000\t10000\t0\t0\t0\tCALLSIGN\t{name}"),
            ));
        }
        if second == 1 {
            for (gufi, address, name, planned) in [
                (1u128, FIRST, "ABC101", true),
                (2, SECOND_ADDRESS, "ABC102", second_plan),
            ] {
                if !planned {
                    continue;
                }
                let mut bodies = vec![
                    "FLIGHT\tPLAN\tPLAN00000001\t2".to_owned(),
                    "FLIGHT\tADDRESS".to_owned(),
                    format!("FLIGHT\tIDENTITY_PARTIAL\t{name}\t-\t-"),
                    "FLIGHT\tASSIGNED\t12000".to_owned(),
                    "FLIGHT\tOWNER\tSECTOR1".to_owned(),
                ];
                for body in bodies.drain(..) {
                    flights += 1;
                    events.push(event(t, flights, "FLIGHT", gufi, address, &body));
                }
            }
        }
        let frame = regional_step(
            runtime,
            &ReceiptBatch {
                route_text: Default::default(),
                receipt_ns: t,
                source_clock_regressions: 0,
                events,
            },
        )
        .unwrap();
        out.push(nets(&RuntimeRef(runtime), &frame));
        enter(runtime, second);
    }
    out
}

fn entry(runtime: &mut RegionalRuntime, op: TrackOp, second: i64) -> Result<(), String> {
    regional_track_entry(
        runtime,
        &TrackCommand {
            principal: 1,
            time_ns: second * SECOND,
            op,
            address: FIRST,
            gufi: 1,
        },
    )
    .map(|_| ())
    .map_err(|refusal| refusal.reason)
}

// With no entry and no area file the run is the run it was; with an area around the aircraft, or a
// suspend of one block, the open conflict alerts, the intruder alert's pairs, the tracks and the
// flights each track shows are the same, frame for frame (OA-TRK-455, OA-TRK-457).
// REQ: OA-TRK-455, OA-TRK-457
#[test]
fn a_suspend_and_an_area_around_the_aircraft_leave_every_net_as_it_was() {
    let plain = drive(&mut runtime(None), false, &mut |_, _| {});
    assert!(plain.iter().any(|n| n.intruders.contains("MciAlert")));
    assert!(plain.last().unwrap().tracks.contains(&FIRST));
    let around = drive(&mut runtime(Some(HERE)), false, &mut |_, _| {});
    assert_eq!(plain, around);
    let suspended = drive(&mut runtime(None), false, &mut |runtime, second| {
        if second == 3 {
            entry(runtime, TrackOp::Suspend, second).unwrap();
        }
    });
    assert_eq!(plain, suspended);
}

// A drop ends the controller's tracking of ABC101: it keeps its track, stays in the frame, and is
// read by the intruder alert as an aircraft with no flight against the controlled ABC102 (OA-TRK-455).
// A start gives it its flight back.
// REQ: OA-TRK-455
#[test]
fn a_dropped_aircraft_is_still_tracked_and_drawn_and_the_intruder_alert_reads_it() {
    let nets = drive(
        &mut runtime(None),
        true,
        &mut |runtime, second| match second {
            3 => entry(runtime, TrackOp::Drop, second).unwrap(),
            6 => entry(runtime, TrackOp::Start, second).unwrap(),
            _ => {}
        },
    );
    // Seconds 1 to 3: both aircraft have their flights, nothing is an intruder.
    assert_eq!(nets[2].with_flight, vec![FIRST, SECOND_ADDRESS]);
    assert!(!nets[2].intruders.contains("MciAlert"), "{:?}", nets[2]);
    // Seconds 4 to 6: ABC101 is tracked, in the frame, with no flight, and is an intruder.
    for n in &nets[3..6] {
        assert_eq!(n.tracks, vec![FIRST, SECOND_ADDRESS], "{n:?}");
        assert_eq!(n.with_flight, vec![SECOND_ADDRESS], "{n:?}");
        assert!(n.intruders.contains("MciAlert"), "{n:?}");
    }
    // After the start the flight is back.
    assert_eq!(nets[7].with_flight, vec![FIRST, SECOND_ADDRESS]);
    assert!(!nets[7].intruders.contains("MciAlert"), "{:?}", nets[7]);
}

// A target outside every area is tracked and shown, with no flight, until the controller starts
// it; there is no refusal of its reports (OA-TRK-459).
// REQ: OA-TRK-459
#[test]
fn a_target_outside_every_area_is_tracked_and_shown_without_a_flight() {
    let nets = drive(&mut runtime(Some(FAR)), true, &mut |_, _| {});
    for n in &nets[1..] {
        assert_eq!(n.tracks, vec![FIRST, SECOND_ADDRESS], "{n:?}");
        assert!(n.with_flight.is_empty(), "{n:?}");
    }
}
