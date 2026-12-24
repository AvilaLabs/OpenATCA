//! The drill of row w4-17: a link to a neighbour is cut in the middle of a handoff, and the drill
//! follows it to what the controller sees: the status that names the neighbour and says that
//! alert data may be affected, said on the track-loss row and reported by the display, the handoff
//! cleared and in doubt on the ownership line, the notice that sends the controller to voice, and
//! the end, when the wire is restored and the status goes (OA-IFC-023, OA-IFC-024, OA-DSP-197,
//! OA-DSP-199).
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

#[path = "common/facility.rs"]
mod facility;
use facility::facility;

use oa_display::core::ownership::{HandoffField, OwnershipLine, OwnershipPhase};
use oa_display_interface as dif;
use oa_flight::{key_gufi, FlightKey, PoSubject};
use oa_ifc::sim::{Decision, Sim, SimConfig};
use oa_ifc::{LinkState, Place, WIRE_MAX};
use oa_regional_session::flight::{
    flight_apply_event, flight_driver_new, flight_ownership, FlightDriver, FlightDriverConfig,
};
use oa_regional_session::interfacility::{unit8, Interfacility};
use oa_regional_session::runtime::{
    regional_accept_report, regional_display_report, regional_set_peer_links, regional_step,
    RegionalRuntime,
};
use oa_regional_session::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use oa_regional_session::scale_run::{centre_for, new_runtime, profile_for};
use oa_regional_session::{
    parse_event_line, EventKind, FlightOperation, Identity, NormalizedEvent, SourceKind,
};

const SEED: u64 = 20_261_221;
const SECOND_NS: i64 = 1_000_000_000;
const US: [u8; 4] = *b"KZMP";
const THEM: [u8; 4] = *b"KZDC";
const GUFI: u128 = 0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10;
const LOST_TEXT: &str = "LINK KZDC LOST - ALERT DATA MAY BE AFFECTED - REPORT TO TECHNICIAN";
const FEEDS: [&str; 5] = ["SURVEILLANCE", "FLIGHT", "ROUTE", "WEATHER", "ADAPTATION"];

fn flight_event(time_ms: i64, sequence: u64, operation: FlightOperation) -> NormalizedEvent {
    NormalizedEvent {
        source_message_id: None,
        receipt_ns: time_ms * 1_000_000,
        input_receipt_ns: time_ms * 1_000_000,
        source_ns: time_ms * 1_000_000,
        sequence,
        source: SourceKind::Flight,
        identity: Identity {
            flight_gufi: GUFI,
            aircraft_address: 0x00ab_cdef,
        },
        centre: US,
        kind: EventKind::Flight(operation),
    }
}

fn flights() -> (FlightDriver, FlightKey) {
    let mut table = flight_driver_new(FlightDriverConfig {
        flight_capacity: 8,
        refusal_log_capacity: 16,
        conflict_log_capacity: 16,
    })
    .expect("bounded driver");
    let mut dep = [0u8; 12];
    dep[..4].copy_from_slice(b"KMSP");
    let mut arr = [0u8; 12];
    arr[..4].copy_from_slice(b"KBWI");
    for (time, sequence, operation) in [
        (
            1,
            1,
            FlightOperation::SetPlan {
                plan_id: *b"PLAN00000001",
                status: 2,
            },
        ),
        (2, 2, FlightOperation::SetAddress),
        (
            3,
            3,
            FlightOperation::SetIdentity {
                callsign: *b"DLH499\0\0",
                departure: dep,
                arrival: arr,
            },
        ),
        (4, 4, FlightOperation::SetBeacon { code: 0o2543 }),
        (
            5,
            5,
            FlightOperation::SetOwner {
                unit: unit8(US, *b"07"),
            },
        ),
    ] {
        let done = flight_apply_event(&mut table, &flight_event(time, sequence, operation))
            .expect("ordered seed");
        assert_eq!(done.adapter_refusal, None, "{operation:?}");
    }
    (table, key_gufi(GUFI))
}

/// What the controller has at one time: the frame, and what the display made of it.
struct Seen {
    frame: dif::PresentationFrame,
    report: dif::PresentationReport,
    required_not_presented: u32,
}

impl Seen {
    fn status(&self, kind: u8, subject: u8) -> Option<(usize, &dif::StatusRecord)> {
        self.frame
            .statuses
            .iter()
            .enumerate()
            .find(|(_, s)| s.kind == kind && s.subject == subject)
    }

