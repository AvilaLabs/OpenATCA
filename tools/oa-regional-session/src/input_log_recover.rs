//! What is left of an input log after a crash (row w2-66, group commit; shell).
//!
//! With the group commit a frame can be shown before its record is durable, so a crash can leave
//! the log with records the disk never took and a torn last record. Recovery reads the log
//! without applying anything, keeps every record up to the last one whole and hash-linked to its
//! predecessor, and says where it stopped: the records, the bytes, and how many bytes after them
//! were cut. The files of the log are never changed, and one that goes on in later files is read to the
//! end of the last.

use crate::host_faults::{flag_and_minutes_decode, flag_and_minutes_encode};
use crate::input_log::{LogFault, StreamReader};
use crate::input_log_codec::{decode_stamp, encode_stamp};
use crate::input_log_set::LogSource;
use crate::switch_answers::Answers;
use oa_field_codec::{CodecError, Dec, Enc};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// What a log holds up to its last whole record.
// A7.2: cold struct, size guard waived; one per recovery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogRecovery {
    /// Whole, verified records.
    pub records: u64,
    /// Bytes of the header and those records.
    pub whole_bytes: u64,
    /// Bytes that follow them: a torn record, or a record that does not verify.
    pub cut_bytes: u64,
    /// The chain digest after the last whole record.
    pub tail: [u8; 32],
    /// Why the bytes after the last whole record are cut, if any are.
    pub fault: Option<String>,
}

impl LogRecovery {
    /// The line that states where the log was recovered to: its durable watermark.
    pub fn line(&self) -> String {
        format!(
            "recovered\t{}\t{}\t{}\t{}",
            self.records,
            self.whole_bytes,
            self.cut_bytes,
            oa_sha256::to_hex(&self.tail)
        )
    }
}

/// Reads `source` (a whole log, `total` bytes long in all its files) and returns the prefix that verifies. `Err`
/// when the header is not a log's (nothing to recover) or the source cannot be read.
pub fn recover_prefix<R: LogSource>(source: R, total: u64) -> Result<LogRecovery, LogFault> {
    let mut reader = StreamReader::for_any(source)?;
    let mut records = 0u64;
    let fault = loop {
        match reader.next_record() {
            Ok(Some(_)) => records += 1,
            Ok(None) => break None,
            // Neither a record out of its place nor a whole record of a later program is a torn end to
            // cut off: the log is refused.
            Err(fault)
                if crate::input_log_host::misplaced(&fault.reason)
                    || fault.reason.starts_with(crate::input_log::RECORD_NOT_KNOWN) =>
            {
                return Err(fault)
            }
            Err(fault) => break Some(format!("record {}: {}", fault.record, fault.reason)),
        }
    };
    let whole_bytes = reader.consumed_bytes();
    Ok(LogRecovery {
        records,
        whole_bytes,
        cut_bytes: total.saturating_sub(whole_bytes),
        tail: reader.tail(),
        fault,
    })
}

/// What a session rebuilt from a crashed run's log knows of that log.
// A7.2: cold struct, size guard waived; one per restart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resumed {
    /// Whole records applied again.
    pub records: u64,
    /// Bytes after the last whole record that the crash left and the rebuild cut.
    pub cut_bytes: u64,
    /// The stamp of the last cutoff the old run logged, which the restart notice measures from.
    pub last_stamp: Option<crate::entry_audit::Stamp>,
    /// Cutoffs the old run logged: the run goes on at the cutoff after them.
    pub cutoffs: u64,
    /// The state digest the rebuilt session reached at the last of them.
    pub last_state: Option<[u8; 32]>,
    /// Whether the old log had stopped before the old run ended, and what is known of it: the
    /// session is rebuilt as it was up to there, and what it did after is not in it.
    pub stopped: Option<crate::log_stop::StopNote>,
    /// Where and why the new log stopped in the rebuild, if it did: it holds a part of the session,
    /// and another restart from it would lose the rest.
    pub new_log_stop: Option<crate::input_log::LogStop>,
    /// What the old run's entry audit chain held behind the last flush its log holds.
    pub chain: crate::entry_chain_start::Carried,
    /// Why the old run ended, when it ended by a panic: the line its panic hook wrote beside its
    /// log (`host_faults::install_panic_abort`).
    pub panic: Option<String>,
}

