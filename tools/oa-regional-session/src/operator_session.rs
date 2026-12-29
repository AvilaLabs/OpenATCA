//! The session's own start and end: what a console was started with, the digests its log opens with,
//! and the records of its start, its end, its terminal and its position on the entry chain
//! (OA-AUDIT-019).

use super::*;
use crate::field_counts::Count;
use crate::session_change::{digest, position_text, reason_field, Change, SessionChange, Started};
pub(crate) use crate::session_rules::UNNAMED_CENTRE as CENTRE;

/// Why a session that QUIT or the Esc key ended was ended.
pub(super) const QUIT_ENTERED: &str = "QUIT entered";

/// Why the end of a session is not on its chain.
const CHAIN_SILENT: &str = "the entry chain did not answer";
const CHAIN_REFUSED: &str = "the entry chain did not take it";

/// What a console was started with, beside the files of [`Loaded`].
#[derive(Clone, Copy, Default)]
// A7.2: cold struct, size guard waived; one per run.
pub(super) struct Given {
    input_sha256: Option<[u8; 32]>,
    /// The first receipt of the recording, or the start of the scenario.
    first_ns: i64,
    weather: Option<crate::weather::WeatherSetup>,
    power_status: &'static str,
    preferences: bool,
    /// The idle limit of a session on a display.
    idle_limit_seconds: Option<u64>,
    no_sign_in: bool,
    /// Which kind of neighbour, as the record of the start names it.
    neighbour: Option<&'static str>,
    /// The approval of the issued package of a live session.
    approval: Option<oa_adapt::approval::Approval>,
}

impl Given {
    /// A session that a feed steps, whose entries come from displays.
    pub(super) fn fed(no_sign_in: bool) -> Self {
        Self {
            power_status: "not read",
            no_sign_in,
            ..Self::default()
        }
    }

    pub(super) fn of(files: &ConsoleFiles<'_>, started: &StartInput, idle: Option<u64>) -> Self {
        let scenario_ns = crate::training::START_MS.saturating_mul(1_000_000);
        Self {
            input_sha256: Some(started.sha256),
            first_ns: started
                .batches
                .first()
                .map_or(scenario_ns, |batch| batch.receipt_ns),
            weather: files.weather.map(|(_, setup)| setup),
            power_status: match (files.power_status, idle) {
                (Some(_), _) => "the directory given",
                (None, Some(_)) => "the machine's own",
                (None, None) => "not read",
            },
            preferences: files.preferences.is_some(),
            idle_limit_seconds: idle,
            no_sign_in: files.no_sign_in,
            neighbour: files.neighbour.map(|option| option.recorded_as()),
            approval: None,
        }
    }

    /// The same, for a session that runs on `approval`.
    pub(super) fn on(self, approval: Option<oa_adapt::approval::Approval>) -> Self {
        Self { approval, ..self }
    }

    /// Gives a new runtime the approval it runs on.
    pub(super) fn enable(&self, runtime: &mut RegionalRuntime) -> Result<(), String> {
        crate::runtime::package_approval::regional_set_package_approval(runtime, self.approval)
    }
}

/// The record of the start of a console session.
pub(super) fn start_of(
    runtime: &RegionalRuntime,
    model: &crate::cli::ModelSource,
    holds: Option<oa_hold::Config>,
    input_log: bool,
    loaded: &Loaded<'_>,
) -> SessionChange {
    use crate::runtime as rt;
    let given = loaded.given;
    let mut started = Started {
        program: "console",
        model,
        input_sha256: given.input_sha256,
        training: loaded.training,
        // The console has no option for it.
        terrain_warning: "off".to_owned(),
        weather: given.weather,
        input_log,
        idle_limit_seconds: given.idle_limit_seconds,
        no_sign_in: given.no_sign_in,
        holds,
        power_status: given.power_status,
        given: vec![
            (
                "package_approval",
                rt::package_approval::regional_approval_text(runtime),
            ),
            (
                "sector_config",
                digest(rt::regional_sector_config_sha256(runtime)),
            ),
            ("code_bank", digest(rt::regional_code_bank_sha256(runtime))),
            (
                "special_use_areas",
                digest(rt::regional_sua_sha256(runtime)),
            ),
            (
                "acquisition_areas",
                digest(rt::regional_acquisition_sha256(runtime)),
            ),
            (
                "terrain_volumes",
                digest(rt::regional_terrain_volumes_sha256(runtime)),
            ),
            (
                "preferences",
                if given.preferences { "given" } else { "none" }.to_owned(),
            ),
        ],
    };
    // The facilities are in the input log, which such a session always has.
    if let Some(kind) = given.neighbour {
        started.given.push((kind, "given".to_owned()));
    }
    let fields = started.fields(runtime);
    let user = oa_audit_log::offline::OsUser::of_this_process();
    let stamp = crate::commands::read_stamp();
    SessionChange::start(runtime, user, given.first_ns, stamp, &fields)
}

