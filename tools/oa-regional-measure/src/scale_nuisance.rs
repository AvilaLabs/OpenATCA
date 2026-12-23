//! The nuisance rate of conflict alert and terrain warning on a recorded clip (row w2-01). Shell
//! (B1, B3, B7).
//!
//! `regional-nuisance --clip FILE [--msaw]` runs the clip through the regional runtime and keeps, beside the run, the recent recorded reports
//! of every aircraft and an account of every conflict alert and terrain warning the session
//! raised. Each alert is judged on the recorded reports, never on the tracker: a conflict alert
//! by the pair's recorded separation from its first cycle to 120 s after it cleared, a terrain
//! warning by the recorded altitude from its first cycle to 60 s after it cleared. The classes
//! and their rules are printed with the table. The measurement only reads the frames; nothing the
//! session presents changes (OA-REG-084).

use crate::input::{EventKind, NormalizedEvent};
use crate::recordings_reader::RecordingSource;
use crate::recordings_stream::{stream_normalized_events, StreamInput};
use crate::scale_clip::Ticker;
use crate::scale_load::LoadVariant;
use crate::scale_run::{centre_for, measure_step, new_runtime_with_ca_preset, profile_for};
use crate::session::ReceiptBatch;
use oa_ca::{Alert, CaConfig};
use oa_regional_session::separation_mode::SeparationSettings;
use std::collections::{BTreeMap, VecDeque};
use std::path::Path;

const SECOND_NS: i64 = 1_000_000_000;
/// The longest gap, ns, between two recorded reports of an aircraft that still gives it a position
/// between them (by linear interpolation).
pub const MAX_REPORT_GAP_NS: i64 = 30 * SECOND_NS;
/// How far behind the frames the judging runs, ns, so that the report after a second is known.
const JUDGE_LAG_NS: i64 = MAX_REPORT_GAP_NS;
/// How long the reports of an aircraft are kept, ns: the lag, and a gap before the second judged.
const KEEP_NS: i64 = JUDGE_LAG_NS + MAX_REPORT_GAP_NS + 5 * SECOND_NS;
/// How long after a conflict alert cleared its pair is still judged, ns: the look-ahead.
pub const CA_TAIL_NS: i64 = 120 * SECOND_NS;
/// How long after a terrain warning cleared its aircraft is still judged, ns: the look-ahead.
pub const MSAW_TAIL_NS: i64 = 60 * SECOND_NS;
/// An alert for the same pair or aircraft this soon after one cleared is a re-raise, ns.
pub const RERAISE_NS: i64 = 120 * SECOND_NS;
/// A conflict alert shorter than this, ns, is a transient.
pub const TRANSIENT_NS: i64 = 3 * SECOND_NS;
/// Mode 3/A code 1200 (octal) as the 12-bit value: the VFR code.
const VFR_CODE: u16 = 0o1200;
/// An aircraft at or below this barometric altitude, feet, is low (above-ground height is not
/// known in the public run).
const LOW_FT: i32 = 3000;
/// Farther than this from the nearest of the 30 airports of [`TERMINALS`] is far from an airport for the
/// measurement: 5 NM.
const FAR_FROM_AIRPORT_M: f64 = 9260.0;
/// Two aircraft in a formation or on two addresses of one aircraft are closer than this, metres, and
/// their velocities differ by less than [`FORMATION_DV_MPS`], for [`FORMATION_MIN_S`] seconds.
const FORMATION_H_M: f64 = 185.2;
const FORMATION_DV_MPS: f64 = 5.0;
const FORMATION_MIN_S: u32 = 30;
/// The factor on the minima that makes a near miss.
pub const NEAR_FACTOR: f64 = 1.5;
/// The box in which the synthetic terrain floor of the public measurement exists, degrees.
const FLOOR_LAT: (f64, f64) = (40.0, 42.0);
const FLOOR_LON: (f64, f64) = (-88.0, -86.0);
const EARTH_RADIUS_M: f64 = 6_371_008.8;

/// The airport reference points of the 30 busiest US airports by name, latitude and longitude in
/// degrees, from `APT_BASE.csv` of the FAA 28-day NASR subscription effective 29 October 2026 (the
/// cycle in force on 17 November 2026), rounded to 5 places: the centres of the synthetic terminal
/// volumes.
pub(crate) const TERMINALS: [(&str, f64, f64); 30] = [
    ("ATL", 33.63670, -84.42786),
    ("ORD", 41.97694, -87.90815),
    ("DFW", 32.89723, -97.03769),
    ("DEN", 39.86167, -104.67317),
    ("LAX", 33.94250, -118.40805),
    ("JFK", 40.63993, -73.77869),
    ("LAS", 36.08034, -115.15245),
    ("CLT", 35.21319, -80.95138),
    ("MCO", 28.42939, -81.30899),
    ("MIA", 25.79536, -80.29012),
    ("PHX", 33.43428, -112.01158),
    ("SEA", 47.44989, -122.31178),
    ("SFO", 37.61881, -122.37542),
    ("EWR", 40.69248, -74.16869),
    ("IAH", 29.98444, -95.34144),
    ("BOS", 42.36294, -71.00639),
    ("MSP", 44.88197, -93.22178),
    ("DTW", 42.21243, -83.35339),
    ("FLL", 26.07167, -80.14969),
    ("PHL", 39.87208, -75.24066),
    ("LGA", 40.77724, -73.87261),
    ("BWI", 39.17573, -76.66899),
    ("SLC", 40.78839, -111.97777),
    ("DCA", 38.85144, -77.03772),
    ("IAD", 38.94746, -77.45993),
    ("SAN", 32.73356, -117.18966),
    ("TPA", 27.97547, -82.53325),
    ("MDW", 41.78564, -87.75273),
    ("BNA", 36.12448, -86.67818),
    ("AUS", 30.19453, -97.66988),
];

/// The synthetic conflict-alert preset of the measurement: 5 NM (9,260 m) and 1,000 ft everywhere,
/// and 3 NM (5,556 m) and 1,000 ft below 10,000 ft in a box of 0.5 degree of latitude and 0.6
/// degree of longitude around each of [`TERMINALS`]. Invented for the measurement, not an FAA
/// adaptation.
pub fn synthetic_preset_text() -> String {
    let mut text = String::from(
        "OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-2000,60000,9260,1000\nmax_alert_suppression_ns=none\nallow_military_group_suppression=false\n",
    );
    for (_, lat, lon) in TERMINALS {
        let e7 = |degrees: f64| (degrees * 1.0e7).round() as i64;
        text.push_str(&format!(
            "volume=box,{},{},{},{},0,10000,5556,1000\n",
            e7(lat - 0.5),
            e7(lat + 0.5),
            e7(lon - 0.6),
            e7(lon + 0.6)
        ));
    }
    text
}

/// The centre code the clip is normalized under, as the scale test does.
const CENTRE: [u8; 4] = *b"ZAU1";

/// Runs the recorded clip at `clip` through the regional runtime on the synthetic preset (and the
/// synthetic terrain floor when `msaw`), and returns the nuisance table and the list of loss and
/// near alerts. The clip is read through
/// the importer's normalizer, which opens it through `oa_sealed`.
pub fn run_clip(clip: &Path, msaw: bool) -> Result<(String, String), String> {
    run_clip_probed(clip, msaw, &[], None).map(|(report, list, _, _)| (report, list))
}

/// [`run_clip`] with the cycle-by-cycle description of `probes` (see [`Nuisance::set_probes`]) as
/// the third result.
pub fn run_clip_probed(
    clip: &Path,
    msaw: bool,
    probes: &[(u32, u32, i64)],
    dump_at_s: Option<i64>,
) -> Result<(String, String, String, String), String> {
    run_clip_windowed(clip, msaw, probes, dump_at_s, None, &ClipSetup::default())
}

/// What a run of a clip takes in place of the measurement's own settings (OA-REG-084).
#[derive(Clone, Copy, Debug, Default)]
pub struct ClipSetup<'a> {
    /// The text of a conflict-alert preset of facility ZAU, for [`synthetic_preset_text`].
    pub preset: Option<&'a str>,
    /// The 3 NM separation settings of the session (OA-CA-091), for its default.
    pub separation: Option<SeparationSettings>,
    /// Areas to inhibit conflict alert in for the whole run (OA-CA-035); none by default.
    pub inhibits: &'a [crate::scale_inhibit::InhibitBox],
}

/// [`run_clip_probed`] over the part of the clip whose receipt time, Unix seconds, is in
/// `window` (from included, to excluded), for a clip that holds more than the hour measured
/// (row w2-53). The part is read as if it were the clip: the tracker starts at its first second.
pub fn run_clip_windowed(
    clip: &Path,
    msaw: bool,
    probes: &[(u32, u32, i64)],
    dump_at_s: Option<i64>,
    window: Option<(i64, i64)>,
    setup: &ClipSetup<'_>,
) -> Result<(String, String, String, String), String> {
    let profile = profile_for(false);
    let text = setup
        .preset
        .map_or_else(synthetic_preset_text, str::to_string);
    let preset = oa_ca::ca_preset_parse(text.as_bytes(), "ZAU")
        .map_err(|e| format!("conflict-alert preset: {e}"))?;
    let config = crate::surveillance::regional_ca_config(profile.surveillance, Some(&preset));
    let mut runtime = new_runtime_with_ca_preset(
        centre_for(LoadVariant::Conus),
        profile,
        msaw,
        text.as_bytes(),
    )?;
    if let Some(settings) = setup.separation {
        crate::runtime::regional_set_separation(&mut runtime, settings);
    }
    let mut nuisance = Nuisance::new(config);
    let mut load = crate::scale_alert_load::AlertLoad::new();
    let mut hidden = crate::scale_inhibit::HiddenRuns::default();
    nuisance.set_probes(probes);
    let mut previous_rows = 0u64;
    let mut index = 0u32;
    let mut peak_tracks = 0u32;
    let mut dump = String::new();
    let mut step = |receipt_ns: i64,
                    events: Vec<NormalizedEvent>,
                    route_text: crate::input::RouteTexts|
     -> Result<(), String> {
        nuisance.record_events(&events);
        if index == 0 {
            for area in setup.inhibits {
                crate::measure_access::inhibit_conflict_alert(
                    &mut runtime,
                    area.south_west,
                    area.north_east,
                    area.band_ft,
                    receipt_ns,
                )?;
            }
        }
        let batch = ReceiptBatch {
            receipt_ns,
            source_clock_regressions: 0,
            events,
            route_text,
        };
        let (sample, frame) = measure_step(&mut runtime, &batch, index, &mut previous_rows)
            .map_err(|text| format!("second {index}: {text}"))?;
        index += 1;
        peak_tracks = peak_tracks.max(sample.tracks);
        let s = &frame.surveillance;
        nuisance.note_tracks(
            &s.flags,
            s.ca_rate_unknown_rows,
            &s.ca_rate_unknown_causes,
            &s.ca_rate_outcomes,
        );
        nuisance.probe_frame(receipt_ns, &s.tracks, &s.flags, &s.ca_open);
        nuisance.scan_losses(receipt_ns);
        nuisance.note_open_exclusions(receipt_ns, &s.ca_open);
        load.frame(receipt_ns, &s.ca_open, &s.tracks, &s.ca_closed);
        if !setup.inhibits.is_empty() {
            hidden.frame(receipt_ns, &crate::measure_access::ca_open_all(&runtime));
        }
        if dump.is_empty() && dump_at_s.is_some_and(|at| receipt_ns / SECOND_NS >= at) {
            dump = crate::scale_frame_dump::frame_dump(receipt_ns, &s.ca_open, &s.tracks);
        }
        nuisance.observe(
            receipt_ns,
            &s.ca_open,
            &s.ca_closed,
            s.msaw
                .as_ref()
                .map(|m| (m.open.as_slice(), m.closed.as_slice())),
        );
        Ok(())
    };
    let inputs = [StreamInput {
        source: RecordingSource::Adsb,
        path: clip.to_path_buf(),
    }];
    let mut ticker = Ticker::default();
    stream_normalized_events(&inputs, None, CENTRE, |event, _provenance, _| {
        if let Some((from_s, to_s)) = window {
            let at_s = event.receipt_ns.div_euclid(SECOND_NS);
            if at_s < from_s || at_s >= to_s {
                return Ok(());
            }
        }
        ticker.push(event, &mut step)
    })?;
    ticker.finish(&mut step)?;
    let mut report = nuisance.report(peak_tracks, msaw);
    report.push_str(&load.report());
    report.push_str(&dump);
    if !setup.inhibits.is_empty() {
        report.push_str(&hidden.report());
    }
    report.push_str(&format!(
        "reported vertical rates the altitudes disagreed with (rate disagrees) {}\n",
        runtime.rate_disagrees()
    ));
    let (feed_ns, feed_clamps) = runtime.feed_expected_interval();
    let (held_low, held_high, reads) = runtime.feed_hold_counts();
    report.push_str(&format!(
        "expected report interval of the feed at the end of the run {} ms (0: the configured interval stands), seconds in which the 1 to 15 s hold changed it {} (raised to 1 s {}, lowered to 15 s {}, of {} seconds with a figure)\n",
        feed_ns / 1_000_000,
        feed_clamps,
        held_low,
        held_high,
        reads
    ));
    report.push_str(&rate_stats_text(runtime.rate_stats()));
    nuisance.scan_losses(nuisance.last_ns + JUDGE_LAG_NS + SECOND_NS);
    Ok((
        report,
        nuisance.alert_list(),
        nuisance.probe_text().to_string(),
        nuisance.loss_events(),
    ))
}

