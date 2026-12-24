//! The holds of a runtime over its cutoffs.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::holds::{HoldCommand, HoldFields, HoldRequest};
use crate::session_rules::{changes_since, HOLD_NEAR_FIX, HOLD_NEAR_FIX_ADDED};
use crate::ReceiptBatch;

const S: i64 = 1_000_000_000;

fn batch(at_s: i64, rows: &[&str]) -> ReceiptBatch {
    let ns = at_s * S;
    let mut events: Vec<_> = (1..)
        .zip(rows)
        .map(|(n, row)| crate::test_texts::parse(&format!("v1\t{ns}\t{ns}\t{n}\t{row}")).unwrap())
        .collect();
    ReceiptBatch {
        receipt_ns: ns,
        source_clock_regressions: 0,
        route_text: crate::test_texts::compact(&mut events),
        events,
    }
}

// Derivation: a flight with a plan and no track has no time to its fix, which nothing says is far. Its
// hold with nothing missing gives no row and a replay nothing to say; with the EFC withdrawn the next
// cutoff has the row, and only a log of rules before it is told that the strip has changed.
// REQ: OA-FLT-087, OA-REG-136
#[test]
fn a_replay_says_the_strip_changed_only_for_a_log_of_earlier_rules_that_told_of_a_hold() {
    let view = crate::scale_run::centre_for(crate::scale_load::LoadVariant::Dense);
    let profile = crate::scale_run::profile_for(true);
    let mut runtime = crate::scale_run::new_runtime(view, profile, false).unwrap();
    let limits = oa_hold::Config {
        efc_warn_ns: 600 * S,
        max_efc_ahead_ns: 7200 * S,
    };
    regional_enable_holds(&mut runtime, limits).unwrap();
    let dir = std::env::temp_dir().join(format!("oa-hold-near-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let registry = b"OACERT-LOCAL-PRINCIPALS-V1\n1\toperate\n";
    runtime.entry_audit = Some(crate::alert_control::AlertControlAudit {
        audit_log: dir.join("entry.audit"),
        checkpoint: oa_audit_core::genesis(),
        registry: oa_audit_core::parse_principal_registry(registry).unwrap(),
    });
    let plan =
        "FLIGHT\t00000000000000000000000000000001\tAB0001\tZAU1\tFLIGHT\tPLAN\tPLAN00000001\t2";
    crate::runtime::regional_step(&mut runtime, &batch(1, &[plan])).unwrap();
    let flight = oa_flight::key_gufi(1);
    let command = |runtime: &mut RegionalRuntime, at_s: i64, request| {
        let command = HoldCommand {
            principal: 1,
            time_ns: at_s * S,
            request,
        };
        regional_hold(runtime, &command).unwrap()
    };
    let fields = HoldFields {
        fix: *b"KUBBS\0\0\0",
        course_deg: 90,
        turn: oa_hold::Turn::Right,
        leg: oa_hold::Leg::TimeS(60),
        altitude_ft: Some(9000),
        efc: oa_hold::Efc::At(1000 * S),
    };
    command(&mut runtime, 1, HoldRequest::Enter { flight, fields });
    crate::runtime::regional_step(&mut runtime, &batch(2, &[])).unwrap();
    let said = |runtime: &mut RegionalRuntime, number| {
        crate::runtime::regional_set_rules(runtime, number);
        changes_since(runtime).contains(&Some(HOLD_NEAR_FIX_ADDED))
    };
    let warned = |runtime: &RegionalRuntime| {
        let warnings = surveillance::surveillance_current_warnings(&runtime.surveillance).unwrap();
        warnings
            .iter()
            .any(|w| w.ends_with(" KUBBS TIME NOT KNOWN: NO EFC ENTERED"))
    };
    assert!(!warned(&runtime) && !said(&mut runtime, HOLD_NEAR_FIX - 1));
    let version = regional_hold_version(&runtime, &flight);
    command(
        &mut runtime,
        2,
        HoldRequest::WithdrawEfc { flight, version },
    );
    crate::runtime::regional_step(&mut runtime, &batch(3, &[])).unwrap();
    assert!(warned(&runtime));
    assert!(said(&mut runtime, HOLD_NEAR_FIX - 1));
    assert!(!said(&mut runtime, HOLD_NEAR_FIX));
    let _ = std::fs::remove_dir_all(&dir);
}
