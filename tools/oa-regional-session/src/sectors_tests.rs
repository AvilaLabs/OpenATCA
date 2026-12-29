//! The sectors on the session: the config file, the class of every flight, the plan, the order of
//! refusals, the audit record before the effect, undo and the log form.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::alert_control::AlertControlAudit;
use crate::input_log::{encode_input, LogInput};
use crate::sectors::{
    idents_text, parse_config, parse_name, FlightFact, HandoffFact, OwnerFact, SectorCommand,
    SectorReceipt, SectorRefusal, SectorRequest, SectorSession, MAX_CONFIG_BYTES, NOT_CONFIGURED,
};
use oa_flight::key_gufi;
use oa_sector_plan::{PositionId, SectorId, MAX_FLIGHTS};

const S: i64 = 1_000_000_000;
const REGISTRY: &[u8] = b"OACERT-LOCAL-PRINCIPALS-V1\n1\toperate\n2\tmonitor\n";
const CONFIG: &str = "# three sectors, three positions\nsector ZAU25\nsector ZAU26\nsector ZAU27\n\
    position POS1\nposition POS2\nposition POS3\n\n\
    assign ZAU25 POS1\nassign ZAU26 POS1\nassign ZAU27 POS2\n";

/// The family's run on the chain itself; what the chain did not take is another file's concern.
fn run(
    session: &mut Option<Box<SectorSession>>,
    clock_ns: Option<i64>,
    facts: &[FlightFact],
    audit: &mut AlertControlAudit,
    cmd: &SectorCommand,
) -> Result<SectorReceipt, SectorRefusal> {
    crate::sectors::run(session, clock_ns, facts, audit, cmd, &mut 0)
}

fn name(text: &str) -> [u8; 8] {
    parse_name(text).unwrap()
}

fn session() -> Option<Box<SectorSession>> {
    Some(SectorSession::new(&parse_config(CONFIG.as_bytes()).unwrap()).unwrap())
}

fn audit(tag: &str) -> AlertControlAudit {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("oa-sectors-{tag}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    AlertControlAudit {
        audit_log: dir.join("entry.audit"),
        checkpoint: oa_audit_core::genesis(),
        registry: oa_audit_core::parse_principal_registry(REGISTRY).unwrap(),
    }
}

fn fact(n: u128, ident: &str, owner: OwnerFact, handoff: HandoffFact) -> FlightFact {
    FlightFact {
        key: key_gufi(n),
        ident: name(ident),
        owner,
        handoff,
        callsign: name(ident),
        code: 0,
        assigned: oa_flight::Alt::default(),
        ended: false,
    }
}

fn owned(sector: &str) -> OwnerFact {
    OwnerFact::Stated(name(sector))
}

fn mv(sectors: &[&str], to: &str, version: u64) -> SectorRequest {
    SectorRequest::Move {
        sectors: sectors.iter().map(|s| name(s)).collect(),
        to: name(to),
        version,
    }
}

fn cmd(time_s: i64, request: SectorRequest) -> SectorCommand {
    SectorCommand {
        principal: 1,
        time_ns: time_s * S,
        request,
    }
}

/// Ten flights, one of each kind the session tells apart.
fn ten() -> Vec<FlightFact> {
    use HandoffFact::{Doubtful, None as NoHandoff, Open};
    vec![
        fact(0, "F0", owned("ZAU25"), NoHandoff),
        fact(1, "F1", owned("ZAU26"), NoHandoff),
        fact(2, "F2", owned("OTHER"), NoHandoff),
        fact(3, "F3", OwnerFact::Unstated, NoHandoff),
        fact(4, "F4", OwnerFact::Doubtful, NoHandoff),
        fact(5, "F5", owned("ZAU25"), Open { to: name("ZAU27") }),
        fact(6, "F6", owned("ZAU26"), Open { to: name("ZAU27") }),
        fact(7, "F7", owned("ZAU27"), Open { to: name("ZAU25") }),
        fact(8, "F8", owned("ZAU26"), Doubtful),
        fact(9, "F9", owned("ZAU26"), Open { to: name("FAR1") }),
    ]
}