/// What the session gave the conflict alert for each aircraft of a pair at one frame, and what that
/// allows the pair to close by in the vertical (row w2-62): the rate it read (known or unknown),
/// the range an unknown rate was given, the margin of the report it came from and its age, then
/// the fastest the separation could close and the time that takes to reach the 1,000 ft minimum,
/// and whether an alert of the pair was open.
pub(crate) fn trace_line(
    id: &str,
    rel: i64,
    pair: (u32, u32),
    rows: &[crate::surveillance::TraceRow],
    alert: Option<&Alert>,
) -> String {
    let default = crate::measure_access::ca_vrate_bound_fpm();
    let view = |addr: u32| {
        let row = rows.iter().find(|r| r.address == addr)?;
        let known = row.rate_fpm.is_finite();
        let (lo, hi) = if known {
            let drift = f64::from(row.bound_fpm);
            (
                f64::from(row.rate_fpm) - drift,
                f64::from(row.rate_fpm) + drift,
            )
        } else {
            oa_ca::solve::unknown_rate_range(
                default,
                row.bound_fpm,
                row.report_rate_q4,
                (row.tracker_rate_q4, row.tracker_half_q4),
            )
        };
        let text = format!(
            "alt {:.0} {} range {lo:.0}..{hi:.0} reported {} margin_growth {} alt_age_ds {} coast {} outcome [{}]",
            row.alt_ft,
            if known {
                format!("known_rate {:.0} drift {}", row.rate_fpm, row.bound_fpm)
            } else {
                "rate_unknown".to_string()
            },
            if row.report_rate_q4 == oa_ca::NO_REPORT_RATE {
                "none".to_string()
            } else {
                (i32::from(row.report_rate_q4) * 4).to_string()
            },
            row.bound_fpm,
            row.alt_age_ds,
            row.flags & oa_ca::F_COAST != 0,
            if known {
                "the tracker's rate is known, the report is not asked"
            } else {
                crate::surveillance::rate_outcome_name(row.outcome)
            },
        );
        Some((f64::from(row.alt_ft), lo, hi, text))
    };
    let (Some(va), Some(vb)) = (view(pair.0), view(pair.1)) else {
        return format!("{id} TRACE rel {rel}s no row for one of the pair\n");
    };
    let dz = vb.0 - va.0;
    // The upper aircraft descending and the lower climbing close the separation.
    let closing_fpm = if dz >= 0.0 { va.2 - vb.1 } else { vb.2 - va.1 }.max(0.0);
    let to_minimum_s = if closing_fpm > 0.0 {
        ((dz.abs() - 1_000.0).max(0.0) / (closing_fpm / 60.0)).to_string()
    } else {
        "never".to_string()
    };
    format!(
        "{id} TRACE rel {rel}s A[{}] B[{}] dz {dz:.0} fastest_closing_fpm {closing_fpm:.0} s_to_1000ft {to_minimum_s} alert[{}]\n",
        va.3,
        vb.3,
        alert.map_or("none".into(), |x| format!("ttl_first {:.1}", x.ttl_first_s)),
    )
}

/// How the reported rate of an aircraft ages in the feed, from its consecutive reports (row w2-62,
/// [`crate::rate_stats`]): the change of the rate per second, over all gaps and by the class of the
/// gap, and the gap between reports.
pub(crate) fn rate_stats_text(r: &crate::rate_stats::RateStats) -> String {
    let (pairs, rate_pairs) = r.pairs();
    let q = |class: Option<usize>, num: u64, den: u64| {
        r.change_quantile(class, num, den)
            .map_or("none".to_string(), |v| v.to_string())
    };
    let g = |num: u64, den: u64| {
        r.gap_quantile_s(num, den)
            .map_or("none".to_string(), |v| v.to_string())
    };
    let mut out = format!(
        "reported vertical rate of consecutive reports: {pairs} pairs of reports of one aircraft, {rate_pairs} with a rate in both and a gap of at least 1 s\n"
    );
    out.push_str("change of the reported rate, ft/min per s (upper edge of a 10 ft/min per s bin)\tpairs\tp50\tp99\tp99.9\tp99.99\tmax\n");
    let classes = [
        (None, "all gaps".to_string()),
        (Some(0), "gap up to 2 s".to_string()),
        (Some(1), "gap over 2 s to 6 s".to_string()),
        (Some(2), "gap over 6 s to 12 s".to_string()),
        (Some(3), "gap over 12 s".to_string()),
    ];
    for (class, label) in classes {
        let n = class.map_or(rate_pairs, |c| r.class_pairs(c));
        let max = if class.is_none() {
            r.largest_fpm_s().to_string()
        } else {
            "-".to_string()
        };
        out.push_str(&format!(
            "{label}\t{n}\t{}\t{}\t{}\t{}\t{max}\n",
            q(class, 50, 100),
            q(class, 99, 100),
            q(class, 999, 1000),
            q(class, 9999, 10000),
        ));
    }
    out.push_str(&format!(
        "gap between consecutive reports of one aircraft, s (upper edge of a 1 s bin): p50 {} p90 {} p99 {} p99.9 {} p99.99 {}; over 12 s {}, over 25 s {}, over 60 s {} of {pairs}\n",
        g(50, 100),
        g(90, 100),
        g(99, 100),
        g(999, 1000),
        g(9999, 10000),
        r.gaps_over_s(12),
        r.gaps_over_s(25),
        r.gaps_over_s(60),
    ));
    out
}

/// The vertical-rate tables of a clip alone (the reported rate and the rate of altitude change
/// between reports), without running the session: the check of the bound of OA-CA-064 on a clip
/// other than the one it was set from.
pub fn run_clip_rates(clip: &Path) -> Result<String, String> {
    let profile = profile_for(false);
    let text = synthetic_preset_text();
    let preset = oa_ca::ca_preset_parse(text.as_bytes(), "ZAU")
        .map_err(|e| format!("synthetic preset: {e}"))?;
    let config = crate::surveillance::regional_ca_config(profile.surveillance, Some(&preset));
    let mut nuisance = Nuisance::new(config);
    let inputs = [StreamInput {
        source: RecordingSource::Adsb,
        path: clip.to_path_buf(),
    }];
    stream_normalized_events(&inputs, None, CENTRE, |event, _provenance, _| {
        nuisance.record_events(std::slice::from_ref(&event));
        Ok(())
    })?;
    let mut out = String::new();
    nuisance.report_rates(&mut out);
    Ok(out)
}

/// The reports of the aircraft `addresses` from `from_ns` to `to_ns` (Unix ns, source time), one
/// to a line: source time, address, altitude, vertical rate, position. For looking at what the
/// recorded reports of a pair did before a loss.
pub fn run_clip_trace(
    clip: &Path,
    addresses: &[u32],
    from_ns: i64,
    to_ns: i64,
) -> Result<String, String> {
    let inputs = [StreamInput {
        source: RecordingSource::Adsb,
        path: clip.to_path_buf(),
    }];
    let mut lines: Vec<(i64, String)> = Vec::new();
    stream_normalized_events(&inputs, None, CENTRE, |event, _provenance, _| {
        if let EventKind::Position {
            latitude_e7,
            longitude_e7,
            altitude_ft,
            vertical_rate_fpm,
            ..
        } = event.kind
        {
            let address = event.identity.aircraft_address;
            if addresses.contains(&address)
                && event.source_ns >= from_ns
                && event.source_ns <= to_ns
            {
                lines.push((
                    event.source_ns,
                    format!(
                        "{:.1}\t{address:06x}\talt {}\trate {}\t{:.5} {:.5}",
                        (event.source_ns - from_ns) as f64 / 1e9,
                        altitude_ft.map_or("-".to_owned(), |a| a.to_string()),
                        vertical_rate_fpm.map_or("-".to_owned(), |r| r.to_string()),
                        f64::from(latitude_e7) / 1e7,
                        f64::from(longitude_e7) / 1e7
                    ),
                ));
            }
        }
        Ok(())
    })?;
    lines.sort();
    Ok(lines.into_iter().map(|(_, l)| l + "\n").collect::<String>())
}

/// A loss of separation in the recorded reports: a run of seconds, no two more than
/// [`EVENT_GAP_NS`] apart, in each of which the pair is inside both minima. A8: grows by one per
/// event.
#[derive(Clone, Debug)]
struct LossEvent {
    pair: (u32, u32),
    onset_ns: i64,
    last_ns: i64,
    seconds: u32,
    /// The least over the seconds of the larger of distance / H and altitude difference / V.
    min_ratio: f64,
    dz_ft: f64,
    h_m: f64,
    /// The seconds of the loss as runs of consecutive seconds, first and last, Unix ns.
    runs: Vec<(i64, i64)>,
}

/// Seconds without a loss after which a further loss of the pair is a new event, ns.
const EVENT_GAP_NS: i64 = 10 * SECOND_NS;
/// A loss event whose deepest second is at or beyond this share of a minimum, or that lasts under
/// 3 s, is marked as at the edge of the classifier.
const EDGE_RATIO: f64 = 0.9;

/// The last recorded report of one aircraft.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fix {
    pub time_ns: i64,
    pub lat_e7: i32,
    pub lon_e7: i32,
    pub alt_ft: Option<i32>,
}

/// The speed of the second aircraft relative to the first, metres per second, from their positions
/// one second apart (`a`, `a2` and `b`, `b2`), on a flat chart at the first aircraft's latitude.
pub(crate) fn relative_speed_mps(a: &Fix, a2: &Fix, b: &Fix, b2: &Fix) -> f64 {
    let m_per_deg = 111_194.9;
    let cos = (f64::from(a.lat_e7) / 1.0e7).to_radians().cos();
    let step = |p: &Fix, q: &Fix| {
        (
            f64::from(q.lon_e7 - p.lon_e7) / 1.0e7 * m_per_deg * cos,
            f64::from(q.lat_e7 - p.lat_e7) / 1.0e7 * m_per_deg,
        )
    };
    let (ax, ay) = step(a, a2);
    let (bx, by) = step(b, b2);
    ((bx - ax) * (bx - ax) + (by - ay) * (by - ay)).sqrt()
}

