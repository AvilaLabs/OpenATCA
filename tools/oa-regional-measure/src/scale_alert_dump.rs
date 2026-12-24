//! Every conflict alert and terrain warning a clip run shows, beside the reports they were made
//! from, as tables for a count of what the alerts are (rows w4-21 and w2-54). Shell (B1, B3, B7).
//!
//! `regional-scale-load --clip FILE --alert-dump DIR` writes, at the end of the run:
//! `reports.csv` (every position and ground report taken), `ca.csv` (one row a conflict alert: the
//! frames it was shown in, the alert as first and last seen, the two tracks at its first frame),
//! `msaw.csv` (the same for a terrain warning) and `run.tsv` (totals). It only reads the events and
//! the frames; nothing the session presents changes. The tables name aircraft: they are working
//! files, and only counts taken from them are written down (`tools/measure/alert_count.py`).

use crate::input::{EventKind, NormalizedEvent};
use crate::surveillance::{ObservedTrack, SurveillanceFrame};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

const SECOND_NS: i64 = 1_000_000_000;

/// The seconds a net's alert was shown, as runs of whole seconds, both ends included.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Runs(Vec<(i64, i64)>);

impl Runs {
    pub fn add(&mut self, second: i64) {
        match self.0.last_mut() {
            Some(last) if second <= last.1 + 1 => last.1 = last.1.max(second),
            _ => self.0.push((second, second)),
        }
    }

    fn text(&self) -> String {
        let runs: Vec<String> = self.0.iter().map(|(a, b)| format!("{a}-{b}")).collect();
        runs.join(" ")
    }
}

struct CaRow {
    shown: Runs,
    first: oa_ca::Alert,
    last: oa_ca::Alert,
    /// The two tracks at the first frame the alert was shown; `None` when the frame had none.
    sides: [Option<ObservedTrack>; 2],
    grade_first: u8,
    /// The first second shown at caution or worse, and at warning; a grade never falls.
    graded_s: [Option<i64>; 2],
}

struct MsawRow {
    shown: Runs,
    first: oa_msaw::Alert,
    last: oa_msaw::Alert,
}

/// The tables of one run. A7.2: cold struct.
pub struct AlertDump {
    reports: String,
    ca: BTreeMap<(u32, u32, i64), CaRow>,
    msaw: BTreeMap<(u32, i64), MsawRow>,
    frames: u64,
    untracked_pairs: u64,
    ground_excluded: u64,
    rate_unknown_pairs: u64,
}

impl Default for AlertDump {
    fn default() -> Self {
        Self {
            reports: String::from(
                "kind,address,source_ms,lat_e7,lon_e7,alt_ft,vrate_fpm,east_mmps,north_mmps,squawk\n",
            ),
            ca: BTreeMap::new(),
            msaw: BTreeMap::new(),
            frames: 0,
            untracked_pairs: 0,
            ground_excluded: 0,
            rate_unknown_pairs: 0,
        }
    }
}

fn optional(value: Option<i32>) -> String {
    value.map_or_else(String::new, |v| v.to_string())
}

/// A track's value, empty where the frame has none.
fn known(value: i32) -> String {
    optional((value != i32::MIN).then_some(value))
}

fn side_text(track: Option<&ObservedTrack>) -> String {
    track.map_or_else(
        || ",,,,,,".to_string(),
        |t| {
            format!(
                "{},{},{},{},{},{},{}",
                t.lat_e7,
                t.lon_e7,
                known(t.altitude_ft),
                known(t.vertical_rate_fpm),
                t.east_mmps,
                t.north_mmps,
                t.r95_mm
            )
        },
    )
}

impl AlertDump {
    /// One event before the session takes it.
    pub fn note(&mut self, event: &NormalizedEvent) {
        let address = event.identity.aircraft_address;
        let ms = event.source_ns / 1_000_000;
        match event.kind {
            EventKind::Position {
                latitude_e7,
                longitude_e7,
                altitude_ft,
                east_mmps,
                north_mmps,
                vertical_rate_fpm,
                squawk,
                ..
            } => {
                let _ = writeln!(
                    self.reports,
                    "P,{address:06x},{ms},{latitude_e7},{longitude_e7},{},{},{east_mmps},{north_mmps},{}",
                    optional(altitude_ft),
                    optional(vertical_rate_fpm),
                    squawk.map_or_else(String::new, |code| format!("{code:04o}")),
                );
            }
            EventKind::Ground => {
                let _ = writeln!(self.reports, "G,{address:06x},{ms},,,,,,,");
            }
            _ => {}
        }
    }

