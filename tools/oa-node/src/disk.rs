//! The disk of a node, on a thread of its own (shell): the node's step hands it work and never waits
//! for it.
//!
//! - **Order.** The log is made durable before the marks that say what was published are written at all.
//!   A mark on the disk without the log it speaks of is, at the next start, a damaged disk.
//! - **A write that fails** (a full disk, a bad one) is the last thing the thread does: it says what
//!   failed and takes no more work. A sync that failed is not tried again, since what it left behind is
//!   not known. The part of a frame a failed write left is cut off at the next start.
//! - **A disk that hangs** holds up what waits for it and nothing else. What waits is counted, and the
//!   node stops when it is more than the limit ([`Disk::over`]).

use oa_node_check::machine::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;

/// The most bytes that wait for the disk before the node stops: about half an hour of the log at the
/// excerpt's traffic (39 kB a second with four members).
pub const MAX_WAITING: u64 = 64 * 1024 * 1024;

/// Work for the disk, done in the order it is given.
#[derive(Debug)]
// A7.2: cold enum, size guard waived: one per write
pub enum Job {
    Write {
        file: File,
        bytes: Vec<u8>,
    },
    Truncate {
        file: File,
        len: u64,
    },
    Sync {
        token: u64,
    },
    Read {
        offset: u64,
        len: u64,
    },
    /// A line of the file of checkpoints, which is for people: it is not synced.
    Line(String),
}

/// What the node's thread waits for: what the disk did, and what a link has for it.
#[derive(Debug)]
// A7.2: cold enum, size guard waived: one per sync or read
pub enum Done {
    Synced {
        token: u64,
    },
    Read {
        offset: u64,
        bytes: Vec<u8>,
    },
    Failed(String),
    /// A message of a peer waits in its queue.
    Arrived,
    /// Words of a link for the node's output.
    Said(String),
}

impl Job {
    fn bytes(&self) -> u64 {
        let len = match self {
            Self::Write { bytes, .. } => bytes.len(),
            Self::Line(line) => line.len(),
            _ => 0,
        };
        len as u64
    }
}

/// The node's end of the disk thread.
// A7.2: cold struct, size guard waived: one per process
pub struct Disk {
    jobs: Sender<Job>,
    pub done: Receiver<Done>,
    /// For the links, which wake the node in the same place.
    pub wake: Sender<Done>,
    thread: JoinHandle<()>,
    waiting: Arc<AtomicU64>,
    limit: u64,
}

impl Disk {
    /// A disk whose thread runs `work`, which stops the node when more than `limit` bytes wait.
    pub fn with(
        limit: u64,
        work: impl FnOnce(Receiver<Job>, Sender<Done>, Arc<AtomicU64>) + Send + 'static,
    ) -> io::Result<Self> {
        let ((jobs, given), (tell, done)) = (channel(), channel());
        let waiting = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&waiting);
        let wake = tell.clone();
        let thread = std::thread::Builder::new()
            .name("disk".into())
            .spawn(move || work(given, tell, counter))?;
        Ok(Self {
            jobs,
            done,
            wake,
            thread,
            waiting,
            limit,
        })
    }

    /// The disk of a node's files.
    pub fn start(files: Files) -> io::Result<Self> {
        Self::with(MAX_WAITING, |jobs, done, waiting| {
            files.run(&jobs, &done, &waiting)
        })
    }

    /// Hands the thread some work. One that has failed takes none, and has said so.
    pub fn push(&self, job: Job) {
        self.waiting.fetch_add(job.bytes(), Ordering::Relaxed);
        let _ = self.jobs.send(job);
    }

    /// The bytes given and not yet written.
    pub fn waiting(&self) -> u64 {
        self.waiting.load(Ordering::Relaxed)
    }

    /// Whether the thread has ended.
    pub fn gone(&self) -> bool {
        self.thread.is_finished()
    }

    /// Whether more waits than may.
    pub fn over(&self) -> bool {
        self.waiting() > self.limit
    }
}

/// A file and where its next byte goes.
// A7.2: cold struct, size guard waived: one per file of a node
pub struct Tail {
    pub file: std::fs::File,
    pub len: u64,
}

impl Tail {
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.file.write_all_at(bytes, self.len)?;
        self.len += bytes.len() as u64;
        Ok(())
    }

    fn truncate(&mut self, len: u64) -> io::Result<()> {
        self.file.set_len(len)?;
        self.len = len;
        Ok(())
    }

    /// The bytes from `offset`, `len` of them or as many as there are.
    fn read(&self, offset: u64, len: u64) -> io::Result<Vec<u8>> {
        let there = self.len.saturating_sub(offset).min(len);
        let mut bytes = vec![0; usize::try_from(there).map_err(io::Error::other)?];
        self.file.read_exact_at(&mut bytes, offset)?;
        Ok(bytes)
    }
}

/// The files of a node, open for this program alone while they live.
// A7.2: cold struct, size guard waived: one per process
pub struct Files {
    pub log: Tail,
    pub marks: Tail,
    pub lines: Tail,
    /// Locked, so that a second program does not write the same files.
    pub lock: std::fs::File,
    /// Marks that wait for the log to be durable.
    pub held: Vec<u8>,
}

impl Files {
    fn run(mut self, jobs: &Receiver<Job>, done: &Sender<Done>, waiting: &AtomicU64) {
        while let Ok(job) = jobs.recv() {
            let bytes = job.bytes();
            let answer = match self.carry_out(job) {
                Ok(answer) => answer,
                Err(error) => {
                    let _ = done.send(Done::Failed(error.to_string()));
                    return;
                }
            };
            waiting.fetch_sub(bytes, Ordering::Relaxed);
            if let Some(answer) = answer {
                let _ = done.send(answer);
            }
        }
    }

    fn carry_out(&mut self, job: Job) -> io::Result<Option<Done>> {
        match job {
            Job::Write {
                file: File::Log,
                bytes,
            } => self.log.write(&bytes)?,
            Job::Write {
                file: File::Marks,
                bytes,
            } => self.held.extend_from_slice(&bytes),
            Job::Truncate {
                file: File::Log,
                len,
            } => self.log.truncate(len)?,
            Job::Truncate {
                file: File::Marks,
                len,
            } => self.marks.truncate(len)?,
            Job::Line(line) => self.lines.write(line.as_bytes())?,
            Job::Read { offset, len } => {
                let bytes = self.log.read(offset, len)?;
                return Ok(Some(Done::Read { offset, bytes }));
            }
            Job::Sync { token } => {
                self.log.file.sync_data()?;
                self.marks.write(&std::mem::take(&mut self.held))?;
                self.marks.file.sync_data()?;
                return Ok(Some(Done::Synced { token }));
            }
        }
        Ok(None)
    }
}
