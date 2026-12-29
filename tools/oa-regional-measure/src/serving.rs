//! A session served as it happens, and the standby that takes it over (OA-REG-139). Shell (B1, B3, B7).
//!
//! Two processes on one machine hear the same feed: the synthetic load, or with `--feed-clip FILE S` a
//! recorded clip from its second S ([`crate::serving_feed`]), one cutoff a second of the wall clock, on
//! the conflict alert preset of the switch drill. `--serve LOG` steps it and logs it; with `--resume OLD` it goes on with the session
//! of the log OLD, whose engine is gone. `--standby LOG DIR` follows that log, and with
//! `--feed-from` hears the feed as well and goes on when the first process is gone.
//!
//! Each says one line for a frame it has made, with the wall clock when it was made: `frame`, its number,
//! its receipt second, the milliseconds and the state digest. While it follows, the standby says
//! one at each cutoff it has from the log and at each its feed gives: `follows`, the receipt second of the
//! last it has from the log, and `ordered` once it has the order to go on. It says `taken` and the
//! milliseconds when the session has become its own, before its first frame. On its input `close` ends
//! the session it serves, `switch` orders the standby to go on when the session is closed, and `hand over` orders
//! an engine with a seat to close its own session for the other, or to say why not. A supervisor
//! (`--supervised`) also says `standby` and `no standby`, and its end closes the input.
//!
//! With `--displays SOCKET` the engine that serves offers its frames there, and its first line says where, or
//! that it offers none. The standby opens the path of the engine it follows when the session is its own.
//! Such a session takes the entries and reports of its displays (OA-REG-141), with the controllers of
//! `--controllers` signed in if it is given, and has the other files of its console beside its log.
//!
//! With `--seat FOLDER,1|2,OTHER_SOCKET,WITNESS_SOCKET` (OA-REG-144) the process serves only while its
//! seat says so (`serving_seat`). It says `run`, its engine and the number of this run at its start, and `stopped`, `NO YES` and the milliseconds when it has lost the
//! right, `not mine` and the term when one that is started again is not to serve; its status is then 3.
//! A `close` after a `switch` hands the session over.
//!
//! With `--other-copy SOCKET.answers` beside a seat (OA-REG-157), the socket of the sender of this process's
//! log (`oa-log-link`), an entry takes effect and a frame goes only as far as the other machine's copy has it.

use crate::mirror::Mirror;
use crate::offer::{where_line, Offer};
use crate::serving_feed::{cutoffs, Hearer, Source};
use crate::serving_seat::{self, Seated, NOT_MINE};
use crate::supervisor::UNCOVERED;
use oa_display_stream::IncomingKind;
use oa_regional_session::cli::ModelSource;
use oa_regional_session::commands::read_stamp;
use oa_regional_session::host_faults::{Cover, HostWatch};
use oa_regional_session::input_log::{Applied, Evidence};
use oa_regional_session::input_log_file::FileLog;
use oa_regional_session::input_log_recover::Resumed;
use oa_regional_session::operator::served::{Console, FromDisplay, Said};
use oa_regional_session::runtime::{regional_adaptation_sha256, RegionalRuntime};
use oa_regional_session::scale_load::{LoadSpec, LoadVariant};
use oa_regional_session::scale_run::{centre_for, new_runtime_with_ca_preset, profile_for};
use oa_regional_session::served_again::{serve_again, Again, Run};
use oa_regional_session::standby::{leave_order, serve, stand_by_from_state, Own, Seat};
use oa_regional_session::ReceiptBatch;
use oa_serve_witness::chair::Chair;
use std::cell::Cell;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, SyncSender};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// The conflict alert preset of a served session: that of the switch drill's engines, one box over the
/// whole world.
const PRESET: &[u8] = b"OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-2000,60000,9260,1000\nmax_alert_suppression_ns=60000000000\nallow_military_group_suppression=true\ninhibit_max_duration_ns=120000000000\ninhibit_max_start_ahead_ns=0\ninhibit_max_extent_e7=50000000\n";

/// The runtime of a served session, which has had no input. A standby's must be built as its live
/// session's was, or it refuses the log.
pub fn served_runtime(variant: LoadVariant, render: bool) -> Result<RegionalRuntime, String> {
    let (view, profile) = (centre_for(variant), profile_for(render));
    new_runtime_with_ca_preset(view, profile, false, PRESET)
}

