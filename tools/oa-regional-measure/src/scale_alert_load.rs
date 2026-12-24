//! How many conflict alerts are open at once, how long the worst one waits for a row of the list,
//! how many alarms the sound list would have made and how many of them were acted on, on a
//! recorded clip (rows w2-72 and w2-69). Shell (B1, B3, B7).
//!
//! The measure reads the frames of the regional runtime and changes nothing the session presents.
//! Each frame the open alerts are put in the written order of the list
//! ([`oa_ca::grade::list_order_cmp`], stable on the order the session gives them) and the first
//! [`oa_display::core::alert_list::ROWS`] have a row. An alert sounds in a frame in which its pair
//! is not diverging ([`oa_ca::grade::pair_diverging`]); a pair whose track is missing from the
//! frame sounds, since a sound is never withheld for want of data.
//!
//! A replay has no controller, so "acted on" is a proxy, stated in the report: an alert that
//! sounded, and ended because its pair left conflict (not for a ground report, a change of key or
//! the end of the clip), after at least [`ACT_MIN_NS`], the time the FAA's own nuisance criterion
//! gives a controller response to take effect (HFES 2008, Friedman-Berg, Allendoerfer and Pai).

use crate::surveillance::ObservedTrack;
use oa_ca::grade::{list_order_cmp, pair_diverging, Grade};
use oa_ca::{Alert, CaTrack, AF_GROUND_CLOSED, AF_SAME_AIRCRAFT};
use oa_display::core::alert_list::ROWS;
use std::collections::BTreeMap;

const SECOND_NS: i64 = 1_000_000_000;
/// The least life, ns, of an alert that can have been acted on: 20 s, the controller call and the
/// aircraft's first move.
pub const ACT_MIN_NS: i64 = 20 * SECOND_NS;
/// Open-alert counts above this share the last bucket of the histogram.
const HIST_TOP: usize = 32;

type Key = (u32, u32, i64);

#[derive(Clone, Copy, Debug)]
struct Live {
    start_ns: i64,
    /// The first frame in which the alert held a row.
    listed_ns: Option<i64>,
    /// The first frame in which the alert sounded.
    sounded_ns: Option<i64>,
    grade: Grade,
}

/// The accumulated load of a run.
#[derive(Clone, Debug, Default)]
pub struct AlertLoad {
    frames: u64,
    frames_with_alerts: u64,
    open_sum: u64,
    open_max: usize,
    hist: Vec<u64>,
    live: BTreeMap<Key, Live>,
    first_ns: Option<i64>,
    last_ns: i64,
    /// Alerts that held a row at once, and those that waited for one.
    listed_at_once: u64,
    listed_late: u64,
    never_listed: u64,
    worst_wait_ns: i64,
    worst_wait_open: bool,
    opened: u64,
    sounded: u64,
    by_grade: [u64; 3],
    never_sounded: u64,
    closed: u64,
    resolved: u64,
    acted: u64,
}

fn key_of(alert: &Alert) -> Key {
    (
        alert.addr_a.min(alert.addr_b),
        alert.addr_a.max(alert.addr_b),
        alert.start_ns,
    )
}

fn ca_track(track: &ObservedTrack) -> CaTrack {
    CaTrack {
        lat_deg: f64::from(track.lat_e7) / 1.0e7,
        lon_deg: f64::from(track.lon_e7) / 1.0e7,
        addr: track.address,
        vel_east_mps: (f64::from(track.east_mmps) / 1000.0) as f32,
        vel_north_mps: (f64::from(track.north_mmps) / 1000.0) as f32,
        r95_m: 0.0,
        alt_ft: f32::NAN,
        vrate_fpm: f32::NAN,
        flags: 0,
        ground: oa_ca::GROUND_UNKNOWN,
        alt_age_ds: 0,
        bound_fpm: 0,
        report_rate_q4: oa_ca::NO_REPORT_RATE,
        tracker_rate_q4: 0,
        tracker_half_q4: oa_ca::NO_TRACKER_RANGE,
    }
}

/// Whether the alert sounds in a frame of `tracks`: its pair is not diverging, or a track is missing.
pub(crate) fn sounds(alert: &Alert, tracks: &[ObservedTrack]) -> bool {
    let by_address = |address: u32| tracks.iter().find(|t| t.address == address);
    match (by_address(alert.addr_a), by_address(alert.addr_b)) {
        (Some(a), Some(b)) => !pair_diverging(&ca_track(a), &ca_track(b)),
        _ => true,
    }
}

impl AlertLoad {
    pub fn new() -> Self {
        Self {
            hist: vec![0; HIST_TOP + 1],
            ..Self::default()
        }
    }

