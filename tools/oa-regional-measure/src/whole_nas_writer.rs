//! The writer thread of a whole-NAS run's record files (OA-REG-097, row w2-67). Shell (B1, B3).
//!
//! The step thread makes no file or stderr call for the run's records: each write goes, owning
//! what it writes, over a bounded queue to one thread that makes them in the order they were
//! handed over. A full queue makes the step wait, which its margin shows; nothing is dropped. The
//! first write that fails is read by the step at its next update and ends the run, as a write that
//! failed on the step did.

use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

/// Writes the queue holds: about half a minute of a paced run's updates.
const QUEUE_WRITES: usize = 64;

type Job = Box<dyn FnOnce() -> Result<(), String> + Send + 'static>;

/// The lock of what a recorder shares with its writes. The writer holds it while it writes; the
/// step takes it only for buffers the writer is not using, or once the queue is drained.
pub(crate) fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The writer thread and the step's side of it. A7.2: cold struct; one per run.
pub struct RecordWriter {
    send: Option<SyncSender<Job>>,
    handle: Option<JoinHandle<()>>,
    failure: Arc<Mutex<Option<String>>>,
}

impl RecordWriter {
    pub fn start() -> Result<Self, String> {
        let failure = Arc::new(Mutex::new(None));
        let theirs = Arc::clone(&failure);
        let (send, receive) = sync_channel::<Job>(QUEUE_WRITES);
        let handle = std::thread::Builder::new()
            .name("record-writer".into())
            .spawn(move || {
                for job in receive {
                    if let Err(reason) = job() {
                        lock(&theirs).get_or_insert(reason);
                    }
                }
            })
            .map_err(|e| format!("record writer: {e}"))?;
        Ok(Self {
            send: Some(send),
            handle: Some(handle),
            failure,
        })
    }

    /// Hands `write` over. A full queue makes this wait for room.
    pub fn send(
        &mut self,
        write: impl FnOnce() -> Result<(), String> + Send + 'static,
    ) -> Result<(), String> {
        self.check()?;
        let Some(send) = self.send.as_ref() else {
            return Err("the record writer is finished".into());
        };
        send.send(Box::new(write))
            .map_err(|_| "the record writer stopped".to_string())
    }

    /// The first write that failed, as the `Err`.
    pub fn check(&self) -> Result<(), String> {
        lock(&self.failure).clone().map_or(Ok(()), Err)
    }

    /// Lets every write handed over run, stops the thread and gives the first failure.
    pub fn drain(&mut self) -> Result<(), String> {
        self.send = None;
        if let Some(handle) = self.handle.take() {
            if handle.join().is_err() {
                lock(&self.failure).get_or_insert_with(|| "the record writer panicked".into());
            }
        }
        self.check()
    }
}

/// A run that ends on an error still writes what it had handed over.
impl Drop for RecordWriter {
    fn drop(&mut self) {
        let _ = self.drain();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::sync::mpsc::channel;
    use std::time::Duration;

    // Derivation: the writer is held on the first write, the queue takes QUEUE_WRITES more, and
    // the one after finds no room: its hand-over does not return until the gate opens. Every write
    // then runs, in the order handed over.
    // REQ: OA-REG-097
    #[test]
    fn a_full_queue_makes_the_step_wait_and_drops_nothing() {
        let mut writer = RecordWriter::start().unwrap();
        let (open, gate) = channel::<()>();
        let (entered, started) = channel::<()>();
        let ran = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&ran);
        writer
            .send(move || {
                let _ = entered.send(());
                let _ = gate.recv_timeout(Duration::from_secs(30));
                lock(&seen).push(0);
                Ok(())
            })
            .unwrap();
        started.recv_timeout(Duration::from_secs(10)).unwrap();
        let note = |writer: &mut RecordWriter, n: usize| {
            let seen = Arc::clone(&ran);
            writer
                .send(move || {
                    lock(&seen).push(n);
                    Ok(())
                })
                .unwrap();
        };
        for n in 1..=QUEUE_WRITES {
            note(&mut writer, n);
        }
        let (back, returned) = channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                note(&mut writer, QUEUE_WRITES + 1);
                back.send(()).unwrap();
            });
            assert!(returned.recv_timeout(Duration::from_millis(300)).is_err());
            open.send(()).unwrap();
            returned.recv_timeout(Duration::from_secs(10)).unwrap();
        });
        writer.drain().unwrap();
        assert_eq!(*lock(&ran), (0..=QUEUE_WRITES + 1).collect::<Vec<_>>());
    }

    // Derivation: the second write fails. The step reads it at its next check and its next
    // hand-over, and it is still the answer when the queue is drained; a later failure does not
    // replace it.
    // REQ: OA-REG-097
    #[test]
    fn the_first_failed_write_reaches_the_step() {
        let mut writer = RecordWriter::start().unwrap();
        writer.send(|| Ok(())).unwrap();
        writer
            .send(|| Err("updates.csv: disk full".into()))
            .unwrap();
        let _ = writer.send(|| Err("later".into()));
        assert_eq!(writer.drain(), Err("updates.csv: disk full".to_string()));
        assert_eq!(writer.check(), Err("updates.csv: disk full".to_string()));
        assert!(writer.send(|| Ok(())).is_err());
    }
}
