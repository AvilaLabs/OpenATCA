//! The `incident` command of `ppb-run` and the report it prints. Shell (B1): reads a capture,
//! runs the fusion with and without ADS-B, gives each run's tracks to the conflict alert of
//! `incident`, and prints aggregates and timings. No row of the file is printed.

use crate::incident::{analyse_msaw, AlertRec, Analysis, Params, TERMINAL_H_NM, TERMINAL_V_FT};
use crate::incident_msaw::MsawOptions;
use crate::plane::PlaneMap;
use crate::reader::{read_capture, Capture, Options, NM_M};
use crate::row::{num, parse_time};
use crate::run::run;
use crate::sites::fit_sites;
use crate::truth::{dist_m, Approach, Truth, Who, NS};
use oa_ca::{
    AF_ALT_UNKNOWN, AF_COAST, AF_IDENTITY_UNCONFIRMED, AF_ONE_GROUND, AF_RADAR_ONLY,
    AF_RATE_UNKNOWN, AF_SUPPRESSED, AF_UNCERTAIN,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::BufReader;
use std::path::Path;

/// What the command line asked for. A7.2: cold, one per run.
#[derive(Debug, Clone)]
pub struct Args {
    pub read: Options,
    pub aircraft: Option<Who>,
    pub with: Option<Who>,
    pub event_ns: Option<i64>,
    pub find: Option<String>,
    /// The closest approach of any two moving aircraft in the reports is the event.
    pub search: bool,
    /// The event has the one aircraft only (no partner is looked for).
    pub alone: bool,
    pub h_nm: f64,
    pub v_ft: f64,
    pub pre_min: i64,
    pub post_min: i64,
    pub window_min: i64,
    /// Print the calibration of the tracker's vertical rate against the ADS-B altitudes, for the
    /// run of the radar plots alone (row w4-21).
    pub rate_calibration: bool,
    /// The input manifest of the terrain warning (`OA-MSAW-INPUTS`), kept local; the terrain
    /// warning is run when it is given.
    pub msaw: Option<std::path::PathBuf>,
}

impl Default for Args {
    fn default() -> Self {
        Args {
            read: Options::default(),
            aircraft: None,
            with: None,
            event_ns: None,
            find: None,
            search: false,
            alone: false,
            h_nm: TERMINAL_H_NM,
            v_ft: TERMINAL_V_FT,
            pre_min: 12,
            post_min: 5,
            window_min: 5,
            rate_calibration: false,
            msaw: None,
        }
    }
}

fn minutes(it: &mut std::slice::Iter<'_, String>, flag: &str) -> Result<i64, String> {
    it.next()
        .ok_or_else(|| format!("{flag} needs a number"))?
        .parse::<i64>()
        .ok()
        .filter(|m| (1..=240).contains(m))
        .ok_or_else(|| format!("{flag} is whole minutes from 1 to 240"))
}

fn who(it: &mut std::slice::Iter<'_, String>, flag: &str) -> Result<Who, String> {
    Who::parse(it.next().ok_or_else(|| format!("{flag} needs a name"))?)
        .ok_or_else(|| format!("{flag} needs a callsign or a six-digit hex address"))
}

fn time(it: &mut std::slice::Iter<'_, String>, flag: &str) -> Result<i64, String> {
    parse_time(it.next().ok_or_else(|| format!("{flag} needs a time"))?)
        .ok_or_else(|| format!("bad {flag} time"))
}

/// Reads the options after `incident FILE`.
pub fn parse(args: &[String]) -> Result<Args, String> {
    let mut a = Args::default();
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        match flag.as_str() {
            "--ads" => {
                let v = it.next().ok_or("--ads needs names")?;
                a.read.ads_sensors = v.split(',').map(str::to_owned).collect();
            }
            "--from" => a.read.from_ns = Some(time(&mut it, "--from")?),
            "--to" => a.read.to_ns = Some(time(&mut it, "--to")?),
            "--event" => a.event_ns = Some(time(&mut it, "--event")?),
            "--aircraft" => a.aircraft = Some(who(&mut it, "--aircraft")?),
            "--with" => a.with = Some(who(&mut it, "--with")?),
            "--search" => a.search = true,
            "--rate-calibration" => a.rate_calibration = true,
            "--alone" => a.alone = true,
            "--msaw" => {
                a.msaw = Some(
                    it.next()
                        .ok_or("--msaw needs the path of an input manifest")?
                        .into(),
                );
            }
            "--find" => a.find = Some(it.next().ok_or("--find needs text")?.clone()),
            "--h-nm" => {
                a.h_nm = it
                    .next()
                    .and_then(|v| num(v))
                    .filter(|v| (0.1..=20.0).contains(v))
                    .ok_or("--h-nm is nautical miles from 0.1 to 20")?;
            }
            "--v-ft" => {
                a.v_ft = it
                    .next()
                    .and_then(|v| num(v))
                    .filter(|v| (50.0..=10_000.0).contains(v))
                    .ok_or("--v-ft is feet from 50 to 10000")?;
            }
            "--pre-min" => a.pre_min = minutes(&mut it, "--pre-min")?,
            "--post-min" => a.post_min = minutes(&mut it, "--post-min")?,
            "--window-min" => a.window_min = minutes(&mut it, "--window-min")?,
            other => return Err(format!("unknown argument {other}")),
        }
    }
    if a.with.is_some() && a.aircraft.is_none() {
        return Err("--with needs --aircraft".to_owned());
    }
    if a.alone && (a.with.is_some() || a.search || a.aircraft.is_none()) {
        return Err("--alone is for one --aircraft, without --with or --search".to_owned());
    }
    if a.search && a.aircraft.is_some() {
        return Err("--search names no aircraft".to_owned());
    }
    if a.window_min > a.pre_min || a.window_min > a.post_min {
        return Err("--window-min must not exceed --pre-min or --post-min".to_owned());
    }
    Ok(a)
}

