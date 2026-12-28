//! Entries by the facility's own positions (OA-FLT-094): a flight owned as the SFDPS feed states
//! it, a sector config with the real sectors, and the positions that hold them.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use oa_display_interface as dif;
use oa_regional_session::alert_control::{
    AlertControlAudit, AlertControlCommand, AlertControlRequest,
};
use oa_regional_session::cli::synthetic_model;
use oa_regional_session::entry_audit::Stamp;
use oa_regional_session::input_log::{replay_log, InputLogWriter, LogInput};
use oa_regional_session::runtime::{
    regional_adaptation_sha256, regional_alert_control, regional_enable_sectors,
    regional_enable_signin, regional_entry_checkpoint, regional_new_with_ca_preset_and_profile,
    regional_pointouts, regional_relief_facts, regional_sector, regional_select,
    regional_set_entry_audit, regional_signin, regional_step, regional_track_entry, RegionalFrame,
    RegionalRuntime,
};
use oa_regional_session::scale_run::profile_for;
use oa_regional_session::sectors::{parse_config, SectorCommand, SectorRequest};
use oa_regional_session::signin::{ControllerRegistry, SignInCommand, SignInRequest};
use oa_regional_session::surveillance::SurveillanceConfig;
use oa_regional_session::track_control::{TrackCommand, TrackOp};
use oa_regional_session::{
    parse_event_line, EventKind, FlightOperation, NormalizedEvent, ReceiptBatch,
};

/// A facility preset that permits a pair to be suppressed for a minute.
const PRESET: &[u8] = b"OACA-PRESET-1\nfacility=ZAU\n\
    default=box,-900000000,900000000,-1800000000,1800000000,-2000,60000,9260,1000\n\
    max_alert_suppression_ns=60000000000\nallow_military_group_suppression=true\n\
    inhibit_max_duration_ns=120000000000\ninhibit_max_start_ahead_ns=0\n\
    inhibit_max_extent_e7=50000000\n";
const SECOND: i64 = 1_000_000_000;
const FLIGHT: u128 = 0x1234;
const ADDRESS: u32 = 0xabc101;
const PLAN: &str = "PLAN00000001";
const CALLSIGN: &str = "N123AB";
/// The sectors are numbered in this order: ZDC32 is 1, ZDC34 is 2.
const CONFIG: &str = "sector ZDC32\nsector ZDC34\nsector ZDC33\nposition POSA\nposition POSB\n\
    assign ZDC32 POSA\nassign ZDC34 POSB\nassign ZDC33 POSA\n";
const NO_AUTHORITY: &str = "operator unit has no authority for this request";
const NOT_OURS: &str = "the flight's sector is none of this session's; coordinate by voice";

/// A unit and sector as the flight table holds what the feed states.
fn fed(unit: &[u8; 3], sector: &[u8; 2]) -> [u8; 8] {
    let [a, b, c] = *unit;
    let [d, e] = *sector;
    [a, b, c, 0, d, e, 0, 0]
}

fn row(second: i64, sequence: u64, body: &str) -> NormalizedEvent {
    let t = second * SECOND;
    parse_event_line(&format!(
        "v1\t{t}\t{t}\t{sequence}\tFLIGHT\t{FLIGHT:032X}\t{ADDRESS:06X}\tZAU1\t{body}"
    ))
    .expect("valid test event")
}

/// The controlling unit as the SFDPS adapter gives it.
fn feed_owner(second: i64, unit: &[u8; 3], sector: &[u8; 2]) -> NormalizedEvent {
    // After the other rows of its cutoff, whose sequences it must follow.
    let mut event = row(second, sequence(second) + 4, "FLIGHT\tOWNER\tSECTOR1");
    let ([a, b, c], [d, e]) = (*unit, *sector);
    event.kind = EventKind::Flight(FlightOperation::SetOwnerFromFeed {
        unit_code: [a, b, c, 0],
        sector_code: [d, e, 0, 0],
    });
    event
}

