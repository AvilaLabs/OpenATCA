//! Durable record of controller entries (shell, LS-603). Every accepted, refused, expired and
//! undone entry is appended to the `oa_audit_log` chain before it takes effect, the same way alert
//! controls are (see [`crate::alert_control`]). The chain is the one in [`AlertControlAudit`]: the
//! log file, the chain position the caller last saw and the principal registry.
//!
//! The record names the actor unit, not a person: per-person sign-on is later work. Until then
//! each record says `PRINCIPAL UNAUTHENTICATED` and the local unit stands in for the principal.

use crate::alert_control::AlertControlAudit;
use oa_audit_core::{Action, Event, PrincipalRegistry, Role};
use oa_display::interaction::{FlightIdentity, Intent, Prior, ENTRY_MESSAGES};
use std::fmt::Write as _;

/// Local development principals: unit 1 and unit 2 are principals 1 and 2, role `operate`.
const LOCAL_UNIT_REGISTRY: &[u8] = b"OACERT-LOCAL-PRINCIPALS-V1\n1\toperate\n2\toperate\n";

/// The text form of [`local_unit_registry`], which the input log carries.
pub fn local_unit_registry_text() -> &'static [u8] {
    LOCAL_UNIT_REGISTRY
}

/// The registry for the two local development units.
pub fn local_unit_registry() -> Result<PrincipalRegistry, String> {
    oa_audit_core::parse_principal_registry(LOCAL_UNIT_REGISTRY)
        .map_err(|error| format!("local unit registry: {error:?}"))
}

/// Appends one record to the chain at `path`. Every audit append in this crate goes through here.
/// In a test run it also holds the read side of the spawn gate, so a test that starts a child
/// process (see `probe_cycle::test_support`) never starts it while another test holds the log
/// open: a child made by `fork` carries a copy of every open descriptor until it execs, and the
/// copy keeps the log's lock held, so the next append would meet "audit log is locked".
pub(crate) fn append_receipt(
    path: &std::path::Path,
    expected: oa_audit_core::Checkpoint,
    event: Event,
) -> Result<(oa_audit_core::Checkpoint, oa_audit_core::AuditReceipt), oa_audit_log::shell::LogError>
{
    #[cfg(test)]
    let _no_spawn = crate::probe_cycle::test_support::SPAWN_GATE
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut gaps = GAPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let slot = gap_slot(&mut gaps, path);
    let before = slot.gap.lost;
    let result = oa_audit_log::shell::append_receipt_resuming(path, expected, event, &mut slot.gap);
    // Cumulative, so the monitor sees each new loss however many gaps were closed before.
    slot.lost_total = slot
        .lost_total
        .saturating_add(slot.gap.lost.saturating_sub(before));
    result
}

/// What the chain at one path has lost: the open gap, and every entry lost since the session began.
#[derive(Clone, Copy, Debug, Default)]
struct GapSlot {
    gap: oa_audit_log::shell::Gap,
    lost_total: u64,
}

/// The gaps of the audit files this process writes, by path. A gap belongs to the file, not to a
/// runtime that holds its position, so a copy of the runtime sees the same one.
static GAPS: std::sync::Mutex<std::collections::BTreeMap<std::path::PathBuf, GapSlot>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());
/// Paths kept; past this, those with no open gap and nothing lost are forgotten.
const MAX_GAP_PATHS: usize = 64;

fn gap_slot<'a>(
    gaps: &'a mut std::collections::BTreeMap<std::path::PathBuf, GapSlot>,
    path: &std::path::Path,
) -> &'a mut GapSlot {
    if gaps.len() >= MAX_GAP_PATHS && !gaps.contains_key(path) {
        gaps.retain(|_, slot| slot.lost_total > 0);
    }
    gaps.entry(path.to_path_buf()).or_default()
}

/// The open gap of the chain at `path` and the entries it has lost since the session began. A gap
/// is open from the first entry the log could not record until it takes one again; the figures are
/// for the technician's alarm and the fill monitor.
pub(crate) fn chain_gap(path: &std::path::Path) -> (oa_audit_log::shell::Gap, u64) {
    let gaps = GAPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    gaps.get(path)
        .map_or((oa_audit_log::shell::Gap::default(), 0), |slot| {
            (slot.gap, slot.lost_total)
        })
}