/// Unix ns as `Mon dd yyyy hh:mm:ss` UTC.
pub fn utc(ns: i64) -> String {
    let secs = ns.div_euclid(NS);
    let (days, tod) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let name = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .get(usize::try_from(month - 1).unwrap_or(0))
    .copied()
    .unwrap_or("???");
    format!(
        "{name} {day:02} {year} {:02}:{:02}:{:02}",
        tod / 3600,
        tod % 3600 / 60,
        tod % 60
    )
}

fn flag_names(flags: u16) -> String {
    let names = [
        (AF_ALT_UNKNOWN, "altitude unknown"),
        (AF_COAST, "coasting track"),
        (AF_UNCERTAIN, "uncertain track"),
        (AF_RADAR_ONLY, "radar only"),
        (AF_IDENTITY_UNCONFIRMED, "identity unconfirmed"),
        (AF_ONE_GROUND, "one on the ground"),
        (AF_RATE_UNKNOWN, "vertical rate unknown"),
        (AF_SUPPRESSED, "suppressed"),
    ];
    let list: Vec<&str> = names
        .iter()
        .filter(|(bit, _)| flags & bit != 0)
        .map(|(_, n)| *n)
        .collect();
    if list.is_empty() {
        "none".to_owned()
    } else {
        list.join(", ")
    }
}

fn seconds_before(event_ns: i64, t_ns: i64) -> String {
    let d = (event_ns - t_ns) as f64 / 1e9;
    if d >= 0.0 {
        format!("{d:.0} s before the event")
    } else {
        format!("{:.0} s after the event", -d)
    }
}

/// How an alert episode was widened: a coasting or uncertain track in it.
fn poor(r: &AlertRec) -> bool {
    r.flags & (AF_COAST | AF_UNCERTAIN) != 0
}

fn min_v(r: &AlertRec) -> String {
    if r.min_v_miss_ft.is_nan() {
        "unknown".to_owned()
    } else {
        format!("{:.0}", r.min_v_miss_ft)
    }
}