// Derivation: the words are the ones a controller reads, one per fault, each with its line number:
// the sixth line of the file repeats the sector on the fifth. A file of exactly 65,536 bytes is
// read and one byte more is refused.
// REQ: OA-FLT-063
#[test]
fn the_config_file_is_read_strictly_and_every_fault_names_its_line() {
    let good = parse_config(CONFIG.as_bytes()).unwrap();
    let s = SectorSession::new(&good).unwrap();
    assert_eq!(s.version(), 1);
    assert_eq!(s.held_by(&name("POS1")), vec![name("ZAU25"), name("ZAU26")]);
    assert_eq!(s.held_by(&name("POS2")), vec![name("ZAU27")]);
    assert!(s.held_by(&name("POS3")).is_empty());
    assert!(s.has_position(&name("POS3")));
    assert!(!s.has_position(&name("POS4")));
    let bad = [
        (
            "sector A\nsector A\n",
            "sector config line 2: sector A is repeated; name each sector once",
        ),
        (
            "position P\nposition P\n",
            "sector config line 2: position P is repeated; name each position once",
        ),
        (
            "sector A\nposition P\nassign A P\nassign A P\n",
            "sector config line 4: sector A is assigned twice; assign each sector once",
        ),
        (
            "assign A P\n",
            "sector config line 1: sector A is not declared; declare it first",
        ),
        (
            "sector A\nassign A P\n",
            "sector config line 2: position P is not declared; declare it first",
        ),
        (
            "sector a\n",
            "sector config line 1: a is not one to eight capital letters or digits",
        ),
        (
            "sector A\nposition P\nassign A P\nsectors A\n",
            "sector config line 4: not sector NAME, position NAME or assign SECTOR POSITION",
        ),
        (
            "sector A B\n",
            "sector config line 1: not sector NAME, position NAME or assign SECTOR POSITION",
        ),
        (
            "\n\nSECTOR A\n",
            "sector config line 3: not sector NAME, position NAME or assign SECTOR POSITION",
        ),
        (
            "position P\n",
            "sector config names no sector; add one and start again",
        ),
        (
            "sector A\n",
            "sector config names no position; add one and start again",
        ),
    ];
    for (text, reason) in bad {
        assert_eq!(parse_config(text.as_bytes()).unwrap_err(), reason, "{text}");
    }
    // A sector left without a position is the library's refusal, in its words.
    let unassigned = parse_config(b"sector A\nsector B\nposition P\nassign A P\n").unwrap();
    assert_eq!(
        SectorSession::new(&unassigned).err().unwrap(),
        "sector config: a sector is left without a position; assign every sector"
    );
    // The limits: 128 sectors are read, the 129th is refused on its line.
    let many = |n: usize| {
        let mut text = String::from("position P\n");
        for i in 0..n {
            text.push_str(&format!("sector S{i}\n"));
        }
        text
    };
    assert!(parse_config(many(128).as_bytes()).is_ok());
    assert_eq!(
        parse_config(many(129).as_bytes()).unwrap_err(),
        "sector config line 130: more than 128 sectors; remove sectors"
    );
    let positions = |n: usize| {
        let mut text = String::from("sector S\n");
        for i in 0..n {
            text.push_str(&format!("position P{i}\n"));
        }
        text
    };
    assert!(parse_config(positions(128).as_bytes()).is_ok());
    assert_eq!(
        parse_config(positions(129).as_bytes()).unwrap_err(),
        "sector config line 130: more than 128 positions; remove positions"
    );
    let mut sized = b"sector A\nposition P\n".to_vec();
    sized.resize(MAX_CONFIG_BYTES, b'\n');
    assert!(parse_config(&sized).is_ok());
    sized.push(b'\n');
    assert_eq!(
        parse_config(&sized).unwrap_err(),
        "sector config is 65537 bytes, over the 65536 allowed; shorten the file and start again"
    );
    // The first line that is not UTF-8 is named; a later one does not change it.
    assert_eq!(
        parse_config(&[0xff]).unwrap_err(),
        "sector config line 1: not UTF-8; correct the file and start again"
    );
    assert_eq!(
        parse_config(b"# note\nsector A\nposition \xC0\xAF\nsector \xFF\n").unwrap_err(),
        "sector config line 3: not UTF-8; correct the file and start again"
    );
}

