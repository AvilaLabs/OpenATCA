//! Radar fusion in the regional session (R4, OA-REG-098). Shell (B1, B3, B7).
//!
//! The session's tracker is replaced, for a run that names a radar site table, by the network
//! fusion of `oa_track::fusion`: ADS-B reports and the plots of the radar rows go into one
//! tracker at the measurement level, so a fused aircraft is one track under its address and a
//! radar-only aircraft is one track under a radar key (above every address). This module holds
//! the fusion, decodes the radar rows with the one CAT048 decoder (`oa_track::cat048`) and builds
//! the registration notices. With no site table nothing here exists and the session is what it
//! was.
//!
//! # Sensor profile `MSSR_EUROCONTROL_1997`
//!
//! A site table carries no errors, so every site gets one profile. Source of each value:
//!
//! - range sigma 70 m and azimuth sigma 0.08 degree, one sigma: published. The EUROCONTROL 1997
//!   MSSR standard (SUR.ET1.ST01.1000-STD-01-01) as quoted by NLR-CR-2004-472 section 7.1 Table 4,
//!   the same row `oa_sensorsim::profile::MSSR_EUROCONTROL_1997` cites; also the values of the
//!   offline cards of `tools/oa-ppb`, so the session and the cards judge with the same numbers.
//! - altitude quantum 100 ft: published, Mode C resolution (NLR-CR-2004-472 section 3).
//! - range quantum 1/256 NM: the I048/040 count of the CAT048 record, exact.
//! - scan period: the site table's own.
//!
//! Not found: published accuracy figures per radar class (terminal ASR-9/ASR-11 against
//! long-range ARSR-4/CARSR) from a public FAA or manufacturer document were not available to
//! this work, so no per-class split is made and the single MSSR row stands for every class.
//! Next step: when such figures are cited, add a class column to the site table and one profile
//! per class here.

mod bytes;

use crate::adsb_check::ClockSays;
use crate::primary_paths::Targets;
use oa_display::core::safety::FeedStatus;
use oa_scope_replay::adapt::registration_notice;
use oa_track::applied::TrackChange;
use oa_track::cat048::{cat048_to_plots, SensorPlot, SessionWindow};
use oa_track::fusion::{
    fusion_adoptions, fusion_adsb, fusion_adsb_unaccounted, fusion_advance_with_ground,
    fusion_applied, fusion_check_events, fusion_check_events_lost, fusion_clear_adoptions,
    fusion_clear_applied, fusion_clear_check_events, fusion_clear_untaken, fusion_config,
    fusion_enable_applied, fusion_enable_check_events, fusion_enable_primary_handoff,
    fusion_last_adsb_ns, fusion_last_plot_ns, fusion_network_owned_bytes, fusion_new_network,
    fusion_plots_for_sensor, fusion_plots_unaccounted, fusion_registration, fusion_set_addr_adopt,
    fusion_set_apply_drill, fusion_stats, fusion_tracker, fusion_tracker_config,
    fusion_tracker_log_clear, fusion_untaken_lost, fusion_untaken_mut, AdoptRecord, CheckEvent,
    Fusion, FusionConfig,
};
use oa_track::radar::RadarSite;
use oa_track::{Measurement, TrackOutput, Tracker, TrackerConfig};

use crate::radar_input::{RadarRow, RadarSites, CAT048_RANGE_QUANTUM_M, RADAR_TIME_WINDOW_NS};

/// Name of the session's sensor profile.
pub const PROFILE_NAME: &str = "MSSR_EUROCONTROL_1997";
/// Random range error, one sigma, metres (see the module text for the source).
pub const SIGMA_RANGE_M: f64 = 70.0;
/// Random azimuth error, one sigma, degrees.
pub const SIGMA_AZ_DEG: f64 = 0.08;
/// Mode C altitude resolution, feet.
pub const ALT_QUANTUM_FT: u16 = 100;

/// One second, the fusion's bucket, nanoseconds.
const BUCKET_NS: i64 = 1_000_000_000;

/// A source is shown as losing reports when at least [`LOSS_MIN_LOST`] of those it gave in the
/// window were not used, and they are more than this share of them (OA-REG-098).
pub const LOSS_SHARE_PERCENT: u64 = 5;
/// The fewest lost reports on which that share is judged.
pub const LOSS_MIN_LOST: u64 = 5;
/// A source with few reports is shown too: this many in the window, and more than half of them lost.
pub const LOSS_SPARSE_MIN_REPORTS: u64 = 3;
/// A source is shown too when at least this many of its reports in the window were superseded, and
/// they are more than half of them: what it sends is always passed by newer reports.
pub const LOSS_MIN_SUPERSEDED: u64 = 5;
/// The window is the last whole span of this length and the one now running, so 15 to 30 s; two
/// scans of a 12 s radar fit in it.
const LOSS_HALF_NS: i64 = 15 * BUCKET_NS;
/// A source that has been shown stays shown until this long, a whole window, without the condition.
const LOSS_HOLD_NS: i64 = 2 * LOSS_HALF_NS;
/// A radar is shown with a clock mismatch when every plot it gave in the window, at least
/// [`CLOCK_MIN_PLOTS`], states a time more than this before its receipt. GUESS: an ordinary plot takes
/// 0.3 to 2.5 s to arrive, and no public source states a bound.
pub const CLOCK_LEAST_AGE_MS: u32 = 3_000;
/// The fewest plots on which that is judged.
pub const CLOCK_MIN_PLOTS: u32 = 5;
/// Advances in a row that left reports waiting for work after which the backlog is shown.
pub const BACKLOG_MIN_ADVANCES: u64 = 5;
/// The name of the backlog's feed line.
const BACKLOG_NAME: [u8; 8] = *b"BACKLOG\0";
/// The name of the ADS-B reports' feed line.
const ADSB_NAME: [u8; 8] = *b"ADSB\0\0\0\0";
/// This long after the session's first frame a source is not blamed for reports timed before it, which
/// may come too late to be used: they were on their way when the session began.
const START_NS: i64 = 30 * BUCKET_NS;

/// Settings of a run's radar fusion. Plain data (A1); A7.2: cold struct (one per session).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RadarFusionOptions {
    /// Estimate and apply radar registration. Off unless the run asks (OA-TRK-445 records why it
    /// is not on by default), and the registration notices are drawn only when it is on.
    pub registration: bool,
    /// Look for paths in the primary returns no track took (OA-TRK-492). Off unless the run
    /// asks; off, nothing is reserved and nothing differs.
    pub primary_paths: bool,
}