/// What the alerts of the pair, or of the one aircraft, did.
fn subject_lines(a: &Analysis, p: &Params, out: &mut String) {
    let h = &a.held;
    let who = if p.pair.is_some() { "pair" } else { "aircraft" };
    let both = p.pair.is_some();
    let _ = writeln!(
        out,
        "tracks holding the {who}, over the {} seconds of the window in which the reports give a position for {}: first aircraft {}{}; a track carrying the aircraft's own address: first {}{}",
        h.seconds,
        if both { "both" } else { "it" },
        h.a,
        if both { format!(", second aircraft {}, both {}", h.b, h.both) } else { String::new() },
        h.own_a,
        if both { format!(", second {}", h.own_b) } else { String::new() }
    );
    match h.at_event {
        Some((x, y)) => {
            let _ = writeln!(
                out,
                "at the event second: first aircraft held {x}{}",
                if p.pair.is_some() {
                    format!(", second aircraft held {y}")
                } else {
                    String::new()
                }
            );
        }
        None => {
            let _ = writeln!(out, "at the event second: no ADS-B position");
        }
    }
    let list = if p.pair.is_some() {
        &a.pair_alerts
    } else {
        &a.subject_alerts
    };
    let eps: Vec<&AlertRec> = list.iter().filter_map(|&i| a.alerts.get(i)).collect();
    let Some(first) = eps.iter().min_by_key(|r| r.start_ns) else {
        let _ = writeln!(out, "alert on the {who}: none");
        return;
    };
    let _ = writeln!(
        out,
        "alert on the {who}: {} episode(s) in the replay; first at {} ({}), predicted loss {:.0} s ahead at its first cycle; smallest predicted miss in it {:.0} m and {} ft; flags: {}",
        eps.len(),
        utc(first.start_ns),
        seconds_before(p.event_ns, first.start_ns),
        first.ttl_first_s,
        first.min_h_miss_m,
        min_v(first),
        flag_names(first.flags)
    );
    match eps.iter().filter(|r| !poor(r)).min_by_key(|r| r.start_ns) {
        Some(f) => {
            let _ = writeln!(
                out,
                "first alert with no coasting or uncertain track in it: {} ({}), predicted loss {:.0} s ahead at its first cycle",
                utc(f.start_ns),
                seconds_before(p.event_ns, f.start_ns),
                f.ttl_first_s
            );
        }
        None => {
            let _ = writeln!(
                out,
                "first alert with no coasting or uncertain track in it: none"
            );
        }
    }
    let lo = p.event_ns - p.window_ns;
    let hi = p.event_ns + p.window_ns;
    let mut near: Vec<&&AlertRec> = eps
        .iter()
        .filter(|r| r.start_ns <= hi && r.end_ns >= lo)
        .collect();
    near.sort_by_key(|r| r.start_ns);
    let _ = writeln!(
        out,
        "episodes within the window around the event: {}",
        near.len()
    );
    for r in near.iter().take(MAX_LISTED) {
        let _ = writeln!(
            out,
            "  from {} s to {} s of the event; at its start {}; predicted loss {:.0} s ahead; widened by a coasting or uncertain track: {}",
            (r.start_ns - p.event_ns) / NS,
            (r.end_ns - p.event_ns) / NS,
            start_text(r),
            r.ttl_first_s,
            poor(r)
        );
    }
}

/// The separation of the two tracks at the first cycle of an episode and how the vertical part
/// of the test went.
fn start_text(r: &AlertRec) -> String {
    let feet = |v: f32| {
        if v.is_nan() {
            "unknown".to_owned()
        } else {
            format!("{v:.0}")
        }
    };
    let vertical = if r.start_flags & AF_ALT_UNKNOWN != 0 {
        "vertical test skipped, an altitude unknown"
    } else if r.start_flags & AF_RATE_UNKNOWN != 0 {
        "vertical test skipped, a vertical rate unknown (horizontal only)"
    } else {
        "vertical test used"
    };
    format!(
        "horizontal {:.0} m, vertical {} ft (altitudes {} and {} ft), {vertical}",
        r.start_h_m,
        feet(r.start_v_ft),
        feet(r.start_alt_ft[0]),
        feet(r.start_alt_ft[1])
    )
}

