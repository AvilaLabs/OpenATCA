//! The link to each peer (shell): one Unix socket for a pair, carrying a hello and then the node's
//! messages, each a length and that many bytes. Who a message is from is the socket it came on.
//!
//! **The node's step never waits for a peer.** What it sends goes in the peer's queue, and two threads
//! for each peer do the rest: one connects, reads and decodes, one writes. What a peer can cost:
//!
//! - **Slow:** its own queue. Over [`OUT_MAX`] the oldest message goes, and is counted.
//! - **Signing large summaries whose reports it never gives:** half of a link. The other nodes ask each
//!   other for them again each second, and each answer is up to 1 MiB for a window. So a node sends its
//!   own words first, and the summaries it passes on after them, a member's in turn, each one that waits
//!   once, and no more than half of what the peer reads.
//! - **Hanging:** the socket is closed when it takes nothing, or stops inside a message, for [`STALL`].
//! - **Sending what is no message, or one over [`MAX_FRAME`]:** the socket is closed before the length is
//!   believed. Each close is said with its reason, and the next connection waits, twice as long each time.
//! - **Sending without end:** [`IN_RATE`] bytes are read of it for each second of the recording, which its
//!   honest traffic goes by, and [`IN_MAX`] wait, in a queue of its own. The node takes one message of each
//!   peer in turn, after its disk, its timer and its feed.
//!
//! A message for a peer with no connection is lost and counted: the state machine asks again for what it
//! needs. Nothing here shows who is at the other end of a socket (`marks`).

