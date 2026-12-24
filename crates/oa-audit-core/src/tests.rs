use super::*;

fn event(action: Action, role: Role) -> Event {
    let (target, target_len) = target(b"unit-1").expect("test target");
    Event {
        principal: 7,
        role,
        action,
        target,
        target_len,
        time_ns: 12,
        details: [0; DETAILS_CAPACITY],
        details_len: 0,
    }
}

// REQ: OA-AUDIT-001, OA-AUDIT-002
#[test]
fn bounded_event_registry_and_exact_receipt_binding() {
    let flip = event(Action::MigrationFlip, Role::Configure);
    assert_eq!(validate_event(&flip), Ok(()));
    assert_eq!(
        authorize(Role::Operate, Action::MigrationRollback),
        Err(AuditError::RoleDenied)
    );
    assert_eq!(authorize(Role::Operate, Action::QuarantineRelease), Ok(()));
    let receipt = receipt_claim(1, [9; 32], [0; 32], flip);
    assert!(receipt_matches(&receipt, flip));
    assert!(!receipt_matches(
        &receipt,
        event(Action::MigrationRollback, Role::Configure)
    ));
}

// REQ: OA-AUDIT-002
#[test]
fn registry_action_matrix_keeps_added_actions_at_the_declared_levels() {
    for action in [
        Action::QuarantineRelease,
        Action::VulnerabilityIntake,
        Action::RunwayAssignment,
        Action::AlertAcknowledge,
        Action::ControllerEntry,
        Action::SessionChange,
        Action::OfflineTool,
    ] {
        assert_eq!(
            authorize(Role::Monitor, action),
            Err(AuditError::RoleDenied)
        );
        assert_eq!(authorize(Role::Operate, action), Ok(()));
        assert_eq!(authorize(Role::Configure, action), Ok(()));
    }
    assert_eq!(
        authorize(Role::Monitor, Action::VulnerabilityDisposition),
        Err(AuditError::RoleDenied)
    );
    assert_eq!(
        authorize(Role::Operate, Action::VulnerabilityDisposition),
        Err(AuditError::RoleDenied)
    );
    assert_eq!(
        authorize(Role::Configure, Action::VulnerabilityDisposition),
        Ok(())
    );
}

// REQ: OA-AUDIT-002
#[test]
fn a_chain_gap_marker_may_be_recorded_under_any_role() {
    for role in [Role::Monitor, Role::Operate, Role::Configure] {
        assert_eq!(authorize(role, Action::ChainGap), Ok(()));
        assert_eq!(validate_event(&event(Action::ChainGap, role)), Ok(()));
    }
    assert_eq!(Action::ChainGap as u8, 12);
    assert_eq!(Action::SessionChange as u8, 13);
    assert_eq!(Action::OfflineTool as u8, 14);
}

// REQ: OA-AUDIT-019
#[test]
fn a_user_of_the_operating_system_is_no_position_and_not_the_console() {
    for id in [0, 1, 1000, u32::MAX] {
        assert_eq!(os_user(os_user_principal(id)), Some(id));
    }
    for principal in [1, 2, u64::from(u32::MAX), CONSOLE_PRINCIPAL] {
        assert_eq!(os_user(principal), None);
    }
}