// Derivation: moving ZAU25 to POS2 leaves ZAU26 with POS1 and ZAU27 with POS2. F0 owns ZAU25 for
// POS1, so it now belongs to POS2; F1 keeps POS1; F2 is owned outside, F3 has no owner, F4 and F8
// are doubtful; F5 is offered from ZAU25 (POS1, moved) to ZAU27 (POS2 holds it): the sender no
// longer holds it, so it needs action; F6 from ZAU26 to ZAU27 is kept; F7 from ZAU27 (POS2) to ZAU25
// (POS1 held it, POS2 holds it now) needs action on the receiving side; F9 goes to a sector that
// is not registered, so it is outside. Given 5 (F0, F1, F5, F6, F7), outside 2, no owner 1, doubtful
// 2, and 5 + 2 + 1 + 2 = 10 flights held.
// REQ: OA-FLT-063
#[test]
fn the_plan_counts_each_flight_once_and_names_what_changed_for_the_controllers() {
    let s = session().unwrap();
    let facts = ten();
    let summary = s.plan_of(&mv(&["ZAU25"], "POS2", 1), &facts).unwrap();
    assert_eq!(summary.held, 10);
    assert_eq!(summary.given, 5);
    assert_eq!(summary.outside, 2);
    assert_eq!(summary.no_owner, 1);
    assert_eq!(summary.doubtful, 2);
    assert_eq!(
        summary.given + summary.outside + summary.no_owner + summary.doubtful,
        summary.held
    );
    assert_eq!(summary.now_belong, vec![(name("POS2"), 1)]);
    assert_eq!(summary.owners_needing_action, 0);
    assert_eq!(summary.handoffs_retained, 1);
    assert_eq!(summary.handoffs_needs_action, 2);
    assert_eq!(summary.needs_action, vec![name("F5"), name("F7")]);
    assert_eq!(
        summary.lines(),
        [
            "FLIGHTS 10 GIVEN 5 OUTSIDE 2 NO OWNER 1 DOUBTFUL 2",
            "NOW POS2 1",
            "HANDOFFS KEPT 1 NEED ACTION 2",
            "NEEDS ACTION F5 F7",
        ]
    );
    // A plan changes nothing: the version and the assignment are the ones before.
    assert_eq!(s.version(), 1);
    assert_eq!(s.held_by(&name("POS1")), vec![name("ZAU25"), name("ZAU26")]);
    // The same facts in the same order give the same lists, however often it is asked.
    assert_eq!(
        summary,
        s.plan_of(&mv(&["ZAU25"], "POS2", 1), &facts).unwrap()
    );
}

// Derivation: moving both of POS1's sectors to POS3 leaves POS1 with none. F0 and F1 transfer (2
// to POS3). A flight owned by POS1 through a sector it never held is not a case here, so the owner
// flags stay 0; F6 (ZAU26 to ZAU27) now has a sender that moved and needs action, F5 and F7 as well.
// REQ: OA-FLT-063
#[test]
fn a_move_of_two_sectors_and_an_undo_are_one_change_each() {
    let mut a = audit("undo");
    let mut session = session();
    let facts = ten();
    let first = run(
        &mut session,
        None,
        &facts,
        &mut a,
        &cmd(10, mv(&["ZAU25", "ZAU26"], "POS3", 1)),
    )
    .unwrap();
    assert_eq!(first.version, 2);
    assert_eq!(first.audit_sequence, 1);
    assert_eq!(first.summary.now_belong, vec![(name("POS3"), 2)]);
    assert_eq!(first.summary.handoffs_needs_action, 3);
    assert_eq!(first.summary.handoffs_retained, 0);
    assert_eq!(
        first.summary.needs_action,
        vec![name("F5"), name("F6"), name("F7")]
    );
    let live = session.as_deref().unwrap();
    assert_eq!(
        live.held_by(&name("POS3")),
        vec![name("ZAU25"), name("ZAU26")]
    );
    assert!(live.held_by(&name("POS1")).is_empty());
    // Undo is a change of its own, at the version the console saw.
    let undone = run(
        &mut session,
        None,
        &facts,
        &mut a,
        &cmd(11, SectorRequest::Undo { version: 2 }),
    )
    .unwrap();
    assert_eq!(undone.version, 3);
    assert_eq!(undone.audit_sequence, 2);
    let live = session.as_deref().unwrap();
    assert_eq!(
        live.held_by(&name("POS1")),
        vec![name("ZAU25"), name("ZAU26")]
    );
    assert!(live.held_by(&name("POS3")).is_empty());
    // The facts here carry the owner as the source states it, never changed by a move, so the
    // flights of POS3's two sectors are given back.
    assert_eq!(undone.summary.now_belong, vec![(name("POS1"), 2)]);
    assert_eq!(a.checkpoint.count, 2);
}

