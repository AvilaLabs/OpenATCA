//! The engines of a served session and their supervisor, as processes a test starts, reads and ends.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

pub mod switches;

use std::io::{BufRead, BufReader, Lines, Write};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

/// The load of a small session.
pub const SMALL: [&str; 4] = ["--aircraft", "30", "--variant", "conus"];

/// This wall second, for the feed of a session that begins now.
pub fn now() -> String {
    let from = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    from.as_secs().to_string()
}

/// A process this test started, killed and waited for when dropped.
pub struct Engine {
    pub child: Child,
    pub lines: Lines<BufReader<ChildStdout>>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// One frame line: the number of the frame, its receipt second, and when it was made.
#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub number: u64,
    pub second: i64,
    pub made_ms: i64,
}

impl Engine {
    pub fn start(args: &[&str], load: &[&str], feed_from: &str, last: &str) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_regional-scale-load"))
            .args(args)
            .args(["--feed-from", feed_from, "--seconds", last])
            .args(load)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        Self { child, lines }
    }

    /// The next line that starts with `word`.
    pub fn line(&mut self, word: &str) -> Option<String> {
        self.lines
            .by_ref()
            .map_while(Result::ok)
            .find(|line| line.starts_with(word))
    }

    /// Its next frame, and none when it has ended; what else it said goes to `said`.
    pub fn frame(&mut self, said: &mut Vec<String>) -> Option<Frame> {
        for line in self.lines.by_ref().map_while(Result::ok) {
            let cells: Vec<&str> = line.split('\t').collect();
            if cells[0] == "frame" {
                return Some(Frame {
                    number: cells[1].parse().unwrap(),
                    second: cells[2].parse().unwrap(),
                    made_ms: cells[3].parse().unwrap(),
                });
            }
            said.push(line);
        }
        None
    }

    pub fn tell(&mut self, word: &str) {
        writeln!(self.child.stdin.as_mut().unwrap(), "{word}").unwrap();
    }
}

/// A supervised session as its supervisor tells it.
pub struct Session {
    pub supervisor: Engine,
    /// The process of each engine, by its number. They go on when the supervisor is gone, so they are
    /// ended here.
    pub engines: Vec<String>,
    /// The wall second its feed counts from.
    pub from: i64,
    /// What it has said that is no frame and no place of a standby, and the last of those from each engine:
    /// told when a session ends that a test still waits on.
    said: Vec<String>,
    last: std::collections::BTreeMap<String, String>,
}

impl Drop for Session {
    fn drop(&mut self) {
        // With the supervisor gone no engine is started, and what it had said names every one.
        let _ = self.supervisor.child.kill();
        let _ = self.supervisor.child.wait();
        while let Some(Ok(line)) = self.supervisor.lines.next() {
            self.note(&line);
        }
        for engine in &self.engines {
            let _ = signal("-KILL", engine);
        }
    }
}

pub fn signal(name: &str, process: &str) -> bool {
    let sent = Command::new("kill").args([name, process]).output();
    sent.is_ok_and(|sent| sent.status.success())
}

impl Session {
    /// Starts a supervised session in `dir`, with what `more` asks of its supervisor.
    pub fn start(dir: &std::path::Path, more: &[&str], load: &[&str], last: &str) -> Self {
        Self::start_from(dir, more, load, now(), last)
    }

    /// As [`Session::start`], with the feed counted from the wall second `from`.
    pub fn start_from(
        dir: &std::path::Path,
        more: &[&str],
        load: &[&str],
        from: String,
        last: &str,
    ) -> Self {
        let mut args = vec!["--supervise", dir.to_str().unwrap()];
        args.extend(more);
        Self {
            supervisor: Engine::start(&args, load, &from, last),
            engines: Vec::new(),
            from: from.parse().unwrap(),
            said: Vec::new(),
            last: std::collections::BTreeMap::new(),
        }
    }

    /// Keeps the process of an engine the supervisor names.
    pub fn note(&mut self, line: &str) {
        let cells: Vec<&str> = line.split('\t').collect();
        match cells[..] {
            [from, word @ ("frame" | "follows"), ..] => {
                let of = format!("{from} {word}");
                self.last.insert(of, line.to_owned());
            }
            _ => self.said.push(line.to_owned()),
        }
        if let ["engine", _, "serves" | "stands by", process] = cells[..] {
            if !self.engines.iter().any(|known| known == process) {
                self.engines.push(process.to_owned());
            }
        }
    }

    /// Reads on until a line of which `found` gives something.
    pub fn until<T>(&mut self, mut found: impl FnMut(&[&str]) -> Option<T>) -> T {
        loop {
            let Some(line) = self.supervisor.lines.next() else {
                let (said, last) = (&self.said, &self.last);
                panic!("the session goes on: {said:#?} {last:#?}");
            };
            let line = line.unwrap();
            self.note(&line);
            let cells: Vec<&str> = line.split('\t').collect();
            if let Some(found) = found(&cells) {
                return found;
            }
        }
    }

    /// The next frame of engine `number`, with the time it was made.
    pub fn frame_of(&mut self, number: usize) -> (i64, i64) {
        let number = number.to_string();
        self.until(|cells| match cells {
            [from, "frame", _, second, made, ..] if *from == number => {
                Some((second.parse().unwrap(), made.parse().unwrap()))
            }
            _ => None,
        })
    }

    /// Kills the supervisor and every engine, as a loss of power does, and waits until they are gone.
    pub fn lose_power(&mut self) {
        self.supervisor.child.kill().unwrap();
        self.supervisor.child.wait().unwrap();
        while let Some(Ok(line)) = self.supervisor.lines.next() {
            self.note(&line);
        }
        // The newest first, so that no standby goes on.
        for engine in self.engines.iter().rev() {
            signal("-KILL", engine);
        }
        let begun = std::time::Instant::now();
        while self.engines.iter().any(|engine| signal("-0", engine)) {
            assert!(begun.elapsed().as_secs() < 20, "an engine lives");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        self.engines.clear();
    }

    /// Waits until engine `number` says it has a cutoff of the engine before it, and reads the last
    /// frame that engine makes after `strike`: its second and when it was made.
    pub fn struck(&mut self, number: usize, strike: &str) -> (i64, i64) {
        let standby = number.to_string();
        self.until(|cells| {
            (cells.len() > 2 && cells[0] == standby && cells[1] == "follows").then_some(())
        });
        let last = self.frame_of(number - 1);
        assert!(signal(strike, &self.engines[number - 1]));
        last
    }
}
