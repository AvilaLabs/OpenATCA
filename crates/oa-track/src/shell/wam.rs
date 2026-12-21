//! CAT020 and CAT019 blocks to the tracker's measurements and a feed state: the shell half.
//! Decodes the bytes with `oa-asterix` ([`decode_block_at`]) and hands each record's decoded
//! fields to the core's [`report_to_measurement_counted`] and [`status_to_health`]. Everything
//! else (the system table, the unit conversions, the refusals and their counts) is in
//! `core::wam` and is re-exported here, so `oa_track::wam` has the whole interface.
//!
//! A block the decoder refuses is counted with the decoder's error and contributes nothing: the
//! records read before the refusal inside that block are taken back. A refused CAT019 or CAT020
//! block whose length is sound loses only itself, and reading goes on with the next; when its first
//! record names a system of the table the loss counts against that system and its feed. Any other
//! refused block ends the pass.
//!
//! # Feed state (OA-TRK-474)
//!
//! A multilateration system has a feed state from its CAT019 messages, as a radar has one from
//! its north markers: liveness comes from the status messages, never from the reports, so a
//! system over empty sky stays up.
//!
//! * Unseen: no record of the system has been received.
//! * Lost: more than [`WAM_LOSS_PERIODS`] status periods since its last admitted status message,
//!   or its last stated health is down (NOGO).
//! * Degraded: its last stated health is degraded (NOGO 1, overload, invalid time source, failed
//!   test target); or last judged window of its reports (10 s, at least 10 reports) refused more
//!   than half (field monitor and test target reports, normal traffic, are not judged); or it has
//!   delivered records and no status message has been admitted yet.
//! * Up: otherwise.
//!
//! The feed state of the sensor [`WAM_SENSOR`] (every system's reports share it) is that of the
//! systems seen: lost when every one is lost, degraded when any is lost or degraded, else up.
//!
//! The reports of a system whose last stated health is NOGO 2 are refused; those of a system lost
//! by silence are still admitted, and its feed state says it is lost. A status message older than
//! the newest applied for the system changes nothing.
//!
//! # Warnings
//!
//! The I020/030 codes for a multipath reply, a phantom SSR plot and a duplicated or illegal
//! address are counted per system over every report of it ([`WamFeeds::warnings`]); they refuse
//! nothing.

use oa_asterix::{decode_block_at, raw_to_e7, AsterixError, Block};
use oa_track_core::source_contract::{FeedRule, FeedTracker, SourceCounts, SourceFeed};

use crate::core::types::Measurement;

pub use crate::core::wam::{
    count_lost_block, report_to_measurement_counted, status_health, status_to_health, Health,
    ReportContext, StatusBits, StatusFields, WamCounts, WamError, WamFields, WamSystem, WamSystems,
    MAX_SIGMA_M, MAX_WAM_SYSTEMS, MIN_SIGMA_M, R_AFTER_RECEIPT, R_BAD_STATUS, R_GHOST_TARGET,
    R_MALFORMED_BLOCK, R_MISSING_ADDRESS, R_MISSING_POSITION, R_MISSING_TIME, R_OUTSIDE_WINDOW,
    R_OUT_OF_RANGE, R_REFERENCE_TARGET, R_SIMULATED_TARGET, R_STALE_STATUS, R_SYSTEM_NOGO,
    R_UNKNOWN_SOURCE, WAM_ALT_QUANT_FT, WAM_LOSS_PERIODS, WAM_REASONS, WAM_REFUSAL_NAMES,
    WAM_SENSOR,
};

/// I020/030 code: multipath reply.
const W_MULTIPATH: u8 = 1;
/// I020/030 code: phantom SSR plot.
const W_PHANTOM: u8 = 10;
/// I020/030 code: duplicated or illegal Mode S aircraft address.
const W_ILLEGAL_ADDRESS: u8 = 16;

/// The warnings a system has reported. Plain data (A1); A7.2: cold struct.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WamWarnings {
    pub multipath: u64,
    pub phantom: u64,
    pub illegal_address: u64,
}

/// How a window of reports is judged for the degraded state: 10 s windows, at least 10 reports,
/// more than half refused. Ours: no standard sets them (the figures of `ADSB_FEED_RULE`). The
/// loss time is unused (a system is lost by its status messages, not by its reports).
pub const WAM_REPORT_RULE: FeedRule = FeedRule {
    loss_ns: i64::MAX,
    window_ns: 10_000_000_000,
    degraded_percent: 50,
    min_window: 10,
};