use crate::disk::Done;
use oa_node_check::machine::wire::{message_bytes, message_of};
use oa_node_check::machine::Message;
use oa_node_check::sim::real::RealEngine;
use oa_node_check::EventLeaf;
use std::collections::{BTreeMap, VecDeque};
use std::io::{self, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The most bytes of a message: the largest is a summary of 32,768 leaves, 1 MiB of hashes.
pub const MAX_FRAME: usize = (1 << 20) + (64 << 10);
/// The most bytes that wait to be sent to a peer, and that wait of it for the node.
pub const OUT_MAX: u64 = 8 << 20;
pub const IN_MAX: u64 = 4 << 20;
/// The bytes read of a peer for each second of the recording.
pub const IN_RATE: u64 = 1 << 20;
/// What a message counts for besides its bytes, so that many small ones have a bound too.
const MESSAGE_COST: u64 = 256;
/// How long a peer may take nothing, or be inside one message.
pub const STALL: Duration = Duration::from_secs(5);
/// The wait before the next connection: from the first, doubling to the last. One that lasted as long as
/// the last wait begins again at the first.
const FIRST_WAIT: Duration = Duration::from_secs(1);
const LAST_WAIT: Duration = Duration::from_secs(30);

type Said = Message<EventLeaf>;

/// Which end of the socket this node is.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: one per peer
pub enum End {
    /// It connects to the socket at this path.
    Dial(PathBuf),
    /// It makes the socket `peer-N.sock` in its own folder.
    Listen,
}

// A7.2: cold struct, size guard waived: one per queue of a peer
struct Queue<T> {
    items: VecDeque<(T, u64)>,
    bytes: u64,
}

impl<T> Queue<T> {
    fn new() -> Self {
        Self {
            items: VecDeque::new(),
            bytes: 0,
        }
    }

    fn push(&mut self, item: T, cost: u64) {
        self.items.push_back((item, cost));
        self.bytes += cost;
    }

    fn pop(&mut self) -> Option<T> {
        let (item, cost) = self.items.pop_front()?;
        self.bytes -= cost;
        Some(item)
    }
}

// A7.2: cold struct, size guard waived: one per peer
struct Out {
    open: bool,
    /// The node's own words.
    own: Queue<Vec<u8>>,
    /// The summaries of other members that it passes on, by member.
    passed: BTreeMap<usize, Queue<Vec<u8>>>,
    /// The member one was last passed on of, and when the next may be.
    last: usize,
    pass_at: Instant,
    lost: u64,
}

impl Out {
    fn new() -> Self {
        Self {
            open: false,
            own: Queue::new(),
            passed: BTreeMap::new(),
            last: 0,
            pass_at: Instant::now(),
            lost: 0,
        }
    }

    /// Puts a message in the queue it belongs in: `of` is the member whose summary is passed on.
    fn push(&mut self, of: Option<usize>, bytes: Vec<u8>) {
        let queue = match of {
            Some(member) => self.passed.entry(member).or_insert_with(Queue::new),
            None => &mut self.own,
        };
        if of.is_some() && queue.items.iter().any(|(waits, _)| *waits == bytes) {
            return;
        }
        let cost = cost(&bytes);
        queue.push(bytes, cost);
        while self.own.bytes + self.passed.values().map(|q| q.bytes).sum::<u64>() > OUT_MAX {
            let most = self.passed.values_mut().max_by_key(|q| q.bytes);
            let most = most.filter(|q| q.bytes > 0);
            most.unwrap_or(&mut self.own).pop();
            self.lost += 1;
        }
    }

    /// The next message to send to a peer that reads `pace` bytes in a second. If there is none now, how
    /// long until there is, when one waits.
    fn pop(&mut self, pace: u64) -> Result<Vec<u8>, Option<Duration>> {
        if let Some(frame) = self.own.pop() {
            return Ok(frame);
        }
        let mut members = self.passed.range(self.last + 1..).chain(&self.passed);
        let next = members.find(|(_, q)| q.bytes > 0);
        let member = next.map(|(member, _)| *member).ok_or(None)?;
        let now = Instant::now();
        if now < self.pass_at {
            return Err(Some(self.pass_at - now));
        }
        let frame = self.passed.get_mut(&member).and_then(Queue::pop);
        let frame = frame.ok_or(None)?;
        self.last = member;
        self.pass_at = now + time_of(cost(&frame), pace / 2);
        Ok(frame)
    }

    fn close(&mut self) {
        let was = std::mem::replace(self, Self::new());
        let passed: usize = was.passed.values().map(|q| q.items.len()).sum();
        self.lost = was.lost + (was.own.items.len() + passed) as u64;
    }
}

/// What the node's thread and the two threads of a peer share.
// A7.2: cold struct, size guard waived: one per peer
struct Peer {
    number: usize,
    out: Mutex<Out>,
    /// A message waits to be sent, or the connection is closed.
    to_send: Condvar,
    inbox: Mutex<Queue<Said>>,
    /// The node took a message.
    room: Condvar,
    /// Where the node waits for its disk and its peers.
    wake: Sender<Done>,
    /// The bytes read of it in a second.
    pace: u64,
}

fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The node's end of its links.
// A7.2: cold struct, size guard waived: one per process
pub struct Link {
    me: usize,
    peers: Vec<Arc<Peer>>,
    /// The peer whose turn it is.
    turn: usize,
}

impl Link {
    /// Links to `ends`, in the node's own `folder`. `hello` gives what the member it is given would say
    /// first: a connection on which the peer says anything else is closed. `rate` is the seconds of the
    /// recording in a second.
    pub fn start(
        ends: &BTreeMap<usize, End>,
        folder: &Path,
        hello: impl Fn(usize) -> String,
        me: usize,
        rate: u32,
        wake: &Sender<Done>,
    ) -> io::Result<Self> {
        let mut peers = Vec::new();
        for (number, end) in ends {
            let peer = Arc::new(Peer {
                number: *number,
                out: Mutex::new(Out::new()),
                to_send: Condvar::new(),
                inbox: Mutex::new(Queue::new()),
                room: Condvar::new(),
                wake: wake.clone(),
                pace: IN_RATE * u64::from(rate),
            });
            let socket: Box<dyn FnMut() -> io::Result<UnixStream> + Send> = match end {
                End::Dial(path) => {
                    let path = path.clone();
                    Box::new(move || UnixStream::connect(&path))
                }
                End::Listen => {
                    // One that is there was left by a node that was killed: the folder is locked.
                    let path = folder.join(format!("peer-{number}.sock"));
                    match std::fs::remove_file(&path) {
                        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
                        _ => {}
                    }
                    let listener = UnixListener::bind(&path)?;
                    Box::new(move || listener.accept().map(|(stream, _)| stream))
                }
            };
            let (mine, theirs) = (hello(me), hello(*number));
            let served = Arc::clone(&peer);
            std::thread::Builder::new()
                .name(format!("peer {number}"))
                .spawn(move || served.serve(socket, mine.as_bytes(), theirs.as_bytes()))?;
            peers.push(peer);
        }
        Ok(Self { me, peers, turn: 0 })
    }

    /// Puts a message in the queue of the peer it is for.
    pub fn send(&self, to: usize, message: &Said) {
        let Some(peer) = self.peers.iter().find(|p| p.number == to) else {
            return;
        };
        let bytes = message_bytes::<RealEngine>(message);
        let mut out = held(&peer.out);
        if !out.open || bytes.len() > MAX_FRAME {
            out.lost += 1;
            return;
        }
        let passed = match message {
            Message::Summary { member, .. } if *member != self.me => Some(*member),
            _ => None,
        };
        out.push(passed, bytes);
        peer.to_send.notify_one();
    }

    /// A message of the next peer that has one, and whom it is from.
    pub fn take(&mut self) -> Option<(usize, Said)> {
        for step in 0..self.peers.len() {
            let at = (self.turn + step) % self.peers.len();
            let peer = self.peers.get(at)?;
            if let Some(message) = held(&peer.inbox).pop() {
                peer.room.notify_one();
                self.turn = at + 1;
                return Some((peer.number, message));
            }
        }
        None
    }

    /// Whether a message waits.
    pub fn waiting(&self) -> bool {
        self.peers.iter().any(|p| held(&p.inbox).bytes > 0)
    }

    /// How many peers there are, how many are connected, and how many messages to them were lost.
    pub fn stand(&self) -> (usize, usize, u64) {
        let (mut open, mut lost) = (0, 0);
        for peer in &self.peers {
            let out = held(&peer.out);
            open += usize::from(out.open);
            lost += out.lost;
        }
        (self.peers.len(), open, lost)
    }
}

fn cost(bytes: &[u8]) -> u64 {
    bytes.len() as u64 + MESSAGE_COST
}

fn time_of(cost: u64, pace: u64) -> Duration {
    Duration::from_micros(cost * 1_000_000 / pace)
}

impl Peer {
    fn say(&self, words: &str) {
        let words = format!("LINK TO NODE {} {words}", self.number);
        let _ = self.wake.send(Done::Said(words));
    }

    fn serve(
        &self,
        mut socket: impl FnMut() -> io::Result<UnixStream>,
        mine: &[u8],
        theirs: &[u8],
    ) {
        let (mut wait, mut said) = (FIRST_WAIT, String::new());
        loop {
            let begun = Instant::now();
            let why = match socket() {
                Ok(stream) => self.connected(&stream, mine, theirs),
                Err(e) => format!("NOT MADE: {e}"),
            };
            if why != said || begun.elapsed() >= FIRST_WAIT {
                self.say(&format!("{why}."));
            }
            said = why;
            if begun.elapsed() >= LAST_WAIT {
                wait = FIRST_WAIT;
            }
            std::thread::sleep(wait);
            wait = (wait * 2).min(LAST_WAIT);
        }
    }

    /// Carries messages until the connection is closed, and says why it was.
    fn connected(&self, mut stream: &UnixStream, mine: &[u8], theirs: &[u8]) -> String {
        let begun = stream
            .set_write_timeout(Some(STALL))
            .and_then(|()| write_frame(&mut stream, mine))
            .and_then(|()| stream.try_clone());
        let writing = match begun {
            Ok(writing) => writing,
            Err(e) => return format!("CLOSED: {e}"),
        };
        match read_frame(stream, Some(Instant::now() + STALL)) {
            Ok(hello) if hello == theirs => {}
            Ok(_) => return "CLOSED: IT IS NOT THAT NODE OF THIS NETWORK".into(),
            Err(why) => return format!("CLOSED: {why}"),
        }
        held(&self.out).open = true;
        self.say("OPEN.");
        let why = std::thread::scope(|threads| {
            let writer = threads.spawn(|| self.write(writing));
            let why = self.read(stream);
            held(&self.out).close();
            self.to_send.notify_one();
            let _ = stream.shutdown(Shutdown::Both);
            // A peer that takes nothing is closed by the writer, which the reader sees as an end.
            writer.join().ok().flatten().unwrap_or(why)
        });
        format!("CLOSED: {why}")
    }

    /// Sends what is put in the queue until the connection is closed. Says so if the peer took nothing.
    fn write(&self, mut stream: UnixStream) -> Option<String> {
        loop {
            let frame = {
                let mut out = held(&self.out);
                loop {
                    if !out.open {
                        return None;
                    }
                    // An hour is as good as no end: it looks again and waits on.
                    let wait = match out.pop(self.pace) {
                        Ok(frame) => break frame,
                        Err(wait) => wait.unwrap_or(Duration::from_secs(3_600)),
                    };
                    let waited = self.to_send.wait_timeout(out, wait);
                    out = waited.unwrap_or_else(PoisonError::into_inner).0;
                }
            };
            if let Err(e) = write_frame(&mut stream, &frame) {
                let _ = stream.shutdown(Shutdown::Both);
                return timed_out(&e).then(|| "IT TOOK NOTHING FOR 5 S".into());
            }
        }
    }

    /// Reads the peer's messages into its queue until the connection ends, and says why it did.
    fn read(&self, stream: &UnixStream) -> String {
        let mut paid_until = Instant::now();
        loop {
            let bytes = match read_frame(stream, None) {
                Ok(bytes) => bytes,
                Err(why) => return why,
            };
            let Some(message) = message_of::<RealEngine>(&bytes) else {
                return "IT SENT WHAT IS NO MESSAGE".into();
            };
            let cost = cost(&bytes);
            let mut inbox = held(&self.inbox);
            while inbox.bytes + cost > IN_MAX {
                inbox = self
                    .room
                    .wait(inbox)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            inbox.push(message, cost);
            drop(inbox);
            let _ = self.wake.send(Done::Arrived);
            let now = Instant::now();
            paid_until = paid_until.max(now) + time_of(cost, self.pace);
            std::thread::sleep((paid_until - now).saturating_sub(Duration::from_secs(1)));
        }
    }
}

fn timed_out(e: &io::Error) -> bool {
    matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

fn write_frame(stream: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    let len = u32::try_from(bytes.len()).map_err(io::Error::other)?;
    stream.write_all(&len.to_le_bytes())?;
    stream.write_all(bytes)
}

/// The next message's bytes, or why there is none. It is to be whole by `until`, and without one within
/// [`STALL`] of its first byte.
fn read_frame(stream: &UnixStream, mut until: Option<Instant>) -> Result<Vec<u8>, String> {
    let mut len = [0u8; 4];
    fill(stream, &mut len, &mut until)?;
    let len = usize::try_from(u32::from_le_bytes(len)).unwrap_or(usize::MAX);
    if len > MAX_FRAME {
        return Err(format!(
            "IT SENT A MESSAGE OF {len} BYTES, OVER {MAX_FRAME}"
        ));
    }
    let mut bytes = vec![0; len];
    fill(stream, &mut bytes, &mut until)?;
    Ok(bytes)
}

fn fill(
    mut stream: &UnixStream,
    mut bytes: &mut [u8],
    until: &mut Option<Instant>,
) -> Result<(), String> {
    while !bytes.is_empty() {
        let left = until.map(|at| at.saturating_duration_since(Instant::now()));
        let read = match left {
            Some(Duration::ZERO) => Err(ErrorKind::TimedOut.into()),
            left => stream
                .set_read_timeout(left)
                .and_then(|()| stream.read(bytes)),
        };
        match read {
            Ok(0) => return Err("IT ENDED".into()),
            Ok(n) => {
                bytes = bytes.get_mut(n..).unwrap_or_default();
                until.get_or_insert_with(|| Instant::now() + STALL);
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) if timed_out(&e) => return Err("IT STOPPED INSIDE A MESSAGE FOR 5 S".into()),
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}