/// What of an old log is applied to a session and written to its new log.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Carried {
    pub(crate) records: u64,
    pub(crate) cutoffs: u64,
    /// The stamp of the last cutoff and the state digest there.
    pub(crate) last_stamp: Option<crate::entry_audit::Stamp>,
    pub(crate) last_state: Option<[u8; 32]>,
    /// The receipt time of the last cutoff.
    pub(crate) last_receipt_ns: Option<i64>,
    /// Whether the old engine last said that its log could not start its next file.
    next_file: bool,
    /// The age in minutes it last gave for the newest state of its session, 0 for none.
    state_old: u64,
    /// Whether it last said that its picture was late, and that its host ran on battery.
    late: bool,
    on_battery: bool,
    /// Whether it last said that it had no supervisor, and no standby.
    no_supervisor: bool,
    no_standby: bool,
    /// How far the console of that session was.
    pub(crate) console: ConsoleAt,
}

/// How far a console was with its events and its entries, as its log tells it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ConsoleAt {
    /// The last sequence given to an event of each source.
    pub(crate) sequences: [u64; 5],
    /// Entries made.
    pub(crate) entries: u64,
}

impl Carried {
    /// Takes in one record of the log, `input`, applied with `evidence`. The live log calls it as it
    /// writes, and a rebuild as it reads.
    pub(crate) fn note(
        &mut self,
        input: &crate::input_log::LogInput,
        evidence: &crate::input_log::Evidence,
    ) {
        use crate::host_faults::CLASS_SUPERVISOR;
        use crate::host_faults::{CLASS_LATE, CLASS_NEXT_FILE, CLASS_STANDBY, CLASS_STATE_OLD};
        use crate::input_log::{Evidence, LogInput};
        self.records += 1;
        match input {
            LogInput::Step { stamp, batch } | LogInput::StepPerformance { stamp, batch, .. } => {
                self.last_stamp = Some(*stamp);
                self.last_receipt_ns = Some(batch.receipt_ns);
                self.console.step(batch);
                if let Evidence::Frame { state, .. } = evidence {
                    self.cutoffs += 1;
                    self.last_state = Some(*state);
                }
            }
            LogInput::HostNotice { class, value } if *class == CLASS_LATE => {
                self.late = crate::frame_work::late_standing(*value);
            }
            LogInput::HostNotice { class, value } if *class == CLASS_NEXT_FILE => {
                self.next_file = *value != 0;
            }
            LogInput::HostNotice { class, value } if *class == CLASS_STATE_OLD => {
                self.state_old = u64::try_from(*value).unwrap_or(0);
            }
            LogInput::HostNotice { class, value } if *class == CLASS_SUPERVISOR => {
                self.no_supervisor = *value != 0;
            }
            LogInput::HostNotice { class, value } if *class == CLASS_STANDBY => {
                self.no_standby = *value == 1;
            }
            LogInput::Power { on_mains, .. } => self.on_battery = !on_mains,
            LogInput::EntryRequest(_) => self.console.entries += 1,
            _ => {}
        }
    }
}

impl ConsoleAt {
    fn step(&mut self, batch: &crate::ReceiptBatch) {
        for event in &batch.events {
            if let Some(last) = self
                .sequences
                .get_mut(crate::operator::source_ix(event.source))
            {
                *last = event.sequence;
            }
        }
    }
}