impl RadarFusionOptions {
    /// Radar fusion with registration as given and no primary paths.
    pub const fn new(registration: bool) -> Self {
        Self {
            registration,
            primary_paths: false,
        }
    }

    pub const fn with_primary_paths(self, primary_paths: bool) -> Self {
        Self {
            primary_paths,
            ..self
        }
    }

    /// The setting byte of the input log's record: 0 or 1 as it was before primary paths.
    pub(crate) fn to_byte(self) -> u8 {
        u8::from(self.registration) | (u8::from(self.primary_paths) << 1)
    }

    pub(crate) fn from_byte(byte: u8) -> Option<Self> {
        (byte <= 3).then(|| Self::new(byte & 1 != 0).with_primary_paths(byte & 2 != 0))
    }

    /// The options as the evidence of a log record says them.
    pub(crate) fn words(self) -> String {
        let registration = if self.registration { "on" } else { "off" };
        let paths = if self.primary_paths {
            " primary paths on"
        } else {
            ""
        };
        format!("registration {registration}{paths}")
    }
}

/// The radar flags of a command line. A7.2: cold, at start.
#[derive(Debug, Default)]
pub struct RadarFlags {
    fusion: bool,
    registration: bool,
    primary_paths: bool,
}

impl RadarFlags {
    /// Takes `flag`, once: false for another flag and for one already taken.
    pub fn take(&mut self, flag: &str) -> bool {
        let set = match flag {
            "--radar-fusion" => &mut self.fusion,
            // Estimate and apply radar registration, and draw its notices. Off unless given.
            "--radar-registration" => &mut self.registration,
            "--primary-paths" => &mut self.primary_paths,
            _ => return false,
        };
        !std::mem::replace(set, true)
    }

    /// The options the flags ask for; an error when one needs `--radar-fusion`.
    pub fn options(&self) -> Result<Option<RadarFusionOptions>, &'static str> {
        if !self.fusion && self.registration {
            return Err("--radar-registration needs --radar-fusion");
        }
        if !self.fusion && self.primary_paths {
            return Err("--primary-paths needs --radar-fusion");
        }
        let options = RadarFusionOptions::new(self.registration);
        Ok(self
            .fusion
            .then(|| options.with_primary_paths(self.primary_paths)))
    }
}

/// What a run's offered radar rows did. Plain data (A1); A7.2: cold struct.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OfferCounts {
    /// Plots given to the fusion.
    pub plots: u64,
    /// Rows that gave no plot (service messages, refused or unknown sources, a plot timed after
    /// its own receipt).
    pub not_plots: u64,
}

/// What the fusion took in and did not account for since the last read (OA-DSP-146): the reports
/// of each kind offered, those that ended in no counted disposition, and those the drill dropped.
/// Plain data (A1); A7.2: cold struct.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LedgerStep {
    pub adsb_offered: u64,
    pub plots_offered: u64,
    pub adsb_unexplained: u64,
    pub plots_unexplained: u64,
    pub plots_applied: u64,
    pub drill_dropped: u64,
}

/// A feed line that stays for a while after its condition last held. Plain data (A1); A7.2: cold
/// struct.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Shown {
    /// The last frame at which the condition held.
    held_ns: Option<i64>,
    on: bool,
}

impl Shown {
    fn judge(&mut self, condition: bool, now_ns: i64) {
        if condition {
            self.held_ns = Some(now_ns);
        }
        self.on = self
            .held_ns
            .is_some_and(|held| now_ns.saturating_sub(held) < LOSS_HOLD_NS);
    }
}

/// One source's reports offered, lost and superseded: the totals as last read, the span now running
/// and the one before it. Plain data (A1); A7.2: cold struct.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct LossSource {
    /// A radar's rows refused for their record's time before the fusion was given them: offered
    /// and lost.
    refused: u64,
    seen: [u64; 3],
    now: [u32; 3],
    before: [u32; 3],
    line: Shown,
    /// Its reports timed before the session's first frame, and how many of those lost or superseded in
    /// the first [`START_NS`] they may be.
    early: u64,
    excused: u64,
}

impl LossSource {
    /// The totals `[offered, lost, superseded]` without the reports timed before the session began;
    /// `starting` in the first [`START_NS`] of it.
    fn without_early(&mut self, [offered, lost, superseded]: [u64; 3], starting: bool) -> [u64; 3] {
        if starting {
            self.excused = self.early.min(lost.saturating_add(superseded));
        }
        let of_lost = self.excused.min(lost);
        [
            offered.saturating_sub(self.early),
            lost - of_lost,
            superseded.saturating_sub(self.excused - of_lost),
        ]
    }

    /// Takes the source's totals `[offered, lost, superseded]` as they are now, and judges at
    /// `now_ns`.
    fn take(&mut self, total: [u64; 3], now_ns: i64) {
        let [offered, lost, superseded] = total;
        let total = [
            offered.saturating_add(self.refused),
            lost.saturating_add(self.refused),
            superseded,
        ];
        for ((now, seen), total) in self.now.iter_mut().zip(&mut self.seen).zip(total) {
            let new = total.saturating_sub(*seen);
            *now = now.saturating_add(u32::try_from(new).unwrap_or(u32::MAX));
            *seen = total;
        }
        self.line.judge(self.condition(), now_ns);
    }

    /// Whether the window's reports are being lost, or always passed by newer ones.
    fn condition(&self) -> bool {
        let mut window = [0u64; 3];
        for ((sum, now), before) in window.iter_mut().zip(self.now).zip(self.before) {
            *sum = u64::from(now) + u64::from(before);
        }
        let [offered, lost, superseded] = window;
        // Wide products: the counts themselves saturate.
        let share = lost >= LOSS_MIN_LOST
            && u128::from(lost) * 100 > u128::from(offered) * u128::from(LOSS_SHARE_PERCENT);
        let sparse =
            offered >= LOSS_SPARSE_MIN_REPORTS && u128::from(lost) * 2 > u128::from(offered);
        let passed = superseded >= LOSS_MIN_SUPERSEDED && superseded * 2 > offered;
        share || sparse || passed
    }
}