fn sequence(second: i64) -> u64 {
    u64::try_from(second).unwrap() * 100
}

fn cutoff(second: i64, events: Vec<NormalizedEvent>) -> ReceiptBatch {
    let t = second * SECOND;
    let position = parse_event_line(&format!(
        "v1\t{t}\t{t}\t{}\tSURVEILLANCE\t{:032X}\t{ADDRESS:06X}\tZAU1\tPOS\t410000000\t-870000000\t10000\t0\t0\t0\tCALLSIGN\t{CALLSIGN}",
        sequence(second) + 1,
        0
    ))
    .expect("valid position");
    let mut all = vec![position];
    all.extend(events);
    ReceiptBatch {
        route_text: Default::default(),
        receipt_ns: t,
        source_clock_regressions: 0,
        events: all,
    }
}

struct Session {
    engine: RegionalRuntime,
    frame: RegionalFrame,
    log: std::path::PathBuf,
    second: i64,
    /// Every input of the session, as its input log holds them.
    inputs: Vec<LogInput>,
}

/// A runtime with the config `sectors` (none for the two fixed positions) and an inline entry
/// chain in a file of its own.
fn engine(name: &str, sectors: Option<&str>) -> (RegionalRuntime, std::path::PathBuf) {
    let model = synthetic_model().expect("synthetic model");
    let bytes = oa_airspace::core::snapshot::encode(&model).expect("snapshot bytes");
    let view = SurveillanceConfig {
        centre_lat_e7: 410000000,
        centre_lon_e7: -870000000,
        range_nm: 180.0,
    };
    let sha = oa_sha256::sha256(&bytes);
    let profile = profile_for(true);
    let mut engine =
        regional_new_with_ca_preset_and_profile(model, sha, *b"ZAU1", view, profile, PRESET)
            .expect("runtime");
    if let Some(text) = sectors {
        let config = parse_config(text.as_bytes()).expect("sector config");
        regional_enable_sectors(&mut engine, &config).expect("sectors");
    }
    let log = std::env::temp_dir().join(format!("oa-real-positions-{name}-{}", std::process::id()));
    let _ = std::fs::remove_file(&log);
    regional_set_entry_audit(
        &mut engine,
        AlertControlAudit {
            audit_log: log.clone(),
            checkpoint: oa_audit_core::genesis(),
            registry: oa_regional_session::entry_audit::unit_registry(3).expect("registry"),
        },
    );
    (engine, log)
}

/// A session of [`engine`] with one flight whose owner `owner` states.
fn session(name: &str, sectors: Option<&str>, owner: NormalizedEvent) -> Session {
    let (engine, log) = engine(name, sectors);
    let seeded = cutoff(
        1,
        vec![
            row(1, 101, &format!("FLIGHT\tPLAN\t{PLAN}\t2")),
            row(1, 102, "FLIGHT\tADDRESS"),
            row(1, 103, "FLIGHT\tASSIGNED\t12000"),
            owner,
        ],
    );
    let identity = format!("FLIGHT\tIDENTITY_PARTIAL\t{CALLSIGN}\t-\t-");
    let mut engine = engine;
    let frame = regional_step(&mut engine, &seeded).expect("frame");
    let mut session = Session {
        engine,
        frame,
        log,
        second: 2,
        inputs: vec![LogInput::Step {
            batch: seeded,
            stamp: Stamp::default(),
        }],
    };
    session.run(cutoff(2, vec![row(2, 204, &identity)]));
    session
}

impl Session {
    fn run(&mut self, batch: ReceiptBatch) {
        self.frame = regional_step(&mut self.engine, &batch).expect("frame");
        let stamp = Stamp::default();
        self.inputs.push(LogInput::Step { batch, stamp });
    }