/// Appends `carried` (OA-REG-156). It is taken apart with no `..`, so that what a session rebuilt
/// from the start knows of its old log, one rebuilt from a state knows too.
pub(crate) fn carried_encode(carried: &Carried, enc: &mut Enc) {
    let Carried {
        records,
        cutoffs,
        last_stamp,
        last_state,
        last_receipt_ns,
        next_file,
        state_old,
        late,
        on_battery,
        no_supervisor,
        no_standby,
        console,
    } = *carried;
    let ConsoleAt { sequences, entries } = console;
    enc.u64(records);
    enc.u64(cutoffs);
    enc.bool(last_stamp.is_some());
    encode_stamp(enc, last_stamp.unwrap_or_default());
    enc.bool(last_state.is_some());
    enc.raw(&last_state.unwrap_or_default());
    enc.bool(last_receipt_ns.is_some());
    enc.i64(last_receipt_ns.unwrap_or(0));
    flag_and_minutes_encode(enc, next_file, state_old);
    for flag in [late, on_battery, no_supervisor, no_standby] {
        enc.bool(flag);
    }
    for sequence in sequences {
        enc.u64(sequence);
    }
    enc.u64(entries);
}

/// Reads what [`carried_encode`] wrote.
pub(crate) fn carried_decode(dec: &mut Dec<'_>) -> Result<Carried, CodecError> {
    let records = dec.u64()?;
    let cutoffs = dec.u64()?;
    let stamp = (dec.bool()?, decode_stamp(dec)?);
    let state = (dec.bool()?, dec.arr()?);
    let receipt = (dec.bool()?, dec.i64()?);
    let (next_file, state_old) = flag_and_minutes_decode(dec)?;
    Ok(Carried {
        records,
        cutoffs,
        last_stamp: stamp.0.then_some(stamp.1),
        last_state: state.0.then_some(state.1),
        last_receipt_ns: receipt.0.then_some(receipt.1),
        next_file,
        state_old,
        late: dec.bool()?,
        on_battery: dec.bool()?,
        no_supervisor: dec.bool()?,
        no_standby: dec.bool()?,
        console: ConsoleAt {
            sequences: dec.u64s()?,
            entries: dec.u64()?,
        },
    })
}

/// Applies every record `reader` has to `runtime` and writes it to `log`, counting in `carried`.
/// `each` is told how far it is after every record. Returns the fault that ended the old log, if one
/// did; an error is a session that cannot go on.
pub(crate) fn apply_records<R: LogSource>(
    reader: &mut StreamReader<R>,
    log: &mut crate::input_log_file::FileLog,
    runtime: &mut crate::runtime::RegionalRuntime,
    (carried, answers): (&mut Carried, &mut Answers),
    each: &mut dyn FnMut(&Carried),
) -> Result<Option<LogFault>, String> {
    use crate::input_log::{Evidence, LogInput};
    // The old run's inputs follow the rule its log names, or the old one if it names none. A session
    // begun from a state has the rule already.
    if carried.records == 0 {
        crate::runtime::regional_set_entry_rule(runtime, crate::input_log_audit::EntryRule::Before);
    }
    loop {
        let input = match reader.next_record() {
            Ok(Some((_, input))) => input,
            Ok(None) => return Ok(None),
            Err(fault) => return Ok(Some(fault)),
        };
        // A record the old run refused is refused again, the same way: its evidence is the old one.
        let applied = log.apply(runtime, &input);
        carried.note(&input, &applied.evidence);
        answers.observe(&input, &applied);
        // What the record settled without saying so in its evidence.
        for (ticket, result) in crate::runtime::regional_take_display(runtime) {
            answers.settle(ticket, &result);
        }
        // A chain is started again on a new file: a session that cannot record does not go on.
        if let (LogInput::SetAudit { .. }, Evidence::Refused(reason)) = (&input, &applied.evidence)
        {
            return Err(reason.clone());
        }
        if let Some(frame) = applied.frame {
            crate::runtime::regional_reclaim(runtime, *frame);
        }
        each(carried);
    }
}

