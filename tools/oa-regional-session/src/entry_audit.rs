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
    let Some(key) = cached_key(path) else {
        UNCOUNTED_LOSSES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return Err(io::Error::other(KEY_REFUSED).into());
    };
    let mut gaps = GAPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let identity = file_identity(path);
    let new_file = expected.count == 0 && file_is_new(path);
    let Some(slot) = gap_slot(&mut gaps, key, identity, new_file, MAX_GAP_PATHS) else {
        UNCOUNTED_LOSSES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return Err(io::Error::other(GAP_TABLE_FULL).into());
    };
    // A deliberately caused I/O failure (a full disk, a removed directory) can only inflate these
    // counts: a gap states what was lost, and nothing a caller can do makes the log say less.
    let before = slot.gap.lost();
    let appending = std::time::Instant::now();
    crate::step_io::stall_point(path, "audit-write");
    let result = oa_audit_log::shell::append_receipt_resuming(path, expected, event, &mut slot.gap);
    crate::wait_split::note_audit(crate::wait_split::since_ns(appending));
    // Cumulative, so the monitor sees each new loss however many gaps were closed before.
    let lost = slot.gap.lost().saturating_sub(before);
    slot.lost_total = slot.lost_total.saturating_add(lost);
    if lost > 0 {
        slot.last_event = Some(event);
    }
    // The log is not the length this session left it at: an entry refused as a break, not a gap.
    // It is counted for the fill row and the manifest, and the append error is the technician's
    // alarm.
    if matches!(
        result,
        Err(oa_audit_log::shell::LogError::LengthChanged { .. })
    ) {
        slot.lost_total = slot.lost_total.saturating_add(1);
    }
    // The file is the chain's only once an append took: a failed first append can leave an empty
    // file that the next genesis append is still the start of.
    if result.is_ok() {
        if let Some(identity) = file_identity(path) {
            slot.file_id = Some(identity);
        }
    }
    result
}

/// What the chain at one path has lost: the open gap, and every entry lost since the session began.
#[derive(Clone, Copy, Debug, Default)]
struct GapSlot {
    gap: oa_audit_log::shell::Gap,
    lost_total: u64,
    /// The last entry lost, whose principal, role and time a closing marker carries.
    last_event: Option<Event>,
    /// The file these figures are for. A different file under the same path in mid-session is not
    /// taken as a new chain: the figures stay and the change is counted as a loss.
    file_id: Option<(u64, u64)>,
}

/// The gaps of the audit files this process writes, by canonical path. A gap belongs to the file,
/// not to a runtime that holds its position, so a copy of the runtime sees the same one.
static GAPS: std::sync::Mutex<std::collections::BTreeMap<std::path::PathBuf, GapSlot>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());
/// Paths kept. Past this, only slots that never appended and never lost anything make room; one
/// that holds losses, an open gap or the length of its chain is never dropped, and when every
/// slot has one the new path's append is refused with [`GAP_TABLE_FULL`] and counted in
/// [`uncounted_losses`].
// The unit tests of the crate run hundreds of sessions in one process, each on a path of its own
// that stays held; a real session writes one audit file, so the bound is tested through `gap_slot`.
const MAX_GAP_PATHS: usize = if cfg!(test) { 1 << 16 } else { 64 };

/// What an append is refused with when the gap bookkeeping has no room for another path.
const GAP_TABLE_FULL: &str = "audit chain bookkeeping is full; REPORT TO TECHNICIAN";

/// What an append is refused with when its path has a `..` in the part that does not exist yet,
/// which has no one canonical form.
const KEY_REFUSED: &str =
    "audit chain path is relative or holds .. where nothing exists yet; REPORT TO TECHNICIAN";

/// What a session is refused with when its audit file path is relative.
pub(crate) const AUDIT_PATH_RELATIVE: &str =
    "audit file path is not absolute; REPORT TO TECHNICIAN";