/// Great-circle distance, metres, between two positions in 1e-7 degree.
pub fn distance_m(a: &Fix, b: &Fix) -> f64 {
    let rad = |e7: i32| f64::from(e7) * 1.0e-7_f64.to_radians();
    let (lat_a, lat_b) = (rad(a.lat_e7), rad(b.lat_e7));
    let d_lat = lat_b - lat_a;
    let d_lon = rad(b.lon_e7) - rad(a.lon_e7);
    let h = (d_lat / 2.0).sin().powi(2) + lat_a.cos() * lat_b.cos() * (d_lon / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_M * h.sqrt().min(1.0).asin()
}

/// The minima of a pair of recorded reports as conflict alert takes them for eligible aircraft
/// (OA-CA-008): the largest horizontal and the largest vertical minimum at either aircraft and at
/// their midpoint. `None` when either altitude is unknown.
fn pair_minima_of(config: &CaConfig, a: &Fix, b: &Fix) -> Option<(f64, f64)> {
    let (alt_a, alt_b) = (f64::from(a.alt_ft?), f64::from(b.alt_ft?));
    let lat_e7 = i32::try_from((i64::from(a.lat_e7) + i64::from(b.lat_e7)) / 2).ok()?;
    let lon_e7 = i32::try_from((i64::from(a.lon_e7) + i64::from(b.lon_e7)) / 2).ok()?;
    Some(oa_ca::pair_minima_over(
        config,
        (lat_e7, lon_e7, Some((alt_a + alt_b) / 2.0)),
        [
            (a.lat_e7, a.lon_e7, Some(alt_a)),
            (b.lat_e7, b.lon_e7, Some(alt_b)),
        ],
        false,
    ))
}

/// The larger of distance / H and altitude difference / V for two recorded reports, with the
/// altitude difference (ft) and distance (m); `None` when either altitude is unknown.
pub fn loss_ratio(config: &CaConfig, a: &Fix, b: &Fix) -> Option<(f64, f64, f64)> {
    let (alt_a, alt_b) = (f64::from(a.alt_ft?), f64::from(b.alt_ft?));
    let h = distance_m(a, b);
    let v = (alt_a - alt_b).abs();
    let (h_min, v_min) = pair_minima_of(config, a, b)?;
    Some(((h / h_min).max(v / v_min), v, h))
}

/// What two recorded reports say of a pair, against the minima of [`pair_minima_of`].
/// `None` when either altitude is unknown: nothing is said.
pub fn judge_pair(config: &CaConfig, a: &Fix, b: &Fix) -> Option<(bool, bool)> {
    let (alt_a, alt_b) = (f64::from(a.alt_ft?), f64::from(b.alt_ft?));
    let h = distance_m(a, b);
    let v = (alt_a - alt_b).abs();
    let (h_min, v_min) = pair_minima_of(config, a, b)?;
    let loss = h < h_min && v < v_min;
    let near = h < NEAR_FACTOR * h_min && v < NEAR_FACTOR * v_min;
    Some((loss, near))
}

/// The class of a conflict alert on the recorded positions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaClass {
    Loss,
    Near,
    Nuisance,
    Unverifiable,
}

impl CaClass {
    const ALL: [CaClass; 4] = [
        CaClass::Loss,
        CaClass::Near,
        CaClass::Nuisance,
        CaClass::Unverifiable,
    ];

    fn name(self) -> &'static str {
        match self {
            CaClass::Loss => "loss",
            CaClass::Near => "near",
            CaClass::Nuisance => "nuisance",
            CaClass::Unverifiable => "unverifiable",
        }
    }

    fn index(self) -> usize {
        match self {
            CaClass::Loss => 0,
            CaClass::Near => 1,
            CaClass::Nuisance => 2,
            CaClass::Unverifiable => 3,
        }
    }
}

/// One conflict alert as judged. A8: grows by one per alert.
#[derive(Clone, Copy, Debug)]
struct CaEpisode {
    pair: (u32, u32),
    start_ns: i64,
    end_ns: i64,
    closed_ns: Option<i64>,
    loss: bool,
    near: bool,
    verified_samples: u32,
    reraise: bool,
    /// From the alert as last seen: the mean altitude and the limit the code applied at its peak
    /// cycle, and every diagnostic flag of the alert.
    alt_ft: f32,
    h_eff_m: f32,
    flags: u16,
    /// The flags of the alert at the first cycle it was seen, which is the cycle it opened: what a
    /// controller could know of the track when it appeared.
    flags_first: u16,
    /// The next second to judge.
    next_ns: i64,
    /// At the first second: either aircraft's last reported code was 1200; both aircraft were at
    /// or below 3,000 ft (barometric, not above ground); the midpoint lay in a terminal volume.
    vfr: bool,
    /// Both aircraft last reported code 1200, and both were at or below 3,000 ft more than 5 NM from
    /// the nearest of the 30 airports of [`TERMINALS`] (barometric altitude, and those 30 are not
    /// every towered airport).
    vfr_both: bool,
    low_far: bool,
    both_low: bool,
    terminal: bool,
    /// The longest run of seconds, in frames the alert was open, with the two aircraft under 0.1 NM
    /// apart and their velocities within [`FORMATION_DV_MPS`], and the run now.
    form_max_s: u32,
    form_run_s: u32,
    /// Recorded altitude difference (feet) and distance (metres) at the first second; NaN if the
    /// pair was not both recorded with altitudes then.
    dz_ft: f64,
    h_m: f64,
    /// Of the pair, in the order of `pair`, at the first second: the recorded altitudes, feet, and
    /// the climb rates of [`Nuisance::recorded_rate`], feet per minute.
    alts_ft: [Option<i32>; 2],
    rates_fpm: [Option<i64>; 2],
    /// Seconds from the first cycle to the loss the code predicted then, 0 for a pair in loss.
    ttl_first_s: f32,
    /// The first second of the alert's window at which the pair was in loss, and how many seconds
    /// in loss fell between the alert's first and last cycle (OA-CA-065).
    loss_first_ns: i64,
    loss_open_s: u32,
    /// What the recorded reports of either aircraft show in the 30 s before the alert's start
    /// ([`crate::scale_tracking_causes`]).
    faults: crate::scale_tracking_causes::Faults,
}

impl CaEpisode {
    fn class(&self) -> CaClass {
        if self.loss {
            CaClass::Loss
        } else if self.near {
            CaClass::Near
        } else if self.verified_samples == 0 {
            CaClass::Unverifiable
        } else {
            CaClass::Nuisance
        }
    }

    fn duration_ns(&self) -> i64 {
        self.end_ns.saturating_sub(self.start_ns)
    }

    /// Takes what the alert says now.
    fn take(&mut self, alert: &Alert) {
        self.end_ns = alert.end_ns;
        self.alt_ft = alert.alt_ft;
        self.h_eff_m = alert.h_eff_m;
        self.flags |= alert.flags;
    }

    fn judged_until(&self) -> Option<i64> {
        self.closed_ns
            .map(|closed| closed.saturating_add(CA_TAIL_NS))
    }
}

/// The class of a terrain warning on the recorded altitudes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MsawClass {
    Below,
    NotBelow,
    Unverifiable,
}

impl MsawClass {
    const ALL: [MsawClass; 3] = [
        MsawClass::Below,
        MsawClass::NotBelow,
        MsawClass::Unverifiable,
    ];

    fn name(self) -> &'static str {
        match self {
            MsawClass::Below => "below",
            MsawClass::NotBelow => "not below",
            MsawClass::Unverifiable => "unverifiable",
        }
    }

    fn index(self) -> usize {
        match self {
            MsawClass::Below => 0,
            MsawClass::NotBelow => 1,
            MsawClass::Unverifiable => 2,
        }
    }
}

/// One terrain warning as judged.
#[derive(Clone, Copy, Debug)]
struct MsawEpisode {
    addr: u32,
    start_ns: i64,
    end_ns: i64,
    closed_ns: Option<i64>,
    warning: bool,
    floor_ft: i32,
    below: bool,
    verified_samples: u32,
    reraise: bool,
    next_ns: i64,
}

impl MsawEpisode {
    fn class(&self) -> MsawClass {
        if self.below {
            MsawClass::Below
        } else if self.verified_samples == 0 {
            MsawClass::Unverifiable
        } else {
            MsawClass::NotBelow
        }
    }

    fn duration_ns(&self) -> i64 {
        self.end_ns.saturating_sub(self.start_ns)
    }
}

/// The measurement of one clip run.
pub struct Nuisance {
    config: CaConfig,
    fixes: BTreeMap<u32, VecDeque<Fix>>,
    /// Reports taken, and the gaps to each aircraft's previous report: up to 1 s, 5 s, 15 s, 30 s
    /// and longer.
    reports: u64,
    gaps: [u64; 5],
    reports_with_altitude: u64,
    reports_with_rate: u64,
    reports_with_squawk: u64,
    /// Per frame, the open alerts, and the open alerts left after taking out the pairs of rule D1, of
    /// rule D2 and of either: the sum over frames, the most in a frame, and the frames. A
    /// measurement of how much of the open count rides on eligibility, never applied.
    open_excluded: [(u64, u64); 4],
    open_frames: u64,
    /// The last Mode 3/A code each aircraft reported.
    squawks: BTreeMap<u32, u16>,
    /// Track-frames: all, coasting, without altitude, and the rows the conflict alert read with
    /// the vertical rate unknown.
    track_frames: [u64; 4],
    /// The conflict alert rows with the vertical rate unknown, by cause
    /// ([`crate::surveillance::rate_cause_name`]).
    rate_causes: [u64; crate::surveillance::RATE_CAUSES],
    /// The same rows by what was made of the aircraft's own report
    /// ([`crate::surveillance::rate_outcome_name`]).
    rate_outcomes: [u64; crate::surveillance::RATE_OUTCOMES],
    /// Time between consecutive reports of an aircraft, each gap held to 60 s: the total, the part
    /// past 3 s (the tracker coasts after 3 expected 1 s intervals) and the part past 21 s (where
    /// a rate reported with a 2 ft/s sigma has grown to the 5 ft/s bound at 1 ft^2/s^3).
    gap_time_ns: [i64; 3],
    first_ns: Option<i64>,
    last_ns: i64,
    ca: Vec<CaEpisode>,
    ca_index: BTreeMap<(u32, u32, i64), usize>,
    /// The episode of every alert open in each frame, frame after frame, and each frame's count: for
    /// the open alerts per frame by cause ([`crate::scale_tracking_causes::table`]).
    open_seen: Vec<u32>,
    open_len: Vec<u32>,
    ca_active: Vec<usize>,
    ca_last_clear: BTreeMap<(u32, u32), i64>,
    msaw: Vec<MsawEpisode>,
    msaw_index: BTreeMap<(u32, i64), usize>,
    msaw_active: Vec<usize>,
    msaw_last_clear: BTreeMap<u32, i64>,
    msaw_frames: u64,
    /// Alerts to describe cycle by cycle (two addresses, first cycle in ns), and the text so far.
    probes: Vec<(u32, u32, i64)>,
    probe_text: String,
    /// Every reported vertical rate (ft/min), and the rate of altitude change between consecutive
    /// reports of one aircraft 4 to 20 s apart (ft/min, rounded toward zero).
    reported_rates: Vec<i32>,
    altitude_rates: Vec<i32>,
    /// The next second to scan for losses of separation in the recorded reports, and the events
    /// open and done.
    scan_next_ns: Option<i64>,
    events_open: BTreeMap<(u32, u32), LossEvent>,
    events: Vec<LossEvent>,
}

impl Nuisance {
    /// A measurement of conflict alert as `config` applies it.
    pub fn new(config: CaConfig) -> Self {
        Self {
            config,
            fixes: BTreeMap::new(),
            reports: 0,
            gaps: [0; 5],
            reports_with_altitude: 0,
            reports_with_rate: 0,
            reports_with_squawk: 0,
            open_excluded: [(0, 0); 4],
            open_frames: 0,
            squawks: BTreeMap::new(),
            track_frames: [0; 4],
            rate_causes: [0; crate::surveillance::RATE_CAUSES],
            rate_outcomes: [0; crate::surveillance::RATE_OUTCOMES],
            gap_time_ns: [0; 3],
            first_ns: None,
            last_ns: 0,
            ca: Vec::new(),
            ca_index: BTreeMap::new(),
            open_seen: Vec::new(),
            open_len: Vec::new(),
            ca_active: Vec::new(),
            ca_last_clear: BTreeMap::new(),
            msaw: Vec::new(),
            msaw_index: BTreeMap::new(),
            msaw_active: Vec::new(),
            msaw_last_clear: BTreeMap::new(),
            msaw_frames: 0,
            probes: Vec::new(),
            probe_text: String::new(),
            reported_rates: Vec::new(),
            altitude_rates: Vec::new(),
            scan_next_ns: None,
            events_open: BTreeMap::new(),
            events: Vec::new(),
        }
    }

