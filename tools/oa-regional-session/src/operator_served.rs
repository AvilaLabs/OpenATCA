//! A session that a feed steps and whose entries come from displays (OA-REG-141).
//!
//! The entries go through the console's own entry point, so they have its checks, its input log, its audit
//! chain and its sign-in. The session has one position and one selection, so one display enters at a time:
//! with two, one could select an aircraft just before the other's altitude is entered.
//!
//! This crate does not know the stream the displays are on: its caller hands over what they say.

use super::*;
use crate::host_faults::{Cover, CoverWatch, HostNotice, HostWatch};
use crate::input_log_file::LogSummary;
use crate::input_log_recover::ConsoleAt;
use crate::standby::Next;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

/// How long the session waits for its next cutoff before it looks at what the displays have sent.
const LOOK_EVERY_MS: u32 = 10;

const ANOTHER_ENTERS: &str = "ANOTHER DISPLAY HAS THE ENTRIES - ENTER THIS AT THAT DISPLAY";
const FEED_STEPS: &str = "THE FEED STEPS THIS SESSION - NEXT AND QUIT ARE NOT TAKEN HERE";
const STEP_REFUSED: &str = "COMMAND NOT SENT: ITS CUTOFF WAS REFUSED - ENTER IT AGAIN";

/// What a runner keeps of a session that a feed steps.
#[derive(Default)]
// A7.2: cold struct, size guard waived; one per session.
pub(super) struct Fed {
    /// Why the request being taken is refused, whatever it holds.
    pub(super) refuses: Option<&'static str>,
    /// What is to be said of the engine's cover before the next cutoff.
    pub(super) of_cover: [Option<HostNotice>; 2],
    /// What the last cutoff came to.
    stepped: Option<Evidence>,
    /// The log as its close left it.
    pub(super) closed: Option<LogSummary>,
}

/// What one display said.
#[derive(Clone, Debug)]
pub struct FromDisplay {
    /// The number of its connection, which no other has.
    pub display: u64,
    pub said: Said,
}

#[derive(Clone, Debug)]
pub enum Said {
    /// The bytes of an entry request (`docs/interface/ENTRY_REQUEST.md`).
    Request(Vec<u8>),
    /// The bytes of a report of a frame (`docs/interface/PRESENTATION_REPORT.md`).
    Report(Vec<u8>),
    /// Its connection ended.
    Gone,
}

/// What a session takes entries with.
pub struct Console<'a> {
    model: crate::cli::ModelSource,
    signin: Option<SignInSetup>,
    /// Gives what the displays have said since it was last called.
    take: &'a mut dyn FnMut(&mut Vec<FromDisplay>),
}

/// How long the display that has the entries may send nothing, no entry and no report, before another may take
/// them: it hangs with its connection up. It is the time after which a display that does not report is told
/// (OA-DIF-017).
const HOLDER_SILENT: Duration = Duration::from_secs(5);

/// What is told of each cutoff.
pub(crate) type Shown<'a> = &'a mut dyn FnMut(&RegionalRuntime, &Applied);

impl<'a> Console<'a> {
    /// The entries of the session of `runtime`, which was made from `model` and has had no input. With the
    /// registry of `controllers` they need a controller signed in.
    pub fn new(
        runtime: &mut RegionalRuntime,
        model: crate::cli::ModelSource,
        controllers: Option<&Path>,
        take: &'a mut dyn FnMut(&mut Vec<FromDisplay>),
    ) -> Result<Self, String> {
        let signin = load_signin(&ConsoleFiles {
            controllers,
            ..ConsoleFiles::default()
        })?;
        let console = Self {
            model,
            signin,
            take,
        };
        console.enable(runtime)?;
        Ok(console)
    }

    /// Gives `runtime`, made from the model and with no input, what a session with these entries has.
    pub(crate) fn enable(&self, runtime: &mut RegionalRuntime) -> Result<(), String> {
        let approval = crate::runtime::package_approval::live_approval(&self.model)?;
        let loaded = Loaded {
            signin: self.signin.as_ref(),
            given: session::Given::fed(self.signin.is_none()).on(approval),
            ..Loaded::default()
        };
        loaded.enable(runtime)
    }