/// A live session at a display has a controller in front of it, who signs in: it is given the
/// registry, or the option that says it goes without. A script and a training session need neither.
fn sign_in_settled(files: &ConsoleFiles<'_>) -> Result<(), String> {
    match (files.controllers, files.no_sign_in, files.training) {
        (Some(_), true, _) => {
            Err("--controllers and --no-sign-in were both given; give one and start again".into())
        }
        (None, false, None) => Err(
            "a live session needs --controllers FILE for its sign-in; give it, or --no-sign-in to start without one".into(),
        ),
        _ => Ok(()),
    }
}

/// How the weather directory is named when training refuses it, with why.
pub(crate) const TRAINING_WEATHER: &str =
    "--weather (REAL WEATHER ON SIMULATED TRAFFIC READS AS REAL)";

/// A training session takes simulated input only and writes nothing a live session reads: any
/// `--input` is a live source, so is `--weather`, whose files are real weather that would make the
/// simulated traffic under it read as real, `--preferences` is a file the live sessions share, and
/// the FIXM output is read as live, each refused by the link check with a reason and counted (OA-TRN-005, OA-TRN-006).
pub(super) fn admit_training_start(
    input: Option<&Path>,
    weather: bool,
    preferences: Option<&Path>,
) -> Result<(), String> {
    let fixm = crate::runtime::fixm_out::named();
    admit_training_links(input, weather, preferences, fixm)
}

pub(super) fn admit_training_links(
    input: Option<&Path>,
    weather: bool,
    preferences: Option<&Path>,
    fixm: bool,
) -> Result<(), String> {
    let preferences_name = preferences.map(|p| format!("--preferences {}", p.display()));
    let input_name = input.map(|p| format!("--input {}", p.display()));
    let mut links = vec![crate::training::Link::Input {
        source: crate::training::InputSource::Simulated,
        name: "--training",
    }];
    if let Some(name) = &input_name {
        links.push(crate::training::Link::Input {
            source: crate::training::InputSource::Live,
            name,
        });
    }
    if weather {
        links.push(crate::training::Link::Input {
            source: crate::training::InputSource::Live,
            name: TRAINING_WEATHER,
        });
    }
    if let Some(name) = &preferences_name {
        links.push(crate::training::Link::Output {
            to: crate::training::OutputTo::Live,
            name,
        });
    }
    links.extend(fixm.then_some(crate::runtime::fixm_out::LINK));
    crate::training::LinkGuard::new(crate::training::SessionMode::Training)
        .admit_all(&links)
        .map_err(|refused| crate::training::refusals_text(&refused))
}

/// What a session at a display settles before it opens anything: its sign-in, and the approval of its
/// package (OA-AUDIT-025). A training session is no live one, and needs none.
pub(super) fn start_settled(
    files: &ConsoleFiles<'_>,
    model: &crate::cli::ModelSource,
) -> Result<Option<oa_adapt::approval::Approval>, String> {
    sign_in_settled(files)?;
    match files.training {
        None => crate::runtime::package_approval::live_approval(model),
        Some(_) => Ok(None),
    }
}

/// Closes a session that `error` ended: the end is recorded with it, and the close's own errors are
/// added to it.
pub(super) fn close_on_error(mut runner: SessionRunner, error: String) -> String {
    runner.ended = Some(error.clone());
    with_close_result(error, close_session(runner, None))
}

impl SessionRunner {
    /// The record of `change` now, by the position set at the console.
    pub(super) fn change(&self, change: Change, stamp: ClockStamp, fields: &str) -> SessionChange {
        let first = self.batches.first().map_or(0, |batch| batch.receipt_ns);
        let at_ns = crate::runtime::regional_clock_ns(&self.runtime).unwrap_or(first);
        let stamp = crate::entry_audit::Stamp {
            wall_ms: stamp.wall_ms,
            monotonic_ns: stamp.monotonic_ns,
        };
        SessionChange::new(change, &self.runtime, self.actor, at_ns, stamp, fields)
    }

