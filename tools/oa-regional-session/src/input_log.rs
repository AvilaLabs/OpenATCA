//! Ordered, hash-chained log of every input the regional session consumes (shell). Each record
//! is appended before the input is applied ("log first, then apply"), carries its sequence
//! number and the digest of the record before it, and a session rebuilt from the log alone
//! reproduces the live session's frames. No signing here: the chain detects a flipped byte, a
//! dropped, duplicated or reordered record, and a log written for another adaptation, but not
//! truncation at a record boundary (a prefix of a log is a valid log) and not a forger who
//! recomputes the digests.
//!
//! Layout: `OAINLOG2` and the adaptation SHA-256, then records of `seq u64, kind u8,
//! len u32, body, previous digest, own digest` (little endian). A record's digest is the SHA-256
//! of its bytes up to and including `previous`; the first record's `previous` is the SHA-256 of
//! the 40 header bytes.

use crate::separation_mode::{Basis, SeparationSettings};
use std::sync::Arc;

use crate::alert_control::{
    AlertControlAudit, AlertControlCommand, AlertControlReceipt, AlertControlRefusal,
};
use crate::durable_sync::{Drained, Lost, SyncJob, SyncWriter, Written};
use crate::entry_audit::Stamp;
use crate::holds::{HoldCommand, HoldReceipt, HoldRefusal};
use crate::input::InputError;
use crate::input_log_codec::{
    decode_batch, decode_identity, decode_stamp, encode_batch, encode_identity, encode_stamp,
    CodecError, Dec, Enc,
};
use crate::input_log_codec_ext::{
    decode_alert_command, decode_ctl, decode_envelopes, decode_hold_command, decode_input_error,
    decode_sector_command, decode_signin_command, decode_sua_command, decode_track_command,
    decode_view_command, encode_alert_command, encode_ctl, encode_envelopes, encode_hold_command,
    encode_input_error, encode_sector_command, encode_signin_command, encode_sua_command,
    encode_track_command, encode_view_command,
};
use crate::input_log_more::{
    apply_ack, apply_entry, apply_nam_handoff, apply_nam_local, apply_nam_peer, apply_nam_receive,
    decode_ack, decode_entry, decode_nam_config, decode_nam_handoff, decode_nam_local,
    decode_nam_receive, encode_ack, encode_entry, encode_nam_config, encode_nam_handoff,
    encode_nam_local, encode_nam_receive, EntryLog, NamHandoffReceive, NamLocalEvent, NamReceive,
    QuarantineAck,
};
use crate::input_log_state::{debug_sha256, pending_state_digest, state_digest};
use crate::liveview::{ViewCommand, ViewReceipt, ViewRefusal};
use crate::msaw_bridge::load_msaw_manifest;
use crate::msaw_provider::regional::RegionalData;
use crate::nam_flight::NamFlightResult;
use crate::nam_handoff::NamIngressResult;
use crate::runtime::{
    regional_adaptation_sha256, regional_ca_control, regional_clear_selection,
    regional_console_overlay, regional_ctl_apply, regional_deselect, regional_enable_msaw,
    regional_enable_synthetic_msaw, regional_entry_checkpoint, regional_frame_spec,
    regional_key_rename_evidence, regional_pixels, regional_refuse_row,
    regional_refuse_unlisted_rows, regional_select, regional_set_entry_audit,
    regional_set_entry_stamp, regional_step_optional, regional_step_with_performance_optional,
    regional_take_arm, regional_take_cancel, regional_take_confirm, regional_take_expire,
    QuarantineMaintenanceReceipt, RegionalFrame, RegionalRuntime, MAX_PERFORMANCE_ENVELOPES,
};
use crate::runtime::{regional_set_log_behind, regional_set_log_stopped};
use crate::sectors::{SectorCommand, SectorReceipt, SectorRefusal};
use crate::session::RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT;
use crate::signin::{SignInCommand, SignInReceipt, SignInRefusal};
use crate::sua::{SuaCommand, SuaReceipt, SuaRefusal};
use crate::track_control::{TrackCommand, TrackReceipt, TrackRefusal};
use crate::ReceiptBatch;
use oa_display::core::ctl_tools::CtlCommand;
use oa_display::interaction::{FlightIdentity, PendingTake, TakeConfirm};
use oa_flight::trajectory::PerformanceEnvelope;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Most radar rows one `Radar` record carries: a cutoff's worth of a whole-US hour at one second is
/// under 6,000 plots, 2.7 times that, and 16,384 rows of the 256-byte limit stay under the 8 MiB record.
pub const MAX_RADAR_ROWS_PER_RECORD: usize = 16_384;
const MAGIC: &[u8; 8] = b"OAINLOG2";
/// The first format: a cutoff carried no clock stamp, so a replay could not reproduce the entry
/// audit records. Refused by name.
const MAGIC_V1: &[u8; 8] = b"OAINLOG1";
const HEADER_BYTES: usize = 40;
/// Bytes of a record around its body: sequence, kind, length, previous digest, own digest.
pub(crate) const RECORD_FRAME_BYTES: usize = 8 + 1 + 4 + 32 + 32;
/// Bytes of a record's head: sequence, kind, length.
const RECORD_HEAD_BYTES: usize = 8 + 1 + 4;
/// Largest record body: a recorded-hour cutoff is 8,192 events of under 600 bytes each.
pub const MAX_RECORD_BODY_BYTES: usize = 8 * 1024 * 1024;
/// Console text is at most 128 bytes (runtime bound); the log refuses more.
pub(crate) const MAX_CONSOLE_BYTES: usize = 128;

/// The kind byte and body an input is logged as: the part of its record that does not depend on
/// where in the log it sits, so two nodes that consumed the same input hold the same bytes. A
/// node's record hashes this as the data of the input's leaf (docs/NODE_NETWORK.md section 3).
pub fn record_kind_and_body(input: &LogInput) -> Result<(u8, Vec<u8>), String> {
    encode_input(input).map_err(|error| format!("{error:?}"))
}

/// One input the session consumes, in the form it is logged.
// A7.2: cold enum, size guard waived; one per record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LogInput {
    /// One clock/input cutoff: surveillance, flight data, route and controller-entry events,
    /// with the clock readings its entry audit records carry.
    Step {
        batch: ReceiptBatch,
        stamp: Stamp,
    },
    Select {
        address: u32,
        generation: u32,
        identity: Option<FlightIdentity>,
    },
    Deselect,
    ClearSelection,
    Console(String),
    TakeArm {
        identity: FlightIdentity,
        generation: u32,
        unit: u32,
        now_micros: u64,
    },
    TakeConfirm {
        now_micros: u64,
    },
    TakeExpire {
        now_micros: u64,
    },
    TakeCancel,
    /// A cutoff stepped with caller-supplied performance envelopes.
    StepPerformance {
        batch: ReceiptBatch,
        envelopes: Vec<PerformanceEnvelope>,
        stamp: Stamp,
    },
    /// One conflict-alert control command, audited on the entry chain the runtime holds.
    AlertControl(AlertControlCommand),
    /// One controller-tool entry.
    CtlApply(CtlCommand),
    /// Starts the entry audit chain from genesis with the principal registry given as its text
    /// form.
    SetAudit {
        registry: Vec<u8>,
    },
    /// One input row set aside as invalid.
    RefuseRow {
        line: u64,
        kind: InputError,
    },
    /// `rows` more set-aside rows whose line numbers are no longer held.
    RefuseUnlisted {
        rows: u64,
    },
    /// Attaches the synthetic-terrain MSAW service.
    EnableSyntheticMsaw,
    /// The state of the "log behind" line as a cutoff is stepped: `lag` earlier cutoffs not yet on
    /// disk, or 0 for the line cleared. It is logged so that a replay shows the line where the live
    /// run showed it (OA-REG-078).
    LogBehind {
        lag: u32,
    },
    /// A fact about the host the engine runs on, written before the cutoff whose frame first shows
    /// it: the engine was restarted, the wall clock stepped, or the frames are late (OA-REG-109 to
    /// OA-REG-111). Logged so that a replay shows the status where the live run showed it.
    HostNotice {
        class: u8,
        value: i64,
    },
    /// The power the host runs on, written when it changes (a mains loss or return, or the minutes
    /// of battery left changing) before the cutoff whose frame first shows it. While `on_mains` is
    /// false the frame skips every non-safety piece of its work and says so (OA-REG-117 to
    /// OA-REG-124). `runtime_left_s` is 0 when the host does not say.
    Power {
        on_mains: bool,
        runtime_left_s: u32,
    },
    /// Turns the weather layer on with the run's settings (OA-WX-021), logged before the first
    /// step: a replay draws from the log alone.
    WeatherSetup(crate::weather::WeatherSetup),
    /// The length and digest of one weather file as the watched directory gave it, logged before
    /// the step that first shows it; its bytes are in the store beside the log.
    WeatherFile(crate::weather::WeatherFile),
    /// Something wrong with the weather input began (`on`) or ended.
    WeatherTrouble {
        trouble: oa_wx::Trouble,
        on: bool,
    },
    /// The session is a training session (tag 50): the first record of its log. The runtime takes
    /// the mode once, before its first cutoff, and every frame says TRAINING from then on
    /// (OA-TRN-001, OA-REG-125). A live session writes none.
    Training,
    /// Attaches MSAW from the session's manifest, loaded as of `cutoff_ms`.
    EnableMsaw {
        cutoff_ms: i64,
    },
    /// One controller-entry audit record appended to the entry chain (an expired take). A session
    /// that defers its records logs [`crate::input_log_audit::AuditInput::QueueEntry`] instead: there
    /// this one is refused, as it was before that input existed.
    RecordEntry(EntryLog),
    /// Configures the NAM peer session: setup, logged once before the first NAM input.
    NamPeer(oa_nam::session::Config),
    /// A local event of the NAM peer session.
    NamLocal {
        event: NamLocalEvent,
        now_ms: u64,
    },
    /// One framed NAM message as the flight runtime consumes it.
    NamReceive(Box<NamReceive>),
    /// One framed NAM handoff message (tag 39): an RTI, RLA, RTA, RTU, LRM, TOC or AOC, applied
    /// to the open handoffs and the flight table.
    NamHandoff(Box<NamHandoffReceive>),
    /// A manual quarantine handoff by a named principal.
    QuarantineAck(Box<QuarantineAck>),
    /// The position profile of the run (tag 25): pixel pitch, viewing distance and brightness.
    /// It changes the pixels, so a replay of a run that had one must have it, logged once before
    /// the first cutoff (OA-DSP-127).
    SetPosition {
        pitch_um: u16,
        distance_mm: u16,
        brightness_pct: Option<u8>,
    },
    /// The run's 3 NM separation settings (tag 54), logged once before the first cutoff: they say
    /// which tracks are held at 5 NM, so a replay takes them from the log (OA-CA-090, OA-CA-091).
    /// A log without the record replays with the default.
    SeparationSettings(crate::separation_mode::SeparationSettings),
    /// The rules the run judged its traffic under (tag 57), by their number in
    /// [`crate::session_rules`], logged once before the first cutoff.
    SessionRules {
        number: u16,
    },
    /// One controller entry on the table of holds, audited on the entry chain.
    Hold(HoldCommand),
    /// Turns the route conformance on with the run's settings (OA-FLT-062), logged once before
    /// the first step so a replay judges the same flights.
    EnableRouteConform(crate::route_conform::RouteConformSetup),
    /// One controller entry on the sectors, or the setting of which position this console is
    /// (OA-FLT-063).
    Sector(SectorCommand),
    /// The SHA-256 of the CRDA config file the run was given (OA-DSP-130), logged first so a
    /// replay given another file is refused by name.
    CrdaConfig {
        sha256: [u8; 32],
    },
    /// The SHA-256 of the wake config file the run was given (OA-DSP-155), logged so a replay
    /// given another file is refused by name.
    WakeConfig {
        sha256: [u8; 32],
        /// The SHA-256 of the wake table's text (OA-DSP-148) the run read its minima from.
        table_sha256: [u8; 32],
    },
    /// The SHA-256 of the beacon code bank file the run was given (OA-FLT-065), logged before any
    /// flight so a replay given another file, or none, is refused by name.
    CodeBank {
        sha256: [u8; 32],
    },
    /// One sign-in, sign-out or relief of a controller at a position, or the digest of the
    /// controller registry the run was given (OA-FLT-066).
    SignIn(SignInCommand),
    /// One range, centre or viewing profile change of the scope (OA-DSP-133).
    View(ViewCommand),
    /// The SHA-256 of the special use area file the run was given (OA-DSP-136), logged before the
    /// first step so a replay given another file, or none, is refused by name.
    SuaFile {
        sha256: [u8; 32],
    },
    /// One special use area set active or inactive (OA-DSP-136).
    Sua(SuaCommand),
    /// The SHA-256 of the auto-acquisition area file the run was given (OA-TRK-459), logged before
    /// the first step so a replay given another file, or none, is refused by name.
    AcquisitionFile {
        sha256: [u8; 32],
    },
    /// One track entry: a start, drop, suspend, coast or free of a track, a departure release, or
    /// an auto-acquisition area turned on or off (OA-TRK-455).
    Track(TrackCommand),
    /// The SHA-256 of the adapted terrain volume file the run was given (OA-CA-062), logged before
    /// the first step so a replay given other volumes, or none, is refused by name.
    TerrainVolumes {
        sha256: [u8; 32],
    },
    /// The SHA-256 of the radar site table the run was given and whether registration is on
    /// (OA-REG-098), logged before the first step so a replay given another table, none, or the
    /// other setting is refused by name. Written only by a run that has radar.
    RadarSetup {
        sha256: [u8; 32],
        registration: bool,
    },
    /// The radar rows of one cutoff, as the sensor sent them (OA-REG-065 form), logged before the
    /// step that consumes them.
    Radar(Vec<crate::radar_input::RadarRow>),
    /// One controller entry as the request a display made of the engine (OA-DIF-010): the bytes of
    /// the request of `docs/interface/ENTRY_REQUEST.md`, logged before what the entry does, so a
    /// replay reads the entry without the console grammar. It changes no state: the effects of
    /// the entry are the records that follow it.
    EntryRequest(Vec<u8>),
    /// One presentation report of a display (OA-DIF-016): the bytes of
    /// `docs/interface/PRESENTATION_REPORT.md`, logged before the engine takes them, so a replay
    /// takes the same reports at the same places and raises the same statuses. Unlike a request it
    /// changes the engine's state: what it counts, and DISPLAY NOT PRESENTING. `answers` is the
    /// number of the frame the engine matched the report to by its digest (0 for none), which a
    /// replay cannot find again: the digest of a frame covers console entry results.
    DisplayReport {
        answers: u64,
        bytes: Vec<u8>,
    },
    /// From here on every record of the entry chain goes through the outbox, and a controller
    /// entry waits for its record and takes effect at its own `EntryApply` (OA-REG-116). Logged
    /// once, after `SetAudit`; a log without it replays as logs always did.
    DeferEntries,
    /// The first `records` rows of the outbox are on the chain: the step takes the chain position
    /// they reach. Bit `i` of `lost` is set when row `i` was not written, which a replay skips.
    ChainFlush {
        records: u32,
        lost: u64,
    },
    /// The waiting entry `ticket`, whose record is not on the chain yet, is refused with `reason`:
    /// its refusal is queued and nothing changes.
    EntryRefuse {
        ticket: u64,
        reason: String,
    },
    /// The oldest waiting entry, `ticket`, whose record is on the chain, takes effect.
    EntryApply {
        ticket: u64,
    },
    /// The rule the entry records follow, or a record queued with no one waiting for it (kinds 55
    /// and 56, see [`crate::input_log_audit`]).
    Audit(crate::input_log_audit::AuditInput),
}

