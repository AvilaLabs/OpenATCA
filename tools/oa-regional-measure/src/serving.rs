//! A session served as it happens, and the standby that takes it over (OA-REG-139). Shell (B1, B3, B7).
//!
//! Two processes on one machine hear the same feed: the synthetic load, one cutoff a second of the wall
//! clock. `--serve LOG` steps it and logs it. `--standby LOG DIR` follows that log, and with
//! `--feed-from` hears the feed as well and goes on when the first process is gone.
//!
//! Each says one line for a frame it has made, with the wall clock when it was made: `frame`, its number,
//! its receipt second, the milliseconds and the state digest. The standby says `taken` and the
//! milliseconds when the session has become its own, before its first frame. On its input `close` ends the session it
//! serves, and `switch` orders the standby to go on when the session is closed.

use oa_regional_session::commands::read_stamp;
use oa_regional_session::host_faults::HostWatch;
use oa_regional_session::input_log::{Applied, Evidence};
use oa_regional_session::input_log_file::FileLog;
use oa_regional_session::runtime::{regional_adaptation_sha256, RegionalRuntime};
use oa_regional_session::scale_load::{LoadSpec, ScaleLoad};
use oa_regional_session::scale_run::{centre_for, new_runtime, profile_for};
use oa_regional_session::standby::{serve, stand_by, Own};
use oa_regional_session::ReceiptBatch;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::Duration;

/// The options of the two processes.
#[derive(Clone, Debug, Default)]
pub struct ServingArgs {
    /// Serve a session and log it here.
    serve: Option<PathBuf>,
    /// The standby (OA-REG-137): follow this live log, with a log of its own in this new directory.
    standby: Option<(PathBuf, PathBuf)>,
    /// The wall second, from 1970, that the feed counts its cutoffs from.
    feed_from: Option<i64>,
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
        let ended = if let Some(log) = &self.serve {
            let feed = feed().ok_or_else(|| "--serve needs --feed-from".to_owned());
            feed.and_then(|feed| serve_session(load, render, log, feed))
        } else {
            let (log, own_dir) = self.standby.as_ref()?;
            standby(load, render, log, own_dir, feed())
        };
        Some(match ended {
            Ok(code) => code,
            Err(reason) => {
                eprintln!("regional-scale-load: {reason}");
                ExitCode::from(1)
            }
        })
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

/// What has come on the input of this process.
#[derive(Default)]
struct Told {
    close: AtomicBool,
    switch: AtomicBool,
}

impl Told {
    /// Listens on a thread of its own for as long as the input is open.
    fn listen() -> Arc<Self> {
        let told = Arc::new(Self::default());
        let heard = Arc::clone(&told);
        std::thread::spawn(move || {
            for line in std::io::stdin().lines().map_while(Result::ok) {
                match line.trim() {
                    "close" => heard.close.store(true, Ordering::Release),
                    "switch" => heard.switch.store(true, Ordering::Release),
                    _ => {}
                }
            }
        });
        told
    }
}

/// The line of one frame, or the reason there is none.
fn say(runtime: &RegionalRuntime, applied: &Applied) {
    let (Some(frame), Evidence::Frame { state, .. }) =
        (runtime.presentation_frame(), &applied.evidence)
    else {
        println!("refused\t{}", applied.evidence.line());
        return;
    };
    let second = frame.header.engine_time_ns / 1_000_000_000;
    println!(
        "frame\t{}\t{second}\t{}\t{}",
        frame.header.sequence,
        read_stamp().wall_ms,
        oa_sha256::to_hex(state)
    );
}

fn serve_session(
    load: LoadSpec,
    render: bool,
    path: &Path,
    feed: Receiver<ReceiptBatch>,
) -> Result<ExitCode, String> {
    let mut runtime = new_runtime(centre_for(load.variant), profile_for(render), false)?;
    let mut log = FileLog::create(path, regional_adaptation_sha256(&runtime))?;
    oa_regional_session::input_log_audit::start(&mut log, &mut runtime)?;
    let told = Told::listen();
    let next = || {
        feed.recv()
            .ok()
            .filter(|_| !told.close.load(Ordering::Acquire))
    };
    serve(&mut runtime, &mut log, HostWatch::new(), next, &mut say);
    let summary = log.finish();
    println!("{}", summary.line());
    Ok(ExitCode::from(u8::from(summary.stop.is_some())))
}

fn standby(
    load: LoadSpec,
    render: bool,
    log: &Path,
    own_dir: &Path,
    feed: Option<Receiver<ReceiptBatch>>,
) -> Result<ExitCode, String> {
    let runtime = new_runtime(centre_for(load.variant), profile_for(render), false)?;
    let told = Told::listen();
    let own = feed.map(|feed| Own {
        feed,
        ordered: &told.switch,
        closed: &told.close,
        taken: &mut || println!("taken\t{}", read_stamp().wall_ms),
        shown: &mut say,
        // This program's session takes no entries. One it follows that has a chain is said to lack it.
        old_chain: None,
    });
    let followed = stand_by(runtime, log, own_dir, own).map_err(|why| format!("standby: {why}"))?;
    println!("{}", followed.text());
    Ok(ExitCode::from(u8::from(!followed.in_step())))
}
