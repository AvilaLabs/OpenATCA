//! One frame of a recorded clip, taken apart: the alerts open in it, in the order of the alert list,
//! with where each pair's aircraft were, how far and how high apart, how old their newest reports
//! were, and counts of the whole frame by those figures (row w2-72, a finding for the alert flood).
//! Shell (B1, B3, B7): read only, nothing the session presents changes.
//!
//! Aircraft are named by their 24-bit address; the clip's data blocks carry no callsign that
//! reaches a track.

use crate::scale_nuisance::TERMINALS;
use crate::surveillance::ObservedTrack;
use oa_ca::grade::{grade_now, list_order_cmp};
use oa_ca::Alert;
use std::collections::BTreeMap;
use std::fmt::Write as _;

const NM_M: f64 = 1852.0;
const M_PER_DEG: f64 = 111_194.9;
/// Pairs listed in full.
const WORST: usize = 20;

fn flat_m(lat_a: f64, lon_a: f64, lat_b: f64, lon_b: f64) -> f64 {
    let mut dlon = lon_b - lon_a;
    if dlon > 180.0 {
        dlon -= 360.0;
    } else if dlon < -180.0 {
        dlon += 360.0;
    }
    let east = dlon * ((lat_a + lat_b) / 2.0).to_radians().cos() * M_PER_DEG;
    let north = (lat_b - lat_a) * M_PER_DEG;
    east.hypot(north)
}

fn degrees(e7: i32) -> f64 {
    f64::from(e7) / 1.0e7
}

/// The nearest of the thirty terminal reference points: its name and the distance, metres.
pub(crate) fn nearest_terminal(lat: f64, lon: f64) -> (&'static str, f64) {
    TERMINALS
        .iter()
        .map(|&(name, tlat, tlon)| (name, flat_m(lat, lon, tlat, tlon)))
        .fold(
            ("", f64::INFINITY),
            |best, now| {
                if now.1 < best.1 {
                    now
                } else {
                    best
                }
            },
        )
}

fn speed_kt(t: &ObservedTrack) -> f64 {
    f64::from(t.east_mmps).hypot(f64::from(t.north_mmps)) / 1000.0 / 0.514_444
}

fn age_s(t: &ObservedTrack) -> f64 {
    (t.state_ns - t.newest_source_ns) as f64 / 1.0e9
}

fn band(value: f64, edges: &[f64]) -> usize {
    edges.iter().take_while(|&&e| value >= e).count()
}

fn bump(counts: &mut [usize], at: usize) {
    if let Some(n) = counts.get_mut(at) {
        *n += 1;
    }
}

fn bands(out: &mut String, title: &str, names: &[&str], counts: &[usize]) {
    let _ = write!(out, "{title}:");
    for (name, n) in names.iter().zip(counts) {
        let _ = write!(out, " {name} {n},");
    }
    out.push('\n');
}

/// The dump of the frame at `time_ns` with `open` alerts and `tracks`.
pub fn frame_dump(time_ns: i64, open: &[Alert], tracks: &[ObservedTrack]) -> String {
    let by_addr: BTreeMap<u32, &ObservedTrack> = tracks.iter().map(|t| (t.address, t)).collect();
    let mut order: Vec<&Alert> = open.iter().collect();
    order.sort_by(|a, b| list_order_cmp(a, b));
    let mut out = String::new();
    let _ = writeln!(
        out,
        "== frame dump at {} s: {} open alerts, {} tracks ==",
        time_ns / 1_000_000_000,
        open.len(),
        tracks.len()
    );
    write_summary(&mut out, &order, &by_addr);
    write_worst(&mut out, &order, &by_addr, time_ns);
    out
}