/// Most episodes of the event aircraft listed one by one.
const MAX_LISTED: usize = 12;

/// The alerts of every other pair in the minutes around the event.
fn nuisance_lines(a: &Analysis, p: &Params, out: &mut String) {
    let lo = p.event_ns - p.window_ns;
    let hi = p.event_ns + p.window_ns;
    let mine = |i: &usize| a.pair_alerts.contains(i) || a.subject_alerts.contains(i);
    let others: Vec<&AlertRec> = a
        .alerts
        .iter()
        .enumerate()
        .filter(|(i, r)| !mine(i) && r.start_ns <= hi && r.end_ns >= lo)
        .map(|(_, r)| r)
        .collect();
    let pairs = |list: &[&AlertRec]| {
        list.iter()
            .map(|r| (r.addr_a, r.addr_b))
            .collect::<std::collections::BTreeSet<_>>()
            .len()
    };
    let firm: Vec<&AlertRec> = others.iter().filter(|r| !poor(r)).copied().collect();
    let open_at = |list: &[&AlertRec]| {
        list.iter()
            .filter(|r| r.start_ns <= p.event_ns && r.end_ns >= p.event_ns)
            .count()
    };
    let w = p.window_ns / (60 * NS);
    let _ = writeln!(
        out,
        "alerts on other pairs within {w} min of the event: {} episodes on {} pairs, {} open at the event second, most open at once {}",
        others.len(),
        pairs(&others),
        open_at(&others),
        a.open_max_in_window
    );
    let _ = writeln!(
        out,
        "  of them with no coasting or uncertain track in the episode: {} episodes on {} pairs, {} open at the event second",
        firm.len(),
        pairs(&firm),
        open_at(&firm)
    );
    let mut per_minute = vec![0u32; usize::try_from(2 * w).unwrap_or(0)];
    for r in firm.iter().filter(|r| r.start_ns >= lo && r.start_ns < hi) {
        let m = usize::try_from((r.start_ns - lo) / (60 * NS)).unwrap_or(0);
        if let Some(c) = per_minute.get_mut(m) {
            *c += 1;
        }
    }
    let list: Vec<String> = per_minute.iter().map(u32::to_string).collect();
    let _ = writeln!(
        out,
        "  of those, started in each minute from {w} min before to {w} min after the event: {}",
        list.join(" ")
    );
}