/// How an entry ended.
// A7.2: cold enum, size guard waived; one per entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryResult<'a> {
    Accepted,
    Refused(&'a str),
    Expired,
    /// A point-out ended because its flight changed: the reason, in fixed upper-case words.
    Ended(&'a str),
    Undone,
}

/// One entry to record. `prior` is `None` when the entry was refused before the flight view was read.
// A7.2: cold struct, size guard waived; one per entry.
/// The wall and monotonic clock readings an entry's audit record carries. Read once by the
/// outer edge (the live session, the console or the CLI) and logged with the cutoff that holds
/// the entry; dispatch and replay take them as given and read no clock.
// A7.2: cold struct, size guard waived; one per cutoff.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stamp {
    pub wall_ms: i64,
    pub monotonic_ns: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct EntryRecord<'a> {
    pub actor_unit: u32,
    pub identity: FlightIdentity,
    pub intent: Intent,
    pub prior: Option<Prior>,
    pub new_value: Option<Prior>,
    pub result: EntryResult<'a>,
    /// Recorded (replay) time of the entry, nanoseconds; the audit record's own time.
    pub time_ns: u64,
    pub wall_ms: i64,
    pub monotonic_ns: u64,
}

fn clean(text: &str, max: usize) -> String {
    text.chars()
        .take(max)
        .map(|c| if (' '..='~').contains(&c) { c } else { '?' })
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

fn value_text(value: Option<Prior>) -> String {
    match value {
        None => "NOT READ".into(),
        Some(Prior::None) => "NONE".into(),
        Some(Prior::Altitude(feet)) => format!("{feet} FT"),
        Some(Prior::Unit(unit)) => format!("UNIT {unit}"),
        Some(Prior::Other) => "OTHER FORM".into(),
    }
}

fn result_text(result: EntryResult<'_>) -> String {
    match result {
        EntryResult::Accepted => "ACCEPTED".into(),
        EntryResult::Refused(reason) => format!("REFUSED: {}", clean(reason, 120)),
        EntryResult::Expired => "EXPIRED".into(),
        EntryResult::Ended(reason) => format!("ENDED: {}", clean(reason, 120)),
        EntryResult::Undone => "UNDONE".into(),
    }
}

fn event_for(record: &EntryRecord<'_>) -> Result<Event, String> {
    let identity = record.identity;
    let mut details = String::from("CONTROLLER-ENTRY-V1\n");
    let _ = write!(
        details,
        "unit\t{}\nauth\t{}\nflight_gufi\t{}\naddress\t{:06X}\ncentre\t{}\nplan\t{}\nintent\t{:?}\nprior\t{}\nnew\t{}\nresult\t{}\nwall_ms\t{}\nmonotonic_ns\t{}\n",
        record.actor_unit,
        ENTRY_MESSAGES.principal_unauthenticated,
        hex(&identity.gufi),
        identity.aircraft_address,
        clean(&String::from_utf8_lossy(&identity.centre), 4),
        hex(&identity.plan_id),
        record.intent,
        value_text(record.prior),
        value_text(record.new_value),
        result_text(record.result),
        record.wall_ms,
        record.monotonic_ns,
    );
    let target_text = format!(
        "ENTRY unit={} addr={:06X}",
        record.actor_unit, identity.aircraft_address
    );
    let (target, target_len) = oa_audit_core::target(target_text.as_bytes())
        .map_err(|error| format!("entry audit target: {error:?}"))?;
    let (details, details_len) = oa_audit_core::details(details.as_bytes())
        .map_err(|error| format!("entry audit details: {error:?}"))?;
    let event = Event {
        principal: u64::from(record.actor_unit),
        role: Role::Operate,
        action: Action::ControllerEntry,
        target,
        target_len,
        time_ns: record.time_ns,
        details,
        details_len,
    };
    oa_audit_core::validate_event(&event)
        .map_err(|error| format!("entry audit event: {error:?}"))?;
    Ok(event)
}

/// Append one entry to the chain and return its sequence number. The caller applies the entry
/// only when this returns `Ok`; on `Err` the chain position is unchanged.
pub fn append_entry(
    audit: &mut AlertControlAudit,
    record: &EntryRecord<'_>,
) -> Result<u64, String> {
    oa_audit_core::authorize_principal(
        &audit.registry,
        u64::from(record.actor_unit),
        Action::ControllerEntry,
    )
    .map_err(|error| format!("entry principal refused: {error:?}"))?;
    let event = event_for(record)?;
    let (checkpoint, receipt) = append_receipt(&audit.audit_log, audit.checkpoint, event)
        .map_err(|error| format!("entry audit append: {error:?}"))?;
    audit.checkpoint = checkpoint;
    Ok(receipt.sequence())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    // REQ: OA-UI-026
    #[test]
    fn clean_keeps_printable_ascii_and_masks_everything_else() {
        assert_eq!(clean("AAL 123~!", 20), "AAL 123~!");
        assert_eq!(clean("A\tB\nC\u{1}D\u{7f}E\u{e9}F", 20), "A?B?C?D?E?F");
        assert_eq!(clean(" ", 4), " ");
        assert_eq!(clean("ABCDEF", 4), "ABCD");
        assert_eq!(clean("ABCDEF", 0), "");
    }

    // REQ: OA-UI-026
    #[test]
    fn hex_writes_two_lowercase_digits_per_byte() {
        assert_eq!(hex(&[]), "");
        assert_eq!(hex(&[0x00, 0xab, 0x0f, 0xff]), "00ab0fff");
    }

    // Derivation: a child process made while a log is open holds a copy of the log's descriptor,
    // and so its lock, until it execs. Every append takes the read side of the spawn gate and a
    // test spawn takes the write side, so while a spawn holds the gate an append waits, and it
    // goes through once the gate is let go.
    // REQ: OA-AUDIT-006
    #[test]
    fn an_append_waits_while_a_test_spawn_holds_the_gate() {
        let dir = std::env::temp_dir().join(format!("oa-entry-spawn-gate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("entry-audit.log");
        let (target, target_len) = oa_audit_core::target(b"ENTRY gate").unwrap();
        let (details, details_len) = oa_audit_core::details(b"gate").unwrap();
        let event = Event {
            principal: 1,
            role: Role::Operate,
            action: Action::ControllerEntry,
            target,
            target_len,
            time_ns: 1,
            details,
            details_len,
        };
        let gate = crate::probe_cycle::test_support::SPAWN_GATE
            .write()
            .unwrap();
        let (sent, appended) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let done = append_receipt(&path, oa_audit_core::genesis(), event).is_ok();
                sent.send(done).unwrap();
            });
            assert_eq!(
                appended.recv_timeout(std::time::Duration::from_millis(300)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout),
                "the append went through while a spawn held the gate"
            );
            drop(gate);
            assert_eq!(appended.recv(), Ok(true));
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A chain that cannot be written is in alarm with the entries it lost counted, and when it can
    // be written again a gap record with the count and times goes ahead of the next entry, which
    // the chain verifies whole with. The count of entries lost since the session began stays.
    // REQ: OA-AUDIT-006
    #[test]
    fn a_chain_that_could_not_be_written_records_its_gap_when_it_can_be() {
        let dir = std::env::temp_dir().join(format!("oa-entry-gap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("entry-audit.log");
        let (target, target_len) = oa_audit_core::target(b"ENTRY gap").unwrap();
        let (details, details_len) = oa_audit_core::details(b"gap").unwrap();
        let event = |time_ns| Event {
            principal: 1,
            role: Role::Operate,
            action: Action::ControllerEntry,
            target,
            target_len,
            time_ns,
            details,
            details_len,
        };
        assert_eq!(chain_gap(&path).1, 0);
        for time in [10, 20, 30] {
            assert!(append_receipt(&path, oa_audit_core::genesis(), event(time)).is_err());
        }
        let (open, total) = chain_gap(&path);
        assert_eq!(
            (open.lost, open.first_ns, open.last_ns, total),
            (3, 10, 30, 3)
        );
        std::fs::create_dir_all(&dir).unwrap();
        let (checkpoint, _) = append_receipt(&path, oa_audit_core::genesis(), event(40)).unwrap();
        assert_eq!(checkpoint.count, 2);
        let (open, total) = chain_gap(&path);
        assert_eq!((open.alarm(), total), (false, 3));
        let mut actions = Vec::new();
        oa_audit_log::shell::read_records(&path, checkpoint, &mut |record| {
            actions.push((record.event.action, record.event.time_ns));
        })
        .unwrap();
        assert_eq!(
            actions,
            [(Action::ChainGap, 40), (Action::ControllerEntry, 40)]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