// REQ: OA-FLT-063
#[test]
fn an_undo_with_nothing_before_it_and_a_stale_version_are_refused_and_audited() {
    let mut a = audit("stale");
    let mut session = session();
    let facts = ten();
    let nothing = run(
        &mut session,
        None,
        &facts,
        &mut a,
        &cmd(10, SectorRequest::Undo { version: 1 }),
    )
    .unwrap_err();
    assert_eq!(
        nothing.reason,
        "there is no earlier assignment to return to"
    );
    assert!(nothing.audited);
    run(
        &mut session,
        None,
        &facts,
        &mut a,
        &cmd(11, mv(&["ZAU27"], "POS1", 1)),
    )
    .unwrap();
    // The console saw version 1 and the sectors are at 2 now.
    let stale = run(
        &mut session,
        None,
        &facts,
        &mut a,
        &cmd(12, mv(&["ZAU27"], "POS2", 1)),
    )
    .unwrap_err();
    assert_eq!(
        stale.reason,
        "the sectors have changed since the version given; enter SECTORS and try again"
    );
    assert!(stale.audited);
    let stale_undo = run(
        &mut session,
        None,
        &facts,
        &mut a,
        &cmd(13, SectorRequest::Undo { version: 1 }),
    )
    .unwrap_err();
    assert_eq!(
        stale_undo.reason,
        "the sectors have changed since the version given; enter SECTORS and try again"
    );
    assert_eq!(session.as_deref().unwrap().version(), 2);
    assert_eq!(a.checkpoint.count, 4);
}

// REQ: OA-FLT-063
#[test]
fn a_repeated_an_unknown_sector_and_an_unknown_position_are_refused_by_name() {
    let mut a = audit("names");
    let mut session = session();
    let facts = ten();
    let mut go = |request: SectorRequest| {
        run(&mut session, None, &facts, &mut a, &cmd(10, request))
            .unwrap_err()
            .reason
    };
    assert_eq!(
        go(mv(&["ZAU25", "ZAU26", "ZAU25"], "POS2", 1)),
        "sector ZAU25 is named twice; name each sector once"
    );
    assert_eq!(
        go(mv(&["ZAU99"], "POS2", 1)),
        "sector ZAU99 is not registered; use a registered sector"
    );
    assert_eq!(
        go(mv(&["ZAU25"], "POS9", 1)),
        "the position is not registered; use a registered position"
    );
    assert_eq!(session.as_deref().unwrap().version(), 1);
    assert_eq!(a.checkpoint.count, 3);
}

// Derivation: 4,096 flights held is the library's limit and is taken; 4,097 is refused with both
// numbers and nothing is cut. Every flight here is owned by ZAU26, which does not move.
// REQ: OA-FLT-063
#[test]
fn a_full_flight_table_is_taken_and_one_more_is_refused_with_both_numbers() {
    let s = session().unwrap();
    let many = |n: usize| -> Vec<FlightFact> {
        (0..n)
            .map(|i| fact(i as u128 + 1, "F", owned("ZAU26"), HandoffFact::None))
            .collect()
    };
    let at_limit = s
        .plan_of(&mv(&["ZAU25"], "POS2", 1), &many(MAX_FLIGHTS))
        .unwrap();
    assert_eq!((at_limit.held, at_limit.given), (4096, 4096));
    assert!(at_limit.now_belong.is_empty());
    assert_eq!(
        s.plan_of(&mv(&["ZAU25"], "POS2", 1), &many(MAX_FLIGHTS + 1))
            .unwrap_err(),
        "the flight table holds 4097 flights, over the 4096 a sector change takes; REPORT TO TECHNICIAN"
    );
}

