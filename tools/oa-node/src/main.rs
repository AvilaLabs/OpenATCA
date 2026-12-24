//! `oa-node run FILE`: runs a node of the network on a recording, with the settings of the file
//! (tools/oa-node/README.md). It writes a line on standard output for each thing a person should know,
//! and ends with status 1 and the reason when it stops.

use oa_node::clock::Clock;
use oa_node::disk::Disk;
use oa_node::host::{first_window, identity, Host, Past};
use oa_node::{config, folder, recording};
use std::io::Write;
use std::process::ExitCode;
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const USAGE: &str = "usage: oa-node run FILE";
/// Lines that wait for whoever reads standard output. More are dropped, and how many is said.
const LINES: usize = 1_024;

/// Standard output on a thread of its own: a reader that stands still does not hold the node up.
struct Printer {
    lines: SyncSender<String>,
    dropped: u64,
}

impl Printer {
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

fn run(args: &[String]) -> Result<(), String> {
    let start = Instant::now();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "the computer's clock is before 1970")?;
    let now_ms = i64::try_from(now.as_millis()).map_err(|_| "the computer's clock is wrong")?;
    let [command, file] = args else {
        return Err(USAGE.into());
    };
    if command != "run" {
        return Err(USAGE.into());
    }
    let settings = config::load(file.as_ref())?;
    let recording = recording::load(&settings.input_log)?;
    let ends = (recording.cutoffs.front(), recording.cutoffs.back());
    let (Some((first_ns, _)), Some((last_ns, _))) = ends else {
        return Err("the recording holds no cutoff".into());
    };
    let clock = Clock {
        first_ns: *first_ns,
        last_ns: *last_ns,
        started_ms: now_ms.saturating_sub(settings.time_zero_ms),
        rate: settings.rate,
    };
    let folder = folder::open(
        &settings.directory,
        &identity(&settings, first_window(&recording)?),
    )?;
    let past = Past {
        // A node that joins is not the first of its network: it shows what it computes before it counts.
        fresh: folder.fresh && !settings.joins,
        log: folder.log,
        marks: folder.marks,
        lines: folder.lines,
    };
    let disk = Disk::start(folder.files).map_err(|e| format!("the disk thread: {e}"))?;
    let (lines, shown) = sync_channel::<String>(LINES);
    std::thread::Builder::new()
        .name("lines".into())
        .spawn(move || {
            let mut out = std::io::stdout();
            while let Ok(line) = shown.recv() {
                if writeln!(out, "{line}").is_err() {
                    return;
                }
            }
        })
        .map_err(|e| format!("the thread of standard output: {e}"))?;
    let mut printer = Printer { lines, dropped: 0 };
    let mut host = Host::start(&settings, clock, recording, past, disk, start.elapsed())?;
    let why = host.run(start, |line| printer.say(line));
    // The last lines are written if somebody reads them.
    std::thread::sleep(Duration::from_millis(100));
    Err(why)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("oa-node: {error}");
            ExitCode::FAILURE
        }
    }
}