/// What the episodes of other pairs near the event, started in the ten minutes before it, are
/// made of: one count per class, each episode in every class it fits (a measuring aid for the
/// severity work of w4-21, not an output of the engine).
fn cause_lines(a: &Analysis, p: &Params, out: &mut String) {
    let Some((lat, lon)) = p.event_pos else {
        return;
    };
    let mine = |i: &usize| a.pair_alerts.contains(i) || a.subject_alerts.contains(i);
    let lo = p.event_ns - 10 * 60 * NS;
    let near: Vec<&AlertRec> = a
        .alerts
        .iter()
        .enumerate()
        .filter(|(i, r)| {
            !mine(i)
                && r.start_ns >= lo
                && r.start_ns < p.event_ns
                && dist_m(
                    (lat, lon),
                    (f64::from(r.lat_e7) / 1e7, f64::from(r.lon_e7) / 1e7),
                ) <= NEAR_NM * NM_M
        })
        .map(|(_, r)| r)
        .collect();
    let n = |f: &dyn Fn(&AlertRec) -> bool| near.iter().filter(|r| f(r)).count();
    let v_min = p.v_ft as f32;
    let classes: [(&str, usize); 13] = [
        ("all", near.len()),
        (
            "vertical test used",
            n(&|r| r.start_flags & (AF_RATE_UNKNOWN | AF_ALT_UNKNOWN) == 0),
        ),
        ("rate unknown", n(&|r| r.start_flags & AF_RATE_UNKNOWN != 0)),
        (
            "altitude unknown",
            n(&|r| r.start_flags & AF_ALT_UNKNOWN != 0),
        ),
        ("coasting or uncertain", n(&|r| poor(r))),
        (
            "lasting under 10 s",
            n(&|r| r.end_ns - r.start_ns < 10 * NS),
        ),
        (
            "vertically apart by the minimum at the start",
            n(&|r| r.start_v_ft >= v_min),
        ),
        (
            "both under 1500 ft at the start",
            n(&|r| r.start_alt_ft.iter().all(|x| *x < 1500.0)),
        ),
        (
            "predicted loss within 30 s at the start",
            n(&|r| r.ttl_first_s <= 30.0),
        ),
        (
            "predicted loss within 60 s at the start",
            n(&|r| r.ttl_first_s <= 60.0),
        ),
        (
            "smallest predicted miss under 0.5 NM and 300 ft",
            n(&|r| r.min_h_miss_m < 926.0 && r.min_v_miss_ft < 300.0),
        ),
        ("actually came within 1 NM", n(&|r| r.h_now_peak_m < 1852.0)),
        (
            "one at or below 100 ft at the start",
            n(&|r| r.start_alt_ft.iter().any(|x| *x <= 100.0)),
        ),
    ];
    let cells: Vec<String> = classes.iter().map(|(k, c)| format!("{k} {c}")).collect();
    let _ = writeln!(
        out,
        "episodes of other pairs within {NEAR_NM} NM, started in the 10 min before the event, by class: {}",
        cells.join("; ")
    );
}

/// Episodes and distinct pairs of other pairs per minute near the event, over the ten minutes
/// before it, with and without a coasting or uncertain track in the episode. An episode is
/// counted in each minute it is open in and is near when its midpoint at the most urgent cycle
/// is within [`NEAR_NM`] of the event.
fn near_lines(a: &Analysis, p: &Params, out: &mut String) {
    let Some((lat, lon)) = p.event_pos else {
        return;
    };
    let mine = |i: &usize| a.pair_alerts.contains(i) || a.subject_alerts.contains(i);
    let near: Vec<&AlertRec> = a
        .alerts
        .iter()
        .enumerate()
        .filter(|(i, r)| {
            !mine(i)
                && dist_m(
                    (lat, lon),
                    (f64::from(r.lat_e7) / 1e7, f64::from(r.lon_e7) / 1e7),
                ) <= NEAR_NM * NM_M
        })
        .map(|(_, r)| r)
        .collect();
    for (label, only_firm) in [("all", false), ("no coasting or uncertain track", true)] {
        let mut cells = Vec::new();
        for m in (0..10usize).rev() {
            if a.cycles_before.get(m).copied().unwrap_or(0) == 0 {
                cells.push("-".to_owned());
                continue;
            }
            let end = p.event_ns - i64::try_from(m).unwrap_or(0) * 60 * NS;
            let start = end - 60 * NS;
            let live: Vec<&&AlertRec> = near
                .iter()
                .filter(|r| r.start_ns < end && r.end_ns >= start && !(only_firm && poor(r)))
                .collect();
            let pairs: std::collections::BTreeSet<(u32, u32)> =
                live.iter().map(|r| (r.addr_a, r.addr_b)).collect();
            cells.push(format!("{}/{}", live.len(), pairs.len()));
        }
        let _ = writeln!(
            out,
            "within {NEAR_NM:.0} NM of the event, episodes/pairs open in each minute from 10 min before to the event ({label}; - is a minute with no cycle): {}",
            cells.join(" ")
        );
    }
}

/// Distance from the event position inside which traffic is counted as near it, nautical miles.
const NEAR_NM: f64 = 10.0;