pub(crate) fn encode_input(input: &LogInput) -> Result<(u8, Vec<u8>), CodecError> {
    let mut enc = Enc::new();
    let kind = match input {
        LogInput::Step { batch, stamp } => {
            encode_batch(&mut enc, batch)?;
            encode_stamp(&mut enc, *stamp);
            1
        }
        LogInput::Select {
            address,
            generation,
            identity,
        } => {
            enc.u32(*address);
            enc.u32(*generation);
            enc.bool(identity.is_some());
            if let Some(identity) = identity {
                encode_identity(&mut enc, identity);
            }
            2
        }
        LogInput::Deselect => 3,
        LogInput::ClearSelection => 4,
        LogInput::Console(text) => {
            if text.len() > MAX_CONSOLE_BYTES {
                return Err(CodecError::BadValue("console text length"));
            }
            enc.raw(text.as_bytes());
            5
        }
        LogInput::TakeArm {
            identity,
            generation,
            unit,
            now_micros,
        } => {
            encode_identity(&mut enc, identity);
            enc.u32(*generation);
            enc.u32(*unit);
            enc.u64(*now_micros);
            6
        }
        LogInput::TakeConfirm { now_micros } => {
            enc.u64(*now_micros);
            7
        }
        LogInput::TakeExpire { now_micros } => {
            enc.u64(*now_micros);
            8
        }
        LogInput::TakeCancel => 9,
        other => encode_more(&mut enc, other)?,
    };
    Ok((kind, enc.bytes))
}

/// The record kinds from 10: the inputs beyond the controller and cutoff set.
fn encode_more(enc: &mut Enc, input: &LogInput) -> Result<u8, CodecError> {
    Ok(match input {
        LogInput::StepPerformance {
            batch,
            envelopes,
            stamp,
        } => {
            encode_batch(enc, batch)?;
            encode_envelopes(enc, envelopes)?;
            encode_stamp(enc, *stamp);
            10
        }
        LogInput::AlertControl(command) => {
            encode_alert_command(enc, command)?;
            11
        }
        LogInput::CtlApply(command) => {
            encode_ctl(enc, command);
            12
        }
        LogInput::SetAudit { registry } => {
            enc.u32(u32::try_from(registry.len()).map_err(|_| CodecError::BadValue("count"))?);
            enc.raw(registry);
            13
        }
        LogInput::RefuseRow { line, kind } => {
            enc.u64(*line);
            encode_input_error(enc, *kind);
            14
        }
        LogInput::RefuseUnlisted { rows } => {
            enc.u64(*rows);
            15
        }
        LogInput::EnableSyntheticMsaw => 16,
        LogInput::EnableMsaw { cutoff_ms } => {
            enc.i64(*cutoff_ms);
            17
        }
        other => encode_extra(enc, other)?,
    })
}

/// Record 54: whether the basis is the track's, then the two declarations.
fn encode_separation(enc: &mut Enc, settings: SeparationSettings) -> u8 {
    enc.bool(settings.basis == Basis::Track);
    enc.bool(settings.adsb_validated);
    enc.bool(settings.feed_labels_non_direct);
    54
}

fn decode_separation(dec: &mut Dec<'_>) -> Result<LogInput, CodecError> {
    Ok(LogInput::SeparationSettings(SeparationSettings {
        basis: if dec.bool()? {
            Basis::Track
        } else {
            Basis::Radar
        },
        adsb_validated: dec.bool()?,
        feed_labels_non_direct: dec.bool()?,
    }))
}

/// The record kinds from 18: entry audit, NAM peer session and quarantine handoff.
fn encode_extra(enc: &mut Enc, input: &LogInput) -> Result<u8, CodecError> {
    Ok(match input {
        LogInput::RecordEntry(entry) => {
            encode_entry(enc, entry)?;
            18
        }
        LogInput::NamPeer(config) => {
            encode_nam_config(enc, config);
            19
        }
        LogInput::NamLocal { event, now_ms } => {
            encode_nam_local(enc, event, *now_ms);
            20
        }
        LogInput::NamReceive(message) => {
            encode_nam_receive(enc, message)?;
            21
        }
        LogInput::QuarantineAck(ack) => {
            encode_ack(enc, ack)?;
            22
        }
        LogInput::NamHandoff(message) => {
            encode_nam_handoff(enc, message)?;
            39
        }
        LogInput::SetPosition {
            pitch_um,
            distance_mm,
            brightness_pct,
        } => {
            enc.u16(*pitch_um);
            enc.u16(*distance_mm);
            enc.bool(brightness_pct.is_some());
            enc.u8(brightness_pct.unwrap_or(0));
            25
        }
        LogInput::SeparationSettings(settings) => encode_separation(enc, *settings),
        LogInput::SessionRules { number } => crate::session_rules::encode(enc, *number),
        LogInput::Hold(command) => {
            encode_hold_command(enc, command);
            23
        }
        // Tag 23 is the hold's.
        LogInput::EnableRouteConform(setup) => {
            enc.u32(setup.limit_mm);
            enc.u8(setup.raise_after);
            enc.u8(setup.clear_after);
            enc.u32(setup.gap_s);
            enc.u16(setup.work_cap);
            24
        }
        LogInput::Sector(command) => {
            encode_sector_command(enc, command)?;
            26
        }
        LogInput::CrdaConfig { sha256 } => {
            enc.raw(sha256);
            27
        }
        LogInput::CodeBank { sha256 } => {
            enc.raw(sha256);
            28
        }
        LogInput::WakeConfig {
            sha256,
            table_sha256,
        } => {
            enc.raw(sha256);
            enc.raw(table_sha256);
            36
        }
        // Tag 29 is not used.
        LogInput::SignIn(command) => {
            encode_signin_command(enc, command);
            30
        }
        LogInput::View(command) => {
            encode_view_command(enc, command);
            31
        }
        LogInput::SuaFile { sha256 } => {
            enc.raw(sha256);
            32
        }
        LogInput::Sua(command) => {
            encode_sua_command(enc, command);
            33
        }
        LogInput::Track(command) => {
            encode_track_command(enc, command);
            42
        }
        LogInput::AcquisitionFile { sha256 } => {
            enc.raw(sha256);
            43
        }
        LogInput::RadarSetup {
            sha256,
            registration,
        } => {
            enc.raw(sha256);
            enc.u8(u8::from(*registration));
            34
        }
        LogInput::Radar(rows) => {
            if rows.len() > MAX_RADAR_ROWS_PER_RECORD {
                return Err(CodecError::BadValue("radar rows"));
            }
            enc.u32(u32::try_from(rows.len()).map_err(|_| CodecError::BadValue("radar rows"))?);
            for row in rows {
                enc.i64(row.receipt_ns);
                enc.u8(row.sac);
                enc.u8(row.sic);
                enc.u16(
                    u16::try_from(row.block.len())
                        .map_err(|_| CodecError::BadValue("radar block"))?,
                );
                enc.raw(&row.block);
            }
            35
        }
        LogInput::LogBehind { lag } => {
            enc.u32(*lag);
            37
        }
        LogInput::HostNotice { class, value } => {
            enc.u8(*class);
            enc.i64(*value);
            44
        }
        LogInput::TerrainVolumes { sha256 } => {
            enc.raw(sha256);
            38
        }
        LogInput::EntryRequest(bytes) => {
            if bytes.len() > oa_display_interface::REQUEST_MAX_LEN {
                return Err(CodecError::BadValue("entry request length"));
            }
            enc.raw(bytes);
            40
        }
        LogInput::DisplayReport { answers, bytes } => {
            if bytes.len() > oa_display_interface::REPORT_MAX_LEN {
                return Err(CodecError::BadValue("display report length"));
            }
            enc.u64(*answers);
            enc.raw(bytes);
            41
        }
        _ => return encode_entry_flow(enc, input),
    })
}

/// The kinds that carry an entry's record through the outbox (OA-REG-116), and the host's power
/// (OA-REG-121).
fn encode_entry_flow(enc: &mut Enc, input: &LogInput) -> Result<u8, CodecError> {
    Ok(match input {
        LogInput::DeferEntries => 45,
        LogInput::ChainFlush { records, lost } => {
            enc.u32(*records);
            enc.u64(*lost);
            46
        }
        LogInput::EntryRefuse { ticket, reason } => {
            if reason.len() > MAX_ENTRY_REASON_BYTES {
                return Err(CodecError::BadValue("entry refusal reason length"));
            }
            enc.u64(*ticket);
            enc.raw(reason.as_bytes());
            47
        }
        LogInput::EntryApply { ticket } => {
            enc.u64(*ticket);
            48
        }
        LogInput::Power {
            on_mains,
            runtime_left_s,
        } => {
            enc.u8(u8::from(*on_mains));
            enc.u32(*runtime_left_s);
            49
        }
        LogInput::WeatherSetup(setup) => {
            enc.u8(match setup.mode {
                oa_wx::Mode::EnRoute => 1,
                oa_wx::Mode::Terminal => 2,
            });
            enc.u32(setup.stale_s);
            enc.u32(setup.max_cells);
            51
        }
        LogInput::WeatherFile(file) => {
            enc.u64(file.size);
            enc.raw(&file.sha256);
            enc.u8(u8::from(file.stored));
            52
        }
        LogInput::WeatherTrouble { trouble, on } => {
            enc.u8(*trouble as u8);
            enc.u8(u8::from(*on));
            53
        }
        LogInput::Training => crate::training::TRAINING_RECORD_KIND,
        LogInput::Audit(input) => crate::input_log_audit::encode(enc, input)?,
        _ => return Err(CodecError::BadValue("input kind")),
    })
}

/// The longest reason an entry refusal carries: the longest refusal text the controller bridge
/// makes is under 200 bytes.
const MAX_ENTRY_REASON_BYTES: usize = 256;

/// The input a kind byte and body (`record_kind_and_body`) make, or `None` if they are not the
/// log's encoding of one: the reading back of what a node's record hashes and a peer is sent.
pub fn input_from_kind_and_body(kind: u8, body: &[u8]) -> Option<LogInput> {
    decode_input(kind, body).ok()
}

pub(crate) fn decode_input(kind: u8, body: &[u8]) -> Result<LogInput, CodecError> {
    let mut dec = Dec::new(body);
    let input = match kind {
        1 => LogInput::Step {
            batch: decode_batch(&mut dec, RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT)?,
            stamp: decode_stamp(&mut dec)?,
        },
        2 => {
            let address = dec.u32()?;
            let generation = dec.u32()?;
            let identity = if dec.bool()? {
                Some(decode_identity(&mut dec)?)
            } else {
                None
            };
            LogInput::Select {
                address,
                generation,
                identity,
            }
        }
        3 => LogInput::Deselect,
        4 => LogInput::ClearSelection,
        5 => {
            if body.len() > MAX_CONSOLE_BYTES {
                return Err(CodecError::BadValue("console text length"));
            }
            let text = dec.rest(body.len())?;
            let text =
                std::str::from_utf8(text).map_err(|_| CodecError::BadValue("console text"))?;
            LogInput::Console(text.to_owned())
        }
        6 => LogInput::TakeArm {
            identity: decode_identity(&mut dec)?,
            generation: dec.u32()?,
            unit: dec.u32()?,
            now_micros: dec.u64()?,
        },
        7 => LogInput::TakeConfirm {
            now_micros: dec.u64()?,
        },
        8 => LogInput::TakeExpire {
            now_micros: dec.u64()?,
        },
        9 => LogInput::TakeCancel,
        _ => decode_more(&mut dec, kind)?,
    };
    dec.finish()?;
    Ok(input)
}

fn decode_more(dec: &mut Dec<'_>, kind: u8) -> Result<LogInput, CodecError> {
    Ok(match kind {
        10 => LogInput::StepPerformance {
            batch: decode_batch(dec, RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT)?,
            envelopes: decode_envelopes(dec, MAX_PERFORMANCE_ENVELOPES)?,
            stamp: decode_stamp(dec)?,
        },
        11 => LogInput::AlertControl(decode_alert_command(dec)?),
        12 => LogInput::CtlApply(decode_ctl(dec)?),
        13 => decode_set_audit(dec)?,
        14 => LogInput::RefuseRow {
            line: dec.u64()?,
            kind: decode_input_error(dec)?,
        },
        15 => LogInput::RefuseUnlisted { rows: dec.u64()? },
        16 => LogInput::EnableSyntheticMsaw,
        17 => LogInput::EnableMsaw {
            cutoff_ms: dec.i64()?,
        },
        18 => LogInput::RecordEntry(decode_entry(dec)?),
        19 => LogInput::NamPeer(decode_nam_config(dec)?),
        20 => {
            let (event, now_ms) = decode_nam_local(dec)?;
            LogInput::NamLocal { event, now_ms }
        }
        21 => LogInput::NamReceive(Box::new(decode_nam_receive(dec)?)),
        22 => LogInput::QuarantineAck(Box::new(decode_ack(dec)?)),
        39 => LogInput::NamHandoff(Box::new(decode_nam_handoff(dec)?)),
        25 => {
            let (pitch_um, distance_mm) = (dec.u16()?, dec.u16()?);
            let has_brightness = dec.bool()?;
            let percent = dec.u8()?;
            if !has_brightness && percent != 0 {
                return Err(CodecError::BadValue("brightness"));
            }
            LogInput::SetPosition {
                pitch_um,
                distance_mm,
                brightness_pct: has_brightness.then_some(percent),
            }
        }
        23 => LogInput::Hold(decode_hold_command(dec)?),
        54 => decode_separation(dec)?,
        crate::session_rules::KIND => crate::session_rules::decode(dec)?,
        26 => LogInput::Sector(decode_sector_command(dec)?),
        27 => LogInput::CrdaConfig { sha256: dec.arr()? },
        28 => LogInput::CodeBank { sha256: dec.arr()? },
        36 => LogInput::WakeConfig {
            sha256: dec.arr()?,
            table_sha256: dec.arr()?,
        },
        30 => LogInput::SignIn(decode_signin_command(dec)?),
        31 => LogInput::View(decode_view_command(dec)?),
        32 => LogInput::SuaFile { sha256: dec.arr()? },
        33 => LogInput::Sua(decode_sua_command(dec)?),
        42 => LogInput::Track(decode_track_command(dec)?),
        43 => LogInput::AcquisitionFile { sha256: dec.arr()? },
        34 => LogInput::RadarSetup {
            sha256: dec.arr()?,
            registration: match dec.u8()? {
                0 => false,
                1 => true,
                _ => return Err(CodecError::BadValue("radar registration")),
            },
        },
        35 => {
            let count = usize::try_from(dec.u32()?).map_err(|_| CodecError::BadValue("count"))?;
            if count > crate::input_log::MAX_RADAR_ROWS_PER_RECORD {
                return Err(CodecError::BadValue("radar rows"));
            }
            let mut rows = Vec::with_capacity(count.min(1024));
            for _ in 0..count {
                let receipt_ns = dec.i64()?;
                let sac = dec.u8()?;
                let sic = dec.u8()?;
                let len = usize::from(dec.u16()?);
                if len > crate::radar_input::MAX_RADAR_BLOCK_BYTES {
                    return Err(CodecError::BadValue("radar block"));
                }
                rows.push(crate::radar_input::RadarRow {
                    receipt_ns,
                    sac,
                    sic,
                    block: dec.rest(len)?.to_vec(),
                });
            }
            LogInput::Radar(rows)
        }
        24 => LogInput::EnableRouteConform(crate::route_conform::RouteConformSetup {
            limit_mm: dec.u32()?,
            raise_after: dec.u8()?,
            clear_after: dec.u8()?,
            gap_s: dec.u32()?,
            work_cap: dec.u16()?,
        }),
        37 => LogInput::LogBehind { lag: dec.u32()? },
        38 => LogInput::TerrainVolumes { sha256: dec.arr()? },
        44 => LogInput::HostNotice {
            class: dec.u8()?,
            value: dec.i64()?,
        },
        40 => {
            let len = dec.remaining();
            if len > oa_display_interface::REQUEST_MAX_LEN {
                return Err(CodecError::BadValue("entry request length"));
            }
            LogInput::EntryRequest(dec.rest(len)?.to_vec())
        }
        41 => {
            let answers = dec.u64()?;
            let len = dec.remaining();
            if len > oa_display_interface::REPORT_MAX_LEN {
                return Err(CodecError::BadValue("display report length"));
            }
            LogInput::DisplayReport {
                answers,
                bytes: dec.rest(len)?.to_vec(),
            }
        }
        49 => LogInput::Power {
            on_mains: match dec.u8()? {
                0 => false,
                1 => true,
                _ => return Err(CodecError::BadValue("power state")),
            },
            runtime_left_s: dec.u32()?,
        },
        51..=53 => decode_weather(dec, kind)?,
        45 => LogInput::DeferEntries,
        crate::training::TRAINING_RECORD_KIND => LogInput::Training,
        46 => LogInput::ChainFlush {
            records: dec.u32()?,
            lost: dec.u64()?,
        },
        48 => LogInput::EntryApply { ticket: dec.u64()? },
        47 => {
            let ticket = dec.u64()?;
            let len = dec.remaining();
            if len > MAX_ENTRY_REASON_BYTES {
                return Err(CodecError::BadValue("entry refusal reason length"));
            }
            let reason = String::from_utf8(dec.rest(len)?.to_vec())
                .map_err(|_| CodecError::BadValue("entry refusal reason"))?;
            LogInput::EntryRefuse { ticket, reason }
        }
        _ => match crate::input_log_audit::decode(dec, kind)? {
            Some(input) => LogInput::Audit(input),
            None => return Err(CodecError::UnknownTag("input", kind)),
        },
    })
}

