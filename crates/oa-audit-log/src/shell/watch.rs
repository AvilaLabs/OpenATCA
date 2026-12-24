//! Shared, bounded single-poll audit watch inspection for the verifier and M&C adapter.
//!
//! The caller supplies the operator-pinned checkpoint file and a monotonic timestamp. This
//! module never promotes a computed log head to a trust input; only a fresh exact-pin verification
//! can clear a prior alarm. A quiet log is not stale unless the checkpoint publisher declared a
//! positive heartbeat interval.

use super::{LogError, MAX_RECORDS};
use oa_audit_core::{AuditError, Checkpoint};
use oa_techops::{
    record_alarm_transition, Alarm, AlarmSeverity, AlarmState, AlarmTime, AlarmTransition,
    ClockDomainId, ResourceKey, ResourceKind,
};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

pub const MAX_CONFIG_BYTES: usize = 256;
pub const WATCH_ALARM_COUNT: usize = 5;
const ALARM_COUNT: usize = WATCH_ALARM_COUNT;
const ALARM_CHAIN_BROKEN: u64 = 1;
const ALARM_ROLE_ACTION: u64 = 2;
const ALARM_STALE_CONFIG: u64 = 3;
const ALARM_CHECKPOINT_DIVERGED: u64 = 4;
const ALARM_MONITOR_UNAVAILABLE: u64 = 5;
/// Polls in a row that a condition may be seen before it is more than a race with an append:
/// a checkpoint ahead of or unmatched by the log, or a partial trailing record. One append is a
/// single write, so a reader that catches it half done sees the whole record on its next poll;
/// three polls (the poller is driven once a second) allow for a slow writer and no more.
const RACE_POLLS: u8 = 3;
const REASON_CHAIN_BROKEN: u16 = 0xA101;
const REASON_ROLE_ACTION: u16 = 0xA102;
const REASON_STALE_CONFIG: u16 = 0xA103;
const REASON_CHECKPOINT_DIVERGED: u16 = 0xA104;
const REASON_MONITOR_UNAVAILABLE: u16 = 0xA105;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WatchConfig {
    pub generation: u64,
    pub checkpoint: Checkpoint,
    pub refresh_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchStatus {
    Valid,
    GenerationRegression,
    GenerationChangedWithoutAdvance,
    GenerationAdvancedUnverified,
    CheckpointAhead,
    CheckpointUnmatched,
    IncompleteRecord,
    ChainBroken,
    WrongRoleAction,
    LimitReached,
    VerificationUnavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WatchSnapshot {
    pub status: WatchStatus,
    pub generation: Option<u64>,
    pub expected_count: Option<u64>,
    /// Present only after exact count-and-tail verification.
    pub verified_count: Option<u64>,
    pub stale_checkpoint: bool,
    pub checkpoint_diverged: bool,
    pub alarms: [Alarm; ALARM_COUNT],
    /// Fixed alarm rows; cleared rows are empty while the transition event below remains explicit.
    pub transitions: [Option<WatchAlarmTransition>; ALARM_COUNT],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WatchAlarmTransition {
    pub instance_id: u64,
    pub reason_code: u16,
    pub severity: AlarmSeverity,
    pub raised: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WatchSample {
    pub status: WatchStatus,
    /// Present only after exact count-and-tail verification.
    pub verified_checkpoint: Option<Checkpoint>,
    /// The checkpoint read from the operator-pinned config file.
    pub expected_checkpoint: Option<Checkpoint>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchError {
    InvalidRecordLimit,
    InvalidMonotonicTime,
    AlarmTransitionRefused,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AlarmSpec {
    instance: u64,
    reason: u16,
    severity: AlarmSeverity,
}

const ALARM_SPECS: [AlarmSpec; ALARM_COUNT] = [
    AlarmSpec {
        instance: ALARM_CHAIN_BROKEN,
        reason: REASON_CHAIN_BROKEN,
        severity: AlarmSeverity::Critical,
    },
    AlarmSpec {
        instance: ALARM_ROLE_ACTION,
        reason: REASON_ROLE_ACTION,
        severity: AlarmSeverity::Critical,
    },
    AlarmSpec {
        instance: ALARM_STALE_CONFIG,
        reason: REASON_STALE_CONFIG,
        severity: AlarmSeverity::Warning,
    },
    AlarmSpec {
        instance: ALARM_CHECKPOINT_DIVERGED,
        reason: REASON_CHECKPOINT_DIVERGED,
        severity: AlarmSeverity::Warning,
    },
    AlarmSpec {
        instance: ALARM_MONITOR_UNAVAILABLE,
        reason: REASON_MONITOR_UNAVAILABLE,
        severity: AlarmSeverity::Critical,
    },
];

const EMPTY_ALARM: Alarm = Alarm {
    instance_id: 0,
    resource: ResourceKey {
        resource_id: 0,
        parent_service_id: 0,
        kind: ResourceKind::Service,
    },
    reason_code: 0,
    severity: AlarmSeverity::Informational,
    state: AlarmState::Empty,
    clock_domain: ClockDomainId(1),
    raised_at_ns: 0,
    cleared_at_ns: 0,
    acknowledged_at_ns: 0,
};

/// Stateful fixed-capacity poll adapter. Keep one instance in the running status process so
/// divergence debounce, heartbeat freshness, and alarm lifetimes span queries.
pub struct WatchPoller {
    /// The records re-verified from genesis in each poll (see [`Resume`]).
    max_records: u64,
    /// What a poll resumes from; see [`Resume`].
    resume: Resume,
    accepted_config: Option<WatchConfig>,
    generation_seen_ns: i64,
    mismatch_signature: Option<(u64, WatchStatus, Option<Checkpoint>)>,
    mismatch_count: u8,
    incomplete_count: u8,
    active: [bool; ALARM_COUNT],
    alarms: [Alarm; ALARM_COUNT],
    alarm_generations: [u32; ALARM_COUNT],
}

impl WatchPoller {
    pub fn new(max_records: u64) -> Result<Self, WatchError> {
        if max_records == 0 || max_records > MAX_RECORDS {
            return Err(WatchError::InvalidRecordLimit);
        }
        Ok(Self {
            max_records,
            resume: Resume::default(),
            accepted_config: None,
            generation_seen_ns: 0,
            mismatch_signature: None,
            mismatch_count: 0,
            incomplete_count: 0,
            active: [false; ALARM_COUNT],
            alarms: [EMPTY_ALARM; ALARM_COUNT],
            alarm_generations: [0; ALARM_COUNT],
        })
    }

    pub fn poll(
        &mut self,
        log_path: &Path,
        config_path: &Path,
        monotonic_now_ns: i64,
    ) -> Result<WatchSnapshot, WatchError> {
        if monotonic_now_ns < 0 {
            return Err(WatchError::InvalidMonotonicTime);
        }
        let config = read_config(config_path).ok();
        let observed_sample = match config {
            Some(value) => inspect_resuming(log_path, value, self.max_records, &mut self.resume),
            None => WatchSample {
                status: WatchStatus::VerificationUnavailable,
                verified_checkpoint: None,
                expected_checkpoint: None,
            },
        };
        let config_status = match (self.accepted_config, config) {
            (_, None) => None,
            (None, Some(value)) if observed_sample.status == WatchStatus::Valid => {
                self.accepted_config = Some(value);
                self.generation_seen_ns = monotonic_now_ns;
                None
            }
            (None, Some(_)) => None,
            (Some(accepted), Some(value)) if value.generation < accepted.generation => {
                Some(WatchStatus::GenerationRegression)
            }
            (Some(accepted), Some(value)) if value.generation == accepted.generation => {
                if value == accepted {
                    None
                } else {
                    Some(WatchStatus::GenerationChangedWithoutAdvance)
                }
            }
            (Some(_), Some(value)) if observed_sample.status == WatchStatus::Valid => {
                self.accepted_config = Some(value);
                self.generation_seen_ns = monotonic_now_ns;
                None
            }
            (Some(_), Some(_)) => Some(WatchStatus::GenerationAdvancedUnverified),
        };
        let sample = if let Some(status) = config_status {
            WatchSample {
                status,
                verified_checkpoint: None,
                expected_checkpoint: config.map(|value| value.checkpoint),
            }
        } else {
            observed_sample
        };
        let generation = config.map(|value| value.generation);
        let stale = self.accepted_config.is_some_and(|value| {
            value.refresh_ms > 0
                && monotonic_now_ns.saturating_sub(self.generation_seen_ns)
                    > i64::try_from(value.refresh_ms.saturating_mul(1_000_000)).unwrap_or(i64::MAX)
        }) || (config_status.is_some() || config.is_none()) && self.active[2];
        let signature =
            config.map(|value| (value.generation, sample.status, sample.expected_checkpoint));
        if let Some(signature) = signature {
            if matches!(
                sample.status,
                WatchStatus::CheckpointAhead | WatchStatus::CheckpointUnmatched
            ) {
                if self.mismatch_signature == Some(signature) {
                    self.mismatch_count = self.mismatch_count.saturating_add(1);
                } else {
                    self.mismatch_signature = Some(signature);
                    self.mismatch_count = 1;
                }
            } else {
                self.mismatch_signature = None;
                self.mismatch_count = 0;
            }
        } else {
            self.mismatch_signature = None;
            self.mismatch_count = 0;
        }
        let divergence = self.mismatch_count >= RACE_POLLS;
        // A partial trailing record that is still there after RACE_POLLS polls is not an append in
        // progress: truncating the log or rewriting it and leaving one stray byte would otherwise
        // hide the break as `pending`. It raises the chain alarm, which clears only on a fresh
        // exact verification.
        self.incomplete_count = if sample.status == WatchStatus::IncompleteRecord {
            self.incomplete_count.saturating_add(1)
        } else {
            0
        };
        let incomplete_persists = self.incomplete_count >= RACE_POLLS;
        let fresh = sample.status == WatchStatus::Valid;
        let [old_chain, old_role, old_stale, old_divergence, old_unavailable] = self.active;
        self.active = [
            sample.status == WatchStatus::ChainBroken
                || incomplete_persists
                || (!fresh && old_chain),
            sample.status == WatchStatus::WrongRoleAction || (!fresh && old_role),
            stale || (generation.is_none() && old_stale),
            divergence || (!fresh && old_divergence),
            config.is_none()
                || matches!(
                    sample.status,
                    WatchStatus::LimitReached
                        | WatchStatus::VerificationUnavailable
                        | WatchStatus::GenerationRegression
                        | WatchStatus::GenerationChangedWithoutAdvance
                        | WatchStatus::GenerationAdvancedUnverified
                )
                || (!fresh && old_unavailable),
        ];
        let transitions = self.update_alarms(self.active, monotonic_now_ns)?;
        Ok(WatchSnapshot {
            status: sample.status,
            generation,
            expected_count: sample.expected_checkpoint.map(|value| value.count),
            verified_count: sample.verified_checkpoint.map(|value| value.count),
            stale_checkpoint: stale,
            checkpoint_diverged: divergence,
            alarms: self.alarms,
            transitions,
        })
    }

    fn update_alarms(
        &mut self,
        active: [bool; ALARM_COUNT],
        now_ns: i64,
    ) -> Result<[Option<WatchAlarmTransition>; ALARM_COUNT], WatchError> {
        let resource = ResourceKey {
            resource_id: 1,
            parent_service_id: 1,
            kind: ResourceKind::Service,
        };
        let mut transitions = [None; ALARM_COUNT];
        for (index, spec) in ALARM_SPECS.iter().copied().enumerate() {
            let Some(is_active) = active.get(index).copied() else {
                return Err(WatchError::AlarmTransitionRefused);
            };
            let Some(slot) = self.alarms.get_mut(index) else {
                return Err(WatchError::AlarmTransitionRefused);
            };
            let Some(generation) = self.alarm_generations.get_mut(index) else {
                return Err(WatchError::AlarmTransitionRefused);
            };
            if is_active && slot.state == AlarmState::Empty {
                *generation = generation
                    .checked_add(1)
                    .ok_or(WatchError::AlarmTransitionRefused)?;
            }
            if !is_active && slot.state == AlarmState::Empty {
                continue;
            }
            let instance = (spec.instance << 32) | u64::from(*generation);
            let transition = record_alarm_transition(
                core::slice::from_mut(slot),
                instance,
                resource,
                spec.reason,
                spec.severity,
                is_active,
                AlarmTime {
                    clock_domain: ClockDomainId(1),
                    at_ns: now_ns,
                },
            )
            .map_err(|_| WatchError::AlarmTransitionRefused)?;
            if transition != AlarmTransition::Unchanged {
                let output = WatchAlarmTransition {
                    instance_id: instance,
                    reason_code: spec.reason,
                    severity: spec.severity,
                    raised: is_active,
                };
                let transition_slot = transitions
                    .get_mut(index)
                    .ok_or(WatchError::AlarmTransitionRefused)?;
                *transition_slot = Some(output);
                if !is_active {
                    *slot = EMPTY_ALARM;
                }
            }
        }
        Ok(transitions)
    }
}

pub fn read_config(path: &Path) -> Result<WatchConfig, String> {
    let (mut file, _) = oa_sealed::Sealed::production()
        .open_regular(path)
        .map_err(|error| format!("sealed config refusal: {error}"))?;
    let before = file
        .metadata()
        .map_err(|error| format!("config metadata failed: {error}"))?;
    let len = usize::try_from(before.len()).map_err(|_| "config size conversion failed")?;
    if len == 0 || len > MAX_CONFIG_BYTES {
        return Err("checkpoint config size is outside 1..=256 bytes".into());
    }
    let mut first = [0u8; MAX_CONFIG_BYTES];
    let first_slice = first
        .get_mut(..len)
        .ok_or("checkpoint config exceeds its fixed buffer")?;
    file.read_exact(first_slice)
        .map_err(|error| format!("checkpoint config read failed: {error}"))?;
    let mut extra = [0u8; 1];
    if file
        .read(&mut extra)
        .map_err(|error| format!("checkpoint config trailing read failed: {error}"))?
        != 0
    {
        return Err("checkpoint config changed while being read".into());
    }
    file.seek(SeekFrom::Start(0))
        .map_err(|error| format!("checkpoint config rewind failed: {error}"))?;
    let mut second = [0u8; MAX_CONFIG_BYTES];
    file.read_exact(
        second
            .get_mut(..len)
            .ok_or("checkpoint config exceeds its fixed buffer")?,
    )
    .map_err(|error| format!("checkpoint config reread failed: {error}"))?;
    let after = file
        .metadata()
        .map_err(|error| format!("checkpoint config metadata reread failed: {error}"))?;
    if first.get(..len) != second.get(..len) || before.len() != after.len() {
        return Err("checkpoint config snapshot changed during read".into());
    }
    let text = std::str::from_utf8(first.get(..len).ok_or("config slice missing")?)
        .map_err(|_| "checkpoint config must be ASCII UTF-8")?;
    if !text.is_ascii() {
        return Err("checkpoint config must be ASCII".into());
    }
    parse_config(text)
}

pub fn parse_config(text: &str) -> Result<WatchConfig, String> {
    let mut lines = text.lines();
    if lines.next() != Some("OA-AUDIT-WATCH-V1") {
        return Err("checkpoint config header/version is invalid".into());
    }
    let generation = parse_field(lines.next(), "generation")?;
    let count = parse_field(lines.next(), "count")?;
    let tail = lines
        .next()
        .and_then(|line| line.strip_prefix("tail="))
        .ok_or("checkpoint config is missing tail")?;
    let refresh_ms = parse_field(lines.next(), "refresh_ms")?;
    if lines.next().is_some() || generation == 0 || refresh_ms > 86_400_000 {
        return Err("checkpoint config has extra fields or values outside bounds".into());
    }
    Ok(WatchConfig {
        generation,
        checkpoint: Checkpoint {
            count,
            tail: parse_digest(tail).map_err(|_| "invalid checkpoint tail digest")?,
        },
        refresh_ms,
    })
}

fn parse_field(line: Option<&str>, name: &str) -> Result<u64, String> {
    let prefix = format!("{name}=");
    line.and_then(|value| value.strip_prefix(&prefix))
        .ok_or_else(|| format!("checkpoint config is missing {name}"))?
        .parse()
        .map_err(|_| format!("checkpoint config {name} must be unsigned integer"))
}

/// Verifies the log from genesis against the checkpoint. The chain has no record cap (row w2-66),
/// so there is no limit status for its length: [`WatchStatus::LimitReached`] is never produced.
pub fn inspect_log(log_path: &Path, config: WatchConfig) -> WatchSample {
    inspect_resuming(log_path, config, u64::MAX, &mut Resume::default())
}

/// What a poller keeps between polls so that no poll walks the whole chain after the first.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Resume {
    /// The prefix verified so far: a poll reads only the records added after it.
    prefix: Option<super::Verified>,
    /// The re-verify walk: each poll checks the next `chunk` records of the chain from genesis,
    /// wrapping to genesis at the end, so a record changed after it was verified is found within
    /// one cycle of `ceil(count / chunk)` polls.
    rescan: Option<super::Verified>,
}

/// As [`inspect_log`], resuming from `resume` and updating it. The first poll is a full walk. Each
/// later poll reads the records added since, and re-verifies the next `chunk` records of the
/// chain from genesis, so every record is checked against the chain at least once in each cycle
/// of `ceil(count / chunk)` polls. A checkpoint behind the prefix, or a prefix the log no longer
/// carries, verifies from genesis.
fn inspect_resuming(
    log_path: &Path,
    config: WatchConfig,
    chunk: u64,
    resume: &mut Resume,
) -> WatchSample {
    let genesis = super::Verified::genesis();
    let start = match resume.prefix {
        Some(prefix) if prefix.checkpoint.count <= config.checkpoint.count => prefix,
        _ => genesis,
    };
    let walked = super::open_log_read(log_path)
        .map_err(LogError::from)
        .and_then(|mut file| {
            let verify = |file: &mut std::fs::File, start, at_most| match super::verify_from(
                file,
                start,
                config.checkpoint,
                at_most,
                &mut |_| {},
            ) {
                Err(LogError::CheckpointMismatch) if start != genesis && at_most.is_none() => {
                    super::verify_from(file, genesis, config.checkpoint, None, &mut |_| {})
                }
                other => other,
            };
            let end = verify(&mut file, start, None)?;
            // The first poll walked everything; a later one walks the next chunk of the cycle.
            let first = resume.prefix.is_none();
            let from = match resume.rescan {
                Some(at) if !first && at.checkpoint.count < end.checkpoint.count => at,
                _ => genesis,
            };
            let rescanned = if first {
                end
            } else {
                // The record that ends the rescan so far is read again; one that no longer carries
                // the digest it was verified with is a break at once (no fall back to genesis,
                // which would walk only one chunk and miss it).
                match verify(&mut file, from, Some(chunk.max(1))) {
                    Err(LogError::CheckpointMismatch) if from != genesis => {
                        return Err(LogError::BrokenRecord {
                            sequence: from.checkpoint.count,
                            error: AuditError::InvalidChain,
                        })
                    }
                    other => other?,
                }
            };
            resume.rescan = Some(if rescanned.checkpoint.count >= end.checkpoint.count {
                genesis
            } else {
                rescanned
            });
            Ok(end)
        });
    resume.prefix = walked.as_ref().ok().copied();
    if walked.is_err() {
        resume.rescan = None;
    }
    match walked.map(|verified| verified.checkpoint) {
        Ok(verified_checkpoint) => WatchSample {
            status: WatchStatus::Valid,
            verified_checkpoint: Some(verified_checkpoint),
            expected_checkpoint: Some(config.checkpoint),
        },
        Err(LogError::IncompleteRecord { .. }) => WatchSample {
            status: WatchStatus::IncompleteRecord,
            verified_checkpoint: None,
            expected_checkpoint: Some(config.checkpoint),
        },
        Err(LogError::Truncated { sequence }) if sequence <= config.checkpoint.count => {
            WatchSample {
                status: WatchStatus::CheckpointAhead,
                verified_checkpoint: None,
                expected_checkpoint: Some(config.checkpoint),
            }
        }
        Err(LogError::Truncated { .. }) => WatchSample {
            status: WatchStatus::IncompleteRecord,
            verified_checkpoint: None,
            expected_checkpoint: Some(config.checkpoint),
        },
        Err(LogError::BrokenRecord {
            error: AuditError::LogLimitReached,
            ..
        })
        | Err(LogError::Audit(AuditError::LogLimitReached)) => WatchSample {
            status: WatchStatus::LimitReached,
            verified_checkpoint: None,
            expected_checkpoint: Some(config.checkpoint),
        },
        Err(LogError::CheckpointMismatch) => WatchSample {
            status: WatchStatus::CheckpointUnmatched,
            verified_checkpoint: None,
            expected_checkpoint: Some(config.checkpoint),
        },
        Err(LogError::BrokenRecord {
            error: AuditError::RoleDenied,
            ..
        }) => WatchSample {
            status: WatchStatus::WrongRoleAction,
            verified_checkpoint: None,
            expected_checkpoint: Some(config.checkpoint),
        },
        // A later program's record is not a break: this watcher cannot verify the chain.
        Err(LogError::BrokenRecord {
            error: AuditError::UnknownAction(_),
            ..
        }) => WatchSample {
            status: WatchStatus::VerificationUnavailable,
            verified_checkpoint: None,
            expected_checkpoint: Some(config.checkpoint),
        },
        Err(LogError::BrokenRecord { .. }) => WatchSample {
            status: WatchStatus::ChainBroken,
            verified_checkpoint: None,
            expected_checkpoint: Some(config.checkpoint),
        },
        Err(_) => WatchSample {
            status: WatchStatus::VerificationUnavailable,
            verified_checkpoint: None,
            expected_checkpoint: Some(config.checkpoint),
        },
    }
}

fn parse_digest(text: &str) -> Result<[u8; 32], String> {
    if text.len() != 64 || !text.is_ascii() || text.bytes().any(|byte| byte.is_ascii_uppercase()) {
        return Err("digest must be 64 lowercase hexadecimal bytes".into());
    }
    let mut digest = [0u8; 32];
    for (index, pair) in text.as_bytes().chunks_exact(2).enumerate() {
        let high = pair
            .first()
            .and_then(|byte| hex_nibble(*byte))
            .ok_or("invalid digest hex")?;
        let low = pair
            .get(1)
            .and_then(|byte| hex_nibble(*byte))
            .ok_or("invalid digest hex")?;
        let slot = digest
            .get_mut(index)
            .ok_or("digest index outside fixed buffer")?;
        *slot = (high << 4) | low;
    }
    Ok(digest)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    // Test setup uses expect to keep synthetic fixture failures local and legible.
    #![allow(clippy::expect_used)]

    use super::*;
    use oa_audit_core::genesis;
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_path(label: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        std::env::temp_dir().join(format!(
            "oa-audit-watch-api-{label}-{}-{nonce}",
            std::process::id()
        ))
    }

    fn write_config(path: &Path, generation: u64, checkpoint: Checkpoint) {
        write_config_with_refresh(path, generation, checkpoint, 0);
    }

    fn write_config_with_refresh(
        path: &Path,
        generation: u64,
        checkpoint: Checkpoint,
        refresh_ms: u64,
    ) {
        let content = format!(
            "OA-AUDIT-WATCH-V1\ngeneration={generation}\ncount={}\ntail={}\nrefresh_ms={refresh_ms}\n",
            checkpoint.count,
            oa_sha256::to_hex(&checkpoint.tail)
        );
        fs::write(path, content).expect("write pinned checkpoint config");
    }

    fn append_synthetic_event(log: &Path, prior: Checkpoint) -> Checkpoint {
        use oa_audit_core::{details, target, Action, Event, Role};

        let (target, target_len) = target(b"svc-1").expect("target");
        let (details, details_len) = details(b"watch test").expect("details");
        super::super::append(
            log,
            prior,
            Event {
                principal: 1,
                role: Role::Configure,
                action: Action::Certification,
                target,
                target_len,
                time_ns: 1,
                details,
                details_len,
            },
        )
        .expect("append synthetic event")
    }

    // The chain has no record cap (row w2-66): the watcher verifies a log past 65,536 records,
    // resumes from the prefix it verified, and still refuses a replaced end of that prefix.
    // REQ: OA-AUDIT-004
    #[test]
    fn the_watcher_verifies_a_log_past_the_old_cap_and_resumes_from_its_prefix() {
        use crate::encoding::{chain_in, checkpoint, encode_v2, Format};
        use oa_audit_core::{details, target, Action, Event, Role};
        use std::io::Write;

        let log = temp_path("past-cap-log");
        let config_path = temp_path("past-cap-config");
        let (target, target_len) = target(b"svc-1").expect("target");
        let (details, details_len) = details(b"past the cap").expect("details");
        let event = Event {
            principal: 1,
            role: Role::Configure,
            action: Action::Certification,
            target,
            target_len,
            time_ns: 1,
            details,
            details_len,
        };
        let total = MAX_RECORDS + 1;
        let mut position = genesis();
        {
            let mut out = std::io::BufWriter::new(fs::File::create(&log).expect("log"));
            for _ in 0..total {
                let record = chain_in(Format::V2, position, event).expect("chain");
                out.write_all(&encode_v2(&record).expect("encode"))
                    .expect("write");
                position = checkpoint(&record);
            }
            out.flush().expect("flush");
        }
        write_config(&config_path, 1, position);
        let mut poller = WatchPoller::new(8).expect("bounded poller");
        let first = poller.poll(&log, &config_path, 0).expect("past the cap");
        assert_eq!(first.status, WatchStatus::Valid);
        assert_eq!(first.verified_count, Some(total));

        let longer = append_synthetic_event(&log, position);
        write_config(&config_path, 2, longer);
        let resumed = poller.poll(&log, &config_path, 1).expect("resumed");
        assert_eq!(resumed.status, WatchStatus::Valid);
        assert_eq!(resumed.verified_count, Some(total + 1));
        assert!(poller
            .resume
            .prefix
            .is_some_and(|prefix| prefix.checkpoint == longer));

        // The end of the verified prefix replaced: the resumed walk refuses it, and so does the
        // full walk it falls back to.
        let mut bytes = fs::read(&log).expect("read");
        // Inside the last record's digest.
        let last = bytes.len() - 50;
        *bytes.get_mut(last).expect("inside the record") ^= 1;
        fs::write(&log, &bytes).expect("tamper");
        let tampered = poller.poll(&log, &config_path, 2).expect("tampered");
        assert_ne!(tampered.status, WatchStatus::Valid);
        assert_eq!(tampered.verified_count, None);

        fs::remove_file(&config_path).expect("remove config");
        fs::remove_file(&log).expect("remove log");
    }

    // A record changed after the watcher verified it, well before the end of the chain, is found by
    // the rolling re-verify within one cycle of ceil(count / chunk) polls.
    // REQ: OA-AUDIT-004
    #[test]
    fn a_record_changed_in_the_middle_is_found_within_one_rescan_cycle() {
        let log = temp_path("rescan-log");
        let config_path = temp_path("rescan-config");
        let mut position = genesis();
        for _ in 0..40 {
            position = append_synthetic_event(&log, position);
        }
        write_config(&config_path, 1, position);
        let chunk = 8;
        let mut poller = WatchPoller::new(chunk).expect("poller");
        for at in 0..3 {
            let poll = poller.poll(&log, &config_path, at).expect("poll");
            assert_eq!(poll.status, WatchStatus::Valid);
        }
        let mut bytes = fs::read(&log).expect("read");
        let record = bytes.len() / 40;
        *bytes.get_mut(record * 29 + 40).expect("inside") ^= 1;
        fs::write(&log, &bytes).expect("tamper");
        let cycle = 40u64.div_ceil(chunk);
        let found = (0..cycle).any(|at| {
            let now = 10 + i64::try_from(at).expect("small");
            poller.poll(&log, &config_path, now).expect("poll").status != WatchStatus::Valid
        });
        assert!(found, "not found within {cycle} polls");

        fs::remove_file(&config_path).expect("remove config");
        fs::remove_file(&log).expect("remove log");
    }

    // The record that ends the rescan so far is edited after it was verified: the very next poll
    // reports it, and it does not fall back to a one-chunk walk from genesis that would pass.
    // REQ: OA-AUDIT-004
    #[test]
    fn an_edit_at_the_rescan_anchor_is_reported_at_once() {
        let log = temp_path("anchor-log");
        let config_path = temp_path("anchor-config");
        let mut position = genesis();
        for _ in 0..40 {
            position = append_synthetic_event(&log, position);
        }
        write_config(&config_path, 1, position);
        let mut poller = WatchPoller::new(8).expect("poller");
        // The first poll walks all; the next two leave the rescan at record 16.
        for at in 0..3 {
            assert_eq!(
                poller.poll(&log, &config_path, at).expect("poll").status,
                WatchStatus::Valid
            );
        }
        let mut bytes = fs::read(&log).expect("read");
        let record = bytes.len() / 40;
        *bytes.get_mut(record * 15 + 40).expect("inside") ^= 1;
        fs::write(&log, &bytes).expect("tamper");
        let next = poller.poll(&log, &config_path, 10).expect("poll");
        assert_eq!(next.status, WatchStatus::ChainBroken);

        fs::remove_file(&config_path).expect("remove config");
        fs::remove_file(&log).expect("remove log");
    }

    // A V1 chain is verified by the watcher as it was: valid when whole, not valid when changed.
    // REQ: OA-AUDIT-004
    #[test]
    fn the_watcher_verifies_a_v1_chain() {
        use crate::encoding::{chain_in, checkpoint, encode, Format, RECORD_BYTES};
        use oa_audit_core::{details, target, Action, Event, Role};

        let log = temp_path("v1-log");
        let config_path = temp_path("v1-config");
        let (target, target_len) = target(b"svc-1").expect("target");
        let (details, details_len) = details(b"legacy").expect("details");
        let event = Event {
            principal: 1,
            role: Role::Configure,
            action: Action::Certification,
            target,
            target_len,
            time_ns: 1,
            details,
            details_len,
        };
        let mut position = genesis();
        let mut data = Vec::new();
        for _ in 0..5 {
            let record = chain_in(Format::V1, position, event).expect("chain");
            let mut bytes = [0u8; RECORD_BYTES];
            encode(&record, &mut bytes).expect("encode");
            data.extend_from_slice(&bytes);
            position = checkpoint(&record);
        }
        fs::write(&log, &data).expect("v1 log");
        write_config(&config_path, 1, position);
        let mut poller = WatchPoller::new(2).expect("poller");
        for at in 0..4 {
            let poll = poller.poll(&log, &config_path, at).expect("poll");
            assert_eq!(poll.status, WatchStatus::Valid, "poll {at}");
            assert_eq!(poll.verified_count, Some(5));
        }
        *data.get_mut(RECORD_BYTES * 2 + 40).expect("inside") ^= 1;
        fs::write(&log, &data).expect("tamper");
        let found = (0..4).any(|at| {
            poller
                .poll(&log, &config_path, 10 + at)
                .expect("poll")
                .status
                != WatchStatus::Valid
        });
        assert!(found);
        fs::remove_file(&config_path).expect("remove config");
        fs::remove_file(&log).expect("remove log");
    }

    #[test]
    fn lower_generation_cannot_refresh_or_clear_stale_alarm() {
        let log = temp_path("lower-generation-log");
        let config_path = temp_path("lower-generation-config");
        fs::write(&log, b"").expect("empty log");
        let expected = genesis();
        write_config_with_refresh(&config_path, 5, expected, 1);
        let mut poller = WatchPoller::new(8).expect("bounded poller");
        poller.poll(&log, &config_path, 0).expect("baseline");
        let stale = poller
            .poll(&log, &config_path, 2_000_000)
            .expect("heartbeat expires");
        assert!(stale.stale_checkpoint);
        assert_eq!(
            stale.alarms.get(2).map(|alarm| alarm.state),
            Some(AlarmState::Active)
        );

        write_config_with_refresh(&config_path, 4, expected, 1);
        let regressed = poller
            .poll(&log, &config_path, 3_000_000)
            .expect("regressed generation is reported");
        assert_eq!(regressed.status, WatchStatus::GenerationRegression);
        assert_eq!(regressed.verified_count, None);
        assert!(regressed.stale_checkpoint);
        assert_eq!(
            regressed.alarms.get(2).map(|alarm| alarm.state),
            Some(AlarmState::Active)
        );
        assert_eq!(
            regressed.alarms.get(4).map(|alarm| alarm.state),
            Some(AlarmState::Active)
        );
        assert_eq!(regressed.transitions.get(2).copied().flatten(), None);

        fs::remove_file(&config_path).expect("remove config");
        fs::remove_file(&log).expect("remove log");
    }

    #[test]
    fn same_generation_changed_pin_cannot_refresh_or_clear_stale_alarm() {
        let log = temp_path("same-generation-log");
        let config_path = temp_path("same-generation-config");
        fs::write(&log, b"").expect("empty log");
        let first = genesis();
        write_config_with_refresh(&config_path, 5, first, 1);
        let mut poller = WatchPoller::new(8).expect("bounded poller");
        poller.poll(&log, &config_path, 0).expect("baseline");
        let advanced_log = append_synthetic_event(&log, first);
        write_config_with_refresh(&config_path, 5, advanced_log, 1);
        let changed = poller
            .poll(&log, &config_path, 2_000_000)
            .expect("same-generation pin change is unverified");
        assert_eq!(changed.status, WatchStatus::GenerationChangedWithoutAdvance);
        assert_eq!(changed.verified_count, None);
        assert!(changed.stale_checkpoint);
        assert_eq!(
            changed.alarms.get(2).map(|alarm| alarm.state),
            Some(AlarmState::Active)
        );
        assert_eq!(
            changed.alarms.get(4).map(|alarm| alarm.state),
            Some(AlarmState::Active)
        );

        fs::remove_file(&config_path).expect("remove config");
        fs::remove_file(&log).expect("remove log");
    }

    #[test]
    fn higher_generation_with_exact_verified_pin_refreshes_and_clears_stale_alarm() {
        let log = temp_path("higher-generation-log");
        let config_path = temp_path("higher-generation-config");
        fs::write(&log, b"").expect("empty log");
        let first = genesis();
        write_config_with_refresh(&config_path, 5, first, 1);
        let mut poller = WatchPoller::new(8).expect("bounded poller");
        poller.poll(&log, &config_path, 0).expect("baseline");
        let stale = poller
            .poll(&log, &config_path, 2_000_000)
            .expect("heartbeat expires");
        assert_eq!(
            stale.alarms.get(2).map(|alarm| alarm.state),
            Some(AlarmState::Active)
        );

        let advanced_log = append_synthetic_event(&log, first);
        write_config_with_refresh(&config_path, 6, advanced_log, 1);
        let recovered = poller
            .poll(&log, &config_path, 3_000_000)
            .expect("higher verified generation recovers");
        assert_eq!(recovered.status, WatchStatus::Valid);
        assert_eq!(recovered.verified_count, Some(1));
        assert!(!recovered.stale_checkpoint);
        assert_eq!(
            recovered.alarms.get(2).map(|alarm| alarm.state),
            Some(AlarmState::Empty)
        );
        assert!(recovered
            .transitions
            .get(2)
            .copied()
            .flatten()
            .is_some_and(|transition| !transition.raised));

        fs::remove_file(&config_path).expect("remove config");
        fs::remove_file(&log).expect("remove log");
    }

    #[test]
    fn watch_config_accepts_exact_schema_and_refuses_unknown_fields() {
        let input = format!(
            "OA-AUDIT-WATCH-V1\ngeneration=1\ncount=0\ntail={}\nrefresh_ms=0\n",
            "00".repeat(32)
        );
        assert_eq!(parse_config(&input).expect("valid config").generation, 1);
        assert!(parse_config(&input.replace("refresh_ms=0", "refresh_ms=0\nextra=1")).is_err());
    }

    // REQ: OA-AUDIT-012
    #[test]
    fn audit_watch_poll_api_debounces_divergence_and_latches_then_clears_alarm() {
        let log = temp_path("empty-log");
        let config_path = temp_path("checkpoint");
        fs::write(&log, []).expect("empty log");
        let expected = genesis();
        let mismatched = Checkpoint {
            count: 1,
            tail: expected.tail,
        };
        write_config(&config_path, 1, mismatched);
        let mut poller = WatchPoller::new(8).expect("bounded poller");
        let first = poller.poll(&log, &config_path, 0).expect("first poll");
        let second = poller
            .poll(&log, &config_path, 1_000_000_000)
            .expect("second poll");
        let third = poller
            .poll(&log, &config_path, 2_000_000_000)
            .expect("third poll");
        assert!(!first.checkpoint_diverged);
        assert!(!second.checkpoint_diverged);
        assert!(third.checkpoint_diverged);
        assert!(third
            .transitions
            .get(3)
            .copied()
            .flatten()
            .is_some_and(|event| event.raised));
        assert_eq!(third.verified_count, None);

        write_config(&config_path, 2, expected);
        let recovered = poller
            .poll(&log, &config_path, 3_000_000_000)
            .expect("fresh exact poll");
        assert_eq!(recovered.status, WatchStatus::Valid);
        assert_eq!(recovered.verified_count, Some(0));
        assert!(!recovered.checkpoint_diverged);
        assert!(recovered
            .transitions
            .get(3)
            .copied()
            .flatten()
            .is_some_and(|event| !event.raised));
        fs::remove_file(&config_path).expect("remove config");
        fs::remove_file(&log).expect("remove log");
    }

    #[cfg(unix)]
    // REQ: OA-AUDIT-012
    #[test]
    fn audit_watch_path_replacement_uses_new_pin_without_claiming_verification() {
        use std::os::unix::fs::symlink;

        let log = temp_path("replacement-log");
        let config_path = temp_path("replacement-config");
        let target = temp_path("replacement-target");
        fs::write(&log, []).expect("empty log");
        write_config(
            &target,
            1,
            Checkpoint {
                count: 0,
                tail: [0x11; 32],
            },
        );
        symlink(&target, &config_path).expect("replace config path with symlink");
        let mut poller = WatchPoller::new(8).expect("bounded poller");
        let sample = poller.poll(&log, &config_path, 0).expect("status poll");
        assert_eq!(sample.status, WatchStatus::CheckpointUnmatched);
        assert_eq!(sample.expected_count, Some(0));
        assert_eq!(sample.verified_count, None);
        fs::remove_file(&config_path).expect("remove symlink");
        fs::remove_file(&target).expect("remove target");
        fs::remove_file(&log).expect("remove log");
    }

    #[cfg(unix)]
    // REQ: OA-AUDIT-012
    #[test]
    fn audit_watch_accepts_symlink_to_valid_unsealed_regular_checkpoint() {
        use std::os::unix::fs::symlink;

        let log = temp_path("symlink-valid-log");
        let config_path = temp_path("symlink-valid-config");
        let target = temp_path("symlink-valid-target");
        fs::write(&log, b"").expect("empty log");
        write_config(&target, 1, genesis());
        symlink(&target, &config_path).expect("symlink to checkpoint");
        let mut poller = WatchPoller::new(8).expect("bounded poller");
        let sample = poller.poll(&log, &config_path, 0).expect("status poll");
        assert_eq!(sample.status, WatchStatus::Valid);
        assert_eq!(sample.expected_count, Some(0));
        assert_eq!(sample.verified_count, Some(0));
        assert_eq!(
            sample
                .alarms
                .iter()
                .filter(|alarm| alarm.state == AlarmState::Active)
                .count(),
            0
        );
        fs::remove_file(&config_path).expect("remove symlink");
        fs::remove_file(&target).expect("remove target");
        fs::remove_file(&log).expect("remove log");
    }

    fn append_stray_byte(log: &Path) {
        use std::io::Write;
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(log)
            .expect("open log");
        file.write_all(b"x").expect("append one byte");
    }

    fn chain_alarm_state(snapshot: &WatchSnapshot) -> Option<AlarmState> {
        snapshot.alarms.first().map(|alarm| alarm.state)
    }

    // REQ: OA-AUDIT-013
    #[test]
    fn a_partial_trailing_record_that_lasts_three_polls_raises_the_chain_alarm() {
        let log = temp_path("lasting-partial-log");
        let config_path = temp_path("lasting-partial-config");
        fs::write(&log, b"").expect("empty log");
        let one = append_synthetic_event(&log, genesis());
        write_config(&config_path, 1, one);
        append_stray_byte(&log);
        let mut poller = WatchPoller::new(8).expect("bounded poller");
        let first = poller.poll(&log, &config_path, 0).expect("first poll");
        let second = poller.poll(&log, &config_path, 1).expect("second poll");
        // Two polls are a race with an append, as before: pending, no alarm.
        for snapshot in [&first, &second] {
            assert_eq!(snapshot.status, WatchStatus::IncompleteRecord);
            assert_eq!(chain_alarm_state(snapshot), Some(AlarmState::Empty));
            assert!(snapshot.transitions.iter().all(Option::is_none));
        }
        // The third poll in a row raises the alarm a chain break raises.
        let third = poller.poll(&log, &config_path, 2).expect("third poll");
        assert_eq!(third.status, WatchStatus::IncompleteRecord);
        assert_eq!(chain_alarm_state(&third), Some(AlarmState::Active));
        let raised = third
            .transitions
            .first()
            .copied()
            .flatten()
            .expect("raised");
        assert!(raised.raised);
        assert_eq!(raised.reason_code, REASON_CHAIN_BROKEN);
        assert_eq!(raised.severity, AlarmSeverity::Critical);
        assert_eq!(third.verified_count, None);
        // It stays up while the byte stays, and no other alarm is raised for it.
        let fourth = poller.poll(&log, &config_path, 3).expect("fourth poll");
        assert_eq!(chain_alarm_state(&fourth), Some(AlarmState::Active));
        assert!(fourth.transitions.iter().all(Option::is_none));
        assert_eq!(
            fourth
                .alarms
                .iter()
                .filter(|alarm| alarm.state == AlarmState::Active)
                .count(),
            1
        );
        // Taking the byte away is a fresh exact verification and clears it.
        let bytes = fs::read(&log).expect("read log");
        fs::write(
            &log,
            bytes.get(..bytes.len() - 1).expect("without the byte"),
        )
        .expect("restore log");
        let recovered = poller.poll(&log, &config_path, 4).expect("recovered poll");
        assert_eq!(recovered.status, WatchStatus::Valid);
        assert_eq!(chain_alarm_state(&recovered), Some(AlarmState::Empty));
        assert!(recovered
            .transitions
            .first()
            .copied()
            .flatten()
            .is_some_and(|event| !event.raised));
        fs::remove_file(&config_path).expect("remove config");
        fs::remove_file(&log).expect("remove log");
    }

    // REQ: OA-AUDIT-013
    #[test]
    fn a_truncated_log_with_one_added_byte_raises_the_alarm_too() {
        let log = temp_path("truncate-and-pad-log");
        let config_path = temp_path("truncate-and-pad-config");
        fs::write(&log, b"").expect("empty log");
        let one = append_synthetic_event(&log, genesis());
        let two = append_synthetic_event(&log, one);
        write_config(&config_path, 1, two);
        // Cut the last record off, leave a stray byte after the first.
        let bytes = fs::read(&log).expect("read log");
        let record_len = bytes.len() / 2;
        fs::write(&log, bytes.get(..record_len).expect("first record")).expect("truncate");
        append_stray_byte(&log);
        let mut poller = WatchPoller::new(8).expect("bounded poller");
        for at in 0..2 {
            let snapshot = poller.poll(&log, &config_path, at).expect("poll");
            assert_eq!(snapshot.status, WatchStatus::IncompleteRecord);
            assert_eq!(chain_alarm_state(&snapshot), Some(AlarmState::Empty));
        }
        let third = poller.poll(&log, &config_path, 2).expect("third poll");
        assert_eq!(chain_alarm_state(&third), Some(AlarmState::Active));
        assert!(!third.checkpoint_diverged);
        fs::remove_file(&config_path).expect("remove config");
        fs::remove_file(&log).expect("remove log");
    }

    // REQ: OA-AUDIT-013
    #[test]
    fn the_polls_of_a_partial_record_must_be_consecutive() {
        let log = temp_path("consecutive-partial-log");
        let config_path = temp_path("consecutive-partial-config");
        fs::write(&log, b"").expect("empty log");
        let one = append_synthetic_event(&log, genesis());
        write_config(&config_path, 1, one);
        let clean = fs::read(&log).expect("read log");
        let mut poller = WatchPoller::new(8).expect("bounded poller");
        let mut at = 0;
        // Two polls mid-append, one clean, then two more: never three in a row.
        for padded in [true, true, false, true, true, false, true, true] {
            fs::write(&log, &clean).expect("clean log");
            if padded {
                append_stray_byte(&log);
            }
            let snapshot = poller.poll(&log, &config_path, at).expect("poll");
            at += 1;
            assert_eq!(
                snapshot.status,
                if padded {
                    WatchStatus::IncompleteRecord
                } else {
                    WatchStatus::Valid
                }
            );
            assert_eq!(
                chain_alarm_state(&snapshot),
                Some(AlarmState::Empty),
                "poll {at}"
            );
        }
        fs::remove_file(&config_path).expect("remove config");
        fs::remove_file(&log).expect("remove log");
    }
}
