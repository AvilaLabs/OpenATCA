//! A session served as it happens, and the standby that takes it over (OA-REG-139). Shell (B1, B3, B7).
//!
//! Two processes on one machine hear the same feed: the synthetic load, one cutoff a second of the wall
//! clock. `--serve LOG` steps it and logs it. `--standby LOG DIR` follows that log, and with
//! `--feed-from` hears the feed as well and goes on when the first process is gone.
//!
//! Each says one line for a frame it has made, with the wall clock when it was made: `frame`, its number,
//! its receipt second, the milliseconds and the state digest. While it follows, the standby says
//! one at each cutoff it has from the log and at each its feed gives: `follows`, the receipt second of the
//! last it has from the log, and `ordered` once it has the order to go on. It says `taken` and the
//! milliseconds when the session has become its own, before its first frame. On its input `close` ends
//! the session it serves, and `switch` orders the standby to go on when the session is closed. A supervisor
//! (`--supervised`) also says `standby` and `no standby`, and its end closes the input.
//!
//! With `--displays SOCKET` the engine that serves offers its frames there, and its first line says where, or
//! that it offers none. The standby opens the path of the engine it follows when the session is its own.

use crate::offer::{where_line, Offer};
use oa_regional_session::commands::read_stamp;
use oa_regional_session::host_faults::{Cover, HostWatch};
use oa_regional_session::input_log::{Applied, Evidence};
use oa_regional_session::input_log_file::FileLog;
use oa_regional_session::runtime::{regional_adaptation_sha256, RegionalRuntime};
use oa_regional_session::scale_load::{LoadSpec, ScaleLoad};
use oa_regional_session::scale_run::{centre_for, new_runtime, profile_for};
use oa_regional_session::standby::{serve, stand_by, Own};
use oa_regional_session::ReceiptBatch;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, SyncSender};
use std::sync::Arc;
use std::time::Duration;

/// What a supervisor says to the engine that serves: whether a standby in step is there.
pub(crate) const STANDBY: &str = "standby";
pub(crate) const NO_STANDBY: &str = "no standby";

/// The options of the two processes.
#[derive(Clone, Debug, Default)]
pub struct ServingArgs {
    /// Serve a session and log it here.
    serve: Option<PathBuf>,
    /// The standby (OA-REG-137): follow this live log, with a log of its own in this new directory.
    standby: Option<(PathBuf, PathBuf)>,
    /// Keep a session served by two engines, with their files in this new directory (OA-REG-140).
    supervise: Option<PathBuf>,
    /// A supervisor holds this process's input.
    supervised: bool,
    /// The wall second, from 1970, that the feed counts its cutoffs from.
    feed_from: Option<i64>,
    /// Offer the frames to displays on this socket (OA-DIF-056).
    displays: Option<PathBuf>,
}