    /// Makes `unit` the position the console's entries are made from, and records it.
    pub(super) fn select_position(&mut self, unit: u32, stamp: ClockStamp) -> Result<(), String> {
        let from = format!("from\t{}\n", position_text(self.actor));
        self.actor = Some(unit);
        self.record_change(Change::PositionSelected, stamp, &from)
    }

    /// `AUDIT_ACK`: the controller has seen that entry records are missing from the chain. The line of
    /// the strip goes at the next frame and comes back with the whole count at the next loss. An
    /// acknowledgement that could not be recorded is itself one more, and the line stays.
    pub(super) fn acknowledge_losses(
        &mut self,
        ordinal: u64,
        stamp: ClockStamp,
    ) -> Result<(), String> {
        let missing = crate::runtime::regional_entries_unacknowledged(&self.runtime);
        if missing == 0 {
            return self.refusal(ordinal, "AUDIT_ACK: no lost entry record waits for it");
        }
        if self.actor.is_none() {
            return self.refusal(
                ordinal,
                "AUDIT_ACK requires an ACTOR; enter ACTOR 1 or ACTOR 2",
            );
        }
        let fields = format!("not_audited\t{missing}\n");
        self.record_change(Change::LossAcknowledged, stamp, &fields)?;
        if crate::runtime::regional_entries_unacknowledged(&self.runtime) > 0 {
            return self.refusal(
                ordinal,
                "AUDIT_ACK: the entry chain did not take it; REPORT TO TECHNICIAN",
            );
        }
        let line = format!("AUDIT_ACK {missing} LOST ENTRY RECORDS ACKNOWLEDGED");
        self.update_overlay(&line, ordinal, stamp)
    }

    /// Records a change of the terminal or of the position. The session does not wait for it: a
    /// record that is lost is counted on the strip.
    pub(super) fn record_change(
        &mut self,
        change: Change,
        stamp: ClockStamp,
        fields: &str,
    ) -> Result<(), String> {
        let change = self.change(change, stamp, fields);
        self.record(change)
    }

    pub(super) fn record(&mut self, change: SessionChange) -> Result<(), String> {
        self.input(&LogInput::Audit(
            crate::input_log_audit::AuditInput::Session(change),
        ))
        .map(|_| ())
    }

    /// Takes the frame just made as the current one and gives the one before; the counts
    /// watched in service take its numbers, and are written when a row is due (OA-REG-163).
    pub(super) fn keep_frame(&mut self, frame: RegionalFrame) -> Option<RegionalFrame> {
        self.counts.frame(&frame);
        if let Some(wake) = crate::runtime::regional_wake_frame(&self.runtime) {
            let left = wake.not_checked.iter().map(|&n| u64::from(n)).sum();
            self.counts.add(Count::WakeNotChecked, left);
        }
        let before = self.current_frame.replace(frame);
        self.write_counts(false);
        before
    }

    /// Writes the row of counts in the journal when one is due, and at the `close` in any case.
    fn write_counts(&mut self, close: bool) {
        let Some(frame) = &self.current_frame else {
            return;
        };
        let now_ns = frame.surveillance.time_ns;
        if !close && !self.counts.due(now_ns) {
            return;
        }
        self.counts.runtime(&mut self.runtime);
        let at_limit = self.limits.refused().iter().sum();
        self.counts.set(Count::RefusedAtLimit, at_limit);
        self.counts
            .set(Count::RowsDropped, self.limits.rows_dropped);
        // A log or a writer that the close has taken away leaves its last figure.
        if let Some(log) = &self.log {
            let [records, _] = log.fill();
            self.counts.set(Count::InputsNotLogged, records.refused);
            let stopped = u64::from(log.stop().is_some());
            self.counts.set(Count::LogStopped, stopped);
        }
        if let Some(writer) = &self.refusal_writer {
            self.counts.set(Count::RefusalRecordsLost, writer.lost());
        }
        let Some(row) = self.counts.row(now_ns, close) else {
            return;
        };
        // The room the journal keeps for its last rows is not for these.
        if self.journal.can_hold(row.len() + 1 + JOURNAL_CLOSE_ROOM) {
            if let Err(full) = operator_journal_push(&mut self.journal, format!("{row}\n")) {
                eprintln!("counts not in the journal: {full}");
            }
        }
    }

