//! The writer of the refusal record (OA-REG-082, OA-REG-116). Shell.
//!
//! An entry that meets a limit is refused, and the refusal is put on a record of its own: a hash
//! chain in its own file, beside the entry chain and not part of it. It is not a logged input and
//! it is not in the runtime's outbox, so a replay carries neither it nor a position it would have
//! moved. Because it is not a logged input nothing the session decides waits for it, so it goes
//! to the disk on a thread of its own and the console row is drawn at once.
//!
//! The thread holds [`REFUSAL_QUEUE`] records. A record the queue cannot take, or that the disk
//! refused, is counted as lost and never retried: the console row of the refusal that was lost says
//! it, and one console line says it when the disk refuses a write (each at the first, and at each
//! doubling of its count); and the close says it again, in the manifest and on the terminal. At the
//! close
//! the writer is waited for within the limit the entry chain's drain has, and what is still not
//! written then is counted lost as well.
//!
//! The file is checked to hold no records the first time the thread is asked to write, on the
//! thread, so that no call on the disk is made by the session's own loop.

use crate::alert_control::AlertControlAudit;
use crate::entry_chain_writer::ChainThread;
use oa_audit_core::Event;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Records the writer's queue holds. A limit refusal is made at most once per entry and the entries
/// that meet a limit are the ones after the journal or the presentation window is full: the console
/// draws a row only at the first and at each doubling of the count, and an operator cannot enter
/// 64 commands faster than one write of a hash chain row on a working disk. 64 is the number of
/// refusals a disk may hold up before the next is lost.
pub(crate) const REFUSAL_QUEUE: usize = 64;

/// How long the close waits for the writer: the entry chain's drain limit.
pub(crate) const REFUSAL_DRAIN_LIMIT: Duration = crate::input_log_file::ENTRY_DRAIN_LIMIT;

/// How often the close looks at the writer while it waits.
const REFUSAL_DRAIN_LOOK: Duration = Duration::from_millis(5);

/// What the writer thread and the session both see.
struct Shared {
    /// The chain: `None` until the thread first writes and has checked the file.
    chain: Mutex<Option<AlertControlAudit>>,
    path: PathBuf,
    written: AtomicU64,
    /// Records the disk refused, or the file could not be started on.
    failed: AtomicU64,
}

/// The refusal record's writer. A7.2: cold struct; one per session.
pub(crate) struct RefusalWriter {
    thread: Option<ChainThread>,
    shared: Arc<Shared>,
    registry: oa_audit_core::PrincipalRegistry,
    /// Records the queue could not take, counted on the session's own thread.
    dropped: u64,
}

impl RefusalWriter {
    /// A writer for the file at `path`; the thread starts at the first record.
    pub(crate) fn new(path: PathBuf, registry: oa_audit_core::PrincipalRegistry) -> Self {
        Self {
            thread: None,
            shared: Arc::new(Shared {
                chain: Mutex::new(None),
                path,
                written: AtomicU64::new(0),
                failed: AtomicU64::new(0),
            }),
            registry,
            dropped: 0,
        }
    }

    /// The registry the records are made by.
    pub(crate) fn registry(&self) -> &oa_audit_core::PrincipalRegistry {
        &self.registry
    }

    /// Queues `event`. Never waits and never touches the disk. `false` when the record is lost: the
    /// thread could not be started or its queue is full.
    pub(crate) fn submit(&mut self, event: Event) -> bool {
        if self.thread.is_none() {
            self.thread = ChainThread::start_with(REFUSAL_QUEUE).ok();
        }
        let shared = Arc::clone(&self.shared);
        let queued = self.thread.as_ref().is_some_and(|thread| {
            thread
                .submit(Box::new(move || write_one(&shared, event)))
                .is_ok()
        });
        if !queued {
            self.dropped = self.dropped.saturating_add(1);
        }
        queued
    }

    /// Records lost so far: refused by the disk, or not taken by the queue. Records still waiting
    /// are not counted.
    pub(crate) fn lost(&self) -> u64 {
        self.dropped
            .saturating_add(self.shared.failed.load(Ordering::Acquire))
    }

    /// Records the queue could not take.
    pub(crate) fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Records the disk refused, or that the file could not be started for. The loop tells the
    /// technician when this rises.
    pub(crate) fn failed(&self) -> u64 {
        self.shared.failed.load(Ordering::Acquire)
    }

    /// Whether no record waits to be written.
    pub(crate) fn idle(&self) -> bool {
        self.thread.as_ref().is_none_or(ChainThread::idle)
    }

    /// Waits for the queue to be written, for at most `limit`. Says whether it is empty. A thread
    /// still in a call on the disk when the limit comes is left, as the entry chain's are, and
    /// the records behind it are counted lost.
    pub(crate) fn drain(&mut self, limit: Duration) -> bool {
        let until = Instant::now() + limit;
        while !self.idle() && Instant::now() < until {
            std::thread::sleep(REFUSAL_DRAIN_LOOK);
        }
        if self.idle() {
            return true;
        }
        if let Some(thread) = self.thread.take() {
            // What is on its queue is not run: the thread is given up and its job counts end here.
            self.dropped = self.dropped.saturating_add(thread.pending());
            drop(thread.abandon());
        }
        false
    }

    /// The chain position the file was left at, once the writer has written; for the tests.
    #[cfg(test)]
    pub(crate) fn checkpoint(&self) -> Option<oa_audit_core::Checkpoint> {
        self.shared
            .chain
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|audit| audit.checkpoint)
    }
}

/// One record onto the file, on the writer's thread.
fn write_one(shared: &Shared, event: Event) {
    let mut chain = shared.chain.lock().unwrap_or_else(PoisonError::into_inner);
    if chain.is_none() {
        // Started at genesis, so the file must hold no records, as for the entry chain.
        match oa_audit_log::shell::is_empty_chain(&shared.path) {
            Ok(true) => {}
            Err(oa_audit_log::shell::LogError::Io(error))
                if error.kind() == std::io::ErrorKind::NotFound => {}
            _ => {
                shared.failed.fetch_add(1, Ordering::AcqRel);
                return;
            }
        }
        let registry = match crate::entry_audit::unit_registry(crate::positions::MAX_NUMBER) {
            Ok(registry) => registry,
            Err(_) => {
                shared.failed.fetch_add(1, Ordering::AcqRel);
                return;
            }
        };
        *chain = Some(AlertControlAudit {
            audit_log: shared.path.clone(),
            checkpoint: oa_audit_core::genesis(),
            registry,
        });
    }
    let Some(audit) = chain.as_mut() else {
        return;
    };
    match crate::entry_audit::append_receipt(&audit.audit_log, audit.checkpoint, event) {
        Ok((checkpoint, _)) => {
            audit.checkpoint = checkpoint;
            shared.written.fetch_add(1, Ordering::AcqRel);
        }
        Err(_) => {
            shared.failed.fetch_add(1, Ordering::AcqRel);
        }
    }
}
