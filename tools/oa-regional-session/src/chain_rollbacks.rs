//! What an engine that goes on from another reads of the switch-over orders on the other's entry
//! chain (OA-MIG-503). Shell.
//!
//! A rollback takes effect with the input log stopped, so the chain may be the only file that has
//! it: the log alone would give the sector to this system again while legacy works it. A rollback
//! that is the chain's last order for a sector is given again, as the same order, so the new log and
//! chain have it. A cutover the log does not hold is not given: legacy is the safe side.

use crate::input_log::{LogInput, Outcome};
use crate::input_log_file::FileLog;
use crate::runtime::RegionalRuntime;
use crate::sectors::{name_text, parse_name, SectorCommand, SectorRequest, Source};
use oa_sector_plan::SectorId;
use std::collections::BTreeMap;
use std::path::Path;

/// What a row says after `ROLLBACK <sector>` or `CUTOVER <sector>`, and the row of a chain that
/// could not be read.
const APPLIED: &str = " APPLIED FROM THE OLD CHAIN";
const NOT_APPLIED: &str = " NOT APPLIED; REPORT TO TECHNICIAN";
const LEFT_ON_LEGACY: &str = " NOT APPLIED; ON LEGACY";
const NOT_READ: &str = "OLD CHAIN NOT READ; CHECK SECTORS";

/// The orders of one sector that the chain holds as accepted, the oldest first.
type Orders = BTreeMap<SectorId, Vec<SectorCommand>>;

/// Takes the record `event` into `orders`. A refused record of a cutover takes away the accepted
/// one of the same order, which was queued on the chain and then not made; so the rollback before
/// it stands. A cutover refused as given already takes nothing away.
fn take(orders: &mut Orders, event: &oa_audit_core::Event) {
    use oa_audit_core::Action;
    let to = match event.action {
        Action::MigrationFlip => Source::OpenAtca,
        Action::MigrationRollback => Source::Legacy,
        _ => return,
    };
    let details = event.details.get(..usize::from(event.details_len));
    let Some(details) = details.and_then(|bytes| std::str::from_utf8(bytes).ok()) else {
        return;
    };
    let field = |name: &str| {
        let mut lines = details.lines();
        lines.find_map(|line| line.strip_prefix(name)?.strip_prefix('\t'))
    };
    let sector = field("sector").and_then(|name| parse_name(name).ok());
    let (Some(sector), Ok(time_ns)) = (sector, i64::try_from(event.time_ns)) else {
        return;
    };
    let order = SectorCommand {
        principal: event.principal,
        time_ns,
        request: SectorRequest::Source {
            sector,
            to,
            accept: Vec::new(),
        },
    };
    let held = orders.entry(sector).or_default();
    if field("result") == Some("accepted") {
        held.push(order);
    } else if to == Source::OpenAtca
        && !field("refusal").is_some_and(|why| why.contains("already"))
        && held.last() == Some(&order)
    {
        held.pop();
    }
}

/// The last order of each sector on the chain `old`, which holds the position `at`; why it could not
/// be read otherwise.
pub(crate) fn last_orders(
    old: &Path,
    at: oa_audit_core::Checkpoint,
) -> Result<Vec<SectorCommand>, String> {
    let mut orders = Orders::new();
    crate::entry_audit::walk_chain(old, at, &mut |record| take(&mut orders, &record.event))?;
    Ok(orders
        .into_values()
        .filter_map(|mut held| held.pop())
        .collect())
}

fn source_of(runtime: &RegionalRuntime, sector: &SectorId) -> Option<Source> {
    let positions = crate::runtime::regional_positions(runtime);
    positions.sectors?.source(sector)
}

/// Gives the session that goes on the rollbacks of `orders` that its log did not bring, and returns
/// the rows that say what was done. A rollback is given too where an entry still waits, which could
/// be the cutover that it came after.
fn apply(
    orders: Vec<SectorCommand>,
    runtime: &mut RegionalRuntime,
    log: &mut FileLog,
) -> Result<Vec<String>, String> {
    let mut rows = Vec::new();
    for order in orders {
        let SectorRequest::Source { sector, to, .. } = order.request else {
            continue;
        };
        let Some(source) = source_of(runtime, &sector) else {
            continue;
        };
        let name = name_text(&sector);
        let waits = crate::runtime::regional_pending_entries(runtime)
            .is_some_and(|pending| !pending.is_empty());
        match to {
            Source::Legacy if source == Source::OpenAtca || waits => {
                let applied = log.apply_strict(runtime, &LogInput::Sector(order))?;
                rows.push(match applied.outcome {
                    Outcome::Sector(outcome) if outcome.is_ok() => {
                        format!("ROLLBACK {name}{APPLIED}")
                    }
                    _ => format!("ROLLBACK {name}{NOT_APPLIED}"),
                });
            }
            Source::OpenAtca if source == Source::Legacy => {
                rows.push(format!("CUTOVER {name}{LEFT_ON_LEGACY}"));
            }
            _ => {}
        }
    }
    Ok(rows)
}

/// Reads the chain `old` from before the session that goes on writes to it, then gives it the
/// rollbacks it lacks. What was done, or that the chain could not be read, is put on the console
/// lines of its next frames.
pub(crate) fn carry(
    orders: Result<Vec<SectorCommand>, String>,
    runtime: &mut RegionalRuntime,
    log: &mut FileLog,
) -> Result<(), String> {
    let switching = crate::runtime::regional_positions(runtime)
        .sectors
        .is_some_and(|sectors| sectors.switches_over());
    if !switching {
        return Ok(());
    }
    let rows = match orders {
        Ok(orders) => apply(orders, runtime, log)?,
        Err(why) => {
            eprintln!("the old entry chain {why}");
            vec![NOT_READ.to_owned()]
        }
    };
    for row in rows {
        eprintln!("{row}");
        runtime.note_console_answer(0, oa_display_interface::ENTRY_REFUSED, &row);
    }
    Ok(())
}