/// Ends the rebuild of an old engine's session as the session of this one, which goes on in `log`: the
/// records between the old engine's last and this one's first cutoff.
pub(crate) fn begin_own_run(
    log: &mut crate::input_log_file::FileLog,
    runtime: &mut crate::runtime::RegionalRuntime,
    carried: &Carried,
) -> Result<(), String> {
    use crate::host_faults::CLASS_SUPERVISOR;
    use crate::host_faults::{CLASS_LATE, CLASS_NEXT_FILE, CLASS_STANDBY, CLASS_STATE_OLD};
    use crate::input_log::LogInput;
    let over = |class| LogInput::HostNotice { class, value: 0 };
    // What the old engine last said of itself, of its cover and of its host's power is not said of this
    // one, whose own watches begin with nothing raised and would never clear it.
    let behind = crate::runtime::regional_log_behind(runtime).is_some();
    let cleared = [
        (behind, LogInput::LogBehind { lag: 0 }),
        (carried.next_file, over(CLASS_NEXT_FILE)),
        (carried.state_old > 0, over(CLASS_STATE_OLD)),
        (carried.late, over(CLASS_LATE)),
        (carried.no_supervisor, over(CLASS_SUPERVISOR)),
        (carried.no_standby, over(CLASS_STANDBY)),
        (
            carried.on_battery,
            LogInput::Power {
                on_mains: true,
                runtime_left_s: crate::frame_work::MAINS.runtime_left_s,
            },
        ),
    ];
    for (_, input) in cleared.iter().filter(|(stands, _)| *stands) {
        log.apply_strict(runtime, input)?;
    }
    // The run goes on under the rule of today, and its log says from where.
    if crate::runtime::regional_entry_rule(runtime) == crate::input_log_audit::EntryRule::Before {
        log.apply_strict(
            runtime,
            &LogInput::Audit(crate::input_log_audit::AuditInput::EntryRule),
        )?;
    }
    // The records were judged again as they were written to the new log, under the present rules
    // whatever the old log named.
    if crate::runtime::regional_rules(runtime).named != crate::session_rules::PRESENT {
        crate::session_rules::name_in_log(runtime, log)?;
    }
    // The first frame of this engine is newer to a display than any the old one showed. The step is on
    // disk before that frame is made, as the rest of the rebuild is.
    let now = std::time::UNIX_EPOCH
        .elapsed()
        .map_or(0, |since| i64::try_from(since.as_millis()).unwrap_or(0));
    // The old engine's links to the neighbours went with it.
    if let Some(input) = crate::interfacility::logged::own_run(runtime, now) {
        log.apply_strict(runtime, &input)?;
    }
    log.apply_strict(
        runtime,
        &LogInput::HostNotice {
            class: crate::host_faults::CLASS_FRAME_NUMBER,
            value: crate::host_faults::number_step(carried.last_stamp, now),
        },
    )
    .map(drop)
}