    /// Serves the session of `runtime` in a new log at `log`, with its other files beside it, until `feed`
    /// ends or `closed` is set. Returns the count of its cutoffs and the close of its log.
    pub fn serve(
        self,
        runtime: RegionalRuntime,
        log: &Path,
        (feed, closed): (Receiver<ReceiptBatch>, &AtomicBool),
        shown: Shown<'_>,
        cover: &dyn Fn() -> Option<Cover>,
    ) -> Result<(u64, LogSummary), String> {
        let mut next = next_of(feed, closed);
        self.begin(runtime, log)?.run(&mut next, shown, cover)
    }

    fn begin(self, mut runtime: RegionalRuntime, log: &Path) -> Result<Served<'a>, String> {
        let output = log.parent().unwrap_or(log);
        let loaded = Loaded {
            signin: self.signin.as_ref(),
            defer_entries: true,
            given: session::Given::fed(self.signin.is_none()),
            ..Loaded::default()
        };
        let files = (Some(log), output);
        let logged = begin::log_begun(&mut runtime, files, &self.model, None, &loaded)?;
        let mut runner = SessionRunner::over(runtime, output, logged, Instant::now());
        runner.log_path = Some(log.to_owned());
        runner.signin = self.signin.as_ref().map(SignInConsole::new);
        runner.log_files()?;
        Ok(Served::new(runner, self.take))
    }

    /// Goes on with a session whose engine is gone, rebuilt on `runtime` in the log `log` of `own_dir`. That
    /// console was `at` its events and entries. What only its engine held is lost: the commands
    /// queued for the next cutoff, the position and the selection.
    pub(crate) fn go_on(
        self,
        runtime: RegionalRuntime,
        mut log: FileLog,
        own_dir: &Path,
        at: ConsoleAt,
    ) -> Result<Served<'a>, String> {
        drive_log(&mut log, true)?;
        let mut side = InputSide::none();
        side.entry_audit_path = Some(own_dir.join(ENTRY_AUDIT_FILE));
        let log_path = log.path().map(Path::to_path_buf);
        let mut runner = SessionRunner::over(runtime, own_dir, (Some(log), side), Instant::now());
        runner.log_path = log_path;
        runner.signin = self.signin.as_ref().map(SignInConsole::new);
        runner.next_sequence = at.sequences;
        runner.next_action = at.entries;
        Ok(Served::new(runner, self.take))
    }
}

/// The cutoffs of `feed` as a served session takes them, until it ends or `closed` is set.
pub(crate) fn next_of<'a>(
    feed: Receiver<ReceiptBatch>,
    closed: &'a AtomicBool,
) -> impl FnMut(Duration) -> Next + 'a {
    move |wait| match feed.recv_timeout(wait) {
        _ if closed.load(Ordering::Acquire) => Next::Ended,
        Ok(batch) => Next::Cutoff(batch),
        Err(RecvTimeoutError::Timeout) => Next::NotYet,
        Err(RecvTimeoutError::Disconnected) => Next::Ended,
    }
}

/// A session served to displays.
// A7.2: cold struct, size guard waived; one per process.
pub(crate) struct Served<'a> {
    runner: SessionRunner,
    take: &'a mut dyn FnMut(&mut Vec<FromDisplay>),
    covered: CoverWatch,
    /// The display that has the entries, from its first one until its connection ends or another takes them
    /// ([`HOLDER_SILENT`]), and when it was last heard.
    entering: Option<(u64, Instant)>,
    /// The display whose reports are taken while none has the entries.
    reporting: Option<u64>,
}

impl<'a> Served<'a> {
    fn new(mut runner: SessionRunner, take: &'a mut dyn FnMut(&mut Vec<FromDisplay>)) -> Self {
        runner.fed = Some(Box::default());
        Self {
            runner,
            take,
            covered: CoverWatch::default(),
            entering: None,
            reporting: None,
        }
    }