/// The plots of one radar in the span now running and the one before it, and the least time any of
/// them took from the time it states to its receipt, milliseconds. Plain data (A1); A7.2: cold
/// struct.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct ClockWatch {
    plots: [u32; 2],
    least_ms: [u32; 2],
    /// Every plot of the window was old when it came.
    old: Shown,
    /// What the position check finds (`crate::adsb_check::AdsbCheck::clock_says`).
    says: ClockSays,
}

impl ClockWatch {
    fn note(&mut self, age_ns: i64) {
        let age_ms = u32::try_from(age_ns.max(0) / 1_000_000).unwrap_or(u32::MAX);
        let ([plots, _], [least, _]) = (&mut self.plots, &mut self.least_ms);
        *least = if *plots == 0 {
            age_ms
        } else {
            age_ms.min(*least)
        };
        *plots = plots.saturating_add(1);
    }

    /// Begins a new span.
    fn turn(&mut self) {
        let ([plots, _], [least, _]) = (self.plots, self.least_ms);
        (self.plots, self.least_ms) = ([0, plots], [0, least]);
    }

    /// The plots of the window.
    fn given(&self) -> u32 {
        self.plots.iter().fold(0, |sum, n| sum.saturating_add(*n))
    }

    /// Judges the window at `now_ns`: whether not one of its plots arrived in ordinary time.
    fn judge(&mut self, now_ns: i64) {
        let old = self
            .plots
            .iter()
            .zip(self.least_ms)
            .all(|(&plots, least)| plots == 0 || least > CLOCK_LEAST_AGE_MS);
        self.old
            .judge(self.given() >= CLOCK_MIN_PLOTS && old, now_ns);
    }

    /// Whether the clock line is up. The positions decide where they can: plots that lie right and are
    /// old are late, and the clock is not wrong. Where they cannot, plots that are all old show it. A
    /// radar that sends nothing has none: it is lost, or sees no one.
    fn shown(&self) -> bool {
        self.given() > 0
            && match self.says {
                ClockSays::Slow => true,
                ClockSays::Right => false,
                ClockSays::CannotTell => self.old.on,
            }
    }
}

/// The lost share of every source (OA-REG-098): ADS-B first, then the radars in the order of the
/// site table. Made at start.
struct LossWatch {
    sources: Vec<LossSource>,
    /// The radars' clocks, in the order of the site table.
    clocks: Vec<ClockWatch>,
    /// The ADS-B reports state times later than their positions
    /// (`crate::adsb_check::AdsbCheck::adsb_is_late`).
    adsb_late: bool,
    /// Reports wait for work advance after advance.
    backlog: Shown,
    since_ns: i64,
    /// The first and the newest frame.
    started_ns: Option<i64>,
    now_ns: i64,
}

impl LossWatch {
    /// Whether the session is within [`START_NS`] of its first frame, or before it.
    fn starting(&self) -> bool {
        self.started_ns
            .is_none_or(|start| self.now_ns.saturating_sub(start) < START_NS)
    }

    /// Whether a report timed at `t_ns` that comes now is one from before the session.
    fn is_early(&self, t_ns: i64) -> bool {
        self.starting() && self.started_ns.is_none_or(|start| t_ns < start)
    }
}

/// The kinds of line about the sources, each with its own words, in the order they are shown: what the
/// picture is missing, what is wrong in it, what is still to come.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceLine {
    /// Losing reports.
    Losing,
    /// A wrong clock.
    Clock,
    /// Reports wait for work.
    Backlog,
}

impl SourceLine {
    pub const ALL: [SourceLine; 3] = [SourceLine::Losing, SourceLine::Clock, SourceLine::Backlog];
}

/// The callsign of an ADS-B report given to the fusion and not yet applied, `None` for a report
/// without one. A7.2: 32 bytes, at most one for each report of a frame.
#[derive(Clone, Copy, Debug)]
pub(crate) struct OfferedCallsign {
    pub(crate) address: u32,
    pub(crate) source_ns: i64,
    /// Degrees times 1e7, as the report gave them: they tell it from another of the same time.
    pub(crate) lat_lon_e7: (i32, i32),
    pub(crate) callsign: Option<[u8; 8]>,
    /// Set as the frame's record of what was applied is read; not part of the session's state.
    pub(crate) applied: bool,
}

/// Reports of one address and time that do not all say one callsign, and the position of the one
/// the fusion applied, when its record has it. A7.2: 32 bytes, kept from frame to frame.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SameTime {
    pub(crate) address: u32,
    pub(crate) source_ns: i64,
    pub(crate) applied_e7: Option<(i32, i32)>,
}

/// The fusion and what it needs to read radar rows. A7.2: cold struct (one per session).
pub struct SessionRadar {
    losses: LossWatch,
    /// The ledger as last read, so a read gives what is new.
    ledger_seen: LedgerStep,
    fusion: Fusion,
    sites: RadarSites,
    options: RadarFusionOptions,
    counts: OfferCounts,
    sites_sha256: [u8; 32],
    /// The session's per-frame list of radar tracks with an altitude, kept between frames.
    pub(crate) altitude_scratch: Vec<(u32, i64, i32)>,
    /// What the ADS-B reports queued since the last frame say the aircraft is called, in the order
    /// they were given: the fusion applies them at the frame, and what is applied is read then.
    pub(crate) offered: Vec<OfferedCallsign>,
    /// Room for a frame's reading of `offered`: the tracks whose filter began in it, by address
    /// and time, and the reports that say two things at one time.
    pub(crate) begun: Vec<(u32, i64)>,
    pub(crate) same_time: Vec<SameTime>,
    /// The paths in the primary returns, with `--primary-paths`.
    targets: Option<Box<Targets>>,
    /// Notices a test puts where the registration state would have raised them.
    #[cfg(test)]
    pub(crate) test_notices: Vec<FeedStatus>,
    /// The times of the reports and plots the fusion applied, in the order it applied them.
    #[cfg(test)]
    pub(crate) test_applied: Vec<i64>,
}

/// The name of a line that counts `more` of a `kind` not named: `+3 SRC` after named ones,
/// `3 SRCS` alone (`RAD` for radars lost).
pub(crate) fn count_name(after_named: bool, more: usize, kind: &str) -> [u8; 8] {
    let text = if after_named {
        format!("+{} {kind}", more.min(999))
    } else {
        format!("{} {kind}S", more.min(999))
    };
    let mut name = [0u8; 8];
    for (to, from) in name.iter_mut().zip(text.bytes()) {
        *to = from;
    }
    name
}