    fn view(&self) -> oa_regional_session::flight::SharedFlightView {
        let row = self.frame.flights.first();
        row.and_then(|row| row.view.as_deref().copied())
            .expect("flight view")
    }

    /// The entry of position `actor`, and what it came to: the preview and the result.
    fn enter(&mut self, actor: u32, operation: &str) -> (String, String) {
        self.second += 1;
        let target = self.frame.controller_views.first().expect("target view");
        let body = format!(
            "COMMAND\t{PLAN}\t{}\t{}\t{actor}\t{operation}",
            target.generation, self.frame.sequence
        );
        let event = row(self.second, sequence(self.second) + 2, &body);
        self.run(cutoff(self.second, vec![event]));
        let done = self.frame.controller_dispatches.last().expect("a dispatch");
        (done.preview.clone(), done.result.clone())
    }

    fn result(&mut self, actor: u32, operation: &str) -> String {
        self.enter(actor, operation).1
    }

    /// The feed states the owner again.
    fn feed(&mut self, unit: &[u8; 3], sector: &[u8; 2]) {
        self.second += 1;
        let event = feed_owner(self.second, unit, sector);
        self.run(cutoff(self.second, vec![event]));
    }

    fn last_record(&self) -> String {
        let mut last = String::new();
        let at = regional_entry_checkpoint(&self.engine).expect("entry chain");
        oa_audit_log::shell::read_records(&self.log, at, &mut |record| {
            let len = usize::from(record.event.details_len);
            last = String::from_utf8_lossy(&record.event.details[..len]).into_owned();
        })
        .expect("the chain verifies");
        last
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.log);
    }
}

fn refused(reason: &str) -> String {
    format!("REFUSED: {}", reason.to_uppercase())
}

// REQ: OA-FLT-094
#[test]
fn the_position_that_holds_a_feed_flights_sector_enters_and_the_record_names_both() {
    let mut s = session("holder", Some(CONFIG), feed_owner(1, b"ZDC", b"32"));
    assert_eq!(s.view().owner_unit, fed(b"ZDC", b"32"));
    assert_eq!(s.result(2, "ASSIGNED\t31000"), refused(NO_AUTHORITY));
    assert_eq!(s.result(1, "ASSIGNED\t31000"), "ACCEPTED");
    // Ownership stays with the sector.
    assert_eq!(s.view().owner_unit, fed(b"ZDC", b"32"));
    let record = s.last_record();
    assert!(
        record.ends_with("position\tPOSA\nsector\tZDC32\ncontroller\tnone\n"),
        "{record}"
    );
    // The position's other sector: it acts for the one that owns the flight.
    s.feed(b"ZDC", b"33");
    assert_eq!(s.result(1, "ASSIGNED\t33000"), "ACCEPTED");
    assert!(s.last_record().contains("sector\tZDC33\n"));
}

// REQ: OA-FLT-094
#[test]
fn a_sector_moved_between_offer_and_acceptance_takes_the_authority_with_it() {
    let mut s = session("moved", Some(CONFIG), feed_owner(1, b"ZDC", b"32"));
    let (preview, result) = s.enter(1, "HO_OFFER\t2");
    assert_eq!(result, "ACCEPTED", "{preview}");
    assert!(preview.ends_with("ZDC34"), "{preview}");
    // The offer names the sector, in the form the feed states one.
    assert_eq!(s.view().handoff_to, fed(b"ZDC", b"34"));
    let moved = SectorCommand {
        principal: 1,
        time_ns: s.second * SECOND,
        request: SectorRequest::Move {
            sectors: vec![*b"ZDC34\0\0\0"],
            to: *b"POSA\0\0\0\0",
            version: 1,
        },
    };
    regional_sector(&mut s.engine, &moved).expect("move");
    s.inputs.push(LogInput::Sector(moved));
    assert_eq!(s.result(2, "HO_ACCEPT\t2"), refused(NO_AUTHORITY));
    assert_eq!(s.result(1, "HO_ACCEPT\t1"), "ACCEPTED");
    assert_eq!(s.result(1, "HO_TAKE\t1"), "ACCEPTED");
    assert_eq!(s.view().owner_unit, fed(b"ZDC", b"34"));
    assert!(s.last_record().contains("position\tPOSA\nsector\tZDC34\n"));
}