// REQ: OA-FLT-063
#[test]
fn every_refusal_before_the_plan_is_in_its_order_and_audited_only_when_it_can_be() {
    let mut a = audit("order");
    let facts = ten();
    let mut none: Option<Box<SectorSession>> = None;
    let r = run(
        &mut none,
        None,
        &facts,
        &mut a,
        &cmd(10, mv(&["ZAU25"], "POS2", 1)),
    )
    .unwrap_err();
    assert_eq!(
        r.reason,
        "sectors not configured; start with a sector config"
    );
    assert_eq!(r.reason, NOT_CONFIGURED);
    assert!(r.audited);
    assert!(none.is_none(), "nothing is reserved without a config");
    let mut session = session();
    let mut go =
        |c: SectorCommand, clock: Option<i64>| run(&mut session, clock, &facts, &mut a, &c);
    let mut zero = cmd(10, SectorRequest::Undo { version: 1 });
    zero.principal = 0;
    assert_eq!(
        go(zero, None).unwrap_err().reason,
        "audit principal and timestamp must be positive; REPORT TO TECHNICIAN"
    );
    let mut no_time = cmd(10, SectorRequest::Undo { version: 1 });
    no_time.time_ns = 0;
    assert_eq!(
        go(no_time, None).unwrap_err().reason,
        "audit principal and timestamp must be positive; REPORT TO TECHNICIAN"
    );
    let mut monitor = cmd(10, SectorRequest::Undo { version: 1 });
    monitor.principal = 2;
    let refused = go(monitor, None).unwrap_err();
    assert!(refused.reason.starts_with("sector principal refused"));
    assert!(!refused.audited);
    // Dated 9 s against a clock of 10 s is refused; 10 s is taken.
    let early = go(cmd(9, mv(&["ZAU27"], "POS1", 1)), Some(10 * S)).unwrap_err();
    assert_eq!(
        early.reason,
        "the command is dated before the session clock; REPORT TO TECHNICIAN"
    );
    assert!(early.audited);
    assert!(go(cmd(10, mv(&["ZAU27"], "POS1", 1)), Some(10 * S)).is_ok());
}

// REQ: OA-FLT-063
#[test]
fn needs_action_handoffs_stay_listed_until_the_handoff_ends_and_never_by_time() {
    let mut a = audit("watch");
    let mut session = session();
    let facts = ten();
    run(
        &mut session,
        None,
        &facts,
        &mut a,
        &cmd(10, mv(&["ZAU25"], "POS2", 1)),
    )
    .unwrap();
    let live = session.as_deref().unwrap();
    let still_open = |open: &[(u128, &str)]| {
        let open: Vec<(u128, SectorId)> = open.iter().map(|(n, to)| (*n, name(to))).collect();
        move |k: &oa_flight::FlightKey| open.iter().find(|(n, _)| *n == k.gufi).map(|(_, to)| *to)
    };
    assert_eq!(
        live.needs_action(&still_open(&[(5, "ZAU27"), (7, "ZAU25")])),
        vec![name("F5"), name("F7")]
    );
    // F5's handoff ended (the flight has none now) and F7's goes to another sector now.
    assert!(live.needs_action(&still_open(&[(7, "ZAU26")])).is_empty());
    assert!(live.needs_action(&still_open(&[])).is_empty());
    // The listing names them first, then each sector with its position and the version.
    let (head, lines) = live.list(&still_open(&[(5, "ZAU27"), (7, "ZAU25")]));
    assert_eq!(head, "SECTORS V2 3");
    assert_eq!(
        lines,
        [
            "NEEDS ACTION F5 F7",
            "ZAU25 POS2 V2",
            "ZAU26 POS1 V2",
            "ZAU27 POS2 V2"
        ]
    );
    // A later accepted change judges the handoffs again and replaces the list: ZAU27 stays with
    // POS2, so both ends of F5 and F7 hold their sectors.
    run(
        &mut session,
        None,
        &facts,
        &mut a,
        &cmd(11, mv(&["ZAU27"], "POS2", 2)),
    )
    .unwrap();
    let live = session.as_deref().unwrap();
    assert!(live
        .needs_action(&still_open(&[(5, "ZAU27"), (7, "ZAU25")]))
        .is_empty());
}

// Derivation: up to three idents are named, then `+` and how many are left.
// REQ: OA-FLT-063
#[test]
fn idents_are_named_up_to_three_then_counted() {
    let id = |n: usize| name(&format!("A{n}"));
    assert_eq!(idents_text(&[]), None);
    assert_eq!(idents_text(&[id(1)]).unwrap(), "A1");
    assert_eq!(idents_text(&[id(1), id(2), id(3)]).unwrap(), "A1 A2 A3");
    assert_eq!(
        idents_text(&[id(1), id(2), id(3), id(4)]).unwrap(),
        "A1 A2 A3 +1"
    );
    assert_eq!(
        idents_text(&(1..=10).map(id).collect::<Vec<_>>()).unwrap(),
        "A1 A2 A3 +7"
    );
}