    /// Takes the position reports of one cutoff, before the frame is stepped.
    pub fn record_events(&mut self, events: &[NormalizedEvent]) {
        for event in events {
            if let EventKind::Position {
                latitude_e7,
                longitude_e7,
                altitude_ft,
                vertical_rate_fpm,
                squawk,
                ..
            } = event.kind
            {
                self.reports_with_altitude += u64::from(altitude_ft.is_some());
                self.reports_with_rate += u64::from(vertical_rate_fpm.is_some());
                if let Some(rate) = vertical_rate_fpm {
                    self.reported_rates.push(rate);
                }
                if let Some(code) = squawk {
                    self.reports_with_squawk += 1;
                    self.note_squawk(event.identity.aircraft_address, code);
                }
                self.note_fix(
                    event.identity.aircraft_address,
                    Fix {
                        time_ns: event.receipt_ns,
                        lat_e7: latitude_e7,
                        lon_e7: longitude_e7,
                        alt_ft: altitude_ft,
                    },
                );
            }
        }
    }

    /// Takes the tracks of one frame: their flag columns and the rows the conflict alert read with
    /// the vertical rate unknown.
    pub fn note_tracks(
        &mut self,
        flags: &[u16],
        rate_unknown_rows: u32,
        causes: &[u32; crate::surveillance::RATE_CAUSES],
        outcomes: &[u32; crate::surveillance::RATE_OUTCOMES],
    ) {
        for (total, n) in self.rate_causes.iter_mut().zip(causes) {
            *total += u64::from(*n);
        }
        for (total, n) in self.rate_outcomes.iter_mut().zip(outcomes) {
            *total += u64::from(*n);
        }
        let add = |slot: &mut u64, n: usize| *slot += n as u64;
        {
            let [all, coast, no_alt, rate] = &mut self.track_frames;
            add(all, flags.len());
            add(
                coast,
                flags
                    .iter()
                    .filter(|f| **f & oa_track_core::O_COAST != 0)
                    .count(),
            );
            add(
                no_alt,
                flags
                    .iter()
                    .filter(|f| **f & oa_track_core::O_HAS_ALT == 0)
                    .count(),
            );
            *rate += u64::from(rate_unknown_rows);
        }
    }

    /// Keeps `code` as the aircraft's last reported Mode 3/A code.
    pub fn note_squawk(&mut self, addr: u32, code: u16) {
        self.squawks.insert(addr, code);
    }

    /// Keeps `fix` as the aircraft's last recorded report.
    pub fn note_fix(&mut self, addr: u32, fix: Fix) {
        let list = self.fixes.entry(addr).or_default();
        self.reports += 1;
        if let Some(previous) = list.back() {
            let gap = fix.time_ns - previous.time_ns;
            if let (Some(a), Some(b), true) = (
                previous.alt_ft,
                fix.alt_ft,
                (4 * SECOND_NS..=20 * SECOND_NS).contains(&gap),
            ) {
                let rate = i64::from(b - a) * 60 * SECOND_NS / gap;
                self.altitude_rates
                    .push(i32::try_from(rate).unwrap_or(i32::MAX));
            }
            let gap = fix.time_ns - previous.time_ns;
            let held = gap.min(60 * SECOND_NS);
            for (slot, edge) in self
                .gap_time_ns
                .iter_mut()
                .zip([0, 3 * SECOND_NS, 21 * SECOND_NS])
            {
                *slot += (held - edge).max(0);
            }
            let slot = [SECOND_NS, 5 * SECOND_NS, 15 * SECOND_NS, 30 * SECOND_NS]
                .iter()
                .position(|edge| gap <= *edge)
                .unwrap_or(4);
            if let Some(count) = self.gaps.get_mut(slot) {
                *count += 1;
            }
        }
        while list
            .front()
            .is_some_and(|front| front.time_ns < fix.time_ns - KEEP_NS)
        {
            list.pop_front();
        }
        list.push_back(fix);
    }

    /// Counts the open alerts of the frame at `time_ns`, and what is left after leaving out the pairs
    /// of rule D1 (both aircraft last reported code 1200), of rule D2 (both at or below 3,000 ft and
    /// over 5 NM from the 30 airports) and of either. Counted, never applied.
    pub fn note_open_exclusions(&mut self, time_ns: i64, open: &[Alert]) {
        let (mut all, mut no_d1, mut no_d2, mut neither) = (0u64, 0u64, 0u64, 0u64);
        for alert in open {
            all += 1;
            let code = |addr: u32| self.squawks.get(&addr).copied();
            let d1 = code(alert.addr_a) == Some(VFR_CODE) && code(alert.addr_b) == Some(VFR_CODE);
            let d2 = match (
                self.position_at(alert.addr_a, time_ns),
                self.position_at(alert.addr_b, time_ns),
            ) {
                (Some(a), Some(b)) => match (a.alt_ft, b.alt_ft) {
                    (Some(alt_a), Some(alt_b)) if alt_a <= LOW_FT && alt_b <= LOW_FT => {
                        let lat = f64::from(a.lat_e7) / 2.0e7 + f64::from(b.lat_e7) / 2.0e7;
                        let lon = f64::from(a.lon_e7) / 2.0e7 + f64::from(b.lon_e7) / 2.0e7;
                        crate::scale_frame_dump::nearest_terminal(lat, lon).1 > FAR_FROM_AIRPORT_M
                    }
                    _ => false,
                },
                _ => false,
            };
            no_d1 += u64::from(!d1);
            no_d2 += u64::from(!d2);
            neither += u64::from(!(d1 || d2));
        }
        self.open_frames += 1;
        for (slot, n) in self
            .open_excluded
            .iter_mut()
            .zip([all, no_d1, no_d2, neither])
        {
            slot.0 += n;
            slot.1 = slot.1.max(n);
        }
    }

    /// The tracking-error alerts by cause and each cause's open alerts per frame.
    fn report_tracking_causes(&self, out: &mut String) {
        let episodes: Vec<_> = self
            .ca
            .iter()
            .map(|e| {
                (category_of(e) == 0).then(|| {
                    crate::scale_tracking_causes::properties(
                        e.flags & oa_ca::AF_SAME_AIRCRAFT != 0,
                        e.h_m,
                        e.dz_ft,
                        e.faults,
                        e.flags_first & (oa_ca::AF_COAST | oa_ca::AF_UNCERTAIN) != 0,
                    )
                })
            })
            .collect();
        out.push_str(&crate::scale_tracking_causes::table(
            &episodes,
            &self.open_seen,
            &self.open_len,
        ));
    }

    fn report_open_exclusions(&self, out: &mut String) {
        out.push_str("open alerts per frame, counted with pairs left out (a measurement, not applied)\tmean\tmost\n");
        let frames = self.open_frames.max(1) as f64;
        for (label, (sum, most)) in [
            "all open alerts",
            "without D1 pairs (both aircraft last reported 1200)",
            "without D2 pairs (both at or below 3,000 ft and over 5 NM from the 30 airports)",
            "without D1 and D2 pairs",
        ]
        .into_iter()
        .zip(self.open_excluded)
        {
            out.push_str(&format!("{label}\t{:.3}\t{most}\n", sum as f64 / frames));
        }
    }

    /// The aircraft's position at `time_ns`: a report at that time, or the linear interpolation of
    /// the two reports around it when they are no more than [`MAX_REPORT_GAP_NS`] apart. The
    /// altitude is known only if both are.
    fn position_at(&self, addr: u32, time_ns: i64) -> Option<Fix> {
        let list = self.fixes.get(&addr)?;
        let after = list.partition_point(|fix| fix.time_ns < time_ns);
        let next = *list.get(after)?;
        if next.time_ns == time_ns {
            return Some(next);
        }
        let before = *list.get(after.checked_sub(1)?)?;
        let gap = next.time_ns - before.time_ns;
        if gap > MAX_REPORT_GAP_NS {
            return None;
        }
        let part = (time_ns - before.time_ns) as f64 / gap as f64;
        let mix =
            |a: i32, b: i32| (f64::from(a) + (f64::from(b) - f64::from(a)) * part).round() as i32;
        Some(Fix {
            time_ns,
            lat_e7: mix(before.lat_e7, next.lat_e7),
            lon_e7: mix(before.lon_e7, next.lon_e7),
            alt_ft: before.alt_ft.zip(next.alt_ft).map(|(a, b)| mix(a, b)),
        })
    }

    fn ca_episode(&mut self, alert: &Alert) -> usize {
        let pair = (
            alert.addr_a.min(alert.addr_b),
            alert.addr_a.max(alert.addr_b),
        );
        let key = (pair.0, pair.1, alert.start_ns);
        if let Some(&index) = self.ca_index.get(&key) {
            return index;
        }
        let reraise = self
            .ca_last_clear
            .get(&pair)
            .is_some_and(|clear| alert.start_ns - clear <= RERAISE_NS);
        self.ca.push(CaEpisode {
            pair,
            start_ns: alert.start_ns,
            end_ns: alert.end_ns,
            closed_ns: None,
            loss: false,
            near: false,
            verified_samples: 0,
            reraise,
            alt_ft: alert.alt_ft,
            h_eff_m: alert.h_eff_m,
            flags: alert.flags,
            flags_first: alert.flags,
            next_ns: alert.start_ns,
            vfr: false,
            vfr_both: false,
            low_far: false,
            form_max_s: 0,
            form_run_s: 0,
            both_low: false,
            terminal: false,
            dz_ft: f64::NAN,
            h_m: f64::NAN,
            alts_ft: [None; 2],
            rates_fpm: [None; 2],
            ttl_first_s: alert.ttl_first_s,
            loss_first_ns: i64::MAX,
            loss_open_s: 0,
            faults: crate::scale_tracking_causes::pair_faults(
                self.fixes.get(&pair.0),
                self.fixes.get(&pair.1),
                alert.start_ns,
            ),
        });
        let index = self.ca.len() - 1;
        self.ca_index.insert(key, index);
        self.ca_active.push(index);
        index
    }

    fn msaw_episode(&mut self, alert: &oa_msaw::Alert) -> usize {
        let key = (alert.addr, alert.start_ns);
        if let Some(&index) = self.msaw_index.get(&key) {
            return index;
        }
        let reraise = self
            .msaw_last_clear
            .get(&alert.addr)
            .is_some_and(|clear| alert.start_ns - clear <= RERAISE_NS);
        self.msaw.push(MsawEpisode {
            addr: alert.addr,
            start_ns: alert.start_ns,
            end_ns: alert.end_ns,
            closed_ns: None,
            warning: false,
            floor_ft: alert.worst_floor_ft,
            below: false,
            verified_samples: 0,
            reraise,
            next_ns: alert.start_ns,
        });
        let index = self.msaw.len() - 1;
        self.msaw_index.insert(key, index);
        self.msaw_active.push(index);
        index
    }

    /// Takes one frame: the alerts open in it and those that closed in it.
    pub fn observe(
        &mut self,
        time_ns: i64,
        ca_open: &[Alert],
        ca_closed: &[Alert],
        msaw: Option<(&[oa_msaw::Alert], &[oa_msaw::Alert])>,
    ) {
        self.first_ns.get_or_insert(time_ns);
        self.last_ns = time_ns;
        self.open_len
            .push(u32::try_from(ca_open.len()).unwrap_or(u32::MAX));
        for alert in ca_open {
            let index = self.ca_episode(alert);
            self.open_seen
                .push(u32::try_from(index).unwrap_or(u32::MAX));
            if let Some(episode) = self.ca.get_mut(index) {
                episode.take(alert);
            }
        }
        for alert in ca_closed {
            let index = self.ca_episode(alert);
            if let Some(episode) = self.ca.get_mut(index) {
                episode.take(alert);
                episode.closed_ns = Some(time_ns);
                self.ca_last_clear.insert(episode.pair, time_ns);
            }
        }
        self.sample_ca(time_ns - JUDGE_LAG_NS);
        if let Some((open, closed)) = msaw {
            self.msaw_frames += 1;
            for alert in open {
                let index = self.msaw_episode(alert);
                self.update_msaw(index, alert);
            }
            for alert in closed {
                let index = self.msaw_episode(alert);
                self.update_msaw(index, alert);
                if let Some(episode) = self.msaw.get_mut(index) {
                    episode.closed_ns = Some(time_ns);
                    self.msaw_last_clear.insert(episode.addr, time_ns);
                }
            }
        }
        self.sample_msaw(time_ns - JUDGE_LAG_NS);
    }