/// What a supervisor says to the engine that serves: whether a standby in step is there.
pub(crate) const STANDBY: &str = "standby";
pub(crate) const NO_STANDBY: &str = "no standby";
/// The order of a switch to the engine that serves from a seat.
pub(crate) const HAND_OVER: &str = "hand over";

/// The options of the two processes.
#[derive(Clone, Debug, Default)]
pub struct ServingArgs {
    /// Serve a session and log it here.
    serve: Option<PathBuf>,
    /// The log of an engine that is gone, whose session this one goes on with (OA-REG-109).
    resume: Option<PathBuf>,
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
    /// The controllers who may sign in at those displays.
    controllers: Option<PathBuf>,
    /// The first cutoffs of the feed come faster than one a second: how many, and the milliseconds
    /// from one to the next.
    feed_fast: Option<(u32, u32)>,
    /// A recorded clip is the feed, from this second of it, in place of the synthetic load.
    feed_clip: Option<(PathBuf, u32)>,
    /// The seat of this engine, as `--seat` gave it.
    seat: Option<String>,
    /// Run no engine: hold the seat (`serving_seat::hold`), as a supervisor of one of two machines has it.
    hold_seat: bool,
    /// Where the sender of this engine's log says what the other machine has of it.
    other_copy: Option<PathBuf>,
    /// What a supervisor of one of two machines needs beside the seat.
    pair: PairArgs,
    /// The seconds between two states inside a file of the log; none are taken when not given, so
    /// that a measurement or a drill writes no more than its log.
    state_every: Option<u32>,
    /// For the tests of a supervisor: the engine stops at a frame once this file is there. A file that is
    /// not empty sticks its disk instead: from then on no sync of a log under the file's folder returns.
    hang_if: Option<PathBuf>,
    /// For a measurement: its disk is not tried between the writes of its log.
    untried: bool,
}

/// The options of a supervisor of one of two machines (`supervisor_pair`).
#[derive(Clone, Debug, Default)]
struct PairArgs {
    log_link: Option<PathBuf>,
    to_other: Option<PathBuf>,
    from_other: Option<PathBuf>,
    begin: bool,
}

