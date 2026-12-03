//! The audit text of each sector command and the console lines of a change.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;

fn id(text: &str) -> SectorId {
    let mut name = [0u8; 8];
    name[..text.len()].copy_from_slice(text.as_bytes());
    name
}

// REQ: OA-FLT-062
#[test]
fn the_audit_text_of_every_sector_command_names_its_operation() {
    let requests = [
        (
            "move",
            SectorRequest::Move {
                sectors: vec![id("A")],
                to: id("P"),
                version: 1,
            },
        ),
        ("undo", SectorRequest::Undo { version: 1 }),
        ("scope", SectorRequest::Scope { position: None }),
        ("config", SectorRequest::Config { sha256: [7; 32] }),
    ];
    for (op, request) in requests {
        let command = SectorCommand {
            principal: 1,
            time_ns: 10,
            request,
        };
        let event = audit_event(oa_audit_core::Role::Operate, &command, 10, Err("why")).unwrap();
        let text = std::str::from_utf8(&event.details[..usize::from(event.details_len)]).unwrap();
        assert!(
            text.starts_with(&format!("SECTOR-V1\nop\t{op}\nprincipal\t1\n")),
            "{op}: {text}"
        );
    }
}

// REQ: OA-FLT-062
#[test]
fn the_change_lines_say_owner_action_only_when_an_owner_needs_it() {
    let mut summary = ChangeSummary {
        held: 5,
        given: 2,
        outside: 1,
        no_owner: 1,
        doubtful: 1,
        now_belong: vec![(id("P"), 3)],
        owners_needing_action: 0,
        handoffs_retained: 4,
        handoffs_needs_action: 2,
        needs_action: vec![*b"ABC101\0\0"],
    };
    let without = summary.lines();
    assert_eq!(
        without,
        [
            "FLIGHTS 5 GIVEN 2 OUTSIDE 1 NO OWNER 1 DOUBTFUL 1",
            "NOW P 3",
            "HANDOFFS KEPT 4 NEED ACTION 2",
            "NEEDS ACTION ABC101",
        ]
    );
    summary.owners_needing_action = 6;
    let with = summary.lines();
    assert_eq!(with.len(), 5);
    assert_eq!(with[2], "OWNER NEEDS ACTION 6");
}