    /// Takes one frame at `time_ns`: the alerts open in it, the tracks of the frame and the alerts
    /// that closed in it.
    pub fn frame(
        &mut self,
        time_ns: i64,
        open: &[Alert],
        tracks: &[ObservedTrack],
        closed: &[Alert],
    ) {
        self.first_ns.get_or_insert(time_ns);
        self.last_ns = time_ns;
        self.frames += 1;
        self.open_sum += open.len() as u64;
        self.open_max = self.open_max.max(open.len());
        if !open.is_empty() {
            self.frames_with_alerts += 1;
        }
        if let Some(slot) = self.hist.get_mut(open.len().min(HIST_TOP)) {
            *slot += 1;
        }
        let mut order: Vec<&Alert> = open.iter().collect();
        order.sort_by(|a, b| list_order_cmp(a, b));
        for (rank, alert) in order.iter().enumerate() {
            let live = self.live.entry(key_of(alert)).or_insert_with(|| Live {
                start_ns: alert.start_ns,
                listed_ns: None,
                sounded_ns: None,
                grade: Grade::Advisory,
            });
            let grade = oa_ca::grade::grade_now(alert);
            live.grade = live.grade.max(grade);
            if rank < ROWS && live.listed_ns.is_none() {
                live.listed_ns = Some(time_ns);
                let wait = time_ns.saturating_sub(alert.start_ns).max(0);
                if wait == 0 {
                    self.listed_at_once += 1;
                } else {
                    self.listed_late += 1;
                }
                self.worst_wait_ns = self.worst_wait_ns.max(wait);
            }
            if live.sounded_ns.is_none() && sounds(alert, tracks) {
                live.sounded_ns = Some(time_ns);
            }
        }
        // An alert not yet on a row is still waiting: its wait so far counts.
        for alert in open {
            if let Some(live) = self.live.get(&key_of(alert)) {
                if live.listed_ns.is_none() {
                    let wait = time_ns.saturating_sub(live.start_ns).max(0);
                    if wait > self.worst_wait_ns {
                        self.worst_wait_ns = wait;
                        self.worst_wait_open = true;
                    }
                }
            }
        }
        for alert in closed {
            let Some(live) = self.live.remove(&key_of(alert)) else {
                continue;
            };
            self.close(alert, live);
        }
    }

    fn close(&mut self, alert: &Alert, live: Live) {
        self.opened += 1;
        self.closed += 1;
        if live.listed_ns.is_none() {
            self.never_listed += 1;
        }
        let Some(_) = live.sounded_ns else {
            self.never_sounded += 1;
            return;
        };
        self.sounded += 1;
        if let Some(slot) = self.by_grade.get_mut(usize::from(live.grade.rank()) - 1) {
            *slot += 1;
        }
        let resolved = alert.flags & (AF_GROUND_CLOSED | AF_SAME_AIRCRAFT) == 0;
        if resolved {
            self.resolved += 1;
            if alert.end_ns.saturating_sub(alert.start_ns) >= ACT_MIN_NS {
                self.acted += 1;
            }
        }
    }

    /// Alerts still open at the end are counted as opened, and as sounded when they did.
    fn finish(&mut self) -> (u64, u64) {
        let mut open_end = 0;
        let mut open_sounded = 0;
        for live in self.live.values() {
            open_end += 1;
            if live.sounded_ns.is_some() {
                open_sounded += 1;
            }
            if live.listed_ns.is_none() {
                self.never_listed += 1;
            }
        }
        (open_end, open_sounded)
    }

    /// The report of the run.
    pub fn report(&mut self) -> String {
        let (open_end, open_sounded) = self.finish();
        let span_ns = self
            .first_ns
            .map_or(0, |first| self.last_ns - first + SECOND_NS);
        let hours = span_ns as f64 / (3600.0 * 1.0e9);
        let per_hour = |n: u64| if hours > 0.0 { n as f64 / hours } else { 0.0 };
        let pct = |part: u64, whole: u64| {
            if whole == 0 {
                String::from("n/a")
            } else {
                format!("{:.1} %", part as f64 * 100.0 / whole as f64)
            }
        };
        let sounded = self.sounded + open_sounded;
        let opened = self.opened + open_end;
        let mut out = String::from("== alert load and alarms (rows w2-72 and w2-69) ==\n");
        out.push_str(&format!(
            "frames {} ({:.4} h), frames with an alert open {} ({}), open alerts per frame: mean {:.3}, most {}\n",
            self.frames,
            hours,
            self.frames_with_alerts,
            pct(self.frames_with_alerts, self.frames),
            if self.frames > 0 { self.open_sum as f64 / self.frames as f64 } else { 0.0 },
            self.open_max
        ));
        out.push_str("open alerts in a frame\tframes\n");
        for (n, frames) in self.hist.iter().enumerate().filter(|(_, f)| **f > 0) {
            let label = if n == HIST_TOP {
                format!("{n} or more")
            } else {
                n.to_string()
            };
            out.push_str(&format!("{label}\t{frames}\n"));
        }
        out.push_str(&format!(
            "rows of the list {ROWS}; alerts that held a row in the frame they opened {}, that waited for one {}, that never held one {}; the worst wait for a row {:.1} s{}\n",
            self.listed_at_once,
            self.listed_late,
            self.never_listed,
            self.worst_wait_ns as f64 / 1.0e9,
            if self.worst_wait_open { " (an alert still waiting at the end of the clip, so at least this)" } else { "" }
        ));
        out.push_str(&format!(
            "alerts raised {opened} ({:.2} per hour); sounded {sounded} ({:.2} per hour); never sounded because the pair was diverging {}\n",
            per_hour(opened),
            per_hour(sounded),
            self.never_sounded
        ));
        out.push_str(&format!(
            "sounded by grade at the end of the alert: advisory {}, caution {}, warning {} (alerts still open at the end are not graded here)\n",
            self.by_grade.first().copied().unwrap_or(0),
            self.by_grade.get(1).copied().unwrap_or(0),
            self.by_grade.get(2).copied().unwrap_or(0)
        ));
        out.push_str(&format!(
            "acted on (a proxy: a replay has no controller): sounded, then the pair left conflict (not a ground report, a change of key or the end of the clip) after a life of at least {} s: {} of {} closed alerts that sounded ({}); the pair left conflict at any life: {} ({})\n",
            ACT_MIN_NS / SECOND_NS,
            self.acted,
            self.sounded,
            pct(self.acted, self.sounded),
            self.resolved,
            pct(self.resolved, self.sounded)
        ));
        out
    }
}