/// What one call did: the record counts (readable as fields of this value) and the blocks the
/// decoder could not read. Plain data (A1); A7.2: cold struct.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WamBlockCounts {
    pub record: WamCounts,
    /// Blocks the decoder refused.
    pub malformed_blocks: u64,
    /// Octets not read: those of each refused block, and after one that ends the pass, those to
    /// the end of the input.
    pub malformed_bytes_unread: u64,
    /// The decoder's error for the first of them.
    pub malformed: Option<AsterixError>,
    /// Records of blocks of other categories: counted, not read.
    pub other_category_records: u64,
}

impl core::ops::Deref for WamBlockCounts {
    type Target = WamCounts;

    fn deref(&self) -> &WamCounts {
        &self.record
    }
}

#[derive(Debug, Clone, Copy)]
struct SystemFeed {
    sac: u8,
    sic: u8,
    /// The receipt of the newest admitted status message.
    status_ns: Option<i64>,
    /// The time of applicability of the newest status message applied.
    applicable_ns: Option<i64>,
    /// The health the newest message that stated one gave.
    health: Option<Health>,
    warnings: WamWarnings,
}

/// The feed states of the systems of a table. A7.2: cold struct (one per source).
#[derive(Debug, Clone)]
pub struct WamFeeds {
    rows: Vec<SystemFeed>,
    reports: FeedTracker,
}

impl Default for WamFeeds {
    fn default() -> Self {
        WamFeeds::new()
    }
}

impl WamFeeds {
    /// No system seen.
    pub fn new() -> Self {
        WamFeeds {
            rows: Vec::new(),
            reports: FeedTracker::new(WAM_REPORT_RULE),
        }
    }

    fn row(&mut self, sac: u8, sic: u8) -> usize {
        match self.rows.iter().position(|r| r.sac == sac && r.sic == sic) {
            Some(i) => i,
            None => {
                self.rows.push(SystemFeed {
                    sac,
                    sic,
                    status_ns: None,
                    applicable_ns: None,
                    health: None,
                    warnings: WamWarnings::default(),
                });
                self.rows.len() - 1
            }
        }
    }

    fn find(&self, sac: u8, sic: u8) -> Option<&SystemFeed> {
        self.rows.iter().find(|r| r.sac == sac && r.sic == sic)
    }

    /// The time of applicability of the newest status message applied for system `sac`/`sic`.
    pub fn newest_status(&self, sac: u8, sic: u8) -> Option<i64> {
        self.find(sac, sic).and_then(|r| r.applicable_ns)
    }

    /// Whether the last stated health of system `sac`/`sic` is NOGO 2.
    pub fn is_down(&self, sac: u8, sic: u8) -> bool {
        self.find(sac, sic)
            .is_some_and(|r| r.health == Some(Health::Down))
    }

    /// The warnings system `sac`/`sic` has reported.
    pub fn warnings(&self, sac: u8, sic: u8) -> WamWarnings {
        self.find(sac, sic)
            .map_or_else(WamWarnings::default, |r| r.warnings)
    }

    /// Notes the I020/030 codes of one report of system `sac`/`sic`, which is then seen.
    pub fn note_warnings(&mut self, sac: u8, sic: u8, codes: impl Iterator<Item = u8>) {
        let i = self.row(sac, sic);
        if let Some(r) = self.rows.get_mut(i) {
            for code in codes {
                let n = match code {
                    W_MULTIPATH => &mut r.warnings.multipath,
                    W_PHANTOM => &mut r.warnings.phantom,
                    W_ILLEGAL_ADDRESS => &mut r.warnings.illegal_address,
                    _ => continue,
                };
                *n = n.saturating_add(1);
            }
        }
    }

    /// Notes an admitted status message of system `sac`/`sic` received at `receipt_ns` and
    /// applicable at `applicable_ns` (not older than [`WamFeeds::newest_status`]), with the health
    /// it states (none keeps the last one).
    pub fn note_status(
        &mut self,
        sac: u8,
        sic: u8,
        receipt_ns: i64,
        applicable_ns: i64,
        health: Option<Health>,
    ) {
        let i = self.row(sac, sic);
        if let Some(r) = self.rows.get_mut(i) {
            r.status_ns = Some(r.status_ns.map_or(receipt_ns, |t| t.max(receipt_ns)));
            r.applicable_ns = Some(applicable_ns);
            if health.is_some() {
                r.health = health;
            }
        }
    }

    /// Notes one report of system `sac`/`sic` received at `receipt_ns`, admitted or refused.
    pub fn note_report(&mut self, sac: u8, sic: u8, receipt_ns: i64, admitted: bool) {
        let i = self.row(sac, sic);
        self.reports
            .note(u16::try_from(i).unwrap_or(u16::MAX), receipt_ns, admitted);
    }