    pub(crate) fn watched_by(mut self, watch: HostWatch) -> Self {
        self.runner.host = watch;
        self
    }

    /// Steps the session at each cutoff `next` gives and takes the entries between them, until `next`
    /// ends. An error ends the session, and its files are closed first.
    pub(crate) fn run(
        mut self,
        next: &mut dyn FnMut(Duration) -> Next,
        shown: Shown<'_>,
        cover: &dyn Fn() -> Option<Cover>,
    ) -> Result<(u64, LogSummary), String> {
        match self.serve(next, shown, cover) {
            Ok(cutoffs) => Ok((cutoffs, self.close()?)),
            Err(error) => Err(session::close_on_error(self.runner, error)),
        }
    }

    fn serve(
        &mut self,
        next: &mut dyn FnMut(Duration) -> Next,
        shown: Shown<'_>,
        cover: &dyn Fn() -> Option<Cover>,
    ) -> Result<u64, String> {
        let mut cutoffs = 0;
        loop {
            let wait = Duration::from_millis(u64::from(self.runner.wait_ms(LOOK_EVERY_MS)));
            match next(wait) {
                Next::Cutoff(batch) => {
                    let applied = self.step(batch, cover())?;
                    shown(&self.runner.runtime, &applied);
                    self.runner.frame_out();
                    cutoffs += 1;
                }
                Next::NotYet => {}
                Next::Ended => return Ok(cutoffs),
            }
            self.look()?;
        }
    }

    fn close(mut self) -> Result<LogSummary, String> {
        self.runner.ended = Some("the feed ended or the session was closed".into());
        let (runner, result) = close_session(self.runner, None);
        result?;
        let fed = runner.and_then(|runner| runner.fed);
        fed.and_then(|fed| fed.closed)
            .ok_or_else(|| "the input log did not answer at the close; REPORT TO TECHNICIAN".into())
    }

    /// Steps the session at `batch`, with the commands queued since the last cutoff.
    fn step(&mut self, batch: ReceiptBatch, cover: Option<Cover>) -> Result<Applied, String> {
        let runner = &mut self.runner;
        let selected = runner.selected.map(|it| (it, runner.selected_by));
        if let Some(fed) = runner.fed.as_mut() {
            fed.of_cover = self.covered.before_cutoff(cover);
        }
        runner.batches = vec![recorded(batch, runner.next_sequence)];
        runner.next_batch = 0;
        runner.advance(runner.next_action)?;
        let evidence = runner.fed.as_mut().and_then(|fed| fed.stepped.take());
        let evidence = evidence.ok_or("a cutoff was not stepped; REPORT TO TECHNICIAN")?;
        if let (Some((selected, by)), Evidence::Frame { .. }) = (selected, &evidence) {
            runner.select_again(selected, by)?;
        }
        Ok(Applied {
            evidence,
            frame: None,
            outcome: Outcome::None,
        })
    }

    /// Takes what the displays have sent, and settles what waits for the disk. Until this engine has made
    /// a frame nothing is taken: an entry needs one to act on.
    fn look(&mut self) -> Result<(), String> {
        if self.runner.current_frame.is_some() {
            let mut came = Vec::new();
            (self.take)(&mut came);
            for FromDisplay { display, said } in came {
                match said {
                    Said::Request(bytes) => self.request(display, &bytes)?,
                    Said::Report(bytes) => self.report(display, bytes)?,
                    Said::Gone => {
                        self.entering = self.entering.filter(|(of, _)| *of != display);
                        self.reporting = self.reporting.filter(|of| *of != display);
                    }
                }
            }
        }
        if let Some(wake) = self.runner.wake() {
            wake.take();
        }
        self.runner.service()
    }