    fn update_msaw(&mut self, index: usize, alert: &oa_msaw::Alert) {
        if let Some(episode) = self.msaw.get_mut(index) {
            episode.end_ns = alert.end_ns;
            episode.warning |= alert.warning_ns.is_some();
            episode.floor_ft = alert.worst_floor_ft;
        }
    }

    /// Judges every active conflict alert at each second up to `upto_ns`, within its window.
    fn sample_ca(&mut self, upto_ns: i64) {
        let active = std::mem::take(&mut self.ca_active);
        let mut keep = Vec::with_capacity(active.len());
        for index in active {
            let Some(mut episode) = self.ca.get(index).copied() else {
                continue;
            };
            let until = episode.judged_until().map_or(upto_ns, |u| u.min(upto_ns));
            while episode.next_ns <= until {
                let time_ns = episode.next_ns;
                episode.next_ns += SECOND_NS;
                let (Some(a), Some(b)) = (
                    self.position_at(episode.pair.0, time_ns),
                    self.position_at(episode.pair.1, time_ns),
                ) else {
                    continue;
                };
                if time_ns == episode.start_ns {
                    episode.alts_ft = [a.alt_ft, b.alt_ft];
                    episode.rates_fpm = [
                        self.recorded_rate(episode.pair.0, time_ns),
                        self.recorded_rate(episode.pair.1, time_ns),
                    ];
                    let code = |addr: u32| self.squawks.get(&addr).copied();
                    episode.vfr = code(episode.pair.0) == Some(VFR_CODE)
                        || code(episode.pair.1) == Some(VFR_CODE);
                    episode.vfr_both = code(episode.pair.0) == Some(VFR_CODE)
                        && code(episode.pair.1) == Some(VFR_CODE);
                    if let (Some(alt_a), Some(alt_b)) = (a.alt_ft, b.alt_ft) {
                        episode.both_low = alt_a <= LOW_FT && alt_b <= LOW_FT;
                        let mid_lat = f64::from(a.lat_e7) / 2.0e7 + f64::from(b.lat_e7) / 2.0e7;
                        let mid_lon = f64::from(a.lon_e7) / 2.0e7 + f64::from(b.lon_e7) / 2.0e7;
                        episode.low_far = episode.both_low
                            && crate::scale_frame_dump::nearest_terminal(mid_lat, mid_lon).1
                                > FAR_FROM_AIRPORT_M;
                        episode.dz_ft = f64::from((alt_a - alt_b).abs());
                        episode.h_m = distance_m(&a, &b);
                        let lat = (i64::from(a.lat_e7) + i64::from(b.lat_e7)) / 2;
                        let lon = (i64::from(a.lon_e7) + i64::from(b.lon_e7)) / 2;
                        if let (Ok(lat), Ok(lon)) = (i32::try_from(lat), i32::try_from(lon)) {
                            let (h_min, _) = oa_ca::volume_minima(
                                &self.config,
                                lat,
                                lon,
                                Some(f64::from(alt_a + alt_b) / 2.0),
                            );
                            episode.terminal = h_min < self.config.default_volume.h_m;
                        }
                    }
                }
                let together = distance_m(&a, &b) < FORMATION_H_M
                    && match (
                        self.position_at(episode.pair.0, time_ns + SECOND_NS),
                        self.position_at(episode.pair.1, time_ns + SECOND_NS),
                    ) {
                        (Some(a2), Some(b2)) => {
                            relative_speed_mps(&a, &a2, &b, &b2) < FORMATION_DV_MPS
                        }
                        _ => false,
                    };
                episode.form_run_s = if together { episode.form_run_s + 1 } else { 0 };
                episode.form_max_s = episode.form_max_s.max(episode.form_run_s);
                if let Some((loss, near)) = judge_pair(&self.config, &a, &b) {
                    episode.verified_samples = episode.verified_samples.saturating_add(1);
                    episode.loss |= loss;
                    episode.near |= near;
                    if loss {
                        episode.loss_first_ns = episode.loss_first_ns.min(time_ns);
                        if time_ns <= episode.end_ns {
                            episode.loss_open_s = episode.loss_open_s.saturating_add(1);
                        }
                    }
                }
            }
            let done = episode.judged_until().is_some_and(|u| episode.next_ns > u);
            if let Some(slot) = self.ca.get_mut(index) {
                *slot = episode;
            }
            if !done {
                keep.push(index);
            }
        }
        self.ca_active = keep;
    }

    /// As [`Self::sample_ca`] for the terrain warnings.
    fn sample_msaw(&mut self, upto_ns: i64) {
        let active = std::mem::take(&mut self.msaw_active);
        let mut keep = Vec::with_capacity(active.len());
        for index in active {
            let Some(mut episode) = self.msaw.get(index).copied() else {
                continue;
            };
            let judged_until = episode
                .closed_ns
                .map(|closed| closed.saturating_add(MSAW_TAIL_NS));
            let until = judged_until.map_or(upto_ns, |u| u.min(upto_ns));
            while episode.next_ns <= until {
                let time_ns = episode.next_ns;
                episode.next_ns += SECOND_NS;
                let Some(fix) = self.position_at(episode.addr, time_ns) else {
                    continue;
                };
                let (lat, lon) = (
                    f64::from(fix.lat_e7) * 1.0e-7,
                    f64::from(fix.lon_e7) * 1.0e-7,
                );
                let covered = lat >= FLOOR_LAT.0
                    && lat <= FLOOR_LAT.1
                    && lon >= FLOOR_LON.0
                    && lon <= FLOOR_LON.1;
                let (true, Some(alt)) = (covered, fix.alt_ft) else {
                    continue;
                };
                episode.verified_samples = episode.verified_samples.saturating_add(1);
                episode.below |= alt < episode.floor_ft;
            }
            let done = judged_until.is_some_and(|u| episode.next_ns > u);
            if let Some(slot) = self.msaw.get_mut(index) {
                *slot = episode;
            }
            if !done {
                keep.push(index);
            }
        }
        self.msaw_active = keep;
    }

    /// Judges what the lag still holds back, up to the last frame. Called before the report.
    pub fn finish(&mut self) {
        self.sample_ca(self.last_ns);
        self.sample_msaw(self.last_ns);
    }

    /// One line per alert, for comparing two runs alert by alert: the two addresses in hex, the
    /// first and last cycle in conflict (Unix s), the class, the flags, the recorded altitude
    /// difference (ft) and distance (m) at the first second (empty if not recorded then), the first
    /// second of the window at which the pair was in loss (empty if never), and the seconds in
    /// loss between the first and last cycle. Call after [`Nuisance::report`].
    pub fn alert_list(&self) -> String {
        let mut out = String::from(
            "addr_a\taddr_b\tstart_s\tend_s\tclass\tflags\tdz_ft\th_m\tloss_first_s\tloss_open_s\tflags_first\tvfr_both\tlow_far\tform_max_s\treraise\talt_a_ft\talt_b_ft\trate_a_fpm\trate_b_fpm\tttl_first_s\n",
        );
        let number = |v: f64| {
            if v.is_nan() {
                String::new()
            } else {
                format!("{v:.0}")
            }
        };
        let known = |v: Option<i64>| v.map_or_else(String::new, |v| v.to_string());
        for e in &self.ca {
            out.push_str(&format!(
                "{:06x}\t{:06x}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{:.1}\n",
                e.pair.0,
                e.pair.1,
                e.start_ns / SECOND_NS,
                e.end_ns / SECOND_NS,
                e.class().name(),
                e.flags,
                number(e.dz_ft),
                number(e.h_m),
                if e.loss_first_ns == i64::MAX {
                    String::new()
                } else {
                    (e.loss_first_ns / SECOND_NS).to_string()
                },
                e.loss_open_s,
                e.flags_first,
                u8::from(e.vfr_both),
                u8::from(e.low_far),
                e.form_max_s,
                u8::from(e.reraise),
                known(e.alts_ft[0].map(i64::from)),
                known(e.alts_ft[1].map(i64::from)),
                known(e.rates_fpm[0]),
                known(e.rates_fpm[1]),
                e.ttl_first_s
            ));
        }
        out
    }

    /// Asks for a line per second for each alert of `probes` (two addresses, first cycle in Unix s)
    /// from 2 s before its first cycle to 135 s after it: what the tracker gave conflict alert
    /// for both aircraft, and what the recorded reports say.
    pub fn set_probes(&mut self, probes: &[(u32, u32, i64)]) {
        self.probes = probes
            .iter()
            .map(|&(a, b, s)| (a, b, s * SECOND_NS))
            .collect();
        let addresses: Vec<u32> = probes.iter().flat_map(|&(a, b, _)| [a, b]).collect();
        crate::surveillance::set_measurement_trace(&addresses);
    }

    /// The text of the probes.
    pub fn probe_text(&self) -> &str {
        &self.probe_text
    }

    /// The last recorded report with an altitude at or before `time_ns`, and its age.
    fn last_alt_fix(&self, addr: u32, time_ns: i64) -> Option<(Fix, i64)> {
        let list = self.fixes.get(&addr)?;
        list.iter()
            .rev()
            .find(|f| f.time_ns <= time_ns && f.alt_ft.is_some())
            .map(|f| (*f, time_ns - f.time_ns))
    }

    /// The recorded climb rate, feet per minute, from the positions 10 s either side of `time_ns`.
    fn recorded_rate(&self, addr: u32, time_ns: i64) -> Option<i64> {
        let lo = self.position_at(addr, time_ns - 10 * SECOND_NS)?.alt_ft?;
        let hi = self.position_at(addr, time_ns + 10 * SECOND_NS)?.alt_ft?;
        Some(i64::from(hi - lo) * 3)
    }

    /// Describes the probed alerts at the frame at `time_ns`: `tracks` and `flags` are the
    /// frame's, `open` its open alerts.
    pub fn probe_frame(
        &mut self,
        time_ns: i64,
        tracks: &[crate::surveillance::ObservedTrack],
        flags: &[u16],
        open: &[Alert],
    ) {
        let probes = self.probes.clone();
        let lag = time_ns - JUDGE_LAG_NS;
        let trace = crate::surveillance::take_measurement_trace();
        for (a, b, first) in probes {
            let rel = (time_ns - first) / SECOND_NS;
            if !(-2..=135).contains(&rel) {
                continue;
            }
            let id = format!("{a:06x}/{b:06x}@{first_s}", first_s = first / SECOND_NS);
            if (-2..=40).contains(&rel) {
                let alert = open.iter().find(|x| {
                    (x.addr_a.min(x.addr_b), x.addr_a.max(x.addr_b)) == (a.min(b), a.max(b))
                });
                self.probe_text
                    .push_str(&trace_line(&id, rel, (a, b), &trace, alert));
            }
            // The CA's view, in the frames around the first cycle.
            if (-1..=1).contains(&rel) {
                let view = |addr: u32| {
                    tracks.iter().zip(flags).find(|(t, _)| t.address == addr).map(|(t, f)| {
                        let age_alt = self
                            .last_alt_fix(addr, time_ns)
                            .map_or(-1, |(_, age)| age / 1_000_000);
                        format!(
                            "alt {} raw_rate {} flags {:#x} (coast {}) state_age_of_source_ms {} recorded_alt_age_ms {}",
                            t.altitude_ft,
                            t.vertical_rate_fpm,
                            f,
                            f & oa_track_core::O_COAST != 0,
                            (t.state_ns - t.newest_source_ns) / 1_000_000,
                            age_alt
                        )
                    })
                };
                let alert = open.iter().find(|x| {
                    (x.addr_a.min(x.addr_b), x.addr_a.max(x.addr_b)) == (a.min(b), a.max(b))
                });
                self.probe_text.push_str(&format!(
                    "{id} CA rel {rel}s A[{}] B[{}] alert[{}]\n",
                    view(a).unwrap_or_else(|| "no track".into()),
                    view(b).unwrap_or_else(|| "no track".into()),
                    alert.map_or("none".into(), |x| format!(
                        "ttl_first {:.1} ttl_peak {:.1} h_now {:.0} h_eff {:.0} v_eff {} flags {}",
                        x.ttl_first_s, x.ttl_peak_s, x.h_now_peak_m, x.h_eff_m, x.v_eff_ft, x.flags
                    ))
                ));
                let pair: Vec<_> = [a, b]
                    .iter()
                    .filter_map(|&addr| {
                        tracks
                            .iter()
                            .find(|t| t.address == addr)
                            .map(|t| f64::from(t.altitude_ft))
                    })
                    .collect();
                if let [za, zb] = pair[..] {
                    let dz = zb - za;
                    let bound = 8000.0 / 60.0;
                    // When the vertical loss could begin if both rates were unknown and each
                    // could close at 8,000 ft/min (the interval `bounded_vertical_span` gives),
                    // and when one aircraft only could.
                    let start = |closing_fps: f64| {
                        let over = dz.abs() - 1000.0;
                        if over < 0.0 {
                            0.0
                        } else {
                            over / closing_fps
                        }
                    };
                    self.probe_text.push_str(&format!(
                        "{id} CA rel {rel}s dz_track {dz:.0} bound_start_s both_unknown {:.1} one_unknown {:.1}\n",
                        start(2.0 * bound),
                        start(bound)
                    ));
                }
            }
            if rel % 5 == 0 || (-1..=1).contains(&rel) {
                let (pa, pb) = (self.position_at(a, lag), self.position_at(b, lag));
                let line = match (pa, pb) {
                    (Some(x), Some(y)) => format!(
                        "alt {:?}/{:?} dz {:?} dist_m {:.0} rate_fpm {:?}/{:?}",
                        x.alt_ft,
                        y.alt_ft,
                        x.alt_ft.zip(y.alt_ft).map(|(p, q)| q - p),
                        distance_m(&x, &y),
                        self.recorded_rate(a, lag),
                        self.recorded_rate(b, lag)
                    ),
                    _ => "no recorded position".into(),
                };
                self.probe_text.push_str(&format!(
                    "{id} TRUTH t={}s (judged at frame-30s) {line}\n",
                    (lag - first) / SECOND_NS
                ));
            }
        }
    }

