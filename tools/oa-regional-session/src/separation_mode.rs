//! Separation mode: which tracks may be separated by 3 NM, and the ISR mark of those that may not
//! (OA-CA-070, OA-CA-089 to OA-CA-093, OA-DSP-140, OA-DSP-181). Shell (B1, B3, B7).
//!
//! Two rules make the mode.
//!
//! **A minimum below 5 NM is earned.** A track is eligible only when everything is shown: its
//! position where such a minimum can apply (a conflict-alert volume below 5 NM, or anywhere when
//! the default volume is below it), an altitude at or below FL 230 that is fresh, an aircraft
//! address, and a source that meets its conditions. Every other track carries
//! [`oa_ca::F_SEP_INELIGIBLE`], which raises the minimum of every pair it is in to 5 NM (never
//! lowers it). Those where a lower minimum can apply are counted as ISR and listed so the data
//! block can carry the tag (OA-DSP-181). With no minimum below 5 NM the mode marks nothing.
//!
//! **Evidence is what the tracker applied to that track.** The mode is told only of
//! [`TrackChange`]s: a report applied to a track's filter, with the report's own time and measured
//! position, and a filter started or restarted, after which what was applied before is another
//! filter's and is dropped. A source is one of
//!
//! - a radar (by its index in the site table) that is up, has a plot of the track not older than
//!   [`FRESH_SCANS`] of its scans or [`MAX_PLOT_AGE_NS`], has a run of [`RUN_NEEDED`] scans (OA-CA-092), and, unless the
//!   basis is the track's ([`Basis::Track`], OA-CA-091), has both its plot's position and the
//!   track's inside its range limit: under 40 NM, or under 60 NM for a radar the site table names
//!   MSSR (OA-CA-089);
//! - direct ADS-B, only when the host declares both the areas validated
//!   ([`SeparationSettings::adsb_validated`]) and its feed labelled
//!   ([`SeparationSettings::feed_labels_non_direct`]), with a run of [`ADSB_RUN_NEEDED`] passing
//!   reports whose latest is fresh (OA-CA-090).
//!
//! No other kind of report is a source. The one thing taken from the input side is a direct report
//! below the quality bar, which ends its address's ADS-B run whether or not the tracker took it.
//!
//! Without the radar fusion no tracker applies radar plots, so the mode applies them: a plot goes to
//! the track of its address when that track is, at the plot's time, within [`PLOT_GATE_M`] of the
//! plot's position (OA-CA-092).
//!
//! The records are the session's own: nothing here is part of a frame or its digest.

use oa_ca::{CaConfig, CaTrack};
use oa_display::core::safety::{FeedState, FeedStatus};
use oa_display::core::text::{text_new, text_push_str, TextBuf};
use oa_geo::{wgs84, LatLon};
use oa_track::applied::{AppliedReport, AppliedSource, ReportedAltitude, TrackChange};
use oa_track::params::{ALT_BASE_SIGMA_FT, ALT_GATE_SIGMAS};
use oa_track::{fusion_params::KEY_RADAR_BASE, radar::NONE_ALT, source_contract::ReportKind};

#[path = "separation_range.rs"]
mod range;
#[path = "separation_state.rs"]
pub(crate) mod state;

use crate::radar_fusion::count_name;
use crate::radar_input::{
    feed_state, RadarKind, RadarReport, RadarSites, SensorFeed, RADAR_TIME_WINDOW_NS,
};

/// 1 NM, metres.
const NM_M: f64 = 1852.0;
/// The range from the radar inside which a track may be separated by 3 NM, metres (OA-CA-070):
/// 7110.65 5-5-4 says less than 40 NM, so a track at exactly this range is not eligible.
pub const RANGE_LIMIT_M: f64 = 40.0 * NM_M;
/// The same limit for a radar the site table names MSSR, metres (OA-CA-089): 5-5-4a3 says less
/// than 60 miles from the antenna, 5-5-4d3 within 60 NM when using an MSSR.
pub const MSSR_RANGE_LIMIT_M: f64 = 60.0 * NM_M;
/// The altitude above which a track may not be separated by 3 NM, feet (FL 230).
pub const ALTITUDE_LIMIT_FT: f64 = 23_000.0;
/// A radar's latest plot for a track must be this many of the radar's scans old at most, and no
/// more than [`MAX_PLOT_AGE_NS`].
pub const FRESH_SCANS: i64 = 2;
/// The longest a radar plot may make a track eligible, nanoseconds, whatever period its site
/// states: 24 s, two scans of a long-range radar that turns once in 12 s (OA-CA-092, ours). A
/// period typed as 48 for 4.8 would otherwise make evidence of 96 s.
pub const MAX_PLOT_AGE_NS: i64 = 24_000_000_000;
/// A plot comes after a scan gap when the time since the radar's previous plot of the track is
/// more than this many halves of its scan period: 3 halves, one scan and a half (OA-CA-092, ours).
pub const GAP_HALF_SCANS: i64 = 3;
/// A radar's run grows by one for a plot whose own time is at least half a scan after the last
/// plot counted, so copies, split reports and a burst of one scan count once. A track is eligible
/// by the radar with this many counted after the run's first (OA-CA-092, ours).
pub const RUN_NEEDED: u8 = 2;
/// A direct ADS-B report is fresh for this long after its own time, nanoseconds: 6 s (OA-CA-090,
/// ours).
pub const ADSB_FRESH_NS: i64 = 6_000_000_000;
/// A direct ADS-B report comes after a gap when its time is more than this after the previous
/// one's, nanoseconds: 3 s (OA-CA-090, ours).
pub const ADSB_GAP_NS: i64 = 3_000_000_000;
/// A passing report counts in the ADS-B run when its time is at least this long after the last one
/// counted, nanoseconds: half a second, so copies and a burst count once (OA-CA-090, ours).
pub const ADSB_SPACING_NS: i64 = 500_000_000;
/// This many counted reports, each within [`ADSB_GAP_NS`] of the report before, are needed
/// whether the run follows a new track, a gap or a report that fails the bar (OA-CA-090, ours).
pub const ADSB_RUN_NEEDED: u8 = 5;
/// Without the radar fusion, how far from a track's position at the plot's time a plot of its
/// address may be and still be applied to it, metres: 1 NM (OA-CA-092, ours).
pub const PLOT_GATE_M: f64 = NM_M;

/// Where a track is at a time, for a plot to be applied to it without the fusion.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrackAt {
    pub lat_deg: f64,
    pub lon_deg: f64,
    /// Its barometric altitude, feet, and that altitude's variance, square feet.
    pub alt: Option<(f64, f64)>,
}

/// Where the 3 NM radar condition is read: from one radar, or from the track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Basis {
    /// The radar's range limit applies (40 NM, 60 NM for an MSSR).
    #[default]
    Radar,
    /// Track-based display mode: the range limit does not apply (OA-CA-091).
    Track,
}

/// What the host tells the mode about the facility's adaptation (OA-CA-090, OA-CA-091). The
/// default is today's rule: radar-based, ADS-B not a basis for 3 NM.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SeparationSettings {
    /// Radar-based or track-based display mode.
    pub basis: Basis,
    /// The 3 NM areas are validated for ADS-B (7210.3 8-2-1c NOTE 2: the validated areas are
    /// the Surveillance Services Directorate's to give, and the session holds no such map).
    pub adsb_validated: bool,
    /// The host's feed labels every report that is not direct ADS-B. A report with no label is
    /// read as direct (OA-TRK-463), so without this declaration ADS-B is never a basis (OA-CA-090).
    pub feed_labels_non_direct: bool,
}

/// The first line of a settings file.
pub const SETTINGS_HEADER: &str = "OA-SEPARATION\t1";

/// Reads a settings file: [`SETTINGS_HEADER`], then each of `basis` (`radar` or `track`),
/// `adsb_areas_validated` and `feed_labels_non_direct` (`yes` or `no`) once, as `name=value`.
pub fn parse_settings(bytes: &[u8]) -> Result<SeparationSettings, String> {
    let text = core::str::from_utf8(bytes).map_err(|_| "separation settings: not text")?;
    let mut lines = text.lines();
    if lines.next() != Some(SETTINGS_HEADER) {
        return Err("separation settings: wrong first line".into());
    }
    let (mut basis, mut areas, mut labels) = (None, None, None);
    let yes_no = |value: &str| match value {
        "yes" => Some(true),
        "no" => Some(false),
        _ => None,
    };
    for line in lines {
        let fresh = match line.split_once('=') {
            Some(("basis", "radar")) => basis.replace(Basis::Radar).is_none(),
            Some(("basis", "track")) => basis.replace(Basis::Track).is_none(),
            Some(("adsb_areas_validated", v)) => {
                yes_no(v).is_some_and(|v| areas.replace(v).is_none())
            }
            Some(("feed_labels_non_direct", v)) => {
                yes_no(v).is_some_and(|v| labels.replace(v).is_none())
            }
            _ => false,
        };
        if !fresh {
            return Err(format!(
                "separation settings: bad or repeated line {line:?}"
            ));
        }
    }
    let (Some(basis), Some(adsb_validated), Some(feed_labels_non_direct)) = (basis, areas, labels)
    else {
        return Err("separation settings: a line is missing".into());
    };
    Ok(SeparationSettings {
        basis,
        adsb_validated,
        feed_labels_non_direct,
    })
}

/// The status line of the settings in force: the basis, then each declaration that is on.
pub fn settings_text(settings: SeparationSettings) -> TextBuf {
    let mut b = text_new();
    text_push_str(
        &mut b,
        match settings.basis {
            Basis::Radar => "SEP RADAR",
            Basis::Track => "SEP TRACK",
        },
    );
    if settings.adsb_validated {
        text_push_str(&mut b, " +ADSB AREAS");
    }
    if settings.feed_labels_non_direct {
        text_push_str(&mut b, " +FEED LABELS");
    }
    b
}

/// The `settings.tsv` line of a run's settings; nothing without them.
pub fn settings_row(settings: Option<SeparationSettings>) -> String {
    settings.map_or_else(String::new, |s| {
        let line = settings_text(s);
        format!("separation\t{}\n", oa_display::core::text::text_str(&line))
    })
}

/// Where a radar is and how often it turns. A7.2: cold struct.
#[derive(Debug, Clone, Copy, PartialEq)]
struct SiteView {
    lat_deg: f64,
    lon_deg: f64,
    period_ns: i64,
    /// The name a feed line gives the radar.
    label: [u8; 8],
    /// The range inside which a track may be separated by 3 NM, metres (by the radar's kind).
    range_limit_m: f64,
    /// The step of the radar's altitudes, feet.
    quantum_ft: u16,
}

/// How much sooner than one of its radar's scans a plot has to be received to count: a plot later
/// than that would reach a frame, at one a second, over a scan after its time (OA-CA-092, ours).
pub const LATE_MARGIN_NS: i64 = 1_000_000_000;

/// Whether a plot timed `plot_ns` and received at `receipt_ns` is too late to count, for a radar
/// that scans every `period_ns`. Every plot of a radar with a period of [`LATE_MARGIN_NS`] or
/// less is: it never makes a track eligible.
pub fn plot_is_late(plot_ns: i64, receipt_ns: i64, period_ns: i64) -> bool {
    period_ns <= LATE_MARGIN_NS
        || receipt_ns.saturating_sub(plot_ns) > period_ns.saturating_sub(LATE_MARGIN_NS)
}

/// How old a plot of a radar that scans every `period_ns` may be and still make a track eligible,
/// nanoseconds: [`FRESH_SCANS`] scans, at most [`MAX_PLOT_AGE_NS`].
pub(crate) fn plot_age_limit_ns(period_ns: i64) -> i64 {
    period_ns.saturating_mul(FRESH_SCANS).min(MAX_PLOT_AGE_NS)
}

/// What the evidence of the settings record also says under a preset with a minimum below 5 NM.
/// The log has neither the radars' feed states nor, without the radar fusion, their plots, so a
/// replay cannot make a track eligible by radar as the run did.
pub const RADAR_NOT_IN_LOG: &str =
    "SEPARATION ELIGIBILITY BY RADAR NOT IN THIS LOG: a replay holds \
at 5 NM a pair that a radar made eligible for less";

/// The most radars one address keeps a run for (OA-CA-092, ours).
pub const RADARS_PER_ADDRESS: usize = 4;

/// The latest plot of a radar that named an address and was received too late. A7.2: cold struct,
/// 16 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LatePlot {
    address: u32,
    sensor: u16,
    /// Its own time: no plot of the radar for the address up to it counts for anything.
    at_ns: i64,
}

/// One radar's applied plots of one track. A7.2: cold struct, 24 bytes.
#[derive(Debug, Clone, Copy, PartialEq)]
struct RadarRun {
    /// The own time of the latest plot.
    latest_ns: i64,
    /// The own time of the latest plot counted in the run.
    counted_ns: i64,
    /// How far the latest plot's measured position is from the radar, metres.
    range_m: f32,
    sensor: u16,
    /// Scans counted after the run's first, at most [`RUN_NEEDED`].
    run: u8,
    /// The run has restarted at least once for a scan gap.
    gapped: bool,
}

impl RadarRun {
    /// Ends the run at a plot received too late. The latest plot stands: the late one is never
    /// taken, so it hides no scan gap.
    fn end(&mut self) {
        (self.run, self.gapped) = (0, true);
    }

    /// Takes a later plot of this radar, at `now_ns`. One older than the latest changes nothing.
    /// One after a scan gap restarts the run, and so does one that arrives when the latest had
    /// grown older than [`plot_age_limit_ns`]: the run ended with it, so a radar steadily that
    /// late has none. Otherwise a plot at least half a scan after the last counted adds to it.
    fn note(&mut self, at_ns: i64, range_m: f32, period_ns: i64, now_ns: i64) {
        let since = at_ns.saturating_sub(self.latest_ns);
        if since < 0 {
            return;
        }
        if since == 0 {
            // Two positions at one time: the farther one stands.
            self.range_m = self.range_m.max(range_m);
            return;
        }
        if since.saturating_mul(2) > period_ns.saturating_mul(GAP_HALF_SCANS)
            || !fresh(now_ns, self.latest_ns, plot_age_limit_ns(period_ns))
        {
            (self.run, self.counted_ns, self.gapped) = (0, at_ns, true);
        } else if at_ns.saturating_sub(self.counted_ns).saturating_mul(2) >= period_ns {
            self.run = self.run.saturating_add(1).min(RUN_NEEDED);
            self.counted_ns = at_ns;
        }
        (self.latest_ns, self.range_m) = (at_ns, range_m);
    }
}

/// The radar evidence of an address's track, one [`RadarRun`] for each of up to
/// [`RADARS_PER_ADDRESS`] radars, and the time of its altitude. A7.2: cold struct, 120 bytes.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Record {
    address: u32,
    len: u8,
    /// The time the track's filter began: a plot timed before it was applied to another.
    since_ns: i64,
    /// The own time of the latest report with a barometric altitude applied to the filter
    /// (`i64::MIN` for none): how old the track's altitude is.
    alt_ns: i64,
    radars: [RadarRun; RADARS_PER_ADDRESS],
}

const NO_RUN: RadarRun = RadarRun {
    latest_ns: i64::MIN,
    counted_ns: i64::MIN,
    range_m: f32::INFINITY,
    sensor: u16::MAX,
    run: 0,
    gapped: false,
};

impl Record {
    /// A record of `address` with no radar yet, for a filter that began at `since_ns`.
    fn new(address: u32, since_ns: i64) -> Self {
        Self {
            address,
            len: 0,
            since_ns,
            alt_ns: i64::MIN,
            radars: [NO_RUN; RADARS_PER_ADDRESS],
        }
    }

    /// The radars held, as a slice.
    fn held(&self) -> &[RadarRun] {
        self.radars.get(..usize::from(self.len)).unwrap_or(&[])
    }