    /// Writes the counts watched in service, on the terminal and in the journal, as the session
    /// closes: what the engine counted of the display's reports (OA-DIF-068), where it took or
    /// refused one, and what each neighbour's link counted (OA-IFC-038), where there is one.
    fn report_counts(&mut self) {
        self.write_counts(true);
        let display = self.runtime.display_report_counts().row();
        let links = crate::runtime::regional_neighbours(&mut self.runtime)
            .map(|held| held.bridge().link_count_rows().collect::<Vec<_>>());
        for row in display.into_iter().chain(links.into_iter().flatten()) {
            eprintln!("{row}");
            // The room the journal keeps for its last rows is not for these; the terminal has them.
            if !self.journal.can_hold(row.len() + 1 + JOURNAL_CLOSE_ROOM) {
                eprintln!("counts not in the journal: it is full");
            } else if let Err(full) = operator_journal_push(&mut self.journal, format!("{row}\n")) {
                eprintln!("counts not in the journal: {full}");
            }
        }
    }

    /// Records the end of the session and waits until `until` for the record. The entries that
    /// waited are settled before this, so it is the last record of the chain. A close that has no
    /// record of the end says so, on the terminal and in the journal, and goes on.
    pub(super) fn record_end(&mut self, until: Instant) {
        self.report_counts();
        let Err(reason) = self.end_recorded(until) else {
            return;
        };
        let said = crate::session_change::END_NOT_RECORDED;
        eprintln!("{said} ({reason})");
        // The journal keeps room for its last rows; with none left the terminal has said it.
        let row = format!("SESSION_END_NOT_RECORDED\t{reason}\n");
        if let Err(full) = operator_journal_push(&mut self.journal, row) {
            eprintln!("{said} (nor in the journal: {full})");
        }
    }

    fn end_recorded(&mut self, until: Instant) -> Result<(), String> {
        let stamp = clock_stamp(self.wall_start)?;
        let take = crate::runtime::regional_pending_take(&self.runtime).map(|take| {
            let fields = super::refusals::dropped_fields(&take, "the session ended");
            self.change(Change::TakeDropped, stamp, &fields)
        });
        for change in [self.refused.due(), take].into_iter().flatten() {
            // One that is lost is counted, and does not stand in the way of the end.
            let _ = crate::session_change::record_session_change(
                &mut self.runtime,
                self.log.as_mut(),
                change,
            );
        }
        let lost = crate::runtime::regional_entries_unrecorded(&self.runtime);
        let reason = self.ended.as_deref().unwrap_or("the end of the script");
        let fields = reason_field(reason);
        let mut end = self.change(Change::End, stamp, &fields);
        if reason != QUIT_ENTERED {
            // Nobody at the position ended it; the position that was set is in the details.
            end.principal = oa_audit_core::CONSOLE_PRINCIPAL;
        }
        crate::session_change::record_session_change(&mut self.runtime, self.log.as_mut(), end)?;
        // An entry chain that did not answer for the entries is not waited for again.
        let answered = !self.close_unanswered.contains(&ENTRY_CHAIN_FILE);
        let until = if answered { until } else { Instant::now() };
        if let Some(log) = self.log.as_mut() {
            if !log.drain_entries_until(&mut self.runtime, until) {
                if answered {
                    self.close_unanswered.push(ENTRY_CHAIN_FILE);
                }
                return Err(CHAIN_SILENT.into());
            }
        }
        if crate::runtime::regional_entries_unrecorded(&self.runtime) > lost {
            return Err(CHAIN_REFUSED.into());
        }
        Ok(())
    }

    /// Logs the digest of each file the session was given, before its first cutoff.
    pub(super) fn log_files(&mut self) -> Result<(), String> {
        self.log_sector_config()?;
        self.log_code_bank()?;
        self.log_sua_file()?;
        self.log_acquisition_file()?;
        self.log_terrain_volumes()?;
        self.log_signin_config()
    }