    /// The state of system `sac`/`sic` at `now_ns` with status period `period_ns`.
    pub fn system_state(&self, sac: u8, sic: u8, period_ns: i64, now_ns: i64) -> SourceFeed {
        let Some(i) = self.rows.iter().position(|r| r.sac == sac && r.sic == sic) else {
            return SourceFeed::Unseen;
        };
        let Some(r) = self.rows.get(i) else {
            return SourceFeed::Unseen;
        };
        let Some(last) = r.status_ns else {
            // Records have come and no status message was admitted: the system cannot vouch
            // for itself.
            return SourceFeed::Degraded;
        };
        if now_ns.saturating_sub(last) > period_ns.saturating_mul(WAM_LOSS_PERIODS)
            || r.health == Some(Health::Down)
        {
            return SourceFeed::Lost;
        }
        let reports = self
            .reports
            .state(u16::try_from(i).unwrap_or(u16::MAX), now_ns);
        if r.health == Some(Health::Degraded) || reports == SourceFeed::Degraded {
            SourceFeed::Degraded
        } else {
            SourceFeed::Up
        }
    }

    /// The state of the sensor [`WAM_SENSOR`] at `now_ns`: the states of the systems seen in
    /// `systems`, taken together as the module text says.
    pub fn state(&self, systems: &WamSystems, now_ns: i64) -> SourceFeed {
        let (mut seen, mut lost, mut worse) = (0usize, 0usize, false);
        for r in &self.rows {
            let Some(sys) = systems.find(r.sac, r.sic) else {
                continue;
            };
            seen += 1;
            match self.system_state(r.sac, r.sic, sys.status_period_ns, now_ns) {
                SourceFeed::Lost => {
                    lost += 1;
                    worse = true;
                }
                SourceFeed::Degraded => worse = true,
                _ => {}
            }
        }
        match (seen, lost, worse) {
            (0, _, _) => SourceFeed::Unseen,
            (n, l, _) if n == l => SourceFeed::Lost,
            (_, _, true) => SourceFeed::Degraded,
            _ => SourceFeed::Up,
        }
    }
}

fn unread_items(r: &oa_asterix::cat020::Cat020) -> u8 {
    let typed = usize::from(r.cartesian.is_some())
        + usize::from(r.track_number.is_some())
        + usize::from(r.track_status.is_some())
        + usize::from(r.ident.is_some());
    u8::try_from(typed + r.raw.len()).unwrap_or(u8::MAX)
}

fn report_fields(r: &oa_asterix::cat020::Cat020) -> WamFields {
    WamFields {
        sac: r.source.sac,
        sic: r.source.sic,
        time_of_day: r.time_of_day,
        field_monitor: r.descriptor.as_ref().is_some_and(|d| d.field_monitor()),
        test_target: r.descriptor.as_ref().is_some_and(|d| d.test_target()),
        simulated: r.descriptor.as_ref().is_some_and(|d| d.simulated()),
        ghost: r.track_status.as_ref().is_some_and(|t| t.ghost()),
        // The decoder bounds a position to 90 and 180 degrees, so the conversion has a value.
        position_e7: r.position.and_then(|p| {
            Some((
                raw_to_e7(p.lat, oa_asterix::units::CAT020_POS_BITS)?,
                raw_to_e7(p.lon, oa_asterix::units::CAT020_POS_BITS)?,
            ))
        }),
        mode_a: r.mode3a.map(|m| crate::core::cat048::ModeAField {
            not_validated: m.not_validated,
            garbled: m.garbled,
            code: m.code,
        }),
        flight_level: r
            .flight_level
            .map(|l| crate::core::cat048::FlightLevelField {
                not_validated: l.not_validated,
                garbled: l.garbled,
                raw: l.raw,
            }),
        geometric_height: r.geometric_height,
        address: r.address,
        sigma_xy: r
            .accuracy
            .and_then(|a| a.sdp)
            .map(|s| (s.sigma_x, s.sigma_y)),
        skipped_items: unread_items(r),
    }
}

fn status_fields(r: &oa_asterix::cat019::Cat019) -> StatusFields {
    StatusFields {
        sac: r.source.sac,
        sic: r.source.sic,
        message_type: r.message_type,
        time_of_day: r.time_of_day,
        status: r.status.map(|s| StatusBits {
            nogo: s.nogo,
            overload: s.overload,
            time_invalid: s.time_invalid,
            test_target_failure: s.test_target_failure,
        }),
        skipped_items: u8::try_from(r.raw.len()).unwrap_or(u8::MAX),
    }
}