/// The report of one run.
pub fn render(a: &Analysis, p: &Params, label: &str) -> String {
    let mut out = format!("-- {label} --\n");
    let t = &a.stats;
    let _ = writeln!(
        out,
        "conflict alert: minima {:.0} m ({:.1} NM) and {:.0} ft; {} cycles, most tracks {}; shortfalls: work {}, input {}, alerts lost {}",
        p.h_m,
        p.h_m / NM_M,
        p.v_ft,
        a.cycles,
        a.tracks_max,
        a.work_short,
        a.input_short,
        a.log_overflow
    );
    let _ = writeln!(
        out,
        "  {} tracks given in all, {} pairs evaluated, {} rows with the radius held to the cap, {} pairs out of reach",
        t.tracks, t.evaluated, t.r95_clamped, t.beyond_reach
    );
    if p.pair.is_some() || p.subject.is_some() {
        subject_lines(a, p, &mut out);
    }
    nuisance_lines(a, p, &mut out);
    near_lines(a, p, &mut out);
    cause_lines(a, p, &mut out);
    msaw_lines(a, p, &mut out);
    out
}

/// The terrain warning's figures: counts, per UTC hour, and the episodes of the event aircraft.
fn msaw_lines(a: &Analysis, p: &Params, out: &mut String) {
    let Some(m) = &a.msaw else {
        return;
    };
    let _ = writeln!(
        out,
        "terrain warning: {} cycles ({} not evaluated{}); {} terrain tiles, chart sectors {}",
        m.cycles,
        m.failed_cycles,
        if m.failure.is_empty() {
            String::new()
        } else {
            format!(": {}", m.failure)
        },
        m.terrain_tiles,
        m.chart_sectors.map_or("none".to_owned(), |n| n.to_string())
    );
    let _ = writeln!(
        out,
        "  rows {}, evaluated {}, no altitude {}, no altimeter setting {} (lowered by the allowance), rate unknown {}, over budget {}, no terrain coverage {}, below the chart and not alerted {}, bad {}, over capacity {}",
        m.rows,
        m.evaluated,
        m.alt_missing,
        m.qnh_missing,
        m.rate_unknown,
        m.over_budget,
        m.no_coverage,
        m.below_mva,
        m.rows_bad,
        m.rows_over_capacity
    );
    let warned = m.episodes.iter().filter(|r| r.peak >= 2).count();
    let tracks: BTreeSet<u32> = m.episodes.iter().map(|r| r.addr).collect();
    let tracks_warned: BTreeSet<u32> = m
        .episodes
        .iter()
        .filter(|r| r.peak >= 2)
        .map(|r| r.addr)
        .collect();
    let _ = writeln!(
        out,
        "  episodes {} (warning {}, caution only {}), tracks alerted {}, tracks warned {}",
        m.episodes.len(),
        warned,
        m.episodes.len() - warned,
        tracks.len(),
        tracks_warned.len()
    );
    let mut hours: BTreeMap<i64, (usize, usize, BTreeSet<u32>)> = BTreeMap::new();
    for r in &m.episodes {
        let h = hours.entry(r.start_ns.div_euclid(3600 * NS)).or_default();
        h.0 += 1;
        if r.peak >= 2 {
            h.1 += 1;
            h.2.insert(r.addr);
        }
    }
    for (hour, (n, w, t)) in &hours {
        let _ = writeln!(
            out,
            "  hour starting {}: {} episodes, {} with a warning, {} tracks warned",
            utc(hour * 3600 * NS),
            n,
            w,
            t.len()
        );
    }
    if p.pair.is_none() && p.subject.is_none() {
        return;
    }
    let mine: Vec<_> = a
        .msaw_subject
        .iter()
        .filter_map(|&i| m.episodes.get(i))
        .collect();
    let _ = writeln!(
        out,
        "terrain warning, tracks holding the event aircraft: {} episodes; warned at all: {}",
        mine.len(),
        if mine.iter().any(|r| r.peak >= 2) {
            "yes"
        } else {
            "no"
        }
    );
    let first_warning = mine.iter().filter_map(|r| r.warning_ns).min();
    let first_caution = mine.iter().filter_map(|r| r.caution_ns).min();
    let rel = |t: Option<i64>| {
        t.map_or("never".to_owned(), |t| {
            let d = t - p.event_ns;
            let end = (m.last_ns - t).div_euclid(NS);
            let side = if d < 0 { "before" } else { "after" };
            format!(
                "{} s {side} the event, {end} s before the end of the replayed tracks",
                d.abs().div_euclid(NS)
            )
        })
    };
    let _ = writeln!(
        out,
        "  first caution {}; first warning {}",
        rel(first_caution),
        rel(first_warning)
    );
    for r in mine.iter().take(MAX_LISTED) {
        let _ = writeln!(
            out,
            "  from {} s to {} s of the event, {}; altitude {:.0} ft, worst margin {:.0} ft over a floor of {} ft, shortest time to violation {:.0} s",
            (r.start_ns - p.event_ns).div_euclid(NS),
            (r.end_ns - p.event_ns).div_euclid(NS),
            if r.peak >= 2 { "warning" } else { "caution" },
            r.alt_ft,
            r.worst_margin_ft,
            r.worst_floor_ft,
            r.ttv_min_s
        );
    }
}