    /// Scans the recorded reports, second by second up to `time_ns` less the judging lag, for
    /// pairs inside both minima (every pair of aircraft with a position and an altitude), and
    /// keeps them as loss events.
    pub fn scan_losses(&mut self, time_ns: i64) {
        let upto = time_ns - JUDGE_LAG_NS;
        let mut t = match self.scan_next_ns {
            Some(next) => next,
            None => match self.first_ns {
                Some(first) => first,
                None => return,
            },
        };
        while t <= upto {
            self.scan_second(t);
            t += SECOND_NS;
        }
        self.scan_next_ns = Some(t);
    }

    fn scan_second(&mut self, t: i64) {
        let mut up: Vec<(u32, Fix)> = Vec::new();
        for &addr in self.fixes.keys() {
            if let Some(fix) = self.position_at(addr, t) {
                if fix.alt_ft.is_some() {
                    up.push((addr, fix));
                }
            }
        }
        up.sort_by_key(|(_, f)| f.lat_e7);
        // 10 km of latitude, in 1e-7 degree: the widest minimum is 9,260 m.
        const WINDOW_E7: i32 = 900_000;
        let mut hits: Vec<((u32, u32), f64, f64, f64)> = Vec::new();
        for (i, (addr_a, a)) in up.iter().enumerate() {
            for (addr_b, b) in up.iter().skip(i + 1) {
                if b.lat_e7 - a.lat_e7 > WINDOW_E7 {
                    break;
                }
                if let Some((ratio, dz, h)) = loss_ratio(&self.config, a, b) {
                    if ratio < 1.0 {
                        hits.push(((*addr_a.min(addr_b), *addr_a.max(addr_b)), ratio, dz, h));
                    }
                }
            }
        }
        for (pair, ratio, dz, h) in hits {
            let event = self.events_open.entry(pair).or_insert(LossEvent {
                pair,
                onset_ns: t,
                last_ns: t,
                seconds: 0,
                min_ratio: f64::MAX,
                dz_ft: dz,
                h_m: h,
                runs: Vec::new(),
            });
            event.last_ns = t;
            match event.runs.last_mut() {
                Some(run) if run.1 + SECOND_NS == t => run.1 = t,
                _ => event.runs.push((t, t)),
            }
            event.seconds += 1;
            if ratio < event.min_ratio {
                event.min_ratio = ratio;
                event.dz_ft = dz;
                event.h_m = h;
            }
        }
        let done: Vec<(u32, u32)> = self
            .events_open
            .iter()
            .filter(|(_, e)| t - e.last_ns > EVENT_GAP_NS)
            .map(|(k, _)| *k)
            .collect();
        for key in done {
            if let Some(event) = self.events_open.remove(&key) {
                self.events.push(event);
            }
        }
    }

    /// The loss events, one line each: the pair, onset and last second of the event (Unix s), its
    /// seconds, the edge mark, the deepest second's altitude difference and distance, and the
    /// warning: seconds before onset of the first alert of the chain of alerts of the pair (each
    /// within 120 s of the end of the one before) that is open at onset or ended within 120 s
    /// before it, and of the latest alert that began no later than onset (a credit of up to 120 s
    /// for an alert that had already closed, empty when none); then the seconds of the loss in
    /// which an alert of the pair was open, whether one was open at onset, and how long before
    /// onset that one began (empty when none was open).
    pub fn loss_events(&mut self) -> String {
        let open: Vec<_> = std::mem::take(&mut self.events_open)
            .into_values()
            .collect();
        self.events.extend(open);
        self.events.sort_by_key(|e| (e.onset_ns, e.pair));
        let mut out = String::from(
            "addr_a\taddr_b\tonset_s\tlast_s\tseconds\tedge\tmin_ratio\tdz_ft\th_m\twarn_first_s\twarn_last_s\topen_seconds\topen_at_onset\tlead_s\n",
        );
        let mut by_pair: BTreeMap<(u32, u32), Vec<(i64, i64)>> = BTreeMap::new();
        for a in &self.ca {
            by_pair
                .entry(a.pair)
                .or_default()
                .push((a.start_ns, a.end_ns));
        }
        for list in by_pair.values_mut() {
            list.sort_unstable();
        }
        for e in &self.events {
            let chain: Vec<(i64, i64)> = by_pair
                .get(&e.pair)
                .map(|l| l.iter().copied().filter(|a| a.0 <= e.onset_ns).collect())
                .unwrap_or_default();
            let mut first = None;
            let mut last = None;
            let mut reach = e.onset_ns;
            for &(start, end) in chain.iter().rev() {
                if end + RERAISE_NS < reach {
                    break;
                }
                first = Some(start);
                last = last.or(Some(start));
                reach = start;
            }
            let secs = |v: Option<i64>| {
                v.map_or(String::new(), |s| {
                    ((e.onset_ns - s) / SECOND_NS).to_string()
                })
            };
            let edge = e.seconds <= 2 || e.min_ratio >= EDGE_RATIO;
            // Per second of the loss: whether an alert of the pair was open (its first to last
            // cycle). The lead is how long before onset the alert open at onset began.
            let alerts = by_pair.get(&e.pair).map_or(&[][..], Vec::as_slice);
            let open_at = |t: i64| alerts.iter().find(|a| a.0 <= t && t <= a.1);
            let mut open_seconds = 0u32;
            for &(from, to) in &e.runs {
                let mut t = from;
                while t <= to {
                    open_seconds += u32::from(open_at(t).is_some());
                    t += SECOND_NS;
                }
            }
            let at_onset = open_at(e.onset_ns);
            let lead = at_onset.map_or(String::new(), |a| {
                ((e.onset_ns - a.0) / SECOND_NS).to_string()
            });
            out.push_str(&format!(
                "{:06x}\t{:06x}\t{}\t{}\t{}\t{}\t{:.3}\t{:.0}\t{:.0}\t{}\t{}\t{}\t{}\t{}\n",
                e.pair.0,
                e.pair.1,
                e.onset_ns / SECOND_NS,
                e.last_ns / SECOND_NS,
                e.seconds,
                u8::from(edge),
                e.min_ratio,
                e.dz_ft,
                e.h_m,
                secs(first),
                secs(last),
                open_seconds,
                u8::from(at_onset.is_some()),
                lead
            ));
        }
        out
    }

    /// The table of the run, with every class rule.
    pub fn report(&mut self, peak_tracks: u32, msaw_on: bool) -> String {
        self.finish();
        let span_ns = self
            .first_ns
            .map_or(0, |first| self.last_ns - first + SECOND_NS);
        let hours = span_ns as f64 / (3600.0 * 1.0e9);
        let aircraft = self.fixes.len();
        let mut out = String::from("== nuisance measurement (row w2-01) ==\n");
        out.push_str(&format!(
            "window {:.4} h, {} distinct aircraft with a recorded position, peak live tracks {}\n",
            hours, aircraft, peak_tracks
        ));
        out.push_str(&format!(
            "recorded reports {} ({:.1} per aircraft per hour); gap to the aircraft's previous report: up to 1 s {}, up to 5 s {}, up to 15 s {}, up to 30 s {}, longer {}\n",
            self.reports,
            if hours > 0.0 && aircraft > 0 {
                self.reports as f64 / hours / aircraft as f64
            } else {
                0.0
            },
            self.gaps.first().copied().unwrap_or(0),
            self.gaps.get(1).copied().unwrap_or(0),
            self.gaps.get(2).copied().unwrap_or(0),
            self.gaps.get(3).copied().unwrap_or(0),
            self.gaps.get(4).copied().unwrap_or(0)
        ));
        let pct = |part: u64, whole: u64| share(part as usize, whole as usize);
        let tf = |i: usize| self.track_frames.get(i).copied().unwrap_or(0);
        out.push_str(&format!(
            "reports with an altitude {} ({}), with a vertical rate {} ({}), with a squawk {} ({})\n",
            self.reports_with_altitude,
            pct(self.reports_with_altitude, self.reports),
            self.reports_with_rate,
            pct(self.reports_with_rate, self.reports),
            self.reports_with_squawk,
            pct(self.reports_with_squawk, self.reports)
        ));
        let gap_total = self.gap_time_ns.first().copied().unwrap_or(0).max(1);
        let gap_share = |i: usize| {
            format!(
                "{:.2}%",
                self.gap_time_ns.get(i).copied().unwrap_or(0) as f64 * 100.0 / gap_total as f64
            )
        };
        out.push_str(&format!(
            "share of the time between reports (each gap held to 60 s) that is more than 3 s after the last report {}, more than 21 s after {}\n",
            gap_share(1),
            gap_share(2)
        ));
        out.push_str(&format!(
            "track-frames (confirmed tracks summed over frames) {}: coasting {} ({}), without altitude {} ({}), conflict alert rows with the vertical rate unknown {} ({})\n",
            tf(0),
            tf(1),
            pct(tf(1), tf(0)),
            tf(2),
            pct(tf(2), tf(0)),
            tf(3),
            pct(tf(3), tf(0))
        ));
        out.push_str("conflict alert rows with the vertical rate unknown, by cause\trows\tshare of the unknown\tshare of track-frames\n");
        for (cause, rows) in self.rate_causes.iter().enumerate().filter(|(_, n)| **n > 0) {
            out.push_str(&format!(
                "{}\t{}\t{}\t{}\n",
                crate::surveillance::rate_cause_name(cause),
                rows,
                pct(*rows, tf(3)),
                pct(*rows, tf(0))
            ));
        }
        out.push_str("the same rows by what was made of the aircraft's own reported rate\trows\tshare of the unknown\tshare of track-frames\n");
        for (outcome, rows) in self
            .rate_outcomes
            .iter()
            .enumerate()
            .filter(|(_, n)| **n > 0)
        {
            out.push_str(&format!(
                "{}\t{}\t{}\t{}\n",
                crate::surveillance::rate_outcome_name(outcome),
                rows,
                pct(*rows, tf(3)),
                pct(*rows, tf(0))
            ));
        }
        out.push_str(&format!(
            "default bound on an unknown vertical rate {} ft/min\n",
            crate::measure_access::ca_vrate_bound_fpm()
        ));
        out.push_str(&format!(
            "conflict alert minima: {}\n",
            minima_text(&self.config)
        ));
        out.push_str(
            "terminal volume centres: airport reference points of 30 airports, FAA NASR APT_BASE.csv, 28-day cycle effective 2026-10-29\n",
        );
        out.push_str(RULES_CA);
        let per_100 = |count: usize| {
            if hours > 0.0 && aircraft > 0 {
                count as f64 / hours / (aircraft as f64 / 100.0)
            } else {
                0.0
            }
        };
        let rows: Vec<(CaClass, i64, bool, bool)> = self
            .ca
            .iter()
            .map(|e| (e.class(), e.duration_ns(), e.closed_ns.is_none(), e.reraise))
            .collect();
        out.push_str(&format!(
            "conflict alerts raised {} (still open at the end {}), {:.4} per hour per 100 aircraft\n",
            rows.len(),
            rows.iter().filter(|r| r.2).count(),
            per_100(rows.len())
        ));
        out.push_str(
            "class\talerts\tshare\tper_hour_per_100_aircraft\tunder_3s\treraised_within_120s\n",
        );
        for class in CaClass::ALL {
            let of: Vec<_> = rows.iter().filter(|r| r.0 == class).collect();
            out.push_str(&format!(
                "{}\t{}\t{}\t{:.4}\t{}\t{}\n",
                class.name(),
                of.len(),
                share(of.len(), rows.len()),
                per_100(of.len()),
                of.iter().filter(|r| r.1 < TRANSIENT_NS).count(),
                of.iter().filter(|r| r.3).count()
            ));
        }
        out.push_str(&format!(
            "all\t{}\t{}\t{:.4}\t{}\t{}\n",
            rows.len(),
            share(rows.len(), rows.len()),
            per_100(rows.len()),
            rows.iter().filter(|r| r.1 < TRANSIENT_NS).count(),
            rows.iter().filter(|r| r.3).count()
        ));
        out.push_str(&duration_table(
            &CaClass::ALL.map(CaClass::name),
            rows.iter().map(|r| (r.0.index(), r.1)),
        ));
        self.report_categories(&mut out);
        self.report_open_exclusions(&mut out);
        self.report_tracking_causes(&mut out);
        self.report_rates(&mut out);
        self.report_ca_detail(&mut out);
        if msaw_on {
            self.report_msaw(&mut out, hours, aircraft);
        }
        out
    }