impl ServingArgs {
    /// Says once, for every log of this run, how often a state is taken inside a file: none unless
    /// `--state-every` asked, in the live console's own programs it is the library's default.
    pub fn settle_states(&self) {
        oa_regional_session::input_log_set::states_every(self.state_every.unwrap_or(0));
    }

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
            "--resume" => self.resume = Some(path()?),
            "--displays" => self.displays = Some(path()?),
            "--controllers" => self.controllers = Some(path()?),
            "--supervised" => self.supervised = true,
            // Not in the usage text: a supervisor's.
            "--hold-seat" => self.hold_seat = true,
            "--seat" => self.seat = rest.next(),
            "--other-copy" => self.other_copy = Some(path()?),
            "--log-link" => self.pair.log_link = Some(path()?),
            "--to-other" => self.pair.to_other = Some(path()?),
            "--from-other" => self.pair.from_other = Some(path()?),
            "--begin" => self.pair.begin = true,
            // Not in the usage text: for the tests of a supervisor.
            "--hang-if" => self.hang_if = Some(path()?),
            "--no-disk-tries" => self.untried = true,
            "--supervise" => self.supervise = Some(path()?),
            "--standby" => self.standby = Some((path()?, path()?)),
            // Not in the usage text: the seconds between states inside a file, none without it.
            "--state-every" => {
                let seconds = rest.next().and_then(|text| text.parse().ok());
                self.state_every = Some(seconds.ok_or("--state-every needs seconds")?);
            }
            // Not in the usage text: for the tests of a machine that joins late.
            "--files-every" => {
                let seconds = rest.next().and_then(|text| text.parse().ok());
                let seconds = seconds.ok_or("--files-every needs seconds")?;
                oa_regional_session::input_log_set::files_every(seconds);
            }
            "--feed-from" => {
                let second = rest.next().and_then(|text| text.parse().ok());
                self.feed_from = Some(second.ok_or("--feed-from needs a wall second")?);
            }
            "--feed-fast" => {
                let mut number = || rest.next().and_then(|text| text.parse().ok());
                let given = number().zip(number());
                self.feed_fast = Some(given.ok_or("--feed-fast needs MS and CUTOFFS")?);
            }
            "--feed-clip" => {
                let file = rest.next().map(PathBuf::from);
                let given = file.zip(rest.next().and_then(|text| text.parse().ok()));
                self.feed_clip = Some(given.ok_or("--feed-clip needs FILE and FROM_S")?);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Runs the process asked for, if one was: `last` is the last cutoff of the feed.
    pub fn run(&self, load: LoadSpec, last: u32, render: bool) -> Option<ExitCode> {
        // An entry is answered by way of the engine's own picture, which one that does not draw refuses. The
        // standby of a session with displays has them too, so both draw.
        let render = render || self.displays.is_some();
        let fast = self.feed_fast.unwrap_or_default();
        let source = match &self.feed_clip {
            Some((path, from_s)) => Source::Clip {
                path: path.clone(),
                from_s: *from_s,
            },
            None => Source::Load(load),
        };
        let feed = || {
            let from = self.feed_from;
            from.map(|from| feed(source.clone(), (from, fast), last))
        };
        let ended = if self.other_copy.is_some() && self.seat.is_none() {
            Err("--other-copy goes with --seat".to_owned())
        } else if self.hold_seat {
            self.hold()
        } else if let Some(dir) = &self.supervise {
            self.supervised(dir, load, last, render)
        } else if let Some(log) = &self.serve {
            let feed = feed().ok_or_else(|| "--serve needs --feed-from".to_owned());
            feed.and_then(|feed| match &self.resume {
                Some(old) => self.resumed_session(load, render, (old, log), feed),
                None => self.serve_session(load, render, log, feed),
            })
        } else if self.resume.is_some() {
            Err("--resume needs --serve".to_owned())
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

    /// Holds the seat with no engine until the input is closed.
    fn hold(&self) -> Result<ExitCode, String> {
        let given = self.seat.as_deref().ok_or("--hold-seat needs --seat")?;
        let told = Told::listen(self.supervised);
        let over = || told.alone.load(Ordering::Acquire) || told.close.load(Ordering::Acquire);
        serving_seat::hold(given, &told.chair, &over)?;
        Ok(ExitCode::SUCCESS)
    }

    /// What takes the entries of the session of `runtime`, which has had no input, from its displays;
    /// none for a session with no displays.
    fn console<'a>(
        &self,
        runtime: &mut RegionalRuntime,
        take: &'a mut dyn FnMut(&mut Vec<FromDisplay>),
    ) -> Result<Option<Console<'a>>, String> {
        let controllers = self.controllers.as_deref();
        if self.displays.is_none() {
            let none = controllers.is_none();
            return none
                .then_some(None)
                .ok_or_else(|| "--controllers needs --displays".into());
        }
        Console::new(runtime, ModelSource::Synthetic, controllers, take).map(Some)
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
        let (told, says) = (Told::listen(self.supervised), Says::new(&self.hang_if));
        let seated = self.seated(&told, false)?;
        let seated = seated.as_ref();
        // It opens no path and makes no log before the session is written as its own.
        if let Some(seated) = seated {
            seated.begin()?;
        }
        let mut offer = Offer::start(displays)?;
        self.mirrored(seated, path, &told, &mut offer);
        let mut runtime = served_runtime(load.variant, render)?;
        let may = || seated.is_none_or(Seated::may_serve);
        let mut take = |to: &mut Vec<FromDisplay>| said_while(&offer, to, &may);
        let console = self.console(&mut runtime, &mut take)?;
        says.line(where_line(displays));
        when_lost(seated, &told, &offer);
        // A session started by hand with no seat has no standby on purpose, and says so once.
        let cover = || self.covered(seated, &told);
        let mut shown = |runtime: &RegionalRuntime, applied: &Applied| {
            handing_over(seated, &told, &says, path);
            // The look before the frame.
            if may() && seated.is_none_or(|seated| seated.comes_to_serve(path)) {
                says.shown(&offer, runtime, applied);
            } else {
                told.close.store(true, Ordering::Release);
            }
        };
        let summary = if let Some(console) = console {
            let feed = (feed, &told.close);
            console.serve(runtime, path, feed, &mut shown, &cover)?.1
        } else {
            let mut log = FileLog::create(path, regional_adaptation_sha256(&runtime))?;
            log.go_on_in_new_files();
            oa_regional_session::input_log_audit::start(&mut log, &mut runtime)?;
            let closed = || told.close.load(Ordering::Acquire);
            let next = || feed.recv().ok().filter(|_| !closed() && may());
            let watch = HostWatch::new();
            serve(&mut runtime, &mut log, watch, next, &mut shown, &cover);
            log.finish()
        };
        // The log's lock is free, so a standby tries for the path until this lets it go. What the displays
        // have sent since the last look is not taken: their connection ends with no answer to it, and
        // they say so.
        let displays = offer.end();
        let code = leave(seated, &told, u8::from(summary.stop.is_some()));
        // A process with a seat says it as it grows (`serving_seat::watch_disk`).
        let longest = oa_regional_session::durable_sync::longest_call().as_millis();
        says.line(format!("calls\tlongest {longest} ms"));
        says.end(format!("{displays}\n{}", summary.line()));
        Ok(code)
    }

    /// Goes on with the session of the log `old` in the log `path` (OA-REG-109).
    fn resumed_session(
        &self,
        load: LoadSpec,
        render: bool,
        (old, path): (&Path, &Path),
        feed: Receiver<ReceiptBatch>,
    ) -> Result<ExitCode, String> {
        let displays = self.displays.as_deref();
        let (told, says) = (Told::listen(self.supervised), Says::new(&self.hang_if));
        // It asks while the session is rebuilt.
        let seated = self.seated(&told, false)?;
        let seated = seated.as_ref();
        // With a seat the engine of the other may hold the path: it is opened once this one may serve.
        let mut offer = Offer::start(displays.filter(|_| seated.is_none()))?;
        self.mirrored(seated, path, &told, &mut offer);
        let may = || seated.is_none_or(Seated::may_serve);
        let mut take = |to: &mut Vec<FromDisplay>| said_while(&offer, to, &may);
        let mut first = served_runtime(load.variant, render)?;
        let console = self.console(&mut first, &mut take)?;
        drop(first);
        says.line(where_line(displays));
        when_lost(seated, &told, &offer);
        let fresh = || served_runtime(load.variant, render);
        let not_mine = Cell::new(None);
        let gate = || {
            let Some(seated) = seated else {
                return Ok(());
            };
            not_mine.set(seated.again()?);
            if not_mine.get().is_some() {
                return Err("the other engine serves".to_owned());
            }
            says.hang_if_told();
            if !seated.comes_to_serve(path) {
                return Err("its log cannot be marked".to_owned());
            }
            if let Some(path) = displays {
                offer.take_over(path.to_path_buf());
            }
            Ok(())
        };
        let again = Again {
            old,
            log: path,
            fresh: &fresh,
            may: &gate,
        };
        let cover = || self.covered(seated, &told);
        let mut shown = |runtime: &RegionalRuntime, applied: &Applied| {
            handing_over(seated, &told, &says, path);
            if may() && seated.is_none_or(|seated| seated.comes_to_serve(path)) {
                says.shown(&offer, runtime, applied);
            } else {
                told.close.store(true, Ordering::Release);
            }
        };
        let mut resumed = |resumed: &Resumed| says.line(resumed_lines(resumed));
        let run = Run {
            feed,
            closed: &told.close,
            resumed: &mut resumed,
            shown: &mut shown,
            cover: &cover,
            seat: seated.map(|seated| seated as &dyn Seat),
        };
        let served = serve_again(&again, console, run);
        if let Some(term) = not_mine.get() {
            says.end(format!("not mine\t{}", oa_serve_witness::rule::shown(term)));
            return Ok(ExitCode::from(NOT_MINE));
        }
        let (_, summary) = served.map_err(|why| format!("resume: {why}"))?;
        let displays = offer.end();
        let code = leave(seated, &told, u8::from(summary.stop.is_some()));
        says.end(format!("{displays}\n{}", summary.line()));
        Ok(code)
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
        let mut runtime = served_runtime(load.variant, render)?;
        let mut offer = Offer::default();
        let (told, says) = (Told::listen(self.supervised), Says::new(&self.hang_if));
        let seated = self.seated(&told, true)?;
        let seated = seated.as_ref();
        if seated.is_some() && feed.is_none() {
            return Err("--seat needs --feed-from".into());
        }
        self.mirrored(
            seated,
            &own_dir.join(oa_regional_session::standby::LOG_FILE),
            &told,
            &mut offer,
        );
        let may = || seated.is_none_or(Seated::may_serve);
        let mut take = |to: &mut Vec<FromDisplay>| said_while(&offer, to, &may);
        // One with no feed follows the entries, so it needs the same controllers.
        let console = self.console(&mut runtime, &mut take)?;
        says.line(where_line(displays.map(PathBuf::as_path)));
        when_lost(seated, &told, &offer);
        let mut at = |applied: Option<i64>| {
            // Refused now: it must not be taken up when this engine has come to serve.
            if told.hand_over.swap(false, Ordering::AcqRel) {
                says.line("SWITCH REFUSED: this engine does not serve".to_owned());
            }
            if let Some(applied) = applied {
                let order = if told.switch.load(Ordering::Acquire) {
                    "\tordered"
                } else {
                    ""
                };
                let in_step = match seated.is_some_and(Seated::in_step) {
                    true => "\tin step",
                    false => "",
                };
                says.line(format!("follows\t{}{order}{in_step}", second_of(applied)));
            }
        };
        let own_log = own_dir.join(oa_regional_session::standby::LOG_FILE);
        // The first cutoffs stepped after a takeover say when each began, kept back or shown.
        let steps = std::cell::Cell::new(0_u32);
        let mut taken = || {
            steps.set(5);
            if !seated.is_none_or(|seated| seated.comes_to_serve(&own_log)) {
                told.close.store(true, Ordering::Release);
            } else if let Some(path) = displays {
                offer.take_over(path.clone());
            }
            says.line(format!("taken\t{}", read_stamp().wall_ms));
        };
        let mut shown = |runtime: &RegionalRuntime, applied: &Applied| {
            handing_over(seated, &told, &says, &own_log);
            if may() && seated.is_none_or(|seated| seated.comes_to_serve(&own_log)) {
                says.shown(&offer, runtime, applied);
            } else {
                told.close.store(true, Ordering::Release);
            }
        };
        let cover = || {
            if let Some(left) = steps.get().checked_sub(1) {
                steps.set(left);
                says.line(format!("step\t{}", read_stamp().wall_ms));
            }
            Some(told.cover(seated.map(|seated| seated.chair.unbacked())))
        };
        let own = feed.map(|feed| Own {
            feed,
            at: &mut at,
            ordered: &told.switch,
            closed: &told.close,
            taken: &mut taken,
            shown: &mut shown,
            // A session that takes entries has its chain beside its log.
            old_chain: None,
            cover: &cover,
            seat: seated.map(|seated| seated as &dyn Seat),
        });
        // From the newest state of the log it follows, where it has one.
        let fresh = || served_runtime(load.variant, render);
        let followed = stand_by_from_state(runtime, &fresh, log, own_dir, own, console);
        let followed = followed.map_err(|why| format!("standby: {why}"))?;
        let displays = offer.end();
        let code = leave(seated, &told, u8::from(!followed.in_step()));
        says.end(format!("{displays}\n{}", followed.text()));
        Ok(code)
    }

    /// With a seat, has the displays told its term, and the seat and the frames of this process wait for the
    /// copy of its log, if it was given one. Called before any log is made.
    fn mirrored(
        &self,
        seated: Option<&Seated<'_>>,
        log: &Path,
        told: &Arc<Told>,
        offer: &mut Offer,
    ) {
        let Some(seated) = seated else {
            return;
        };
        offer.by_seat(&seated.chair);
        let mut held = None;
        if let Some(socket) = &self.other_copy {
            let mirror = Mirror::start(socket.clone());
            seated
                .chair
                .copy(Arc::clone(&mirror) as Arc<dyn oa_serve_witness::chair::LogCopy>);
            offer.hold(&mirror);
            held = Some(mirror);
        }
        let told = Arc::clone(told);
        let folder = log.parent().filter(|folder| !folder.as_os_str().is_empty());
        let folder = folder.unwrap_or(Path::new("."));
        let folder = (!self.untried).then_some(folder);
        serving_seat::watch_disk(Arc::clone(&seated.chair), folder, held, move || {
            told.hand_over.swap(false, Ordering::AcqRel)
        });
    }

    /// What stands behind the engine that serves; none for a session that is run without a standby on purpose.
    fn covered(&self, seated: Option<&Seated<'_>>, told: &Told) -> Option<Cover> {
        let unbacked = seated.map(|seated| seated.chair.unbacked());
        (self.supervised || seated.is_some()).then(|| told.cover(unbacked))
    }

    /// The seat of this process, if it was given one.
    fn seated<'a>(&self, told: &'a Told, standby: bool) -> Result<Option<Seated<'a>>, String> {
        let open = |given| serving_seat::open(given, standby);
        let chair = self.seat.as_deref().map(open).transpose()?;
        if let Some(chair) = &chair {
            let _ = told.chair.set(Arc::clone(chair));
        }
        Ok(chair.map(|chair| Seated::new(chair, &told.switch)))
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
        if self.resume.is_some() {
            return Err("--supervise finds the log to go on from itself".into());
        }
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
        let text = |name: &str, path: &Path| {
            let path = path.to_str().map(str::to_owned);
            path.ok_or_else(|| format!("{name} needs a path in UTF-8"))
        };
        for (name, path) in [
            ("--displays", &self.displays),
            ("--controllers", &self.controllers),
        ] {
            if let Some(path) = path {
                options.extend([name.to_owned(), text(name, path)?]);
            }
        }
        if let Some((path, from_s)) = &self.feed_clip {
            let name = "--feed-clip";
            options.extend([name.to_owned(), text(name, path)?, from_s.to_string()]);
        }
        if let Some((ms, cutoffs)) = self.feed_fast {
            options.extend([
                "--feed-fast".to_owned(),
                ms.to_string(),
                cutoffs.to_string(),
            ]);
        }
        if let Some(seconds) = self.state_every {
            options.extend(["--state-every".to_owned(), seconds.to_string()]);
        }
        options.extend(self.untried.then(|| "--no-disk-tries".to_owned()));
        options.push("--supervised".to_owned());
        options.extend(render.then(|| "--render".to_owned()));
        if let Some(path) = &self.hang_if {
            options.extend(["--hang-if".to_owned(), text("--hang-if", path)?]);
        }
        let Some(seat) = &self.seat else {
            return crate::supervisor::Supervised { dir, options }.run();
        };
        let needs = |name: &str, path: &Option<PathBuf>| {
            let given = path.clone();
            given.ok_or_else(|| format!("--supervise with --seat needs {name}"))
        };
        let to_other = needs("--to-other", &self.pair.to_other)?;
        let mut answers = to_other.clone().into_os_string();
        answers.push(".answers");
        let answers = text("--to-other", Path::new(&answers))?;
        options.extend(["--seat".to_owned(), seat.clone()]);
        options.extend(["--other-copy".to_owned(), answers]);
        crate::supervisor_pair::Pair {
            dir,
            options,
            seat: serving_seat::parts(seat)?,
            log_link: needs("--log-link", &self.pair.log_link)?,
            to_other,
            from_other: needs("--from-other", &self.pair.from_other)?,
            begin: self.pair.begin,
        }
        .run()
    }
}