/// The site as the session's profile has it: the sensor profile's errors, range quantum and
/// altitude quantum in place of the site's own, its position, period and sensor number kept. A capture's fitted
/// sites run through this are what a session would be given for the same radars.
pub fn session_site(site: &RadarSite) -> RadarSite {
    RadarSite {
        sigma_range_m: SIGMA_RANGE_M,
        sigma_az_deg: SIGMA_AZ_DEG,
        range_quantum_m: CAT048_RANGE_QUANTUM_M,
        alt_quantum_ft: ALT_QUANTUM_FT,
        ..*site
    }
}

/// The fusion settings of a session over `list` on the tracker settings `base`: the network
/// profile's, the radars-split detector at its default (on) and registration as asked. The one
/// place the session's settings are made, so a measurement tool runs the same ones.
pub fn session_fusion_config(
    base: &TrackerConfig,
    list: &[RadarSite],
    registration: bool,
) -> FusionConfig {
    let mut config = fusion_config(fusion_tracker_config(base, list));
    config.registration = registration;
    config
}

impl SessionRadar {
    /// Builds the network fusion over `sites` on the tracker settings `base` (the session
    /// profile's), with the radars-split detector at its default (on) and Mode S address
    /// adoption on, as the offline cards run it. A table of more sites than the network profile
    /// takes (544) is refused by name.
    pub fn new(
        sites: &RadarSites,
        sites_sha256: [u8; 32],
        base: &TrackerConfig,
        options: RadarFusionOptions,
    ) -> Result<Self, String> {
        let list = sites.fusion_sites();
        if list.len() > oa_track::fusion_params::MAX_NETWORK_RADARS {
            return Err(format!(
                "radar fusion: the site table has {} sites, more than the {} the network profile takes",
                list.len(),
                oa_track::fusion_params::MAX_NETWORK_RADARS
            ));
        }
        let config = session_fusion_config(base, &list, options.registration);
        let mut fusion =
            fusion_new_network(&config, &list).map_err(|e| format!("radar fusion: {e}"))?;
        fusion_set_addr_adopt(&mut fusion, true);
        let targets = options.primary_paths.then(|| {
            fusion_enable_primary_handoff(&mut fusion);
            Box::new(Targets::new(&list))
        });
        Ok(Self {
            targets,
            losses: LossWatch {
                sources: vec![LossSource::default(); sites.rows().len() + 1],
                clocks: vec![ClockWatch::default(); sites.rows().len()],
                adsb_late: false,
                backlog: Shown::default(),
                since_ns: i64::MIN,
                started_ns: None,
                now_ns: i64::MIN,
            },
            ledger_seen: LedgerStep::default(),
            fusion,
            sites: sites.clone(),
            options,
            counts: OfferCounts::default(),
            sites_sha256,
            altitude_scratch: Vec::new(),
            offered: Vec::new(),
            begun: Vec::new(),
            same_time: Vec::new(),
            #[cfg(test)]
            test_notices: Vec::new(),
            #[cfg(test)]
            test_applied: Vec::new(),
        })
    }

    /// The site table the fusion was built over.
    pub(crate) fn sites(&self) -> &RadarSites {
        &self.sites
    }

    /// The SHA-256 of the site table the fusion was built over.
    pub fn sites_sha256(&self) -> [u8; 32] {
        self.sites_sha256
    }

    /// The settings the run was started with.
    pub fn options(&self) -> RadarFusionOptions {
        self.options
    }

    /// Gives one ADS-B measurement to the fusion. True when the report was queued; false when the
    /// fusion refused it (an address out of range, or a full queue that kept the older reports),
    /// by the fusion's own counters. A full queue that took this report in place of an older one
    /// counts as queued: the report is in, and the older one is counted in `pending_displaced`.
    pub fn adsb(&mut self, m: &Measurement) -> bool {
        let lost = |f: &Fusion| {
            let st = fusion_stats(f);
            st.adsb_address_refused + st.pending_refused + st.pending_protected_refused
        };
        let before = lost(&self.fusion);
        self.note_early(0, m.toa_ns);
        fusion_adsb(&mut self.fusion, m);
        lost(&self.fusion) == before
    }

    /// Decodes `rows` and gives their plots to the fusion. A CAT034 row is not a plot; a row the
    /// decoder or the window refuses is counted and gives nothing (R3 counts it per sensor).
    /// `timed` is told each plot that names an aircraft address before the fusion takes it: the
    /// address, the sensor, the plot's time and its row's receipt.
    pub fn offer(&mut self, rows: &[RadarRow], mut timed: impl FnMut(u32, u16, i64, i64)) {
        for row in rows {
            if row.block.first() == Some(&34) {
                self.counts.not_plots += 1;
                continue;
            }
            let (Some(table), Some(radar)) = (
                self.sites.table_of(row.sac),
                self.sites.sensor(row.sac, row.sic),
            ) else {
                self.counts.not_plots += 1;
                continue;
            };
            let Ok(window) = SessionWindow::new(row.receipt_ns, RADAR_TIME_WINDOW_NS) else {
                self.counts.not_plots += 1;
                continue;
            };
            let mut out = [SensorPlot::EMPTY; 1];
            let c = cat048_to_plots(&row.block, table, &window, &mut out);
            match (c.plots, c.records, out.first()) {
                (1, 1, Some(plot)) if plot.plot.time_ns <= row.receipt_ns => {
                    let p = &plot.plot;
                    if p.addr != oa_track_core::types::NO_ADDR {
                        timed(p.addr, plot.sensor, p.time_ns, row.receipt_ns);
                    }
                    if fusion_plots_for_sensor(&mut self.fusion, plot.sensor, &[plot.plot]) {
                        self.counts.plots += 1;
                        let early = self.note_early(radar + 1, plot.plot.time_ns);
                        if let Some(clock) = self.losses.clocks.get_mut(radar).filter(|_| !early) {
                            clock.note(row.receipt_ns.saturating_sub(plot.plot.time_ns));
                        }
                    } else {
                        self.counts.not_plots += 1;
                    }
                }
                _ => {
                    self.counts.not_plots += 1;
                    // Refused for the record's time (too far from the receipt, or after it).
                    let ahead = c.plots == 1
                        && out.first().is_some_and(|p| p.plot.time_ns > row.receipt_ns);
                    // One outside the window is older than it, or wrong by more.
                    let oldest = row.receipt_ns.saturating_sub(RADAR_TIME_WINDOW_NS);
                    if ahead || (c.outside_window > 0 && !self.losses.is_early(oldest)) {
                        self.note_refused(row.sac, row.sic);
                    }
                }
            }
        }
    }