    /// The alerts by the FAA's seven nuisance categories (Q11), as far as a recorded clip can tell
    /// them apart: see [`CATEGORY_RULES`]. Each alert is in the first category it fits.
    fn report_categories(&self, out: &mut String) {
        let mut counts = [0usize; CATEGORY_NAMES.len()];
        for e in &self.ca {
            if let Some(slot) = counts.get_mut(category_of(e)) {
                *slot += 1;
            }
        }
        out.push_str(CATEGORY_RULES);
        out.push_str("category\talerts\tshare\tper_hour\n");
        let span_ns = self
            .first_ns
            .map_or(0, |first| self.last_ns - first + SECOND_NS);
        let hours = span_ns as f64 / (3600.0 * 1.0e9);
        for (name, count) in CATEGORY_NAMES.iter().zip(counts) {
            out.push_str(&format!(
                "{name}\t{count}\t{}\t{:.2}\n",
                share(count, self.ca.len()),
                if hours > 0.0 {
                    count as f64 / hours
                } else {
                    0.0
                }
            ));
        }
    }

    /// Pairs, the limit the code applied, the altitude of the alerts and the flags they carry.
    fn report_ca_detail(&self, out: &mut String) {
        let mut per_pair: BTreeMap<(u32, u32), i64> = BTreeMap::new();
        for e in &self.ca {
            *per_pair.entry(e.pair).or_insert(0) += 1;
        }
        let mut counts: Vec<i64> = per_pair.values().copied().collect();
        counts.sort_unstable();
        out.push_str(&format!(
            "distinct pairs {}; alerts per pair p50 {} p90 {} p99 {} max {}; alerts that are not a re-raise {}\n",
            counts.len(),
            nearest_rank(&counts, 50),
            nearest_rank(&counts, 90),
            nearest_rank(&counts, 99),
            counts.last().copied().unwrap_or(0),
            self.ca.iter().filter(|e| !e.reraise).count()
        ));
        out.push_str("limit the code applied at the alert's peak cycle (nominal minimum plus both tracks' 95 % radii), metres\tp50\tp90\tmax\n");
        for class in CaClass::ALL {
            let mut limits: Vec<i64> = self
                .ca
                .iter()
                .filter(|e| e.class() == class && e.h_eff_m.is_finite())
                .map(|e| e.h_eff_m as i64)
                .collect();
            limits.sort_unstable();
            out.push_str(&format!(
                "{}\t{}\t{}\t{}\n",
                class.name(),
                nearest_rank(&limits, 50),
                nearest_rank(&limits, 90),
                limits.last().copied().unwrap_or(0)
            ));
        }
        out.push_str(
            "by mean altitude at the peak cycle\talerts\tloss\tnear\tnuisance\tunverifiable\tnuisance share\n",
        );
        for (band, label) in ALT_BANDS.iter().enumerate() {
            out.push_str(&class_row(
                label,
                self.ca.iter().filter(|e| alt_band(e.alt_ft) == band),
            ));
        }
        out.push_str("by diagnostic flag of the alert (an alert can carry several)\talerts\tloss\tnear\tnuisance\tunverifiable\tnuisance share\n");
        for (bit, label) in FLAG_LABELS {
            out.push_str(&class_row(
                label,
                self.ca.iter().filter(|e| e.flags & bit != 0),
            ));
        }
        out.push_str(&class_row(
            "none of these",
            self.ca.iter().filter(|e| e.flags & FLAG_MASK == 0),
        ));
        self.report_ca_causes(out);
    }

    /// The alerts by rate known and coasting, altitude difference, time into the run and traffic kind.
    fn report_ca_causes(&self, out: &mut String) {
        out.push_str("by vertical rate and coasting (flags seen at some cycle of the alert)\talerts\tloss\tnear\tnuisance\tunverifiable\tnuisance share\n");
        for (label, rate, coast) in [
            ("rate unknown, coasting", true, true),
            ("rate unknown, never coasting", true, false),
            ("rate known, coasting", false, true),
            ("rate known, never coasting", false, false),
        ] {
            out.push_str(&class_row(
                label,
                self.ca.iter().filter(|e| {
                    (e.flags & oa_ca::AF_RATE_UNKNOWN != 0) == rate
                        && (e.flags & oa_ca::AF_COAST != 0) == coast
                }),
            ));
        }
        out.push_str("by recorded altitude difference at the first second\talerts\tloss\tnear\tnuisance\tunverifiable\tnuisance share\n");
        for (band, label) in DZ_BANDS.iter().enumerate() {
            out.push_str(&class_row(
                label,
                self.ca.iter().filter(|e| dz_band(e.dz_ft) == band),
            ));
        }
        out.push_str("same, alerts carrying vertical rate unknown only\talerts\tloss\tnear\tnuisance\tunverifiable\tnuisance share\n");
        for (band, label) in DZ_BANDS.iter().enumerate() {
            out.push_str(&class_row(
                label,
                self.ca
                    .iter()
                    .filter(|e| dz_band(e.dz_ft) == band && e.flags & oa_ca::AF_RATE_UNKNOWN != 0),
            ));
        }
        let first = self.first_ns.unwrap_or(0);
        out.push_str("by time since the first frame of the run\talerts\tof them with the recorded altitudes 6,000 ft or more apart\tnuisance share\n");
        for (label, lo, hi) in [
            ("first 60 s", 0, 60),
            ("60 s to under 300 s", 60, 300),
            ("300 s to under 600 s", 300, 600),
            ("600 s to under 1,800 s", 600, 1800),
            ("1,800 s and after", 1800, i64::MAX / SECOND_NS),
        ] {
            let of: Vec<&CaEpisode> = self
                .ca
                .iter()
                .filter(|e| {
                    let at = (e.start_ns - first) / SECOND_NS;
                    at >= lo && at < hi
                })
                .collect();
            out.push_str(&format!(
                "{label}\t{}\t{}\t{}\n",
                of.len(),
                of.iter().filter(|e| e.dz_ft >= 6000.0).count(),
                share(
                    of.iter().filter(|e| e.class() == CaClass::Nuisance).count(),
                    of.len()
                )
            ));
        }
        out.push_str("examples: the first 3 alerts from 600 s into the run on, carrying vertical rate unknown, with the recorded altitudes 6,000 ft or more apart and the aircraft within 9,260 m at the first second, that were never near (address a, address b, first cycle Unix s, recorded distance m, altitude difference ft, class)\n");
        for e in self
            .ca
            .iter()
            .filter(|e| {
                e.start_ns - first >= 600 * SECOND_NS
                    && e.flags & oa_ca::AF_RATE_UNKNOWN != 0
                    && e.dz_ft >= 6000.0
                    && e.h_m < 9260.0
                    && e.class() == CaClass::Nuisance
            })
            .take(3)
        {
            out.push_str(&format!(
                "{:06x}\t{:06x}\t{}\t{:.0}\t{:.0}\t{}\n",
                e.pair.0,
                e.pair.1,
                e.start_ns / SECOND_NS,
                e.h_m,
                e.dz_ft,
                e.class().name()
            ));
        }
        out.push_str("by traffic kind at the first second (barometric altitude, not above ground)\talerts\tloss\tnear\tnuisance\tunverifiable\tnuisance share\n");
        out.push_str(&class_row(
            "either aircraft last reported code 1200",
            self.ca.iter().filter(|e| e.vfr),
        ));
        out.push_str(&class_row(
            "both at or below 3,000 ft",
            self.ca.iter().filter(|e| e.both_low),
        ));
        out.push_str(&class_row(
            "midpoint in a terminal volume",
            self.ca.iter().filter(|e| e.terminal),
        ));
        out.push_str(&class_row(
            "1200 or both below 3,000 ft or in a terminal volume",
            self.ca.iter().filter(|e| e.vfr || e.both_low || e.terminal),
        ));
        out.push_str(&class_row(
            "both aircraft last reported code 1200 (rule D1, eligibility: Unknown)",
            self.ca.iter().filter(|e| e.vfr_both),
        ));
        out.push_str(&class_row(
            "both at or below 3,000 ft and over 5 NM from the 30 airports (rule D2, eligibility: Unknown)",
            self.ca.iter().filter(|e| e.low_far),
        ));
        out.push_str(&class_row(
            "under 0.1 NM with velocities within 5 m/s for 30 s or more (rule E, formation or duplicate address, measured only)",
            self.ca.iter().filter(|e| e.form_max_s >= FORMATION_MIN_S),
        ));
        out.push_str(&class_row(
            "none of those",
            self.ca
                .iter()
                .filter(|e| !(e.vfr || e.both_low || e.terminal)),
        ));
    }

    /// The distribution of the vertical rates the reports carry and of the altitude change between
    /// consecutive reports, in feet per minute, with the counts beyond fixed rates.
    fn report_rates(&self, out: &mut String) {
        out.push_str("vertical rates, ft/min (the report's rate is the decoded row's single rate, kept only with a barometric altitude, refused beyond 30,000; the altitude rate is from consecutive reports of one aircraft 4 to 20 s apart with both altitudes, outliers kept)\n");
        out.push_str("series\tn\tp50\tp99\tp99.9\tp99.99\tmax\tbeyond_6000\tbeyond_8000\tbeyond_8333\tbeyond_10000\tbeyond_15000\tbeyond_20000\tbeyond_30000\n");
        for (name, list) in [
            ("reported", &self.reported_rates),
            ("altitude_change", &self.altitude_rates),
        ] {
            let mut up: Vec<i64> = list.iter().map(|r| i64::from(r.unsigned_abs())).collect();
            up.sort_unstable();
            let q = |num: usize, den: usize| {
                let rank = (num * up.len()).div_ceil(den).max(1);
                up.get(rank - 1).copied().unwrap_or(0)
            };
            let beyond = |limit: i64| up.len() - up.partition_point(|r| *r <= limit);
            out.push_str(&format!(
                "{name}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                up.len(),
                q(50, 100),
                q(99, 100),
                q(999, 1000),
                q(9999, 10000),
                up.last().copied().unwrap_or(0),
                beyond(6000),
                beyond(8000),
                beyond(8333),
                beyond(10000),
                beyond(15000),
                beyond(20000),
                beyond(30000)
            ));
        }
        out.push_str("(the percentiles and max are of the absolute rate)\n");
    }

