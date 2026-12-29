//! How the session of a console begins: its log with the first records on it, and the runner over it.

use super::*;

/// Begins the log of the session of `runtime` at `input_log`, if it has one, with its audit chain in
/// `output` and the record of its start on that.
pub(super) fn log_begun(
    runtime: &mut RegionalRuntime,
    (input_log, output): (Option<&Path>, &Path),
    model_source: &crate::cli::ModelSource,
    holds: Option<oa_hold::Config>,
    loaded: &Loaded<'_>,
) -> Result<(Option<FileLog>, InputSide), String> {
    let sha = regional_adaptation_sha256(runtime);
    let mut log = input_log
        .map(|path| console_log(path, sha, loaded.defer_entries))
        .transpose()?;
    if loaded.training {
        // The mode is the first record of the log, taken before any other input and before the
        // first cutoff (OA-TRN-001, OA-REG-125).
        match log.as_mut() {
            Some(log) => {
                log.apply_strict(runtime, &LogInput::Training)?;
            }
            None => crate::runtime::regional_set_session_mode(
                runtime,
                crate::training::SessionMode::Training,
            )?,
        }
    }
    if let Some(log) = log.as_mut() {
        crate::input_log_audit::start(log, runtime)?;
    }
    if loaded.defer_entries && log.is_none() {
        // Said before the chain has a start on it: this session has none.
        return Err(
            "a session that settles its entries needs an input log; REPORT TO TECHNICIAN".into(),
        );
    }
    let side = start_entry_audit(runtime, log.as_mut(), output)?;
    // Before the entries are deferred, so that it is on the chain, and the first record of it,
    // before the session goes on: one that cannot record its start does not start.
    let started = session::start_of(runtime, model_source, holds, log.is_some(), loaded);
    crate::session_change::record_session_change(runtime, log.as_mut(), started)
        .map_err(|e| format!("{}: {e}", crate::session_change::START_NOT_RECORDED))?;
    if let Some(log) = log.as_mut().filter(|_| loaded.defer_entries) {
        // Logged by the session itself and not a setting: there is no way to start a session whose
        // loop settles entries without it.
        log.apply_strict(runtime, &LogInput::DeferEntries)?;
    }
    Ok((log, side))
}

impl SessionRunner {
    /// The runner of a live session that has done nothing yet, over `runtime` and its log; its files go
    /// to `output`, and its own clock begins at `start`.
    pub(super) fn over(
        runtime: RegionalRuntime,
        output: &Path,
        (log, side): (Option<FileLog>, InputSide),
        start: Instant,
    ) -> Self {
        let archive = crate::archive_writer::Archive::new(output);
        Self {
            runtime,
            local_activation: None,
            processor_report: String::new(),
            batches: Vec::new(),
            next_batch: 0,
            set_aside: SetAsideRows::default(),
            next_sequence: [0; 5],
            next_action: 0,
            selected: None,
            pointed: None,
            selected_by: None,
            actor: None,
            signin: None,
            queue: Vec::with_capacity(MAX_OPERATOR_QUEUE),
            last_entry: None,
            neighbour_ordinals: Vec::new(),
            recent_results: Vec::new(),
            current_frame: None,
            journal: {
                let mut journal = operator_journal_new();
                journal.spill_through(
                    &output.join(crate::operator_journal::JOURNAL_LOG_FILE),
                    archive.clone(),
                );
                journal
            },
            frames: crate::operator_frames::FrameRing::new(output).through(archive.clone()),
            archive,
            archive_told: [1; 4],
            output: output.to_path_buf(),
            settings_sha256: [0; 32],
            console_redraws: crate::redraw_window::RedrawWindow::new(),
            limits: LimitCounts::default(),
            entry_peak: (0, 0),
            report_buf: Vec::with_capacity(REPORT_BUFFER),
            wall_start: start,
            host: crate::host_faults::HostWatch::new(),
            power: None,
            weather: None,
            legacy: None,
            folders_wait: false,
            input_loss_unresolved: false,
            refusal_writer: None,
            refusal_next_told: 1,
            log,
            row_ticket: None,
            row_state: oa_display_interface::ENTRY_ACCEPTED,
            recording: Vec::new(),
            waiting_entries: Vec::with_capacity(crate::entry_pending::MAX_PENDING_ENTRIES),
            waiting_controls: Vec::with_capacity(crate::entry_pending::MAX_PENDING_ENTRIES),
            trainer: None,
            links: crate::training::LinkGuard::new(crate::training::SessionMode::Live),
            log_path: None,
            frame_time_ns: crate::host_faults::thread_frame_time(),
            close_unanswered: Vec::new(),
            close_limit: CLOSE_LIMIT,
            stop_told: StopTold::Nothing,
            log_stopped: None,
            ended: None,
            refused: refusals::Refused::default(),
            polling: false,
            side,
            fill: crate::fill_monitor::FillMonitor::default(),
            counts: Default::default(),
            later: Vec::new(),
            relief_pages: [Vec::new(), Vec::new()],
            fed: None,
            neighbour: None,
        }
    }
}

/// The input log of a console session. With a `person` at it (the device session, live or training)
/// the picture comes before the log: a disk too slow for the log never makes a frame late, and past
/// its bound the log stops and says so. A script has nobody at it, and its log waits for the disk.
/// A log with no writer thread syncs beside the step, which would hold the picture for as long as the
/// disk takes, so a session with a person at it does not start on one. Such a session also shows each
/// frame, and begins a new file behind it ([`FileLog::frame_out`]).
pub(super) fn console_log(
    path: &Path,
    model_sha: [u8; 32],
    person: bool,
) -> Result<FileLog, String> {
    let mut log = FileLog::create(path, model_sha)?;
    log.go_on_in_new_files();
    if person {
        log.go_on_at_frame_out();
        log.states_between_files();
    }
    drive_log(&mut log, person)?;
    Ok(log)
}