/// The source as a feed that does not wait for whoever hears it: cutoff `n` comes `n` seconds after the
/// wall second `from`, but the first ones as [`ServingArgs::feed_fast`] says. One that has passed is not
/// given again.
fn feed(source: Source, (from, fast): (i64, (u32, u32)), last: u32) -> Receiver<ReceiptBatch> {
    let (heard, feed) = channel();
    std::thread::spawn(move || {
        let mut wanted = |n: u32| {
            let due_ms = from.saturating_mul(1_000).saturating_add(due(n, fast));
            let wait = u64::try_from(due_ms.saturating_sub(read_stamp().wall_ms));
            wait.map(|wait| std::thread::sleep(Duration::from_millis(wait)))
                .is_ok()
        };
        let mut take = |batch: ReceiptBatch| heard.send(batch).is_ok();
        let hearer = Hearer {
            wanted: &mut wanted,
            take: &mut take,
        };
        // A source that cannot give its cutoffs ends the feed, as a feed that is lost does.
        if let Err(why) = cutoffs(&source, last, hearer) {
            eprintln!("regional-scale-load: feed: {why}");
        }
    });
    feed
}

/// The milliseconds from the start of the feed to cutoff `second`, when the first `cutoffs` are `ms` apart.
fn due(second: u32, (ms, cutoffs): (u32, u32)) -> i64 {
    let fast = second.min(cutoffs);
    i64::from(fast) * i64::from(ms) + i64::from(second - fast) * 1_000
}