/// The weather records (OA-WX-021): kind 51 the settings, kind 52 one file, kind 53 a trouble.
fn decode_weather(dec: &mut Dec<'_>, kind: u8) -> Result<LogInput, CodecError> {
    if kind == 51 {
        return Ok(LogInput::WeatherSetup(crate::weather::WeatherSetup {
            mode: match dec.u8()? {
                1 => oa_wx::Mode::EnRoute,
                2 => oa_wx::Mode::Terminal,
                _ => return Err(CodecError::BadValue("weather mode")),
            },
            stale_s: dec.u32()?,
            max_cells: dec.u32()?,
        }));
    }
    if kind == 53 {
        let trouble = dec.u8()?;
        let trouble = oa_wx::Trouble::ALL
            .into_iter()
            .find(|t| *t as u8 == trouble)
            .ok_or(CodecError::BadValue("weather trouble"))?;
        let on = flag(dec)?;
        return Ok(LogInput::WeatherTrouble { trouble, on });
    }
    let size = dec.u64()?;
    let sha256 = dec
        .rest(32)?
        .try_into()
        .map_err(|_| CodecError::BadValue("weather digest"))?;
    let stored = flag(dec)?;
    Ok(LogInput::WeatherFile(crate::weather::WeatherFile {
        size,
        sha256,
        stored,
    }))
}

/// A byte that is 0 or 1.
fn flag(dec: &mut Dec<'_>) -> Result<bool, CodecError> {
    match dec.u8()? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(CodecError::BadValue("weather flag")),
    }
}

fn decode_set_audit(dec: &mut Dec<'_>) -> Result<LogInput, CodecError> {
    let len = usize::try_from(dec.u32()?).map_err(|_| CodecError::BadValue("count"))?;
    if len > oa_audit_core::MAX_PRINCIPAL_REGISTRY_BYTES {
        return Err(CodecError::BadValue("registry length"));
    }
    Ok(LogInput::SetAudit {
        registry: dec.rest(len)?.to_vec(),
    })
}

/// Why the log refused an append.
// A7.2: cold enum, size guard waived; one per refusal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LogWriteError {
    /// The record or byte bound is reached; nothing was written.
    Full,
    /// The sink failed. The tail may be torn; the log is closed.
    Sink(String),
    /// The input has no log form (over a bound).
    Encode(CodecError),
    /// An earlier append failed; the log is closed, so it ends where that failure left it.
    Closed,
}

impl LogWriteError {
    pub fn text(&self) -> String {
        match self {
            Self::Full => "input log full".into(),
            Self::Sink(why) => format!("input log write failed: {why}"),
            Self::Encode(error) => format!("input not loggable: {}", error.text()),
            Self::Closed => "input log closed after an earlier failure".into(),
        }
    }
}

fn header(adaptation: &[u8; 32]) -> [u8; HEADER_BYTES] {
    let mut out = [0u8; HEADER_BYTES];
    out.iter_mut()
        .zip(MAGIC.iter().chain(adaptation.iter()))
        .for_each(|(slot, byte)| *slot = *byte);
    out
}

/// Bounded appender. Every failure is counted; after one (a full log, a failing sink, an input with
/// no log form) the log is closed and every append is refused, so what it holds stays a valid
/// prefix with nothing after a gap. What a session does then is the session's: the live one goes
/// on without the log ([`SessionLog::apply_live`]).
// A7.2: cold struct, size guard waived; one per session.
pub struct InputLogWriter<W: Write> {
    sink: W,
    next_sequence: u64,
    tail: [u8; 32],
    bytes: u64,
    max_records: u64,
    max_bytes: u64,
    failures: u64,
    syncs: u64,
    sync_fallbacks: u64,
    closed: bool,
}

impl<W: Write> InputLogWriter<W> {
    /// The sink the records are written to.
    pub fn sink(&self) -> &W {
        &self.sink
    }

    /// Writes the header for `adaptation` and starts the chain.
    pub fn new(
        mut sink: W,
        adaptation: [u8; 32],
        max_records: u64,
        max_bytes: u64,
    ) -> Result<Self, LogWriteError> {
        let head = header(&adaptation);
        sink.write_all(&head)
            .map_err(|error| LogWriteError::Sink(error.to_string()))?;
        Ok(Self {
            sink,
            next_sequence: 0,
            tail: oa_sha256::sha256(&head),
            bytes: HEADER_BYTES as u64,
            max_records,
            max_bytes,
            failures: 0,
            syncs: 0,
            sync_fallbacks: 0,
            closed: false,
        })
    }

    /// Appends one record and returns its sequence number.
    pub fn append(&mut self, input: &LogInput) -> Result<u64, LogWriteError> {
        let result = self.try_append(input);
        if result.is_err() {
            self.failures = self.failures.saturating_add(1);
        }
        result
    }

    fn try_append(&mut self, input: &LogInput) -> Result<u64, LogWriteError> {
        if self.closed {
            return Err(LogWriteError::Closed);
        }
        // An input with no log form closes the log like any other failure: a record appended
        // after it would leave a gap the chain cannot show.
        let (kind, body) = match encode_input(input) {
            Ok((_, body)) if body.len() > MAX_RECORD_BODY_BYTES => {
                self.closed = true;
                return Err(LogWriteError::Encode(CodecError::BadValue("record body")));
            }
            Ok(encoded) => encoded,
            Err(error) => {
                self.closed = true;
                return Err(LogWriteError::Encode(error));
            }
        };
        let size = (RECORD_FRAME_BYTES + body.len()) as u64;
        if self.next_sequence >= self.max_records
            || self.bytes.saturating_add(size) > self.max_bytes
        {
            self.closed = true;
            return Err(LogWriteError::Full);
        }
        let mut record = Vec::with_capacity(RECORD_FRAME_BYTES + body.len());
        record.extend_from_slice(&self.next_sequence.to_le_bytes());
        record.push(kind);
        record.extend_from_slice(&(body.len() as u32).to_le_bytes());
        record.extend_from_slice(&body);
        record.extend_from_slice(&self.tail);
        let digest = oa_sha256::sha256(&record);
        record.extend_from_slice(&digest);
        if let Err(error) = self
            .sink
            .write_all(&record)
            .and_then(|()| self.sink.flush())
        {
            self.closed = true;
            return Err(LogWriteError::Sink(error.to_string()));
        }
        let sequence = self.next_sequence;
        self.next_sequence += 1;
        self.bytes = self.bytes.saturating_add(size);
        self.tail = digest;
        Ok(sequence)
    }

    /// Flushes the sink; a failure is counted and closes the log.
    pub fn flush(&mut self) -> Result<(), LogWriteError> {
        self.sink.flush().map_err(|error| {
            self.closed = true;
            self.failures = self.failures.saturating_add(1);
            LogWriteError::Sink(error.to_string())
        })
    }

    /// The sink, for the part of a sync that touches its buffers.
    pub(crate) fn sink_mut(&mut self) -> &mut W {
        &mut self.sink
    }

    /// Counts a sync handed to the writer thread: it was made, and will be on disk when the
    /// watermark reaches it.
    pub(crate) fn note_sync(&mut self) {
        self.syncs = self.syncs.saturating_add(1);
    }

    /// Counts a sync that failed outside the sink (its worker panicked) and closes the log, as a
    /// failed sync does.
    pub(crate) fn fail_sync(&mut self, reason: String) -> LogWriteError {
        self.closed = true;
        self.failures = self.failures.saturating_add(1);
        LogWriteError::Sink(reason)
    }

    /// Closes the log where it stands; every later append is refused.
    pub fn close(&mut self) {
        self.closed = true;
    }

    /// The log holds only its first `records` records, the last with digest `tail`: those after
    /// were given to a writer that could not write them.
    pub(crate) fn rewind(&mut self, records: u64, tail: [u8; 32]) {
        self.next_sequence = records;
        self.tail = tail;
    }

    /// Makes the log durable with `make_durable` (counted); a failure is counted and closes it.
    pub fn sync_with(
        &mut self,
        make_durable: fn(&mut W) -> std::io::Result<()>,
    ) -> Result<(), LogWriteError> {
        make_durable(&mut self.sink).map_err(|error| {
            self.closed = true;
            self.failures = self.failures.saturating_add(1);
            LogWriteError::Sink(error.to_string())
        })?;
        self.syncs = self.syncs.saturating_add(1);
        Ok(())
    }

    /// How many times the log was made durable.
    pub fn syncs(&self) -> u64 {
        self.syncs
    }

    /// How many cutoffs synced on the caller's thread because no worker thread could be made. Not
    /// part of the evidence line (its format is fixed); read it from the log.
    pub fn sync_fallbacks(&self) -> u64 {
        self.sync_fallbacks
    }

    pub fn records(&self) -> u64 {
        self.next_sequence
    }

    /// `(records, record limit, bytes, byte limit)`, for the fill monitor.
    pub fn fill(&self) -> (u64, u64, u64, u64) {
        (
            self.next_sequence,
            self.max_records,
            self.bytes,
            self.max_bytes,
        )
    }

    pub fn failures(&self) -> u64 {
        self.failures
    }

    /// Digest of the last record (the chain tail), for a checkpoint or a second node to compare.
    pub fn tail(&self) -> [u8; 32] {
        self.tail
    }

    pub fn into_inner(self) -> W {
        self.sink
    }
}

/// The exact record at which a log was refused, and why.
// A7.2: cold struct, size guard waived; one per refused log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogFault {
    /// Sequence number the reader expected at the faulty record (its position in the log).
    pub record: u64,
    pub reason: String,
}

fn fault(record: u64, reason: impl Into<String>) -> LogFault {
    LogFault {
        record,
        reason: reason.into(),
    }
}

/// Verifies and yields records one at a time from any byte source. The buffer is allocated once,
/// for the largest record the format holds, and a record that claims more is refused before a
/// byte of its body is read, so a log of any size replays in bounded memory.
// A7.2: cold struct, size guard waived; one per replay.
pub struct StreamReader<R: std::io::Read> {
    source: R,
    buffer: Vec<u8>,
    next_sequence: u64,
    tail: [u8; 32],
    /// Bytes of the header and the whole records read so far.
    consumed: u64,
}

/// Why a log with a training record anywhere but first is refused.
pub const TRAINING_NOT_FIRST: &str =
    "a training record is not the first record of the log; the log is refused";

/// How the reason of a record starts that is whole, with its hash right and its place in the chain,
/// and that this program cannot read: a later program wrote it. It is never a torn end.
pub const RECORD_NOT_KNOWN: &str =
    "a whole record this program does not know; use the program that wrote the log, or a later one";

/// A reader over bytes already in memory.
pub type LogReader<'a> = StreamReader<&'a [u8]>;

