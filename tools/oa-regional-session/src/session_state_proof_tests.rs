//! A session read from a state file into one that had no history goes on as the written one does
//! (OA-REG-156): every later input answered the same, the same frames and reports, and the same
//! state at the end.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use crate::alert_control::{AlertControlAudit, AlertControlCommand, AlertControlRequest};
use crate::entry_audit::Stamp;
use crate::holds::{HoldCommand, HoldFields, HoldRequest};
use crate::input_log::apply_input;
use crate::runtime::presentation_state::tests::{follow, report, same_frame};
use crate::runtime::transaction_tests::alert_control_tests::{chained, Fixture};
use crate::runtime::{
    regional_accept_report, regional_enable_holds, regional_enable_sectors, regional_enable_signin,
    regional_set_entry_audit, regional_signin_holder,
};
use crate::sectors::{SectorCommand, SectorRequest};
use crate::signin::{SignInCommand, SignInRequest};
use crate::{EventKind, ReceiptBatch};
use crate::{Identity, NormalizedEvent, PositionAccuracy, SourceKind};
use oa_display::core::ctl_tools::{Anchor, CtlCommand};

const S: i64 = 1_000_000_000;
const TAKEN_AT: i64 = 60;
const LAST: i64 = 120;
const FIRST: u32 = 0x00ac_0000;
const ALPHA: [u8; 8] = *b"ALPHA\0\0\0";
const SECTORS: &[u8] = b"sector SECTOR1\nposition POSA\nposition POSB\nassign SECTOR1 POSA\n";

/// A new session as the run's configuration makes it: its chain, its controllers, its holds and
/// its sectors. What the log turns on later is left to the log, and to the state's setup records.
fn configured() -> Fixture {
    let mut f = chained();
    let registry = crate::signin::parse_registry(b"controller ALPHA\ncontroller BRAVO\n").unwrap();
    regional_enable_signin(&mut f.runtime, &registry).unwrap();
    let limits = oa_hold::Config {
        efc_warn_ns: 30 * S,
        max_efc_ahead_ns: 7_200 * S,
    };
    regional_enable_holds(&mut f.runtime, limits).unwrap();
    let config = crate::sectors::parse_config(SECTORS).unwrap();
    regional_enable_sectors(&mut f.runtime, &config).unwrap();
    regional_set_entry_audit(
        &mut f.runtime,
        AlertControlAudit {
            audit_log: f.audit.audit_log.clone(),
            checkpoint: oa_audit_core::genesis(),
            registry: crate::entry_audit::local_unit_registry().unwrap(),
        },
    );
    f
}

/// The sessions that are given the same inputs: the written one, and from the state on the one
/// read, each with what it keeps beside its runtime.
struct Sessions(Vec<(Fixture, Beside)>);

impl Sessions {
    fn written(&self) -> &RegionalRuntime {
        &self.0[0].0.runtime
    }

    /// Gives every session `input`; each must answer it as the first does. Returns that answer.
    fn give(&mut self, input: &LogInput) -> String {
        let mut first = None;
        for (f, beside) in &mut self.0 {
            let evidence = apply_input(&mut f.runtime, input).evidence;
            beside.setup.note(input, &evidence).expect("kept");
            let said = format!("{evidence:?}");
            match &first {
                None => first = Some(said),
                Some(first) => assert_eq!(&said, first, "{input:?}"),
            }
        }
        first.unwrap_or_default()
    }

    /// Records what waits for the chain and lets it take effect, as the log has it.
    fn settle(&mut self) {
        loop {
            let pending = self.written().pending_entries.as_ref().expect("deferred");
            let records = u32::try_from(pending.outbox_len()).unwrap();
            let oldest = pending.oldest().map(|entry| entry.ticket);
            if records > 0 {
                self.give(&LogInput::ChainFlush { records, lost: 0 });
            } else if let Some(ticket) = oldest {
                self.give(&LogInput::EntryApply { ticket });
            } else {
                return;
            }
        }
    }