/// Takes an operator's `hand over` up, at the engine that serves and logs in `log`: says why not, or leaves
/// the order beside the log for the other engine and closes the session, which then is handed over.
fn handing_over(seated: Option<&Seated<'_>>, told: &Told, says: &Says, log: &Path) {
    // With its disk stuck an engine with a seat leaves the order to `serving_seat::watch_disk`: this thread
    // then makes no call on the disk.
    if seated.is_some() && serving_seat::disk_stuck_for_an_order() {
        return;
    }
    if !told.hand_over.swap(false, Ordering::AcqRel) {
        return;
    }
    let refused = match seated {
        None => Some("this engine has no seat".to_owned()),
        Some(seated) => seated.chair.hand_over_refused().map(str::to_owned),
    };
    let left = refused.map_or_else(
        || leave_order(log).map_err(|e| format!("the order cannot be left beside the log: {e}")),
        Err,
    );
    match left {
        Ok(()) => {
            told.switch.store(true, Ordering::Release);
            told.close.store(true, Ordering::Release);
        }
        Err(why) => says.line(format!("SWITCH REFUSED: {why}")),
    }
}

/// Has the displays closed and the session ended at the moment the seat loses the right to serve.
fn when_lost(seated: Option<&Seated<'_>>, told: &Arc<Told>, offer: &Offer) {
    let Some(seated) = seated else {
        return;
    };
    let (told, closed) = (Arc::clone(told), offer.closer());
    seated.when_lost(move || {
        told.close.store(true, Ordering::Release);
        closed();
    });
}