// REQ: OA-FLT-094, OA-FLT-068
#[test]
fn a_point_out_goes_from_sector_to_sector_and_is_answered_by_its_holder() {
    let mut s = session("pointout", Some(CONFIG), feed_owner(1, b"ZDC", b"32"));
    assert_eq!(s.result(2, "PO_REQUEST\t2"), refused(NO_AUTHORITY));
    assert_eq!(s.result(1, "PO_REQUEST\t2"), "ACCEPTED");
    let open: Vec<_> = oa_flight::po_open(regional_pointouts(&s.engine))
        .copied()
        .collect();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].from, fed(b"ZDC", b"32"));
    assert_eq!(open[0].to, fed(b"ZDC", b"34"));
    assert_eq!(s.result(2, "PO_APPROVE\t2"), "ACCEPTED");
    assert!(s.last_record().contains("position\tPOSB\nsector\tZDC34\n"));
    assert_eq!(s.result(1, "PO_REQUEST\t2"), "ACCEPTED");
    assert_eq!(s.result(1, "PO_CANCEL\t2"), "ACCEPTED");
}

// REQ: OA-FLT-094
#[test]
fn a_sector_of_another_center_gives_no_position_authority() {
    let mut s = session("other", Some(CONFIG), feed_owner(1, b"ZNY", b"10"));
    for actor in [1, 2] {
        assert_eq!(s.result(actor, "ASSIGNED\t31000"), refused(NOT_OURS));
    }
    assert!(!s.last_record().contains("sector\t"));
}

// With no config the positions are the two fixed ones and a record says what it said.
// REQ: OA-FLT-094
#[test]
fn a_session_with_no_config_is_as_before() {
    let mut s = session("plain", None, row(1, 104, "FLIGHT\tOWNER\tSECTOR1"));
    assert_eq!(s.result(1, "ASSIGNED\t31000"), "ACCEPTED");
    let record = s.last_record();
    assert!(!record.contains("position\t"), "{record}");
    s.feed(b"ZDC", b"32");
    assert_eq!(s.result(1, "ASSIGNED\t33000"), refused(NO_AUTHORITY));
}

// Replayed from its input log into a session of the same config, the entries are taken and refused
// as they were: the chains end alike, and the chain's records carry every result and sector.
// REQ: OA-FLT-094, OA-REG-136
#[test]
fn a_replay_of_entries_by_real_sectors_ends_the_same_chain() {
    let mut live = session("live", Some(CONFIG), feed_owner(1, b"ZDC", b"32"));
    assert_eq!(live.result(2, "ASSIGNED\t31000"), refused(NO_AUTHORITY));
    assert_eq!(live.result(1, "HO_OFFER\t2"), "ACCEPTED");
    assert_eq!(live.result(2, "HO_ACCEPT\t2"), "ACCEPTED");
    assert_eq!(live.result(2, "HO_TAKE\t2"), "ACCEPTED");
    assert_eq!(live.result(2, "ASSIGNED\t31000"), "ACCEPTED");
    let (mut back, log) = engine("back", Some(CONFIG));
    let adaptation = regional_adaptation_sha256(&back);
    let mut writer = InputLogWriter::new(Vec::new(), adaptation, 100, 1 << 24).expect("log");
    for input in &live.inputs {
        writer.append(input).expect("append");
    }
    replay_log(&mut back, writer.sink()).expect("replay");
    assert_eq!(
        regional_entry_checkpoint(&back),
        regional_entry_checkpoint(&live.engine)
    );
    let _ = std::fs::remove_file(log);
}

