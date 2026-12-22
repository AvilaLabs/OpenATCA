//! Separation mode: which tracks may be separated by 3 NM, and the ISR mark of those that may not
//! (OA-CA-070, OA-DSP-140). Shell (B1, B3, B7).
//!
//! The session keeps, for every aircraft address, the radar and the time of its latest radar
//! plot. The record is the session's own: the tracker's output rows carry no sensor, and nothing
//! here is part of a frame or its digest. A track inside a 3 NM separation area (a conflict-alert
//! volume whose horizontal minimum is 3 NM, `oa_ca::in_three_nm_area`) is eligible for 3 NM
//! when it is at or below FL 230, its latest radar plot is from a radar that is up and not
//! degraded and not older than [`FRESH_SCANS`] of that radar's scans, and it is within 40 NM of
//! that radar. Otherwise it is marked [`oa_ca::F_SEP_INELIGIBLE`], which raises the minimum of
//! every pair it is in to 5 NM (never lowers it), and counted as ISR. A track outside every 3 NM
//! area is neither.

use oa_ca::{CaConfig, CaTrack};
use oa_geo::{wgs84, LatLon};

use crate::radar_fusion::count_name;
use crate::radar_input::{feed_state, RadarReport, RadarSites, SensorFeed};
use oa_display::core::safety::{FeedState, FeedStatus};

/// 1 NM, metres.
const NM_M: f64 = 1852.0;
/// The range from the radar inside which a track may be separated by 3 NM, metres (OA-CA-070):
/// 7110.65 5-5-4 says less than 40 NM, so a track at exactly this range is not eligible.
pub const RANGE_LIMIT_M: f64 = 40.0 * NM_M;
/// The altitude above which a track may not be separated by 3 NM, feet (FL 230).
pub const ALTITUDE_LIMIT_FT: f64 = 23_000.0;
/// A radar's latest plot for a track must be this many of the radar's scans old at most.
pub const FRESH_SCANS: i64 = 2;

/// Where a radar is and how often it turns. A7.2: cold struct.
#[derive(Debug, Clone, Copy, PartialEq)]
struct SiteView {
    lat_deg: f64,
    lon_deg: f64,
    period_ns: i64,
    /// The name a feed line gives the radar.
    label: [u8; 8],
}

/// The latest radar plot of an address. A7.2: cold struct, 16 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Record {
    address: u32,
    sensor: u16,
    at_ns: i64,
}

/// What the mode makes of one track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Outside every 3 NM area (or no usable altitude): the mode does not apply.
    NotInArea,
    /// Inside a 3 NM area and eligible.
    Eligible,
    /// Inside a 3 NM area and not eligible: ISR.
    Isr,
}

/// Whether a distance from the radar is within the 3 NM range: strictly under [`RANGE_LIMIT_M`].
fn within_range(distance_m: f64) -> bool {
    distance_m < RANGE_LIMIT_M
}

/// The session's record of radar plots and the frame's verdicts. The record is a flat table
/// sorted by address, reserved once at the session's track capacity (`max_tracks` of the
/// surveillance profile) and never grown: an address that does not fit is counted and has no
/// record, so its track is not eligible. A7.2: cold struct (one per session).
#[derive(Debug)]
pub struct SeparationMode {
    cfg: Box<CaConfig>,
    sites: Vec<SiteView>,
    feeds: Vec<SensorFeed>,
    /// Receipt of the latest north marker of each radar, as the session last told it.
    markers: Vec<Option<i64>>,
    now_ns: i64,
    /// A record older than this can no longer make a track eligible and is dropped.
    keep_ns: i64,
    last: Vec<Record>,
    unrecorded: u64,
    isr: u32,
    eligible: Vec<u32>,
}