/// What a seat makes of the end of a session: hands over one that was closed after a switch was
/// ordered. Gives the status of the process, `ended` for one with no seat.
fn leave(seated: Option<&Seated<'_>>, told: &Told, ended: u8) -> ExitCode {
    let Some(seated) = seated else {
        return ExitCode::from(ended);
    };
    if seated.lost() {
        return ExitCode::from(NOT_MINE);
    }
    if seated.unmarked() {
        return ExitCode::FAILURE;
    }
    if told.switch.load(Ordering::Acquire) && told.close.load(Ordering::Acquire) {
        seated.hand_over();
    }
    ExitCode::from(ended)
}

/// [`said`] for as long as the engine may serve: what comes after is taken by nobody.
fn said_while(offer: &Offer, to: &mut Vec<FromDisplay>, may: &dyn Fn() -> bool) {
    said(offer, to);
    if !may() {
        to.clear();
    }
}

/// Moves what the displays have said since the last call to `to`.
fn said(offer: &Offer, to: &mut Vec<FromDisplay>) {
    let mut came = Vec::new();
    offer.sent(&mut came);
    to.extend(came.into_iter().filter_map(|it| {
        let said = match it.kind {
            IncomingKind::Request => Said::Request(it.bytes),
            IncomingKind::Report => Said::Report(it.bytes),
            IncomingKind::Disconnected => Said::Gone,
            // A hello and a refused frame call for nothing here; the kit alone asks of the silence.
            IncomingKind::Connected | IncomingKind::Refused | IncomingKind::Silence => return None,
        };
        let display = it.display;
        Some(FromDisplay { display, said })
    }));
}