/// Fills `buf` from `source`; the count is below `buf.len()` only at the end of the source.
fn fill<R: std::io::Read>(source: &mut R, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut have = 0usize;
    while let Some(rest) = buf.get_mut(have..).filter(|rest| !rest.is_empty()) {
        match source.read(rest) {
            Ok(0) => break,
            Ok(n) => have += n,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(have)
}

impl<R: std::io::Read> StreamReader<R> {
    /// Checks the header against `adaptation`: a log written for another adaptation is refused.
    pub fn new(mut source: R, adaptation: &[u8; 32]) -> Result<Self, LogFault> {
        let head = header(adaptation);
        let mut found = [0u8; HEADER_BYTES];
        let have = fill(&mut source, &mut found)
            .map_err(|error| fault(0, format!("log read failed: {error}")))?;
        let found = found.get(..have).unwrap_or(&[]);
        if found.len() == HEADER_BYTES && found.starts_with(MAGIC) {
            if found != head.as_slice() {
                return Err(fault(0, "log was written for a different adaptation"));
            }
        } else if found.starts_with(MAGIC_V1) {
            return Err(fault(
                0,
                "log format OAINLOG1 is refused: it holds no clock stamp for entry audit records",
            ));
        } else {
            return Err(fault(0, "missing or wrong log header"));
        }
        Ok(Self {
            source,
            buffer: vec![0u8; RECORD_FRAME_BYTES + MAX_RECORD_BODY_BYTES],
            next_sequence: 0,
            tail: oa_sha256::sha256(&head),
            consumed: HEADER_BYTES as u64,
        })
    }

    /// Bytes of the header and the whole, verified records read so far.
    pub fn consumed_bytes(&self) -> u64 {
        self.consumed
    }

    /// The most bytes the reader holds for a record, however large the log.
    pub fn buffer_bytes(&self) -> usize {
        self.buffer.len()
    }

    /// The next verified record, or `None` at a clean end (a record boundary).
    pub fn next_record(&mut self) -> Result<Option<(u64, LogInput)>, LogFault> {
        let at = self.next_sequence;
        let read_fault = |error: std::io::Error| fault(at, format!("log read failed: {error}"));
        let Some(head) = self.buffer.get_mut(..RECORD_HEAD_BYTES) else {
            return Err(fault(at, "record buffer"));
        };
        match fill(&mut self.source, head).map_err(read_fault)? {
            0 => return Ok(None),
            RECORD_HEAD_BYTES => {}
            _ => return Err(fault(at, "truncated record header")),
        }
        let mut dec = Dec::new(&self.buffer);
        let sequence = dec
            .u64()
            .map_err(|_| fault(at, "truncated record header"))?;
        let kind = dec.u8().map_err(|_| fault(at, "truncated record header"))?;
        let len = dec
            .u32()
            .map_err(|_| fault(at, "truncated record header"))? as usize;
        if len > MAX_RECORD_BODY_BYTES {
            return Err(fault(at, "record length over bound"));
        }
        let body_end = RECORD_HEAD_BYTES + len;
        let used = RECORD_FRAME_BYTES + len;
        let body = self
            .buffer
            .get_mut(RECORD_HEAD_BYTES..body_end)
            .ok_or_else(|| fault(at, "record buffer"))?;
        if fill(&mut self.source, body).map_err(read_fault)? != len {
            return Err(fault(at, "truncated record body"));
        }
        let digests = self
            .buffer
            .get_mut(body_end..used)
            .ok_or_else(|| fault(at, "record buffer"))?;
        if fill(&mut self.source, digests).map_err(read_fault)? != 64 {
            return Err(fault(at, "truncated record"));
        }
        let record = self.buffer.get(..used).unwrap_or(&[]);
        let signed = record.get(..used - 32).unwrap_or(&[]);
        let previous: [u8; 32] = record
            .get(body_end..body_end + 32)
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or_else(|| fault(at, "truncated record"))?;
        let digest: [u8; 32] = record
            .get(body_end + 32..used)
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or_else(|| fault(at, "truncated record"))?;
        if oa_sha256::sha256(signed) != digest {
            return Err(fault(at, "record digest mismatch (record altered)"));
        }
        if sequence != at {
            return Err(fault(
                at,
                format!("sequence {sequence} where {at} was expected (record dropped, duplicated or reordered)"),
            ));
        }
        if previous != self.tail {
            return Err(fault(at, "previous-record digest does not match the chain"));
        }
        let body = record.get(RECORD_HEAD_BYTES..body_end).unwrap_or(&[]);
        let input = decode_input(kind, body).map_err(|error| {
            let why = error.text();
            fault(at, format!("{RECORD_NOT_KNOWN} (kind {kind}: {why})"))
        })?;
        // The mode of a training session is the first record of its log or it is nowhere
        // (OA-TRN-001): every reader of a log comes through here, so none takes one later.
        if at != 0 && matches!(input, LogInput::Training) {
            return Err(fault(at, TRAINING_NOT_FIRST));
        }
        self.next_sequence += 1;
        self.tail = digest;
        self.consumed = self.consumed.saturating_add(used as u64);
        Ok(Some((at, input)))
    }

    pub fn tail(&self) -> [u8; 32] {
        self.tail
    }
}

/// What one input produced, reduced to digests so two sessions compare without holding frames.
// A7.2: cold enum, size guard waived; one per input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Evidence {
    Frame {
        sequence: u64,
        frame: [u8; 32],
        pixels: [u8; 32],
        state: [u8; 32],
        alerts: [u8; 32],
        /// Tail digest of the controller-entry audit chain (zero when the session keeps none).
        entry: [u8; 32],
    },
    /// The cutoff published no frame (source-only phase candidates).
    NoFrame,
    /// Digest of the redrawn control layer.
    Control([u8; 32]),
    /// The input was refused; the text is the refusal reason.
    Refused(String),
    /// Result of a take-state command, as text.
    Take(String),
    /// Result of a setup, set-aside or audited input, as text; audited ones carry the chain tail.
    Done(String),
}

impl Evidence {
    /// One line of text, the same for a live run and its replay, for the evidence files.
    pub fn line(&self) -> String {
        use oa_sha256::to_hex;
        match self {
            Self::Frame {
                sequence,
                frame,
                pixels,
                state,
                alerts,
                entry,
            } => format!(
                "frame\t{sequence}\t{}\t{}\t{}\t{}\t{}",
                to_hex(frame),
                to_hex(pixels),
                to_hex(state),
                to_hex(alerts),
                to_hex(entry)
            ),
            Self::NoFrame => "no-frame".into(),
            Self::Control(digest) => format!("control\t{}", to_hex(digest)),
            Self::Refused(why) => format!("refused\t{}", one_line(why)),
            Self::Take(text) => format!("take\t{}", one_line(text)),
            Self::Done(text) => format!("done\t{}", one_line(text)),
        }
    }
}

fn one_line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// One applied input: its evidence, and the frame when it published one.
// A7.2: cold struct, size guard waived; one per input.
pub struct Applied {
    pub evidence: Evidence,
    pub frame: Option<Box<RegionalFrame>>,
    /// The typed result a caller needs beyond the evidence digest.
    pub outcome: Outcome,
}

/// What an input returned that its evidence line does not carry.
// A7.2: cold enum, size guard waived; one per input.
#[derive(Clone, Debug)]
pub enum Outcome {
    None,
    /// The pending take that waited out its window, when one did.
    Expired(Option<PendingTake>),
    Confirm(TakeConfirm),
    /// Whether a pending take was cancelled.
    Cancel(bool),
    /// What the NAM peer session and the flight runtime made of one message.
    Nam(Box<(NamIngressResult, Option<NamFlightResult>)>),
    /// A NAM handoff message this centre sent, which the runtime applied.
    NamHandoffSent(Box<crate::nam_flight::NamHandoffResult>),
    /// A NAM handoff message the runtime applied.
    NamHandoff(
        Box<(
            NamIngressResult,
            Option<crate::nam_flight::NamHandoffResult>,
        )>,
    ),
    /// The audited quarantine handoff.
    Ack(QuarantineMaintenanceReceipt),
    /// The receipt or the refusal of a console alert control.
    AlertControl(Box<Result<AlertControlReceipt, AlertControlRefusal>>),
    /// A console command that waits for its record, under this ticket (OA-REG-116).
    EntryWaiting(u64),
    /// The receipt or the refusal of a hold entry.
    Hold(Box<Result<HoldReceipt, HoldRefusal>>),
    /// The receipt or the refusal of a sector entry.
    Sector(Box<Result<SectorReceipt, SectorRefusal>>),
    /// The receipt or the refusal of a sign-in, sign-out or relief.
    SignIn(Box<Result<SignInReceipt, SignInRefusal>>),
    /// The receipt or the refusal of a view change.
    View(Box<Result<ViewReceipt, ViewRefusal>>),
    /// The receipt or the refusal of a special use area command.
    Sua(Box<Result<SuaReceipt, SuaRefusal>>),
    /// The receipt or the refusal of a track entry.
    Track(Box<Result<TrackReceipt, TrackRefusal>>),
}

/// State an input needs beside the runtime: where the audit chains live, the alert chain (the
/// runtime holds the entry chain) and where the MSAW manifest is. A live session and its replay
/// each give their own paths: the chains are rebuilt from genesis and compared by digest, not
/// reused, so a replay never writes into the live audit files.
// A7.2: cold struct, size guard waived; one per session.
pub struct InputSide {
    pub entry_audit_path: Option<PathBuf>,
    pub msaw_manifest: Option<PathBuf>,
    /// MSAW data and manifest digest the caller already loaded; used once instead of reading the
    /// manifest again, so a live session loads it a single time.
    pub msaw_loaded: Option<(RegionalData, [u8; 32])>,
    /// Where the quarantine-handoff chain lives, and its position (genesis when `None`).
    pub quarantine_audit_path: Option<PathBuf>,
    pub quarantine_chain: Option<oa_audit_core::Checkpoint>,
    /// The NAM peer session, once a `NamPeer` record configured it.
    pub nam_ingress: Option<crate::nam_handoff::NamSessionIngress>,
}

impl InputSide {
    /// No audit paths and no MSAW manifest: audit and manifest inputs are refused.
    pub fn none() -> Self {
        Self {
            entry_audit_path: None,
            msaw_manifest: None,
            msaw_loaded: None,
            quarantine_audit_path: None,
            quarantine_chain: None,
            nam_ingress: None,
        }
    }

    /// Audit chains as files `entry.audit` and `quarantine.audit` in `dir`.
    pub fn in_dir(dir: &Path) -> Self {
        Self {
            entry_audit_path: Some(dir.join("entry.audit")),
            quarantine_audit_path: Some(dir.join("quarantine.audit")),
            ..Self::none()
        }
    }
}

/// True when the rows of a buffer of `pixel_bytes` bytes carry no padding: the stride is the row's
/// own width and the buffer is exactly the rows.
pub(crate) fn rows_are_packed(spec: &oa_display::raster::FrameSpec, pixel_bytes: usize) -> bool {
    let row = u64::from(spec.width).saturating_mul(4);
    u64::from(spec.stride) == row
        && (pixel_bytes as u64) == row.saturating_mul(u64::from(spec.height))
}

/// The SHA-256 of the scope's pixels, or zeros when there are none to publish. The scope already
/// hashed them when it drew the frame (`frame_sha256`, over each row's visible bytes); when the
/// rows are packed that is the hash of the whole buffer, so it is reused instead of hashing the
/// raster again. Any other geometry is hashed here.
pub(crate) fn pixel_digest(runtime: &RegionalRuntime, frame: &RegionalFrame) -> [u8; 32] {
    let Ok(pixels) = regional_pixels(runtime) else {
        return [0; 32];
    };
    let packed =
        regional_frame_spec(runtime).is_ok_and(|spec| rows_are_packed(&spec, pixels.len()));
    if packed && frame.surveillance.raster_rendered {
        frame.surveillance.frame_sha256
    } else {
        oa_sha256::sha256(pixels)
    }
}

/// The fields of a frame that say what its picture is or what drawing it found.
// A7.2: cold struct, size guard waived; transient.
struct Picture {
    frame_sha256: [u8; 32],
    ca_overlay: Option<crate::surveillance::CaOverlayStats>,
    msaw_markers: Option<oa_display::core::alert_markers::MarkerStats>,
    traffic_stats: Option<oa_display::core::traffic::TrafficStats>,
    safety_stats: Option<oa_display::core::safety::SafetyStats>,
    warnings: Vec<String>,
}

impl Picture {
    fn take(frame: &mut crate::surveillance::SurveillanceFrame) -> Self {
        Self {
            frame_sha256: std::mem::take(&mut frame.frame_sha256),
            ca_overlay: frame.ca_overlay.take(),
            msaw_markers: frame.msaw_markers.take(),
            traffic_stats: frame.traffic_stats.take(),
            safety_stats: frame.safety_stats.take(),
            warnings: std::mem::take(&mut frame.warnings),
        }
    }

    fn restore(self, frame: &mut crate::surveillance::SurveillanceFrame) {
        frame.frame_sha256 = self.frame_sha256;
        frame.ca_overlay = self.ca_overlay;
        frame.msaw_markers = self.msaw_markers;
        frame.traffic_stats = self.traffic_stats;
        frame.safety_stats = self.safety_stats;
        frame.warnings = self.warnings;
    }
}

pub(crate) fn frame_evidence(runtime: &RegionalRuntime, frame: &mut RegionalFrame) -> Evidence {
    let pixels = pixel_digest(runtime, frame);
    // With weather on, what the draw measured of the picture is left out of the state digest, as
    // the picture has its own two: a replay that cannot have a file then still matches it.
    let mut state = if crate::runtime::regional_weather_on(runtime) {
        let picture = Picture::take(&mut frame.surveillance);
        let state = state_digest(frame);
        picture.restore(&mut frame.surveillance);
        state
    } else {
        state_digest(frame)
    };
    // The entries that wait for their record and the outbox behind them are state (OA-REG-116), in
    // a session that defers its entries and in no other.
    if let Some(pending) = crate::runtime::regional_pending_entries(runtime) {
        let mut both = Vec::with_capacity(64);
        both.extend_from_slice(&state);
        both.extend_from_slice(&pending_state_digest(pending));
        state = oa_sha256::sha256(&both);
    }
    // The key changes of the frame (OA-REG-100) are part of what a replay must reproduce.
    if let Some(renames) = regional_key_rename_evidence(runtime) {
        let mut both = Vec::with_capacity(64);
        both.extend_from_slice(&state);
        both.extend_from_slice(&renames);
        state = oa_sha256::sha256(&both);
    }
    Evidence::Frame {
        sequence: frame.sequence,
        frame: frame.surveillance.frame_sha256,
        pixels,
        state,
        alerts: debug_sha256(&frame.surveillance.ca_open),
        entry: regional_entry_checkpoint(runtime).map_or([0; 32], |checkpoint| checkpoint.tail),
    }
}

/// True for the inputs whose evidence is the digest of a control redraw: the ones a log may take
/// that digest of after the frame is shown (see `FileLog::defer_digests`).
pub(crate) fn defers_digest(input: &LogInput) -> bool {
    matches!(
        input,
        LogInput::CtlApply(_)
            | LogInput::Select { .. }
            | LogInput::Deselect
            | LogInput::ClearSelection
            | LogInput::Console(_)
    )
}

fn control_evidence(result: Result<[u8; 32], String>) -> Applied {
    let evidence = match result {
        Ok(digest) => Evidence::Control(digest),
        Err(reason) => Evidence::Refused(reason),
    };
    Applied {
        evidence,
        frame: None,
        outcome: Outcome::None,
    }
}

/// The inputs that take an entry's record through the outbox and give it its end (OA-REG-116).
fn apply_entry_flow(runtime: &mut RegionalRuntime, input: &LogInput) -> Applied {
    match input {
        LogInput::DeferEntries => done_evidence(
            crate::runtime::regional_defer_entries(runtime).map(|()| "entries deferred".into()),
        ),
        LogInput::ChainFlush { records, lost } => {
            let records = usize::try_from(*records).unwrap_or(usize::MAX);
            match crate::runtime::regional_flush_chain(runtime, records, *lost) {
                Ok(refused) => {
                    let at = regional_entry_checkpoint(runtime);
                    done_evidence(Ok(format!(
                        "chain flushed {records}, refused {}, at {}",
                        refused.len(),
                        at.map_or_else(
                            || "-".into(),
                            |at| format!("{} {}", at.count, oa_sha256::to_hex(&at.tail))
                        )
                    )))
                }
                Err(reason) => done_evidence(Err(reason)),
            }
        }
        LogInput::EntryRefuse { ticket, reason } => {
            match crate::runtime::regional_refuse_entry_result(runtime, *ticket, reason) {
                Ok(result) => done_evidence(Ok(format!("entry {ticket} {result}"))),
                Err(reason) => done_evidence(Err(reason)),
            }
        }
        LogInput::EntryApply { ticket } => {
            match crate::runtime::regional_apply_entry_result(runtime, *ticket) {
                Ok(result) => done_evidence(Ok(format!("entry {ticket} {result}"))),
                Err(reason) => done_evidence(Err(reason)),
            }
        }
        _ => done_evidence(Err("not an entry input".into())),
    }
}

/// The first record of a training session's log: the session is a training session (OA-TRN-001).
fn apply_training(runtime: &mut RegionalRuntime) -> Applied {
    done_evidence(
        crate::runtime::regional_set_session_mode(runtime, crate::training::SessionMode::Training)
            .map(|()| "session training".into()),
    )
}

fn done_evidence(result: Result<String, String>) -> Applied {
    let evidence = match result {
        Ok(text) => Evidence::Done(text),
        Err(reason) => Evidence::Refused(reason),
    };
    Applied {
        evidence,
        frame: None,
        outcome: Outcome::None,
    }
}

fn step_evidence(
    runtime: &RegionalRuntime,
    result: Result<Option<RegionalFrame>, String>,
) -> Applied {
    match result {
        Ok(Some(mut frame)) => Applied {
            evidence: frame_evidence(runtime, &mut frame),
            frame: Some(Box::new(frame)),
            outcome: Outcome::None,
        },
        Ok(None) => Applied {
            evidence: Evidence::NoFrame,
            frame: None,
            outcome: Outcome::None,
        },
        Err(reason) => Applied {
            evidence: Evidence::Refused(reason),
            frame: None,
            outcome: Outcome::None,
        },
    }
}

/// Takes the host's power state (OA-REG-121).
fn apply_power(runtime: &mut RegionalRuntime, on_mains: bool, runtime_left_s: u32) -> Applied {
    crate::runtime::regional_set_power(
        runtime,
        crate::frame_work::Power {
            on_mains,
            runtime_left_s,
        },
    );
    done_evidence(Ok(if on_mains {
        "power mains".to_owned()
    } else {
        format!("power battery {runtime_left_s} s")
    }))
}

/// Applies one input that needs nothing beside the runtime (audit and manifest inputs are
/// refused). Kept for sessions and tests that use none.
pub fn apply_input(runtime: &mut RegionalRuntime, input: &LogInput) -> Applied {
    apply_with(runtime, &mut InputSide::none(), input)
}

fn apply_separation(runtime: &mut RegionalRuntime, settings: SeparationSettings) -> Applied {
    crate::runtime::regional_set_separation(runtime, settings);
    let line = crate::separation_mode::settings_text(settings);
    let mut said = format!(
        "separation settings {}",
        oa_display::core::text::text_str(&line)
    );
    // The live run and the replay both write it, so a replay's evidence names what it cannot do.
    if crate::runtime::regional_reduced_minimum(runtime) {
        said.push_str("; ");
        said.push_str(crate::separation_mode::RADAR_NOT_IN_LOG);
    }
    done_evidence(Ok(said))
}

/// Applies one input. The live session and the replay both call this, so they cannot differ in
/// how an input is applied.
pub fn apply_with(
    runtime: &mut RegionalRuntime,
    side: &mut InputSide,
    input: &LogInput,
) -> Applied {
    match input {
        LogInput::Step { batch, stamp } => {
            regional_set_entry_stamp(runtime, *stamp);
            let result = regional_step_optional(runtime, batch);
            step_evidence(runtime, result)
        }
        LogInput::StepPerformance {
            batch,
            envelopes,
            stamp,
        } => {
            regional_set_entry_stamp(runtime, *stamp);
            let result = regional_step_with_performance_optional(runtime, batch, envelopes);
            step_evidence(runtime, result)
        }
        LogInput::AlertControl(command) => apply_alert_control(runtime, command),
        LogInput::CtlApply(command) => control_evidence(regional_ctl_apply(runtime, *command)),
        LogInput::SetAudit { registry } => set_audit(runtime, side, registry),
        LogInput::DeferEntries
        | LogInput::ChainFlush { .. }
        | LogInput::EntryRefuse { .. }
        | LogInput::EntryApply { .. } => apply_entry_flow(runtime, input),
        LogInput::RefuseRow { line, kind } => done_evidence(
            regional_refuse_row(runtime, *line, *kind).map(|()| "row set aside".into()),
        ),
        LogInput::RefuseUnlisted { rows } => done_evidence(
            regional_refuse_unlisted_rows(runtime, *rows).map(|()| "rows counted".into()),
        ),
        LogInput::EnableSyntheticMsaw => {
            done_evidence(regional_enable_synthetic_msaw(runtime).map(|()| "msaw synthetic".into()))
        }
        LogInput::LogBehind { lag } => {
            regional_set_log_behind(runtime, (*lag > 0).then_some(*lag));
            done_evidence(Ok(if *lag > 0 {
                format!("log behind {lag} s")
            } else {
                "log caught up".into()
            }))
        }
        LogInput::HostNotice { class, value } => done_evidence(
            crate::runtime::regional_set_host_notice(
                runtime,
                crate::host_faults::HostNotice {
                    class: *class,
                    value: *value,
                },
            )
            .map(|()| format!("host notice {class} {value}")),
        ),
        LogInput::Power {
            on_mains,
            runtime_left_s,
        } => apply_power(runtime, *on_mains, *runtime_left_s),
        LogInput::Training => apply_training(runtime),
        LogInput::EnableMsaw { cutoff_ms } => enable_msaw(runtime, side, *cutoff_ms),
        LogInput::RecordEntry(entry) => apply_entry(runtime, entry),
        LogInput::NamPeer(config) => apply_nam_peer(side, config),
        LogInput::NamLocal { event, now_ms } => apply_nam_local(side, event, *now_ms),
        LogInput::NamReceive(message) => apply_nam_receive(runtime, side, message),
        LogInput::NamHandoff(message) => apply_nam_handoff(runtime, side, message),
        LogInput::QuarantineAck(ack) => apply_ack(runtime, side, ack),
        LogInput::SetPosition {
            pitch_um,
            distance_mm,
            brightness_pct,
        } => done_evidence(
            crate::runtime::regional_set_position(
                runtime,
                &oa_scope_replay::position::PositionSettings {
                    pitch_um: *pitch_um,
                    distance_mm: *distance_mm,
                    brightness_pct: *brightness_pct,
                },
            )
            .map(|()| format!("position profile {pitch_um} um {distance_mm} mm")),
        ),
        LogInput::SeparationSettings(settings) => apply_separation(runtime, *settings),
        LogInput::Hold(command) => apply_hold(runtime, command),
        LogInput::Sector(command) => apply_sector(runtime, command),
        LogInput::SignIn(command) => apply_signin(runtime, command),
        LogInput::View(command) => apply_view(runtime, command),
        LogInput::SuaFile { sha256 } => done_evidence(
            crate::runtime::regional_check_sua_file(runtime, sha256)
                .map(|()| format!("sua file {}", oa_sha256::to_hex(sha256))),
        ),
        LogInput::Sua(command) => apply_sua(runtime, command),
        LogInput::WeatherSetup(_) | LogInput::WeatherFile(_) | LogInput::WeatherTrouble { .. } => {
            apply_weather(runtime, input)
        }
        LogInput::Track(command) => apply_track(runtime, command),
        LogInput::AcquisitionFile { sha256 } => done_evidence(
            crate::runtime::regional_check_acquisition_file(runtime, sha256)
                .map(|()| format!("acquisition file {}", oa_sha256::to_hex(sha256))),
        ),
        LogInput::EntryRequest(bytes) => done_evidence(
            oa_display_interface::decode_request(bytes)
                .map(|r| format!("entry request {} kind {}", r.display_seq, r.kind))
                .map_err(|e| format!("entry request refused: {}", e.reason())),
        ),
        LogInput::DisplayReport { answers, bytes } => done_evidence(Ok(
            match crate::runtime::regional_accept_report_answering(runtime, *answers, bytes) {
                Ok(taken) => format!(
                    "display report {} not presented {:?}",
                    if taken.on_time { "on time" } else { "late" },
                    taken.not_presented
                ),
                Err(refused) => format!("display report refused: {}", refused.reason()),
            },
        )),
        LogInput::TerrainVolumes { sha256 } => done_evidence(
            crate::runtime::regional_check_terrain_volumes(runtime, sha256)
                .map(|()| format!("terrain volumes {}", oa_sha256::to_hex(sha256))),
        ),
        LogInput::RadarSetup {
            sha256,
            registration,
        } => done_evidence(
            crate::runtime::regional_check_radar(runtime, sha256, *registration).map(|()| {
                format!(
                    "radar site table {} registration {}",
                    oa_sha256::to_hex(sha256),
                    if *registration { "on" } else { "off" }
                )
            }),
        ),
        LogInput::Radar(rows) => done_evidence(
            crate::runtime::regional_offer_radar(runtime, rows)
                .map(|()| format!("radar rows {}", rows.len())),
        ),
        LogInput::CrdaConfig { sha256 } => done_evidence(
            crate::runtime::regional_check_crda_config(runtime, sha256)
                .map(|()| format!("crda config {}", oa_sha256::to_hex(sha256))),
        ),
        LogInput::WakeConfig {
            sha256,
            table_sha256,
        } => done_evidence(
            crate::runtime::regional_check_wake_config(runtime, sha256, table_sha256)
                .map(|()| format!("wake config {}", oa_sha256::to_hex(sha256))),
        ),
        LogInput::CodeBank { sha256 } => done_evidence(
            crate::runtime::regional_check_code_bank(runtime, sha256)
                .map(|()| format!("code bank {}", oa_sha256::to_hex(sha256))),
        ),
        LogInput::EnableRouteConform(setup) => done_evidence(
            crate::runtime::regional_enable_route_conform(runtime, *setup)
                .map(|()| "route conformance on".into()),
        ),
        other => apply_controller(runtime, other),
    }
}

/// A weather record applied by a session that keeps no log.
pub(crate) fn apply_weather_unlogged(
    runtime: &mut RegionalRuntime,
    input: &LogInput,
) -> Result<(), String> {
    match apply_weather(runtime, input).evidence {
        Evidence::Refused(why) => Err(why),
        _ => Ok(()),
    }
}

/// The weather records applied. What is said of a file is its record's alone, so that a replay
/// that cannot have the file says the same.
fn apply_weather(runtime: &mut RegionalRuntime, input: &LogInput) -> Applied {
    done_evidence(match input {
        LogInput::WeatherSetup(setup) => crate::runtime::regional_enable_weather(runtime, *setup)
            .map(|()| "weather layer on".to_owned()),
        LogInput::WeatherFile(file) => crate::runtime::regional_offer_weather(runtime, file)
            .map(|()| format!("weather file {}", oa_sha256::to_hex(&file.sha256))),
        LogInput::WeatherTrouble { trouble, on } => {
            crate::runtime::regional_weather_trouble(runtime, *trouble, *on)
                .map(|()| format!("weather trouble {} {}", *trouble as u8, u8::from(*on)))
        }
        _ => Err("not a weather record".into()),
    })
}

fn apply_controller(runtime: &mut RegionalRuntime, input: &LogInput) -> Applied {
    match input {
        LogInput::Audit(input) => crate::input_log_audit::apply(runtime, input),
        LogInput::SessionRules { number } => crate::session_rules::apply(runtime, *number),
        LogInput::Select {
            address,
            generation,
            identity,
        } => control_evidence(regional_select(runtime, *address, *generation, *identity)),
        LogInput::Deselect => control_evidence(regional_deselect(runtime)),
        LogInput::ClearSelection => control_evidence(regional_clear_selection(runtime)),
        LogInput::Console(text) => control_evidence(regional_console_overlay(runtime, text)),
        LogInput::TakeArm {
            identity,
            generation,
            unit,
            now_micros,
        } => {
            regional_take_arm(runtime, *identity, *generation, *unit, *now_micros);
            take_evidence("armed".into(), Outcome::None)
        }
        LogInput::TakeConfirm { now_micros } => {
            let result = regional_take_confirm(runtime, *now_micros);
            take_evidence(format!("{result:?}"), Outcome::Confirm(result))
        }
        LogInput::TakeExpire { now_micros } => {
            let result = regional_take_expire(runtime, *now_micros);
            take_evidence(format!("{result:?}"), Outcome::Expired(result))
        }
        _ => {
            let cancelled = regional_take_cancel(runtime);
            take_evidence(format!("{cancelled}"), Outcome::Cancel(cancelled))
        }
    }
}

fn take_evidence(text: String, outcome: Outcome) -> Applied {
    Applied {
        evidence: Evidence::Take(text),
        frame: None,
        outcome,
    }
}

fn chain_text(checkpoint: &oa_audit_core::Checkpoint) -> String {
    format!(
        "chain={}:{}",
        checkpoint.count,
        oa_sha256::to_hex(&checkpoint.tail)
    )
}

/// What a command came to, with the audit chain's position after it.
fn alert_control_evidence(
    result: &Result<AlertControlReceipt, AlertControlRefusal>,
    chain: &str,
) -> Result<String, String> {
    match result {
        Ok(receipt) => Ok(format!("accepted {receipt:?} {chain}")),
        Err(refusal) => Err(format!(
            "{} audited={} {chain}",
            refusal.reason, refusal.audited
        )),
    }
}

/// A conflict-alert control command: the runtime's own entry chain audits it, so nothing beside
/// the runtime is needed to apply it again, and every record's evidence carries the chain
/// position, so a replay that audits differently from the live session differs at that record.
fn apply_alert_control(runtime: &mut RegionalRuntime, command: &AlertControlCommand) -> Applied {
    // A session that defers its entry records admits the command and its record; the command
    // takes effect at the input after the record is on the chain (OA-REG-116).
    let result = if crate::runtime::regional_defers_entries(runtime) {
        match crate::runtime::regional_ca_control_deferred(runtime, command) {
            crate::runtime::CaTaken::Done(result) => result,
            crate::runtime::CaTaken::Waiting(ticket) => {
                return waiting_applied(runtime, "alert control", ticket);
            }
        }
    } else {
        regional_ca_control(runtime, command)
    };
    let chain =
        regional_entry_checkpoint(runtime).map_or_else(|| "chain=none".into(), |c| chain_text(&c));
    let mut applied = done_evidence(alert_control_evidence(&result, &chain));
    applied.outcome = Outcome::AlertControl(Box::new(result));
    applied
}

/// The evidence of a command that waits for its record, under `ticket` (OA-REG-116).
fn waiting_applied(runtime: &RegionalRuntime, what: &str, ticket: u64) -> Applied {
    let chain =
        regional_entry_checkpoint(runtime).map_or_else(|| "chain=none".into(), |c| chain_text(&c));
    let mut applied = done_evidence(Ok(format!(
        "{what} waiting for its record, ticket {ticket} {chain}"
    )));
    applied.outcome = Outcome::EntryWaiting(ticket);
    applied
}

/// A hold entry: the runtime's own entry chain audits it, and the evidence carries the chain
/// position, as for an alert control, so a replay that audits differently differs at that record.
fn apply_hold(runtime: &mut RegionalRuntime, command: &HoldCommand) -> Applied {
    let result = if crate::runtime::regional_defers_entries(runtime) {
        match crate::runtime::regional_hold_deferred(runtime, command) {
            crate::runtime::Admitted::Done(result) => result,
            crate::runtime::Admitted::Waiting(ticket) => {
                return waiting_applied(runtime, "hold", ticket);
            }
        }
    } else {
        crate::runtime::regional_hold(runtime, command)
    };
    let chain =
        regional_entry_checkpoint(runtime).map_or_else(|| "chain=none".into(), |c| chain_text(&c));
    let evidence = match &result {
        Ok(receipt) => Ok(format!("accepted {receipt:?} {chain}")),
        Err(refusal) => Err(format!(
            "{} audited={} {chain}",
            refusal.reason, refusal.audited
        )),
    };
    let mut applied = done_evidence(evidence);
    applied.outcome = Outcome::Hold(Box::new(result));
    applied
}

/// A sector entry: the runtime's own entry chain audits it, and the evidence carries the chain
/// position, as for a hold.
fn apply_sector(runtime: &mut RegionalRuntime, command: &SectorCommand) -> Applied {
    let result = if crate::runtime::regional_defers_entries(runtime) {
        match crate::runtime::regional_sector_deferred(runtime, command) {
            crate::runtime::Admitted::Done(result) => result,
            crate::runtime::Admitted::Waiting(ticket) => {
                return waiting_applied(runtime, "sector entry", ticket);
            }
        }
    } else {
        crate::runtime::regional_sector(runtime, command)
    };
    let chain =
        regional_entry_checkpoint(runtime).map_or_else(|| "chain=none".into(), |c| chain_text(&c));
    let evidence = match &result {
        Ok(receipt) => Ok(format!(
            "accepted version={} audit={} {chain}",
            receipt.version, receipt.audit_sequence
        )),
        Err(refusal) => Err(format!(
            "{} audited={} {chain}",
            refusal.reason, refusal.audited
        )),
    };
    let mut applied = done_evidence(evidence);
    applied.outcome = Outcome::Sector(Box::new(result));
    applied
}

/// A sign-in entry: the runtime's own entry chain audits it, and the evidence carries the chain
/// position, as for a sector entry.
fn apply_signin(runtime: &mut RegionalRuntime, command: &SignInCommand) -> Applied {
    let result = if crate::runtime::regional_defers_entries(runtime) {
        match crate::runtime::regional_signin_deferred(runtime, command) {
            crate::runtime::Admitted::Done(result) => result,
            crate::runtime::Admitted::Waiting(ticket) => {
                return waiting_applied(runtime, "sign-in", ticket);
            }
        }
    } else {
        crate::runtime::regional_signin(runtime, command)
    };
    let chain =
        regional_entry_checkpoint(runtime).map_or_else(|| "chain=none".into(), |c| chain_text(&c));
    let evidence = match &result {
        Ok(receipt) => Ok(format!(
            "accepted audit={} brightness={} not_applied={} {chain}",
            receipt.audit_sequence,
            receipt
                .brightness_pct
                .map_or_else(|| "none".to_owned(), |pct| pct.to_string()),
            receipt.not_applied.len()
        )),
        Err(refusal) => Err(format!(
            "{} audited={} {chain}",
            refusal.reason, refusal.audited
        )),
    };
    let mut applied = done_evidence(evidence);
    applied.outcome = Outcome::SignIn(Box::new(result));
    applied
}

/// A view change: the runtime's own entry chain audits it, and the evidence carries the chain
/// position and the view the scope was given.
fn apply_view(runtime: &mut RegionalRuntime, command: &ViewCommand) -> Applied {
    let result = if crate::runtime::regional_defers_entries(runtime) {
        match crate::runtime::regional_view_deferred(runtime, command) {
            crate::runtime::Admitted::Done(result) => result,
            crate::runtime::Admitted::Waiting(ticket) => {
                return waiting_applied(runtime, "view change", ticket);
            }
        }
    } else {
        crate::runtime::regional_view(runtime, command)
    };
    let chain =
        regional_entry_checkpoint(runtime).map_or_else(|| "chain=none".into(), |c| chain_text(&c));
    let evidence = match &result {
        Ok(receipt) => Ok(format!(
            "accepted audit={} range={} centre={} profile={} {chain}",
            receipt.audit_sequence,
            receipt
                .resolved
                .range_nm
                .map_or_else(|| "none".to_owned(), |nm| nm.to_string()),
            receipt
                .resolved
                .centre
                .map_or_else(|| "none".to_owned(), |(lat, lon)| format!("{lat}/{lon}")),
            receipt.resolved.profile.map_or_else(
                || "none".to_owned(),
                |(pitch, distance)| format!("{pitch}/{distance}")
            ),
        )),
        Err(refusal) => Err(format!(
            "{} audited={} {chain}",
            refusal.reason, refusal.audited
        )),
    };
    let mut applied = done_evidence(evidence);
    applied.outcome = Outcome::View(Box::new(result));
    applied
}

/// A special use area command: the runtime's own entry chain audits it, and the evidence carries
/// the chain position and the status the area was given.
fn apply_sua(runtime: &mut RegionalRuntime, command: &SuaCommand) -> Applied {
    let result = if crate::runtime::regional_defers_entries(runtime) {
        match crate::runtime::regional_sua_deferred(runtime, command) {
            crate::runtime::Admitted::Done(result) => result,
            crate::runtime::Admitted::Waiting(ticket) => {
                return waiting_applied(runtime, "special use area command", ticket);
            }
        }
    } else {
        crate::runtime::regional_sua(runtime, command)
    };
    let chain =
        regional_entry_checkpoint(runtime).map_or_else(|| "chain=none".into(), |c| chain_text(&c));
    let evidence = match &result {
        Ok(receipt) => Ok(format!(
            "accepted audit={} area={} before={} after={} {chain}",
            receipt.audit_sequence,
            crate::sua::id_text(&receipt.id),
            receipt.before.word(),
            receipt.after.word(),
        )),
        Err(refusal) => Err(format!(
            "{} audited={} {chain}",
            refusal.reason, refusal.audited
        )),
    };
    let mut applied = done_evidence(evidence);
    applied.outcome = Outcome::Sua(Box::new(result));
    applied
}

/// A track entry: the runtime's own entry chain audits it, and the evidence carries the chain
/// position and what the entry did.
fn apply_track(runtime: &mut RegionalRuntime, command: &TrackCommand) -> Applied {
    let result = if crate::runtime::regional_defers_entries(runtime) {
        match crate::runtime::regional_track_deferred(runtime, command) {
            crate::runtime::Admitted::Done(result) => result,
            crate::runtime::Admitted::Waiting(ticket) => {
                return waiting_applied(runtime, "track entry", ticket);
            }
        }
    } else {
        crate::runtime::regional_track_entry(runtime, command)
    };
    let chain =
        regional_entry_checkpoint(runtime).map_or_else(|| "chain=none".into(), |c| chain_text(&c));
    let evidence = match &result {
        Ok(receipt) => Ok(format!(
            "accepted audit={} op={} address={:06x} {chain}",
            receipt.audit_sequence,
            receipt.op.word(),
            receipt.address,
        )),
        Err(refusal) => Err(format!(
            "{} audited={} {chain}",
            refusal.reason, refusal.audited
        )),
    };
    let mut applied = done_evidence(evidence);
    applied.outcome = Outcome::Track(Box::new(result));
    applied
}

#[cfg(test)]
pub(crate) fn apply_for_test_set_audit(
    runtime: &mut RegionalRuntime,
    side: &mut InputSide,
    registry: &[u8],
) -> Applied {
    set_audit(runtime, side, registry)
}

fn set_audit(runtime: &mut RegionalRuntime, side: &mut InputSide, registry: &[u8]) -> Applied {
    let Some(audit_log) = side.entry_audit_path.clone() else {
        return done_evidence(Err("no audit file path for the entry chain".into()));
    };
    // Made absolute here, against the working directory the session is in when the input arrives,
    // so every caller is covered and the bookkeeping by path never sees a relative one.
    let Ok(audit_log) = std::path::absolute(&audit_log) else {
        return done_evidence(Err(crate::entry_audit::AUDIT_PATH_RELATIVE.into()));
    };
    // Refused when the session starts, never in the middle of it: a V1 chain is not continued.
    match oa_audit_log::shell::is_legacy_chain(&audit_log) {
        Ok(true) => return done_evidence(Err(crate::entry_audit::AUDIT_CHAIN_LEGACY.into())),
        Ok(false) => {
            // The console starts a chain at genesis, so the file must hold no records: one left by
            // a run that crashed at this path is refused here, not at the first entry.
            match oa_audit_log::shell::is_empty_chain(&audit_log) {
                Ok(true) => {}
                _ => return done_evidence(Err(crate::entry_audit::AUDIT_CHAIN_UNREADABLE.into())),
            }
        }
        // No file yet is the usual start; a file that cannot be read is not.
        Err(oa_audit_log::shell::LogError::Io(error))
            if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return done_evidence(Err(crate::entry_audit::AUDIT_CHAIN_UNREADABLE.into())),
    }
    let registry = match oa_audit_core::parse_principal_registry(registry) {
        Ok(registry) => registry,
        Err(error) => return done_evidence(Err(format!("principal registry: {error:?}"))),
    };
    regional_set_entry_audit(
        runtime,
        AlertControlAudit {
            audit_log,
            checkpoint: oa_audit_core::genesis(),
            registry,
        },
    );
    done_evidence(Ok("audit chain Entry started".into()))
}

fn enable_msaw(runtime: &mut RegionalRuntime, side: &mut InputSide, cutoff_ms: i64) -> Applied {
    let loaded = match (side.msaw_loaded.take(), side.msaw_manifest.as_deref()) {
        (Some(loaded), _) => Ok(loaded),
        (None, Some(path)) => load_msaw_manifest(path, cutoff_ms),
        (None, None) => Err("no MSAW manifest path for this session".to_owned()),
    };
    done_evidence(loaded.and_then(|(data, manifest_sha)| {
        regional_enable_msaw(runtime, data)
            .map(|()| format!("msaw manifest {}", oa_sha256::to_hex(&manifest_sha)))
    }))
}

/// True when `input` is a step whose work touches nothing outside the session before it returns.
/// The one thing a step writes to disk is the entry audit file, and only for an operator entry in
/// its batch; such a step is not overlapped with the sync.
pub(crate) fn overlap_is_safe(runtime: &RegionalRuntime, input: &LogInput) -> bool {
    let batch = match input {
        LogInput::Step { batch, .. } | LogInput::StepPerformance { batch, .. } => batch,
        // The flush that takes the writer's receipts touches no file.
        LogInput::ChainFlush { .. } => return true,
        _ => return false,
    };
    // With the chain deferred the step makes no call on its file.
    crate::runtime::regional_pending_entries(runtime).is_some()
        || regional_entry_checkpoint(runtime).is_none()
        || !batch
            .events
            .iter()
            .any(|event| matches!(event.kind, crate::input::EventKind::Operator(_)))
}

/// A sink that can make what it holds durable (an fsync for a file).
pub trait Durable: Write {
    fn make_durable(&mut self) -> std::io::Result<()>;

    /// The sync in two parts: what touches the sink's own buffers is done now, on the caller's
    /// thread, and the returned job is the wait for the disk, which the group commit runs on its
    /// writer thread. A sink that cannot split makes itself durable now and returns a job with
    /// nothing left to do.
    fn prepare_sync(&mut self) -> std::io::Result<SyncJob> {
        self.make_durable()?;
        Ok(Box::new(|| Ok(())))
    }

    /// With `queued` set, a write keeps its bytes for [`Durable::take_write`] instead of making
    /// the call on its file; unset, writes are made on the caller's thread again. A sink that
    /// cannot hand its writes over ignores this and goes on writing at once.
    fn set_queued(&mut self, _queued: bool) {}

    /// The writes kept since the last call, as one job for the writer thread, and the bytes it
    /// holds.
    fn take_write(&mut self) -> Option<(SyncJob, u64)> {
        None
    }
}

/// Refuses a file whose last name has been removed: a log whose directory was deleted under the
/// run still takes every write, to a file no one can open again, so nothing would ever say the
/// evidence was lost. Called at each sync, which is where a write is declared durable.
pub(crate) fn require_linked(file: &std::fs::File) -> std::io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    if file.metadata()?.nlink() == 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "the file was removed while it was being written",
        ));
    }
    Ok(())
}