/// What a session is refused with when the audit file it would continue is in the old (V1) format,
/// which is read and verified but never appended to.
pub(crate) const AUDIT_CHAIN_LEGACY: &str =
    "audit file is in the old format and cannot be continued; start a new chain file";

/// What a session is refused with when the audit file it would continue cannot be read or does not
/// start as a chain.
pub(crate) const AUDIT_CHAIN_UNREADABLE: &str =
    "audit file cannot be read as a chain; REPORT TO TECHNICIAN";

/// Entries refused with no slot to count them in ([`GAP_TABLE_FULL`], [`KEY_REFUSED`]), for the
/// whole process. They are on the fill line and in the manifest.
static UNCOUNTED_LOSSES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The entries lost that no gap could be kept for.
pub(crate) fn uncounted_losses() -> u64 {
    UNCOUNTED_LOSSES.load(std::sync::atomic::Ordering::Relaxed)
}

use std::io;

/// Keys by the path as given, so the canonical form is worked out once per path and a relative
/// path stays resolved against the directory it first met.
static KEYS: std::sync::Mutex<std::collections::BTreeMap<std::path::PathBuf, std::path::PathBuf>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// The key of `path`, or none when it cannot have one.
fn cached_key(path: &std::path::Path) -> Option<std::path::PathBuf> {
    // A relative path would mean another file after a chdir; the session resolves it at its start
    // (`AUDIT_PATH_RELATIVE`), so the cache cannot be made stale. One session per process is
    // assumed: the bookkeeping is by path, for the whole process.
    if !path.is_absolute() {
        return None;
    }
    let mut keys = KEYS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(key) = keys.get(path) {
        return Some(key.clone());
    }
    let key = canonical_key(path)?;
    if keys.len() < MAX_GAP_PATHS * 4 {
        keys.insert(path.to_path_buf(), key.clone());
    }
    Some(key)
}

/// The path with its deepest existing ancestor made canonical and the rest kept as written, so the
/// key is the same before the file and its directory exist and after, and for every alias of it.
/// None when a `..` stands in the part that does not exist yet.
fn canonical_key(path: &std::path::Path) -> Option<std::path::PathBuf> {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut rest = Vec::new();
    let mut base = absolute.as_path();
    loop {
        if let Ok(canonical) = base.canonicalize() {
            let mut key = canonical;
            key.extend(rest.iter().rev());
            return Some(key);
        }
        match (base.parent(), base.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                base = parent;
            }
            _ if base
                .components()
                .any(|part| matches!(part, std::path::Component::ParentDir)) =>
            {
                return None
            }
            _ => return Some(absolute),
        }
    }
}

#[cfg(unix)]
fn file_identity(path: &std::path::Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    // seal-allow: lstat of the session's own audit chain, for its file identity; opens and reads nothing
    std::fs::symlink_metadata(path)
        .ok()
        .map(|meta| (meta.dev(), meta.ino()))
}

#[cfg(not(unix))]
fn file_identity(_path: &std::path::Path) -> Option<(u64, u64)> {
    None
}

/// Whether nothing is in the file yet: it is missing or empty, so a genesis append starts a chain.
fn file_is_new(path: &std::path::Path) -> bool {
    // seal-allow: lstat of the session's own audit chain, for its length; opens and reads nothing
    std::fs::symlink_metadata(path).map_or(true, |meta| meta.len() == 0)
}

/// The slot of `key`. A genesis append over a missing or empty file (`new_file`) forgets the file
/// the slot had seen, so the identity of a reused inode is never compared. Open gaps and losses are
/// never reset: they stay with the path for the whole session, and a different file under the path
/// in mid-session keeps them and counts one more loss, so the table raises full. None when the
/// table is full of open gaps.
fn gap_slot(
    gaps: &mut std::collections::BTreeMap<std::path::PathBuf, GapSlot>,
    key: std::path::PathBuf,
    identity: Option<(u64, u64)>,
    new_file: bool,
    max: usize,
) -> Option<&mut GapSlot> {
    if let Some(slot) = gaps.get_mut(&key) {
        if new_file {
            slot.file_id = None;
        } else if let (Some(old), Some(now)) = (slot.file_id, identity) {
            if old != now {
                slot.lost_total = slot.lost_total.saturating_add(1);
                slot.file_id = Some(now);
            }
        }
    } else if gaps.len() >= max {
        // A slot that holds losses, an open gap or the length of its chain is never dropped: the
        // path would be unwatched. Only a slot with none of them (nothing ever appended or lost)
        // makes room, and with none left the new path is refused.
        gaps.retain(|_, slot| {
            slot.lost_total > 0 || slot.gap.alarm() || slot.gap.length().is_some()
        });
        if gaps.len() >= max {
            return None;
        }
    }
    Some(gaps.entry(key).or_default())
}