/// The config of the sector tests, not written for these: POS1 has ZAU25 and ZAU26, POS2 has ZAU27
/// and POS3 none. The sectors are numbered 1 to 3 in that order.
const THREE: &str = "# three sectors, three positions\nsector ZAU25\nsector ZAU26\nsector ZAU27\n\
    position POS1\nposition POS2\nposition POS3\n\n\
    assign ZAU25 POS1\nassign ZAU26 POS1\nassign ZAU27 POS2\n";

const CAROL: [u8; 8] = *b"CAROL\0\0\0";

/// Two aircraft head on, well north of the flight, in the report of `second` (0 or 1).
fn head_on(at: i64, second: usize) -> ReceiptBatch {
    let mut batch = cutoff(at, Vec::new());
    for (n, (address, lon, speed)) in [
        (0xabc201u32, [-870000000i64, -869988000], 100000),
        (0xabc202, [-869900000, -869912000], -100000),
    ]
    .into_iter()
    .enumerate()
    {
        let t = at * SECOND;
        let line = format!(
            "v1\t{t}\t{t}\t{}\tSURVEILLANCE\t{:032X}\t{address:06X}\tZAU1\tPOS\t420000000\t{}\t10000\t{speed}\t0\t0",
            sequence(at) + 2 + n as u64,
            0,
            lon[second],
        );
        batch
            .events
            .push(parse_event_line(&line).expect("position"));
    }
    batch
}

// Derivation: POS3 has no sector until ZAU25, which owns the flight, is moved to it; from then it
// is POS3 that drops the data block, enters an altitude, is briefed about, and whose point-out,
// asked before the move by POS1, ends on the chain under unit 3. A conflict alert is anyone's, and
// is suppressed by principal 3.
// REQ: OA-FLT-094
#[test]
fn a_third_position_acts_and_every_record_of_it_is_taken() {
    let mut s = session("third", Some(THREE), feed_owner(1, b"ZAU", b"25"));
    let carol = ControllerRegistry::new([7; 32], vec![CAROL]);
    regional_enable_signin(&mut s.engine, &carol).expect("sign-in");
    let sign_in = SignInCommand {
        principal: 3,
        time_ns: s.second * SECOND,
        request: SignInRequest::SignIn {
            controller: CAROL,
            restore: None,
        },
    };
    regional_signin(&mut s.engine, &sign_in).expect("signed in at position 3");

    let (preview, result) = s.enter(1, "PO_REQUEST\t3");
    assert_eq!(result, "ACCEPTED", "{preview}");
    let asked = s.second;
    let moved = SectorCommand {
        principal: 1,
        time_ns: s.second * SECOND,
        request: SectorRequest::Move {
            sectors: vec![*b"ZAU25\0\0\0"],
            to: *b"POS3\0\0\0\0",
            version: 1,
        },
    };
    regional_sector(&mut s.engine, &moved).expect("move");

    let entry = |principal, second| TrackCommand {
        principal,
        time_ns: second * SECOND,
        op: TrackOp::Suspend,
        address: ADDRESS,
        gufi: FLIGHT,
    };
    let refused_at = entry(1, s.second);
    let refusal = regional_track_entry(&mut s.engine, &refused_at).expect_err("not POS1's");
    assert!(
        refusal
            .reason
            .contains("another position owns the aircraft"),
        "{}",
        refusal.reason
    );
    regional_track_entry(&mut s.engine, &entry(3, s.second)).expect("POS3's track");

    assert_eq!(s.result(3, "ASSIGNED\t31000"), "ACCEPTED");
    let record = s.last_record();
    assert!(
        record.ends_with("position\tPOS3\nsector\tZAU25\ncontroller\tCAROL\n"),
        "{record}"
    );

    let facts = regional_relief_facts(&s.engine, 3, *b"DAVE\0\0\0\0", &s.frame.surveillance)
        .expect("relief facts");
    assert_eq!(facts.sectors_held, Some(vec![*b"ZAU25\0\0\0"]));
    assert_eq!(facts.staffing, [None, None, Some(CAROL)]);
    assert_eq!((facts.owned.len(), facts.pointouts.len()), (1, 1));

    for second in 0..2 {
        s.second += 1;
        s.run(head_on(s.second, second));
    }
    assert!(!s.frame.surveillance.ca_open.is_empty(), "a conflict alert");
    let chain = std::env::temp_dir().join(format!("oa-third-controls-{}", std::process::id()));
    let _ = std::fs::remove_file(&chain);
    let mut controls = AlertControlAudit {
        audit_log: chain.clone(),
        checkpoint: oa_audit_core::genesis(),
        registry: oa_regional_session::entry_audit::unit_registry(3).expect("registry"),
    };
    let suppress = AlertControlCommand {
        principal: 3,
        time_ns: u64::try_from(s.second * SECOND).unwrap(),
        reason: "CONTROLLER ENTRY".into(),
        role: None,
        request: AlertControlRequest::PairSuppress {
            addr_a: 0xabc201,
            addr_b: 0xabc202,
            duration_ns: 60 * SECOND,
        },
    };
    regional_alert_control(&mut s.engine, &mut controls, &suppress).expect("suppressed");
    let _ = std::fs::remove_file(&chain);

    let limit = asked + oa_flight::PO_TIMEOUT_MS / 1_000;
    while s.second + 1 < limit {
        s.second += 1;
        s.run(cutoff(s.second, Vec::new()));
    }
    assert_eq!(oa_flight::po_open(regional_pointouts(&s.engine)).count(), 1);
    s.second += 1;
    s.run(cutoff(s.second, Vec::new()));
    assert_eq!(oa_flight::po_open(regional_pointouts(&s.engine)).count(), 0);
    let record = s.last_record();
    assert!(record.contains("result\tEXPIRED\n"), "{record}");
    assert!(record.contains("unit\t3\n"), "{record}");
}