fn prune(cap: &mut Capture, from_ns: i64, to_ns: i64) {
    cap.plots
        .retain(|p| p.time_ns >= from_ns && p.time_ns < to_ns);
    cap.ads
        .retain(|r| r.time_ns >= from_ns && r.time_ns < to_ns);
}

/// Runs the command: the event, then both fusions, each followed by conflict alert.
pub fn command(path: &str, args: &Args) -> Result<String, Box<dyn std::error::Error>> {
    let file = oa_sealed::open(Path::new(path))?;
    let mut r = BufReader::with_capacity(1 << 20, file);
    let mut cap = read_capture(&mut r, &args.read)?;
    let truth = Truth::new(&cap.ads, &cap.callsigns, &cap.flights);
    let mut out = format!(
        "{} ADS-B reports of {} aircraft, {} radar plots read\n",
        cap.ads.len(),
        truth.aircraft().count(),
        cap.plots.len()
    );
    if let Some(text) = &args.find {
        for (icao, call) in truth.find(text) {
            let _ = writeln!(out, "{} {call}", truth.label(icao));
        }
        return Ok(out);
    }
    let minima = (args.h_nm * NM_M, args.v_ft);
    let ev = event_of(args, &truth, minima, &mut out)?;
    let params = Params {
        h_m: minima.0,
        v_ft: minima.1,
        event_ns: ev.event_ns,
        window_ns: args.window_min * 60 * NS,
        pair: ev.pair,
        subject: ev.subject,
        event_pos: event_position(&truth, &ev),
    };
    let map = PlaneMap::fit(cap.header.ref_lat_deg, cap.header.ref_lon_deg, &cap.plane)
        .ok_or("plane map fit failed")?;
    let fits = fit_sites(&cap, &map);
    let (from, to) = (
        ev.event_ns - args.pre_min * 60 * NS,
        ev.event_ns + args.post_min * 60 * NS,
    );
    prune(&mut cap, from, to);
    let _ = writeln!(
        out,
        "window {} to {}, event {} at {}; {} radar plots and {} ADS-B reports in it",
        utc(from),
        utc(to),
        utc(ev.event_ns),
        params
            .event_pos
            .map_or("an unknown position".to_owned(), |(la, lo)| format!(
                "{la:.3}, {lo:.3}"
            )),
        cap.plots.len(),
        cap.ads.len()
    );
    for (label, with_ads) in [
        ("radar plots only, ADS-B withheld", false),
        ("radar plots with ADS-B", true),
    ] {
        let res = run(&cap, &fits, false, with_ads)?;
        let options = args.msaw.as_deref().map(|manifest| MsawOptions {
            manifest,
            own_rates: with_ads,
        });
        let a = analyse_msaw(&res.out, &truth, &params, options)?;
        out.push_str(&render(&a, &params, label));
        if args.rate_calibration && !with_ads {
            out.push_str(&crate::rate_calibration::calibration_lines(
                &res.out, &truth,
            ));
        }
    }
    Ok(out)
}