    /// Moves the fusion to the frame at `until_ns`; the rows go to `out`. The fusion applies the
    /// inputs of a one-second bucket when the bucket is complete and runs its tracker to the last
    /// instant before the boundary, so to have the inputs timed in the frame's own second applied
    /// and a row stamped at the frame (the session reads only rows stamped at its frame time) it
    /// is advanced to the end of that second. A report that arrives after its second was processed
    /// is used at its own time while it is no older than the fusion's late bound (OA-TRK-088), so
    /// no delay is added to the picture. Plots timed after their receipt are refused in
    /// [`Self::offer`], so nothing later than the frame is ever applied. `on_ground` is each address
    /// on the ground at the frame and the time of its report: its track is held there.
    pub fn advance(
        &mut self,
        until_ns: i64,
        on_ground: impl Iterator<Item = (u32, i64)>,
        out: &mut TrackOutput,
    ) {
        let end_ns = until_ns.saturating_add(BUCKET_NS);
        fusion_advance_with_ground(&mut self.fusion, end_ns, on_ground, out);
        if let Some(targets) = self.targets.as_mut() {
            targets.step(fusion_untaken_mut(&mut self.fusion));
            fusion_clear_untaken(&mut self.fusion);
        }
        self.watch_losses(until_ns);
    }

    /// Counts a row of the radar `sac`/`sic` that was refused before the fusion was given it.
    fn note_refused(&mut self, sac: u8, sic: u8) {
        let radar = self
            .sites
            .rows()
            .iter()
            .position(|r| r.sac == sac && r.sic == sic);
        if let Some(s) = radar.and_then(|r| self.losses.sources.get_mut(r + 1)) {
            s.refused = s.refused.saturating_add(1);
        }
    }

    /// Counts a report of `source` timed at `t_ns` that is from before the session; whether it is.
    fn note_early(&mut self, source: usize, t_ns: i64) -> bool {
        let early = self.losses.is_early(t_ns);
        if let Some(s) = self.losses.sources.get_mut(source).filter(|_| early) {
            s.early = s.early.saturating_add(1);
        }
        early
    }

    /// Reads each source's totals after the frame's advance.
    fn watch_losses(&mut self, now_ns: i64) {
        let st = fusion_stats(&self.fusion);
        self.losses.started_ns.get_or_insert(now_ns);
        self.losses.now_ns = now_ns;
        let starting = self.losses.starting();
        if self.losses.since_ns == i64::MIN {
            self.losses.since_ns = now_ns;
        } else if now_ns.saturating_sub(self.losses.since_ns) >= LOSS_HALF_NS {
            self.losses.since_ns = now_ns;
            for s in &mut self.losses.sources {
                s.before = std::mem::take(&mut s.now);
            }
            for clock in &mut self.losses.clocks {
                clock.turn();
            }
        }
        for clock in &mut self.losses.clocks {
            clock.judge(now_ns);
        }
        let waits = st.late_waits_run >= BACKLOG_MIN_ADVANCES;
        self.losses.backlog.judge(waits, now_ns);
        // Every way an ADS-B report is left unused that is not the aircraft's own.
        let adsb_lost = [
            st.adsb_late,
            st.adsb_past_window,
            st.adsb_refused_room,
            st.pending_displaced,
            st.pending_refused,
            st.pending_protected_refused,
            st.adsb_scratch_lost,
        ]
        .into_iter()
        .fold(0u64, u64::saturating_add);
        for (i, s) in self.losses.sources.iter_mut().enumerate() {
            let total = match i.checked_sub(1) {
                None => [st.adsb_in, adsb_lost, st.adsb_superseded],
                Some(radar) => [
                    // Copies and repeats are not reports given.
                    st.plots_in_radar
                        .get(radar)
                        .copied()
                        .unwrap_or(0)
                        .saturating_sub(st.plots_duplicate_radar.get(radar).copied().unwrap_or(0)),
                    st.plots_lost_radar.get(radar).copied().unwrap_or(0),
                    st.plots_superseded_radar.get(radar).copied().unwrap_or(0),
                ],
            };
            let total = s.without_early(total, starting);
            s.take(total, now_ns);
        }
    }

    /// Takes what the ADS-B position check has made of the radars' clocks and of the reports' times.
    pub fn note_clocks(&mut self, check: &crate::adsb_check::AdsbCheck) {
        for (radar, clock) in self.losses.clocks.iter_mut().enumerate() {
            clock.says = check.clock_says(radar);
        }
        self.losses.adsb_late = check.adsb_is_late();
    }

    /// The name of source `i` of the losses: ADS-B, then the radars by the site's name.
    fn source_name(&self, i: usize) -> [u8; 8] {
        i.checked_sub(1)
            .map_or(ADSB_NAME, |radar| self.sites.label(radar))
    }