    fn request(&mut self, display: u64, bytes: &[u8]) -> Result<(), String> {
        let request = match oa_display_interface::decode_request(bytes) {
            Ok(request) => request,
            Err(why) => {
                let not_read = crate::field_counts::Count::RequestsNotRead;
                self.runner.counts.add(not_read, 1);
                let row = format!("REQUEST_NOT_READ\t{display}\t{}\n", why.reason());
                return self.runner.journal_event(row);
            }
        };
        let steps = matches!(
            crate::entry_request::action_within(
                &request,
                crate::runtime::regional_positions(&self.runner.runtime).numbers()
            ),
            Ok(Action::Next | Action::Quit)
        );
        let another = self
            .entering
            .is_some_and(|(of, heard)| of != display && heard.elapsed() < HOLDER_SILENT);
        let refuses = if another {
            Some(ANOTHER_ENTERS)
        } else {
            steps.then_some(FEED_STEPS)
        };
        let holds = self.entering.is_some_and(|(of, _)| of == display);
        if refuses.is_none() && !holds {
            self.hand_over(display)?;
        }
        self.heard(display);
        if let Some(fed) = self.runner.fed.as_mut() {
            fed.refuses = refuses;
        }
        let runner = &mut self.runner;
        // The refusal of another display's entry is on the chain by no position: the one entered is not its.
        let of_holder = (runner.actor, runner.selected, runner.pointed);
        if another {
            (runner.actor, runner.selected, runner.pointed) = (None, None, None);
        }
        let stamp = clock_stamp(runner.wall_start)?;
        runner.request(&request, stamp)?;
        if another {
            (runner.actor, runner.selected, runner.pointed) = of_holder;
        }
        if let Some(fed) = runner.fed.as_mut() {
            fed.refuses = None;
        }
        Ok(())
    }

    fn heard(&mut self, display: u64) {
        if let Some((_, heard)) = self.entering.as_mut().filter(|(of, _)| *of == display) {
            *heard = Instant::now();
        }
    }

    /// Gives `display` the entries. The position and the selection of the one before are not its own.
    fn hand_over(&mut self, display: u64) -> Result<(), String> {
        self.entering = Some((display, Instant::now()));
        let runner = &mut self.runner;
        runner.journal_event(format!("ENTRIES_AT\t{display}\n"))?;
        let held = runner.selected.is_some() || runner.pointed.is_some();
        if !held && runner.actor.is_none() {
            return Ok(());
        }
        runner.drop_take("another display has the entries")?;
        if held {
            runner.clear_selection_event("ANOTHER DISPLAY", false)?;
        }
        runner.selected = None;
        runner.actor = None;
        Ok(())
    }

    /// Takes the report of the display that has the entries, or of the first that sent one when none has.
    /// The engine watches one display: whether each of two presents is not known.
    fn report(&mut self, display: u64, bytes: Vec<u8>) -> Result<(), String> {
        self.heard(display);
        let entering = self.entering.map(|(of, _)| of);
        let watched = entering.or(self.reporting).unwrap_or(display);
        if watched != display || bytes.len() > oa_display_interface::REPORT_MAX_LEN {
            return Ok(());
        }
        self.reporting = Some(display);
        let answers = self.runner.runtime.display_report_answers(&bytes);
        self.runner
            .input(&LogInput::DisplayReport { answers, bytes })
            .map(drop)
    }
}

impl SessionRunner {
    /// The most rows a cutoff may have, commands with it. A feed's may be as large as its profile takes; a
    /// recording's is bounded alike for every profile.
    pub(super) fn batch_room(&self) -> usize {
        match self.fed {
            Some(_) => {
                crate::runtime::regional_profile_limits(&self.runtime).max_events_per_receipt
            }
            None => crate::MAX_EVENTS_PER_RECEIPT,
        }
    }

    /// Applies the cutoff `step`, which has the commands `queued`. A feed's session goes on after one that
    /// is refused, as a session with no console does, and says of each command that it was not sent.
    pub(super) fn stepped(
        &mut self,
        step: &LogInput,
        queued: &[PendingCommand],
    ) -> Result<Applied, String> {
        if self.fed.is_none() {
            return self.strict(step);
        }
        let applied = self.input(step)?;
        if matches!(applied.evidence, Evidence::Refused(_)) {
            for command in queued {
                self.entering_text(&format!("{:?}", command.request.intent));
                self.refusal(command.ordinal, STEP_REFUSED)?;
            }
        }
        if let Some(fed) = self.fed.as_mut() {
            fed.stepped = Some(applied.evidence.clone());
        }
        Ok(applied)
    }