    /// The status is raised and required, numbered, and the display reports it presented; gives
    /// its text and message number.
    fn raised(&self, kind: u8, subject: u8) -> (String, u16) {
        let (place, status) = self
            .status(kind, subject)
            .unwrap_or_else(|| panic!("kind {kind} subject {subject} does not stand"));
        assert_eq!(status.flags, dif::FLAG_REQUIRED);
        assert_eq!(
            status.next_step == dif::STEP_REPORT_TO_TECHNICIAN,
            status.text.as_str().contains("REPORT TO TECHNICIAN")
        );
        assert_ne!(status.msg, 0, "{}", status.text.as_str());
        assert!(
            self.report.items.iter().any(|i| {
                i.section == dif::ITEM_STATUS
                    && usize::from(i.index) == place
                    && i.class == kind
                    && i.outcome == dif::OUTCOME_PRESENTED
            }),
            "{}",
            status.text.as_str()
        );
        assert_eq!(self.required_not_presented, 0);
        (status.text.as_str().to_owned(), status.msg)
    }

    fn links_standing(&self) -> usize {
        self.frame
            .statuses
            .iter()
            .filter(|s| s.kind == dif::STATUS_LINK_LOST)
            .count()
    }

    /// No banner line speaks of a link.
    fn banner_has_no_link(&self) -> bool {
        !self
            .frame
            .statuses
            .iter()
            .any(|s| s.kind != dif::STATUS_LINK_LOST && s.text.as_str().contains("LINK"))
    }
}

/// A session of the dense synthetic load whose feeds are up, a link to a neighbour with a flight
/// of ours to hand off, and the wire between them.
struct Drill {
    runtime: RegionalRuntime,
    load: ScaleLoad,
    second: u32,
    ifc: Interfacility,
    flights: FlightDriver,
    key: FlightKey,
    sim: Sim,
    now_ms: i64,
}

impl Drill {
    fn new() -> Self {
        let load = ScaleLoad::new(LoadSpec {
            seed: SEED,
            aircraft: 20,
            variant: LoadVariant::Dense,
        });
        let (flights, key) = flights();
        let mut ifc = Interfacility::new(facility(US), 100, 1);
        ifc.add_neighbour(facility(THEM)).expect("a neighbour");
        ifc.bind(
            &flights,
            key,
            PoSubject {
                gufi: GUFI,
                address: 0x00ab_cdef,
                centre: US,
                plan_id: *b"PLAN00000001",
            },
        )
        .expect("bound");
        let mut cfg = SimConfig::normal();
        // The neighbour's controller has not decided: the handoff stays offered.
        cfg.decision = Decision::Never;
        let mut drill = Self {
            runtime: new_runtime(centre_for(LoadVariant::Dense), profile_for(true), false)
                .expect("runtime"),
            load,
            second: 0,
            ifc,
            flights,
            key,
            sim: Sim::new(cfg, THEM, US),
            now_ms: 1_000,
        };
        drill.ifc.open(0, drill.now_ms * 1_000_000).expect("open");
        drill.sim.start(drill.now_ms);
        drill.pump();
        drill
    }

    fn pump(&mut self) {
        for (_, frame) in self.ifc.take_outbound() {
            self.sim.deliver(self.now_ms, &frame);
        }
    }

    /// One millisecond of the link.
    fn tick(&mut self) {
        self.now_ms += 1;
        let now = self.now_ms * 1_000_000;
        self.ifc.tick(now, &mut self.flights);
        self.pump();
        self.sim.step(self.now_ms);
        let mut buf = [0u8; WIRE_MAX];
        while let Some(n) = self.sim.take_for_us(self.now_ms, &mut buf) {
            self.ifc
                .receive(0, now, &buf[..n], &mut self.flights)
                .expect("receive");
            self.pump();
        }
    }

    fn row(&self, source: &str, seq: u64, body: &str) -> NormalizedEvent {
        let t = i64::from(self.second) * SECOND_NS;
        parse_event_line(&format!(
            "v1\t{t}\t{t}\t{seq}\t{source}\t{:032X}\t{:06X}\tZAU1\t{body}",
            0, 0
        ))
        .expect("a valid feed row")
    }

    /// One second: the link runs its thousand milliseconds, the session takes the lost links, the
    /// positions and the state of every feed, and the display reports.
    fn step(&mut self) -> Seen {
        for _ in 0..1_000 {
            self.tick();
        }
        self.second += 1;
        regional_set_peer_links(&mut self.runtime, &self.ifc.peer_links());
        let mut batch = self.load.batch(self.second).expect("batch");
        let base = u64::from(self.second) << 20;
        let mut events = std::mem::take(&mut batch.events);
        for source in FEEDS {
            events.push(self.row(source, base + 1, "FEED\tUP\t1"));
        }
        batch.events = events;
        regional_step(&mut self.runtime, &batch).expect("step");
        let frame = self.runtime.presentation_frame().expect("a frame").clone();
        let report_bytes = regional_display_report(&mut self.runtime, 1, 5_000_000)
            .expect("a report")
            .0
            .to_vec();
        let report = dif::decode_report(&report_bytes).expect("the report reads");
        let taken = regional_accept_report(&mut self.runtime, &report_bytes).expect("taken");
        assert!(taken.on_time);
        Seen {
            frame,
            report,
            required_not_presented: taken.not_presented.iter().sum(),
        }
    }