    /// Takes one plot of radar `sensor`. A radar not held takes a free place, else the place of
    /// the oldest radar that has no run and is not giving one (it is late for its next scan, or
    /// has had a gap): a radar with a run is kept over one without, and radars taking turns do not
    /// push each other out before any has a run. Otherwise the plot is not kept.
    fn note(&mut self, sensor: u16, (at_ns, now_ns): (i64, i64), range_m: f32, sites: &[SiteView]) {
        let Some(period_ns) = sites.get(usize::from(sensor)).map(|s| s.period_ns) else {
            return;
        };
        if at_ns < self.since_ns {
            return;
        }
        let len = usize::from(self.len);
        if let Some(slot) = self
            .radars
            .get_mut(..len)
            .and_then(|held| held.iter_mut().find(|r| r.sensor == sensor))
        {
            slot.note(at_ns, range_m, period_ns, now_ns);
            return;
        }
        let first = RadarRun {
            latest_ns: at_ns,
            counted_ns: at_ns,
            range_m,
            sensor,
            run: 0,
            gapped: false,
        };
        if let Some(slot) = self.radars.get_mut(len) {
            *slot = first;
            self.len += 1;
            return;
        }
        let late = |r: &RadarRun| {
            sites.get(usize::from(r.sensor)).is_some_and(|s| {
                at_ns.saturating_sub(r.latest_ns).saturating_mul(2)
                    > s.period_ns.saturating_mul(GAP_HALF_SCANS)
            })
        };
        if let Some(slot) = self
            .radars
            .iter_mut()
            .filter(|r| r.run == 0 && (r.gapped || late(r)))
            .min_by_key(|r| r.latest_ns)
        {
            *slot = first;
        }
    }

    /// Drops the radars whose latest plot is older than `cutoff_ns`.
    fn prune(&mut self, cutoff_ns: i64) {
        let mut kept = 0;
        for at in 0..usize::from(self.len) {
            if let Some(r) = self.radars.get(at).copied() {
                if r.latest_ns >= cutoff_ns {
                    if let Some(slot) = self.radars.get_mut(kept) {
                        *slot = r;
                    }
                    kept += 1;
                }
            }
        }
        self.len = u8::try_from(kept).unwrap_or(0);
    }
}

/// The direct ADS-B evidence of an address's track. A7.2: cold struct, 32 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AdsbRecord {
    address: u32,
    /// Counted reports, at most [`ADSB_RUN_NEEDED`]; 0 when a report below the bar ended the run.
    run: u8,
    /// The own time of the latest passing report applied.
    latest_ns: i64,
    /// The own time of the latest report counted.
    counted_ns: i64,
    /// The own time of the latest report below the bar (`i64::MIN` for none): a report no later
    /// than it does not count.
    bad_ns: i64,
}

impl AdsbRecord {
    fn new(address: u32) -> Self {
        Self {
            address,
            run: 0,
            latest_ns: i64::MIN,
            counted_ns: i64::MIN,
            bad_ns: i64::MIN,
        }
    }

    /// Ends the run for a report below the bar timed `at_ns`.
    fn fail(&mut self, at_ns: i64) {
        self.run = 0;
        self.bad_ns = self.bad_ns.max(at_ns);
    }

    /// Takes a passing report applied to the track.
    fn pass(&mut self, at_ns: i64) {
        if at_ns <= self.bad_ns || (self.run > 0 && at_ns < self.latest_ns) {
            return;
        }
        if self.run == 0 || at_ns.saturating_sub(self.latest_ns) > ADSB_GAP_NS {
            (self.run, self.counted_ns) = (1, at_ns);
        } else if at_ns.saturating_sub(self.counted_ns) >= ADSB_SPACING_NS {
            self.run = self.run.saturating_add(1).min(ADSB_RUN_NEEDED);
            self.counted_ns = at_ns;
        }
        self.latest_ns = at_ns;
    }
}

/// What the mode makes of one track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Where no minimum below 5 NM can apply, by its position alone: not eligible, and not counted
    /// as ISR.
    NotInArea,
    /// Where a minimum below 5 NM can apply, by its position alone, and eligible for one. The
    /// minimum there may still be 5 NM at its altitude, which conflict alert looks up (OA-CA-008).
    Eligible,
    /// Where a minimum below 5 NM can apply, by its position alone, and not eligible, a track
    /// with no usable altitude included: ISR.
    Isr,
}

/// Whether a distance from the radar is within a range limit: strictly under `limit_m`.
fn within_range(distance_m: f64, limit_m: f64) -> bool {
    distance_m < limit_m
}

/// The range limit of a radar of `kind`, metres: [`MSSR_RANGE_LIMIT_M`] for an MSSR, else
/// [`RANGE_LIMIT_M`] (OA-CA-089).
pub fn range_limit_of(kind: RadarKind) -> f64 {
    match kind {
        RadarKind::Mssr => MSSR_RANGE_LIMIT_M,
        RadarKind::Other => RANGE_LIMIT_M,
    }
}

/// The geodesic distance between two positions, degrees, in metres.
fn distance_m(a: (f64, f64), b: (f64, f64)) -> Option<f64> {
    let (Ok(a), Ok(b)) = (LatLon::new(a.0, a.1), LatLon::new(b.0, b.1)) else {
        return None;
    };
    wgs84().inverse(a, b).ok().map(|d| d.distance_m)
}

/// Whether `at_ns` is within `limit_ns` of `now_ns`, either side.
fn fresh(now_ns: i64, at_ns: i64, limit_ns: i64) -> bool {
    now_ns.saturating_sub(at_ns) <= limit_ns && at_ns.saturating_sub(now_ns) <= limit_ns
}

/// The session's evidence and the frame's verdicts. The records are flat tables sorted by address,
/// reserved once at the session's track capacity (`max_tracks` of the surveillance profile) and
/// never grown: an address that does not fit is counted and has no record, so its track is not
/// eligible by that source. A7.2: cold struct (one per session).
#[derive(Debug)]
pub struct SeparationMode {
    cfg: Box<CaConfig>,
    settings: SeparationSettings,
    /// A minimum below 5 NM that needs eligibility can apply. Without one no record or list is
    /// reserved and nothing is taken in.
    in_use: bool,
    /// The host has given the settings, so the status says them.
    configured: bool,
    /// The rules the session's log named (OA-REG-136).
    pub(crate) rules: crate::session_rules::SessionRules,
    sites: Vec<SiteView>,
    feeds: Vec<SensorFeed>,
    /// Receipt of the latest north marker of each radar, as the session last told it.
    markers: Vec<Option<i64>>,
    now_ns: i64,
    /// A radar record older than this can no longer make a track eligible and is dropped.
    keep_ns: i64,
    last: Vec<Record>,
    adsb: Vec<AdsbRecord>,
    /// The late plots not yet too old to be applied, by address and radar.
    late: Vec<LatePlot>,
    /// The own time of the latest late plot the table had no room for: no radar plot up to it
    /// counts.
    late_unheld_ns: i64,
    /// Without the fusion, the plots given since the last frame, not yet applied to a track.
    pending: Vec<RadarReport>,
    unrecorded: u64,
    adsb_unrecorded: u64,
    isr: u32,
    eligible: Vec<u32>,
    /// The eligible addresses whose minimum where they are is 3 NM, for the ring.
    ring: Vec<u32>,
    /// The addresses marked ISR in the last classified frame, ascending, for the data block's tag.
    isr_addrs: Vec<u32>,
    isr_untagged: u64,
}

/// Tests: what the last [`SeparationMode::classify`] on this thread did with each row.
#[cfg(test)]
#[derive(Clone, Copy)]
pub(crate) struct ClassifiedRow {
    pub(crate) address: u32,
    pub(crate) flagged: bool,
    pub(crate) in_position: bool,
}

