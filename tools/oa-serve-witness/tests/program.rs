//! The program as it is run: real processes, asked over their socket, killed and started again.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use oa_serve_witness::rule::{No, Question, Ticket};
use oa_serve_witness::wire::{Answer, Request, ANSWERS, GREETS};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// No test waits for a time: each waits for what it asks for, and this long at most.
const LIMIT: Duration = Duration::from_secs(30);

/// A folder of this process under the temporary directory, removed when it goes out of use.
struct Fresh(PathBuf);

impl Fresh {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("oa-witness-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Fresh {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A process that is killed when a test ends, a test that fails included.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn program(command: &str, dir: &Path) -> Command {
    let mut program = Command::new(env!("CARGO_BIN_EXE_oa-serve-witness"));
    program.arg(command).arg(dir).stdin(Stdio::null());
    program
}

fn witness(dir: &Path) -> Running {
    let mut command = program("run", dir);
    Running(command.stdout(Stdio::null()).spawn().unwrap())
}

/// A connection and the ticket the witness gave it.
struct Line {
    stream: UnixStream,
    ticket: Ticket,
}

fn line(dir: &Path) -> Line {
    let stream = connect(dir);
    let ticket = greeted(&stream).expect("no ticket");
    Line { stream, ticket }
}

/// The ticket of a new connection, none when it was closed instead.
fn greeted(mut stream: &UnixStream) -> Option<Ticket> {
    let mut bytes = [0; GREETS];
    stream.read_exact(&mut bytes).ok()?;
    Ticket::decode(&bytes)
}

/// A connection to the witness of `dir`, waited for.
fn connect(dir: &Path) -> UnixStream {
    let start = Instant::now();
    loop {
        match UnixStream::connect(dir.join("witness.sock")) {
            Ok(stream) => {
                stream.set_read_timeout(Some(LIMIT)).unwrap();
                return stream;
            }
            Err(e) => assert!(start.elapsed() < LIMIT, "no witness: {e}"),
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn ask(line: &Line, engine: u8, term: u64, enrol: bool) -> Answer {
    let mut stream = &line.stream;
    let question = Request::Question(Question {
        session: [7; 16],
        number: term,
        engine,
        run: u64::from(engine) + 6,
        term,
        alone: false,
        enrol,
    });
    stream.write_all(&question.encode(line.ticket)).unwrap();
    let mut bytes = [0; ANSWERS];
    stream.read_exact(&mut bytes).unwrap();
    let answer = Answer::decode(&bytes).unwrap();
    assert_eq!(answer.number, term);
    answer
}

/// Asks until the witness is no longer bound, and gives that answer.
fn ask_until_free(line: &Line, engine: u8, term: u64) -> Answer {
    let start = Instant::now();
    loop {
        let answer = ask(line, engine, term, false);
        if answer.no != Some(No::Bound) {
            return answer;
        }
        assert!(start.elapsed() < LIMIT, "still bound");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Whether the witness has not closed this connection, on which it owes nothing.
fn still_open(mut stream: &UnixStream) -> bool {
    stream.set_nonblocking(true).unwrap();
    let read = stream.read(&mut [0]);
    stream.set_nonblocking(false).unwrap();
    matches!(read, Err(e) if e.kind() == ErrorKind::WouldBlock)
}

// REQ: OA-REG-143
#[test]
fn a_witness_that_is_killed_keeps_its_record_and_says_no_to_the_other_for_a_while() {
    let dir = Fresh::new("killed");
    let first = witness(&dir.0);
    let stream = line(&dir.0);
    assert_eq!(ask(&stream, 1, 1, false).no, Some(No::NotEnrolled));
    assert_eq!(ask(&stream, 1, 1, true).no, None);
    assert_eq!(ask(&stream, 1, 1, false).no, None);
    drop(first);
    let started = Instant::now();
    let _again = witness(&dir.0);
    let stream = line(&dir.0);
    assert_eq!(ask(&stream, 2, 2, false).no, Some(No::Bound));
    assert_eq!(ask_until_free(&stream, 2, 2).no, None);
    assert!(started.elapsed() >= Duration::from_millis(1_500));
    assert_eq!(ask(&stream, 1, 1, false).no, Some(No::OldTerm));
}

// REQ: OA-REG-143
#[test]
fn no_yes_goes_out_when_the_record_cannot_be_written() {
    let dir = Fresh::new("disk");
    let mut running = witness(&dir.0);
    let stream = line(&dir.0);
    assert_eq!(ask(&stream, 1, 1, true).no, None);
    std::fs::create_dir(dir.0.join("record.part")).unwrap();
    let answer = ask_until_free(&stream, 2, 2);
    assert_eq!(answer.no, Some(No::Disk));
    assert_eq!(answer.record.map(|r| (r.term, r.engine)), Some((1, 1)));
    let start = Instant::now();
    let status = loop {
        if let Some(status) = running.0.try_wait().unwrap() {
            break status;
        }
        assert!(start.elapsed() < LIMIT, "the witness goes on");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(status.code(), Some(1));
    let shown = program("show", &dir.0).output().unwrap();
    let shown = String::from_utf8_lossy(&shown.stdout);
    assert!(shown.contains("\nterm 1\nengine 1\n"), "{shown}");
}

// REQ: OA-REG-143
#[test]
fn a_second_program_on_the_folder_is_refused_and_the_first_still_answers() {
    let dir = Fresh::new("twice");
    let _first = witness(&dir.0);
    assert_eq!(ask(&line(&dir.0), 1, 1, true).no, None);
    let second = program("run", &dir.0).output().unwrap();
    assert_eq!(second.status.code(), Some(1));
    let why = String::from_utf8_lossy(&second.stderr);
    assert!(why.contains("another program"), "{why}");
    assert_eq!(ask(&line(&dir.0), 1, 1, false).no, None);
}

// REQ: OA-REG-143
#[test]
fn a_connection_that_stops_or_says_nonsense_does_not_hold_up_another() {
    let dir = Fresh::new("stalled");
    let _running = witness(&dir.0);
    let start = Instant::now();
    loop {
        let mut stalled = connect(&dir.0);
        stalled.write_all(&[0; 10]).unwrap();
        let mut wrong = connect(&dir.0);
        assert!(greeted(&wrong).is_some());
        wrong.write_all(&[0x55; 64]).unwrap();
        let third = line(&dir.0);
        assert_eq!(ask(&third, 1, 1, true).no, None);
        assert_eq!(ask(&third, 1, 1, false).no, None);
        assert!(matches!(wrong.read(&mut [0]), Ok(0)), "nonsense is kept");
        // The third was answered while the first was still waited on. On a slow machine the first
        // may have run out of its 5 s by now, and then it is tried again.
        if greeted(&stalled).is_some() && still_open(&stalled) {
            break;
        }
        assert!(
            start.elapsed() < LIMIT,
            "answers wait for a stalled connection"
        );
    }
}

// REQ: OA-REG-143
#[test]
fn a_ninth_connection_is_closed_at_once() {
    let dir = Fresh::new("ninth");
    let _running = witness(&dir.0);
    let start = Instant::now();
    loop {
        let eight: Vec<UnixStream> = (0..8).map(|_| connect(&dir.0)).collect();
        // Each is answered, so each has its thread.
        let answered = eight.iter().all(answers);
        let mut ninth = connect(&dir.0);
        let closed = greeted(&ninth).is_none() && ninth.read(&mut [0]).unwrap_or(0) == 0;
        if answered && closed && eight.iter().all(still_open) {
            break;
        }
        assert!(start.elapsed() < LIMIT, "no limit of eight");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Whether a question on this connection is answered; false when it was closed instead.
fn answers(mut stream: &UnixStream) -> bool {
    let Some(ticket) = greeted(stream) else {
        return false;
    };
    let question = Request::Question(Question {
        session: [7; 16],
        number: 1,
        engine: 1,
        run: 7,
        term: 1,
        alone: false,
        enrol: true,
    });
    stream.write_all(&question.encode(ticket)).is_ok()
        && stream.read_exact(&mut [0; ANSWERS]).is_ok()
}

// REQ: OA-REG-143
#[test]
fn a_question_on_an_older_connection_than_one_judged_is_not_answered() {
    let dir = Fresh::new("late");
    let _running = witness(&dir.0);
    let older = line(&dir.0);
    let newer = line(&dir.0);
    assert!(newer.ticket.count > older.ticket.count);
    assert_eq!(ask(&newer, 1, 2, true).no, None);
    // It would be a yes, and would change the record.
    let asked = Request::Question(Question {
        session: [7; 16],
        number: 9,
        engine: 1,
        run: 7,
        term: 3,
        alone: false,
        enrol: false,
    });
    let mut stream = &older.stream;
    stream.write_all(&asked.encode(older.ticket)).unwrap();
    assert!(matches!(stream.read(&mut [0; ANSWERS]), Ok(0)), "answered");
    // One that carries the ticket of another connection is not answered either.
    let third = line(&dir.0);
    let mut stream = &third.stream;
    stream.write_all(&asked.encode(newer.ticket)).unwrap();
    assert!(matches!(stream.read(&mut [0; ANSWERS]), Ok(0)), "answered");
    let held = ask(&newer, 1, 2, false);
    assert_eq!(
        held.record.map(|r| r.term),
        Some(2),
        "a late one was judged"
    );
}