    /// The names on the lines of `kind`, one a source. A source with a wrong clock that is also losing
    /// reports has the line of the loss alone.
    fn names(&self, kind: SourceLine) -> impl Iterator<Item = [u8; 8]> + '_ {
        let sources = (0..self.losses.sources.len()).filter(move |&i| {
            let losing = self.losses.sources.get(i).is_some_and(|s| s.line.on);
            match kind {
                SourceLine::Losing => losing,
                SourceLine::Clock if losing => false,
                SourceLine::Clock => i.checked_sub(1).map_or(self.losses.adsb_late, |radar| {
                    self.losses.clocks.get(radar).is_some_and(ClockWatch::shown)
                }),
                SourceLine::Backlog => false,
            }
        });
        let backlog = kind == SourceLine::Backlog && self.losses.backlog.on;
        sources
            .map(|i| self.source_name(i))
            .chain(backlog.then_some(BACKLOG_NAME))
    }

    /// How many lines of `kind` there are to show ([`Self::push_sources`]).
    pub fn source_count(&self, kind: SourceLine) -> usize {
        self.names(kind).count()
    }

    /// Names the sources of `kind` on at most `lines` feed lines. When they are more than the lines, the
    /// last line counts those not named, all of the one kind.
    pub fn push_sources(&self, out: &mut Vec<FeedStatus>, kind: SourceLine, lines: usize) {
        use oa_display::core::safety::FeedState;
        let count = self.source_count(kind);
        if count == 0 || lines == 0 {
            return;
        }
        let state = match kind {
            SourceLine::Losing | SourceLine::Backlog => FeedState::CoverageLimited,
            SourceLine::Clock => FeedState::ClockMismatch,
        };
        let named = if count <= lines { count } else { lines - 1 };
        out.extend(
            self.names(kind)
                .take(named)
                .map(|name| FeedStatus { name, state }),
        );
        if count > named {
            out.push(FeedStatus {
                name: count_name(named > 0, count - named, "SRC"),
                state,
            });
        }
    }

    /// Shows the first `n` sources as losing reports, for a test of the feed lines.
    #[cfg(test)]
    pub(crate) fn test_losing(&mut self, n: usize) {
        for (i, s) in self.losses.sources.iter_mut().enumerate() {
            s.line.on = i < n;
        }
    }

    /// Shows the first `n` radars with a wrong clock and, with `backlog`, reports that wait, for a test
    /// of the feed lines.
    #[cfg(test)]
    pub(crate) fn test_clocks(&mut self, n: usize, backlog: bool) {
        for (i, clock) in self.losses.clocks.iter_mut().enumerate() {
            clock.plots = [1, 0];
            clock.says = if i < n {
                ClockSays::Slow
            } else {
                ClockSays::Right
            };
        }
        self.losses.backlog.on = backlog;
    }

    /// Lowers the fusion's work limit on processed buckets, for a test.
    #[cfg(test)]
    pub(crate) fn test_late_work_max(&mut self, max: u64) {
        oa_track::fusion::fusion_set_late_work_max(&mut self.fusion, max);
    }

    /// The fusion's tracker, which the session reads as it read its own.
    pub fn tracker(&self) -> &Tracker {
        fusion_tracker(&self.fusion)
    }

    /// Keeps the callsign of a report given at `source_ns` until the fusion has applied it.
    pub(crate) fn offer_callsign(
        &mut self,
        address: u32,
        source_ns: i64,
        lat_lon_e7: (i32, i32),
        callsign: Option<[u8; 8]>,
    ) {
        self.offered.push(OfferedCallsign {
            address,
            source_ns,
            lat_lon_e7,
            callsign,
            applied: false,
        });
    }

    /// The time of the newest ADS-B report applied to the track of `address`.
    pub fn last_adsb_ns(&self, address: u32) -> Option<i64> {
        fusion_last_adsb_ns(&self.fusion, address)
    }

    /// The time of the newest plot of radar `radar` that the track of `address` took.
    pub fn last_plot_ns(&self, address: u32, radar: usize) -> Option<i64> {
        fusion_last_plot_ns(&self.fusion, address, radar)
    }

    /// The key changes the fusion made since they were last cleared (OA-REG-100), oldest first.
    pub fn adoptions(&self) -> &[AdoptRecord] {
        fusion_adoptions(&self.fusion)
    }

    /// Empties the record of key changes; the session reads it every frame, so it never fills.
    pub fn clear_adoptions(&mut self) {
        fusion_clear_adoptions(&mut self.fusion);
    }

    /// Turns on the fusion's record of what it applies, with room for `capacity` events
    /// (OA-TRK-452), for the ADS-B position check. Once, before the first frame.
    pub fn enable_check_events(&mut self, capacity: usize) {
        fusion_enable_check_events(&mut self.fusion, capacity);
    }

    /// What the fusion applied since the record was cleared, oldest first, and the events it had
    /// no room for since it was turned on.
    pub fn check_events(&self) -> (&[CheckEvent], u64) {
        (
            fusion_check_events(&self.fusion),
            fusion_check_events_lost(&self.fusion),
        )
    }

    /// Empties the record of what the fusion applied.
    pub fn clear_check_events(&mut self) {
        #[cfg(test)]
        for event in fusion_check_events(&self.fusion) {
            self.test_applied.push(match event {
                CheckEvent::Adsb(m) => m.toa_ns,
                CheckEvent::Plot { plot, .. } => plot.time_ns,
                CheckEvent::Lone { .. } => continue,
            });
        }
        fusion_clear_check_events(&mut self.fusion);
    }

    /// Turns on the record of what the tracker applied, for the 3 NM mode (OA-CA-090) and the
    /// callsigns the reports give.
    pub fn enable_applied(&mut self, capacity: usize) {
        fusion_enable_applied(&mut self.fusion, capacity);
    }

    /// The changes of the tracks since the record was last cleared, and how many did not fit.
    pub fn applied(&self) -> (&[TrackChange], u64) {
        fusion_applied(&self.fusion)
    }

    /// Empties the record of applied reports.
    pub fn clear_applied(&mut self) {
        fusion_clear_applied(&mut self.fusion);
    }

    /// Radar `radar`'s registration as the ADS-B position check uses it: `Some` only when the run
    /// applies registration and the estimate is established (`crate::adsb_check::site_bias`).
    pub fn check_registration(&self, radar: usize) -> Option<crate::adsb_check::SiteBias> {
        if !self.options.registration {
            return None;
        }
        let (state, _) = fusion_registration(&self.fusion, radar)?;
        crate::adsb_check::site_bias(state)
    }

    /// Gives the check every radar's registration for this step.
    pub fn give_registrations(&self, check: &mut crate::adsb_check::AdsbCheck) {
        for radar in 0..self.site_count() {
            check.set_registration(radar, self.check_registration(radar));
        }
    }

    /// Bytes the record reserves; they are not in [`SessionRadar::owned_bytes`], so the fusion's
    /// own figure does not move with the check.
    pub fn check_events_bytes(&self) -> usize {
        oa_track::fusion::fusion_check_events_bytes(&self.fusion)
    }

    /// How many radars the fusion has.
    pub fn site_count(&self) -> usize {
        self.sites.rows().len()
    }

    /// The sites as the fusion has them, in the order of its source ordinals.
    pub fn check_sites(&self) -> Vec<RadarSite> {
        self.sites.fusion_sites()
    }

    /// Empties the tracker's log of ended tracks.
    pub fn log_clear(&mut self) {
        fusion_tracker_log_clear(&mut self.fusion);
    }

    /// Calls `each` with the registration notices to draw, one per radar that is suspect or not
    /// converging: the suspect radars first, then the others, each in radar order. Nothing
    /// unless the run turned registration on.
    fn each_notice(&self, each: &mut dyn FnMut(FeedStatus)) {
        if !self.options.registration {
            return;
        }
        let n = self.sites.rows().len();
        for suspect_pass in [true, false] {
            let wanted = |notice: &FeedStatus| {
                matches!(
                    notice.state,
                    oa_display::core::safety::FeedState::RegistrationSuspect { .. }
                ) == suspect_pass
            };
            #[cfg(test)]
            self.test_notices
                .iter()
                .filter(|notice| wanted(notice))
                .for_each(|notice| each(*notice));
            for radar in 0..n {
                if let Some((state, _)) = fusion_registration(&self.fusion, radar) {
                    if let Some(notice) = registration_notice(radar, state) {
                        if wanted(&notice) {
                            each(notice);
                        }
                    }
                }
            }
        }
    }

    /// How many notices there are to draw.
    pub fn notice_count(&self) -> usize {
        let mut count = 0usize;
        self.each_notice(&mut |_| count += 1);
        count
    }

    /// Appends the first `limit` notices to `out`, which the caller has made room for, so a
    /// frame makes no allocation of its own for them (OA-REG-081).
    pub fn push_notices(&self, out: &mut Vec<FeedStatus>, limit: usize) {
        let mut taken = 0usize;
        self.each_notice(&mut |notice| {
            if taken < limit {
                out.push(notice);
                taken += 1;
            }
        });
    }

    /// What the offered rows did.
    pub fn counts(&self) -> OfferCounts {
        self.counts
    }

    /// Bytes the fusion shell reserves (the tracker's own buffers and the output table are
    /// separate bounded allocations).
    pub fn owned_bytes(&self) -> u64 {
        let targets = self.targets.as_ref().map_or(0, |t| t.bytes());
        fusion_network_owned_bytes(&self.fusion).saturating_add(targets as u64)
    }

    /// The paths in the primary returns; `None` unless the run asked.
    pub(crate) fn targets(&self) -> Option<&Targets> {
        self.targets.as_deref()
    }

    /// Primary returns the fusion had no room to hand over.
    pub(crate) fn untaken_lost(&self) -> u64 {
        fusion_untaken_lost(&self.fusion)
    }

    /// The fusion's tables for the start-time memory check: reserved is what the shell owns
    /// (`fusion_network_owned_bytes`), and the prefault writes the pages of those reserved by
    /// capacity alone.
    pub fn memory_table(&mut self) -> FusionTable<'_> {
        FusionTable(self)
    }

    /// The ledger of the reports the fusion has taken in so far, whole.
    pub(crate) fn ledger_total(&self) -> LedgerStep {
        let st = fusion_stats(&self.fusion);
        LedgerStep {
            adsb_offered: st.adsb_in,
            plots_offered: st.plots_in,
            adsb_unexplained: st.adsb_unexplained + fusion_adsb_unaccounted(&self.fusion),
            plots_unexplained: plots_unexplained(st, fusion_plots_unaccounted(&self.fusion)),
            plots_applied: st.plots_applied,
            drill_dropped: st.adsb_drill_dropped + st.plots_drill_dropped,
        }
    }

    /// What the ledger gained since it was last read: the reports offered, and those that ended in
    /// no counted disposition (OA-DSP-146). Zero of the second in normal running.
    pub fn ledger_step(&mut self) -> LedgerStep {
        let now = self.ledger_total();
        let before = std::mem::replace(&mut self.ledger_seen, now);
        LedgerStep {
            adsb_offered: now.adsb_offered.saturating_sub(before.adsb_offered),
            plots_offered: now.plots_offered.saturating_sub(before.plots_offered),
            adsb_unexplained: now.adsb_unexplained.saturating_sub(before.adsb_unexplained),
            plots_unexplained: now
                .plots_unexplained
                .saturating_sub(before.plots_unexplained),
            plots_applied: now.plots_applied.saturating_sub(before.plots_applied),
            drill_dropped: now.drill_dropped.saturating_sub(before.drill_dropped),
        }
    }

    /// Makes the fusion silently drop one report in `every` where it applies it, while `every` is
    /// above 0 (a drill of a partial failure of the fusion).
    pub fn set_drill(&mut self, every: u32) {
        fusion_set_apply_drill(&mut self.fusion, every);
    }

    /// The rate of the fusion's drill, 0 when it is off.
    pub fn drill(&self) -> u32 {
        oa_track::fusion::fusion_apply_drill(&self.fusion)
    }

    /// The fusion's counters.
    pub fn stats(&self) -> &oa_track::fusion::FusionStats {
        fusion_stats(&self.fusion)
    }

    /// Plots the fusion took in, for a test.
    pub fn plots_in(&self) -> u64 {
        fusion_stats(&self.fusion).plots_in
    }
}

