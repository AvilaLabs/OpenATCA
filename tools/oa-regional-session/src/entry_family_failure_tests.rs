//! What a command of each family does when its record cannot be written: it does not take effect,
//! it says why, and the failed record is counted against the chain (OA-AUDIT-004). The alert
//! controls and the sectors have their own (`alert_control_tests.rs`, `sector_failures.rs`).
//!
//! In a session that defers its records, every family counts a lost record in the one table, whether
//! the outbox had no room for it or the flush did not write it (OA-AUDIT-018).

#![allow(clippy::unwrap_used)]

use crate::alert_control::AlertControlAudit;
use crate::entry_held::{Mode, Sink};
use crate::entry_pending::{PendingEntries, Queued, MAX_OUTBOX};

const S: i64 = 1_000_000_000;

/// A chain in a directory that does not exist, so no record can be appended.
fn unwritable(name: &str) -> AlertControlAudit {
    let dir = std::env::temp_dir().join(format!("oa-family-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    AlertControlAudit {
        audit_log: dir.join("entry.audit"),
        checkpoint: oa_audit_core::genesis(),
        registry: crate::entry_audit::local_unit_registry().unwrap(),
    }
}

/// The refusal says the append failed and is not on the chain, and the chain counts what it lost.
fn assert_lost(audit: &AlertControlAudit, reason: &str, audited: bool, words: &str, lost: u64) {
    assert!(reason.contains(words), "{reason}");
    assert!(reason.ends_with("REPORT TO TECHNICIAN"), "{reason}");
    assert!(!audited, "{reason}");
    assert_eq!(audit.checkpoint, oa_audit_core::genesis());
    assert_eq!(crate::entry_audit::chain_gap(&audit.audit_log).1, lost);
}

// Derivation: each command below is one its family would take (its outcome is worked out by the
// caller and is Ok, or its table allows it), so only the record can stop it. The record cannot be
// appended, so no receipt comes back for a caller to apply, and the tables of the holds and the
// positions are as they were: the hold has version 0 (none) and nobody holds unit 1.
// REQ: OA-AUDIT-004, OA-FLT-061, OA-FLT-066, OA-DSP-133, OA-DSP-136, OA-TRK-455
#[test]
fn a_command_of_any_family_whose_record_cannot_be_appended_does_not_take_effect() {
    let mut count = 0;
    let mut audit = unwritable("view");
    let refusal = crate::liveview::run(
        Ok(crate::liveview::Resolved {
            range_nm: Some(60.0),
            centre: None,
            profile: None,
        }),
        None,
        &mut audit,
        &crate::liveview::ViewCommand {
            principal: 1,
            time_ns: 10 * S,
            request: crate::liveview::ViewRequest::Range { nm: 60 },
        },
        &mut count,
    )
    .unwrap_err();
    assert_lost(&audit, &refusal.reason, refusal.audited, "audit append", 1);

    let mut audit = unwritable("sua");
    let refusal = crate::sua::run(
        Ok(crate::sua::SuaStatus::Active),
        None,
        &mut audit,
        &crate::sua::SuaCommand {
            principal: 1,
            time_ns: 10 * S,
            request: crate::sua::SuaRequest {
                id: crate::sua::parse_id("R-3401A").unwrap(),
                status: crate::sua::SuaStatus::Inactive,
            },
        },
        &mut count,
    )
    .unwrap_err();
    assert_lost(&audit, &refusal.reason, refusal.audited, "audit append", 1);

    let mut audit = unwritable("track");
    let refusal = crate::track_control::run(
        Ok(()),
        None,
        &mut audit,
        &crate::track_control::TrackCommand {
            principal: 1,
            time_ns: 10 * S,
            op: crate::track_control::TrackOp::Suspend,
            address: 0xA0_0001,
            gufi: 1,
        },
        &mut count,
    )
    .unwrap_err();
    assert_lost(&audit, &refusal.reason, refusal.audited, "audit append", 1);

    let mut audit = unwritable("hold");
    let config = oa_hold::Config {
        efc_warn_ns: 600 * S,
        max_efc_ahead_ns: 7200 * S,
    };
    let mut holds = Some(crate::holds::HoldSession::new(config).unwrap());
    let flight = oa_flight::key_gufi(1);
    let refusal = crate::holds::run(
        &mut holds,
        None,
        &|_| Some(*b"ABC101\0\0"),
        &mut audit,
        &crate::holds::HoldCommand {
            principal: 1,
            time_ns: 10 * S,
            request: crate::holds::HoldRequest::Enter {
                flight,
                fields: crate::holds::HoldFields {
                    fix: *b"KUBBS\0\0\0",
                    course_deg: 270,
                    turn: oa_hold::Turn::Right,
                    leg: oa_hold::Leg::TimeS(60),
                    altitude_ft: Some(5000),
                    efc: oa_hold::Efc::NotStated,
                },
            },
        },
        &mut count,
    )
    .unwrap_err();
    assert_lost(&audit, &refusal.reason, refusal.audited, "audit append", 1);
    assert_eq!(holds.unwrap().version_of(&flight), 0);

    let mut audit = unwritable("signin");
    let registry = crate::signin::parse_registry(b"controller ALPHA\n").unwrap();
    let mut positions = Some(Box::new(crate::signin::SignInSession::new(&registry)));
    let refusal = crate::signin::run(
        &mut positions,
        (
            &crate::signin::Preferences::default(),
            crate::signin::ViewNow {
                lat_e7: 410_000_000,
                lon_e7: -870_000_000,
                range_nm: 180.0,
            },
            false,
        ),
        None,
        &mut audit,
        &crate::signin::SignInCommand {
            principal: 1,
            time_ns: 10 * S,
            request: crate::signin::SignInRequest::SignIn {
                controller: *b"ALPHA\0\0\0",
                restore: None,
            },
        },
        &mut count,
    )
    .err()
    .unwrap();
    assert_lost(&audit, &refusal.reason, refusal.audited, "audit append", 1);
    assert_eq!(positions.unwrap().held_by(1), None);
    assert_eq!(count, 5, "one for each family, for the strip");
}

/// A command of one family on `sink`: one the family takes when `taken`, else one it refuses.
type Family = fn(audit: &mut AlertControlAudit, sink: &mut Sink<'_>, taken: bool);

/// The command came to what the test says it does: one refused is refused, and one taken at once
/// is taken whatever becomes of its record.
fn assert_ran(ran: bool, taken: bool, sink: &Sink<'_>) {
    assert!(taken || !ran, "refused");
    assert!(ran || !taken || !sink.never_refused(), "taken");
}

fn alert(audit: &mut AlertControlAudit, sink: &mut Sink<'_>, taken: bool) {
    use crate::alert_control::{
        run, AlertControlCommand, AlertControlRequest, EndedControls, Listed,
    };
    let listed: &[(u32, u16)] = if taken { &[(0xA0_0001, 0o7700)] } else { &[] };
    let ran = run(
        &mut oa_safety::inhibit::inhibits_new(),
        (
            &mut crate::emergency_marks::EmergencyTable::default(),
            &crate::emergency_marks::Facts {
                links: &[],
                track: &|_| None,
                control: &|_| (false, None),
                closed: &|_| false,
                called: Default::default(),
                failed: false,
            },
        ),
        &mut EndedControls::new(),
        &Listed {
            open: &[],
            emergencies: listed,
            policy: &oa_safety::inhibit::inhibit_config_none(),
            clock_ns: None,
        },
        audit,
        &AlertControlCommand {
            principal: 1,
            time_ns: 10 * S as u64,
            reason: "SECTOR COORDINATION".into(),
            role: None,
            request: AlertControlRequest::EmergencyAcknowledge {
                addr: 0xA0_0001,
                code: 0o7700,
            },
        },
        sink,
    );
    assert_ran(ran.is_ok(), taken, sink);
}

fn view(audit: &mut AlertControlAudit, sink: &mut Sink<'_>, taken: bool) {
    let resolved = crate::liveview::Resolved {
        range_nm: Some(60.0),
        centre: None,
        profile: None,
    };
    let ran = crate::liveview::run_with(
        taken.then_some(resolved).ok_or_else(|| "NO".to_owned()),
        None,
        audit,
        &crate::liveview::ViewCommand {
            principal: 1,
            time_ns: 10 * S,
            request: crate::liveview::ViewRequest::Range { nm: 60 },
        },
        sink,
    );
    assert_ran(ran.is_ok(), taken, sink);
}

fn sua(audit: &mut AlertControlAudit, sink: &mut Sink<'_>, taken: bool) {
    let ran = crate::sua::run_with(
        taken
            .then_some(crate::sua::SuaStatus::Inactive)
            .ok_or_else(|| "NO".to_owned()),
        None,
        audit,
        &crate::sua::SuaCommand {
            principal: 1,
            time_ns: 10 * S,
            request: crate::sua::SuaRequest {
                id: crate::sua::parse_id("R-3401A").unwrap(),
                status: crate::sua::SuaStatus::Active,
            },
        },
        sink,
    );
    assert_ran(ran.is_ok(), taken, sink);
}

fn track(audit: &mut AlertControlAudit, sink: &mut Sink<'_>, taken: bool) {
    let ran = crate::track_control::run_with(
        if taken { Ok(()) } else { Err("NO") },
        None,
        audit,
        &crate::track_control::TrackCommand {
            principal: 1,
            time_ns: 10 * S,
            op: crate::track_control::TrackOp::Start,
            address: 0xA0_0001,
            gufi: 1,
        },
        sink,
    );
    assert_ran(ran.is_ok(), taken, sink);
}

fn hold(audit: &mut AlertControlAudit, sink: &mut Sink<'_>, taken: bool) {
    let config = oa_hold::Config {
        efc_warn_ns: 600 * S,
        max_efc_ahead_ns: 7200 * S,
    };
    // With no hold limits the session refuses every hold.
    let mut holds = taken.then(|| crate::holds::HoldSession::new(config).unwrap());
    let ran = crate::holds::run_with(
        &mut holds,
        None,
        &|_| Some(*b"ABC101\0\0"),
        audit,
        &crate::holds::HoldCommand {
            principal: 1,
            time_ns: 10 * S,
            request: crate::holds::HoldRequest::Enter {
                flight: oa_flight::key_gufi(1),
                fields: crate::holds::HoldFields {
                    fix: *b"KUBBS\0\0\0",
                    course_deg: 270,
                    turn: oa_hold::Turn::Right,
                    leg: oa_hold::Leg::TimeS(60),
                    altitude_ft: Some(5000),
                    efc: oa_hold::Efc::NotStated,
                },
            },
        },
        sink,
    );
    assert_ran(ran.is_ok(), taken, sink);
}

fn sector(audit: &mut AlertControlAudit, sink: &mut Sink<'_>, taken: bool) {
    use crate::sectors::{parse_config, parse_name, run_with, SectorCommand, SectorSession};
    let config = parse_config(
        b"sector SECTOR1\nsector SECTOR2\nposition SECTOR1\nposition SECTOR2\n\
          assign SECTOR1 SECTOR1\nassign SECTOR2 SECTOR2\n",
    )
    .unwrap();
    let mut session = taken.then(|| SectorSession::new(&config).unwrap());
    let ran = run_with(
        &mut session,
        None,
        &[],
        audit,
        &SectorCommand {
            principal: 1,
            time_ns: 10 * S,
            request: crate::sectors::SectorRequest::Move {
                sectors: vec![parse_name("SECTOR1").unwrap()],
                to: parse_name("SECTOR2").unwrap(),
                version: 1,
            },
        },
        sink,
    );
    assert_ran(ran.is_ok(), taken, sink);
}

fn sign_in(audit: &mut AlertControlAudit, sink: &mut Sink<'_>, taken: bool) {
    let registry = crate::signin::parse_registry(b"controller ALPHA\n").unwrap();
    let mut positions = taken.then(|| Box::new(crate::signin::SignInSession::new(&registry)));
    let ran = crate::signin::run_with(
        &mut positions,
        (
            &crate::signin::Preferences::default(),
            crate::signin::ViewNow {
                lat_e7: 410_000_000,
                lon_e7: -870_000_000,
                range_nm: 180.0,
            },
            false,
        ),
        None,
        audit,
        &crate::signin::SignInCommand {
            principal: 1,
            time_ns: 10 * S,
            request: crate::signin::SignInRequest::SignIn {
                controller: *b"ALPHA\0\0\0",
                restore: None,
            },
        },
        sink,
    );
    assert_ran(ran.is_ok(), taken, sink);
}

fn area_expiry(audit: &mut AlertControlAudit, sink: &mut Sink<'_>, taken: bool) {
    // An expiry has no refusal; one of a principal with no role cannot be made at all.
    crate::sua::record_expiry(
        audit,
        &crate::sua::SuaExpiry {
            id: crate::sua::parse_id("R-3401A").unwrap(),
            principal: if taken { 1 } else { 9 },
            time_ns: 10 * S,
            after: crate::sua::SuaStatus::Active,
        },
        sink,
    );
}

const FAMILIES: [(&str, Family); 8] = [
    ("alert", alert),
    ("view", view),
    ("sua", sua),
    ("track", track),
    ("hold", hold),
    ("sector", sector),
    ("sign-in", sign_in),
    ("sua expiry", area_expiry),
];

/// A table whose outbox has no room left.
fn full(audit: &AlertControlAudit) -> PendingEntries {
    let mut pending = PendingEntries::new();
    let command = crate::sua::SuaCommand {
        principal: 1,
        time_ns: S,
        request: crate::sua::SuaRequest {
            id: crate::sua::parse_id("R-3401A").unwrap(),
            status: crate::sua::SuaStatus::Active,
        },
    };
    let event = crate::sua::refusal_event(audit, &command, "FILLER").unwrap();
    for _ in 0..MAX_OUTBOX {
        let row = Queued::from_event(&event, None, None).unwrap();
        pending.queue_entry(row).unwrap();
    }
    pending
}

/// Takes the first row of the outbox, which the writer did not write when `lost`.
fn flush_one(audit: &mut AlertControlAudit, pending: &mut PendingEntries, lost: bool) {
    let mut interaction = oa_display::interaction::interaction_new();
    crate::commands::flush_records(&mut interaction, audit, pending, 1, u64::from(lost));
}

// Derivation: with the outbox full, a command that takes effect at once stands with no record, one
// that waits is refused with none, and the refusal of a command leaves none. The family returns the
// first as a success (`Ok`, AUDIT_NOT_RECORDED), so only the sink can count it: one each.
// REQ: OA-AUDIT-018, OA-REG-116
#[test]
fn a_record_of_any_family_a_full_outbox_does_not_take_is_counted_once() {
    for (name, family) in FAMILIES {
        for (what, mode, taken) in [
            ("at once", Mode::Taken { notice: "N".into() }, true),
            (
                "waits",
                Mode::Hold {
                    ticket: 1,
                    late: false,
                },
                true,
            ),
            (
                "refused",
                Mode::Hold {
                    ticket: 1,
                    late: false,
                },
                false,
            ),
            ("refused at once", Mode::Taken { notice: "N".into() }, false),
        ] {
            let mut audit = unwritable("full");
            let mut pending = full(&audit);
            family(&mut audit, &mut Sink::new(&mut pending, mode), taken);
            assert_eq!(pending.unrecorded(), 1, "{name}, {what}");
            assert_eq!(pending.outbox_len(), MAX_OUTBOX, "{name}, {what}");
        }
    }
}

// Derivation: the record is queued, so nothing is missing yet; the flush says whether it was
// written. Lost, it is one; written, none. The commands that take effect at once also tell the
// controller in words, which is not the count.
// REQ: OA-AUDIT-018, OA-REG-116
#[test]
fn a_record_of_any_family_lost_at_the_flush_is_counted_once_and_a_written_one_is_not() {
    for (name, family) in FAMILIES {
        for taken in [true, false] {
            if name == "sua expiry" && !taken {
                continue; // It cannot be made, so it is never queued.
            }
            for lost in [true, false] {
                let dir = std::env::temp_dir().join(format!("oa-flush-{}", std::process::id()));
                let _ = std::fs::remove_dir_all(&dir);
                std::fs::create_dir(&dir).unwrap();
                let mut audit = unwritable("flush");
                audit.audit_log = dir.join("entry.audit");
                let mut pending = PendingEntries::new();
                let mode = Mode::Taken { notice: "N".into() };
                family(&mut audit, &mut Sink::new(&mut pending, mode), taken);
                assert_eq!(
                    (pending.outbox_len(), pending.unrecorded()),
                    (1, 0),
                    "{name}"
                );
                flush_one(&mut audit, &mut pending, lost);
                assert_eq!(pending.unrecorded(), u64::from(lost), "{name} {taken}");
                let told = usize::from(lost && taken);
                assert_eq!(pending.take_display().len(), told, "{name} {taken}");
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }
}

// Derivation: the same refusal, in a session that waits for the chain and whose chain cannot be
// written, and the expiry of an area: the sink holds the count for the caller.
// REQ: OA-AUDIT-018
#[test]
fn a_refusal_of_any_family_the_chain_does_not_take_is_counted_in_a_session_that_does_not_defer() {
    for (name, family) in FAMILIES {
        for taken in [true, false] {
            let mut audit = unwritable("inline");
            let mut sink = Sink::direct();
            family(&mut audit, &mut sink, taken);
            assert_eq!(sink.lost(), 1, "{name} {taken}");
        }
    }
}