    /// Logs the digest of the controller registry once at the start, so a replay given another
    /// file is refused by name at the first record. Nothing without a registry: no byte is logged.
    fn log_signin_config(&mut self) -> Result<(), String> {
        let Some(sha256) = crate::runtime::regional_signin_config_sha256(&self.runtime) else {
            return Ok(());
        };
        let command = crate::signin::SignInCommand {
            principal: 0,
            time_ns: 0,
            request: crate::signin::SignInRequest::Config { sha256 },
        };
        match self.input(&LogInput::SignIn(command))?.outcome {
            Outcome::SignIn(outcome) => outcome.map(|_| ()).map_err(|refusal| refusal.reason),
            _ => {
                Err("unexpected evidence for the controller registry; REPORT TO TECHNICIAN".into())
            }
        }
    }

    /// Logs the digest of the sector config once at the start, so a replay given another file is
    /// refused by name at the first record. Nothing without sectors: no byte is logged.
    fn log_sector_config(&mut self) -> Result<(), String> {
        let Some(sha256) = crate::runtime::regional_sector_config_sha256(&self.runtime) else {
            return Ok(());
        };
        let command = crate::sectors::SectorCommand {
            principal: 0,
            time_ns: 0,
            request: crate::sectors::SectorRequest::Config { sha256 },
        };
        self.sector_setting(command.clone())?;
        let positions = crate::runtime::regional_positions(&self.runtime);
        if positions.sectors.and_then(|s| s.supervisor()).is_none() {
            return Ok(());
        }
        let request = crate::sectors::SectorRequest::Cutover;
        self.sector_setting(crate::sectors::SectorCommand { request, ..command })
    }

    fn sector_setting(&mut self, command: crate::sectors::SectorCommand) -> Result<(), String> {
        match self.input(&LogInput::Sector(command))?.outcome {
            Outcome::Sector(outcome) => outcome.map(|_| ()).map_err(|refusal| refusal.reason),
            _ => Err("unexpected evidence for the sector config; REPORT TO TECHNICIAN".into()),
        }
    }

    /// Logs the digest of the code bank file once at the start, before any flight is seen, so a
    /// replay given another file or none is refused by name. Nothing without a bank: no byte.
    fn log_code_bank(&mut self) -> Result<(), String> {
        let Some(sha256) = crate::runtime::regional_code_bank_sha256(&self.runtime) else {
            return Ok(());
        };
        self.strict(&LogInput::CodeBank { sha256 }).map(|_| ())
    }

    /// Logs the digest of the adapted terrain volume file once at the start, so a replay given
    /// other volumes, or none, is refused by name. Nothing without a file: no byte.
    fn log_terrain_volumes(&mut self) -> Result<(), String> {
        let Some(sha256) = crate::runtime::regional_terrain_volumes_sha256(&self.runtime) else {
            return Ok(());
        };
        self.strict(&LogInput::TerrainVolumes { sha256 })
            .map(|_| ())
    }

    /// Logs the digest of the special use area file once at the start, so a replay given another
    /// file or none is refused by name. Nothing without a file: no byte.
    fn log_sua_file(&mut self) -> Result<(), String> {
        let Some(sha256) = crate::runtime::regional_sua_sha256(&self.runtime) else {
            return Ok(());
        };
        self.strict(&LogInput::SuaFile { sha256 }).map(|_| ())
    }

    /// Logs the digest of the auto-acquisition area file once at the start, so a replay given
    /// another file or none is refused by name. Nothing without a file: no byte.
    fn log_acquisition_file(&mut self) -> Result<(), String> {
        let Some(sha256) = crate::runtime::regional_acquisition_sha256(&self.runtime) else {
            return Ok(());
        };
        self.strict(&LogInput::AcquisitionFile { sha256 })
            .map(|_| ())
    }
}

pub(super) fn needs_controllers(
    preferences: Option<&Path>,
    registry: Option<&Path>,
) -> Result<(), String> {
    if preferences.is_some() && registry.is_none() {
        return Err("--preferences needs --controllers".into());
    }
    Ok(())
}

/// The native idle limit in seconds, 1 to 300.
pub(super) fn parse_idle(text: &str) -> Result<u64, String> {
    let idle = text
        .parse::<u64>()
        .map_err(|_| "idle limit must be seconds")?;
    if idle == 0 || idle > NATIVE_IDLE_LIMIT_SECONDS {
        return Err("idle limit must be 1..=300 seconds".into());
    }
    Ok(idle)
}