// Derivation: tag 26, then the principal (8 bytes), the time (8) and the request tag (1). A move
// carries a version (8), the position (8), a count (2) and each sector (8), so a move of two is
// 8 + 8 + 1 + 8 + 8 + 2 + 16 = 51 bytes; an undo is 8 + 8 + 1 + 8 = 25; a scope is 8 + 8 + 1 + 8 = 25, a scope of none 17 and a config 17 + 32 = 49.
// REQ: OA-FLT-063
#[test]
fn a_sector_command_has_its_exact_bytes_and_round_trips_in_every_form() {
    let mv2 = LogInput::Sector(SectorCommand {
        principal: 7,
        time_ns: 1000,
        request: mv(&["ZAU25", "ZAU26"], "POS2", 9),
    });
    let (kind, body) = encode_input(&mv2).unwrap();
    assert_eq!(kind, 26);
    assert_eq!(body.len(), 51);
    assert_eq!(&body[..8], &7u64.to_le_bytes());
    assert_eq!(&body[8..16], &1000i64.to_le_bytes());
    assert_eq!(body[16], 0);
    assert_eq!(&body[17..25], &9u64.to_le_bytes());
    assert_eq!(&body[25..33], &name("POS2"));
    assert_eq!(&body[33..35], &2u16.to_le_bytes());
    assert_eq!(&body[35..43], &name("ZAU25"));
    assert_eq!(&body[43..51], &name("ZAU26"));
    let undo = LogInput::Sector(SectorCommand {
        principal: u64::MAX,
        time_ns: i64::MAX,
        request: SectorRequest::Undo { version: u64::MAX },
    });
    let (kind, body) = encode_input(&undo).unwrap();
    assert_eq!((kind, body.len(), body[16]), (26, 25, 1));
    let scope = LogInput::Sector(SectorCommand {
        principal: 1,
        time_ns: 0,
        request: SectorRequest::Scope {
            position: Some(name("POS1")),
        },
    });
    let (kind, body) = encode_input(&scope).unwrap();
    assert_eq!((kind, body.len(), body[16]), (26, 25, 2));
    let no_scope = LogInput::Sector(SectorCommand {
        principal: 2,
        time_ns: 5,
        request: SectorRequest::Scope { position: None },
    });
    let (kind, body) = encode_input(&no_scope).unwrap();
    assert_eq!((kind, body.len(), body[16]), (26, 17, 3));
    let config = LogInput::Sector(SectorCommand {
        principal: 0,
        time_ns: 0,
        request: SectorRequest::Config { sha256: [7; 32] },
    });
    let (kind, body) = encode_input(&config).unwrap();
    assert_eq!((kind, body.len(), body[16]), (26, 49, 4));
    assert_eq!(&body[17..], &[7u8; 32]);
    let empty = LogInput::Sector(SectorCommand {
        principal: 1,
        time_ns: -1,
        request: mv(&[], "P", 0),
    });
    let max: Vec<String> = (0..128).map(|i| format!("S{i}")).collect();
    let max_refs: Vec<&str> = max.iter().map(String::as_str).collect();
    let full = LogInput::Sector(SectorCommand {
        principal: 1,
        time_ns: 1,
        request: mv(&max_refs, "P", 0),
    });
    let all = [mv2, undo, scope, no_scope, config, empty, full];
    let adaptation = [4u8; 32];
    let mut writer =
        crate::input_log::InputLogWriter::new(Vec::new(), adaptation, 100, 1 << 20).unwrap();
    for input in &all {
        writer.append(input).unwrap();
    }
    let bytes = writer.into_inner();
    let mut reader = crate::input_log::LogReader::new(&bytes, &adaptation).unwrap();
    for (index, input) in all.iter().enumerate() {
        let (_, decoded) = reader.next_record().unwrap().unwrap();
        assert_eq!(&decoded, input, "record {index}");
    }
    assert!(reader.next_record().unwrap().is_none());
}