/// The open gap of the chain at `path` and the entries it has lost since the session began. A gap
/// is open from the first entry the log could not record until it takes one again; the figures are
/// for the technician's alarm and the fill monitor.
pub(crate) fn chain_gap(path: &std::path::Path) -> (oa_audit_log::shell::Gap, u64) {
    let Some(key) = cached_key(path) else {
        return (oa_audit_log::shell::Gap::default(), 0);
    };
    let gaps = GAPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    gaps.get(&key)
        .map_or((oa_audit_log::shell::Gap::default(), 0), |slot| {
            (slot.gap, slot.lost_total)
        })
}

/// What ending the chain left: the gap still open, the entries lost, and where the chain stands.
pub(crate) struct ChainClose {
    pub gap: oa_audit_log::shell::Gap,
    pub lost_total: u64,
    pub checkpoint: oa_audit_core::Checkpoint,
}

/// Ends the chain at `path`, which stands at `expected`: with a gap open, tries one last marker
/// (no entry follows it). The marker moves the chain's end, so the checkpoint it leaves is
/// returned for the session to carry.
pub(crate) fn close_chain(
    path: &std::path::Path,
    expected: oa_audit_core::Checkpoint,
) -> ChainClose {
    let mut close = ChainClose {
        gap: oa_audit_log::shell::Gap::default(),
        lost_total: 0,
        checkpoint: expected,
    };
    let Some(key) = cached_key(path) else {
        return close;
    };
    let mut gaps = GAPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(slot) = gaps.get_mut(&key) else {
        return close;
    };
    if let Some(event) = slot.last_event.filter(|_| slot.gap.alarm()) {
        if let Ok(end) =
            oa_audit_log::shell::append_gap_marker(path, expected, &event, &mut slot.gap)
        {
            close.checkpoint = end;
        }
    }
    close.gap = slot.gap;
    close.lost_total = slot.lost_total;
    close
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
    /// The entry met a console limit and was never read. It names no flight and no intent (the
    /// record's intent and identity are unused). `unit` is the position the console was set to
    /// and `controller` the one signed on at it, `None` when nobody is; `row` is the console
    /// row's text.
    LimitRefused {
        unit: u32,
        controller: Option<[u8; 8]>,
        row: &'a str,
    },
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
        EntryResult::LimitRefused {
            unit,
            controller,
            row,
        } => {
            let controller = controller.map_or_else(
                || "none".to_owned(),
                |name| clean(&String::from_utf8_lossy(&name), 8),
            );
            format!(
                "LIMIT REFUSED unit={unit} controller={controller}: {}",
                clean(row, 120)
            )
        }
    }
}

/// The intent an entry asked for; a limit-refused entry was never read, so it asked for none.
fn intent_text(record: &EntryRecord<'_>) -> String {
    match record.result {
        EntryResult::LimitRefused { .. } => "none".into(),
        _ => format!("{:?}", record.intent),
    }
}