    /// The frame just made: every alert it shows.
    pub fn frame(&mut self, s: &SurveillanceFrame) {
        let second = s.time_ns / SECOND_NS;
        self.frames += 1;
        self.untracked_pairs += s.ca_stats.untracked_pairs;
        self.ground_excluded += s.ca_stats.ground_excluded;
        self.rate_unknown_pairs += s.ca_stats.rate_unknown_pairs;
        self.conflicts(second, &s.ca_open, &s.ca_closed, &s.tracks);
        if let Some(msaw) = &s.msaw {
            self.warnings(second, &msaw.open);
        }
    }

    fn conflicts(
        &mut self,
        second: i64,
        open: &[oa_ca::Alert],
        closed: &[oa_ca::Alert],
        tracks: &[ObservedTrack],
    ) {
        let by_address: BTreeMap<u32, &ObservedTrack> =
            if open.iter().any(|a| !self.ca.contains_key(&ca_key(a))) {
                tracks.iter().map(|t| (t.address, t)).collect()
            } else {
                BTreeMap::new()
            };
        for alert in open {
            let row = self.ca.entry(ca_key(alert)).or_insert_with(|| CaRow {
                shown: Runs::default(),
                first: *alert,
                last: *alert,
                sides: [alert.addr_a, alert.addr_b]
                    .map(|address| by_address.get(&address).map(|t| **t)),
                grade_first: oa_ca::grade::grade_now(alert).rank(),
                graded_s: [None; 2],
            });
            row.shown.add(second);
            row.last = *alert;
            let grade = oa_ca::grade::grade_now(alert).rank();
            for (at, least) in row.graded_s.iter_mut().zip([2, 3]) {
                if grade >= least {
                    at.get_or_insert(second);
                }
            }
        }
        // The finished alert holds the whole life: its end and the least misses.
        for alert in closed {
            if let Some(row) = self.ca.get_mut(&ca_key(alert)) {
                row.last = *alert;
            }
        }
    }

    fn warnings(&mut self, second: i64, open: &[oa_msaw::Alert]) {
        for alert in open {
            let row = self
                .msaw
                .entry((alert.addr, alert.start_ns))
                .or_insert_with(|| MsawRow {
                    shown: Runs::default(),
                    first: *alert,
                    last: *alert,
                });
            row.shown.add(second);
            row.last = *alert;
        }
    }

    fn ca_text(&self) -> String {
        let mut out = String::from(
            "a,b,start_s,end_s,shown,grade_first,caution_s,warning_s,ttl_first_s,ttl_peak_s,min_h_miss_m,min_v_miss_ft,h_eff_first_m,v_eff_first_ft,h_eff_peak_m,v_eff_peak_ft,flags_first,flags,\
             a_lat_e7,a_lon_e7,a_alt_ft,a_vrate_fpm,a_east_mmps,a_north_mmps,a_r95_mm,\
             b_lat_e7,b_lon_e7,b_alt_ft,b_vrate_fpm,b_east_mmps,b_north_mmps,b_r95_mm\n",
        );
        for row in self.ca.values() {
            let (first, last) = (&row.first, &row.last);
            let _ = writeln!(
                out,
                "{:06x},{:06x},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
                first.addr_a,
                first.addr_b,
                first.start_ns / SECOND_NS,
                last.end_ns / SECOND_NS,
                row.shown.text(),
                row.grade_first,
                row.graded_s[0].map_or_else(String::new, |s| s.to_string()),
                row.graded_s[1].map_or_else(String::new, |s| s.to_string()),
                first.ttl_first_s,
                last.ttl_peak_s,
                last.min_h_miss_m,
                last.min_v_miss_ft,
                first.h_eff_m,
                first.v_eff_ft,
                last.h_eff_m,
                last.v_eff_ft,
                first.flags,
                last.flags,
                side_text(row.sides[0].as_ref()),
                side_text(row.sides[1].as_ref()),
            );
        }
        out
    }