    fn report_msaw(&self, out: &mut String, hours: f64, aircraft: usize) {
        out.push_str(&format!(
            "terrain floor: synthetic flat 500 ft in latitude {} to {}, longitude {} to {}, nowhere else ({} frames)\n",
            FLOOR_LAT.0, FLOOR_LAT.1, FLOOR_LON.0, FLOOR_LON.1, self.msaw_frames
        ));
        out.push_str(RULES_MSAW);
        let per_100 = |count: usize| {
            if hours > 0.0 && aircraft > 0 {
                count as f64 / hours / (aircraft as f64 / 100.0)
            } else {
                0.0
            }
        };
        let total = self.msaw.len();
        out.push_str(&format!(
            "terrain warnings raised {} (still open at the end {}, peak grade warning {}), {:.4} per hour per 100 aircraft\n",
            total,
            self.msaw.iter().filter(|e| e.closed_ns.is_none()).count(),
            self.msaw.iter().filter(|e| e.warning).count(),
            per_100(total)
        ));
        out.push_str(
            "class\twarnings\tshare\tper_hour_per_100_aircraft\tunder_3s\treraised_within_120s\n",
        );
        for class in MsawClass::ALL {
            let of: Vec<_> = self.msaw.iter().filter(|e| e.class() == class).collect();
            out.push_str(&format!(
                "{}\t{}\t{}\t{:.4}\t{}\t{}\n",
                class.name(),
                of.len(),
                share(of.len(), total),
                per_100(of.len()),
                of.iter().filter(|e| e.duration_ns() < TRANSIENT_NS).count(),
                of.iter().filter(|e| e.reraise).count()
            ));
        }
        out.push_str(&format!(
            "all\t{}\t{}\t{:.4}\t{}\t{}\n",
            total,
            share(total, total),
            per_100(total),
            self.msaw
                .iter()
                .filter(|e| e.duration_ns() < TRANSIENT_NS)
                .count(),
            self.msaw.iter().filter(|e| e.reraise).count()
        ));
        out.push_str(&duration_table(
            &MsawClass::ALL.map(MsawClass::name),
            self.msaw
                .iter()
                .map(|e| (e.class().index(), e.duration_ns())),
        ));
    }
}

const RULES_CA: &str = "class rules (conflict alert; first cycle in conflict to last, judged on the recorded reports):\n\
  position of an aircraft at a second: its recorded report at that second, or the linear interpolation of the two recorded reports around it if they are no more than 30 s apart; none otherwise\n\
  separation: great-circle distance on a 6,371,008.8 m sphere, and the difference of the two recorded altitudes\n\
  minima: the largest horizontal and the largest vertical minimum at each aircraft and at the pair midpoint and mean altitude (oa_ca::pair_minima_over, as the code applies them to eligible aircraft)\n\
  window: every second from the alert's first cycle to 120 s after the cycle it was reported cleared (cut at the end of the run)\n\
  loss: at some second of the window both reports exist, both altitudes are known, distance < H and altitude difference < V\n\
  near: not loss, and at some second distance < 1.5 H and altitude difference < 1.5 V\n\
  unverifiable: neither, and no second of the window had both reports with both altitudes known\n\
  nuisance: all other alerts\n\
  under 3 s: last cycle in conflict minus first cycle in conflict is under 3 s\n\
  reraised: the pair's previous alert was reported cleared no more than 120 s before this one began\n\
  the code's own limit adds each track's 95 % radius to H and a coast allowance to V; the rules above do not\n";

/// The seven categories of the FAA's nuisance taxonomy (Q11: FAA TC-07/22 and the HFES 2008 paper)
/// in the order [`category_of`] tries them, then the alerts that were needed and those that could
/// not be judged. Three of the seven need a controller's word.
pub const CATEGORY_NAMES: [&str; 9] = [
    "tracking error",
    "repeat",
    "obnoxious (short)",
    "no action needed",
    "already addressing (needs a controller)",
    "someone else's problem (needs a controller)",
    "other separation type (needs a controller)",
    "needed (loss or near)",
    "unverifiable (no altitude on record)",
];

/// An alert shorter than this, ns, is counted as obnoxious: the FAA's criterion is that an alert
/// should last long enough for a controller's response to take effect, about 20 s (HFES 2008).
pub const OBNOXIOUS_NS: i64 = 20 * SECOND_NS;

const CATEGORY_RULES: &str = "nuisance categories (the FAA's seven, FAA TC-07/22; each alert is in the first that fits):\n\
  needed: the class above is loss or near; unverifiable: no recorded altitude to judge on; neither is a nuisance\n\
  tracking error: the alert carried a coasting, uncertain or unconfirmed-identity flag at the cycle it opened\n\
  repeat: re-raised within 120 s of the pair's previous alert\n\
  obnoxious (short): shorter than 20 s and not needed\n\
  no action needed: the other alerts judged nuisance (the pair never came near)\n\
  already addressing, someone else's problem, other separation type: counted 0 because a replay has no controller, no flight data of who owns an aircraft and no visual separation record; a controller's word is needed\n";

/// The index in [`CATEGORY_NAMES`] of an alert.
fn category_of(e: &CaEpisode) -> usize {
    match e.class() {
        CaClass::Loss | CaClass::Near => return 7,
        CaClass::Unverifiable => return 8,
        CaClass::Nuisance => {}
    }
    let doubt = oa_ca::AF_COAST | oa_ca::AF_UNCERTAIN | oa_ca::AF_IDENTITY_UNCONFIRMED;
    if e.flags_first & doubt != 0 {
        0
    } else if e.reraise {
        1
    } else if e.duration_ns() < OBNOXIOUS_NS {
        2
    } else {
        3
    }
}

const RULES_MSAW: &str = "class rules (terrain warning; first cycle below the floor within the look-ahead to last, judged on the recorded reports):\n\
  window: every second from the first cycle to 60 s after the cycle it was reported cleared (cut at the end of the run)\n\
  below: at some second of the window the aircraft's recorded position (as above) lies in the floor box and its altitude is below the floor the code reported at the alert's worst point\n\
  not below: no such second, and at least one second with a recorded report in the floor box and a known altitude\n\
  unverifiable: no second of the window with a recorded report in the floor box and a known altitude\n\
  under 3 s: last cycle in violation minus first is under 3 s; reraised: the aircraft's previous warning cleared no more than 120 s before this one began\n";

/// The altitude bands of the detail table, feet.
const ALT_BANDS: [&str; 5] = [
    "unknown",
    "below 3,000",
    "3,000 to below 10,000",
    "10,000 to below 18,000",
    "18,000 and above",
];

/// The bands of the altitude difference of a pair, feet.
const DZ_BANDS: [&str; 6] = [
    "unknown",
    "under 1,000",
    "1,000 to under 3,000",
    "3,000 to under 6,000",
    "6,000 to under 12,000",
    "12,000 and over",
];

fn dz_band(dz_ft: f64) -> usize {
    if !dz_ft.is_finite() {
        0
    } else if dz_ft < 1000.0 {
        1
    } else if dz_ft < 3000.0 {
        2
    } else if dz_ft < 6000.0 {
        3
    } else if dz_ft < 12_000.0 {
        4
    } else {
        5
    }
}

fn alt_band(alt_ft: f32) -> usize {
    if !alt_ft.is_finite() {
        0
    } else if alt_ft < 3000.0 {
        1
    } else if alt_ft < 10_000.0 {
        2
    } else if alt_ft < 18_000.0 {
        3
    } else {
        4
    }
}

const FLAG_LABELS: [(u16, &str); 5] = [
    (oa_ca::AF_ALT_UNKNOWN, "altitude unknown"),
    (oa_ca::AF_RATE_UNKNOWN, "vertical rate unknown"),
    (oa_ca::AF_COAST, "coasting"),
    (oa_ca::AF_UNCERTAIN, "uncertain"),
    (oa_ca::AF_ONE_GROUND, "one aircraft on the ground"),
];
const FLAG_MASK: u16 = oa_ca::AF_ALT_UNKNOWN
    | oa_ca::AF_RATE_UNKNOWN
    | oa_ca::AF_COAST
    | oa_ca::AF_UNCERTAIN
    | oa_ca::AF_ONE_GROUND;

/// One detail row: the alerts of `rows` and their classes.
fn class_row<'a>(label: &str, rows: impl Iterator<Item = &'a CaEpisode>) -> String {
    let mut by_class = [0usize; 4];
    for e in rows {
        if let Some(slot) = by_class.get_mut(e.class().index()) {
            *slot += 1;
        }
    }
    let total = by_class.iter().sum::<usize>();
    format!(
        "{label}\t{}\t{}\t{}\t{}\t{}\t{}\n",
        total,
        by_class.first().copied().unwrap_or(0),
        by_class.get(1).copied().unwrap_or(0),
        by_class.get(2).copied().unwrap_or(0),
        by_class.get(3).copied().unwrap_or(0),
        share(by_class.get(2).copied().unwrap_or(0), total)
    )
}

fn minima_text(config: &CaConfig) -> String {
    let default = &config.default_volume;
    format!(
        "default {} m / {} ft, {} ordered volumes, look-ahead {} s, hysteresis {} s",
        default.h_m,
        default.v_ft,
        config.n_volumes,
        config.look_ahead_ns / SECOND_NS,
        config.hysteresis_ns / SECOND_NS
    )
}

fn share(part: usize, whole: usize) -> String {
    if whole == 0 {
        "n/a".to_string()
    } else {
        format!("{:.2}%", part as f64 * 100.0 / whole as f64)
    }
}

/// The nearest-rank percentile `p` (1 to 100) of sorted `values`; zero when none.
pub fn nearest_rank(sorted: &[i64], p: usize) -> i64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = (p * sorted.len()).div_ceil(100).max(1);
    sorted.get(rank - 1).copied().unwrap_or(0)
}

/// The bucket edges of the duration table, seconds.
const EDGES_S: [i64; 5] = [3, 10, 30, 60, 120];

fn bucket(duration_ns: i64) -> usize {
    EDGES_S
        .iter()
        .position(|edge| duration_ns < edge * SECOND_NS)
        .unwrap_or(EDGES_S.len())
}

/// Duration buckets and percentiles, overall and per class, of `(class index, duration ns)`.
fn duration_table(names: &[&str], rows: impl Iterator<Item = (usize, i64)>) -> String {
    let rows: Vec<(usize, i64)> = rows.collect();
    let mut out = String::from(
        "duration (first to last cycle), seconds\tn\t<3\t3-10\t10-30\t30-60\t60-120\t>=120\tmin\tp50\tp90\tp99\tmax\n",
    );
    let mut line = |label: &str, durations: Vec<i64>| {
        let mut sorted = durations.clone();
        sorted.sort_unstable();
        let mut counts = [0usize; EDGES_S.len() + 1];
        for d in &durations {
            if let Some(slot) = counts.get_mut(bucket(*d)) {
                *slot += 1;
            }
        }
        let s = |ns: i64| ns / SECOND_NS;
        out.push_str(&format!(
            "{label}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            durations.len(),
            counts.first().copied().unwrap_or(0),
            counts.get(1).copied().unwrap_or(0),
            counts.get(2).copied().unwrap_or(0),
            counts.get(3).copied().unwrap_or(0),
            counts.get(4).copied().unwrap_or(0),
            counts.get(5).copied().unwrap_or(0),
            s(sorted.first().copied().unwrap_or(0)),
            s(nearest_rank(&sorted, 50)),
            s(nearest_rank(&sorted, 90)),
            s(nearest_rank(&sorted, 99)),
            s(sorted.last().copied().unwrap_or(0)),
        ));
    };
    line("all", rows.iter().map(|r| r.1).collect());
    for (index, name) in names.iter().enumerate() {
        line(
            name,
            rows.iter().filter(|r| r.0 == index).map(|r| r.1).collect(),
        );
    }
    out
}