impl ServingArgs {
    /// Takes `flag` and what it needs from `rest`, if it is one of these options.
    pub fn accept(
        &mut self,
        flag: &str,
        rest: &mut impl Iterator<Item = String>,
    ) -> Result<bool, String> {
        let mut path = || {
            let given = rest.next().map(PathBuf::from);
            given.ok_or_else(|| format!("{flag} needs a path"))
        };
        match flag {
            "--serve" => self.serve = Some(path()?),
            "--displays" => self.displays = Some(path()?),
            "--supervised" => self.supervised = true,
            "--supervise" => self.supervise = Some(path()?),
            "--standby" => self.standby = Some((path()?, path()?)),
            "--feed-from" => {
                let second = rest.next().and_then(|text| text.parse().ok());
                self.feed_from = Some(second.ok_or("--feed-from needs a wall second")?);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Runs the process asked for, if one was: `last` is the last cutoff of the feed.
    pub fn run(&self, load: LoadSpec, last: u32, render: bool) -> Option<ExitCode> {
        let feed = || self.feed_from.map(|from| feed(load, from, last));
        let ended = if let Some(dir) = &self.supervise {
            self.supervised(dir, load, last, render)
        } else if let Some(log) = &self.serve {
            let feed = feed().ok_or_else(|| "--serve needs --feed-from".to_owned());
            feed.and_then(|feed| self.serve_session(load, render, log, feed))
        } else {
            let (log, own_dir) = self.standby.as_ref()?;
            self.standby(load, render, log, own_dir, feed())
        };
        Some(match ended {
            Ok(code) => code,
            Err(reason) => {
                eprintln!("regional-scale-load: {reason}");
                ExitCode::from(1)
            }
        })
    }

    /// Serves a session until its feed ends or it is closed.
    fn serve_session(
        &self,
        load: LoadSpec,
        render: bool,
        path: &Path,
        feed: Receiver<ReceiptBatch>,
    ) -> Result<ExitCode, String> {
        let displays = self.displays.as_deref();
        let offer = Offer::start(displays)?;
        let mut runtime = new_runtime(centre_for(load.variant), profile_for(render), false)?;
        let mut log = FileLog::create(path, regional_adaptation_sha256(&runtime))?;
        log.go_on_in_new_files();
        oa_regional_session::input_log_audit::start(&mut log, &mut runtime)?;
        let (told, says) = (Told::listen(self.supervised), Says::new());
        says.line(where_line(displays));
        let next = || {
            feed.recv()
                .ok()
                .filter(|_| !told.close.load(Ordering::Acquire))
        };
        // A session started by hand has no standby on purpose, and says so once.
        let cover = || self.supervised.then(|| told.cover());
        let mut shown =
            |runtime: &RegionalRuntime, applied: &Applied| says.shown(&offer, runtime, applied);
        serve(
            &mut runtime,
            &mut log,
            HostWatch::new(),
            next,
            &mut shown,
            &cover,
        );
        // Before the log's lock, which lets the standby go on.
        let displays = offer.end();
        let summary = log.finish();
        says.end(format!("{displays}\n{}", summary.line()));
        Ok(ExitCode::from(u8::from(summary.stop.is_some())))
    }

    /// Follows a session, and serves it when it has become this process's own.
    fn standby(
        &self,
        load: LoadSpec,
        render: bool,
        log: &Path,
        own_dir: &Path,
        feed: Option<Receiver<ReceiptBatch>>,
    ) -> Result<ExitCode, String> {
        // One with no feed makes no frame.
        let displays = self.displays.as_ref().filter(|_| feed.is_some());
        let runtime = new_runtime(centre_for(load.variant), profile_for(render), false)?;
        let (told, says) = (Told::listen(self.supervised), Says::new());
        says.line(where_line(displays.map(PathBuf::as_path)));
        let offer = Offer::default();
        let mut at = |applied: Option<i64>| {
            if let Some(applied) = applied {
                let order = if told.switch.load(Ordering::Acquire) {
                    "\tordered"
                } else {
                    ""
                };
                says.line(format!("follows\t{}{order}", second_of(applied)));
            }
        };
        let mut taken = || {
            if let Some(path) = displays {
                offer.take_over(path.clone());
            }
            says.line(format!("taken\t{}", read_stamp().wall_ms));
        };
        let mut shown =
            |runtime: &RegionalRuntime, applied: &Applied| says.shown(&offer, runtime, applied);
        let cover = || Some(told.cover());
        let own = feed.map(|feed| Own {
            feed,
            at: &mut at,
            ordered: &told.switch,
            closed: &told.close,
            taken: &mut taken,
            shown: &mut shown,
            // This program's session takes no entries. One it follows that has a chain is said to lack it.
            old_chain: None,
            cover: &cover,
        });
        let followed =
            stand_by(runtime, log, own_dir, own).map_err(|why| format!("standby: {why}"))?;
        says.end(format!("{}\n{}", offer.end(), followed.text()));
        Ok(ExitCode::from(u8::from(!followed.in_step())))
    }

    /// Runs the supervisor, whose engines take the options this program was given.
    fn supervised(
        &self,
        dir: &Path,
        load: LoadSpec,
        last: u32,
        render: bool,
    ) -> Result<ExitCode, String> {
        let from = self.feed_from.ok_or("--supervise needs --feed-from")?;
        let mut options = Vec::new();
        for (name, value) in [
            ("--feed-from", from.to_string()),
            ("--seconds", last.to_string()),
            ("--aircraft", load.aircraft.to_string()),
            ("--seed", load.seed.to_string()),
            ("--variant", load.variant.name().to_owned()),
        ] {
            options.extend([name.to_owned(), value]);
        }
        if let Some(path) = &self.displays {
            let path = path.to_str().ok_or("--displays needs a path in UTF-8")?;
            options.extend(["--displays".to_owned(), path.to_owned()]);
        }
        options.push("--supervised".to_owned());
        options.extend(render.then(|| "--render".to_owned()));
        crate::supervisor::Supervised { dir, options }.run()
    }
}

/// The load as a feed that does not wait for whoever hears it: cutoff `n` comes `n` seconds after the
/// wall second `from`. One that has passed is not given again.
fn feed(load: LoadSpec, from: i64, last: u32) -> Receiver<ReceiptBatch> {
    let (heard, feed) = channel();
    std::thread::spawn(move || {
        let load = ScaleLoad::new(load);
        for second in 1..=last {
            let due_ms = from.saturating_add(i64::from(second)).saturating_mul(1_000);
            let Ok(wait) = u64::try_from(due_ms.saturating_sub(read_stamp().wall_ms)) else {
                continue;
            };
            std::thread::sleep(Duration::from_millis(wait));
            // A load that cannot give its cutoff ends the feed, as a feed that is lost does.
            let Ok(batch) = load.batch(second) else {
                return;
            };
            if heard.send(batch).is_err() {
                return;
            }
        }
    });
    feed
}

/// The lines this process says, written by a thread of their own. An engine goes on when whoever reads
/// them is gone, and makes no frame late for one who does not: what the thread cannot take is dropped.
struct Says {
    lines: SyncSender<String>,
    writer: std::thread::JoinHandle<()>,
}

/// The lines that wait for a reader, a minute of them.
const LINES_WAITING: usize = 60;

impl Says {
    fn new() -> Self {
        let (lines, waiting) = sync_channel::<String>(LINES_WAITING);
        let writer = std::thread::spawn(move || {
            for line in waiting {
                if writeln!(std::io::stdout(), "{line}").is_err() {
                    return;
                }
            }
        });
        Self { lines, writer }
    }

    fn line(&self, line: String) {
        let _ = self.lines.try_send(line);
    }

    /// Says `last`, after all that waits.
    fn end(self, last: String) {
        let _ = self.lines.send(last);
        drop(self.lines);
        let _ = self.writer.join();
    }

    /// Gives a frame to the displays, then says its line, or the reason there is none.
    fn shown(&self, offer: &Offer, runtime: &RegionalRuntime, applied: &Applied) {
        if matches!(applied.evidence, Evidence::Frame { .. }) {
            offer.frame(runtime.presentation_bytes());
        }
        self.line(frame_line(runtime, applied));
    }
}

/// What has come on the input of this process.
#[derive(Default)]
struct Told {
    close: AtomicBool,
    switch: AtomicBool,
    /// The last the supervisor said of the standby, if it has said anything.
    standby: AtomicBool,
    no_standby: AtomicBool,
    /// No supervisor holds the input: none did, or it is closed.
    alone: AtomicBool,
}

impl Told {
    /// Listens on a thread of its own for as long as the input is open.
    fn listen(supervised: bool) -> Arc<Self> {
        let told = Arc::new(Self {
            alone: AtomicBool::new(!supervised),
            ..Self::default()
        });
        let heard = Arc::clone(&told);
        std::thread::spawn(move || {
            // seal-allow: the words of whoever started this program, on its own input; no file
            for line in std::io::stdin().lines().map_while(Result::ok) {
                match line.trim() {
                    "close" => heard.close.store(true, Ordering::Release),
                    "switch" => heard.switch.store(true, Ordering::Release),
                    word @ (STANDBY | NO_STANDBY) => {
                        heard
                            .no_standby
                            .store(word == NO_STANDBY, Ordering::Release);
                        heard.standby.store(word == STANDBY, Ordering::Release);
                    }
                    _ => {}
                }
            }
            heard.alone.store(true, Ordering::Release);
        });
        told
    }

    /// What stands behind this engine. With no supervisor and no word of a standby there is none: only a
    /// supervisor starts one.
    fn cover(&self) -> Cover {
        let supervisor = !self.alone.load(Ordering::Acquire);
        Cover {
            supervisor,
            standby: self.standby.load(Ordering::Acquire)
                || (supervisor && !self.no_standby.load(Ordering::Acquire)),
        }
    }
}

fn frame_line(runtime: &RegionalRuntime, applied: &Applied) -> String {
    let (Some(frame), Evidence::Frame { state, .. }) =
        (runtime.presentation_frame(), &applied.evidence)
    else {
        return format!("refused\t{}", applied.evidence.line());
    };
    let second = second_of(frame.header.engine_time_ns);
    format!(
        "frame\t{}\t{second}\t{}\t{}",
        frame.header.sequence,
        read_stamp().wall_ms,
        oa_sha256::to_hex(state)
    )
}

fn second_of(ns: i64) -> i64 {
    ns.div_euclid(1_000_000_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Derivation: a supervisor starts a standby, so an engine it has just started takes both to be there
    // until it is told. When the supervisor is gone the last it said of the standby stands. An engine that
    // no supervisor started has neither.
    // REQ: OA-REG-140
    #[test]
    fn an_engine_knows_its_cover_by_its_supervisor_and_what_that_last_said_of_the_standby() {
        let cover = |alone, standby, no_standby| {
            let told = Told {
                alone: AtomicBool::new(alone),
                standby: AtomicBool::new(standby),
                no_standby: AtomicBool::new(no_standby),
                ..Told::default()
            };
            let cover = told.cover();
            (cover.supervisor, cover.standby)
        };
        assert_eq!(cover(false, false, false), (true, true));
        assert_eq!(cover(false, false, true), (true, false));
        assert_eq!(cover(false, true, false), (true, true));
        assert_eq!(cover(true, true, false), (false, true));
        assert_eq!(cover(true, false, true), (false, false));
        assert_eq!(cover(true, false, false), (false, false));
    }
}