impl Durable for std::fs::File {
    fn make_durable(&mut self) -> std::io::Result<()> {
        require_linked(self)?;
        self.sync_data()
    }

    fn prepare_sync(&mut self) -> std::io::Result<SyncJob> {
        let file = self.try_clone()?;
        Ok(Box::new(move || {
            require_linked(&file)?;
            file.sync_data()
        }))
    }
}

impl Durable for Vec<u8> {
    fn make_durable(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// True for the inputs that close a cutoff and publish a frame: the log is made durable at these.
fn closes_cutoff(input: &LogInput) -> bool {
    matches!(
        input,
        LogInput::Step { .. } | LogInput::StepPerformance { .. } | LogInput::ChainFlush { .. }
    )
}

/// True for the cutoffs that close a second of the session. A flush of the entry audit chain's rows
/// closes a cutoff and no second: as many come as rows are written, so they say nothing of how many
/// seconds the disk is behind.
fn closes_second(input: &LogInput) -> bool {
    matches!(
        input,
        LogInput::Step { .. } | LogInput::StepPerformance { .. }
    )
}

/// The session's time of the second `input` closes.
pub(crate) fn second_of(input: &LogInput) -> Option<i64> {
    match input {
        LogInput::Step { batch, .. } | LogInput::StepPerformance { batch, .. } => {
            Some(batch.receipt_ns)
        }
        _ => None,
    }
}

/// [`Durable::take_write`] of the sink `W`: the writes it kept, and the bytes they hold.
type TakeWrite<W> = fn(&mut W) -> Option<(SyncJob, u64)>;

/// The log and the state beside the runtime: every input goes to the log, then is applied.
// A7.2: cold struct, size guard waived; one per session.
pub struct SessionLog<W: Write> {
    log: InputLogWriter<W>,
    pub side: InputSide,
    durable: Option<fn(&mut W) -> std::io::Result<()>>,
    /// With a group commit (see [`SessionLog::group_commit`]): the first part of a sync, and the
    /// writer thread that runs the second.
    prepare: Option<fn(&mut W) -> std::io::Result<SyncJob>>,
    /// With a group commit: the writes the sink kept for the writer, and the switch that has it
    /// keep them (row w2-67).
    take_write: Option<TakeWrite<W>>,
    set_queued: Option<fn(&mut W, bool)>,
    writer: Option<SyncWriter>,
    /// What the writer left on disk, once it has been drained.
    drained: Option<Drained>,
    /// The audit sync an input left to the writer without waiting for it (see
    /// [`SessionLog::take_audit_ticket`]).
    audit_ticket: Option<u64>,
    /// The lag the "log behind" line shows now, as the log last recorded it.
    behind_shown: Option<u32>,
    /// The evidence of the "log behind" record the last input was preceded by, for the caller that
    /// writes the evidence lines to take.
    notice_applied: Vec<Evidence>,
    /// The entries that wait for their records and the writer's progress on them
    /// (OA-REG-116); none until the runtime defers entries.
    pump: Option<entry_pump::EntryPump>,
    /// Rung by the writers when a row result is published or a cutoff has become durable or
    /// failed; the loop that serves the session waits on it (see [`SessionLog::wake`]).
    wake: Arc<crate::loop_wake::LoopWake>,
    /// The cutoff number the last record's sync was handed over as, when it was.
    last_cutoff: Option<u64>,
    /// While the session is being rebuilt from an old log, how the run is driven after it (see
    /// [`SessionLog::begin_rebuild`]).
    rebuilding: Option<crate::durable_sync::Pacing>,
    stop: Option<LogStop>,
    unlogged: u64,
}

/// Where a live log stopped and why: the records it holds, and the first failure.
// A7.2: cold struct, size guard waived; one per stopped log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogStop {
    pub records: u64,
    pub reason: String,
}

impl<W: Write> SessionLog<W> {
    /// The sink of the log, for what it holds in memory.
    pub fn sink(&self) -> &W {
        self.log.sink()
    }