/// The fusion's reserved tables as one table of the memory guard (OA-REG-098).
pub struct FusionTable<'a>(&'a mut SessionRadar);

impl crate::memory_guard::Prefault for FusionTable<'_> {
    fn reserved_bytes(&self) -> usize {
        usize::try_from(self.0.owned_bytes()).unwrap_or(usize::MAX)
    }

    fn prefault(&mut self) -> crate::memory_guard::TableReport {
        let (spare_bytes, writes) = oa_track::fusion::fusion_prefault(&mut self.0.fusion);
        if let Some(targets) = self.0.targets.as_mut() {
            targets.prefault();
        }
        crate::memory_guard::TableReport {
            reserved_bytes: usize::try_from(self.0.owned_bytes()).unwrap_or(usize::MAX),
            spare_bytes,
            pages: spare_bytes.div_ceil(crate::memory_guard::PAGE_BYTES),
            writes,
        }
    }
}

/// Plots the fusion took in that have no counted ending: the applied ones nothing counted, those
/// decided to no known kind, and those in no ending at all (`unaccounted`).
fn plots_unexplained(st: &oa_track::fusion::FusionStats, unaccounted: u64) -> u64 {
    st.plots_apply_unexplained + st.plots_decided_unknown + unaccounted
}

#[cfg(test)]
mod ledger_sum_tests {
    use super::*;

