//! The program that answers (shell): the socket of the folder, a thread for each connection, and one
//! lock over the rule and the record, so that no yes goes before its record is on the disk. The threads
//! take the lock in no order, so what is asked on an older connection is refused once a newer one was judged.
//! An engine's seat (`chair`) answers on its socket by the same threads and the same rule of the tickets.

use crate::folder::Folder;
use crate::rule::{shown, Newest, No, Record, Ticket, Witness};
use crate::wire::{Answer, Request, ASKS};
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Connections answered at once. One more is closed.
const CONNECTIONS: usize = 8;
/// A connection that says nothing for this long is closed.
const SILENT: Duration = Duration::from_secs(5);
/// Lines that wait for whoever reads standard output. More are dropped, and how many is said.
const LINES: usize = 1_024;

/// Standard output on a thread of its own: a reader that stands still does not hold the witness up.
struct Printer {
    lines: SyncSender<String>,
    dropped: u64,
}

impl Printer {
    fn start() -> io::Result<Self> {
        let (lines, shown) = sync_channel::<String>(LINES);
        std::thread::Builder::new()
            .name("lines".into())
            .spawn(move || {
                let mut out = io::stdout();
                while let Ok(line) = shown.recv() {
                    if writeln!(out, "{line}").is_err() {
                        return;
                    }
                }
            })?;
        Ok(Self { lines, dropped: 0 })
    }

    fn say(&mut self, line: String) {
        let line = match self.dropped {
            0 => line,
            n => format!("{line} {n} LINES BEFORE THIS ONE WERE NOT SHOWN."),
        };
        match self.lines.try_send(line) {
            Ok(()) => self.dropped = 0,
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => self.dropped += 1,
        }
    }
}

/// Which connections a voter gives tickets to and what on them it still judges. Behind its lock.
pub(crate) struct Door {
    /// The ticket of the last connection.
    ticket: Ticket,
    newest: Newest,
}

impl Door {
    pub(crate) fn new() -> io::Result<Self> {
        let ticket = Ticket {
            start: random()?,
            count: 0,
        };
        Ok(Self {
            ticket,
            newest: Newest::default(),
        })
    }

    pub(crate) fn next_ticket(&mut self) -> Ticket {
        self.ticket.count += 1;
        self.ticket
    }

    /// Whether what came on the connection of `given` is judged at all.
    pub(crate) fn admits(&mut self, request: &Request, carried: Ticket, given: Ticket) -> bool {
        match request {
            Request::Question(asked) => self.newest.takes(asked.engine, carried, given),
            Request::Ended(_) => carried == given,
        }
    }
}

/// What answers on a socket: the witness, or an engine's seat.
pub(crate) trait Voter: Send + Sync + 'static {
    /// The ticket of a new connection, none when it can give no more.
    fn ticket(&self) -> Option<Ticket>;
    /// The answer to what was asked, and why the program must end. `None` closes the connection.
    fn answer(
        &self,
        request: &Request,
        carried: Ticket,
        given: Ticket,
    ) -> Option<(Answer, Option<String>)>;
    /// Told why the program must end, once the answer that goes with it is sent.
    fn lost(&self, why: String);
}

/// What the lock is over.
struct State {
    witness: Witness,
    folder: Folder,
    printer: Printer,
    /// A write has failed: what is on the disk is no longer known, so nothing more is said yes to.
    failed: bool,
    door: Door,
}

impl State {
    /// The answer to a request, and why the program must end if the record could not be written.
    fn answer(&mut self, request: &Request, start: Instant) -> (Answer, Option<String>) {
        let mut why = None;
        let (number, result) = match request {
            Request::Question(asked) => {
                let now = start.elapsed();
                let result = match self.witness.judge(asked, now) {
                    _ if self.failed => Err(No::Disk),
                    Err(no) => Err(no),
                    Ok(written) => match written.map_or(Ok(()), |r| self.folder.write(&r)) {
                        Ok(()) => {
                            if let Some(after) = written {
                                self.tell(&after);
                            }
                            // The yes binds from its sending, which is after the write.
                            self.witness.said_yes(written, asked.run, start.elapsed());
                            Ok(())
                        }
                        Err(e) => {
                            self.failed = true;
                            why = Some(format!("the record cannot be written: {e}"));
                            Err(No::Disk)
                        }
                    },
                };
                (asked.number, result)
            }
            Request::Ended(word) => {
                let result = match self.failed {
                    true => Err(No::Disk),
                    false => self.witness.ended(word, start.elapsed()),
                };
                (word.number, result)
            }
        };
        let answer = Answer {
            no: result.err(),
            record: self.witness.record,
            number,
            whole: false,
        };
        (answer, why)
    }

    /// A line for each thing of the record that `after` changes.
    fn tell(&mut self, after: &Record) {
        let Record {
            term,
            engine,
            alone,
            ..
        } = *after;
        let before = self.witness.record;
        match before {
            None => self.printer.say(format!(
                "enrolled: engine {engine} serves term {}",
                shown(term)
            )),
            Some(held) if held.term != term => self
                .printer
                .say(format!("term {}: engine {engine} serves", shown(term))),
            Some(_) => {}
        }
        if alone != before.is_some_and(|held| held.alone) {
            let what = if alone { "begun" } else { "ended" };
            self.printer.say(format!(
                "ALONE {what}: engine {engine}, term {}",
                shown(term)
            ));
        }
    }
}

