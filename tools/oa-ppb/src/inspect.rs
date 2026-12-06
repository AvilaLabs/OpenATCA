//! The text report of a read: counts by reason, per-sensor counts, the plane map and each site's
//! fit. Shell (B1).

use crate::plane::PlaneMap;
use crate::reader::Capture;
use crate::sites::SiteFit;
use std::fmt::Write;

/// The read counts and sensor table as text.
pub fn counts_report(cap: &Capture) -> String {
    let c = &cap.counts;
    let mut s = String::new();
    let _ = writeln!(s, "lines read                     {}", c.lines);
    let _ = writeln!(s, "  blank                        {}", c.blank_lines);
    let _ = writeln!(
        s,
        "  unreadable, too few fields   {}",
        c.unreadable_too_short
    );
    let _ = writeln!(
        s,
        "  unreadable, bad time         {}",
        c.unreadable_bad_time
    );
    let _ = writeln!(s, "  outside the time window      {}", c.outside_window);
    let _ = writeln!(s, "  in a sealed window           {}", c.sealed_window);
    let _ = writeln!(s, "  status or other (no plot/track) {}", c.status_or_other);
    let _ = writeln!(s, "  STARS track records          {}", c.track_rows);
    let _ = writeln!(s, "    kept as track points       {}", c.track_rows_kept);
    let _ = writeln!(
        s,
        "    not Established            {}",
        c.track_rows_not_established
    );
    let _ = writeln!(
        s,
        "    without a position         {}",
        c.track_rows_no_position
    );
    let _ = writeln!(s, "  sensor target reports (plots) {}", c.plot_lines);
    let _ = writeln!(s, "    radar plots used           {}", c.plots_used);
    let _ = writeln!(s, "    ADS-B reports used         {}", c.ads_used);
    let _ = writeln!(
        s,
        "    set aside, sensor not in header   {}",
        c.set_aside_unknown_sensor
    );
    let _ = writeln!(
        s,
        "    set aside, no range        {}",
        c.set_aside_missing_range
    );
    let _ = writeln!(
        s,
        "    set aside, range out of {}..{} NM  {}",
        crate::reader::MIN_RANGE_NM,
        crate::reader::MAX_RANGE_NM,
        c.set_aside_bad_range
    );
    let _ = writeln!(
        s,
        "    set aside, no azimuth      {}",
        c.set_aside_missing_azimuth
    );
    let _ = writeln!(
        s,
        "    set aside, azimuth over 4095 {}",
        c.set_aside_bad_azimuth
    );
    let _ = writeln!(s, "    ADS-B set aside, no ICAO address {}", c.ads_no_icao);
    let _ = writeln!(s, "    ADS-B set aside, no position {}", c.ads_no_position);
    let _ = writeln!(s, "sensor: used / radar-only / beacon-only / reinforced / other | Mode 3/A valid, flag not V, not octal | Mode C valid, flag not V | track records");
    for (i, sc) in c.per_sensor.iter().enumerate() {
        let name = cap.header.sensors.get(i).map_or("?", |x| x.name.as_str());
        let ads = if cap.ads_sites.contains(&i) {
            " (ADS-B)"
        } else {
            ""
        };
        let _ = writeln!(
            s,
            "  {name}{ads}: {} / {} / {} / {} / {} | {}, {}, {} | {}, {} | {}",
            sc.plots_used,
            sc.radar_only,
            sc.beacon_only,
            sc.reinforced,
            sc.other_report,
            sc.mode_a_valid,
            sc.mode_a_flag_not_v,
            sc.mode_a_not_octal,
            sc.mode_c_valid,
            sc.mode_c_flag_not_v,
            sc.track_rows
        );
    }
    let _ = writeln!(
        s,
        "ADS-B reports kept {} of {} aircraft; STARS track points {}",
        cap.ads.len(),
        cap.callsigns.len(),
        cap.refs.len()
    );
    s
}

/// The plane map and the site fits as text.
pub fn sites_report(map: &PlaneMap, fits: &[SiteFit]) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "plane map (cubic) over {} samples: residual median {:.1} m, p95 {:.1} m, p99 {:.1} m",
        map.samples, map.resid_m[0], map.resid_m[1], map.resid_m[2]
    );
    for f in fits {
        let _ = writeln!(
            s,
            "site {}: lat {:.5} lon {:.5}, {} plots, period {:.4} s (coherence {:.3}), STARS registration over {} plots: range {:+.1} m, azimuth {:+.4} deg",
            f.name, f.site.lat_deg, f.site.lon_deg, f.plots, f.period_s, f.coherence, f.calib_n, f.calib.range_m, f.calib.az_deg
        );
    }
    s
}