    fn steps(&mut self, seconds: u32) -> Seen {
        let mut last = self.step();
        for _ in 1..seconds {
            last = self.step();
        }
        last
    }

    fn handoff(&self) -> HandoffField {
        let line = flight_ownership(&self.flights, self.key)
            .expect("held")
            .line;
        let OwnershipLine::Flight { handoff, .. } = line else {
            panic!("a flight line")
        };
        handoff
    }

    fn offer(&mut self) {
        let at = Place {
            lat_udeg: 45_123_456,
            lon_udeg: -93_123_456,
            level_100ft: 349,
        };
        self.ifc
            .offer_handoff(
                0,
                self.now_ms * 1_000_000,
                self.key,
                at,
                *b"42",
                &mut self.flights,
            )
            .expect("offered");
        self.pump();
    }
}

// REQ: OA-IFC-023, OA-IFC-024, OA-DSP-197, OA-DSP-199
#[test]
fn a_link_cut_in_the_middle_of_a_handoff_is_followed_to_the_status_the_ownership_line_and_the_end()
{
    let mut drill = Drill::new();
    // Up and quiet: no link status, and the handoff offered shows as offered.
    let before = drill.steps(8);
    assert_eq!(drill.ifc.link_state(0), Some(LinkState::Up));
    assert_eq!(before.links_standing(), 0);
    assert_eq!(before.required_not_presented, 0);
    drill.offer();
    let sent = drill.step();
    assert_eq!(
        drill.handoff(),
        HandoffField::Phase(OwnershipPhase::Offered {
            to: unit8(THEM, *b"42")
        })
    );
    assert_eq!(sent.links_standing(), 0);
    assert!(drill.ifc.take_notices().is_empty());

    // The wire is cut. For as long as the link is found silent and not yet lost, nothing is said.
    drill.sim.set_cut(true);
    let mut waited = 0;
    let lost = loop {
        let seen = drill.step();
        waited += 1;
        assert!(waited <= 20, "the loss is not found in 20 s");
        if seen.links_standing() > 0 {
            break seen;
        }
        assert_eq!(
            drill.handoff(),
            HandoffField::Phase(OwnershipPhase::Offered {
                to: unit8(THEM, *b"42")
            })
        );
    };
    // Found in the 15 s of silence, inside the 60 s a failure has to be found in.
    assert!((14..=17).contains(&waited), "{waited}");

    // The status: named, the words of 13-1-15, required, numbered, and reported presented, with
    // no banner line for it.
    let (text, msg) = lost.raised(dif::STATUS_LINK_LOST, 0);
    assert_eq!(text, LOST_TEXT);
    assert_eq!(msg, 765);
    assert_eq!(lost.links_standing(), 1);
    assert!(lost.banner_has_no_link());
    // Surveillance and flight data are not lost with it.
    assert!(lost.status(dif::STATUS_SURVEILLANCE_LOST, 0).is_none());
    assert!(lost.status(dif::STATUS_FLIGHT_DATA_LOST, 1).is_none());
    assert!(!lost.frame.tracks.is_empty());

    // The handoff is cleared and in doubt: the ownership line reads `HANDOFF ?`.
    assert_eq!(drill.handoff(), HandoffField::Doubtful);
    let notices = drill.ifc.take_notices();
    assert_eq!(notices.len(), 1);
    assert_eq!(
        notices[0].text,
        "HANDOFF DLH499 TO KZDC NOT COMPLETED, LINK LOST - COORDINATE BY VOICE"
    );
    assert_eq!(notices[0].peer, THEM);

    // It stands as long as the link is lost, with nothing left unshown.
    let still = drill.steps(4);
    assert_eq!(still.links_standing(), 1);
    assert_eq!(still.raised(dif::STATUS_LINK_LOST, 0).0, LOST_TEXT);
    assert!(drill.ifc.take_notices().is_empty(), "told once");

    // The wire is restored: the link asks again, comes up, and the status goes.
    drill.sim.set_cut(false);
    let mut restored = 0;
    let after = loop {
        let seen = drill.step();
        restored += 1;
        assert!(restored <= 15, "the link does not come back");
        if seen.links_standing() == 0 {
            break seen;
        }
    };
    assert_eq!(drill.ifc.link_state(0), Some(LinkState::Up));
    assert!(after.status(dif::STATUS_LINK_LOST, 0).is_none());
    assert_eq!(after.required_not_presented, 0);
    // The handoff can be offered again, and the neighbour's answer ends the doubt.
    drill.offer();
    drill.steps(1);
    assert_eq!(
        drill.handoff(),
        HandoffField::Phase(OwnershipPhase::Offered {
            to: unit8(THEM, *b"42")
        })
    );
}

// REQ: OA-IFC-023, OA-DSP-199
#[test]
fn a_session_with_no_link_lost_has_no_link_status() {
    let mut drill = Drill::new();
    let seen = drill.steps(8);
    assert_eq!(seen.links_standing(), 0);
    assert!(seen.banner_has_no_link());
}