/// The CAT019 or CAT020 block at the start of `bytes` and what follows it, when its length holds
/// at least the block's header and no more than what is left.
fn sound_block(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let [19 | 20, hi, lo, ..] = *bytes else {
        return None;
    };
    let len = usize::from(u16::from_be_bytes([hi, lo]));
    (len >= 3 && len <= bytes.len()).then(|| bytes.split_at(len))
}

/// The SAC and SIC of the first record of a CAT019 or CAT020 block: its first item (FRN 1),
/// after the FSPEC.
fn block_system(block: &[u8]) -> Option<(u8, u8)> {
    let record = block.get(3..)?;
    if record.first()? & 0x80 == 0 {
        return None;
    }
    let fspec = record.iter().position(|b| b & 1 == 0)? + 1;
    match record.get(fspec..)? {
        [sac, sic, ..] => Some((*sac, *sic)),
        _ => None,
    }
}

/// Decodes the CAT020 and CAT019 blocks in `bytes` (any number, back to back, received at
/// `receipt_ns`) into `out`, in order, and returns what happened (see [`WamBlockCounts`]). Every
/// record is counted under its sensor in `per` ([`WAM_SENSOR`], or `NO_SENSOR` for a system not
/// in the table) and noted in `feeds`: a report admitted or refused, a status message admitted
/// (a refused one is not noted, so a system that sends only bad status goes quiet). The records of
/// a refused block are taken back from the counts, `per` and `feeds`. A block of another
/// category is counted and skipped.
pub fn wam_to_measurements_counted(
    bytes: &[u8],
    systems: &WamSystems,
    receipt_ns: i64,
    win: &crate::core::cat048::SessionWindow,
    out: &mut Vec<Measurement>,
    per: &mut SourceCounts,
    feeds: &mut WamFeeds,
) -> WamBlockCounts {
    let mut c = WamBlockCounts::default();
    let mut rest = bytes;
    while !rest.is_empty() {
        let at = bytes.len() - rest.len();
        let (before, per_before, feeds_before, out_before) =
            (c.record, per.clone(), feeds.clone(), out.len());
        let used = match decode_block_at(rest, at) {
            Ok((Block::Cat020(records), used)) => {
                for r in &records {
                    let f = report_fields(r);
                    let at = ReportContext {
                        receipt_ns,
                        system_down: feeds.is_down(f.sac, f.sic),
                    };
                    let reference = c.record.refused.get(R_REFERENCE_TARGET).copied();
                    let m = report_to_measurement_counted(&f, systems, win, at, &mut c.record, per);
                    if systems.find(f.sac, f.sic).is_some() {
                        feeds.note_warnings(f.sac, f.sic, r.warning_codes());
                        // A reference target is normal traffic, not judged.
                        if c.record.refused.get(R_REFERENCE_TARGET).copied() == reference {
                            feeds.note_report(f.sac, f.sic, receipt_ns, m.is_some());
                        }
                    }
                    out.extend(m);
                }
                used
            }
            Ok((Block::Cat019(records), used)) => {
                for r in &records {
                    let f = status_fields(r);
                    let newest = feeds.newest_status(f.sac, f.sic);
                    if let Some((applicable, health)) =
                        status_to_health(&f, systems, win, receipt_ns, newest, &mut c.record, per)
                    {
                        feeds.note_status(f.sac, f.sic, receipt_ns, applicable, health);
                    }
                }
                used
            }
            Ok((other, used)) => {
                c.other_category_records += match other {
                    Block::Cat021(v) => v.len() as u64,
                    Block::Cat034(v) => v.len() as u64,
                    Block::Cat048(v) => v.len() as u64,
                    Block::Cat062(v) => v.len() as u64,
                    Block::Cat019(_) | Block::Cat020(_) => 0,
                };
                used
            }
            Err(e) => {
                // Nothing of a refused block counts: take back its records.
                c.record = before;
                *per = per_before;
                *feeds = feeds_before;
                out.truncate(out_before);
                c.malformed_blocks += 1;
                c.malformed.get_or_insert(e);
                // The block alone is lost when it is one of this source's and its length is sound.
                let Some((block, after)) = sound_block(rest) else {
                    c.malformed_bytes_unread += rest.len() as u64;
                    break;
                };
                c.malformed_bytes_unread += block.len() as u64;
                if let Some((sac, sic)) = block_system(block) {
                    if systems.find(sac, sic).is_some() {
                        count_lost_block(systems, sac, sic, &mut c.record, per);
                        feeds.note_report(sac, sic, receipt_ns, false);
                    }
                }
                rest = after;
                continue;
            }
        };
        // A decoded block is at least its three header octets, so this always advances.
        rest = rest.get(used..).unwrap_or(&[]);
    }
    c
}