    /// A log with no durability step (a memory or test sink).
    pub fn new(
        adaptation: [u8; 32],
        sink: W,
        max_records: u64,
        max_bytes: u64,
    ) -> Result<Self, LogWriteError> {
        Ok(Self {
            log: InputLogWriter::new(sink, adaptation, max_records, max_bytes)?,
            side: InputSide::none(),
            durable: None,
            prepare: None,
            take_write: None,
            set_queued: None,
            writer: None,
            drained: None,
            behind_shown: None,
            audit_ticket: None,
            notice_applied: Vec::new(),
            pump: None,
            wake: Arc::new(crate::loop_wake::LoopWake::new()),
            last_cutoff: None,
            rebuilding: None,
            stop: None,
            unlogged: 0,
        })
    }

    /// The live session's form: logs `input` while the log works, then applies it, whatever the
    /// log did. From the first failure the log is closed and never written again, so it stays a
    /// valid prefix; every later input is applied and counted as not logged, and the controller's
    /// strip says so from the next frame. Frames, pixels, alerts and state are those of a run
    /// with no log.
    ///
    /// At a frame cutoff the record is encoded, hashed and written first, as in
    /// [`SessionLog::apply_live_sequential`]; the fsync then runs on a worker thread while the
    /// step runs on this one, and nothing is returned until both have finished. A step that can
    /// write the entry audit file (an operator entry in the batch, with the audit configured) is
    /// not overlapped: its audit record must not reach the disk before the input record is
    /// durable, so it syncs first as before.
    pub fn apply_live(&mut self, runtime: &mut RegionalRuntime, input: &LogInput) -> Applied
    where
        W: Send,
    {
        self.apply_live_with(runtime, input, false)
    }