struct Shared {
    state: Mutex<State>,
    /// Taken once the folder is held: the witness that had it before has said its last yes.
    start: Instant,
    /// Why the program must end.
    lost: SyncSender<String>,
}

impl Voter for Shared {
    // A thread that ended while it held the lock leaves the witness saying nothing.
    fn ticket(&self) -> Option<Ticket> {
        Some(self.state.lock().ok()?.door.next_ticket())
    }

    fn answer(
        &self,
        request: &Request,
        carried: Ticket,
        given: Ticket,
    ) -> Option<(Answer, Option<String>)> {
        let mut state = self.state.lock().ok()?;
        // One that was given up may be read after a newer one; it gets no answer.
        let admitted = state.door.admits(request, carried, given);
        admitted.then(|| state.answer(request, self.start))
    }

    fn lost(&self, why: String) {
        // The channel holds the one reason there can be.
        let _ = self.lost.try_send(why);
    }
}

/// Answers on `dir/witness.sock` until the program is ended. It returns only when it cannot go on.
pub fn run(dir: &Path) -> Result<(), String> {
    let (folder, record) = Folder::open(dir)?;
    let start = Instant::now();
    let at = |e: io::Error| format!("{}: {e}", dir.display());
    let listener = bind(dir, "witness.sock").map_err(at)?;
    let mut printer =
        Printer::start().map_err(|e| format!("the thread of standard output: {e}"))?;
    let held = match record {
        Some(r) => format!(
            "engine {} serves term {}{}",
            r.engine,
            shown(r.term),
            if r.alone { ", ALONE" } else { "" }
        ),
        None => "no record".into(),
    };
    printer.say(format!("witness started: {held}"));
    let (lost, why) = sync_channel(1);
    let shared = Arc::new(Shared {
        state: Mutex::new(State {
            witness: Witness::new(record),
            folder,
            printer,
            failed: false,
            door: Door::new().map_err(|e| format!("/dev/urandom: {e}"))?,
        }),
        start,
        lost,
    });
    listen(listener, shared).map_err(|e| format!("the thread of the socket: {e}"))?;
    let why = why.recv().map_err(|e| e.to_string())?;
    // The last lines are written if somebody reads them.
    std::thread::sleep(Duration::from_millis(100));
    Err(why)
}

/// 8 bytes of `/dev/urandom`.
pub fn random() -> io::Result<u64> {
    let mut bytes = [0; 8];
    oa_sealed::open(Path::new("/dev/urandom"))?.read_exact(&mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}

/// The socket `name` of a folder that is held, so that one that is there is of a program that is gone.
pub(crate) fn bind(dir: &Path, name: &str) -> io::Result<UnixListener> {
    let socket = dir.join(name);
    match fs::remove_file(&socket) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let listener = UnixListener::bind(&socket)?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Answers what is asked on `listener` by `voter`, on threads of its own.
pub(crate) fn listen<V: Voter>(listener: UnixListener, voter: Arc<V>) -> io::Result<()> {
    std::thread::Builder::new()
        .name("accept".into())
        .spawn(move || accept(&listener, &voter))?;
    Ok(())
}

/// Gives each connection its thread. Only this adds to the count, so the limit holds.
fn accept<V: Voter>(listener: &UnixListener, voter: &Arc<V>) {
    let open = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            // Out of descriptors, say: it is tried again and not at once.
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        if open.load(Ordering::SeqCst) >= CONNECTIONS {
            continue;
        }
        // Given here, in the order of accepting: a later connection has a higher count.
        let Some(given) = voter.ticket() else {
            continue;
        };
        open.fetch_add(1, Ordering::SeqCst);
        let (theirs, counted) = (Arc::clone(voter), Arc::clone(&open));
        let spawned = std::thread::Builder::new()
            .name("connection".into())
            .spawn(move || {
                connection(&stream, &*theirs, given);
                counted.fetch_sub(1, Ordering::SeqCst);
            });
        if spawned.is_err() {
            open.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// Reads and answers until the other end is gone, silent or wrong. Nothing is read or sent under the lock.
fn connection<V: Voter>(mut stream: &UnixStream, voter: &V, given: Ticket) {
    let timed = stream
        .set_read_timeout(Some(SILENT))
        .and_then(|()| stream.set_write_timeout(Some(SILENT)));
    if timed.is_err() {
        return;
    }
    // The voter speaks first: what is asked on this connection says so.
    if stream.write_all(&given.encode()).is_err() {
        return;
    }
    let mut bytes = [0; ASKS];
    while stream.read_exact(&mut bytes).is_ok() {
        let Some((request, carried)) = Request::decode(&bytes) else {
            return;
        };
        let Some((answer, why)) = voter.answer(&request, carried, given) else {
            return;
        };
        let sent = stream.write_all(&answer.encode()).is_ok();
        if let Some(why) = why {
            voter.lost(why);
        }
        if !sent {
            return;
        }
    }
}