    // Each of the three parts adds, once.
    // REQ: OA-DSP-146
    #[test]
    fn the_unexplained_plots_are_the_sum_of_their_three_parts() {
        let st = oa_track::fusion::FusionStats {
            plots_apply_unexplained: 3,
            plots_decided_unknown: 5,
            ..oa_track::fusion::FusionStats::default()
        };
        assert_eq!(plots_unexplained(&st, 11), 19);
        assert_eq!(plots_unexplained(&st, 0), 8);
    }
}

#[cfg(test)]
mod loss_rule_tests {
    use super::*;

    const S: i64 = 1_000_000_000;

    fn shown(offered: u64, lost: u64) -> bool {
        let mut s = LossSource::default();
        s.take([offered, lost, 0], S);
        s.line.on
    }

    // At least five lost and more than five in a hundred; or at least three reports and more than
    // half of them lost.
    // REQ: OA-REG-098
    #[test]
    fn a_source_is_shown_at_the_share_and_count_the_rule_states() {
        assert!(!shown(100, 5));
        assert!(shown(99, 5));
        assert!(shown(100, 6));
        assert!(!shown(50, 4));
        assert!(shown(3, 2));
        assert!(!shown(2, 2));
        assert!(!shown(4, 2));
        assert!(shown(5, 3));
    }

    // A line once shown stays until a whole window without the condition.
    // REQ: OA-REG-098
    #[test]
    fn a_line_shown_stays_until_a_whole_window_without_the_condition() {
        let mut s = LossSource::default();
        s.take([10, 6, 0], S);
        assert!(s.line.on);
        for (later_ns, want) in [(S, true), (29 * S, true), (30 * S, false)] {
            (s.now, s.before) = ([0; 3], [0; 3]);
            s.take(s.seen, S + later_ns);
            assert_eq!(s.line.on, want, "{later_ns}");
        }
    }

    // Totals at the top of their range do not wrap.
    // REQ: OA-REG-098
    #[test]
    fn the_counts_saturate() {
        let mut s = LossSource {
            refused: u64::MAX,
            ..LossSource::default()
        };
        s.take([u64::MAX, u64::MAX, 0], S);
        (s.seen, s.before) = ([0; 3], s.now);
        s.take([u64::MAX, u64::MAX, 0], 2 * S);
        assert!(s.line.on);
    }

    // At least five superseded, and more than half of what the source gave.
    // REQ: OA-REG-098
    #[test]
    fn a_source_whose_reports_are_superseded_is_shown_at_the_share_and_count_the_rule_states() {
        for (offered, superseded, want) in [
            (5, 5, true),
            (4, 4, false),
            (9, 5, true),
            (10, 5, false),
            (11, 6, true),
            (12, 6, false),
        ] {
            let mut s = LossSource::default();
            s.take([offered, 0, superseded], S);
            assert_eq!(s.line.on, want, "{superseded} of {offered}");
        }
    }

    // Five plots or more in the window, and every one of them over three seconds old at its receipt;
    // the window is the span now running and the one before it.
    // REQ: OA-REG-098
    #[test]
    fn a_radars_clock_is_judged_by_its_least_plot_age_over_the_window() {
        let shown = |ages_ms: &[i64], turn_after: usize| {
            let mut c = ClockWatch::default();
            for (i, ms) in ages_ms.iter().enumerate() {
                if i == turn_after {
                    c.turn();
                }
                c.note(ms * 1_000_000);
            }
            c.judge(S);
            c.shown()
        };
        assert!(shown(&[3_001; 5], 9));
        assert!(!shown(&[3_000; 5], 9));
        assert!(!shown(&[3_001; 4], 9));
        assert!(!shown(&[9_000, 9_000, 3_000, 9_000, 9_000], 9));
        for turn in 0..5 {
            assert!(shown(&[4_000; 5], turn), "{turn}");
            assert!(!shown(&[300, 4_000, 4_000, 4_000, 4_000], turn), "{turn}");
        }
        let mut c = ClockWatch::default();
        c.note(300_000_000);
        c.turn();
        c.turn();
        (0..5).for_each(|_| c.note(4_000_000_000));
        c.judge(S);
        assert!(c.shown(), "an age two spans old no longer counts");
    }

    // The positions decide where they can: right, and plots that are all old show no wrong clock; ahead,
    // and plots that come in time show one. A radar that has sent nothing for the whole window has no
    // clock line, whatever was said of it, and has it again with its next plot.
    // REQ: OA-REG-098
    #[test]
    fn a_radars_clock_line_follows_the_positions_where_they_can_be_compared() {
        for (says, age_ms, want) in [
            (ClockSays::Right, 5_000, false),
            (ClockSays::CannotTell, 5_000, true),
            (ClockSays::CannotTell, 500, false),
            (ClockSays::Slow, 500, true),
        ] {
            let mut c = ClockWatch {
                says,
                ..ClockWatch::default()
            };
            (0..5).for_each(|_| c.note(age_ms * 1_000_000));
            c.judge(S);
            assert_eq!(c.shown(), want, "{says:?} {age_ms}");
            c.turn();
            c.judge(2 * S);
            assert_eq!(c.shown(), want, "{says:?} {age_ms}, a span later");
            c.turn();
            c.judge(3 * S);
            assert!(!c.shown(), "{says:?} {age_ms}, silent");
            c.note(age_ms * 1_000_000);
            c.judge(4 * S);
            assert_eq!(c.shown(), want, "{says:?} {age_ms}, back");
        }
    }

    // Reports timed before the session's first frame are not held against their source: as many as came,
    // and no more, and none lost after the first thirty seconds.
    // REQ: OA-REG-098
    #[test]
    fn reports_from_before_the_session_are_not_counted_as_lost() {
        let mut s = LossSource {
            early: 8,
            ..LossSource::default()
        };
        assert_eq!(s.without_early([20, 5, 2], true), [12, 0, 0]);
        assert_eq!(s.without_early([20, 7, 4], true), [12, 0, 3]);
        assert_eq!(s.without_early([30, 12, 0], true), [22, 4, 0]);
        let mut s = LossSource {
            early: 8,
            ..LossSource::default()
        };
        assert_eq!(s.without_early([20, 3, 0], true), [12, 0, 0]);
        assert_eq!(s.without_early([90, 10, 0], false), [82, 7, 0]);
    }
}