    /// [`SessionLog::apply_live`] with the refusal of the worker thread made on request.
    pub(crate) fn apply_live_with(
        &mut self,
        runtime: &mut RegionalRuntime,
        input: &LogInput,
        refuse_worker: bool,
    ) -> Applied
    where
        W: Send,
    {
        if self.writer.is_some() {
            return self.apply_live_grouped(runtime, input);
        }
        let overlapped = match self.durable {
            Some(make_durable)
                if self.stop.is_none()
                    && closes_cutoff(input)
                    && overlap_is_safe(runtime, input) =>
            {
                Some(make_durable)
            }
            _ => None,
        };
        let Some(make_durable) = overlapped else {
            return self.apply_live_sequential(runtime, input);
        };
        if let Err(error) = self.log.append(input) {
            // The record did not reach the log: nothing to sync, and the input is not logged.
            self.unlogged = self.unlogged.saturating_add(1);
            self.stop = Some(LogStop {
                records: self.log.records(),
                reason: error.text(),
            });
            return apply_with(runtime, &mut self.side, input);
        }
        self.overlapped(make_durable, refuse_worker, |side| {
            apply_with(runtime, side, input)
        })
    }

    /// Runs `step` on this thread while `make_durable` runs on a scoped worker, and joins the
    /// worker before anything is returned. A failed sync is recorded exactly as the sequential
    /// form records it (the log closed, logging stopped at the records held); a panic in the step
    /// still joins the worker and records its outcome, then continues unwinding. If the system
    /// refuses a worker thread the sync runs here, before the step, as the sequential form does,
    /// and the fallback is counted on the log. `refuse_worker` makes that refusal on request, so a
    /// test reaches the fallback without exhausting the system; the live session passes false.
    pub(crate) fn overlapped<T>(
        &mut self,
        make_durable: fn(&mut W) -> std::io::Result<()>,
        refuse_worker: bool,
        step: impl FnOnce(&mut InputSide) -> T,
    ) -> T
    where
        W: Send,
    {
        let Self { log, side, .. } = self;
        // The writer is shared by reference so the caller's thread can still use it when the
        // worker could not be made; only one side ever holds the lock.
        let writer = std::sync::Mutex::new(log);
        let sync = || {
            let mut guard = writer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.sync_with(make_durable)
        };
        let (outcome, synced) = std::thread::scope(|scope| {
            let spawned = if refuse_worker {
                Err(std::io::Error::other("worker thread refused"))
            } else {
                std::thread::Builder::new().spawn_scoped(scope, sync)
            };
            match spawned {
                Ok(worker) => {
                    let outcome =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| step(side)));
                    (outcome, worker.join())
                }
                Err(_) => {
                    let synced = sync();
                    let mut guard = writer
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    guard.sync_fallbacks = guard.sync_fallbacks.saturating_add(1);
                    drop(guard);
                    let outcome =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| step(side)));
                    (outcome, Ok(synced))
                }
            }
        });
        let failure = match synced {
            Ok(Ok(())) => None,
            Ok(Err(error)) => Some(error),
            Err(_) => Some(self.log.fail_sync("the sync worker panicked".into())),
        };
        if let Some(error) = failure {
            self.stop = Some(LogStop {
                records: self.log.records(),
                reason: error.text(),
            });
        }
        match outcome {
            Ok(value) => value,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    /// The group commit's form (OA-REG-078). At a frame cutoff the record is written and the
    /// sync of it handed to the writer thread; the step does not wait for the disk, so a frame
    /// can be shown before its record is durable, by up to the lag the strip shows. A step that
    /// can write the entry audit file waits for its own record first, so no audit record is on
    /// disk before the input it follows; a paced run waits no longer than its picture may be held
    /// ([`crate::durable_sync::STEP_WAIT`]) and goes on. A failed sync is read at the next input and
    /// closes the log where it stands; every input goes on being applied.
    fn apply_live_grouped(&mut self, runtime: &mut RegionalRuntime, input: &LogInput) -> Applied {
        // Every wait this input makes on the writer ends by one deadline (see durable_sync).
        let began = self.begin_input();
        // Entry audit records written by the input are not synced here: their sync goes to the
        // writer, behind the input's own record, and the input is acknowledged once it has run.
        oa_audit_log::shell::defer_syncs(true);
        // The entries whose records are on the chain are settled before this input, and what it
        // queues goes to the writer after it; neither waits.
        self.settle_entries(runtime);
        let applied = self.apply_live_grouped_inner(runtime, input);
        self.pump_entries(runtime);
        oa_audit_log::shell::defer_syncs(false);
        self.hand_over_audit_sync(closes_cutoff(input));
        self.end_input(began);
        applied
    }

    /// Starts the deadline of the input now being applied, unless an outer caller started it.
    pub(crate) fn begin_input(&self) -> bool {
        self.writer.as_ref().is_some_and(SyncWriter::begin_input)
    }

    /// Ends the deadline [`SessionLog::begin_input`] started, if it was this caller's.
    pub(crate) fn end_input(&self, began: bool) {
        if let (true, Some(writer)) = (began, self.writer.as_ref()) {
            writer.end_input();
        }
    }

    /// Whether the writer is still held and was given up: it takes no more work.
    pub(crate) fn writer_given_up(&self) -> bool {
        self.writer.as_ref().is_some_and(SyncWriter::abandoned)
    }

    /// Whether the writer was given up (see `durable_sync`), whether it is still held or was
    /// drained after: a call on its thread may not have returned.
    pub(crate) fn writer_abandoned(&self) -> bool {
        self.writer.as_ref().is_some_and(SyncWriter::abandoned)
            || self
                .drained
                .as_ref()
                .is_some_and(|drained| drained.abandoned)
    }

    /// Tests: the lag past which "log behind" is raised.
    #[cfg(test)]
    pub(crate) fn set_behind_after(&mut self, lag: u64) {
        if let Some(writer) = self.writer.as_mut() {
            writer.set_behind_after(lag);
        }
    }

    /// Tests: a shorter limit on the writer than [`crate::durable_sync::WRITER_WAIT`].
    #[cfg(test)]
    pub(crate) fn set_writer_limit(&mut self, limit: std::time::Duration) {
        if let Some(writer) = self.writer.as_mut() {
            writer.set_limit(limit);
        }
    }

    /// Tests: what the step waited for the writer in the last second of the clock it waited in.
    #[cfg(test)]
    pub(crate) fn step_waited(&self) -> std::time::Duration {
        self.writer
            .as_ref()
            .map_or(std::time::Duration::ZERO, SyncWriter::step_waited)
    }

    /// Tests: the seconds the log may be behind, in place of the engine's.
    #[cfg(test)]
    pub(crate) fn set_most_behind(&mut self, seconds: u64) {
        if let Some(writer) = self.writer.as_mut() {
            writer.set_most_behind(seconds);
        }
    }

    /// Hands the writer the sync of the audit chain's records the last input wrote, if it wrote
    /// any. A cutoff waits for it: its result is acknowledged only once its audit record is on
    /// disk, or, in a paced run whose wait has run out, a ticket says that it is not. Any other
    /// input does not wait: the caller takes a ticket for the sync
    /// ([`SessionLog::take_audit_ticket`]) and shows the input as recording until the ticket says
    /// it is durable ([`SessionLog::audit_ticket_state`]). A sync that fails closes the log where
    /// it stands, as any failed sync does.
    fn hand_over_audit_sync(&mut self, wait: bool) {
        self.audit_ticket = None;
        let Some(job) = oa_audit_log::shell::take_deferred_syncs() else {
            return;
        };
        let path = self.side.entry_audit_path.clone();
        let job: SyncJob = Box::new(move || {
            if let Some(path) = path {
                crate::step_io::stall_point(&path, "audit-sync");
            }
            job()
        });
        let Some(writer) = self.writer.as_mut() else {
            let _ = job();
            return;
        };
        if !wait {
            match writer.submit_audit(job) {
                Ok(number) => self.audit_ticket = Some(number),
                Err(reason) => self.fail_writer(reason),
            }
            return;
        }
        let outcome = writer.submit_audit(job).and_then(|number| {
            let waited = std::time::Instant::now();
            let done = writer.step_wait_for_audit(number);
            let (queue_ns, sync_ns) = writer.last_timing();
            crate::wait_split::note_audit_wait(
                crate::wait_split::since_ns(waited),
                queue_ns,
                sync_ns,
            );
            done.map(|on_disk| (!on_disk).then_some(number))
        });
        match outcome {
            // The step has waited for as long as its picture may be held: the sync goes on behind it,
            // and the caller is told by a ticket that the records are not known to be on disk.
            Ok(ticket) => self.audit_ticket = ticket,
            Err(reason) => self.fail_writer(reason),
        }
    }

    /// A sync or a write that failed or could not be handed over closes the log where it stands.
    fn fail_writer(&mut self, reason: String) {
        if self.stop.is_none() {
            let error = self.log.fail_sync(reason);
            self.stop = Some(LogStop {
                records: self.log.records(),
                reason: error.text(),
            });
        }
    }

    /// The ticket of the audit sync the last input left to the writer without waiting, if it did:
    /// the input's audit record is written but not yet known to be on disk.
    pub fn take_audit_ticket(&mut self) -> Option<u64> {
        self.audit_ticket.take()
    }

    /// Where the audit sync of `ticket` stands, without waiting: `None` while it has not run,
    /// `Some(Ok)` when its record is on disk, `Some(Err)` when it failed. A ticket of a session with
    /// no writer is on disk already.
    pub fn audit_ticket_state(&mut self, ticket: u64) -> Option<Result<(), String>> {
        let state = match self.writer.as_ref() {
            Some(writer) => writer.audit_state(ticket),
            None => Some(Ok(())),
        };
        match &state {
            Some(Ok(())) => {
                if let Some(writer) = self.writer.as_ref() {
                    let (queue_ns, sync_ns) = writer.last_timing();
                    crate::wait_split::note_audit_wait(0, queue_ns, sync_ns);
                }
            }
            Some(Err(reason)) => self.fail_writer(reason.clone()),
            None => {}
        }
        state
    }

    fn apply_live_grouped_inner(
        &mut self,
        runtime: &mut RegionalRuntime,
        input: &LogInput,
    ) -> Applied {
        self.take_writer_failure();
        let prepare = match self.prepare {
            Some(prepare) if self.stop.is_none() && closes_cutoff(input) => prepare,
            _ => return self.apply_live_sequential(runtime, input),
        };
        let second = closes_second(input);
        if second {
            self.note_behind(runtime);
        }
        if let Err(error) = self.log.append(input) {
            self.unlogged = self.unlogged.saturating_add(1);
            self.stop = Some(LogStop {
                records: self.log.records(),
                reason: error.text(),
            });
            return apply_with(runtime, &mut self.side, input);
        }
        self.hand_over_record();
        let records = self.log.records();
        let job = match prepare(self.log.sink_mut()) {
            Ok(job) => job,
            Err(error) => {
                let error = self.log.fail_sync(error.to_string());
                self.stop = Some(LogStop {
                    records,
                    reason: error.text(),
                });
                return apply_with(runtime, &mut self.side, input);
            }
        };
        self.log.note_sync();
        let wait_for_it = !overlap_is_safe(runtime, input);
        let Some(writer) = self.writer.as_mut() else {
            return apply_with(runtime, &mut self.side, input);
        };
        let submitted = if second {
            writer.submit_second(job, records, second_of(input))
        } else {
            writer.submit_flush(job, records)
        };
        if let Ok(cutoff) = &submitted {
            self.last_cutoff = Some(*cutoff);
        }
        let Some(writer) = self.writer.as_mut() else {
            return apply_with(runtime, &mut self.side, input);
        };
        let failed = match submitted {
            Ok(cutoff) if wait_for_it => {
                let waited = std::time::Instant::now();
                // A paced run whose wait has run out goes on: the record is behind, as the records of
                // the steps that do not wait are.
                let outcome = writer.step_wait_for(cutoff).err();
                let (queue_ns, sync_ns) = writer.last_timing();
                crate::wait_split::note_log_wait(
                    crate::wait_split::since_ns(waited),
                    queue_ns,
                    sync_ns,
                );
                outcome
            }
            Ok(_) => None,
            Err(reason) => Some(reason),
        };
        if let Some(reason) = failed {
            // A record the writer could not write is read first, so the stop counts what the log
            // holds.
            self.take_writer_failure();
            self.fail_writer(reason);
        }
        apply_with(runtime, &mut self.side, input)
    }

    /// Reads how far behind the step the log is, as the cutoff of a second is about to be written,
    /// and when the "log behind" line changes records the change before the cutoff and applies it:
    /// the cutoff's frame shows the line, and a replay of the log shows it at the same frame. A flush
    /// has no frame and reads nothing.
    fn note_behind(&mut self, runtime: &mut RegionalRuntime) {
        let Some(writer) = self.writer.as_mut() else {
            return;
        };
        let lag = writer.lag();
        let raised = writer.note_lag(lag);
        let shown = raised.then(|| u32::try_from(lag).unwrap_or(u32::MAX));
        if shown == self.behind_shown {
            return;
        }
        let notice = LogInput::LogBehind {
            lag: shown.unwrap_or(0),
        };
        // A log that cannot take the record meets the same failure at the cutoff's own.
        if self.log.append(&notice).is_ok() {
            self.hand_over_record();
            self.behind_shown = shown;
            let evidence = apply_with(runtime, &mut self.side, &notice).evidence;
            self.notice_applied.push(evidence);
        }
    }

    /// Tests: a sync that does not finish until `release` is signalled, handed to the writer like a
    /// slow disk's, so the cutoffs after it queue behind it.
    #[cfg(test)]
    pub(crate) fn hold_writer_for_test(&mut self) -> std::sync::mpsc::Sender<()> {
        let (release, held) = std::sync::mpsc::channel::<()>();
        if let Some(writer) = self.writer.as_mut() {
            let _ = writer.submit(
                Box::new(move || {
                    let _ = held.recv_timeout(std::time::Duration::from_secs(30));
                    Ok(())
                }),
                0,
            );
        }
        release
    }

    /// The evidence of the records written before the last input, in order: the "log behind"
    /// record and the inputs that settled entries.
    pub fn take_notice_evidence(&mut self) -> Vec<Evidence> {
        std::mem::take(&mut self.notice_applied)
    }

    /// Reads a sync or a write that failed on the writer thread.
    pub(crate) fn take_writer_failure(&mut self) {
        if let Some(writer) = self.writer.take() {
            self.read_failures(&writer);
            self.writer = Some(writer);
        }
    }

    /// The log is closed where it stands, as a failed sync or write of the sequential form closes
    /// it. A record that was not written is not held by the log, and the inputs from it on are
    /// counted as not logged.
    fn read_failures(&mut self, writer: &SyncWriter) {
        if self.stop.is_none() {
            let reason = match (writer.failure(), writer.write_failure()) {
                (Some(reason), _) | (None, Some((Lost::Record, reason))) => {
                    Some(self.log.fail_sync(reason).text())
                }
                (None, Some((Lost::Evidence, reason))) => {
                    self.log.close();
                    Some(format!("evidence write failed: {reason}"))
                }
                (None, None) => None,
            };
            if let Some(reason) = reason {
                self.stop = Some(LogStop {
                    records: self.log.records(),
                    reason,
                });
            }
        }
        if let Some((records, tail)) = writer.records_kept() {
            let lost = self.log.records().saturating_sub(records);
            if lost > 0 {
                self.unlogged = self.unlogged.saturating_add(lost);
                self.log.rewind(records, tail);
                if let Some(stop) = self.stop.as_mut() {
                    stop.records = records;
                }
            }
        }
    }

    /// Hands the writer the record just appended, when the sink kept its write for it.
    fn hand_over_record(&mut self) {
        let (Some(take), Some(writer)) = (self.take_write, self.writer.as_mut()) else {
            return;
        };
        let Some((job, bytes)) = take(self.log.sink_mut()) else {
            return;
        };
        if let Err(reason) = writer.submit_record(job, self.log.tail(), bytes) {
            self.fail_writer(reason);
        }
    }

    /// Runs a write of the log's side files on the writer thread, after everything handed over
    /// before it, or at once when there is no writer; `bytes` is what the job holds until it has
    /// run. A write that fails on the writer is read at the next input; one made at once is the
    /// `Err`.
    pub(crate) fn write_behind(&mut self, job: SyncJob, bytes: u64) -> Result<(), String> {
        match self.writer.as_mut() {
            Some(writer) => writer.submit_line(job, bytes),
            None => job().map_err(|error| error.to_string()),
        }
    }

    /// What the writer has written of the log, for a job that follows a record.
    pub(crate) fn written(&self) -> Option<Written> {
        self.writer.as_ref().map(SyncWriter::written)
    }

    /// Back to the sync beside the step: what the writer holds is drained first, and a failure
    /// it met closes the log as it would have at the end.
    pub fn sync_beside_step(&mut self) {
        let _ = self.drain_writer();
        self.drained = None;
        self.prepare = None;
    }

    /// Sets how the run is driven (see [`crate::durable_sync::Pacing`]): a paced run, the default,
    /// puts its picture first and stops its log when the disk is too far behind; an unpaced one waits
    /// for room.
    /// Called before the first input.
    pub fn set_pacing(&mut self, pacing: crate::durable_sync::Pacing) {
        if let Some(writer) = self.writer.as_mut() {
            writer.set_pacing(pacing);
        }
    }

    /// The session is being rebuilt from an old log, record by record, as fast as the machine goes and
    /// with nobody at it: the log waits for the disk, whatever the run after it does, and the entries
    /// come to what the old records say.
    pub(crate) fn begin_rebuild(&mut self) {
        self.rebuilding = Some(self.pacing().unwrap_or(crate::durable_sync::Pacing::Paced));
        self.set_pacing(crate::durable_sync::Pacing::Unpaced);
    }

    /// The session is rebuilt: what was logged of it is on disk before the run goes on, so that the
    /// run does not begin behind, and is driven as it was set to be. A disk that did not answer or
    /// that failed is read here, so a log that stopped in the rebuild is known to have.
    pub(crate) fn end_rebuild(&mut self) {
        if let Some(writer) = self.writer.as_ref() {
            let _ = writer.wait_for_each();
        }
        self.take_writer_failure();
        if let Some(pacing) = self.rebuilding.take() {
            self.set_pacing(pacing);
        }
    }

    /// How the run is driven; a log with no writer has no pacing.
    pub fn pacing(&self) -> Option<crate::durable_sync::Pacing> {
        self.writer.as_ref().map(SyncWriter::pacing)
    }

    /// The session's time of the last second known to be on disk, as the writer knows it or left it
    /// when it was drained.
    pub fn durable_second(&self) -> Option<i64> {
        match self.writer.as_ref() {
            Some(writer) => writer.durable_second(),
            None => self.drained.as_ref().and_then(|left| left.durable_at_ns),
        }
    }

    /// Tests: the bytes the writer's queue holds.
    #[cfg(test)]
    pub(crate) fn set_most_bytes(&mut self, bytes: u64) {
        if let Some(writer) = self.writer.as_mut() {
            writer.set_most_bytes(bytes);
        }
    }

    /// Cutoffs and records on disk as of now, for a log with a group commit that is running.
    pub fn durable_watermark(&self) -> Option<(u64, u64)> {
        self.writer.as_ref().map(SyncWriter::durable)
    }

    /// Lets every handed-over sync finish and stops the writer thread; what is on disk is final
    /// after this. A sync that failed closes the log where it stands. `None` for a log with no
    /// group commit.
    pub fn drain_writer(&mut self) -> Option<Drained> {
        if let Some(mut writer) = self.writer.take() {
            self.drained = Some(writer.finish());
            self.read_failures(&writer);
            // A writer that was given up may still hold the log's file in a call that has not
            // returned: the sink stays queued, so no later write of the step takes that lock.
            if let (Some(set_queued), false) = (self.set_queued, writer.abandoned()) {
                set_queued(self.log.sink_mut(), false);
            }
        }
        self.drained.clone()
    }

    /// The form that logs, syncs and only then applies, in that order, on one thread. A failed
    /// record or sync stops the logging and the input is applied anyway.
    pub(crate) fn apply_live_sequential(
        &mut self,
        runtime: &mut RegionalRuntime,
        input: &LogInput,
    ) -> Applied {
        let stopped_before = self.stop.is_some();
        if stopped_before {
            self.unlogged = self.unlogged.saturating_add(1);
            regional_set_log_stopped(runtime, Some(self.unlogged));
            crate::runtime::regional_set_log_on_disk(runtime, self.durable_second());
        } else if let Err((error, logged)) = self.log_input(input) {
            self.unlogged = self.unlogged.saturating_add(u64::from(!logged));
            self.stop = Some(LogStop {
                records: self.log.records(),
                reason: error.text(),
            });
        }
        apply_with(runtime, &mut self.side, input)
    }

    /// Appends `input` and, at a frame cutoff, makes the log durable. On failure says whether the
    /// record itself reached the log.
    fn log_input(&mut self, input: &LogInput) -> Result<(), (LogWriteError, bool)> {
        self.log.append(input).map_err(|error| (error, false))?;
        self.hand_over_record();
        if let (true, Some(make_durable)) = (closes_cutoff(input), self.durable) {
            self.log
                .sync_with(make_durable)
                .map_err(|error| (error, true))?;
        }
        Ok(())
    }

    /// Stops logging for a reason outside the log itself (its evidence file failed): the log is
    /// closed where it stands and the session goes on.
    pub fn stop_logging(&mut self, reason: String) {
        if self.stop.is_none() {
            self.log.close();
            self.stop = Some(LogStop {
                records: self.log.records(),
                reason,
            });
        }
    }

    /// Adds `text` to the reason the log stopped for, if it did.
    pub(crate) fn add_to_stop(&mut self, text: &str) {
        if let Some(stop) = self.stop.as_mut() {
            stop.reason.push_str(text);
        }
    }

    /// Where logging stopped, if it did.
    pub fn stop(&self) -> Option<&LogStop> {
        self.stop.as_ref()
    }

    /// Where logging stopped, if it did, with what the writer could not write taken off: the
    /// records a stop counts are those the log holds. For the first look at a stop, which may come
    /// in the input that met it.
    pub(crate) fn settled_stop(&mut self) -> Option<&LogStop> {
        if self.stop.is_some() {
            self.take_writer_failure();
        }
        self.stop.as_ref()
    }

    /// Inputs applied without a record in the log.
    pub fn unlogged(&self) -> u64 {
        self.unlogged
    }

    /// `(records, record limit, bytes, byte limit)` of the log, for the fill monitor.
    pub fn fill(&self) -> (u64, u64, u64, u64) {
        self.log.fill()
    }

    /// Logs `input`, then applies it to `runtime`. At a frame cutoff the log is made durable
    /// before the cutoff is applied. A log failure leaves the runtime untouched and is returned;
    /// the log stays closed, so the session takes no further input. For tests of the log's own
    /// refusals only: a live session uses [`SessionLog::apply_live`] (the guard test
    /// `no_product_path_uses_a_form_that_stops_the_session_on_a_log_failure` enforces it).
    pub fn apply_failing_on_log_error(
        &mut self,
        runtime: &mut RegionalRuntime,
        input: &LogInput,
    ) -> Result<Applied, LogWriteError> {
        self.log.append(input)?;
        self.hand_over_record();
        if let (true, Some(make_durable)) = (closes_cutoff(input), self.durable) {
            self.log.sync_with(make_durable)?;
        }
        Ok(apply_with(runtime, &mut self.side, input))
    }

    pub fn log(&self) -> &InputLogWriter<W> {
        &self.log
    }

    pub fn log_mut(&mut self) -> &mut InputLogWriter<W> {
        &mut self.log
    }

    pub fn into_log(self) -> InputLogWriter<W> {
        self.log
    }
}