    fn msaw_text(&self) -> String {
        let mut out = String::from(
            "a,start_s,end_s,shown,peak,lat_e7,lon_e7,alt_ft,vrate_fpm,speed_mps,worst_margin_ft,worst_floor_ft\n",
        );
        for row in self.msaw.values() {
            let (first, last) = (&row.first, &row.last);
            let _ = writeln!(
                out,
                "{:06x},{},{},{},{:?},{},{},{},{},{},{},{}",
                first.addr,
                first.start_ns / SECOND_NS,
                last.end_ns / SECOND_NS,
                row.shown.text(),
                last.peak,
                first.lat_e7,
                first.lon_e7,
                first.alt_ft,
                first.vrate_fpm,
                first.speed_mps,
                last.worst_margin_ft,
                last.worst_floor_ft,
            );
        }
        out
    }

    /// Writes the tables into `dir`, which is made if it is not there.
    pub fn write(
        &self,
        dir: &Path,
        level_busts: u64,
        (width, height, top_inset): (u32, u32, u32),
    ) -> Result<(), String> {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let run = format!(
            "frames\t{}\nca_alerts\t{}\nmsaw_alerts\t{}\nlevel_bust_alerts\t{level_busts}\nuntracked_pair_cycles\t{}\nground_excluded_pair_cycles\t{}\nrate_unknown_pair_cycles\t{}\nview_width_px\t{width}\nview_height_px\t{height}\nview_top_inset_px\t{top_inset}\n",
            self.frames,
            self.ca.len(),
            self.msaw.len(),
            self.untracked_pairs,
            self.ground_excluded,
            self.rate_unknown_pairs
        );
        for (name, text) in [
            ("reports.csv", &self.reports),
            ("ca.csv", &self.ca_text()),
            ("msaw.csv", &self.msaw_text()),
            ("run.tsv", &run),
        ] {
            let path = dir.join(name);
            oa_sealed::refuse(&path).map_err(|e| format!("guarded output: {e}"))?;
            fs::write(&path, text).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

fn ca_key(alert: &oa_ca::Alert) -> (u32, u32, i64) {
    (alert.addr_a, alert.addr_b, alert.start_ns)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn alert(start_s: i64) -> oa_ca::Alert {
        oa_ca::Alert {
            addr_a: 0xa,
            addr_b: 0xb,
            start_ns: start_s * SECOND_NS,
            end_ns: start_s * SECOND_NS,
            peak_ns: start_s * SECOND_NS,
            ttl_first_s: 40.0,
            ttl_peak_s: 40.0,
            h_now_peak_m: 2000.0,
            h_miss_peak_m: 500.0,
            min_h_miss_m: 500.0,
            min_v_miss_ft: 100.0,
            h_eff_m: 1400.0,
            v_eff_ft: 300.0,
            alt_ft: 5000.0,
            lat_e7: 1,
            lon_e7: 2,
            ticks_conflict: 1,
            ticks_current: 0,
            ticks_unevaluated: 0,
            flags: 0,
            ground_either: 0,
            later_ds: 0,
            area_shown: 0,
        }
    }

    // REQ: OA-REG-069
    #[test]
    fn an_alert_is_one_row_with_the_runs_of_seconds_it_was_shown() {
        let mut dump = AlertDump::default();
        let track = ObservedTrack {
            state_ns: 0,
            newest_source_ns: 0,
            address: 0xa,
            lat_e7: 10,
            lon_e7: 20,
            altitude_ft: 5000,
            vertical_rate_fpm: i32::MIN,
            east_mmps: 3,
            north_mmps: 4,
            r95_mm: 50,
        };
        for second in [100, 101, 102, 110] {
            let mut now = alert(100);
            now.ttl_first_s = 90.0;
            now.ttl_peak_s = if second < 102 { 90.0 } else { 50.0 };
            dump.conflicts(second, &[now], &[], &[track]);
        }
        let mut done = alert(100);
        done.end_ns = 112 * SECOND_NS;
        done.min_h_miss_m = 100.0;
        dump.conflicts(230, &[alert(230)], &[done], &[]);

        let text = dump.ca_text();
        let rows: Vec<&str> = text.lines().collect();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].split(',').count(), 32);
        assert_eq!(
            rows[1],
            "00000a,00000b,100,112,100-102 110-110,1,102,,90,40,100,100,1400,300,1400,300,0,0,10,20,5000,,3,4,50,,,,,,,"
        );
        assert!(rows[2].starts_with("00000a,00000b,230,230,230-230,"));
    }

    // REQ: OA-REG-069
    #[test]
    fn runs_join_seconds_that_follow_and_nothing_else() {
        let mut runs = Runs::default();
        for second in [1, 2, 2, 3, 5, 6, 20] {
            runs.add(second);
        }
        assert_eq!(runs.text(), "1-3 5-6 20-20");
    }
}