/// Restarts a session from the log of the run that was killed (row w5-05). The old log is recovered
/// to its last whole, hash-linked record, in the last of its files (none is changed), and every record
/// up to there is applied to `runtime` and written to `log`, a new log the caller made for the
/// adaptation of `runtime`, as it is applied, so that the new log alone rebuilds the same session
/// and the run goes on in it. The returned log takes the first input of the restarted run.
///
/// `old_chain` is the entry audit chain of that run, for a run that had one: a record it holds and its
/// log does not is carried to the new chain, which is the file `log` was given.
pub fn resume(
    old: &Path,
    old_chain: Option<&Path>,
    mut log: crate::input_log_file::FileLog,
    runtime: &mut crate::runtime::RegionalRuntime,
) -> Result<(crate::input_log_file::FileLog, Resumed), String> {
    crate::runtime::package_approval::regional_may_go_on(runtime)?;
    // The restart is of a live run: the log of a training run is simulated input (OA-TRN-008),
    // refused before anything is written beside it.
    let mut head = Vec::with_capacity(crate::training::LOG_HEAD_BYTES);
    crate::input_log_file::open_log(old)?
        .take(crate::training::LOG_HEAD_BYTES as u64)
        .read_to_end(&mut head)
        .map_err(|error| format!("read the head of the log: {error}"))?;
    if crate::training::log_head_is_training(&head) {
        return Err(crate::training::refused_link(
            crate::training::SessionMode::Live,
            &crate::training::Link::Input {
                source: crate::training::InputSource::Simulated,
                name: &old.display().to_string(),
            },
        ));
    }
    let recovery = recover_log_file(old)?;
    let adaptation = crate::runtime::regional_adaptation_sha256(runtime);
    let source = crate::input_log_file::open_log(old)?;
    let mut reader = StreamReader::new(source, &adaptation)
        .map_err(|fault| crate::input_log_file::fault_text(&fault))?;
    // Nobody is at a session that is being rebuilt: its new log waits for the disk, and is whole.
    log.begin_rebuild();
    let (mut carried, mut answers) = (Carried::default(), Answers::default());
    let reached = (&mut carried, &mut answers);
    let fault = apply_records(&mut reader, &mut log, runtime, reached, &mut |_| ())?;
    // The log ends where the recovery found its last whole record, in the same torn record if in one.
    if carried.records != recovery.records {
        let held = format!("the log held {} records and now", recovery.records);
        let ends = fault.map_or_else(String::new, |fault| {
            crate::input_log_file::fault_text(&fault)
        });
        return Err(format!("{held} {}; {ends}", carried.records));
    }
    begin_own_run(&mut log, runtime, &carried)?;
    log.end_rebuild();
    let chain = carry_chain(old_chain, runtime);
    runtime.carry_answers(answers.finish());
    let new_log_stop = log.stop().cloned();
    Ok((
        log,
        Resumed {
            records: carried.records,
            cut_bytes: recovery.cut_bytes,
            last_stamp: carried.last_stamp,
            cutoffs: carried.cutoffs,
            last_state: carried.last_state,
            stopped: crate::log_stop::known(old),
            new_log_stop,
            chain,
            panic: panic_reason(old),
        },
    ))
}

/// Has the rows that wait in the rebuilt session looked for on the old run's chain
/// ([`crate::entry_chain_start::carry`]): the session's first input then takes those as recorded and
/// the others as lost.
pub(crate) fn carry_chain(
    old: Option<&Path>,
    runtime: &crate::runtime::RegionalRuntime,
) -> crate::entry_chain_start::Carried {
    let (Some((path, at)), Some(pending)) = (
        crate::runtime::regional_entry_chain(runtime),
        crate::runtime::regional_pending_entries(runtime),
    ) else {
        return crate::entry_chain_start::Carried::default();
    };
    let rows: Vec<_> = pending
        .rows_from(pending.flushed())
        .map(|(abs, row)| (abs, row.clone(), None))
        .collect();
    crate::entry_chain_start::carry(old, &path, at, &rows)
}

/// The reason the run that wrote `old` ended by a panic, if its hook left one beside the log.
fn panic_reason(old: &Path) -> Option<String> {
    let mut text = String::new();
    crate::input_log_file::open_log(&crate::host_faults::panic_path(old))
        .ok()?
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

/// Recovers the log at `path`, in all its files, and writes the line that states the watermark to
/// `<path>.recovery`, a new file. The log itself is left as the crash left it.
pub fn recover_log_file(path: &Path) -> Result<LogRecovery, String> {
    let files = crate::input_log_file::open_log(path)?;
    let total = files
        .total_bytes()
        .map_err(|error| format!("guarded input: {error}"))?;
    let recovery =
        recover_prefix(files, total).map_err(|fault| crate::input_log_file::fault_text(&fault))?;
    let mut line = crate::input_log_file::create_new(&beside(path, "recovery"))?;
    writeln!(line, "{}", recovery.line())
        .and_then(|()| line.sync_all())
        .map_err(|error| format!("write the recovery line: {error}"))?;
    Ok(recovery)
}

fn beside(path: &Path, extension: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".");
    name.push(extension);
    PathBuf::from(name)
}