impl SeparationMode {
    /// A mode for `cfg`, with room for `capacity` addresses (the session's track capacity).
    pub fn new(cfg: &CaConfig, capacity: usize) -> Self {
        Self {
            cfg: Box::new(*cfg),
            sites: Vec::new(),
            feeds: Vec::new(),
            markers: Vec::new(),
            now_ns: 0,
            keep_ns: 0,
            last: Vec::with_capacity(capacity),
            unrecorded: 0,
            isr: 0,
            eligible: Vec::with_capacity(capacity),
        }
    }

    /// A copy with the same room, for a transaction checkpoint (the copy never grows either).
    pub fn checkpoint_clone(&self) -> Result<Self, String> {
        Ok(Self {
            cfg: self.cfg.clone(),
            sites: self.sites.clone(),
            feeds: self.feeds.clone(),
            markers: self.markers.clone(),
            now_ns: self.now_ns,
            keep_ns: self.keep_ns,
            last: crate::checkpoint::clone_vec(&self.last, self.last.capacity())?,
            unrecorded: self.unrecorded,
            isr: self.isr,
            eligible: crate::checkpoint::clone_vec(&self.eligible, self.eligible.capacity())?,
        })
    }

    /// Offers the record and the eligible list to the start-time prefault.
    pub(crate) fn visit_tables(
        &mut self,
        visit: &mut dyn FnMut(&'static str, &mut dyn crate::memory_guard::Prefault),
    ) {
        visit("separation.last", &mut self.last);
        visit("separation.eligible", &mut self.eligible);
    }

    /// Tells the mode where the radars are (once, when the session has a radar table).
    pub fn set_sites(&mut self, sites: &RadarSites) {
        self.sites.clear();
        for (sensor, row) in sites.rows().iter().enumerate() {
            self.sites.push(SiteView {
                lat_deg: row.lat_deg,
                lon_deg: row.lon_deg,
                period_ns: sites.period_ns(sensor),
                label: sites.label(sensor),
            });
        }
        self.feeds.reserve(self.sites.len());
        // One slot per radar, all of the table's room taken now, so noting a marker never grows it.
        self.markers.clear();
        self.markers.resize(self.sites.len(), None);
        let longest = self.sites.iter().map(|s| s.period_ns).max().unwrap_or(0);
        self.keep_ns = longest.saturating_mul(FRESH_SCANS);
    }

    /// The record as `(address, sensor, receipt)` rows, ascending by address.
    #[cfg(test)]
    pub(crate) fn snapshot(&self) -> Vec<(u32, u16, i64)> {
        self.last
            .iter()
            .map(|r| (r.address, r.sensor, r.at_ns))
            .collect()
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

    /// Takes the radar plots of a frame and the feed state of each radar at `now_ns`. Of two plots
    /// of one address at one time the later in the list stands.
    pub fn note(&mut self, reports: &[RadarReport], feeds: &[SensorFeed], now_ns: i64) {
        self.now_ns = now_ns;
        self.feeds.clear();
        self.feeds.extend_from_slice(feeds);
        let cutoff = now_ns.saturating_sub(self.keep_ns);
        self.last.retain(|r| r.at_ns >= cutoff);
        for r in reports {
            let record = Record {
                address: r.address,
                sensor: r.sensor,
                at_ns: r.receipt_ns,
            };
            match self.last.binary_search_by_key(&r.address, |x| x.address) {
                Ok(at) => {
                    if let Some(slot) = self.last.get_mut(at) {
                        if r.receipt_ns >= slot.at_ns {
                            *slot = record;
                        }
                    }
                }
                Err(at) => {
                    if self.last.len() < self.last.capacity() {
                        self.last.insert(at, record);
                    } else {
                        self.unrecorded = self.unrecorded.saturating_add(1);
                    }
                }
            }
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

    /// Tracks marked ISR in the last classified frame.
    pub fn isr_tracks(&self) -> u32 {
        self.isr
    }

    /// Whether the last classified frame had `address` inside a 3 NM area and eligible for it.
    pub fn is_eligible(&self, address: u32) -> bool {
        self.eligible.binary_search(&address).is_ok()
    }

    fn radar_ok(&self, address: u32, lat_deg: f64, lon_deg: f64) -> bool {
        let Ok(at) = self.last.binary_search_by_key(&address, |x| x.address) else {
            return false;
        };
        let Some(&Record { sensor, at_ns, .. }) = self.last.get(at) else {
            return false;
        };
        let (Some(site), Some(feed)) = (
            self.sites.get(usize::from(sensor)),
            self.feeds.get(usize::from(sensor)),
        ) else {
            return false;
        };
        if *feed != SensorFeed::Up
            || self.now_ns.saturating_sub(at_ns) > site.period_ns.saturating_mul(FRESH_SCANS)
        {
            return false;
        }
        let (Ok(a), Ok(b)) = (
            LatLon::new(site.lat_deg, site.lon_deg),
            LatLon::new(lat_deg, lon_deg),
        ) else {
            return false;
        };
        wgs84()
            .inverse(a, b)
            .is_ok_and(|d| within_range(d.distance_m))
    }

    /// The verdict on one track row. Eligibility is judged on the position alone: a track whose
    /// position is inside the area of any 3 NM volume, whatever its altitude and the volume's
    /// band, is eligible only with a good radar plot at or below FL 230, and otherwise ISR. So a
    /// pair of a track below the band and one above it (its mean altitude inside the band) is
    /// held at 5 NM unless both are eligible. A track with no usable altitude is left alone.
    pub fn verdict(&self, row: &CaTrack) -> Verdict {
        let alt = f64::from(row.alt_ft);
        if !alt.is_finite() {
            return Verdict::NotInArea;
        }
        let lat_e7 = oa_ieee::round(row.lat_deg * 1.0e7) as i32;
        let lon_e7 = oa_ieee::round(row.lon_deg * 1.0e7) as i32;
        if !oa_ca::in_three_nm_position(&self.cfg, lat_e7, lon_e7) {
            return Verdict::NotInArea;
        }
        if alt <= ALTITUDE_LIMIT_FT && self.radar_ok(row.addr, row.lat_deg, row.lon_deg) {
            Verdict::Eligible
        } else {
            Verdict::Isr
        }
    }

    /// Marks every ISR row [`oa_ca::F_SEP_INELIGIBLE`] and keeps the frame's counts. `rows` are in
    /// ascending address order, as the frame builds them.
    pub fn classify(&mut self, rows: &mut [CaTrack]) {
        self.isr = 0;
        self.eligible.clear();
        for row in rows.iter_mut() {
            match self.verdict(row) {
                Verdict::NotInArea => {}
                Verdict::Eligible => {
                    if self.eligible.len() < self.eligible.capacity() {
                        self.eligible.push(row.addr);
                    }
                }
                Verdict::Isr => {
                    row.flags |= oa_ca::F_SEP_INELIGIBLE;
                    self.isr = self.isr.saturating_add(1);
                }
            }
        }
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
            vrate_bound_fpm: oa_ca::DEFAULT_VRATE_BOUND_FPM,
        }
    }

    fn mode_with(room: usize) -> SeparationMode {
        let mut m = SeparationMode::new(&cfg(), room);
        m.sites.push(SiteView {
            lat_deg: 0.0,
            lon_deg: 0.0,
            period_ns: PERIOD,
            label: *b"SITE\0\0\0\0",
        });
        m.keep_ns = PERIOD * FRESH_SCANS;
        m
    }

    fn mode() -> SeparationMode {
        mode_with(ROOM)
    }

    fn row(addr: u32, lat: f64, lon: f64, alt: f32) -> CaTrack {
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
            alt_age_ds: 0,
            bound_fpm: 0,
            report_rate_q4: oa_ca::NO_REPORT_RATE,
            tracker_rate_q4: 0,
            tracker_half_q4: oa_ca::NO_TRACKER_RANGE,
        }
    }

    fn plot(address: u32, receipt_ns: i64) -> RadarReport {
        RadarReport {
            address,
            sensor: 0,
            receipt_ns,
        }
    }

    fn latest(m: &SeparationMode, address: u32) -> Option<(u16, i64)> {
        m.last
            .binary_search_by_key(&address, |r| r.address)
            .ok()
            .map(|at| (m.last[at].sensor, m.last[at].at_ns))
    }

    // REQ: OA-CA-070
    #[test]
    fn a_track_is_eligible_only_inside_the_area_with_a_fresh_plot_from_a_radar_that_is_up() {
        let mut m = mode();
        m.note(&[plot(1, 100 * S)], &[SensorFeed::Up], 100 * S);
        let here = |addr| row(addr, 0.1, 0.1, 10_000.0);
        assert_eq!(m.verdict(&here(1)), Verdict::Eligible);
        // No plot from any radar for the address: ISR, ADS-B only included.
        assert_eq!(m.verdict(&here(2)), Verdict::Isr);
        // Outside every 3 NM area, or with no altitude, the mode does not apply.
        assert_eq!(m.verdict(&row(1, 5.0, 0.1, 10_000.0)), Verdict::NotInArea);
        assert_eq!(m.verdict(&row(1, 0.1, 0.1, f32::NAN)), Verdict::NotInArea);
        // FL 230 is eligible, above it is not.
        assert_eq!(m.verdict(&row(1, 0.1, 0.1, 23_000.0)), Verdict::Eligible);
        assert_eq!(m.verdict(&row(1, 0.1, 0.1, 23_001.0)), Verdict::Isr);
        // 0.6 degree of latitude is 36 NM, 0.7 degree is 42 NM.
        assert_eq!(m.verdict(&row(1, 0.6, 0.0, 10_000.0)), Verdict::Eligible);
        assert_eq!(m.verdict(&row(1, 0.7, 0.0, 10_000.0)), Verdict::Isr);
        // A radar that is not up is no basis, whatever its plots say.
        for feed in [SensorFeed::Degraded, SensorFeed::Lost, SensorFeed::Unseen] {
            m.note(&[], &[feed], 100 * S);
            assert_eq!(m.verdict(&here(1)), Verdict::Isr, "{feed:?}");
        }
        // The plot is fresh for two scans and not for a third.
        m.note(&[], &[SensorFeed::Up], 110 * S);
        assert_eq!(m.verdict(&here(1)), Verdict::Eligible);
        m.note(&[], &[SensorFeed::Up], 110 * S + 1);
        assert_eq!(m.verdict(&here(1)), Verdict::Isr);
    }

    // REQ: OA-CA-070
    #[test]
    fn the_range_limit_is_strictly_under_40_nm() {
        assert_eq!(RANGE_LIMIT_M, 74_080.0);
        assert!(within_range(RANGE_LIMIT_M - 0.001));
        assert!(!within_range(RANGE_LIMIT_M));
        assert!(!within_range(RANGE_LIMIT_M + 0.001));
        assert!(within_range(0.0));
        // Through the geodesic: a point 40 NM north is not eligible, one 1 m short of it is.
        let mut m = mode();
        m.note(&[plot(1, 100 * S)], &[SensorFeed::Up], 100 * S);
        let site = LatLon::new(0.0, 0.0).unwrap();
        let at = |metres: f64| {
            let p = wgs84().direct(site, 0.0, metres).unwrap().position;
            row(1, p.lat(), p.lon(), 10_000.0)
        };
        assert_eq!(m.verdict(&at(RANGE_LIMIT_M - 1.0)), Verdict::Eligible);
        assert_eq!(m.verdict(&at(RANGE_LIMIT_M + 1.0)), Verdict::Isr);
    }

    // REQ: OA-CA-070
    #[test]
    fn a_track_above_the_band_inside_a_three_mile_area_is_not_eligible() {
        // The band ends at FL 230. A pair at 24,000 and 22,000 ft has a mean of 23,000, inside
        // the band, so the pair's minimum is 3 NM; the upper track must be held at 5 NM.
        let mut m = mode();
        m.note(
            &[plot(1, 100 * S), plot(2, 100 * S)],
            &[SensorFeed::Up],
            100 * S,
        );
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
            rows[2].flags, 0,
            "outside any 3 NM area the mode does not apply"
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
        m.sites.push(SiteView {
            lat_deg: 0.0,
            lon_deg: 0.0,
            period_ns: PERIOD,
            label: *b"SITE\0\0\0\0",
        });
        m.keep_ns = PERIOD * FRESH_SCANS;
        m.note(&[plot(1, 100 * S)], &[SensorFeed::Up], 100 * S);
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
        let on = |sensor, receipt_ns| RadarReport {
            sensor,
            ..plot(1, receipt_ns)
        };
        let up = [SensorFeed::Up; 2];
        m.note(&[on(0, 100 * S), on(1, 99 * S)], &up, 100 * S);
        assert_eq!(
            latest(&m, 1),
            Some((0, 100 * S)),
            "an older plot does not replace it"
        );
        m.note(&[on(1, 101 * S)], &up, 101 * S);
        assert_eq!(latest(&m, 1), Some((1, 101 * S)));
        // At the same time the later of the two stands.
        m.note(&[on(0, 101 * S)], &up, 101 * S);
        assert_eq!(latest(&m, 1), Some((0, 101 * S)));
        m.note(&[on(1, 101 * S)], &up, 101 * S);
        assert_eq!(latest(&m, 1), Some((1, 101 * S)));
        // A record exactly as old as the keep time stays; one nanosecond older goes.
        m.note(&[], &up, 101 * S + PERIOD * FRESH_SCANS);
        assert_eq!(latest(&m, 1), Some((1, 101 * S)));
        m.note(&[], &up, 101 * S + PERIOD * FRESH_SCANS + 1);
        assert!(m.last.is_empty());
    }

    // REQ: OA-CA-070
    #[test]
    fn a_frame_marks_the_isr_rows_and_counts_them_and_lists_the_eligible() {
        let mut m = mode();
        m.note(
            &[plot(1, 100 * S), plot(3, 100 * S)],
            &[SensorFeed::Up],
            100 * S,
        );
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
        assert_eq!(marked, [false, true, true, false]);
        assert_eq!(m.isr_tracks(), 2);
        assert!(m.is_eligible(1));
        assert!(!m.is_eligible(2) && !m.is_eligible(3) && !m.is_eligible(4));
        // The next frame starts again, and the mark is the frame's.
        m.note(&[], &[SensorFeed::Lost], 100 * S);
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
        // A volume of another minimum is not a 3 NM area either.
        let mut c = cfg();
        c.volumes[0].h_m = 4000.0;
        let mut m = SeparationMode::new(&c, ROOM);
        m.classify(&mut rows);
        assert_eq!((rows[0].flags, rows[1].flags, m.isr_tracks()), (0, 0, 0));
    }

    // REQ: OA-CA-070
    #[test]
    fn the_record_never_grows_and_plots_over_its_room_are_counted() {
        let room = 8;
        let mut m = mode_with(room);
        let reserved = (m.last.capacity(), m.eligible.capacity());
        assert!(reserved.0 >= room && reserved.1 >= room);
        let many: Vec<RadarReport> = (0..11).map(|a| plot(a, 100 * S)).collect();
        m.note(&many, &[SensorFeed::Up], 100 * S);
        assert_eq!(m.last.len(), reserved.0);
        assert_eq!(m.unrecorded(), 11 - reserved.0 as u64);
        // The record is sorted by address whatever the arrival order.
        assert!(m.last.windows(2).all(|w| w[0].address < w[1].address));
        // A known address still updates when the record is full, and the room is the same.
        m.note(&[plot(0, 101 * S)], &[SensorFeed::Up], 101 * S);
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
        a.note(
            &[plot(1, 100 * S), plot(2, 100 * S)],
            &[SensorFeed::Up],
            100 * S,
        );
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
            (120, vec![]),
        ] {
            for m in [&mut a, &mut b] {
                m.note(&plots, &[SensorFeed::Up], t * S);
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
}