/// The lines this process says, written by a thread of their own. An engine goes on when whoever reads
/// them is gone, and makes no frame late for one who does not: what the thread cannot take is dropped.
struct Says {
    lines: SyncSender<String>,
    writer: std::thread::JoinHandle<()>,
    /// See [`ServingArgs::hang_if`].
    hang_if: Option<PathBuf>,
    /// Whether it last said that the disk takes nothing.
    stuck: Cell<bool>,
}

/// The lines that wait for a reader, a minute of them.
const LINES_WAITING: usize = 60;

impl Says {
    fn new(hang_if: &Option<PathBuf>) -> Self {
        let (lines, waiting) = sync_channel::<String>(LINES_WAITING);
        let writer = std::thread::spawn(move || {
            for line in waiting {
                if writeln!(std::io::stdout(), "{line}").is_err() {
                    return;
                }
            }
        });
        let hang_if = hang_if.clone();
        Self {
            lines,
            writer,
            hang_if,
            stuck: Cell::new(false),
        }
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
        // Its supervisor orders no switch from a disk that takes nothing (OA-REG-140).
        let stuck = serving_seat::disk_stuck_for_an_order();
        if self.stuck.replace(stuck) != stuck {
            self.line(format!("disk\t{}", if stuck { "stuck" } else { "takes" }));
        }
        self.hang_if_told();
    }

    /// This thread stops and the seat's go on, or its disk sticks, when the file of
    /// [`ServingArgs::hang_if`] is there: empty for the thread, four bytes (`disk`) for the syncs of the
    /// log, longer for every file call of the log. The file is taken, so that it happens to one engine.
    fn hang_if_told(&self) {
        let Some(path) = self.hang_if.as_ref() else {
            return;
        };
        // seal-allow: asks only the length of the file a test made for its own engine
        let length = std::fs::metadata(path).map_or(0, |file| file.len());
        if std::fs::remove_file(path).is_err() {
            return;
        }
        if length > 0 {
            if let Some(under) = path.parent() {
                stick_disk(under, length > 4);
            }
            return;
        }
        loop {
            std::thread::park();
        }
    }
}

/// From now on the syncs of the logs under `under` do not return, or with `every_call` no file call of
/// theirs does.
fn stick_disk(under: &Path, every_call: bool) {
    use oa_regional_session::step_io;
    if every_call {
        let never = Arc::new(|_: &str| loop {
            std::thread::park();
        });
        step_io::set_call_hook(under, never);
    } else {
        step_io::arm_held_after(under, "input-log-sync", 0);
    }
}