#[cfg(test)]
thread_local! {
    pub(crate) static CLASSIFIED: std::cell::RefCell<Vec<ClassifiedRow>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

impl SeparationMode {
    /// A mode for `cfg`, with room for `capacity` addresses (the session's track capacity), and
    /// for none when `cfg` has no minimum below 5 NM.
    pub fn new(cfg: &CaConfig, capacity: usize) -> Self {
        let in_use = oa_ca::has_reduced_minimum(cfg);
        let capacity = if in_use { capacity } else { 0 };
        Self {
            cfg: Box::new(*cfg),
            in_use,
            settings: SeparationSettings::default(),
            configured: false,
            rules: crate::session_rules::SessionRules::default(),
            sites: Vec::new(),
            feeds: Vec::new(),
            markers: Vec::new(),
            now_ns: i64::MIN,
            keep_ns: 0,
            last: Vec::with_capacity(capacity),
            adsb: Vec::with_capacity(capacity),
            late: Vec::with_capacity(capacity),
            late_unheld_ns: i64::MIN,
            pending: Vec::with_capacity(capacity),
            unrecorded: 0,
            adsb_unrecorded: 0,
            isr: 0,
            eligible: Vec::with_capacity(capacity),
            ring: Vec::with_capacity(capacity),
            isr_addrs: Vec::with_capacity(capacity),
            isr_untagged: 0,
        }
    }

    /// A copy with the same room, for a transaction checkpoint (the copy never grows either).
    pub fn checkpoint_clone(&self) -> Result<Self, String> {
        Ok(Self {
            cfg: self.cfg.clone(),
            in_use: self.in_use,
            settings: self.settings,
            configured: self.configured,
            rules: self.rules,
            sites: self.sites.clone(),
            feeds: self.feeds.clone(),
            markers: self.markers.clone(),
            now_ns: self.now_ns,
            keep_ns: self.keep_ns,
            last: crate::checkpoint::clone_vec(&self.last, self.last.capacity())?,
            adsb: crate::checkpoint::clone_vec(&self.adsb, self.adsb.capacity())?,
            late: crate::checkpoint::clone_vec(&self.late, self.late.capacity())?,
            late_unheld_ns: self.late_unheld_ns,
            pending: crate::checkpoint::clone_vec(&self.pending, self.pending.capacity())?,
            unrecorded: self.unrecorded,
            adsb_unrecorded: self.adsb_unrecorded,
            isr: self.isr,
            eligible: crate::checkpoint::clone_vec(&self.eligible, self.eligible.capacity())?,
            ring: crate::checkpoint::clone_vec(&self.ring, self.ring.capacity())?,
            isr_addrs: crate::checkpoint::clone_vec(&self.isr_addrs, self.isr_addrs.capacity())?,
            isr_untagged: self.isr_untagged,
        })
    }

    /// Offers the records and the lists to the start-time prefault.
    pub(crate) fn visit_tables(
        &mut self,
        visit: &mut dyn FnMut(&'static str, &mut dyn crate::memory_guard::Prefault),
    ) {
        visit("separation.last", &mut self.last);
        visit("separation.adsb", &mut self.adsb);
        visit("separation.late", &mut self.late);
        visit("separation.pending", &mut self.pending);
        visit("separation.eligible", &mut self.eligible);
        visit("separation.ring", &mut self.ring);
        visit("separation.isr", &mut self.isr_addrs);
    }

    /// Takes the facility's adaptation (the display mode, whether the areas are validated for
    /// ADS-B, whether the feed is labelled). Until it is called the default stands.
    pub fn set_settings(&mut self, settings: SeparationSettings) {
        self.settings = settings;
        self.configured = true;
    }

    /// The conflict-alert settings the session runs.
    pub(crate) fn config(&self) -> &CaConfig {
        &self.cfg
    }

    /// The adaptation in force.
    pub fn settings(&self) -> SeparationSettings {
        self.settings
    }

    /// The settings the host gave, for the status; `None` before it gives any.
    pub fn configured(&self) -> Option<SeparationSettings> {
        self.configured.then_some(self.settings)
    }

    /// A minimum below 5 NM can apply and the host has given no settings: what a session before
    /// the rule covered every such minimum was also run with, under a preset other than 3 NM.
    pub fn rule_unstated(&self) -> bool {
        !self.configured && self.reduced_minimum()
    }

    /// Whether a minimum below 5 NM that needs eligibility can apply.
    pub fn reduced_minimum(&self) -> bool {
        self.in_use
    }

    /// Tells the mode where the radars are (once, when the session has a radar table).
    pub fn set_sites(&mut self, sites: &RadarSites) {
        self.sites.clear();
        let quanta = sites.fusion_sites();
        for (sensor, row) in sites.rows().iter().enumerate() {
            self.sites.push(SiteView {
                lat_deg: row.lat_deg,
                lon_deg: row.lon_deg,
                period_ns: sites.period_ns(sensor),
                label: sites.label(sensor),
                range_limit_m: range_limit_of(row.kind),
                quantum_ft: quanta.get(sensor).map_or(0, |s| s.alt_quantum_ft),
            });
        }
        self.feeds.reserve(self.sites.len());
        // One slot per radar, all of the table's room taken now, so noting a marker never grows it.
        self.markers.clear();
        self.markers.resize(self.sites.len(), None);
        let longest = self.sites.iter().map(|s| s.period_ns).max().unwrap_or(0);
        self.keep_ns = plot_age_limit_ns(longest);
    }

    /// The radar evidence as `(address, sensor, plot time)` rows of the latest radar, ascending by
    /// address.
    #[cfg(test)]
    pub(crate) fn snapshot(&self) -> Vec<(u32, u16, i64)> {
        self.last
            .iter()
            .filter_map(|r| {
                let latest = r.held().iter().rev().max_by_key(|run| run.latest_ns)?;
                Some((r.address, latest.sensor, latest.latest_ns))
            })
            .collect()
    }

    /// The range limit of each radar of the table, metres, in table order.
    #[cfg(test)]
    pub(crate) fn range_limits(&self) -> Vec<f64> {
        self.sites.iter().map(|s| s.range_limit_m).collect()
    }

    /// The room of the record and of the eligible list.
    #[cfg(test)]
    pub(crate) fn room(&self) -> (usize, usize) {
        (self.last.capacity(), self.eligible.capacity())
    }

    /// Whether the radar sites are known.
    pub fn has_sites(&self) -> bool {
        !self.sites.is_empty()
    }

    /// Keeps only the records of addresses the tracker still holds a track for, confirmed or
    /// tentative: `held` says whether an address has one. A track the tracker dropped takes its
    /// records with it; the mark of a report below the bar stays while it can matter.
    pub fn retain_tracks(&mut self, held: impl Fn(u32) -> bool) {
        self.last.retain(|r| held(r.address));
        let cutoff = self.now_ns.saturating_sub(ADSB_FRESH_NS);
        self.adsb.retain(|r| held(r.address) || r.bad_ns >= cutoff);
    }

    /// Moves the mode's clock forward to the frame's time: a record's age is read against the
    /// frame being classified, so a session that gives no radar call still sees ADS-B age. Only a
    /// step of the tracker's clock moves it back.
    pub fn advance(&mut self, now_ns: i64) {
        self.now_ns = self.now_ns.max(now_ns);
        self.prune();
    }

    /// Drops the records too old to matter at the mode's clock.
    fn prune(&mut self) {
        let cutoff = self.now_ns.saturating_sub(self.keep_ns);
        // A plot is applied no longer after its time than the receipt window lets it arrive.
        let late_cutoff = cutoff.saturating_sub(RADAR_TIME_WINDOW_NS);
        self.late.retain(|p| p.at_ns >= late_cutoff);
        for r in &mut self.last {
            r.prune(cutoff);
        }
        let alt_cutoff = self.now_ns.saturating_sub(self.keep_ns.max(ADSB_FRESH_NS));
        self.last
            .retain(|r| r.len > 0 || r.since_ns >= cutoff || r.alt_ns >= alt_cutoff);
        let adsb_cutoff = self.now_ns.saturating_sub(ADSB_FRESH_NS);
        self.adsb
            .retain(|r| r.latest_ns >= adsb_cutoff || r.bad_ns >= adsb_cutoff);
    }

    /// Takes the feed state of each radar at `now_ns` and, for a run without the radar fusion, the
    /// radar plots of a frame, which [`Self::apply_plots`] applies at the frame. A plot that does
    /// not fit the buffer is counted and not kept.
    pub fn note(&mut self, reports: &[RadarReport], feeds: &[SensorFeed], now_ns: i64) {
        self.now_ns = self.now_ns.max(now_ns);
        self.feeds.clear();
        self.feeds.extend_from_slice(feeds);
        self.prune();
        if !self.in_use {
            return;
        }
        for r in reports {
            if self.pending.len() < self.pending.capacity() {
                self.pending.push(*r);
            } else {
                self.unrecorded = self.unrecorded.saturating_add(1);
            }
        }
    }

    /// A plot of radar `sensor` timed `at_ns` that names `address` was received too late
    /// ([`plot_is_late`]): the radar's run for the track ends, and the plot counts for nothing
    /// when it is applied, so it starts and restarts no run. The radar fusion's plots are told
    /// here as they are offered to it, before it applies them.
    pub fn end_late_run(&mut self, address: u32, sensor: u16, at_ns: i64) {
        if !self.in_use {
            return;
        }
        match self
            .late
            .binary_search_by_key(&(address, sensor), |p| (p.address, p.sensor))
        {
            Ok(at) => {
                if let Some(plot) = self.late.get_mut(at) {
                    plot.at_ns = plot.at_ns.max(at_ns);
                }
            }
            Err(at) if self.late.len() < self.late.capacity() => self.late.insert(
                at,
                LatePlot {
                    address,
                    sensor,
                    at_ns,
                },
            ),
            Err(_) => self.late_unheld_ns = self.late_unheld_ns.max(at_ns),
        }
        let Ok(at) = self.last.binary_search_by_key(&address, |x| x.address) else {
            return;
        };
        let Some(record) = self.last.get_mut(at) else {
            return;
        };
        let held = record.radars.get_mut(..usize::from(record.len));
        if let Some(run) = held.and_then(|h| h.iter_mut().find(|r| r.sensor == sensor)) {
            run.end();
        }
    }

    /// Whether a plot of radar `sensor` timed `plot_ns` and received at `receipt_ns` is too late
    /// to count; not for a radar not in the table.
    pub fn is_late(&self, sensor: u16, plot_ns: i64, receipt_ns: i64) -> bool {
        self.sites
            .get(usize::from(sensor))
            .is_some_and(|s| plot_is_late(plot_ns, receipt_ns, s.period_ns))
    }

    /// Applies the plots held since the last frame to the tracks, for a run without the radar
    /// fusion: `track` gives where the track of an address is at a time, degrees. A plot of an
    /// address with no track, or more than [`PLOT_GATE_M`] from it, is applied to nothing.
    pub fn apply_plots(&mut self, track: impl Fn(u32, i64) -> Option<TrackAt>) {
        let mut pending = std::mem::take(&mut self.pending);
        // In the order of their own times, so that a late row does not lose an earlier scan.
        pending.sort_unstable_by_key(|p| (p.time_ns, p.sensor, p.address));
        for p in &pending {
            if p.late {
                self.end_late_run(p.address, p.sensor, p.time_ns);
            }
            let at = (f64::from(p.lat_e7) / 1.0e7, f64::from(p.lon_e7) / 1.0e7);
            let gated = track(p.address, p.time_ns).is_some_and(|there| {
                distance_m((there.lat_deg, there.lon_deg), at).is_some_and(|d| d <= PLOT_GATE_M)
                    && self.altitude_agrees(p, there.alt)
            });
            if gated {
                self.apply(TrackChange::Applied(AppliedReport {
                    key: p.address,
                    source: AppliedSource::Radar(p.sensor),
                    at_ns: p.time_ns,
                    lat_e7: p.lat_e7,
                    lon_e7: p.lon_e7,
                    low_quality: false,
                    // No tracker takes the plot here: the track's altitude is no younger for it.
                    altitude: ReportedAltitude::NONE,
                }));
            }
        }
        pending.clear();
        self.pending = pending;
    }

    /// Whether a plot's altitude, when it has one, is within the tracker's vertical gate of the
    /// track's: `ALT_GATE_SIGMAS` standard deviations of the difference (OA-TRK-007). A plot with
    /// an altitude for a track with none does not agree.
    fn altitude_agrees(&self, plot: &RadarReport, track: Option<(f64, f64)>) -> bool {
        if plot.alt_ft == NONE_ALT {
            return true;
        }
        let Some((alt_ft, var_ft2)) = track else {
            return false;
        };
        let q = self
            .sites
            .get(usize::from(plot.sensor))
            .map_or(0.0, |s| f64::from(s.quantum_ft));
        let var = var_ft2.max(0.0) + q * q / 12.0 + ALT_BASE_SIGMA_FT * ALT_BASE_SIGMA_FT;
        (f64::from(plot.alt_ft) - alt_ft).abs() <= ALT_GATE_SIGMAS * oa_ieee::sqrt(var)
    }

    /// Takes one change of the tracks. This is the only way evidence enters the mode.
    pub fn apply(&mut self, change: TrackChange) {
        if !self.in_use {
            return;
        }
        match change {
            TrackChange::Began { key, at_ns } => self.began(key, at_ns),
            TrackChange::Moved { key, at_ns } => self.began(key, at_ns),
            TrackChange::ClockStepped { .. } => self.clear(),
            TrackChange::Plotted { .. } | TrackChange::Taken { .. } => {}
            TrackChange::Applied(report) => {
                if report.altitude.alt_ft != oa_track::NONE_I32 {
                    self.note_altitude(report.key, report.at_ns);
                }
                match report.source {
                    AppliedSource::Radar(sensor) => self.apply_radar(sensor, &report),
                    // Direct ADS-B only: every other kind, and any added later, is never a basis.
                    AppliedSource::Adsb(sensor) if sensor == ReportKind::Direct.sensor() => {
                        if report.low_quality {
                            self.fail_adsb(report.key, report.at_ns);
                        } else if let Some(record) = self.adsb_record(report.key) {
                            record.pass(report.at_ns);
                        }
                    }
                    AppliedSource::Adsb(_) => {}
                }
            }
        }
    }

    /// The filter of `key` took an altitude timed `at_ns`, whose age is read, from any report.
    fn note_altitude(&mut self, key: u32, at_ns: i64) {
        if let Some(record) = self.record(key) {
            if at_ns >= record.since_ns {
                record.alt_ns = record.alt_ns.max(at_ns);
            }
        }
    }

    /// The record of `address`, made if there is room.
    fn record(&mut self, address: u32) -> Option<&mut Record> {
        if address >= KEY_RADAR_BASE {
            return None;
        }
        let at = match self.last.binary_search_by_key(&address, |x| x.address) {
            Ok(at) => at,
            Err(at) if self.last.len() < self.last.capacity() => {
                self.last.insert(at, Record::new(address, i64::MIN));
                at
            }
            Err(_) => return None,
        };
        self.last.get_mut(at)
    }

    /// Whether the altitude of the track of `address` is within `limit_ns` of the clock: an
    /// altitude of unknown age is not.
    fn altitude_fresh(&self, address: u32, limit_ns: i64) -> bool {
        self.last
            .binary_search_by_key(&address, |x| x.address)
            .ok()
            .and_then(|at| self.last.get(at))
            .is_some_and(|r| r.alt_ns != i64::MIN && fresh(self.now_ns, r.alt_ns, limit_ns))
    }

    /// The filter of `key` began at `at_ns`: what was applied before is another filter's.
    fn began(&mut self, key: u32, at_ns: i64) {
        if key >= KEY_RADAR_BASE {
            return;
        }
        match self.last.binary_search_by_key(&key, |x| x.address) {
            Ok(at) => {
                if let Some(slot) = self.last.get_mut(at) {
                    *slot = Record::new(key, at_ns);
                }
            }
            Err(at) => {
                if self.last.len() < self.last.capacity() {
                    self.last.insert(at, Record::new(key, at_ns));
                }
            }
        }
        if let Ok(at) = self.adsb.binary_search_by_key(&key, |x| x.address) {
            if let Some(slot) = self.adsb.get_mut(at) {
                let bad_ns = slot.bad_ns;
                *slot = AdsbRecord {
                    bad_ns,
                    ..AdsbRecord::new(key)
                };
            }
        }
    }

    /// Drops all the evidence: the tracker's clock stepped, or changes were lost.
    pub fn clear(&mut self) {
        self.last.clear();
        self.adsb.clear();
        self.late.clear();
        self.late_unheld_ns = i64::MIN;
        self.pending.clear();
        self.now_ns = i64::MIN;
    }

    /// Whether the plot of radar `sensor` for `address` timed `at_ns` was received too late, or
    /// is no later than one that was.
    fn counts_for_nothing(&self, address: u32, sensor: u16, at_ns: i64) -> bool {
        at_ns <= self.late_unheld_ns
            || self
                .late
                .binary_search_by_key(&(address, sensor), |p| (p.address, p.sensor))
                .ok()
                .and_then(|at| self.late.get(at))
                .is_some_and(|p| at_ns <= p.at_ns)
    }

    fn apply_radar(&mut self, sensor: u16, report: &AppliedReport) {
        if report.key >= KEY_RADAR_BASE || self.counts_for_nothing(report.key, sensor, report.at_ns)
        {
            return;
        }
        let Some(site) = self.sites.get(usize::from(sensor)) else {
            return;
        };
        let at = (
            f64::from(report.lat_e7) / 1.0e7,
            f64::from(report.lon_e7) / 1.0e7,
        );
        let range_m =
            distance_m((site.lat_deg, site.lon_deg), at).map_or(f32::INFINITY, |d| d as f32);
        let sites = std::mem::take(&mut self.sites);
        let times = (report.at_ns, self.now_ns);
        if let Some(slot) = self.record(report.key) {
            slot.note(sensor, times, range_m, &sites);
        } else {
            self.unrecorded = self.unrecorded.saturating_add(1);
        }
        self.sites = sites;
    }

    /// The ADS-B record of `address`, made if there is room.
    fn adsb_record(&mut self, address: u32) -> Option<&mut AdsbRecord> {
        if address >= KEY_RADAR_BASE {
            return None;
        }
        let at = match self.adsb.binary_search_by_key(&address, |x| x.address) {
            Ok(at) => at,
            Err(at) if self.adsb.len() < self.adsb.capacity() => {
                self.adsb.insert(at, AdsbRecord::new(address));
                at
            }
            Err(_) => {
                self.adsb_unrecorded = self.adsb_unrecorded.saturating_add(1);
                return None;
            }
        };
        self.adsb.get_mut(at)
    }

    /// Ends the ADS-B run of `address` for a direct report below the bar, timed `at_ns`: from the
    /// input, whether or not the tracker took it. It can only take eligibility away.
    pub fn fail_adsb(&mut self, address: u32, at_ns: i64) {
        if !self.in_use {
            return;
        }
        if let Some(record) = self.adsb_record(address) {
            record.fail(at_ns);
        }
    }

    /// Notes that radar `sensor` sent a north marker received at `at_ns`. The latest receipt
    /// stands; a sensor not in the table is ignored. The session calls it for every north-marker
    /// row it is given, so a radar's loss is known from the rows alone (JO 7110.65 13-1-16).
    pub fn note_marker(&mut self, sensor: usize, at_ns: i64) {
        if let Some(slot) = self.markers.get_mut(sensor) {
            if slot.is_none_or(|at| at_ns > at) {
                *slot = Some(at_ns);
            }
        }
    }

    /// Takes the receipt of each radar's latest north marker (in table order) from a host that
    /// keeps them itself: the run with no fusion, whose rows never reach the session. The latest
    /// receipt of each stands.
    pub fn note_markers(&mut self, markers: &[Option<i64>]) {
        for (sensor, at) in markers.iter().enumerate() {
            if let Some(at) = at {
                self.note_marker(sensor, *at);
            }
        }
    }

    /// Whether radar `sensor` is lost at `now_ns`: its latest north marker is more than
    /// [`RADAR_LOSS_SCANS`] of its periods old. A radar with no marker yet is not seen, not lost.
    fn is_lost(&self, sensor: usize, now_ns: i64) -> bool {
        let (Some(site), Some(marker)) = (self.sites.get(sensor), self.markers.get(sensor)) else {
            return false;
        };
        feed_state(*marker, site.period_ns, now_ns) == SensorFeed::Lost
    }

    /// Names the lost radars on at most `lines` feed lines. When they are more than the lines, the
    /// last line counts those not named, with the age of the longest lost of them.
    pub fn push_lost(&self, out: &mut Vec<FeedStatus>, lines: usize, now_ns: i64) {
        let lost = self.lost_count(now_ns);
        if lines == 0 || lost == 0 {
            return;
        }
        let named = if lost <= lines { lost } else { lines - 1 };
        let mut left_age_ms = 0;
        let sensors = (0..self.sites.len()).filter(|&sensor| self.is_lost(sensor, now_ns));
        for (i, sensor) in sensors.enumerate() {
            let (Some(site), Some(Some(marker))) =
                (self.sites.get(sensor), self.markers.get(sensor))
            else {
                continue;
            };
            let age_ms =
                (now_ns.saturating_sub(*marker).max(0) / 1_000_000).min(i64::from(u32::MAX));
            let age_ms = u32::try_from(age_ms).unwrap_or(u32::MAX);
            if i < named {
                out.push(FeedStatus {
                    name: site.label,
                    state: FeedState::Lost { age_ms },
                });
            } else {
                left_age_ms = left_age_ms.max(age_ms);
            }
        }
        if lost > named {
            out.push(FeedStatus {
                name: count_name(named > 0, lost - named, "RAD"),
                state: FeedState::Lost {
                    age_ms: left_age_ms,
                },
            });
        }
    }

    /// How many radars are lost at `now_ns`.
    pub fn lost_count(&self, now_ns: i64) -> usize {
        (0..self.sites.len())
            .filter(|&sensor| self.is_lost(sensor, now_ns))
            .count()
    }

    /// Plots of addresses over the record's capacity, not recorded (the session total).
    pub fn unrecorded(&self) -> u64 {
        self.unrecorded
    }

    /// ADS-B reports of addresses over the ADS-B record's capacity, not recorded (the session
    /// total).
    pub fn adsb_unrecorded(&self) -> u64 {
        self.adsb_unrecorded
    }

    /// Tracks marked ISR in the last classified frame.
    pub fn isr_tracks(&self) -> u32 {
        self.isr
    }

    /// Tracks marked ISR in the last classified frame that the list for the data block's tag had
    /// no room for (the session total).
    pub fn isr_untagged(&self) -> u64 {
        self.isr_untagged
    }

    /// Whether the last classified frame had `address` where a minimum below 5 NM applies and
    /// eligible for it.
    pub fn is_eligible(&self, address: u32) -> bool {
        self.eligible.binary_search(&address).is_ok()
    }

    /// Whether the last classified frame had `address` eligible with 3 NM the minimum where it is,
    /// at its altitude, by the first volume that holds it: the display draws the ring.
    pub fn is_ring(&self, address: u32) -> bool {
        self.ring.binary_search(&address).is_ok()
    }

    /// Whether the last classified frame marked `address` ISR: the data block shows the tag.
    pub fn is_isr(&self, address: u32) -> bool {
        self.isr_addrs.binary_search(&address).is_ok()
    }

    /// Whether a radar makes `address`, a track at `track`, eligible: at least one radar that is
    /// up, whose latest plot of the track is no older than [`plot_age_limit_ns`], that has a
    /// run of [`RUN_NEEDED`] (OA-CA-092), with that plot and the track inside its range limit
    /// unless the basis is the track's (OA-CA-089, OA-CA-091).
    fn radar_ok(&self, address: u32, track: (f64, f64)) -> bool {
        let Ok(at) = self.last.binary_search_by_key(&address, |x| x.address) else {
            return false;
        };
        let Some(record) = self.last.get(at) else {
            return false;
        };
        record
            .held()
            .iter()
            .any(|r| self.radar_makes_eligible(address, r, track))
    }

    /// Whether one radar's plots of a track make it eligible (see [`Self::radar_ok`]).
    fn radar_makes_eligible(&self, address: u32, r: &RadarRun, track: (f64, f64)) -> bool {
        let (Some(site), Some(feed)) = (
            self.sites.get(usize::from(r.sensor)),
            self.feeds.get(usize::from(r.sensor)),
        ) else {
            return false;
        };
        let limit_ns = plot_age_limit_ns(site.period_ns);
        if *feed != SensorFeed::Up
            || !fresh(self.now_ns, r.latest_ns, limit_ns)
            || r.run < RUN_NEEDED
            || !self.altitude_fresh(address, limit_ns)
        {
            return false;
        }
        self.settings.basis == Basis::Track
            || (within_range(f64::from(r.range_m), site.range_limit_m)
                && distance_m((site.lat_deg, site.lon_deg), track)
                    .is_some_and(|d| within_range(d, site.range_limit_m)))
    }

    /// Whether direct ADS-B makes `address` eligible: the host has declared the areas validated and
    /// its feed labelled, and the track has a full run of passing reports whose latest is fresh.
    fn adsb_ok(&self, address: u32) -> bool {
        if !(self.settings.adsb_validated
            && self.settings.feed_labels_non_direct
            && self.altitude_fresh(address, ADSB_FRESH_NS))
        {
            return false;
        }
        let Ok(at) = self.adsb.binary_search_by_key(&address, |x| x.address) else {
            return false;
        };
        self.adsb.get(at).is_some_and(|r| {
            r.run >= ADSB_RUN_NEEDED && fresh(self.now_ns, r.latest_ns, ADSB_FRESH_NS)
        })
    }

    /// The verdict on one track row. Eligible needs every condition: a usable altitude at or below
    /// FL 230 and fresh, a position where a minimum below 5 NM can apply (whatever a volume's
    /// band), an aircraft address and a source. A track that is not is [`Verdict::Isr`] there and
    /// [`Verdict::NotInArea`] otherwise; neither may be given a minimum below 5 NM.
    pub fn verdict(&self, row: &CaTrack) -> Verdict {
        // Position alone decides where a minimum can apply: a track with no usable altitude is
        // ISR there, as it fails the altitude test below.
        let alt = f64::from(row.alt_ft);
        let lat_e7 = oa_ieee::round(row.lat_deg * 1.0e7) as i32;
        let lon_e7 = oa_ieee::round(row.lon_deg * 1.0e7) as i32;
        if !oa_ca::in_reduced_position(&self.cfg, lat_e7, lon_e7) {
            return Verdict::NotInArea;
        }
        let track = (row.lat_deg, row.lon_deg);
        if alt <= ALTITUDE_LIMIT_FT
            && row.addr < KEY_RADAR_BASE
            && (self.radar_ok(row.addr, track) || self.adsb_ok(row.addr))
        {
            Verdict::Eligible
        } else {
            Verdict::Isr
        }
    }

    /// Marks every row that is not eligible [`oa_ca::F_SEP_INELIGIBLE`], when a 3 NM volume is
    /// configured, and keeps the frame's counts and lists. `rows` are in ascending address order,
    /// as the frame builds them.
    pub fn classify(&mut self, rows: &mut [CaTrack]) {
        self.isr = 0;
        self.eligible.clear();
        self.ring.clear();
        self.isr_addrs.clear();
        let in_use = self.in_use;
        for row in rows.iter_mut() {
            match self.verdict(row) {
                Verdict::NotInArea => {
                    if in_use {
                        row.flags |= oa_ca::F_SEP_INELIGIBLE;
                    }
                }
                Verdict::Eligible => {
                    row.range_ends_ds = self.range_ends_ds(row);
                    if self.eligible.len() < self.eligible.capacity() {
                        self.eligible.push(row.addr);
                    }
                    let lat_e7 = oa_ieee::round(row.lat_deg * 1.0e7) as i32;
                    let lon_e7 = oa_ieee::round(row.lon_deg * 1.0e7) as i32;
                    let alt = f64::from(row.alt_ft);
                    if oa_ca::in_three_nm_area(&self.cfg, lat_e7, lon_e7, alt)
                        && self.ring.len() < self.ring.capacity()
                    {
                        self.ring.push(row.addr);
                    }
                }
                Verdict::Isr => {
                    row.flags |= oa_ca::F_SEP_INELIGIBLE;
                    self.isr = self.isr.saturating_add(1);
                    if self.isr_addrs.len() < self.isr_addrs.capacity() {
                        self.isr_addrs.push(row.addr);
                    } else {
                        self.isr_untagged = self.isr_untagged.saturating_add(1);
                    }
                }
            }
        }
        #[cfg(test)]
        CLASSIFIED.set(
            rows.iter()
                .map(|row| {
                    let lat_e7 = oa_ieee::round(row.lat_deg * 1.0e7) as i32;
                    let lon_e7 = oa_ieee::round(row.lon_deg * 1.0e7) as i32;
                    ClassifiedRow {
                        address: row.addr,
                        flagged: row.flags & oa_ca::F_SEP_INELIGIBLE != 0,
                        in_position: oa_ca::in_reduced_position(&self.cfg, lat_e7, lon_e7),
                    }
                })
                .collect(),
        );
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;
    use oa_ca::{Area, Volume, AIRBORNE, MAX_VOLUMES};
    use oa_track::source_contract::ReportKind;

    const S: i64 = 1_000_000_000;
    /// Synthetic radar at the origin of a synthetic area, scanning every 5 s.
    const PERIOD: i64 = 5 * S;
    const ROOM: usize = 64;

    fn vol(h_m: f64, lo: i32, hi: i32, box_deg: i32) -> Volume {
        Volume {
            area: Area::Box {
                lat_min_e7: -box_deg,
                lat_max_e7: box_deg,
                lon_min_e7: -box_deg,
                lon_max_e7: box_deg,
            },
            alt_lo_ft: lo,
            alt_hi_ft: hi,
            h_m,
            v_ft: 1000.0,
        }
    }

    /// A configuration with one 3 NM area, 1 degree wide, from the ground to FL 230.
    fn cfg() -> CaConfig {
        let v = vol(oa_ca::THREE_NM_M, 0, 23_000, 10_000_000);
        CaConfig {
            max_tracks: 64,
            max_open: 64,
            max_candidates: 64,
            look_ahead_ns: 120 * S,
            hysteresis_ns: 5 * S,
            work_budget: 1_000_000,
            eval_budget: 1000,
            max_speed_mps: 700.0,
            r95_cap_m: 20_000.0,
            grid_band_m: 10_000.0,
            default_volume: vol(9260.0, -100_000, 100_000, 1_800_000_000),
            volumes: [v; MAX_VOLUMES],
            n_volumes: 1,
            development_settings: false,
            vrate_bound_fpm: oa_ca::DEFAULT_VRATE_BOUND_FPM,
        }
    }

    fn site_view(range_limit_m: f64) -> SiteView {
        SiteView {
            lat_deg: 0.0,
            lon_deg: 0.0,
            period_ns: PERIOD,
            label: *b"SITE\0\0\0\0",
            range_limit_m,
            quantum_ft: 100,
        }
    }

    fn mode_with(room: usize) -> SeparationMode {
        let mut m = SeparationMode::new(&cfg(), room);
        m.sites.push(site_view(RANGE_LIMIT_M));
        m.keep_ns = PERIOD * FRESH_SCANS;
        m
    }

    pub(super) fn mode() -> SeparationMode {
        mode_with(ROOM)
    }

    pub(super) fn row(addr: u32, lat: f64, lon: f64, alt: f32) -> CaTrack {
        CaTrack {
            lat_deg: lat,
            lon_deg: lon,
            addr,
            vel_east_mps: 0.0,
            vel_north_mps: 0.0,
            r95_m: 0.0,
            alt_ft: alt,
            vrate_fpm: 0.0,
            flags: 0,
            ground: AIRBORNE,
            ..CaTrack::BARE
        }
    }

    /// A plot of `address` timed `time_ns`, measured 0.1 degree north and east of the radar.
    fn plot(address: u32, time_ns: i64) -> RadarReport {
        RadarReport {
            address,
            sensor: 0,
            time_ns,
            lat_e7: 1_000_000,
            lon_e7: 1_000_000,
            alt_ft: NONE_ALT,
            late: false,
        }
    }

    /// Gives the mode a frame's plots and applies each to a track that is where the plot is and
    /// has an altitude as new as the plot.
    fn feed(m: &mut SeparationMode, reports: &[RadarReport], feeds: &[SensorFeed], now_ns: i64) {
        m.note(reports, feeds, now_ns);
        let at: Vec<(u32, i64, (f64, f64))> = reports
            .iter()
            .map(|r| {
                let at = (f64::from(r.lat_e7) / 1.0e7, f64::from(r.lon_e7) / 1.0e7);
                (r.address, r.time_ns, at)
            })
            .collect();
        m.apply_plots(|address, time_ns| {
            at.iter()
                .find(|(a, t, _)| *a == address && *t == time_ns)
                .map(|(_, _, p)| track_there(*p))
        });
        for r in reports {
            m.note_altitude(r.address, r.time_ns);
        }
    }

    /// A track at `at`, degrees, level at 5,000 ft.
    fn track_there(at: (f64, f64)) -> TrackAt {
        TrackAt {
            lat_deg: at.0,
            lon_deg: at.1,
            alt: Some((5000.0, 625.0)),
        }
    }

    /// A position report of `kind` applied to the track of `address`, in a frame at its time.
    fn adsb(m: &mut SeparationMode, address: u32, kind: ReportKind, at_ns: i64, low: bool) {
        m.advance(at_ns);
        m.apply(TrackChange::Applied(AppliedReport {
            key: address,
            source: AppliedSource::Adsb(kind.sensor()),
            at_ns,
            lat_e7: 0,
            lon_e7: 0,
            low_quality: low,
            altitude: ReportedAltitude::feet(5_000),
        }));
    }

    /// Plots of each of `addrs` at `at_s - 10`, `at_s - 5` and `at_s` seconds from sensor 0: two
    /// plots in a row after the first, so the tracks are eligible at `at_s`.
    pub(super) fn warm(m: &mut SeparationMode, addrs: &[u32], at_s: i64) {
        for t in [at_s - 10, at_s - 5, at_s] {
            let plots: Vec<RadarReport> = addrs.iter().map(|a| plot(*a, t * S)).collect();
            feed(m, &plots, &[SensorFeed::Up], t * S);
        }
    }

    fn latest(m: &SeparationMode, address: u32) -> Option<(u16, i64)> {
        m.last
            .binary_search_by_key(&address, |r| r.address)
            .ok()
            .and_then(|at| {
                let held = m.last[at].held().iter().rev();
                held.max_by_key(|r| r.latest_ns)
                    .map(|l| (l.sensor, l.latest_ns))
            })
    }

    // Derivation: with no minimum below 5 NM nothing reads a record, so none is reserved, a plot
    // is taken into no table and none is counted as unrecorded.
    // REQ: OA-CA-092
    #[test]
    fn a_preset_with_no_minimum_below_5_nm_reserves_no_table() {
        let mut none = cfg();
        none.volumes = [vol(9260.0, 0, 23_000, 10_000_000); MAX_VOLUMES];
        assert!(!oa_ca::has_reduced_minimum(&none));
        let mut m = SeparationMode::new(&none, 8);
        m.apply(TrackChange::Began { key: 1, at_ns: S });
        m.end_late_run(1, 0, S);
        m.fail_adsb(1, S);
        let mut tables = 0;
        m.visit_tables(&mut |_, _| tables += 1);
        assert_eq!(tables, 7);
        assert_eq!(m.room(), (0, 0));
        assert_eq!((m.late.capacity(), m.adsb.capacity()), (0, 0));
        assert_eq!((m.unrecorded(), m.adsb_unrecorded()), (0, 0));
    }

    // REQ: OA-CA-070
    #[test]
    fn a_track_is_eligible_only_inside_the_area_with_a_fresh_plot_from_a_radar_that_is_up() {
        let mut m = mode();
        warm(&mut m, &[1], 100);
        let here = |addr| row(addr, 0.1, 0.1, 10_000.0);
        assert_eq!(m.verdict(&here(1)), Verdict::Eligible);
        // No plot from any radar for the address: ISR, ADS-B only included.
        assert_eq!(m.verdict(&here(2)), Verdict::Isr);
        // Outside every 3 NM area, or with no altitude, the mode does not apply.
        assert_eq!(m.verdict(&row(1, 5.0, 0.1, 10_000.0)), Verdict::NotInArea);
        assert_eq!(m.verdict(&row(1, 0.1, 0.1, f32::NAN)), Verdict::Isr);
        // FL 230 is eligible, above it is not.
        assert_eq!(m.verdict(&row(1, 0.1, 0.1, 23_000.0)), Verdict::Eligible);
        assert_eq!(m.verdict(&row(1, 0.1, 0.1, 23_001.0)), Verdict::Isr);
        // 0.6 degree of latitude is 36 NM, 0.7 degree is 42 NM.
        assert_eq!(m.verdict(&row(1, 0.6, 0.0, 10_000.0)), Verdict::Eligible);
        assert_eq!(m.verdict(&row(1, 0.7, 0.0, 10_000.0)), Verdict::Isr);
        // A radar that is not up is no basis, whatever its plots say.
        for state in [SensorFeed::Degraded, SensorFeed::Lost, SensorFeed::Unseen] {
            feed(&mut m, &[], &[state], 100 * S);
            assert_eq!(m.verdict(&here(1)), Verdict::Isr, "{state:?}");
        }
        // The plot is fresh for two scans and not for a third.
        feed(&mut m, &[], &[SensorFeed::Up], 110 * S);
        assert_eq!(m.verdict(&here(1)), Verdict::Eligible);
        feed(&mut m, &[], &[SensorFeed::Up], 110 * S + 1);
        assert_eq!(m.verdict(&here(1)), Verdict::Isr);
    }

    // REQ: OA-CA-070
    #[test]
    fn the_range_limit_is_strictly_under_40_nm() {
        assert_eq!(RANGE_LIMIT_M, 74_080.0);
        assert!(within_range(RANGE_LIMIT_M - 0.001, RANGE_LIMIT_M));
        assert!(!within_range(RANGE_LIMIT_M, RANGE_LIMIT_M));
        assert!(!within_range(RANGE_LIMIT_M + 0.001, RANGE_LIMIT_M));
        assert!(within_range(0.0, RANGE_LIMIT_M));
        // Through the geodesic: a point 40 NM north is not eligible, one 1 m short of it is.
        let mut m = mode();
        warm(&mut m, &[1], 100);
        let site = LatLon::new(0.0, 0.0).unwrap();
        let at = |metres: f64| {
            let p = wgs84().direct(site, 0.0, metres).unwrap().position;
            row(1, p.lat(), p.lon(), 10_000.0)
        };
        assert_eq!(m.verdict(&at(RANGE_LIMIT_M - 1.0)), Verdict::Eligible);
        assert_eq!(m.verdict(&at(RANGE_LIMIT_M + 1.0)), Verdict::Isr);
    }

    // Derivation: (0.1, 0.1) is inside the 3 NM area and (5.0, 0.1) outside it. With no altitude
    // neither track is eligible. The one inside is where a minimum below 5 NM can apply, so it is
    // held, tagged, counted and has no ring; the one outside is held and neither tagged nor
    // counted.
    // REQ: OA-CA-070, OA-DSP-140
    #[test]
    fn a_track_with_no_altitude_where_a_minimum_can_apply_is_held_tagged_and_counted() {
        let mut m = mode();
        warm(&mut m, &[1, 2], 100);
        let mut rows = [row(1, 0.1, 0.1, f32::NAN), row(2, 5.0, 0.1, f32::NAN)];
        m.classify(&mut rows);
        assert_eq!(rows[0].flags, oa_ca::F_SEP_INELIGIBLE);
        assert_eq!(rows[1].flags, oa_ca::F_SEP_INELIGIBLE);
        assert!(m.is_isr(1) && !m.is_ring(1) && !m.is_eligible(1));
        assert!(!m.is_isr(2));
        assert_eq!(m.isr_tracks(), 1);
    }

    // REQ: OA-CA-070
    #[test]
    fn a_track_above_the_band_inside_a_three_mile_area_is_not_eligible() {
        // The band ends at FL 230. A pair at 24,000 and 22,000 ft has a mean of 23,000, inside
        // the band, so the pair's minimum is 3 NM; the upper track must be held at 5 NM.
        let mut m = mode();
        warm(&mut m, &[1, 2], 100);
        let mut rows = [
            row(1, 0.1, 0.1, 24_000.0),
            row(2, 0.1, 0.1, 22_000.0),
            row(3, 5.0, 0.1, 24_000.0),
        ];
        m.classify(&mut rows);
        assert_eq!(
            rows[0].flags & oa_ca::F_SEP_INELIGIBLE,
            oa_ca::F_SEP_INELIGIBLE
        );
        assert_eq!(rows[1].flags, 0, "the lower track is eligible");
        assert_eq!(
            rows[2].flags,
            oa_ca::F_SEP_INELIGIBLE,
            "outside any 3 NM area a track is not eligible"
        );
        assert_eq!(m.isr_tracks(), 1);
        assert!(m.is_eligible(2) && !m.is_eligible(1));
        // The pair is raised in the cycle: 7,000 m apart is clear at 3 NM and an alert at 5 NM.
        assert!(oa_ca::in_three_nm_area(&cfg(), 0, 0, 23_000.0));
        assert_eq!(
            oa_ca::pair_minima(&cfg(), 0, 0, Some(23_000.0), true).0,
            oa_ca::FIVE_NM_M
        );
    }

    // REQ: OA-CA-070
    #[test]
    fn a_track_below_the_floor_of_the_band_inside_the_area_gets_the_radar_check() {
        // The only 3 NM volume starts at 5,000 ft. A pair at 3,000 and 7,000 ft has a mean of
        // 5,000, inside the band, so the track at 3,000 ft must be judged where it is.
        let mut c = cfg();
        c.volumes[0].alt_lo_ft = 5000;
        let mut m = SeparationMode::new(&c, ROOM);
        m.sites.push(site_view(RANGE_LIMIT_M));
        m.keep_ns = PERIOD * FRESH_SCANS;
        warm(&mut m, &[1], 100);
        assert_eq!(m.verdict(&row(1, 0.1, 0.1, 3000.0)), Verdict::Eligible);
        assert_eq!(m.verdict(&row(2, 0.1, 0.1, 3000.0)), Verdict::Isr);
        assert_eq!(m.verdict(&row(2, 0.1, 0.1, 7000.0)), Verdict::Isr);
        assert_eq!(m.verdict(&row(1, 0.1, 0.1, 7000.0)), Verdict::Eligible);
        // Outside the area it makes no difference what the altitude is.
        assert_eq!(m.verdict(&row(2, 5.0, 0.1, 3000.0)), Verdict::NotInArea);
        let mut rows = [row(2, 0.1, 0.1, 3000.0), row(3, 0.1, 0.1, 7000.0)];
        m.classify(&mut rows);
        assert_eq!(m.isr_tracks(), 2);
    }

    // REQ: OA-CA-070
    #[test]
    fn the_newest_plot_is_kept_and_an_old_record_is_dropped() {
        let mut m = mode();
        m.sites.push(m.sites[0]);
        let on = |sensor, time_ns| RadarReport {
            sensor,
            ..plot(1, time_ns)
        };
        let up = [SensorFeed::Up; 2];
        feed(&mut m, &[on(0, 100 * S), on(1, 99 * S)], &up, 100 * S);
        assert_eq!(
            latest(&m, 1),
            Some((0, 100 * S)),
            "an older plot does not replace it"
        );
        feed(&mut m, &[on(1, 101 * S)], &up, 101 * S);
        assert_eq!(latest(&m, 1), Some((1, 101 * S)));
        // Each radar keeps its own latest plot of the address (OA-CA-092).
        feed(&mut m, &[on(0, 101 * S)], &up, 101 * S);
        assert_eq!(m.last[0].held().len(), 2);
        assert_eq!(latest(&m, 1).map(|l| l.1), Some(101 * S));
        // A record exactly as old as the keep time stays; one nanosecond older goes.
        feed(&mut m, &[], &up, 101 * S + PERIOD * FRESH_SCANS);
        assert_eq!(latest(&m, 1).map(|l| l.1), Some(101 * S));
        feed(&mut m, &[], &up, 101 * S + PERIOD * FRESH_SCANS + 1);
        assert!(m.last.is_empty());
    }

    // REQ: OA-CA-070
    #[test]
    fn a_frame_marks_the_isr_rows_and_counts_them_and_lists_the_eligible() {
        let mut m = mode();
        warm(&mut m, &[1, 3], 100);
        let mut rows = [
            row(1, 0.1, 0.1, 10_000.0),
            row(2, 0.1, 0.1, 10_000.0),
            row(3, 0.1, 0.1, 30_000.0),
            row(4, 5.0, 0.1, 10_000.0),
        ];
        m.classify(&mut rows);
        let marked: Vec<bool> = rows
            .iter()
            .map(|r| r.flags & oa_ca::F_SEP_INELIGIBLE != 0)
            .collect();
        assert_eq!(marked, [false, true, true, true], "outside an area too");
        assert_eq!(m.isr_tracks(), 2);
        assert!(m.is_eligible(1));
        assert!(!m.is_eligible(2) && !m.is_eligible(3) && !m.is_eligible(4));
        // The next frame starts again, and the mark is the frame's.
        feed(&mut m, &[], &[SensorFeed::Lost], 100 * S);
        let mut rows = [row(1, 0.1, 0.1, 10_000.0)];
        m.classify(&mut rows);
        assert_eq!((m.isr_tracks(), m.is_eligible(1)), (1, false));
    }

    // REQ: OA-CA-070
    #[test]
    fn without_a_three_mile_area_nothing_is_marked() {
        let mut c = cfg();
        c.n_volumes = 0;
        let mut m = SeparationMode::new(&c, ROOM);
        let mut rows = [row(1, 0.1, 0.1, 10_000.0), row(2, 0.1, 0.1, 30_000.0)];
        m.classify(&mut rows);
        assert_eq!((rows[0].flags, rows[1].flags, m.isr_tracks()), (0, 0, 0));
        // A volume of 5 NM or more is not an area either.
        for h_m in [oa_ca::FIVE_NM_M, 12_000.0] {
            let mut c = cfg();
            c.volumes[0].h_m = h_m;
            let mut m = SeparationMode::new(&c, ROOM);
            m.classify(&mut rows);
            assert_eq!((rows[0].flags, rows[1].flags, m.isr_tracks()), (0, 0, 0));
        }
    }

    // REQ: OA-CA-070
    #[test]
    fn the_record_never_grows_and_plots_over_its_room_are_counted() {
        let room = 8;
        let mut m = mode_with(room);
        let reserved = (m.last.capacity(), m.eligible.capacity());
        assert!(reserved.0 >= room && reserved.1 >= room);
        let many: Vec<RadarReport> = (0..11).map(|a| plot(a, 100 * S)).collect();
        feed(&mut m, &many, &[SensorFeed::Up], 100 * S);
        assert_eq!(m.last.len(), reserved.0);
        assert_eq!(m.unrecorded(), 11 - reserved.0 as u64);
        // The record is sorted by address whatever the arrival order.
        assert!(m.last.windows(2).all(|w| w[0].address < w[1].address));
        // A known address still updates when the record is full, and the room is the same.
        feed(&mut m, &[plot(0, 101 * S)], &[SensorFeed::Up], 101 * S);
        assert_eq!(latest(&m, 0), Some((0, 101 * S)));
        // Frames, however many rows, add no room.
        let mut rows: Vec<CaTrack> = (0..room as u32)
            .map(|a| row(a, 0.1, 0.1, 10_000.0))
            .collect();
        for _ in 0..3 {
            m.classify(&mut rows);
        }
        assert_eq!((m.last.capacity(), m.eligible.capacity()), reserved);
    }

    // REQ: OA-CA-070
    #[test]
    fn a_checkpoint_copy_carries_the_record_and_goes_on_alike() {
        let mut a = mode();
        warm(&mut a, &[1, 2], 100);
        let mut rows = [row(1, 0.1, 0.1, 10_000.0), row(2, 0.1, 0.1, 10_000.0)];
        a.classify(&mut rows);
        let mut b = a.checkpoint_clone().unwrap();
        assert_eq!(b.last, a.last);
        assert_eq!(
            (b.last.capacity(), b.eligible.capacity()),
            (a.last.capacity(), a.eligible.capacity())
        );
        // The same frames to both give the same marks and counts, and the same record.
        for (t, plots) in [
            (103, vec![plot(2, 103 * S), plot(3, 103 * S)]),
            (150, vec![]),
        ] {
            for m in [&mut a, &mut b] {
                feed(m, &plots, &[SensorFeed::Up], t * S);
            }
            let (mut ra, mut rb) = (rows, rows);
            a.classify(&mut ra);
            b.classify(&mut rb);
            assert_eq!(ra, rb);
            assert_eq!(
                (a.isr_tracks(), a.last.clone()),
                (b.isr_tracks(), b.last.clone())
            );
        }
        assert_eq!(a.last.len(), 0);
    }

    // REQ: OA-CA-092
    #[test]
    fn five_radars_taking_turns_do_not_keep_a_track_at_isr_for_good() {
        // Derivation: five 5 s radars give a plot a second apart. Four places: the fifth radar
        // does not push out one that is on time, so the four build their runs and the track is
        // eligible from the third round on.
        let mut m = mode();
        for _ in 0..4 {
            m.sites.push(m.sites[0]);
        }
        let up = [SensorFeed::Up; 5];
        for second in 100..130 {
            let sensor = u16::try_from(second % 5).unwrap();
            let one = RadarReport {
                sensor,
                ..plot(1, second * S)
            };
            feed(&mut m, &[one], &up, second * S);
            assert_eq!(eligible_now(&m), second >= 110, "second {second}");
        }
        let mut held: Vec<u16> = m.last[0].held().iter().map(|r| r.sensor).collect();
        held.sort_unstable();
        assert_eq!(held, [0, 1, 2, 3]);
    }

    // REQ: OA-CA-092
    #[test]
    fn a_radar_with_a_run_is_kept_over_one_without() {
        // Radars 0 to 2 have runs; radar 3 gave one plot and is late: the fifth takes its place
        // and no other.
        let mut m = mode();
        for _ in 0..4 {
            m.sites.push(m.sites[0]);
        }
        let up = [SensorFeed::Up; 5];
        let on = |sensor, t: i64| RadarReport {
            sensor,
            ..plot(1, t * S)
        };
        feed(&mut m, &[on(3, 100)], &up, 100 * S);
        for t in [101, 106] {
            feed(&mut m, &[on(0, t), on(1, t), on(2, t)], &up, t * S);
        }
        // 7.5 s after radar 3's plot it is not yet late, so nothing is replaced.
        feed(&mut m, &[on(4, 107)], &up, 107 * S);
        assert!(m.last[0].held().iter().any(|r| r.sensor == 3));
        feed(&mut m, &[on(4, 108)], &up, 108 * S);
        let mut held: Vec<u16> = m.last[0].held().iter().map(|r| r.sensor).collect();
        held.sort_unstable();
        assert_eq!(held, [0, 1, 2, 4]);
    }

    // ---- OA-CA-089: the kind of radar and the 60 NM limit ----

    /// A configuration whose 3 NM area is 4 degrees wide, so that 60 NM from the radar is inside it.
    fn wide_cfg() -> CaConfig {
        let mut c = cfg();
        c.volumes[0] = vol(oa_ca::THREE_NM_M, 0, 23_000, 40_000_000);
        c
    }

    /// A mode over the wide area with two radars at the origin: sensor 0 of kind `Other`, sensor 1 an MSSR.
    fn two_kinds() -> SeparationMode {
        let mut m = SeparationMode::new(&wide_cfg(), ROOM);
        m.sites.push(site_view(range_limit_of(RadarKind::Other)));
        m.sites.push(site_view(range_limit_of(RadarKind::Mssr)));
        m.keep_ns = PERIOD * FRESH_SCANS;
        m
    }

    fn north_of_site(metres: f64, addr: u32) -> CaTrack {
        let site = LatLon::new(0.0, 0.0).unwrap();
        let p = wgs84().direct(site, 0.0, metres).unwrap().position;
        row(addr, p.lat(), p.lon(), 10_000.0)
    }

    // REQ: OA-CA-089
    #[test]
    fn an_mssr_radar_has_a_60_nm_limit_and_every_other_kind_keeps_40() {
        assert_eq!(MSSR_RANGE_LIMIT_M, 111_120.0);
        assert_eq!(range_limit_of(RadarKind::Mssr), 60.0 * 1852.0);
        assert_eq!(range_limit_of(RadarKind::Other), RANGE_LIMIT_M);
        assert!(within_range(MSSR_RANGE_LIMIT_M - 0.001, MSSR_RANGE_LIMIT_M));
        assert!(!within_range(MSSR_RANGE_LIMIT_M, MSSR_RANGE_LIMIT_M));
        let mut m = two_kinds();
        let up = [SensorFeed::Up; 2];
        let on = |address, sensor| RadarReport {
            sensor,
            ..plot(address, 100 * S)
        };
        // Address 1 is on the other kind, address 2 on the MSSR; each has had its plots in a row.
        for t in [90, 95, 100] {
            let at = t * S;
            let plots = [
                RadarReport {
                    time_ns: at,
                    ..on(1, 0)
                },
                RadarReport {
                    time_ns: at,
                    ..on(2, 1)
                },
            ];
            feed(&mut m, &plots, &up, at);
        }
        let verdicts = |m: &SeparationMode, metres: f64| {
            (
                m.verdict(&north_of_site(metres, 1)),
                m.verdict(&north_of_site(metres, 2)),
            )
        };
        // At 50 NM the MSSR serves 3 NM and the other kind does not.
        assert_eq!(verdicts(&m, 50.0 * NM_M), (Verdict::Isr, Verdict::Eligible));
        // 1 m short of 40 NM and 1 m past it, for both kinds.
        assert_eq!(
            verdicts(&m, RANGE_LIMIT_M - 1.0),
            (Verdict::Eligible, Verdict::Eligible)
        );
        assert_eq!(
            verdicts(&m, RANGE_LIMIT_M + 1.0),
            (Verdict::Isr, Verdict::Eligible)
        );
        // At 60 NM the MSSR's limit is strict, as 5-5-4 words it ("less than 60 miles").
        assert_eq!(
            verdicts(&m, MSSR_RANGE_LIMIT_M - 1.0),
            (Verdict::Isr, Verdict::Eligible)
        );
        assert_eq!(
            verdicts(&m, MSSR_RANGE_LIMIT_M + 1.0),
            (Verdict::Isr, Verdict::Isr)
        );
    }

    // ---- OA-CA-092: reliability beyond the feed state ----

    fn plots_at(m: &mut SeparationMode, times_s: &[f64]) {
        for t in times_s {
            let at = (t * S as f64) as i64;
            feed(m, &[plot(1, at)], &[SensorFeed::Up], at);
        }
    }

    fn eligible_now(m: &SeparationMode) -> bool {
        m.verdict(&row(1, 0.1, 0.1, 10_000.0)) == Verdict::Eligible
    }

    // REQ: OA-CA-092
    #[test]
    fn a_missed_scan_ends_a_tracks_eligibility_until_two_plots_follow_in_a_row() {
        // Derivation: the scan is 5 s and a gap is a plot more than 1.5 scans (7.5 s) after the
        // previous one. A track new to the record needs two plots after its first.
        let mut m = mode();
        plots_at(&mut m, &[100.0]);
        assert!(!eligible_now(&m), "the first plot of a new track");
        plots_at(&mut m, &[105.0]);
        assert!(!eligible_now(&m), "one plot after the first");
        plots_at(&mut m, &[110.0]);
        assert!(eligible_now(&m), "two plots in a row after the first");
        plots_at(&mut m, &[117.5]);
        assert!(eligible_now(&m), "exactly 1.5 scans after is not a gap");
        // One nanosecond past the limit is a gap: the run is 0 and the track is held at 5 NM.
        feed(
            &mut m,
            &[plot(1, 125 * S + 1)],
            &[SensorFeed::Up],
            125 * S + 1,
        );
        assert!(!eligible_now(&m), "the plot after a gap");
        plots_at(&mut m, &[130.0]);
        assert!(!eligible_now(&m), "one plot after the gap is not enough");
        plots_at(&mut m, &[135.0]);
        assert!(eligible_now(&m), "two plots in a row after the gap");
        // A gap of two scans, the freshness limit: the record is kept and the gap is seen.
        plots_at(&mut m, &[145.0]);
        assert!(!eligible_now(&m));
        plots_at(&mut m, &[150.0, 155.0]);
        assert!(eligible_now(&m));
        // A gap over two scans: the record has gone, and the plot is a new track's.
        plots_at(&mut m, &[165.001]);
        assert!(m
            .last
            .iter()
            .all(|r| r.held().iter().all(|radar| radar.run == 0)));
        assert!(
            !eligible_now(&m),
            "a record that was dropped is a new track"
        );
    }

    /// The radar plots of one track, one each scan for 60 scans and each received `delay_ns(k)`
    /// after its time, read by frames a second apart only. Returns the verdict of each frame from
    /// the one that has had three plots on, with the radar plots judged late or not by the rule,
    /// and without it: what was read before the rule, when only the frame's clock ended a run.
    fn late_radar(period: i64, delay_ns: impl Fn(i64) -> i64) -> Vec<(bool, bool)> {
        let mut modes = [mode(), mode()];
        for m in &mut modes {
            m.sites[0].period_ns = period;
            // With a 12 s radar on the table too a record is kept for 24 s, so the pruning of
            // old plots does not end a 4.7 s radar's run for it.
            m.keep_ns = 12 * S * FRESH_SCANS;
        }
        let (mut next, mut verdicts) = (0_i64, Vec::new());
        for second in 0..300 {
            let now = second * S;
            let mut plots = Vec::new();
            while next < 60 && next * period + delay_ns(next) <= now {
                let at = next * period;
                plots.push(RadarReport {
                    late: plot_is_late(at, at + delay_ns(next), period),
                    ..plot(1, at)
                });
                next += 1;
            }
            feed(&mut modes[0], &plots, &[SensorFeed::Up], now);
            for p in &mut plots {
                p.late = false;
            }
            feed(&mut modes[1], &plots, &[SensorFeed::Up], now);
            if (3..60).contains(&next) {
                verdicts.push((eligible_now(&modes[0]), eligible_now(&modes[1])));
            }
        }
        verdicts
    }

    // REQ: OA-CA-092
    #[test]
    fn a_radar_steadily_late_gives_one_minimum_and_not_one_that_comes_and_goes() {
        // Derivation: a plot received no more than a scan less one second after its time reaches
        // a frame within a scan of it, so the newest is never older than 2 scans and the track is
        // eligible from the third plot on. A later one counts for nothing: 5 NM throughout.
        for period_ms in [4_700_i64, 12_000] {
            let period = period_ms * S / 1000;
            for tenths in 0..=130_i64 {
                let delay = tenths * S / 10;
                let verdicts = late_radar(period, |_| delay);
                let expect = delay <= period - S;
                let case = (period_ms, tenths);
                assert!(!verdicts.is_empty(), "{case:?}");
                assert!(
                    verdicts.iter().all(|&(now, _)| now == expect),
                    "{case:?}: {verdicts:?}"
                );
                assert!(
                    verdicts.iter().all(|&(now, before)| before || !now),
                    "{case:?}: eligible where it was not"
                );
            }
        }
    }

    // REQ: OA-CA-092
    #[test]
    fn the_late_plot_rule_makes_no_track_eligible_that_was_not_without_it() {
        for period_ms in [4_700_i64, 12_000] {
            let period = period_ms * S / 1000;
            let mut fewer = 0;
            for seed in 0..200_u64 {
                let delay = |k: i64| {
                    let mixed = (seed * 1_000 + k as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
                    (mixed >> 20) as i64 % (period + 2 * S)
                };
                for (now, before) in late_radar(period, delay) {
                    assert!(before || !now, "{period_ms} {seed}");
                    fewer += i32::from(before && !now);
                }
            }
            assert!(fewer > 0, "{period_ms}: no case where the rule acted");
        }
    }

    // Derivation: a 5 s radar. A late plot is not the first of a run, so the on-time plot after it
    // is, at a count of 0; and one a gap after the latest restarts nothing, so the latest and the
    // count of the last on-time plot stand.
    // REQ: OA-CA-092
    #[test]
    fn a_late_plot_is_not_the_first_of_a_run_and_restarts_none() {
        let late = |time_ns| RadarReport {
            late: true,
            ..plot(1, time_ns)
        };
        let up = [SensorFeed::Up];
        let held = |m: &SeparationMode| {
            m.last.first().map_or(Vec::new(), |r| {
                r.held()
                    .iter()
                    .map(|run| (run.run, run.latest_ns, run.counted_ns))
                    .collect()
            })
        };
        // With no run yet.
        let mut m = mode();
        feed(&mut m, &[late(100 * S)], &up, 100 * S);
        assert_eq!(held(&m), []);
        feed(&mut m, &[plot(1, 105 * S)], &up, 105 * S);
        assert_eq!(held(&m), [(0, 105 * S, 105 * S)]);
        // A gap after the latest.
        feed(&mut m, &[late(114 * S)], &up, 114 * S);
        assert_eq!(held(&m), [(0, 105 * S, 105 * S)]);
        // The fusion's plots are told first and applied after: the same, and another radar's and
        // a later plot of the same radar are taken.
        let applied = |m: &mut SeparationMode, sensor, at_ns| {
            m.apply(TrackChange::Applied(AppliedReport {
                key: 1,
                source: AppliedSource::Radar(sensor),
                at_ns,
                lat_e7: plot(1, at_ns).lat_e7,
                lon_e7: plot(1, at_ns).lon_e7,
                low_quality: false,
                altitude: ReportedAltitude::NONE,
            }));
        };
        let mut m = mode();
        m.sites.push(m.sites[0]);
        feed(&mut m, &[], &up, 100 * S);
        m.end_late_run(1, 0, 100 * S);
        applied(&mut m, 0, 100 * S);
        assert_eq!(held(&m), []);
        applied(&mut m, 1, 100 * S);
        applied(&mut m, 0, 105 * S);
        assert_eq!(held(&m), [(0, 100 * S, 100 * S), (0, 105 * S, 105 * S)]);
        // With no room to remember it, no radar's plot up to its time counts.
        let mut m = mode();
        m.late = Vec::new();
        feed(&mut m, &[], &up, 100 * S);
        m.end_late_run(1, 0, 100 * S);
        applied(&mut m, 0, 100 * S);
        assert_eq!(held(&m), []);
    }

    // REQ: OA-CA-092
    #[test]
    fn a_duplicate_plot_adds_nothing_and_a_late_one_is_ignored_and_a_radar_has_its_own_run() {
        let mut m = mode();
        m.sites.push(m.sites[0]);
        let on = |sensor, time_ns| RadarReport {
            sensor,
            ..plot(1, time_ns)
        };
        let up = [SensorFeed::Up; 2];
        // The first plot, one 5 s on, the same plot again, and an older one: the run is 1.
        feed(
            &mut m,
            &[
                on(0, 100 * S),
                on(0, 105 * S),
                on(0, 105 * S),
                on(0, 104 * S),
            ],
            &up,
            105 * S,
        );
        assert_eq!(
            (m.last[0].radars[0].run, m.last[0].radars[0].latest_ns),
            (1, 105 * S)
        );
        // Another radar's first plot starts a run of its own at 0 and leaves the first radar's.
        feed(&mut m, &[on(1, 110 * S)], &up, 110 * S);
        assert_eq!(m.last[0].held().len(), 2);
        assert_eq!(
            (m.last[0].radars[0].sensor, m.last[0].radars[0].run),
            (0, 1)
        );
        assert_eq!(
            (m.last[0].radars[1].sensor, m.last[0].radars[1].run),
            (1, 0)
        );
        assert!(!eligible_now(&m));
        // A plot of a radar the table does not hold is not kept.
        feed(&mut m, &[on(7, 115 * S)], &up, 115 * S);
        assert_eq!(m.last[0].held().len(), 2);
        assert!(!eligible_now(&m));
    }

    // REQ: OA-CA-092
    #[test]
    fn a_radars_first_plot_never_takes_another_radars_run() {
        // Derivation: A (5 s) has its run of 2 and is eligible. The 12 s radar B gives its first
        // plot while A is still fresh, then A goes quiet and stale: B alone has a run of 0 and
        // does not make the track eligible; B needs two plots of its own. The old code kept one
        // run for the address and gave B's first plot A's run, so B was eligible at once.
        let mut m = mode();
        m.sites.push(SiteView {
            period_ns: 12 * S,
            ..m.sites[0]
        });
        m.keep_ns = 12 * S * FRESH_SCANS;
        let up = [SensorFeed::Up; 2];
        let on = |sensor, time_ns| RadarReport {
            sensor,
            ..plot(1, time_ns)
        };
        feed(&mut m, &[on(0, 100 * S)], &up, 100 * S);
        feed(&mut m, &[on(0, 105 * S)], &up, 105 * S);
        feed(&mut m, &[on(0, 110 * S)], &up, 110 * S);
        assert!(eligible_now(&m), "A has a run of 2");
        feed(&mut m, &[on(1, 112 * S)], &up, 112 * S);
        assert!(eligible_now(&m), "A is still fresh");
        // A is stale 10 s and one nanosecond after its last plot; B has one plot.
        feed(&mut m, &[], &up, 120 * S + 1);
        assert!(!eligible_now(&m), "B alone, one plot");
        feed(&mut m, &[on(1, 124 * S)], &up, 124 * S);
        assert!(!eligible_now(&m), "B alone, two plots");
        feed(&mut m, &[on(1, 136 * S)], &up, 136 * S);
        assert!(eligible_now(&m), "B has two plots after its first");
        // The same with A lost: B's run is its own.
        feed(
            &mut m,
            &[on(0, 140 * S)],
            &[SensorFeed::Lost, SensorFeed::Up],
            140 * S,
        );
        assert!(eligible_now(&m));
    }

    // REQ: OA-CA-092, OA-CA-089
    #[test]
    fn an_mssr_and_a_non_mssr_radar_in_overlapping_coverage_stay_eligible_every_scan() {
        // Derivation: a track 50 NM from an MSSR (60 NM) and 30 NM from another radar (40 NM):
        // each radar's own limit applies to its own plots, so the track is eligible by the MSSR
        // alone while it keeps its run, and a plot of the other radar neither ends that nor
        // replaces it. The old code judged only the latest plot's radar, so the track flickered
        // with whichever radar's plot came last.
        let mut m = two_kinds();
        let up = [SensorFeed::Up; 2];
        let t = north_of_site(50.0 * NM_M, 1);
        // Both radars give a plot every scan, the 40 NM radar's last in the list, so the old
        // "latest plot" was always the radar that cannot make the track eligible.
        for step in 0..8 {
            let at = (100 + step * 5) * S;
            let plots = [1, 0].map(|sensor| RadarReport {
                sensor,
                ..plot(1, at)
            });
            feed(&mut m, &plots, &up, at);
            let expect = if step >= 2 {
                Verdict::Eligible
            } else {
                Verdict::Isr
            };
            assert_eq!(m.verdict(&t), expect, "scan {step}");
        }
        // The 40 NM radar alone, with its own run, does not make the track eligible: it is 50 NM
        // out. Without the MSSR's plots the track is held once the MSSR is stale.
        feed(&mut m, &[], &[SensorFeed::Up, SensorFeed::Lost], 140 * S);
        assert_eq!(m.verdict(&t), Verdict::Isr, "the MSSR is lost");
    }

    // REQ: OA-CA-092
    #[test]
    fn the_run_is_judged_by_each_radars_own_period() {
        // A 12 s radar (en route) gives a plot every 12 s: no gap; a 5 s radar's 12 s is one.
        let mut m = mode();
        m.sites.push(SiteView {
            period_ns: 12 * S,
            ..m.sites[0]
        });
        m.keep_ns = 12 * S * FRESH_SCANS;
        let up = [SensorFeed::Up; 2];
        let on = |sensor, time_ns| RadarReport {
            sensor,
            ..plot(1, time_ns)
        };
        feed(
            &mut m,
            &[on(1, 100 * S), on(1, 112 * S), on(1, 124 * S)],
            &up,
            124 * S,
        );
        assert_eq!(m.last[0].radars[0].run, RUN_NEEDED);
        assert!(eligible_now(&m));
        // 18 s is exactly 1.5 of its scans (not a gap); one nanosecond more is one.
        feed(&mut m, &[on(1, 142 * S)], &up, 142 * S);
        assert_eq!(m.last[0].radars[0].run, RUN_NEEDED);
        feed(&mut m, &[on(1, 160 * S + 1)], &up, 160 * S + 1);
        assert_eq!(m.last[0].radars[0].run, 0);
    }

    // Derivation: 48 s typed for a scan of 4.8 s would make evidence of 96 s. Two scans of the
    // slowest radar, 12 s, are 24 s, and no period makes a plot or an altitude last longer.
    // REQ: OA-CA-092
    #[test]
    fn no_period_makes_a_plot_or_an_altitude_last_longer_than_24_s() {
        assert_eq!(MAX_PLOT_AGE_NS, 24 * S);
        for (period_ds, limit_s) in [(48, 9.6), (50, 10.0), (120, 24.0), (125, 24.0), (480, 24.0)] {
            let period = i64::from(period_ds) * S / 10;
            let limit = (limit_s * S as f64) as i64;
            assert_eq!(plot_age_limit_ns(period), limit, "{period_ds}");
        }
        assert_eq!(plot_age_limit_ns(i64::MAX), 24 * S);
        let slow = || {
            let mut m = SeparationMode::new(&cfg(), ROOM);
            m.set_sites(
                &crate::radar_input::parse_sites(
                    format!(
                        "{}\n1\t0\tA\t0.0\t0.0\t0.0\t48.0\t60\t0\t0\n",
                        crate::radar_input::SITES_HEADER
                    )
                    .as_bytes(),
                )
                .unwrap(),
            );
            // A plot every 5 s, as the radar really turns; each counts half a stated scan, 24 s,
            // after the last counted.
            for t in (100..=150).step_by(5) {
                feed(&mut m, &[plot(1, t * S)], &[SensorFeed::Up], t * S);
            }
            assert!(eligible_now(&m));
            m
        };
        let mut m = slow();
        m.advance(174 * S);
        assert!(eligible_now(&m), "24 s old");
        m.advance(174 * S + 1);
        assert!(!eligible_now(&m), "older");
        // The altitude alone grows old.
        let mut m = slow();
        for t in (155..=174).step_by(5).chain([174, 175]) {
            plots_only(&mut m, t, NONE_ALT, None);
            assert_eq!(eligible_now(&m), t <= 174, "{t}");
        }
        // A plot over 24 s after the last is not within a scan and a half of it, whatever the
        // period says: the run starts again.
        let mut m = slow();
        feed(&mut m, &[plot(1, 175 * S)], &[SensorFeed::Up], 175 * S);
        assert!(!eligible_now(&m));
    }

    // Derivation: a plot has to be received a second sooner than a scan after its time, and a
    // period of 1 s or less leaves none.
    // REQ: OA-CA-092
    #[test]
    fn a_site_with_a_period_of_one_second_or_less_never_makes_a_track_eligible() {
        for (period, delay, late) in [
            (S, 0, true),
            (S / 10, 0, true),
            (S / 10, -S, true),
            (S + 1, 0, false),
            (S + 1, 2, true),
            (5 * S, 4 * S, false),
            (5 * S, 4 * S + 1, true),
        ] {
            assert_eq!(
                plot_is_late(100 * S, 100 * S + delay, period),
                late,
                "{period} {delay}"
            );
        }
        for (period, eligible) in [(S, false), (5 * S / 4, true)] {
            let mut m = mode();
            m.sites[0].period_ns = period;
            for k in 0..8 {
                let at = 100 * S + k * period;
                let late = plot_is_late(at, at, period);
                let p = RadarReport {
                    late,
                    ..plot(1, at)
                };
                feed(&mut m, &[p], &[SensorFeed::Up], at);
            }
            assert_eq!(eligible_now(&m), eligible, "{period}");
        }
    }

    // ---- OA-CA-090, OA-CA-093: ADS-B and multilateration ----

    fn adsb_mode(validated: bool) -> SeparationMode {
        // No radar at all: a session with ADS-B only.
        let mut m = SeparationMode::new(&cfg(), ROOM);
        m.set_settings(SeparationSettings {
            basis: Basis::Radar,
            adsb_validated: validated,
            feed_labels_non_direct: validated,
        });
        m
    }

    /// Reports 1 s apart from `from_s` for `count` reports, then the mode's clock at the last.
    fn adsb_run(m: &mut SeparationMode, from_s: i64, count: i64, low: bool) {
        for i in 0..count {
            adsb(m, 1, ReportKind::Direct, (from_s + i) * S, low);
        }
    }

    // REQ: OA-CA-090
    #[test]
    fn adsb_is_a_basis_for_three_miles_only_when_the_areas_are_declared_validated() {
        let mut m = adsb_mode(false);
        adsb_run(&mut m, 100, 8, false);
        assert_eq!(m.settings(), SeparationSettings::default());
        assert_eq!(m.verdict(&row(1, 0.1, 0.1, 10_000.0)), Verdict::Isr);
        m.set_settings(SeparationSettings {
            basis: Basis::Radar,
            adsb_validated: true,
            feed_labels_non_direct: true,
        });
        assert_eq!(m.verdict(&row(1, 0.1, 0.1, 10_000.0)), Verdict::Eligible);
        // No report for the address: ISR, whatever the setting.
        assert_eq!(m.verdict(&row(2, 0.1, 0.1, 10_000.0)), Verdict::Isr);
        // FL 230 is eligible, above it is not; outside the 3 NM area the mode does not apply.
        assert_eq!(m.verdict(&row(1, 0.1, 0.1, 23_000.0)), Verdict::Eligible);
        assert_eq!(m.verdict(&row(1, 0.1, 0.1, 23_001.0)), Verdict::Isr);
        assert_eq!(m.verdict(&row(1, 5.0, 0.1, 10_000.0)), Verdict::NotInArea);
        // ADS-B needs no radar: the session of this test has none.
        assert!(!m.has_sites());
    }

    // REQ: OA-CA-090
    #[test]
    fn adsb_needs_both_the_validated_areas_and_the_labelled_feed() {
        let mut m = adsb_mode(false);
        adsb_run(&mut m, 100, 8, false);
        for (adsb_validated, feed_labels_non_direct, verdict) in [
            (false, false, Verdict::Isr),
            (true, false, Verdict::Isr),
            (false, true, Verdict::Isr),
            (true, true, Verdict::Eligible),
        ] {
            m.set_settings(SeparationSettings {
                basis: Basis::Radar,
                adsb_validated,
                feed_labels_non_direct,
            });
            assert_eq!(
                m.verdict(&row(1, 0.1, 0.1, 10_000.0)),
                verdict,
                "areas {adsb_validated}, feed {feed_labels_non_direct}"
            );
        }
    }

    // REQ: OA-CA-090
    #[test]
    fn an_adsb_report_is_fresh_for_six_seconds_and_a_run_needs_five_reports_in_a_row() {
        let mut m = adsb_mode(true);
        // A new address needs five passing reports in a row, the first included.
        let here = row(1, 0.1, 0.1, 10_000.0);
        adsb_run(&mut m, 100, 1, false);
        assert_eq!(m.verdict(&here), Verdict::Isr, "the first report");
        adsb_run(&mut m, 101, 3, false);
        assert_eq!(m.verdict(&here), Verdict::Isr, "four reports");
        adsb_run(&mut m, 104, 1, false);
        assert_eq!(m.verdict(&here), Verdict::Eligible, "five reports");
        m.advance(110 * S);
        assert_eq!(m.verdict(&here), Verdict::Eligible, "6 s old is fresh");
        m.advance(110 * S + 1);
        assert_eq!(
            m.verdict(&here),
            Verdict::Isr,
            "one nanosecond older is not"
        );
        // A first report that fails the bar starts with no run, and each report that passes
        // adds one; the fifth passing report is the first that is eligible, as for a new address.
        let mut m = adsb_mode(true);
        adsb(&mut m, 1, ReportKind::Direct, 100 * S, true);
        assert_eq!(m.verdict(&here), Verdict::Isr);
        for i in 1..=5 {
            adsb(&mut m, 1, ReportKind::Direct, (100 + i) * S, false);
            let expect = if i >= i64::from(ADSB_RUN_NEEDED) {
                Verdict::Eligible
            } else {
                Verdict::Isr
            };
            assert_eq!(m.verdict(&here), expect, "{i} passing reports");
        }
    }

    // REQ: OA-CA-090
    #[test]
    fn a_gap_of_more_than_three_seconds_or_one_report_below_the_bar_starts_the_run_again() {
        let here = row(1, 0.1, 0.1, 10_000.0);
        let mut m = adsb_mode(true);
        adsb_run(&mut m, 100, 5, false);
        assert_eq!(m.verdict(&here), Verdict::Eligible);
        // Exactly 3 s after the last (104 s) is not a gap.
        adsb(&mut m, 1, ReportKind::Direct, 107 * S, false);
        assert_eq!(m.verdict(&here), Verdict::Eligible);
        // One nanosecond more is: the report starts the run at 1 and four more make five.
        adsb(&mut m, 1, ReportKind::Direct, 110 * S + 1, false);
        assert_eq!(m.verdict(&here), Verdict::Isr);
        for i in 1..=3 {
            adsb(&mut m, 1, ReportKind::Direct, 110 * S + 1 + i * S, false);
            assert_eq!(m.verdict(&here), Verdict::Isr, "{i} after the gap");
        }
        adsb(&mut m, 1, ReportKind::Direct, 114 * S + 1, false);
        assert_eq!(m.verdict(&here), Verdict::Eligible, "five passing in a row");
        // One report that fails the bar: not eligible then, and five passing reports follow.
        adsb(&mut m, 1, ReportKind::Direct, 115 * S + 1, true);
        assert_eq!(m.verdict(&here), Verdict::Isr);
        for i in 1..=4 {
            adsb(&mut m, 1, ReportKind::Direct, 115 * S + 1 + i * S, false);
            assert_eq!(m.verdict(&here), Verdict::Isr, "{i} after the failure");
        }
        adsb(&mut m, 1, ReportKind::Direct, 120 * S + 1, false);
        assert_eq!(m.verdict(&here), Verdict::Eligible);
        // An older passing report (out of order) changes nothing; an older failing one ends the
        // run, as any direct report below the bar does.
        adsb(&mut m, 1, ReportKind::Direct, 100 * S, false);
        assert_eq!(m.verdict(&here), Verdict::Eligible);
        adsb(&mut m, 1, ReportKind::Direct, 100 * S, true);
        assert_eq!(m.verdict(&here), Verdict::Isr);
    }

    // REQ: OA-CA-093
    #[test]
    fn rebroadcast_and_multilateration_reports_are_never_a_basis_for_three_miles() {
        // Derivation: JO 7210.3EE 3-6-2c, targets derived from WAM may not be used for 3 mile
        // separation in the En Route Automation System; ADS-R and TIS-B are not the aircraft's own
        // transmission, and no source states a condition for them. Only the direct kind counts.
        let here = row(1, 0.1, 0.1, 10_000.0);
        for kind in [
            ReportKind::Adsr,
            ReportKind::Tisb,
            ReportKind::Mlat,
            ReportKind::Other,
        ] {
            let mut m = adsb_mode(true);
            for i in 0..10 {
                adsb(&mut m, 1, kind, (100 + i) * S, false);
            }
            assert_eq!(m.verdict(&here), Verdict::Isr, "{kind:?}");
            assert!(m.adsb.is_empty(), "{kind:?} leaves no record");
        }
        let mut m = adsb_mode(true);
        adsb_run(&mut m, 100, 6, false);
        assert_eq!(m.verdict(&here), Verdict::Eligible);
        // A multilateration report after direct ones does not refresh, break or replace them.
        adsb(&mut m, 1, ReportKind::Mlat, 111 * S, true);
        assert_eq!(m.adsb[0].latest_ns, 105 * S);
        m.advance(111 * S + 1);
        assert_eq!(
            m.verdict(&here),
            Verdict::Isr,
            "the direct report is over 6 s old"
        );
    }

    // REQ: OA-CA-090
    #[test]
    fn the_adsb_record_never_grows_is_kept_while_fresh_and_counts_what_it_could_not_hold() {
        let room = 4;
        let mut m = SeparationMode::new(&cfg(), room);
        let reserved = m.adsb.capacity();
        assert!(reserved >= room);
        for a in 0..(reserved as u32 + 3) {
            adsb(&mut m, a, ReportKind::Direct, 100 * S, false);
        }
        assert_eq!(m.adsb.capacity(), reserved);
        assert_eq!(m.adsb.len(), reserved);
        assert_eq!(m.adsb_unrecorded(), 3);
        assert!(m.adsb.windows(2).all(|w| w[0].address < w[1].address));
        // A known address still updates when the table is full.
        adsb(&mut m, 0, ReportKind::Direct, 101 * S, false);
        assert_eq!(m.adsb[0].latest_ns, 101 * S);
        // A record exactly as old as a fresh report stays; one nanosecond older goes.
        m.advance(107 * S);
        assert_eq!(m.adsb.len(), 1);
        m.advance(107 * S + 1);
        assert!(m.adsb.is_empty());
        assert_eq!(m.adsb.capacity(), reserved);
    }

    // ---- OA-CA-091: track-based mode ----

    // REQ: OA-CA-091
    #[test]
    fn track_based_mode_drops_the_range_limit_and_keeps_every_other_condition() {
        // Derivation: JO 7110.65BB 5-5-4d3(a) and JO 7210.3EE 8-2-1c replace the 40 NM and 60 NM
        // conditions by the track-based mode; the reliability of the targets (b) and the flight
        // level stay.
        let mut m = two_kinds();
        for t in [90, 95, 100] {
            feed(&mut m, &[plot(1, t * S)], &[SensorFeed::Up; 2], t * S);
        }
        let far = north_of_site(100.0 * NM_M, 1);
        assert_eq!(m.verdict(&far), Verdict::Isr, "radar-based: beyond 40 NM");
        m.set_settings(SeparationSettings {
            basis: Basis::Track,
            adsb_validated: false,
            feed_labels_non_direct: false,
        });
        assert_eq!(m.verdict(&far), Verdict::Eligible);
        assert_eq!(
            m.verdict(&north_of_site(200.0 * NM_M, 1)),
            Verdict::Eligible
        );
        // Everything else still holds: the flight level, a radar not up, a plot not fresh, a
        // track with no plot, and a scan gap.
        let mut high = far;
        high.alt_ft = 23_001.0;
        assert_eq!(m.verdict(&high), Verdict::Isr);
        assert_eq!(m.verdict(&north_of_site(100.0 * NM_M, 2)), Verdict::Isr);
        feed(&mut m, &[], &[SensorFeed::Degraded; 2], 100 * S);
        assert_eq!(m.verdict(&far), Verdict::Isr);
        feed(&mut m, &[], &[SensorFeed::Up; 2], 110 * S + 1);
        assert_eq!(m.verdict(&far), Verdict::Isr);
        feed(&mut m, &[plot(1, 120 * S)], &[SensorFeed::Up; 2], 120 * S);
        assert_eq!(
            m.verdict(&far),
            Verdict::Isr,
            "a plot after a gap is a new track's"
        );
    }

    // REQ: OA-CA-091
    #[test]
    fn the_track_is_read_over_its_radar_and_its_adsb_together() {
        let mut m = two_kinds();
        m.set_settings(SeparationSettings {
            basis: Basis::Track,
            adsb_validated: true,
            feed_labels_non_direct: true,
        });
        let far = north_of_site(100.0 * NM_M, 1);
        // Neither source: ISR. ADS-B alone: eligible. A stale ADS-B and a fresh plot: eligible.
        assert_eq!(m.verdict(&far), Verdict::Isr);
        adsb_run(&mut m, 100, 6, false);
        m.advance(105 * S);
        assert_eq!(m.verdict(&far), Verdict::Eligible);
        feed(&mut m, &[], &[SensorFeed::Up; 2], 130 * S);
        assert_eq!(m.verdict(&far), Verdict::Isr, "ADS-B 25 s old");
        for t in [120, 125, 130] {
            let second = RadarReport {
                sensor: 1,
                ..plot(1, t * S)
            };
            feed(&mut m, &[second], &[SensorFeed::Up; 2], t * S);
        }
        assert_eq!(m.verdict(&far), Verdict::Eligible);
        // In radar-based mode the same track is held by the range.
        m.set_settings(SeparationSettings {
            basis: Basis::Radar,
            adsb_validated: false,
            feed_labels_non_direct: false,
        });
        assert_eq!(m.verdict(&far), Verdict::Isr);
    }

    // ---- OA-DSP-181: the list for the data block's tag ----

    // REQ: OA-DSP-181
    #[test]
    fn the_isr_rows_are_listed_for_the_tag_and_the_list_never_grows() {
        let mut m = mode();
        warm(&mut m, &[1], 100);
        let mut rows = [
            row(1, 0.1, 0.1, 10_000.0),
            row(2, 0.1, 0.1, 10_000.0),
            row(3, 5.0, 0.1, 10_000.0),
            row(4, 0.1, 0.1, 30_000.0),
        ];
        let reserved = m.isr_addrs.capacity();
        m.classify(&mut rows);
        assert_eq!(m.isr_addrs, [2, 4]);
        assert!(m.is_isr(2) && m.is_isr(4));
        assert!(
            !m.is_isr(1) && !m.is_isr(3),
            "eligible and outside the area"
        );
        assert_eq!(m.isr_tracks(), 2);
        // The next frame starts again.
        feed(&mut m, &[], &[SensorFeed::Lost], 100 * S);
        m.classify(&mut rows);
        assert_eq!(m.isr_addrs, [1, 2, 4]);
        assert_eq!(m.isr_addrs.capacity(), reserved);
        // More ISR rows than room: counted, never grown, and the count is still the frame's.
        let mut few = SeparationMode::new(&cfg(), 2);
        let room = few.isr_addrs.capacity();
        let mut many: Vec<CaTrack> = (0..room as u32 + 2)
            .map(|a| row(a, 0.1, 0.1, 10_000.0))
            .collect();
        few.classify(&mut many);
        assert_eq!(few.isr_addrs.len(), room);
        assert_eq!(few.isr_addrs.capacity(), room);
        assert_eq!(few.isr_untagged(), 2);
        assert_eq!(few.isr_tracks() as usize, room + 2);
    }

    // REQ: OA-DSP-181
    #[test]
    fn the_clock_only_moves_forward_and_a_checkpoint_copy_carries_the_new_tables() {
        let mut a = adsb_mode(true);
        a.set_sites(
            &crate::radar_input::parse_sites(
                format!(
                    "{}\n1\t0\tM\t0.0\t0.0\t30.0\t5\t200\t0\t0\tMSSR\n",
                    crate::radar_input::SITES_HEADER_KIND
                )
                .as_bytes(),
            )
            .unwrap(),
        );
        assert_eq!(a.sites[0].range_limit_m, MSSR_RANGE_LIMIT_M);
        adsb_run(&mut a, 100, 6, false);
        a.advance(105 * S);
        a.advance(50 * S);
        assert_eq!(a.now_ns, 105 * S, "the clock never moves back");
        let mut rows = [row(1, 0.1, 0.1, 10_000.0), row(2, 0.1, 0.1, 10_000.0)];
        a.classify(&mut rows);
        let b = a.checkpoint_clone().unwrap();
        assert_eq!(b.adsb, a.adsb);
        assert_eq!(b.isr_addrs, a.isr_addrs);
        assert_eq!(b.settings(), a.settings());
        assert_eq!(
            (b.adsb.capacity(), b.isr_addrs.capacity()),
            (a.adsb.capacity(), a.isr_addrs.capacity())
        );
        assert!(b.is_isr(2) && b.is_eligible(1));
    }

    // REQ: OA-CA-092
    #[test]
    fn the_plot_clock_never_moves_back() {
        // Derivation: `note` took the clock from its argument, so a plot batch stamped earlier
        // than a record already held (a frame or a report at 100 s, then a batch at 40 s) moved
        // the mode's clock back and aged every record negative, never stale. `advance` and
        // `note_adsb` already took the later of the two.
        let mut m = mode();
        warm(&mut m, &[1], 100);
        feed(&mut m, &[], &[SensorFeed::Up], 40 * S);
        assert_eq!(m.now_ns, 100 * S);
        assert!(eligible_now(&m));
        feed(&mut m, &[plot(2, 41 * S)], &[SensorFeed::Up], 41 * S);
        assert_eq!(m.now_ns, 100 * S);
        // The record of the plot stamped 41 s is already stale at the clock's 100 s and goes.
        feed(&mut m, &[], &[SensorFeed::Up], 100 * S);
        assert_eq!(latest(&m, 2), None);
    }

    // REQ: OA-CA-092, OA-CA-090
    #[test]
    fn a_track_the_tracker_dropped_or_restarted_takes_its_radar_and_adsb_records_with_it() {
        // Derivation: the records are the tracker's track's evidence, so a restart ends them and
        // a track no longer held loses them; an aircraft that returns, or another on the same
        // address, builds its own runs.
        let mut m = mode();
        m.set_settings(SeparationSettings {
            basis: Basis::Radar,
            adsb_validated: true,
            feed_labels_non_direct: true,
        });
        warm(&mut m, &[1, 2], 100);
        for a in [1, 2] {
            for i in 0..6 {
                adsb(&mut m, a, ReportKind::Direct, (96 + i) * S, false);
            }
        }
        let (one, two) = (row(1, 0.1, 0.1, 10_000.0), row(2, 0.1, 0.1, 10_000.0));
        assert_eq!(m.verdict(&one), Verdict::Eligible);
        m.apply(TrackChange::Began {
            key: 1,
            at_ns: 101 * S,
        });
        assert_eq!(
            m.verdict(&one),
            Verdict::Isr,
            "restarted: both records gone"
        );
        assert_eq!(m.verdict(&two), Verdict::Eligible);
        assert!(m.last.iter().all(|r| r.address != 1 || r.held().is_empty()));
        assert!(m.adsb.iter().all(|r| r.address != 1 || r.run == 0));
        // A plot timed before the new filter began was applied to the old one.
        feed(&mut m, &[plot(1, 100 * S)], &[SensorFeed::Up], 101 * S);
        assert!(m.last.iter().all(|r| r.address != 1 || r.held().is_empty()));
        // The tracker holds no track of 2 any more.
        m.retain_tracks(|address| address == 3);
        assert!(m.last.is_empty() && m.adsb.is_empty());
        assert_eq!(m.verdict(&two), Verdict::Isr, "dropped: both records gone");
        // Records of an address the tracker still holds stay.
        warm(&mut m, &[3], 120);
        m.retain_tracks(|address| address == 3);
        assert_eq!(m.last.len(), 1);
    }

    // ---- rule A: 3 NM is earned ----

    // REQ: OA-CA-070
    #[test]
    fn a_pair_straddling_the_edge_of_an_area_is_held_at_five_miles() {
        // Derivation: the area ends at 1 degree. Aircraft 1 just inside has its radar run,
        // aircraft 2 just outside has none: the pair's midpoint is inside the area, so only the
        // mark on the outside track holds it at 5 NM; it is neither counted nor tagged. A track
        // with no altitude inside the area is held, tagged and counted.
        let mut m = mode();
        // The edge is 60 NM from the radar: track-based mode, so the range does not come into it.
        m.set_settings(SeparationSettings {
            basis: Basis::Track,
            ..SeparationSettings::default()
        });
        warm(&mut m, &[1], 100);
        let mut rows = [
            row(1, 0.999, 0.1, 10_000.0),
            row(2, 1.001, 0.1, 10_000.0),
            row(3, 0.1, 0.1, f32::NAN),
        ];
        m.classify(&mut rows);
        assert_eq!(
            rows.map(|r| r.flags),
            [0, oa_ca::F_SEP_INELIGIBLE, oa_ca::F_SEP_INELIGIBLE]
        );
        assert_eq!(m.isr_tracks(), 1);
        assert!(!m.is_isr(2) && m.is_isr(3) && m.is_eligible(1));
    }

    // REQ: OA-CA-070
    #[test]
    fn with_no_three_mile_volume_nothing_is_marked() {
        let mut c = cfg();
        c.volumes[0].h_m = oa_ca::FIVE_NM_M;
        let mut m = SeparationMode::new(&c, ROOM);
        let mut rows = [row(1, 0.1, 0.1, 10_000.0), row(2, 5.0, 0.1, f32::NAN)];
        m.classify(&mut rows);
        assert_eq!(rows.map(|r| r.flags), [0, 0]);
    }

    // ---- rule B: evidence is what the tracker applied ----

    // REQ: OA-CA-070
    #[test]
    fn range_needs_both_the_plots_position_and_the_tracks() {
        let mut m = mode();
        // The plot is measured 42 NM north of the radar, the track is 36 NM north.
        for t in [90, 95, 100] {
            let far = RadarReport {
                lat_e7: 7_000_000,
                lon_e7: 0,
                ..plot(1, t * S)
            };
            feed(&mut m, &[far], &[SensorFeed::Up], t * S);
        }
        assert_eq!(m.verdict(&row(1, 0.6, 0.0, 10_000.0)), Verdict::Isr);
        // A plot inside with the track outside is no better; both inside are.
        warm(&mut m, &[1], 115);
        assert_eq!(m.verdict(&row(1, 0.7, 0.0, 10_000.0)), Verdict::Isr);
        assert_eq!(m.verdict(&row(1, 0.6, 0.0, 10_000.0)), Verdict::Eligible);
    }

    // REQ: OA-CA-092
    #[test]
    fn a_burst_of_one_scan_counts_once() {
        // Derivation: a half scan is 2.5 s. Three plots inside one scan add nothing.
        let mut m = mode();
        plots_at(&mut m, &[100.0, 100.001, 101.0, 102.499]);
        assert_eq!(m.last[0].radars[0].run, 0);
        plots_at(&mut m, &[102.5]);
        assert_eq!(m.last[0].radars[0].run, 1);
        assert!(!eligible_now(&m));
    }

    // REQ: OA-CA-092
    #[test]
    fn a_plot_is_as_old_as_its_own_time_not_as_its_receipt() {
        let mut m = mode();
        for t in [90, 95, 100] {
            feed(&mut m, &[plot(1, t * S)], &[SensorFeed::Up], (t + 4) * S);
        }
        assert!(eligible_now(&m), "the latest plot is 4 s old");
        m.note(&[], &[SensorFeed::Up], 110 * S + 1);
        assert!(
            !eligible_now(&m),
            "over two scans old, however late it came"
        );
    }

    // REQ: OA-CA-092
    #[test]
    fn without_the_fusion_a_plot_is_applied_only_to_a_track_of_its_address_within_a_mile() {
        let mut m = mode();
        for t in [90, 95, 100] {
            m.note(&[plot(1, t * S), plot(2, t * S)], &[SensorFeed::Up], t * S);
            // Track 1 is 1 NM and a little more from its plot; address 2 has no track.
            m.apply_plots(|address, _| {
                (address == 1).then(|| track_there((0.1 + 1.02 / 60.0, 0.1)))
            });
        }
        assert!(m.last.is_empty());
        for t in [105, 110, 115] {
            m.note(&[plot(1, t * S)], &[SensorFeed::Up], t * S);
            m.apply_plots(|_, _| Some(track_there((0.1 + 0.99 / 60.0, 0.1))));
            m.note_altitude(1, t * S);
        }
        assert!(eligible_now(&m));
    }

    // REQ: OA-CA-092, OA-CA-090
    #[test]
    fn a_clock_step_drops_all_evidence_and_a_radar_key_is_never_eligible() {
        let mut m = adsb_mode(true);
        adsb_run(&mut m, 100, 6, false);
        adsb(&mut m, KEY_RADAR_BASE, ReportKind::Direct, 105 * S, false);
        assert_eq!(m.adsb.len(), 1, "a radar key has no record");
        assert_eq!(
            m.verdict(&row(KEY_RADAR_BASE, 0.1, 0.1, 10_000.0)),
            Verdict::Isr
        );
        m.apply(TrackChange::ClockStepped { back: true });
        assert!(m.adsb.is_empty() && m.last.is_empty());
        m.advance(50 * S);
        assert_eq!(m.now_ns, 50 * S, "the clock follows the tracker's step");
    }

    // REQ: OA-CA-090
    #[test]
    fn a_report_below_the_bar_ends_the_run_though_the_tracker_never_took_it() {
        // Derivation: the failing report is told from the input. A passing report no newer than
        // it, applied afterwards (a fusion applies late), does not count; five newer ones do.
        let here = row(1, 0.1, 0.1, 10_000.0);
        let mut m = adsb_mode(true);
        adsb_run(&mut m, 100, 6, false);
        m.fail_adsb(1, 108 * S);
        assert_eq!(m.verdict(&here), Verdict::Isr);
        adsb_run(&mut m, 104, 5, false);
        assert_eq!(m.adsb[0].run, 0);
        adsb_run(&mut m, 109, 4, false);
        assert_eq!(m.verdict(&here), Verdict::Isr);
        adsb_run(&mut m, 113, 1, false);
        assert_eq!(m.verdict(&here), Verdict::Eligible);
    }

    // REQ: OA-CA-090
    #[test]
    fn a_burst_of_adsb_reports_counts_once() {
        let here = row(1, 0.1, 0.1, 10_000.0);
        let mut m = adsb_mode(true);
        for i in 0..20 {
            adsb(
                &mut m,
                1,
                ReportKind::Direct,
                100 * S + i * 20_000_000,
                false,
            );
        }
        assert_eq!((m.adsb[0].run, m.verdict(&here)), (1, Verdict::Isr));
        for i in 1..=4 {
            adsb(
                &mut m,
                1,
                ReportKind::Direct,
                100 * S + i * ADSB_SPACING_NS + 380_000_000,
                false,
            );
        }
        assert_eq!(m.verdict(&here), Verdict::Eligible);
    }

    // REQ: OA-CA-090, OA-CA-091
    #[test]
    fn a_settings_file_names_each_setting_once_and_the_status_says_them() {
        let text = |b, a, f| {
            format!("{SETTINGS_HEADER}\nbasis={b}\nadsb_areas_validated={a}\nfeed_labels_non_direct={f}\n")
        };
        let read = parse_settings(text("track", "yes", "no").as_bytes()).unwrap();
        assert_eq!(
            read,
            SeparationSettings {
                basis: Basis::Track,
                adsb_validated: true,
                feed_labels_non_direct: false,
            }
        );
        for bad in [
            text("sideways", "yes", "no"),
            text("radar", "true", "no"),
            text("radar", "yes", "no") + "basis=radar\n",
            text("radar", "yes", "no") + "other=1\n",
            format!("{SETTINGS_HEADER}\nbasis=radar\n"),
            "basis=radar\n".to_owned(),
        ] {
            assert!(parse_settings(bad.as_bytes()).is_err(), "{bad:?}");
        }
        let line = |s| oa_display::core::text::text_str(&settings_text(s)).to_owned();
        assert_eq!(line(SeparationSettings::default()), "SEP RADAR");
        assert_eq!(line(read), "SEP TRACK +ADSB AREAS");
        let mut m = mode();
        assert_eq!(m.configured(), None);
        m.set_settings(read);
        assert_eq!(m.configured(), Some(read));
    }

    /// Plots of address 1 applied to a track that is there at 5,000 ft, with no report of its
    /// altitude.
    fn plots_only(m: &mut SeparationMode, at_s: i64, alt_ft: i32, track_alt: Option<(f64, f64)>) {
        let mut p = plot(1, at_s * S);
        p.alt_ft = alt_ft;
        m.note(&[p], &[SensorFeed::Up], at_s * S);
        m.apply_plots(|_, _| {
            Some(TrackAt {
                alt: track_alt,
                ..track_there((0.1, 0.1))
            })
        });
    }

    // Derivation: the altitude is at most as old as the evidence may be, 2 scans of 5 s for a radar
    // and 6 s for ADS-B; the plots and reports go on without one.
    // REQ: OA-CA-070
    #[test]
    fn an_altitude_older_than_the_evidence_may_be_is_not_at_or_below_flight_level_230() {
        let mut m = mode();
        for t in [90, 95, 100] {
            plots_only(&mut m, t, NONE_ALT, None);
        }
        assert!(!eligible_now(&m), "no altitude ever: its age is unknown");
        m.note_altitude(1, 100 * S);
        assert!(eligible_now(&m));
        for t in [105, 110] {
            plots_only(&mut m, t, NONE_ALT, None);
        }
        assert!(eligible_now(&m), "two scans old");
        m.advance(111 * S);
        assert!(
            !eligible_now(&m),
            "older than two scans, the plots still coming"
        );
        // ADS-B: the reports go on and carry no altitude.
        let mut m = mode();
        m.set_settings(SeparationSettings {
            basis: Basis::Radar,
            adsb_validated: true,
            feed_labels_non_direct: true,
        });
        for t in 100..105 {
            adsb(&mut m, 1, ReportKind::Direct, t * S, false);
        }
        assert!(eligible_now(&m));
        for t in 105..=111 {
            m.advance(t * S);
            m.apply(TrackChange::Applied(AppliedReport {
                key: 1,
                source: AppliedSource::Adsb(ReportKind::Direct.sensor()),
                at_ns: t * S,
                lat_e7: 0,
                lon_e7: 0,
                low_quality: false,
                altitude: ReportedAltitude::NONE,
            }));
            assert_eq!(eligible_now(&m), t <= 110, "{t}");
        }
    }

    // Derivation: the tracker's vertical gate is 10 standard deviations: with the track's variance
    // 625 ft^2, a 100 ft step and 5 ft base, sqrt(625 + 833.3 + 25) = 38.5 ft, a gate of 385 ft.
    // REQ: OA-CA-092
    #[test]
    fn without_the_fusion_a_plot_whose_altitude_is_not_the_tracks_is_applied_to_nothing() {
        let level = Some((5000.0, 625.0));
        for (alt, track, applied) in [
            (5000, level, true),
            (5300, level, true),
            (4700, level, true),
            (5400, level, false),
            (4600, level, false),
            (8000, level, false),
            (5000, None, false),
            (NONE_ALT, level, true),
            (NONE_ALT, None, true),
        ] {
            let mut m = mode();
            for t in [90, 95, 100] {
                plots_only(&mut m, t, alt, track);
                m.note_altitude(1, t * S);
            }
            assert_eq!(eligible_now(&m), applied, "{alt} {track:?}");
        }
    }

    // REQ: OA-CA-070, OA-DSP-140
    #[test]
    fn the_ring_is_only_where_conflict_alert_would_use_three_miles_for_the_aircraft() {
        // An area of 4 NM: eligible there, and no ring.
        let mut four = cfg();
        four.volumes[0].h_m = 4.0 * 1852.0;
        // A 3 NM area below 9,000 ft: at 10,000 ft the default's 5 NM holds there.
        let mut low = cfg();
        low.volumes[0].alt_hi_ft = 9_000;
        // A 4 NM area before the 3 NM one over the same place: the first holds.
        let mut first = cfg();
        first.volumes[1] = first.volumes[0];
        first.volumes[0].h_m = 4.0 * 1852.0;
        first.n_volumes = 2;
        for (config, ring) in [(cfg(), true), (four, false), (low, false), (first, false)] {
            let mut m = SeparationMode::new(&config, ROOM);
            m.sites.push(site_view(RANGE_LIMIT_M));
            m.keep_ns = PERIOD * FRESH_SCANS;
            warm(&mut m, &[1], 100);
            let mut rows = [row(1, 0.1, 0.1, 10_000.0)];
            m.classify(&mut rows);
            assert!(m.is_eligible(1));
            assert_eq!(m.is_ring(1), ring);
        }
    }

    // Derivation: the default volume covers every place no listed volume takes, so a default below
    // 5 NM is judged everywhere.
    // REQ: OA-CA-070
    #[test]
    fn a_default_volume_below_five_miles_is_judged_everywhere() {
        for h_m in [1300.0, oa_ca::THREE_NM_M] {
            let mut config = cfg();
            config.default_volume.h_m = h_m;
            config.n_volumes = 0;
            let mut m = SeparationMode::new(&config, ROOM);
            m.sites.push(site_view(RANGE_LIMIT_M));
            m.keep_ns = PERIOD * FRESH_SCANS;
            warm(&mut m, &[1], 100);
            let mut rows = [row(1, 0.1, 0.1, 10_000.0), row(2, 50.0, 50.0, 10_000.0)];
            m.classify(&mut rows);
            assert!(m.is_eligible(1) && !m.is_eligible(2));
            assert!(m.is_isr(2) && !m.is_isr(1));
            assert_eq!(rows[0].flags & oa_ca::F_SEP_INELIGIBLE, 0);
            assert_eq!(
                rows[1].flags & oa_ca::F_SEP_INELIGIBLE,
                oa_ca::F_SEP_INELIGIBLE
            );
        }
    }
}
