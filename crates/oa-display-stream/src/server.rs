//! The engine's end of the stream: accepts displays on a Unix socket, queues each frame for each
//! display, and collects what the displays send back. The engine's call, [`Server::publish`],
//! never waits for a socket.

use crate::codec::{read_message, write_message, Kind, HELLO_MAGIC, HELLO_VERSION};
use std::collections::VecDeque;
use std::io;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The bounds of a server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// Frames queued for one display; one more drops the oldest of them. At least 1.
    pub queue_depth: usize,
    /// The largest frame sent to a display; a larger one is not queued and is counted.
    pub max_frame: usize,
    /// Messages from displays held until the engine takes them; one more drops the oldest.
    pub max_incoming: usize,
    /// How long a write to a display may wait before the display is disconnected.
    pub write_timeout: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            queue_depth: 4,
            max_frame: 4 * 1024 * 1024,
            max_incoming: 1024,
            write_timeout: Duration::from_secs(5),
        }
    }
}

/// What came from a display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IncomingKind {
    /// The display said hello; the bytes are empty.
    Connected,
    Request,
    Report,
    Refused,
    /// The display's answer to a question of the silence rule (the kit's), as
    /// [`crate::encode_silence`] writes it.
    Silence,
    /// The display is gone (it closed, failed, sent what is not a message, or stopped reading).
    Disconnected,
}

/// One message from one display.
#[derive(Clone, Debug)]
pub struct Incoming {
    pub display: u64,
    pub kind: IncomingKind,
    pub bytes: Vec<u8>,
    /// When the server read it.
    pub at: Instant,
}

/// What the server counts for one display.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DisplayStats {
    pub display: u64,
    pub position: u32,
    pub connected: bool,
    /// Frames the engine offered this display.
    pub offered: u64,
    /// Frames written to its socket.
    pub sent: u64,
    /// Frames dropped from its queue because it was behind.
    pub dropped: u64,
    /// Frames not queued because they were over the size bound.
    pub oversize: u64,
    pub bytes_sent: u64,
    /// Messages it sent that were taken, and messages dropped because the engine had not taken
    /// the ones before.
    pub received: u64,
    pub received_dropped: u64,
}

enum Out {
    Frame(Arc<[u8]>),
    Drive(Vec<u8>),
    /// The display's clock reads this from now on (the kit's).
    Clock(u64),
    /// Say what the silence rule shows (the kit's).
    Ask,
}

struct Queue {
    items: VecDeque<Out>,
    closed: bool,
}

#[derive(Default)]
struct Counters {
    position: AtomicU32,
    offered: AtomicU64,
    sent: AtomicU64,
    dropped: AtomicU64,
    oversize: AtomicU64,
    bytes_sent: AtomicU64,
    received: AtomicU64,
    received_dropped: AtomicU64,
    /// Frames dropped since the last frame written, told to the display with the next.
    skipped: AtomicU32,
    gone: AtomicBool,
}

struct Display {
    id: u64,
    queue: Mutex<Queue>,
    wake: Condvar,
    counters: Counters,
    stream: UnixStream,
}

impl Display {
    fn stats(&self) -> DisplayStats {
        let c = &self.counters;
        DisplayStats {
            display: self.id,
            position: c.position.load(Ordering::Relaxed),
            connected: !c.gone.load(Ordering::Relaxed),
            offered: c.offered.load(Ordering::Relaxed),
            sent: c.sent.load(Ordering::Relaxed),
            dropped: c.dropped.load(Ordering::Relaxed),
            oversize: c.oversize.load(Ordering::Relaxed),
            bytes_sent: c.bytes_sent.load(Ordering::Relaxed),
            received: c.received.load(Ordering::Relaxed),
            received_dropped: c.received_dropped.load(Ordering::Relaxed),
        }
    }

    /// Queues a frame for the display, dropping the oldest frame when the queue is full. The lock
    /// is held for a push and nothing else: the writer takes it for a pop.
    fn offer(&self, frame: Arc<[u8]>, depth: usize) {
        let c = &self.counters;
        c.offered.fetch_add(1, Ordering::Relaxed);
        let mut q = lock(&self.queue);
        if q.closed {
            return;
        }
        let queued = q
            .items
            .iter()
            .filter(|o| matches!(o, Out::Frame(_)))
            .count();
        if queued >= depth.max(1) {
            if let Some(at) = q.items.iter().position(|o| matches!(o, Out::Frame(_))) {
                q.items.remove(at);
            }
            c.dropped.fetch_add(1, Ordering::Relaxed);
            c.skipped.fetch_add(1, Ordering::Relaxed);
        }
        q.items.push_back(Out::Frame(frame));
        drop(q);
        self.wake.notify_one();
    }