/// What has come on the input of this process.
#[derive(Default)]
struct Told {
    close: AtomicBool,
    switch: AtomicBool,
    /// `hand over` has come and has not been taken up.
    hand_over: AtomicBool,
    /// The last the supervisor said of the standby, if it has said anything.
    standby: AtomicBool,
    no_standby: AtomicBool,
    /// No supervisor holds the input: none did, or it is closed.
    alone: AtomicBool,
    /// The seat of this process, for the words of an order past the rule.
    chair: OnceLock<Arc<Chair>>,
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
                    HAND_OVER => heard.hand_over.store(true, Ordering::Release),
                    word @ (STANDBY | NO_STANDBY) => {
                        heard
                            .no_standby
                            .store(word == NO_STANDBY, Ordering::Release);
                        heard.standby.store(word == STANDBY, Ordering::Release);
                    }
                    word => {
                        let words = word.strip_prefix("past ");
                        let chair = heard.chair.get().map(Arc::as_ref);
                        if let Some(line) = words.and_then(|words| serving_seat::past(chair, words))
                        {
                            let _ = writeln!(std::io::stdout(), "{line}");
                        }
                    }
                }
            }
            heard.alone.store(true, Ordering::Release);
        });
        told
    }

    /// What stands behind this engine. One with a seat judges its standby itself, by how long it has had
    /// nobody behind it, `unbacked`. Else, with no supervisor and no word of a standby there is none: only a
    /// supervisor starts one.
    fn cover(&self, unbacked: Option<Duration>) -> Cover {
        let supervisor = !self.alone.load(Ordering::Acquire);
        let told = || {
            self.standby.load(Ordering::Acquire)
                || (supervisor && !self.no_standby.load(Ordering::Acquire))
        };
        Cover {
            supervisor,
            standby: unbacked.map_or_else(told, |unbacked| unbacked < UNCOVERED),
        }
    }
}

/// What a restart came to, in lines.
fn resumed_lines(resumed: &Resumed) -> String {
    let file = resumed.from.map_or(0, |(file, _)| file);
    let took = resumed.took;
    let mut lines = format!(
        "resumed\trecords {}\tcutoffs {}\tfrom file {file}\tat {}\tms state {} recovery {} log {}",
        resumed.records,
        resumed.cutoffs,
        read_stamp().wall_ms,
        took.state.as_millis(),
        took.recovery.as_millis(),
        took.log.as_millis()
    );
    for line in &resumed.said {
        lines.push_str(&format!("\n{line}"));
    }
    if let Some(why) = &resumed.chain.fault {
        lines.push_str(&format!("\nchain not carried\t{why}"));
    }
    lines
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

    // Derivation: 3 cutoffs 125 ms apart are at 125, 250 and 375 ms, and the next two a second apart. With
    // none faster cutoff n is at n seconds.
    // REQ: OA-REG-139
    #[test]
    fn the_first_cutoffs_of_a_feed_come_faster_only_when_asked() {
        let at = |fast| (1..=5).map(|n| due(n, fast)).collect::<Vec<_>>();
        assert_eq!(at((125, 3)), [125, 250, 375, 1_375, 2_375]);
        assert_eq!(at((0, 0)), [1_000, 2_000, 3_000, 4_000, 5_000]);
    }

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
            let cover = told.cover(None);
            (cover.supervisor, cover.standby)
        };
        assert_eq!(cover(false, false, false), (true, true));
        assert_eq!(cover(false, false, true), (true, false));
        assert_eq!(cover(false, true, false), (true, true));
        assert_eq!(cover(true, true, false), (false, true));
        assert_eq!(cover(true, false, true), (false, false));
        assert_eq!(cover(true, false, false), (false, false));
    }

    // Derivation: with a seat the words of a supervisor say nothing of the standby. Just under 60 s with
    // nobody behind it there is one, at 60 s there is none, and backed again there is one at once.
    // REQ: OA-REG-140
    #[test]
    fn an_engine_with_a_seat_judges_by_itself_whether_it_has_a_standby() {
        let told = Told {
            no_standby: AtomicBool::new(true),
            ..Told::default()
        };
        let standby = |ms| told.cover(Some(Duration::from_millis(ms))).standby;
        assert_eq!(
            [standby(59_999), standby(60_000), standby(0)],
            [true, false, true]
        );
    }
}