/// Where the event was: the midpoint of the pair at the event time, or the one aircraft's
/// position then (its last report when the event is after it).
fn event_position(truth: &Truth, ev: &Event) -> Option<(f64, f64)> {
    let at = |id: u32| {
        truth.at(id, ev.event_ns).or_else(|| {
            truth.reports(id).last().map(|r| crate::truth::Point {
                lat_deg: r.lat_deg,
                lon_deg: r.lon_deg,
                alt_ft: None,
            })
        })
    };
    match (ev.pair, ev.subject) {
        (Some((a, b)), _) => {
            let (pa, pb) = (at(a)?, at(b)?);
            Some((
                (pa.lat_deg + pb.lat_deg) / 2.0,
                (pa.lon_deg + pb.lon_deg) / 2.0,
            ))
        }
        (None, Some(a)) => at(a).map(|p| (p.lat_deg, p.lon_deg)),
        (None, None) => None,
    }
}

/// The event: its two aircraft, or its one, and its time.
struct Event {
    pair: Option<(u32, u32)>,
    subject: Option<u32>,
    event_ns: i64,
}

fn approach_line(truth: &Truth, (a, b): (u32, u32), ap: &Approach, out: &mut String) {
    let _ = writeln!(
        out,
        "pair {} and {}: closest approach at {}, {:.0} m and {} ft apart (positions of the reports)",
        truth.label(a),
        truth.label(b),
        utc(ap.t_ns),
        ap.h_m,
        ap.v_ft.map_or("unknown".to_owned(), |v| format!("{v:.0}"))
    );
}

/// The pair and the event time: from the command line, or from the reports.
fn event_of(
    args: &Args,
    truth: &Truth,
    minima: (f64, f64),
    out: &mut String,
) -> Result<Event, String> {
    if args.search {
        let (a, b, ap) = truth
            .closest_pair(minima)
            .ok_or("no two moving aircraft came within three times the minima")?;
        approach_line(truth, (a, b), &ap, out);
        return Ok(Event {
            pair: Some((a, b)),
            subject: None,
            event_ns: args.event_ns.unwrap_or(ap.t_ns),
        });
    }
    let Some(first) = &args.aircraft else {
        let t = args.event_ns.ok_or("name --aircraft, or give --event")?;
        return Ok(Event {
            pair: None,
            subject: None,
            event_ns: t,
        });
    };
    let a = truth.resolve(first)?;
    if args.alone {
        let last = truth
            .reports(a)
            .last()
            .map(|r| r.time_ns)
            .ok_or("no ADS-B report")?;
        let _ = writeln!(
            out,
            "aircraft {}: last report at {}",
            truth.label(a),
            utc(last)
        );
        return Ok(Event {
            pair: None,
            subject: Some(a),
            event_ns: args.event_ns.unwrap_or(last),
        });
    }
    let (b, ap) = match &args.with {
        Some(w) => {
            let b = truth.resolve(w)?;
            let ap = truth
                .closest_approach(a, b, minima, false)
                .ok_or("the two aircraft have no ADS-B reports at one time")?;
            (b, ap)
        }
        None => truth
            .nearest_partner(a, minima)
            .ok_or("no other aircraft moved with it in the ADS-B reports")?,
    };
    approach_line(truth, (a, b), &ap, out);
    Ok(Event {
        pair: Some((a, b)),
        subject: None,
        event_ns: args.event_ns.unwrap_or(ap.t_ns),
    })
}