    fn close(&self) {
        self.counters.gone.store(true, Ordering::Relaxed);
        lock(&self.queue).closed = true;
        self.wake.notify_all();
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A thread that panicked holding a lock left a queue that is still a queue.
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The displays that are gone whose counts are kept, the newest: one that connects again and again
/// through a long session must not fill the memory.
const GONE_KEPT: usize = 256;

struct Shared {
    config: Config,
    displays: Mutex<Vec<Arc<Display>>>,
    finished: Mutex<VecDeque<DisplayStats>>,
    incoming: Mutex<VecDeque<Incoming>>,
    stopping: AtomicBool,
    next_id: AtomicU64,
}

impl Shared {
    fn push_incoming(&self, display: &Display, kind: IncomingKind, bytes: Vec<u8>) {
        let mut q = lock(&self.incoming);
        if q.len() >= self.config.max_incoming.max(1) {
            q.pop_front();
            display
                .counters
                .received_dropped
                .fetch_add(1, Ordering::Relaxed);
        }
        q.push_back(Incoming {
            display: display.id,
            kind,
            bytes,
            at: Instant::now(),
        });
    }

    fn gone(&self, display: &Arc<Display>) {
        if display.counters.gone.swap(true, Ordering::Relaxed) {
            return;
        }
        display.close();
        lock(&self.displays).retain(|d| d.id != display.id);
        let mut stats = display.stats();
        stats.connected = false;
        let mut finished = lock(&self.finished);
        if finished.len() >= GONE_KEPT {
            finished.pop_front();
        }
        finished.push_back(stats);
        drop(finished);
        self.push_incoming(display, IncomingKind::Disconnected, Vec::new());
    }
}

/// The engine's end of the stream.
pub struct Server {
    shared: Arc<Shared>,
    accept: Option<JoinHandle<()>>,
}

impl Server {
    /// Listens on the Unix socket at `path`, readable and writable by its owner alone. The path may
    /// hold the socket of an engine that is dead, which is taken over; it is refused when something
    /// answers there or it is no socket.
    pub fn bind(path: &Path, config: Config) -> io::Result<Server> {
        let listener = crate::claim::listen(path)?;
        listener.set_nonblocking(true)?;
        let shared = Arc::new(Shared {
            config,
            displays: Mutex::new(Vec::new()),
            finished: Mutex::new(VecDeque::new()),
            incoming: Mutex::new(VecDeque::new()),
            stopping: AtomicBool::new(false),
            next_id: AtomicU64::new(1),
        });
        let for_accept = Arc::clone(&shared);
        let accept = std::thread::spawn(move || accept_loop(&listener, &for_accept));
        Ok(Server {
            shared,
            accept: Some(accept),
        })
    }

    /// Offers `frame` to every display that is connected and returns. With no display connected it
    /// does nothing at all. It takes a lock for each display for the length of a push; it never
    /// waits for a socket.
    pub fn publish(&self, frame: &[u8]) {
        let displays = lock(&self.shared.displays);
        if displays.is_empty() {
            return;
        }
        if frame.len() > self.shared.config.max_frame {
            for d in displays.iter() {
                d.counters.offered.fetch_add(1, Ordering::Relaxed);
                d.counters.oversize.fetch_add(1, Ordering::Relaxed);
            }
            return;
        }
        let shared: Arc<[u8]> = Arc::from(frame);
        for d in displays.iter() {
            d.offer(Arc::clone(&shared), self.shared.config.queue_depth);
        }
    }

    /// Asks a display to make an entry (for the conformance kit); false when it is not connected.
    pub fn drive(&self, display: u64, request: &[u8]) -> bool {
        self.queue_for(display, Out::Drive(request.to_vec()))
    }

    /// Gives a display's clock a reading, in order with the frames sent to it (for the conformance
    /// kit); false when it is not connected.
    pub fn clock(&self, display: u64, mono_ns: u64) -> bool {
        self.queue_for(display, Out::Clock(mono_ns))
    }

    /// Asks a display what it shows of the silence rule (for the conformance kit); the answer
    /// comes back as an [`IncomingKind::Silence`]. False when it is not connected.
    pub fn ask(&self, display: u64) -> bool {
        self.queue_for(display, Out::Ask)
    }

    fn queue_for(&self, display: u64, item: Out) -> bool {
        let displays = lock(&self.shared.displays);
        let Some(d) = displays.iter().find(|d| d.id == display) else {
            return false;
        };
        lock(&d.queue).items.push_back(item);
        d.wake.notify_one();
        true
    }

    /// Moves what the displays have sent, oldest first, to `out`.
    pub fn take_incoming(&self, out: &mut Vec<Incoming>) {
        out.extend(lock(&self.shared.incoming).drain(..));
    }

    /// The ids of the displays connected now.
    pub fn connected(&self) -> Vec<u64> {
        lock(&self.shared.displays).iter().map(|d| d.id).collect()
    }

    /// What the server counts for each display connected and for the last 256 gone, in the order they
    /// came.
    pub fn stats(&self) -> Vec<DisplayStats> {
        let mut all: Vec<_> = lock(&self.shared.finished).iter().copied().collect();
        all.extend(lock(&self.shared.displays).iter().map(|d| d.stats()));
        all.sort_by_key(|s| s.display);
        all
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.stopping.store(true, Ordering::Relaxed);
        let displays: Vec<_> = lock(&self.shared.displays).clone();
        for d in displays {
            d.close();
        }
        if let Some(handle) = self.accept.take() {
            let _ = handle.join();
        }
    }
}

fn accept_loop(listener: &UnixListener, shared: &Arc<Shared>) {
    while !shared.stopping.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let shared = Arc::clone(shared);
                std::thread::spawn(move || handshake(stream, &shared));
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// Reads the hello, then starts the display's two threads.
fn handshake(stream: UnixStream, shared: &Arc<Shared>) {
    let Ok(mut reader) = stream.try_clone() else {
        return;
    };
    let _ = reader.set_read_timeout(Some(Duration::from_secs(5)));
    let Ok((Kind::Hello, hello)) = read_message(&mut reader, 64) else {
        return;
    };
    let version = hello
        .get(4..6)
        .and_then(|b| <[u8; 2]>::try_from(b).ok())
        .map(u16::from_le_bytes);
    let position = hello
        .get(6..10)
        .and_then(|b| <[u8; 4]>::try_from(b).ok())
        .map(u32::from_le_bytes);
    if hello.get(..4) != Some(&HELLO_MAGIC[..]) || version != Some(HELLO_VERSION) {
        return;
    }
    let _ = reader.set_read_timeout(None);
    let _ = stream.set_write_timeout(Some(shared.config.write_timeout));
    let display = Arc::new(Display {
        id: shared.next_id.fetch_add(1, Ordering::Relaxed),
        queue: Mutex::new(Queue {
            items: VecDeque::new(),
            closed: false,
        }),
        wake: Condvar::new(),
        counters: Counters::default(),
        stream,
    });
    display
        .counters
        .position
        .store(position.unwrap_or(0), Ordering::Relaxed);
    lock(&shared.displays).push(Arc::clone(&display));
    shared.push_incoming(&display, IncomingKind::Connected, Vec::new());
    let writer = Arc::clone(&display);
    let for_writer = Arc::clone(shared);
    std::thread::spawn(move || write_loop(&writer, &for_writer));
    read_loop(&mut reader, &display, shared);
}

fn write_loop(display: &Arc<Display>, shared: &Arc<Shared>) {
    let Ok(mut stream) = display.stream.try_clone() else {
        shared.gone(display);
        return;
    };
    loop {
        let item = {
            let mut q = lock(&display.queue);
            loop {
                if let Some(item) = q.items.pop_front() {
                    break Some(item);
                }
                if q.closed {
                    break None;
                }
                q = display.wake.wait(q).unwrap_or_else(|e| e.into_inner());
            }
        };
        let Some(item) = item else { break };
        let result = match &item {
            Out::Frame(frame) => {
                let skipped = display.counters.skipped.swap(0, Ordering::Relaxed);
                let r = write_message(&mut stream, Kind::Frame, &[&skipped.to_le_bytes(), frame]);
                if r.is_ok() {
                    display.counters.sent.fetch_add(1, Ordering::Relaxed);
                    display
                        .counters
                        .bytes_sent
                        .fetch_add(frame.len() as u64, Ordering::Relaxed);
                }
                r
            }
            Out::Drive(request) => write_message(&mut stream, Kind::Drive, &[request]),
            Out::Clock(ns) => write_message(&mut stream, Kind::Clock, &[&ns.to_le_bytes()]),
            Out::Ask => write_message(&mut stream, Kind::Ask, &[]),
        };
        if result.is_err() {
            break;
        }
    }
    shared.gone(display);
}

fn read_loop(stream: &mut UnixStream, display: &Arc<Display>, shared: &Arc<Shared>) {
    // A request or a report is far smaller than a frame: a megabyte is more than either holds.
    const MAX_FROM_DISPLAY: usize = 1024 * 1024;
    // The first message that cannot be read, or is not one a display sends, ends the display.
    while let Ok((kind, bytes)) = read_message(stream, MAX_FROM_DISPLAY) {
        let kind = match kind {
            Kind::Request => IncomingKind::Request,
            Kind::Report => IncomingKind::Report,
            Kind::Refused => IncomingKind::Refused,
            Kind::Silence => IncomingKind::Silence,
            // A display sends nothing else after its hello.
            _ => break,
        };
        display.counters.received.fetch_add(1, Ordering::Relaxed);
        shared.push_incoming(display, kind, bytes);
    }
    shared.gone(display);
}