/// The counts of the open alerts by grade, separation, altitude, report age, speed and flags.
fn write_summary(out: &mut String, order: &[&Alert], by_addr: &BTreeMap<u32, &ObservedTrack>) {
    let out = &mut *out;
    let mut aircraft = std::collections::BTreeSet::new();
    let (mut h, mut dz, mut alt, mut age, mut slow, mut term) = (
        [0usize; 6],
        [0usize; 6],
        [0usize; 5],
        [0usize; 5],
        [0usize; 3],
        [0usize; 4],
    );
    let mut missing = 0usize;
    let mut grades = [0usize; 4];
    let mut flags = [0usize; 10];
    for alert in order {
        aircraft.insert(alert.addr_a);
        aircraft.insert(alert.addr_b);
        bump(&mut grades, usize::from(grade_now(alert).rank()));
        for (bit, n) in flags.iter_mut().enumerate() {
            if alert.flags & (1 << bit) != 0 {
                *n += 1;
            }
        }
        let (Some(a), Some(b)) = (by_addr.get(&alert.addr_a), by_addr.get(&alert.addr_b)) else {
            missing += 1;
            continue;
        };
        let dist = flat_m(
            degrees(a.lat_e7),
            degrees(a.lon_e7),
            degrees(b.lat_e7),
            degrees(b.lon_e7),
        );
        bump(&mut h, band(dist / NM_M, &[1.0, 2.0, 3.0, 5.0, 8.0]));
        let dzf = (f64::from(a.altitude_ft) - f64::from(b.altitude_ft)).abs();
        bump(
            &mut dz,
            band(dzf, &[500.0, 1000.0, 3000.0, 6000.0, 12000.0]),
        );
        let mean_alt = (f64::from(a.altitude_ft) + f64::from(b.altitude_ft)) / 2.0;
        bump(
            &mut alt,
            band(mean_alt, &[1500.0, 3000.0, 10000.0, 18000.0]),
        );
        bump(
            &mut age,
            band(age_s(a).max(age_s(b)), &[1.0, 5.0, 15.0, 30.0]),
        );
        bump(
            &mut slow,
            band(speed_kt(a).min(speed_kt(b)), &[40.0, 100.0]),
        );
        let (_, td) = nearest_terminal(degrees(a.lat_e7), degrees(a.lon_e7));
        bump(&mut term, band(td / NM_M, &[5.0, 10.0, 30.0]));
    }
    let _ = writeln!(
        out,
        "distinct aircraft in open alerts {}; alerts with a track missing from the frame {}",
        aircraft.len(),
        missing
    );
    bands(
        out,
        "grade now",
        &["advisory", "caution", "warning"],
        grades.get(1..).unwrap_or(&[]),
    );
    bands(
        out,
        "horizontal separation now, NM",
        &["<1", "1-2", "2-3", "3-5", "5-8", ">=8"],
        &h,
    );
    bands(
        out,
        "altitude difference now, ft",
        &[
            "<500",
            "500-1000",
            "1000-3000",
            "3000-6000",
            "6000-12000",
            ">=12000",
        ],
        &dz,
    );
    bands(
        out,
        "mean altitude, ft",
        &["<1500", "1500-3000", "3000-10000", "10000-18000", ">=18000"],
        &alt,
    );
    bands(
        out,
        "age of the older newest report, s",
        &["<1", "1-5", "5-15", "15-30", ">=30"],
        &age,
    );
    bands(
        out,
        "slower aircraft's ground speed, kt",
        &["<40 (on the ground or hovering)", "40-100", ">=100"],
        &slow,
    );
    bands(
        out,
        "first aircraft's distance to the nearest of the 30 terminal reference points, NM",
        &["<5", "5-10", "10-30", ">=30"],
        &term,
    );
    let names = [
        "alt_unknown",
        "coast",
        "uncertain",
        "radar_only",
        "identity_unconfirmed",
        "one_ground",
        "rate_unknown",
        "suppressed",
        "ground_closed",
        "same_aircraft",
    ];
    let _ = write!(out, "flags:");
    for (name, n) in names.iter().zip(flags) {
        let _ = write!(out, " {name} {n},");
    }
    out.push('\n');
}

/// The most urgent alerts first, one row each with both aircraft.
fn write_worst(
    out: &mut String,
    order: &[&Alert],
    by_addr: &BTreeMap<u32, &ObservedTrack>,
    time_ns: i64,
) {
    let _ = writeln!(
        out,
        "the {WORST} first in the order of the list (grade, time to loss, time open); a and b are 24-bit addresses; lat lon deg, alt ft, rate ft/min, gs kt, age s of the newest report, r95 m"
    );
    let _ = writeln!(
        out,
        "rank\tgrade\ta\tb\topen_s\tttl_s\tflags\th_nm\tdz_ft\tnear_terminal\ta_lat\ta_lon\ta_alt\ta_rate\ta_gs\ta_age\ta_r95\tb_lat\tb_lon\tb_alt\tb_rate\tb_gs\tb_age\tb_r95"
    );
    for (rank, alert) in order.iter().take(WORST).enumerate() {
        let (Some(a), Some(b)) = (by_addr.get(&alert.addr_a), by_addr.get(&alert.addr_b)) else {
            let _ = writeln!(
                out,
                "{}\t{}\t{:06x}\t{:06x}\ta track is not in the frame",
                rank + 1,
                grade_now(alert).word(),
                alert.addr_a,
                alert.addr_b
            );
            continue;
        };
        let (la, lo) = (degrees(a.lat_e7), degrees(a.lon_e7));
        let dist = flat_m(la, lo, degrees(b.lat_e7), degrees(b.lon_e7));
        let (name, td) = nearest_terminal(la, lo);
        let _ = writeln!(
            out,
            "{}\t{}\t{:06x}\t{:06x}\t{}\t{:.0}\t{}\t{:.2}\t{}\t{} {:.0} NM\t{la:.4}\t{lo:.4}\t{}\t{}\t{:.0}\t{:.1}\t{:.0}\t{:.4}\t{:.4}\t{}\t{}\t{:.0}\t{:.1}\t{:.0}",
            rank + 1,
            grade_now(alert).word(),
            alert.addr_a,
            alert.addr_b,
            (time_ns - alert.start_ns) / 1_000_000_000,
            alert.ttl_first_s,
            alert.flags,
            dist / NM_M,
            (i64::from(a.altitude_ft) - i64::from(b.altitude_ft)).abs(),
            name,
            td / NM_M,
            a.altitude_ft,
            a.vertical_rate_fpm,
            speed_kt(a),
            age_s(a),
            f64::from(a.r95_mm) / 1000.0,
            degrees(b.lat_e7),
            degrees(b.lon_e7),
            b.altitude_ft,
            b.vertical_rate_fpm,
            speed_kt(b),
            age_s(b),
            f64::from(b.r95_mm) / 1000.0,
        );
    }
}