fn event_for(record: &EntryRecord<'_>) -> Result<Event, String> {
    let identity = record.identity;
    let mut details = String::from("CONTROLLER-ENTRY-V1\n");
    let _ = write!(
        details,
        "unit\t{}\nauth\t{}\nflight_gufi\t{}\naddress\t{:06X}\ncentre\t{}\nplan\t{}\nintent\t{}\nprior\t{}\nnew\t{}\nresult\t{}\nwall_ms\t{}\nmonotonic_ns\t{}\n",
        record.actor_unit,
        ENTRY_MESSAGES.principal_unauthenticated,
        hex(&identity.gufi),
        identity.aircraft_address,
        clean(&String::from_utf8_lossy(&identity.centre), 4),
        hex(&identity.plan_id),
        intent_text(record),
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
            (open.lost(), open.first_ns(), open.last_ns(), total),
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

    fn event(time_ns: u64) -> Event {
        let (target, target_len) = oa_audit_core::target(b"ENTRY gap").unwrap();
        let (details, details_len) = oa_audit_core::details(b"gap").unwrap();
        Event {
            principal: 1,
            role: Role::Operate,
            action: Action::ControllerEntry,
            target,
            target_len,
            time_ns,
            details,
            details_len,
        }
    }

    fn fresh_dir(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("oa-entry-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    // A session that ends with a gap open writes a last marker when the log takes it, and when it
    // does not the gap and the count stay in what close_chain returns for the manifest.
    // REQ: OA-AUDIT-006
    #[test]
    fn a_session_that_ends_with_a_gap_open_closes_it_or_reports_it() {
        let dir = fresh_dir("close-gap");
        let path = dir.join("entry-audit.log");
        for time in [10, 20] {
            assert!(append_receipt(&path, oa_audit_core::genesis(), event(time)).is_err());
        }
        // The log still cannot be written: the gap stays open and is reported.
        let close = close_chain(&path, oa_audit_core::genesis());
        let (open, total) = (close.gap, close.lost_total);
        assert_eq!(
            (open.lost(), open.first_ns(), open.last_ns(), total),
            (2, 10, 20, 2)
        );
        assert_eq!(close.checkpoint, oa_audit_core::genesis());
        std::fs::create_dir_all(&dir).unwrap();
        let close = close_chain(&path, oa_audit_core::genesis());
        let (open, total) = (close.gap, close.lost_total);
        assert_eq!((open.alarm(), total), (false, 2));
        assert_eq!(
            close.checkpoint.count, 1,
            "the marker moved the end of the chain"
        );
        let mut actions = Vec::new();
        let end = oa_audit_core::Checkpoint {
            count: 1,
            ..oa_audit_core::genesis()
        };
        // The marker alone is on the chain; its tail is the one the verifier reports.
        let _ = oa_audit_log::shell::read_records(&path, end, &mut |record| {
            actions.push(record.event.action);
        });
        assert_eq!(actions, [Action::ChainGap]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // The same file under two spellings of its path is one slot.
    // REQ: OA-AUDIT-006
    #[test]
    fn the_gap_of_a_path_is_the_same_under_every_spelling_of_it() {
        let dir = fresh_dir("alias");
        std::fs::create_dir_all(dir.join("a")).unwrap();
        let path = dir.join("a").join("entry-audit.log");
        let alias = dir.join("a").join("..").join("a").join("entry-audit.log");
        assert_eq!(canonical_key(&path), canonical_key(&alias));
        // A directory made after the first failure does not change the key either.
        let later = dir.join("b").join("entry-audit.log");
        let before = canonical_key(&later);
        std::fs::create_dir_all(dir.join("b")).unwrap();
        assert_eq!(before, canonical_key(&later));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // At the bound, slots with nothing lost go first, then closed gaps; an open gap is never
    // dropped, and when all are open the next path is refused, not left unwatched.
    // REQ: OA-AUDIT-006
    #[test]
    fn the_gap_table_drops_closed_slots_first_and_refuses_rather_than_drop_an_open_gap() {
        let mut gaps = std::collections::BTreeMap::new();
        // An open gap can only come from a failed append, as in a session.
        let open = |lost: u64| {
            let mut gap = oa_audit_log::shell::Gap::default();
            let nowhere = std::path::Path::new("/nonexistent-oa-gap-dir/chain.log");
            for time in 1..=lost {
                let _ = oa_audit_log::shell::append_receipt_resuming(
                    nowhere,
                    oa_audit_core::genesis(),
                    event(time),
                    &mut gap,
                );
            }
            GapSlot {
                gap,
                lost_total: lost,
                ..GapSlot::default()
            }
        };
        let closed = GapSlot {
            lost_total: 4,
            ..GapSlot::default()
        };
        gaps.insert(std::path::PathBuf::from("/a"), open(1));
        gaps.insert(std::path::PathBuf::from("/b"), closed);
        gaps.insert(std::path::PathBuf::from("/c"), GapSlot::default());
        assert!(gap_slot(&mut gaps, "/d".into(), None, false, 3).is_some());
        assert!(gaps.contains_key(std::path::Path::new("/a")));
        assert!(
            gaps.contains_key(std::path::Path::new("/b")),
            "closed kept: room was made"
        );
        assert!(!gaps.contains_key(std::path::Path::new("/c")));
        // Now fill it with open gaps only.
        let mut full = std::collections::BTreeMap::new();
        for name in ["/a", "/b", "/c"] {
            full.insert(std::path::PathBuf::from(name), open(1));
        }
        assert!(gap_slot(&mut full, "/d".into(), None, false, 3).is_none());
        assert_eq!(full.len(), 3, "no open gap was dropped");
        // A path already held is always found.
        assert!(gap_slot(&mut full, "/a".into(), None, false, 3).is_some());
    }

    // A different file under the path in mid-session is not a new chain: the open gap and the count
    // stay, and the change is counted as one more loss so the table raises full.
    // REQ: OA-AUDIT-006
    #[test]
    fn a_file_replaced_mid_session_keeps_the_gap_and_counts_a_loss() {
        let mut gaps = std::collections::BTreeMap::new();
        let key = std::path::PathBuf::from("/chain");
        let mut slot = GapSlot::default();
        let nowhere = std::path::Path::new("/nonexistent-oa-gap-dir/chain.log");
        for time in [1, 2] {
            let _ = oa_audit_log::shell::append_receipt_resuming(
                nowhere,
                oa_audit_core::genesis(),
                event(time),
                &mut slot.gap,
            );
        }
        slot.lost_total = 2;
        slot.file_id = Some((1, 100));
        gaps.insert(key.clone(), slot);
        let kept = gap_slot(&mut gaps, key.clone(), Some((1, 200)), false, 4).unwrap();
        assert_eq!((kept.gap.lost(), kept.lost_total), (2, 3));
        assert_eq!(kept.file_id, Some((1, 200)));
        // The same file again counts nothing more.
        let again = gap_slot(&mut gaps, key, Some((1, 200)), false, 4).unwrap();
        assert_eq!(again.lost_total, 3);
    }

    // At genesis over an empty or missing file the slot forgets the file it saw, whatever the new
    // file's identity, but keeps what was lost.
    // REQ: OA-AUDIT-006
    #[test]
    fn a_genesis_over_a_new_file_forgets_the_file_but_keeps_the_losses() {
        let mut gaps = std::collections::BTreeMap::new();
        let key = std::path::PathBuf::from("/chain");
        let slot = GapSlot {
            lost_total: 5,
            file_id: Some((1, 100)),
            ..GapSlot::default()
        };
        gaps.insert(key.clone(), slot);
        let kept = gap_slot(&mut gaps, key, Some((1, 100)), true, 4).unwrap();
        assert_eq!((kept.lost_total, kept.file_id), (5, None));
    }

    // A first append that fails after the file exists (here it is not writable) is not the file's
    // chain: the next genesis append succeeds with a marker, and the one loss is still counted.
    // REQ: OA-AUDIT-006
    #[cfg(unix)]
    #[test]
    fn a_failed_first_append_keeps_its_loss_when_the_next_genesis_append_succeeds() {
        use std::os::unix::fs::PermissionsExt;
        let dir = fresh_dir("first-fails");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("entry-audit.log");
        std::fs::write(&path, b"").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
        assert!(append_receipt(&path, oa_audit_core::genesis(), event(5)).is_err());
        assert_eq!(chain_gap(&path).1, 1);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let (end, _) = append_receipt(&path, oa_audit_core::genesis(), event(6)).unwrap();
        assert_eq!(end.count, 2, "the gap marker, then the entry");
        let (open, total) = chain_gap(&path);
        assert_eq!((open.alarm(), total), (false, 1));
        let mut actions = Vec::new();
        oa_audit_log::shell::read_records(&path, end, &mut |record| {
            actions.push(record.event.action);
        })
        .unwrap();
        assert_eq!(actions, [Action::ChainGap, Action::ControllerEntry]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A `..` in the part of a path that does not exist yet has no one canonical form: refused, and
    // the entry is counted where no slot could hold it.
    // REQ: OA-AUDIT-006
    #[test]
    fn a_dotdot_in_a_part_that_does_not_exist_is_refused_and_counted() {
        let dir = fresh_dir("dotdot");
        let bad = dir.join("missing").join("..").join("entry-audit.log");
        assert_eq!(canonical_key(&bad), None);
        let before = uncounted_losses();
        let refused = append_receipt(&bad, oa_audit_core::genesis(), event(1));
        assert!(refused.is_err());
        assert!(uncounted_losses() > before);
        assert_eq!(chain_gap(&bad).1, 0);
    }

    // Records removed from the middle of the chain, the last two left intact: the next append is
    // refused as a break (the tail check alone would take it), counted for the fill row, and the
    // file is left as it is.
    // REQ: OA-AUDIT-006
    #[test]
    fn records_removed_from_the_middle_of_the_session_chain_are_a_break_not_a_gap() {
        let dir = fresh_dir("middle-removed");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("entry-audit.log");
        let mut state = oa_audit_core::genesis();
        for time in 1..=10 {
            state = append_receipt(&path, state, event(time)).unwrap().0;
        }
        // Records are laid end to end, each closing with its own length.
        let data = std::fs::read(&path).unwrap();
        let mut ends = Vec::new();
        let mut at = 0;
        while at < data.len() {
            let target = usize::from(data[at + 45]);
            let details_at = at + 46 + target;
            let details = usize::from(u16::from_le_bytes([data[details_at], data[details_at + 1]]));
            at = details_at + 2 + details + 68;
            ends.push(at);
        }
        assert_eq!(ends.len(), 10);
        let mut cut = data[..ends[1]].to_vec();
        cut.extend_from_slice(&data[ends[4]..]);
        std::fs::write(&path, &cut).unwrap();
        let result = append_receipt(&path, state, event(11));
        assert!(
            matches!(
                result,
                Err(oa_audit_log::shell::LogError::LengthChanged { .. })
            ),
            "{:?}",
            result.map(|_| ())
        );
        let (open, total) = chain_gap(&path);
        assert_eq!((open.alarm(), total), (false, 1), "counted, and not a gap");
        assert_eq!(std::fs::read(&path).unwrap(), cut);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A slot that has appended holds the length of its chain and is never dropped to make room,
    // though nothing was lost: the new path is refused instead.
    // REQ: OA-AUDIT-006
    #[test]
    fn a_slot_holding_a_chain_length_is_never_evicted() {
        let dir = fresh_dir("held-length");
        std::fs::create_dir_all(&dir).unwrap();
        let mut gaps = std::collections::BTreeMap::new();
        for name in ["a", "b"] {
            let mut gap = oa_audit_log::shell::Gap::default();
            oa_audit_log::shell::append_receipt_resuming(
                &dir.join(name),
                oa_audit_core::genesis(),
                event(1),
                &mut gap,
            )
            .unwrap();
            assert!(gap.length().is_some());
            gaps.insert(
                std::path::PathBuf::from(name),
                GapSlot {
                    gap,
                    ..GapSlot::default()
                },
            );
        }
        assert!(gap_slot(&mut gaps, "c".into(), None, false, 2).is_none());
        assert_eq!(gaps.len(), 2, "neither was dropped");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