// Derivation: the request tag is byte 16 of the body, and 5 is the first tag that names nothing. A
// move that says 129 sectors is over the limit of 128 and is refused before its sectors are read;
// a body one byte short or one byte long is refused; so is a move whose count says more than is
// there.
// REQ: OA-FLT-063
#[test]
fn a_malformed_sector_record_is_refused_by_name() {
    let good = LogInput::Sector(SectorCommand {
        principal: 1,
        time_ns: 1,
        request: mv(&["ZAU25"], "POS2", 3),
    });
    let (_, body) = encode_input(&good).unwrap();
    let decode = |bytes: &[u8]| crate::input_log::decode_input(26, bytes);
    assert_eq!(decode(&body).unwrap(), good);
    let mut bad = body.clone();
    bad[16] = 5;
    assert!(decode(&bad).is_err());
    let mut over = body.clone();
    over[33..35].copy_from_slice(&129u16.to_le_bytes());
    assert!(decode(&over).is_err());
    let mut max_count = body.clone();
    max_count[33..35].copy_from_slice(&128u16.to_le_bytes());
    assert!(decode(&max_count).is_err(), "128 sectors named, one given");
    assert!(decode(&body[..body.len() - 1]).is_err());
    let mut long = body.clone();
    long.push(0);
    assert!(decode(&long).is_err());
    // More than the limit cannot be written either.
    let max: Vec<String> = (0..129).map(|i| format!("S{i}")).collect();
    let max_refs: Vec<&str> = max.iter().map(String::as_str).collect();
    let too_many = LogInput::Sector(SectorCommand {
        principal: 1,
        time_ns: 1,
        request: mv(&max_refs, "P", 0),
    });
    assert!(encode_input(&too_many).is_err());
}

// REQ: OA-FLT-063
#[test]
fn the_position_names_are_typed_as_the_display_draws_a_unit() {
    let a: PositionId = name("A");
    assert_eq!(a, *b"A\0\0\0\0\0\0\0");
    assert!(parse_name("ABCDEFGH").is_ok());
    assert!(parse_name("ABCDEFGHI").is_err());
    assert!(parse_name("").is_err());
    assert!(parse_name("a").is_err());
    assert!(parse_name("A-1").is_err());
}

// REQ: OA-FLT-063, OA-DSP-128
#[test]
fn a_scope_is_set_cleared_and_never_kept_by_a_refused_setting() {
    let mut s = session().unwrap();
    assert_eq!(s.scope(), None);
    s.set_scope(Some(name("POS3"))).unwrap();
    assert_eq!(s.scope(), Some(name("POS3")));
    // A position that holds no sector is a scope that owns nothing, which is not no scope.
    assert!(s.held_by(&name("POS3")).is_empty());
    s.set_scope(Some(name("POS1"))).unwrap();
    assert_eq!(s.scope(), Some(name("POS1")));
    let refused = s.set_scope(Some(name("NOPE"))).unwrap_err();
    assert_eq!(
        refused,
        "NOPE is not a position in the sector config; use a position the config names"
    );
    assert_eq!(s.scope(), None, "a refused setting leaves no scope behind");
    s.set_scope(Some(name("POS2"))).unwrap();
    s.set_scope(None).unwrap();
    assert_eq!(s.scope(), None);
}

// Derivation: the digest is the SHA-256 of the file's bytes; a file with one more byte has another.
// REQ: OA-FLT-063
#[test]
fn the_config_digest_is_the_files_and_another_file_is_refused_by_both_digests() {
    let a = parse_config(CONFIG.as_bytes()).unwrap();
    let b = parse_config(format!("{CONFIG}\n").as_bytes()).unwrap();
    let sa = SectorSession::new(&a).unwrap();
    let sb = SectorSession::new(&b).unwrap();
    assert_eq!(sa.config_sha256(), oa_sha256::sha256(CONFIG.as_bytes()));
    assert!(sa.check_config(&sa.config_sha256()).is_ok());
    let error = sa.check_config(&sb.config_sha256()).unwrap_err();
    assert_eq!(
        error,
        format!(
            "sector config {} is not the one the log was written under, {}; start with the config the log was written under",
            oa_sha256::to_hex(&sa.config_sha256()),
            oa_sha256::to_hex(&sb.config_sha256())
        )
    );
}

/// A config of `n` sectors named SC000001 on, all held by POS1, and a second position POS2.
fn wide_config(n: usize) -> String {
    let mut text = String::from("position POS1\nposition POS2\n");
    for i in 1..=n {
        text.push_str(&format!("sector SC{i:06}\nassign SC{i:06} POS1\n"));
    }
    text
}