    /// Publishes the frame's flights (OA-FIXM-029). The engine of a served session only keeps them
    /// here: they go where its frame is given to the displays.
    pub(super) fn publish_fixm(&mut self, frame: &RegionalFrame) -> Result<(), String> {
        use crate::runtime::fixm_out;
        fixm_out::hold(self.links.mode(), &self.runtime, frame);
        if self.fed.is_none() {
            fixm_out::send();
        }
        let Some(kind) = fixm_out::take_failure() else {
            return Ok(());
        };
        let row = format!("FIXM OUTPUT NOT OPENED ({kind}); REPORT TO TECHNICIAN");
        eprintln!("{row}");
        self.journal_event(format!("FIXM\t{}\t{row}\n", self.next_action))?;
        self.refusal_row_noted(&row, 0)
    }

    /// Shows a command as queued. It is not in force before its cutoff, so a display is told that it waits: one
    /// that lost its engine here must not show it as accepted.
    pub(super) fn show_queued(
        &mut self,
        text: &str,
        ordinal: u64,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        let waits = oa_display_interface::ENTRY_RECORDING;
        self.runtime.note_console_entry(ordinal, waits, text);
        self.show_overlay(text, ordinal, stamp)
    }

    /// Tells the display what the command `ordinal` came to at its cutoff, where a console alone shows it on
    /// its row. One that waits for its record is answered when that is settled.
    pub(super) fn answer(&mut self, ordinal: u64, result: &str, text: &str) {
        let taken = result == ENTRY_MESSAGES.accepted || result == ENTRY_MESSAGES.undone;
        let state = if taken {
            oa_display_interface::ENTRY_ACCEPTED
        } else {
            oa_display_interface::ENTRY_REFUSED
        };
        self.runtime.note_console_entry(ordinal, state, text);
    }

    /// Selects in the new frame the flight that was selected in the one before, `by` a position, by the
    /// checks of a SELECT. A feed steps each second, and a selection that ended with each frame could
    /// not be used. Another flight at the address, or the flight's track begun again, is not selected.
    fn select_again(&mut self, before: SelectedTarget, by: Option<u32>) -> Result<(), String> {
        let Some(frame) = &self.current_frame else {
            return Ok(());
        };
        let sequence = u32::try_from(frame.sequence).map_err(|_| "view sequence overflow")?;
        let now = match self.in_view(frame, before.view.address, sequence) {
            Ok(now) if now.identity == before.identity => now,
            _ => return Ok(()),
        };
        if now.view.generation != before.view.generation {
            return Ok(());
        }
        self.reserve_presentation_update()?;
        let select = LogInput::Select {
            address: now.view.address,
            generation: now.view.generation,
            identity: Some(now.identity),
        };
        if let Ok(digest) = self.control(&select)? {
            self.selected = Some(now);
            self.selected_by = by;
            let digest = oa_sha256::to_hex(&digest);
            let row = format!("SELECT_AGAIN\t{:08x}\t{digest}\n", now.view.address);
            self.journal_event(row)?;
        }
        Ok(())
    }
}

/// A batch of a feed as the runner takes one, with the numbers it gives its events after `last`: they are the
/// feed's own to no one, so nothing is journaled of the change.
fn recorded(batch: ReceiptBatch, mut last: [u64; 5]) -> RecordedBatch {
    let events = batch.events.into_iter().map(|event| {
        let number = last.get_mut(source_ix(event.source)).map_or(0, |last| {
            *last = last.saturating_add(1);
            *last
        });
        RecordedEvent {
            event,
            original_sequence: number,
            ordinal: 0,
        }
    });
    RecordedBatch {
        receipt_ns: batch.receipt_ns,
        source_clock_regressions: batch.source_clock_regressions,
        events: events.collect(),
        route_text: batch.route_text,
    }
}

#[cfg(test)]
#[path = "operator_served_tests.rs"]
mod tests;