/// The name the config writes, as the engine holds a name.
fn name(text: &str) -> [u8; 8] {
    let mut name = [0; 8];
    name.iter_mut()
        .zip(text.bytes())
        .for_each(|(to, b)| *to = b);
    name
}

// Derivation: POS3 is signed in by CAROL and ZAU25 moved to it. A display is told the followed
// flight's owner, and its ownership line, as the config writes the feed's unit and sector. A marked
// emergency of the flight that the feed then gives to another facility is passed by voice by the
// position that had it, the third, and its controller.
// REQ: OA-FLT-094, OA-CA-099
#[test]
fn a_display_is_told_the_owner_the_line_and_who_passes_as_the_config_writes_them() {
    let mut s = session("told", Some(THREE), feed_owner(1, b"ZAU", b"25"));
    let carol = ControllerRegistry::new([7; 32], vec![CAROL]);
    regional_enable_signin(&mut s.engine, &carol).expect("sign-in");
    let sign_in = SignInCommand {
        principal: 3,
        time_ns: s.second * SECOND,
        request: SignInRequest::SignIn {
            controller: CAROL,
            restore: None,
        },
    };
    regional_signin(&mut s.engine, &sign_in).expect("signed in at position 3");
    let moved = SectorCommand {
        principal: 1,
        time_ns: s.second * SECOND,
        request: SectorRequest::Move {
            sectors: vec![name("ZAU25")],
            to: name("POS3"),
            version: 1,
        },
    };
    regional_sector(&mut s.engine, &moved).expect("move");
    let view = *s.frame.controller_views.first().expect("target view");
    regional_select(&mut s.engine, ADDRESS, view.generation, Some(view.identity)).expect("select");
    s.second += 1;
    s.run(cutoff(s.second, Vec::new()));

    let shown = s.engine.presentation_frame().expect("a presentation");
    let owner = shown
        .tracks
        .iter()
        .filter_map(|track| track.scope)
        .find(|scope| scope.held & dif::HELD_OWNER != 0)
        .map(|scope| scope.owner);
    assert_eq!(owner, Some(name("ZAU25")));
    let lines: Vec<_> = shown
        .overlays
        .iter()
        .filter(|o| o.kind == dif::OVERLAY_OWNERSHIP || o.kind == dif::OVERLAY_BASE_OWNERSHIP)
        .map(|o| o.other)
        .collect();
    assert_eq!(lines, [name("ZAU25")]);

    let chain = std::env::temp_dir().join(format!("oa-told-controls-{}", std::process::id()));
    let _ = std::fs::remove_file(&chain);
    let mut controls = AlertControlAudit {
        audit_log: chain.clone(),
        checkpoint: oa_audit_core::genesis(),
        registry: oa_regional_session::entry_audit::unit_registry(3).expect("registry"),
    };
    let mark = AlertControlCommand {
        principal: 3,
        time_ns: u64::try_from(s.second * SECOND).unwrap(),
        reason: "CONTROLLER ENTRY".into(),
        role: None,
        request: AlertControlRequest::EmergencyMark { key: ADDRESS },
    };
    regional_alert_control(&mut s.engine, &mut controls, &mark).expect("marked");
    let _ = std::fs::remove_file(&chain);
    s.second += 1;
    s.run(cutoff(s.second, Vec::new()));
    s.feed(b"ZMP", b"11");
    s.second += 1;
    s.run(cutoff(s.second, Vec::new()));
    let shown = s.engine.presentation_frame().expect("a presentation");
    let said: Vec<&str> = shown.statuses.iter().map(|row| row.text.as_str()).collect();
    let passer = "ZMP11: POS3 CAROL PASS";
    assert!(said.iter().any(|text| text.contains(passer)), "{said:#?}");
}