    fn same_frames(&mut self) {
        for at in 1..self.0.len() {
            same_frame(&self.0[0].0.runtime, &self.0[at].0.runtime);
        }
    }

    /// One cutoff, the frames it makes and the report a display gives of them.
    fn step(&mut self, second: i64) {
        let batch = batch(&self.written().centre, second);
        let said = self.give(&LogInput::Step {
            batch,
            stamp: Stamp {
                wall_ms: second * 1_000,
                monotonic_ns: u64::try_from(second * S).unwrap(),
            },
        });
        assert!(!said.starts_with("Refused"), "cutoff {second}: {said}");
        self.same_frames();
        let mut first: Option<Vec<u8>> = None;
        for (f, _) in &mut self.0 {
            let made = report(&mut f.runtime);
            // The first call makes the engine's presentation: it has no frame of it yet.
            if second == 1 {
                continue;
            }
            regional_accept_report(&mut f.runtime, &made).expect("taken");
            match &first {
                None => first = Some(made),
                Some(first) => assert_eq!(&made, first, "report at {second}"),
            }
        }
    }

    fn alert_control(&mut self, second: i64, request: AlertControlRequest) {
        self.give(&LogInput::AlertControl(AlertControlCommand {
            principal: 1,
            time_ns: u64::try_from(second * S).unwrap(),
            reason: "SECTOR COORDINATION".to_owned(),
            role: None,
            request,
        }));
    }

    fn sign_in(&mut self, unit: u64, second: i64, controller: [u8; 8]) {
        self.give(&LogInput::SignIn(SignInCommand {
            principal: unit,
            time_ns: second * S,
            request: SignInRequest::SignIn {
                controller,
                restore: None,
            },
        }));
    }

    fn hold(&mut self, second: i64, request: HoldRequest) {
        self.give(&LogInput::Hold(HoldCommand {
            principal: 1,
            time_ns: second * S,
            request,
        }));
    }

    fn sector(&mut self, second: i64, request: SectorRequest) {
        self.give(&LogInput::Sector(SectorCommand {
            principal: 1,
            time_ns: second * S,
            request,
        }));
    }
}

/// Six aircraft in three pairs that stand together, the last pair under the synthetic terrain's
/// clearance (500 ft ground, 500 ft above it, within 40-42 N and 88-86 W); one squawks 7700, one 7600
/// and one the code of a plan with no address.
fn position(centre: [u8; 4], second: i64, k: u32) -> NormalizedEvent {
    let time = second * S;
    let squawk = [(0, 0o7700), (1, 0o1234), (2, 0o7600)]
        .into_iter()
        .find_map(|(at, code)| (at == k).then_some(code));
    NormalizedEvent {
        receipt_ns: time,
        input_receipt_ns: time,
        source_ns: time,
        sequence: u64::try_from(second).unwrap() * 100 + u64::from(k),
        source_message_id: None,
        source: SourceKind::Surveillance,
        identity: Identity {
            flight_gufi: 0,
            aircraft_address: FIRST + k,
        },
        centre,
        kind: EventKind::Position {
            latitude_e7: 410_000_000,
            longitude_e7: match k / 2 {
                0 => -870_000_000,
                1 => -865_000_000,
                _ => -875_000_000,
            },
            altitude_ft: Some(if k < 4 { 20_000 } else { 700 }),
            east_mmps: 0,
            north_mmps: 0,
            vertical_rate_fpm: Some(0),
            track_callsign: None,
            accuracy: PositionAccuracy::FIXED_10M,
            squawk,
        },
    }
}