// Derivation: a move that waits for its record is checked at its own input and its record queued,
// and the plan is not changed; the second pass runs the same code against the plan as it then is
// and, building the record that was admitted, takes effect at the sequence the chain gave. A pass 2
// that finds the record different (here the move is dated otherwise) is refused and the plan stays,
// with its refusal queued behind the record.
// REQ: OA-REG-116, OA-FLT-063
#[test]
fn a_move_is_checked_and_queued_at_pass_one_and_takes_effect_only_at_pass_two() {
    use crate::entry_held::{Mode, Pass, Sink};
    use crate::entry_pending::PendingEntries;
    let mut a = audit("two-pass");
    let mut pending = PendingEntries::new();
    let mut live = session();
    let facts = ten();
    let command = cmd(10, mv(&["ZAU25"], "POS2", 1));
    let row = {
        let mut sink = Sink::new(
            &mut pending,
            Mode::Hold {
                ticket: 1,
                late: false,
            },
        );
        let ran =
            crate::sectors::run_with(&mut live, None, &facts, &mut a, &command, &mut sink).unwrap();
        assert_eq!(ran, Pass::Queued);
        sink.take_queued().expect("the record is queued")
    };
    assert_eq!(live.as_ref().unwrap().version(), 1, "the plan is as it was");
    assert_eq!(pending.outbox_len(), 1);
    // Another command in the same time is not the record that was admitted.
    let other = cmd(11, mv(&["ZAU25"], "POS2", 1));
    let mut sink = Sink::new(
        &mut pending,
        Mode::Second {
            row: Box::new(row.clone()),
            sequence: 4,
        },
    );
    let refused = crate::sectors::run_with(&mut live, None, &facts, &mut a, &other, &mut sink)
        .expect_err("a different record is refused");
    assert!(
        refused.audited && refused.reason.contains("changed"),
        "{refused:?}"
    );
    assert_eq!(live.as_ref().unwrap().version(), 1);
    assert_eq!(
        pending.outbox_len(),
        2,
        "its refusal is queued behind the record"
    );
    let mut sink = Sink::new(
        &mut pending,
        Mode::Second {
            row: Box::new(row),
            sequence: 4,
        },
    );
    let done =
        crate::sectors::run_with(&mut live, None, &facts, &mut a, &command, &mut sink).unwrap();
    let Pass::Done(receipt) = done else {
        unreachable!("pass 2 takes effect");
    };
    assert_eq!((receipt.version, receipt.audit_sequence), (2, 4));
}

// Derivation: the largest record the family writes is a move naming every one of the 128 sectors
// the library takes, each moved, which is about 5,500 bytes: more than a row's own storage and well
// inside what the chain takes (20,480). It is queued whole, which is why a record longer than a row
// is held in a box of its own, and it is not refused for its length.
// REQ: OA-REG-116
#[test]
fn the_largest_move_fits_the_outbox_whole() {
    use crate::entry_held::{Mode, Pass, Sink};
    use crate::entry_pending::{PendingEntries, ROW_DETAILS_MAX};
    let n = oa_sector_plan::MAX_SECTORS;
    let config = parse_config(wide_config(n).as_bytes()).unwrap();
    let mut live = Some(SectorSession::new(&config).unwrap());
    let names: Vec<String> = (1..=n).map(|i| format!("SC{i:06}")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let command = cmd(10, mv(&refs, "POS2", 1));
    let mut a = audit("largest");
    let mut pending = PendingEntries::new();
    let mut sink = Sink::new(
        &mut pending,
        Mode::Hold {
            ticket: 1,
            late: false,
        },
    );
    let ran =
        crate::sectors::run_with(&mut live, None, &ten(), &mut a, &command, &mut sink).unwrap();
    assert_eq!(ran, Pass::Queued);
    let row = sink.take_queued().unwrap();
    let longest = row.event().details_len;
    assert!(
        usize::from(longest) > ROW_DETAILS_MAX
            && usize::from(longest) <= oa_audit_core::DETAILS_CAPACITY,
        "{longest} bytes"
    );
    // The refusal of the same command (the longest reason) fits too.
    let event = crate::sectors::refusal_event(&a, &command, &"x".repeat(400)).unwrap();
    assert!(crate::entry_pending::Queued::from_event(&event, None, None).is_ok());
}