/// The positions and the sectors the newest frame tells a display, each in the order it has them.
type Told = (Vec<(i32, [u8; 8])>, Vec<(i32, [u8; 8], [u8; 8])>);

fn told(s: &Session) -> Told {
    let shown = s.engine.presentation_frame().expect("a presentation");
    let of = |kind: u8| shown.overlays.iter().filter(move |o| o.kind == kind);
    (
        of(dif::OVERLAY_POSITION).map(|o| (o.a, o.id)).collect(),
        of(dif::OVERLAY_SECTOR)
            .map(|o| (o.a, o.id, o.other))
            .collect(),
    )
}

// A display is told the config's positions and sectors by the numbers an entry names them with, and
// a sector moved has its new holder at the next frame. Without a config it is told neither.
// REQ: OA-DIF-066
#[test]
fn a_display_is_told_the_positions_and_who_holds_each_sector() {
    let mut s = session("list", Some(THREE), feed_owner(1, b"ZAU", b"25"));
    let (positions, sectors) = told(&s);
    assert_eq!(
        positions,
        [(1, name("POS1")), (2, name("POS2")), (3, name("POS3"))]
    );
    let held = |third: &str| {
        [
            (1, name("ZAU25"), name("POS1")),
            (2, name("ZAU26"), name("POS1")),
            (3, name("ZAU27"), name(third)),
        ]
    };
    assert_eq!(sectors, held("POS2"));
    let moved = SectorCommand {
        principal: 1,
        time_ns: s.second * SECOND,
        request: SectorRequest::Move {
            sectors: vec![name("ZAU27")],
            to: name("POS3"),
            version: 1,
        },
    };
    regional_sector(&mut s.engine, &moved).expect("move");
    s.second += 1;
    s.run(cutoff(s.second, Vec::new()));
    assert_eq!(told(&s).1, held("POS3"));

    let plain = session("list-plain", None, row(1, 104, "FLIGHT\tOWNER\tSECTOR1"));
    assert_eq!(told(&plain), (Vec::new(), Vec::new()));
}