/// The flight rows of the cutoff: plans and their routes at the first, identities at the second.
fn rows(second: i64) -> Vec<(u32, u32, String)> {
    let mut rows = Vec::new();
    for (n, k) in [(1, 0), (2, 2), (3, 1)] {
        let flight = |body: &str| (n, k, format!("FLIGHT\tFLIGHT\t{body}"));
        match second {
            1 => {
                rows.push(flight(&format!("PLAN\tPLAN0000000{n}\t2")));
                rows.push(match n {
                    3 => flight("BEACON\t1234"),
                    _ => flight("ADDRESS"),
                });
                rows.push(flight("ASSIGNED\t12000"));
                rows.push(flight("OWNER\tSECTOR1"));
            }
            2 => rows.push(flight(&format!("IDENTITY_PARTIAL\tABC10{n}\t-\t-"))),
            // Filed once the flight table holds the plans.
            3 => {
                let route = format!("FILED_ROUTE\tPLAN0000000{n}\t-\tKAAA..FIXA..KBBB");
                rows.push((n, k, format!("ROUTE\t{route}")));
            }
            _ => {}
        }
    }
    rows
}

fn batch(centre: &[u8; 4], second: i64) -> ReceiptBatch {
    let time = second * S;
    let mut events: Vec<_> = (0..6).map(|k| position(*centre, second, k)).collect();
    for (at, (n, k, row)) in (50..).zip(rows(second)) {
        let (source, rest) = row.split_once('\t').expect("a source");
        let address = if source == "ROUTE" { 0 } else { FIRST + k };
        let line = format!(
            "v1\t{time}\t{time}\t{}\t{source}\t{:032X}\t{address:06X}\tZAU1\t{rest}",
            second * 100 + at,
            0x1000 + n,
        );
        events.push(crate::test_texts::parse(&line).expect("a row"));
    }
    ReceiptBatch {
        route_text: crate::test_texts::compact(&mut events),
        receipt_ns: time,
        source_clock_regressions: 0,
        events,
    }
}

/// What controllers enter before the state is taken: sign-ins, a hold, a sector moved, controls,
/// an area inhibited and a pair suppressed, a flight followed.
fn entries(all: &mut Sessions, second: i64) {
    match second {
        3 => all.sign_in(1, second, ALPHA),
        4 => {
            let flight = all.written().known_flights[0].key;
            let fields = HoldFields {
                fix: *b"FIXA\0\0\0\0",
                course_deg: 90,
                turn: oa_hold::Turn::Right,
                leg: oa_hold::Leg::TimeS(60),
                altitude_ft: Some(10_000),
                efc: oa_hold::Efc::At(100 * S),
            };
            all.hold(second, HoldRequest::Enter { flight, fields });
        }
        5 => {
            let version = all.written().sectors.as_deref().unwrap().version();
            let moved = SectorRequest::Move {
                sectors: vec![*b"SECTOR1\0"],
                to: *b"POSB\0\0\0\0",
                version,
            };
            all.sector(second, moved);
        }
        6 => all.sector(
            second,
            SectorRequest::Scope {
                position: Some(*b"POSA\0\0\0\0"),
            },
        ),
        10 => {
            all.alert_control(
                second,
                AlertControlRequest::EmergencyAcknowledge {
                    addr: FIRST,
                    code: 0o7700,
                },
            );
            let line = CtlCommand::Line(Anchor::Target(FIRST), Anchor::Target(FIRST + 2));
            all.give(&LogInput::CtlApply(line));
            all.give(&LogInput::CtlApply(CtlCommand::Halo(FIRST + 1, 50)));
        }
        40 => all.alert_control(
            second,
            AlertControlRequest::PairSuppress {
                addr_a: FIRST + 2,
                addr_b: FIRST + 3,
                duration_ns: 60 * S,
            },
        ),
        50 => {
            let vertices = [
                (405_000_000, -867_000_000),
                (415_000_000, -867_000_000),
                (415_000_000, -863_000_000),
                (405_000_000, -863_000_000),
            ];
            let inhibit = AlertControlRequest::AreaInhibit {
                vertices: vertices.to_vec(),
                alt_low_ft: 10_000,
                alt_high_ft: 30_000,
                duration_ns: 60 * S,
            };
            all.alert_control(second, inhibit);
        }
        _ => {}
    }
    all.settle();
}