impl<W: Durable> SessionLog<W> {
    /// From now on the sync at a frame cutoff runs on a writer thread behind the step. A log that
    /// is not durable, or one that has the writer already, is left as it is; if the system gives
    /// no thread the log keeps syncing beside the step, as before.
    pub fn group_commit(&mut self) -> Result<(), String> {
        if self.durable.is_none() || self.writer.is_some() {
            return Ok(());
        }
        let mut writer = SyncWriter::start_with(Arc::clone(&self.wake))
            .map_err(|error| format!("sync writer: {error}"))?;
        writer.start_at(self.log.records(), self.log.tail());
        W::set_queued(self.log.sink_mut(), true);
        self.prepare = Some(W::prepare_sync);
        self.take_write = Some(W::take_write);
        self.set_queued = Some(W::set_queued);
        self.writer = Some(writer);
        Ok(())
    }

    /// As [`SessionLog::new`], and the log is fsynced at every frame cutoff (counted).
    pub fn durable(
        adaptation: [u8; 32],
        sink: W,
        max_records: u64,
        max_bytes: u64,
    ) -> Result<Self, LogWriteError> {
        let mut session = Self::new(adaptation, sink, max_records, max_bytes)?;
        session.durable = Some(W::make_durable);
        Ok(session)
    }
}

/// A runtime whose every input is logged before it is applied.
// A7.2: cold struct, size guard waived; one per session.
pub struct LoggedSession<W: Write> {
    pub runtime: RegionalRuntime,
    session: SessionLog<W>,
}

impl<W: Write> LoggedSession<W> {
    pub fn new(
        runtime: RegionalRuntime,
        sink: W,
        max_records: u64,
        max_bytes: u64,
    ) -> Result<Self, LogWriteError> {
        let session = SessionLog::new(
            regional_adaptation_sha256(&runtime),
            sink,
            max_records,
            max_bytes,
        )?;
        Ok(Self { runtime, session })
    }

    /// Logs `input`, then applies it. A log failure leaves the runtime untouched and is returned;
    /// the log stays closed, so the session takes no further input (rebuild from the log).
    pub fn apply(&mut self, input: &LogInput) -> Result<Applied, LogWriteError> {
        self.session
            .apply_failing_on_log_error(&mut self.runtime, input)
    }

    /// As [`SessionLog::apply_live`]: the log's failures never stop the session.
    pub fn apply_live(&mut self, input: &LogInput) -> Applied
    where
        W: Send,
    {
        self.session.apply_live(&mut self.runtime, input)
    }

    pub fn stop(&self) -> Option<&LogStop> {
        self.session.stop()
    }

    pub fn unlogged(&self) -> u64 {
        self.session.unlogged()
    }

    /// The paths and manifest the audit and MSAW inputs use.
    pub fn side_mut(&mut self) -> &mut InputSide {
        &mut self.session.side
    }

    pub fn log(&self) -> &InputLogWriter<W> {
        self.session.log()
    }

    pub fn log_mut(&mut self) -> &mut InputLogWriter<W> {
        self.session.log_mut()
    }

    pub fn into_log(self) -> InputLogWriter<W> {
        self.session.into_log()
    }
}

/// Builds the evidence of a fresh runtime from the log alone. Stops at the first faulty record
/// with its position and reason; evidence of the records before it is not returned (see
/// [`replay_log_prefix`]).
pub fn replay_log(runtime: &mut RegionalRuntime, bytes: &[u8]) -> Result<Vec<Evidence>, LogFault> {
    replay_log_with(runtime, &mut InputSide::none(), bytes)
}

/// As [`replay_log`], with the audit paths and manifest an audited log needs.
pub fn replay_log_with(
    runtime: &mut RegionalRuntime,
    side: &mut InputSide,
    bytes: &[u8],
) -> Result<Vec<Evidence>, LogFault> {
    match replay_prefix(runtime, side, bytes) {
        (_, Some(fault)) => Err(fault),
        (evidence, None) => Ok(evidence),
    }
}

/// The verified prefix of a log and the fault that ends it: every record before a torn or
/// altered one is applied and its evidence returned, so a log cut off by a failing disk still
/// replays up to the cut. `None` when the whole log verifies.
pub fn replay_log_prefix(
    runtime: &mut RegionalRuntime,
    bytes: &[u8],
) -> (Vec<Evidence>, Option<LogFault>) {
    replay_prefix(runtime, &mut InputSide::none(), bytes)
}

/// As [`replay_log_prefix`], with the audit paths and manifest an audited log needs, over bytes
/// in memory.
pub fn replay_prefix(
    runtime: &mut RegionalRuntime,
    side: &mut InputSide,
    bytes: &[u8],
) -> (Vec<Evidence>, Option<LogFault>) {
    let mut out = Vec::new();
    let fault = replay_stream(runtime, side, bytes, |_, evidence| out.push(evidence));
    (out, fault)
}

/// Applies the records of `source` one at a time, handing each record's evidence to `visit`
/// with its sequence, and returns the fault that ended the log, if any. Memory is bounded by the
/// largest record, whatever the length of the log.
pub fn replay_stream<R: std::io::Read>(
    runtime: &mut RegionalRuntime,
    side: &mut InputSide,
    source: R,
    mut visit: impl FnMut(u64, Evidence),
) -> Option<LogFault> {
    // The log says which rule its entry records follow; one that does not ran under the old one.
    crate::runtime::regional_set_entry_rule(runtime, crate::input_log_audit::EntryRule::Before);
    let adaptation = regional_adaptation_sha256(runtime);
    let mut reader = match StreamReader::new(source, &adaptation) {
        Ok(reader) => reader,
        Err(fault) => return Some(fault),
    };
    // A session given a wake config must find its digest among the setup records before the first
    // step: a log with no record 36 was written without one, and its frames would have no cues
    // (OA-DSP-155).
    let wake_given = crate::runtime::regional_wake_config_sha256(runtime).is_some();
    let missing = |sequence: u64| {
        fault(
            sequence,
            "this session was given a wake config and the log has no wake config record; the log was written without one",
        )
    };
    let (mut next, mut saw_wake_config) = (0u64, false);
    loop {
        match reader.next_record() {
            Ok(Some((sequence, input))) => {
                next = sequence.saturating_add(1);
                saw_wake_config |= matches!(input, LogInput::WakeConfig { .. });
                if wake_given && !saw_wake_config && !is_setup_record(&input) {
                    return Some(missing(sequence));
                }
                visit(sequence, apply_with(runtime, side, &input).evidence);
            }
            Ok(None) => return (wake_given && !saw_wake_config).then(|| missing(next)),
            Err(fault) => return Some(fault),
        }
    }
}

/// Whether a record is one a run writes before its first step: the digests of its config files, the
/// enabling of its features, and the start of its entry chain.
fn is_setup_record(input: &LogInput) -> bool {
    matches!(
        input,
        LogInput::SetAudit { .. }
            | LogInput::CrdaConfig { .. }
            | LogInput::CodeBank { .. }
            | LogInput::RadarSetup { .. }
            | LogInput::SuaFile { .. }
            | LogInput::AcquisitionFile { .. }
            | LogInput::TerrainVolumes { .. }
            | LogInput::WeatherSetup(_)
            | LogInput::SetPosition { .. }
            | LogInput::SeparationSettings(_)
            | LogInput::SessionRules { .. }
            | LogInput::EnableSyntheticMsaw
            | LogInput::EnableMsaw { .. }
            | LogInput::EnableRouteConform(_)
            | LogInput::Training
            | LogInput::Audit(crate::input_log_audit::AuditInput::EntryRule)
    )
}

#[path = "entry_pump.rs"]
pub(crate) mod entry_pump;

#[cfg(test)]
#[path = "input_log_session_tests.rs"]
mod session_tests;
