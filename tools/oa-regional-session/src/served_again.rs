//! A session gone on with from the log of an engine that is gone, and served again (OA-REG-109):
//! the restart of [`crate::input_log_recover`], then the feed. Shell (B1, B3, B7).

use crate::host_faults::{of_takeover, Cover, HostWatch};
use crate::input_log::{Applied, InputSide, LogInput};
use crate::input_log_file::{durable_path, LogSummary};
use crate::input_log_recover::{resume_from_state_when, NewLog, Resumed};
use crate::operator::served::{next_of, Console};
use crate::operator::ENTRY_AUDIT_FILE;
use crate::runtime::{regional_defers_entries, RegionalRuntime};
use crate::session_change::record_order_past;
use crate::standby::Next;
use crate::standby::Seat;
use crate::ReceiptBatch;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;

/// Which session is gone on with, and where.
pub struct Again<'a> {
    /// The log of the engine that is gone.
    pub old: &'a Path,
    /// The new log, in a folder of its own.
    pub log: &'a Path,
    /// A runtime as the old session's was built, new each time.
    pub fresh: &'a dyn Fn() -> Result<RegionalRuntime, String>,
    /// Asked before the restart takes the successor's name, and so before it serves: it may wait, and
    /// its error ends the restart. A restart with a seat waits here for the right to serve.
    pub may: &'a dyn Fn() -> Result<(), String>,
}

/// What the session is served with.
pub struct Run<'a> {
    pub feed: Receiver<ReceiptBatch>,
    pub closed: &'a AtomicBool,
    /// Told what the restart came to, before the first cutoff.
    pub resumed: &'a mut dyn FnMut(&Resumed),
    pub shown: &'a mut dyn FnMut(&RegionalRuntime, &Applied),
    pub cover: &'a dyn Fn() -> Option<Cover>,
    /// The seat, of a session that has one.
    pub seat: Option<&'a dyn Seat>,
}

/// Restarts the session of `again` from the newest state of its log and serves it until the feed of
/// `run` ends or it is closed, with the entries of `console` if it has displays. The first frame says
/// how long the picture was absent. A session that was closed is over. Returns the count of the
/// cutoffs stepped since the restart and the close of the new log.
pub fn serve_again(
    again: &Again<'_>,
    console: Option<Console<'_>>,
    run: Run<'_>,
) -> Result<(u64, LogSummary), String> {
    let Again {
        old,
        log,
        fresh,
        may,
    } = *again;
    if durable_path(old).exists() {
        return Err(format!("{}: the session was closed", old.display()));
    }
    let own = log.parent().ok_or("the new log has no folder")?;
    // Its chains would be written into those of the old engine.
    if old.parent() == Some(own) {
        return Err(format!(
            "{}: the new log needs a folder of its own",
            log.display()
        ));
    }
    let entries = console.is_some();
    let side = || {
        let mut side = InputSide::in_dir(own);
        if entries {
            side.entry_audit_path = Some(own.join(ENTRY_AUDIT_FILE));
        }
        side
    };
    let enabled = || {
        let mut runtime = fresh()?;
        if let Some(console) = &console {
            console.enable(&mut runtime)?;
        }
        Ok(runtime)
    };
    let chain = entries.then(|| old.with_file_name(ENTRY_AUDIT_FILE));
    let new = NewLog {
        path: log,
        side: &side,
        fresh: &enabled,
    };
    let mut runtime = enabled()?;
    let (mut copy, resumed) =
        resume_from_state_when(old, chain.as_deref(), &new, &mut runtime, may)?;
    // It did not take the name, so another restart could serve beside it.
    if let Some(stop) = &resumed.new_log_stop {
        return Err(format!("the new log stopped in the rebuild: {stop:?}"));
    }
    if entries && !regional_defers_entries(&runtime) {
        return Err(crate::standby::NO_ENTRIES.into());
    }
    for notice in of_takeover(false, &resumed.chain).into_iter().flatten() {
        let (class, value) = (notice.class, notice.value);
        copy.apply_strict(&mut runtime, &LogInput::HostNotice { class, value })?;
    }
    record_order_past(run.seat, &mut runtime, &mut copy, resumed.last_stamp);
    (run.resumed)(&resumed);
    let stopped = resumed.stopped.is_some();
    let watch = resumed.last_stamp.map_or_else(HostWatch::new, |last| {
        HostWatch::after_restart(last, stopped)
    });
    let Run {
        feed,
        closed,
        shown,
        cover,
        ..
    } = run;
    match console {
        Some(console) => {
            let served = console.go_on(runtime, copy, own, resumed.console)?;
            let mut next = next_of(feed, closed);
            served.watched_by(watch).run(&mut next, shown, cover)
        }
        None => {
            let mut next = next_of(feed, closed);
            let batch = || loop {
                match next(std::time::Duration::from_secs(1)) {
                    Next::Cutoff(batch) => return Some(batch),
                    Next::NotYet if !closed.load(Ordering::Acquire) => {}
                    Next::NotYet | Next::Ended => return None,
                }
            };
            let cutoffs =
                crate::standby::serve(&mut runtime, &mut copy, watch, batch, shown, cover);
            Ok((cutoffs, copy.finish()))
        }
    }
}