/// The session up to the state, with two entries still waiting for their records.
fn at_the_cutoff() -> Sessions {
    let mut all = Sessions(vec![(configured(), Beside::default())]);
    all.give(&LogInput::SessionRules {
        number: crate::session_rules::PRESENT,
    });
    all.give(&LogInput::EnableSyntheticMsaw);
    all.give(&LogInput::DeferEntries);
    for second in 1..=TAKEN_AT {
        all.step(second);
        entries(&mut all, second);
    }
    follow(&mut all.0[0].0.runtime, *b"ABC101\0\0");
    all.sign_in(2, TAKEN_AT, *b"BRAVO\0\0\0");
    let flight = all.written().known_flights[0].key;
    let version = all.written().holds.as_deref().unwrap().version_of(&flight);
    all.hold(
        TAKEN_AT,
        HoldRequest::ReviseEfc {
            flight,
            version,
            efc_ns: 90 * S,
        },
    );
    let waiting = all.written().pending_entries.as_ref().unwrap().len();
    assert_eq!(waiting, 2, "entries wait in the state");
    all
}

/// Adds a session with no history that reads the first one's state, its chain file beside it.
fn read_the_state(all: &mut Sessions) {
    let (a, beside) = &all.0[0];
    let taken = encode(&a.runtime, beside, Position::default()).expect("a state");
    let mut b = configured();
    // seal-allow: the test's own chain file, copied to the second session
    std::fs::copy(&a.audit.audit_log, &b.audit.audit_log).expect("the chain file");
    let mut side = InputSide::none();
    let (read, _) = decode(&taken, &mut b.runtime, &mut side, &|_| true).expect("read");
    assert_eq!(
        encode(&b.runtime, &read, Position::default()).expect("again"),
        taken
    );
    all.0.push((b, read));
}

/// What the state has to carry is in the session when it is taken, or the proof says nothing of it.
fn has_every_kind(runtime: &RegionalRuntime) {
    let frame = runtime.presentation_frame().expect("a frame");
    for net in [
        oa_display_interface::NET_CONFLICT_ALERT,
        oa_display_interface::NET_TERRAIN,
        oa_display_interface::NET_EMERGENCY_CODE,
    ] {
        assert!(frame.alerts.iter().any(|row| row.net == net), "net {net}");
    }
    assert_eq!(runtime.known_flights.len(), 3, "flights");
    assert_eq!(runtime.holds.as_deref().unwrap().len(), 1, "holds");
    assert!(runtime.sectors.as_deref().unwrap().version() > 1, "sectors");
    assert_eq!(regional_signin_holder(runtime, 1), Some(ALPHA));
}

// Derivation: the state is taken at cutoff 60 and read into a session that was only configured.
// Each input from then on, a redraw first in one case and a controller's entry first in the other,
// is answered the same, every cutoff has the same frame and report, and at cutoff 120 the two
// states are the same bytes.
// REQ: OA-REG-156
#[test]
fn a_new_session_read_from_a_state_goes_on_as_the_one_written() {
    for redraw_first in [true, false] {
        let mut all = at_the_cutoff();
        has_every_kind(all.written());
        read_the_state(&mut all);
        all.same_frames();
        if redraw_first {
            all.give(&LogInput::Console("REDRAW".to_owned()));
        } else {
            all.alert_control(
                TAKEN_AT,
                AlertControlRequest::PairSuppress {
                    addr_a: FIRST,
                    addr_b: FIRST + 1,
                    duration_ns: 30 * S,
                },
            );
        }
        all.settle();
        all.same_frames();
        for second in TAKEN_AT + 1..=LAST {
            all.step(second);
            if second == 70 {
                all.alert_control(
                    second,
                    AlertControlRequest::EmergencyAcknowledge {
                        addr: FIRST + 2,
                        code: 0o7600,
                    },
                );
                all.sign_in(1, second, *b"BRAVO\0\0\0");
            }
            all.settle();
        }
        let states: Vec<_> = all
            .0
            .iter()
            .map(|(f, beside)| encode(&f.runtime, beside, Position::default()).expect("a state"))
            .collect();
        assert_eq!(states[0], states[1]);
    }
}
