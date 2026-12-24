//! Radars and feeds whose reports are never of use, or whose clock is wrong, and reports that wait
//! (OA-REG-098): what each does to the picture, and that a feed line says so.

use super::*;
use std::collections::BTreeMap;
use std::io::Write;

/// Twelve aircraft at 10,000 ft, 9 NM apart north to south, every other one flying west.
fn place(i: i64, t_s: f64) -> ((f64, f64), f64) {
    let east = if i % 2 == 0 { 1.0 } else { -1.0 };
    let (lat, lon) = at(t_s, -0.8 + 0.15 * i as f64, 0.0);
    (
        (lat, lon + (east - 1.0) * DEG_LON_PER_S * (t_s - 1.0)),
        east,
    )
}

/// The radars of a run: the scan period of each, and how each one's plots arrive.
#[derive(Clone, Copy)]
struct Source {
    period_ms: i64,
    /// The time a plot states is this much before the time it was made, milliseconds.
    slow_ms: i64,
    /// From this second its clock is right, and from this one it sends nothing.
    right_from_s: i64,
    silent_from_s: i64,
    latency_ms: (i64, i64),
}

const TERMINAL: Source = Source {
    period_ms: 4_800,
    slow_ms: 0,
    right_from_s: i64::MAX,
    silent_from_s: i64::MAX,
    latency_ms: REALISTIC.radar_ms,
};

/// The aircraft of a run: how many of [`place`]'s, and what the radars' records say of who they are.
#[derive(Clone, Copy)]
struct Traffic {
    aircraft: i64,
    /// The records give the Mode S address.
    addressed: bool,
}

const TWELVE: Traffic = Traffic {
    aircraft: TIMED_AIRCRAFT,
    addressed: false,
};

/// Plots of every aircraft by each radar from 5 s to `seconds`, by receipt, each 0 to 120 m off.
fn rows_of(sites: &RadarSites, sources: &[Source], seconds: i64) -> Vec<RadarRow> {
    rows_over(sites, sources, seconds, TWELVE)
}

fn rows_over(
    sites: &RadarSites,
    sources: &[Source],
    seconds: i64,
    traffic: Traffic,
) -> Vec<RadarRow> {
    let mut rows = Vec::new();
    for (site, source) in sources.iter().enumerate() {
        let r = site as i64;
        for scan in 0..=seconds * 1000 / source.period_ms {
            for i in 0..traffic.aircraft {
                let t_ms = scan * source.period_ms + spread(i, r, 7, source.period_ms);
                let slow_ms = if t_ms / 1000 < source.right_from_s {
                    source.slow_ms
                } else {
                    0
                };
                if t_ms - slow_ms < 5_000 || t_ms / 1000 >= source.silent_from_s {
                    continue;
                }
                let ((lat, lon), _) = place(i, t_ms as f64 / 1000.0);
                let off = |k| (spread(i * 31 + k, scan, r, 241) - 120) as f64 / 111_320.0;
                let seen = (lat + off(1), lon + off(2) / 0.7547);
                let stated = (t_ms - slow_ms) * MS;
                let address = traffic.addressed.then(|| timed_address(i));
                let mut row = plot_row_from(sites, site, stated, seen, (address, None), 400);
                row.receipt_ns = (t_ms + after(source.latency_ms, (i, scan, r))) * MS;
                rows.push(row);
            }
        }
    }
    rows.sort_by_key(|row| row.receipt_ns);
    rows
}

/// One report a second of each aircraft, by receipt.
fn reports_of(seconds: i64, latency_ms: (i64, i64)) -> Vec<NormalizedEvent> {
    reports_from(TIMED_AIRCRAFT, seconds, latency_ms)
}

fn reports_from(aircraft: i64, seconds: i64, latency_ms: (i64, i64)) -> Vec<NormalizedEvent> {
    let mut events = Vec::new();
    for second in 1..seconds {
        for i in 0..aircraft {
            let t_ms = second * 1000 + spread(i, second, 3, 1000);
            let (seen, east) = place(i, t_ms as f64 / 1000.0);
            let speed = (east * SPEED_MPS * 1000.0) as i32;
            let mut event = adsb_event(second, timed_address(i), seen, speed);
            event.source_ns = t_ms * MS;
            event.input_receipt_ns = (t_ms + after(latency_ms, (i, second, 5))) * MS;
            event.receipt_ns = (event.input_receipt_ns + SECOND_NS - 1) / SECOND_NS * SECOND_NS;
            events.push(event);
        }
    }
    events.sort_by_key(|e| (e.receipt_ns, e.identity.aircraft_address));
    for (n, event) in events.iter_mut().enumerate() {
        event.sequence = n as u64 + 1;
    }
    events
}

/// Runs `seconds` frames, giving each what had arrived by its time, and calls `each` after it.
fn run_arrivals(
    s: &mut Surveillance,
    seconds: i64,
    rows: &[RadarRow],
    reports: &[NormalizedEvent],
    mut each: impl FnMut(&Surveillance, i64, &SurveillanceFrame),
) {
    let (mut row, mut report) = (0, 0);
    for second in 1..=seconds {
        let t = second * SECOND_NS;
        surveillance_begin(s, t).expect("begin");
        let end = row + rows[row..].iter().take_while(|r| r.receipt_ns <= t).count();
        surveillance_offer_radar(s, &rows[row..end]);
        row = end;
        while let Some(event) = reports.get(report).filter(|e| e.receipt_ns <= t) {
            surveillance_event(s, event).expect("position");
            report += 1;
        }
        let frame = surveillance_finish(s, None).expect("frame");
        each(s, second, &frame);
    }
}

fn session_over(sites: &RadarSites) -> Surveillance {
    let mut s = new_surveillance();
    surveillance_attach_radar(
        &mut s,
        sites,
        [7; 32],
        RadarFusionOptions {
            registration: false,
        },
    )
    .expect("attach radar");
    s
}

/// The lines that say a source is losing reports, `(name, false)`, or has a wrong clock,
/// `(name, true)`.
fn source_lines(s: &Surveillance, second: i64) -> Vec<(String, bool)> {
    feed_statuses_with_track_period(s, second * SECOND_NS, SECOND_NS)
        .expect("feeds")
        .iter()
        .filter_map(|f| {
            let clock = match f.state {
                FeedState::CoverageLimited => false,
                FeedState::ClockMismatch => true,
                _ => return None,
            };
            let name = String::from_utf8_lossy(&f.name);
            Some((name.trim_end_matches('\0').to_string(), clock))
        })
        .collect()
}

/// What a run with a slow radar A did.
#[derive(Debug, Default)]
struct SlowRun {
    /// The first second each line was shown.
    lines: BTreeMap<(String, bool), i64>,
    /// The most tracks at once from 60 s on, and all the keys that were ever a track.
    most_tracks: usize,
    keys: BTreeSet<u32>,
    /// Pairs of tracks with a conflict alert at any time.
    alerts: BTreeSet<(u32, u32)>,
    /// Aircraft the position check doubts at any time.
    doubted: BTreeSet<u32>,
    /// From 60 s on, how far the track nearest each aircraft is ahead of it along its course,
    /// metres: the mean and the largest either way.
    ahead_mean_m: f64,
    ahead_worst_m: f64,
    /// All of it and the fusion's counts, to print.
    text: String,
}

/// Radars A and, with `both`, B, the first `slow_ms` slow, over the twelve aircraft with or without
/// ADS-B.
fn slow_run(slow_ms: i64, adsb: bool, both: bool) -> SlowRun {
    let sites = timed_sites();
    let slow = Source {
        slow_ms,
        ..TERMINAL
    };
    let good = Source {
        period_ms: 12_000,
        ..TERMINAL
    };
    let seconds = 150;
    let sources = if both { vec![slow, good] } else { vec![slow] };
    let rows = rows_of(&sites, &sources, seconds);
    let reports = if adsb {
        reports_of(seconds, REALISTIC.adsb_ms)
    } else {
        Vec::new()
    };
    let mut s = session_over(&sites);
    let mut out = SlowRun::default();
    let (mut sum, mut n) = (0.0, 0u32);
    run_arrivals(&mut s, seconds, &rows, &reports, |s, second, frame| {
        for line in source_lines(s, second) {
            out.lines.entry(line).or_insert(second);
        }
        out.keys.extend(keys(frame));
        out.alerts
            .extend(frame.ca_open.iter().map(|a| (a.addr_a, a.addr_b)));
        if let Some(check) = surveillance_adsb_check(s) {
            out.doubted.extend(check.doubt);
        }
        if second < 60 {
            return;
        }
        out.most_tracks = out.most_tracks.max(frame.tracks.len());
        for i in 0..TIMED_AIRCRAFT {
            let ((lat, lon), east) = place(i, second as f64);
            let nearest = frame
                .tracks
                .iter()
                .map(|t| {
                    let north = (f64::from(t.lat_e7) / 1e7 - lat) * 111_320.0;
                    let east_m = (f64::from(t.lon_e7) / 1e7 - lon) * 111_320.0 * 0.7547;
                    (north.hypot(east_m), east_m * east)
                })
                .min_by(|a, b| oa_math::cmp_canon_f64(a.0, b.0));
            if let Some((_, ahead)) = nearest.filter(|(off, _)| *off < 8_000.0) {
                sum += ahead;
                n += 1;
                if ahead.abs() > out.ahead_worst_m.abs() {
                    out.ahead_worst_m = ahead;
                }
            }
        }
    });
    out.ahead_mean_m = sum / f64::from(n.max(1));
    let st = surveillance_fusion_stats(&s).unwrap();
    out.text = format!(
        "SLOW {slow_ms} ms, ADS-B {adsb}, second radar {both}: lines {:?}, tracks at most {} and \
         {} keys, alerts {:?}, doubted {}, nearest track ahead {:.0} m mean {:.0} m worst; plots \
         {} applied {} unassigned {} held {} second of scan {} superseded {} late {}",
        out.lines,
        out.most_tracks,
        out.keys.len(),
        out.alerts,
        out.doubted.len(),
        out.ahead_mean_m,
        out.ahead_worst_m,
        st.plots_in,
        st.plots_applied,
        st.plots_decided_unassigned,
        st.held,
        st.plots_second_of_scan,
        st.plots_superseded,
        st.plots_late,
    );
    out
}

/// Writes a line past the test harness, which keeps what a passing test prints.
fn say(text: &str) {
    writeln!(std::io::stderr(), "{text}").expect("stderr");
}

// What a slow clock does (the figures of OA-REG-098).
#[test]
#[ignore = "measurement"]
fn slow_clock_figures() {
    for (adsb, both) in [(true, true), (true, false), (false, true), (false, false)] {
        for slow_ms in [
            0, 500, 1_000, 1_500, 2_000, 3_000, 4_000, 5_000, 6_000, 7_000, 8_000, 9_000,
        ] {
            let run = slow_run(slow_ms, adsb, both);
            say(&run.text);
        }
    }
}

// A radar whose clock is 1 to 9 s slow, with ADS-B and a second radar that is right: a second track of
// aircraft appears and raises a conflict alert against the first, and the radar is named, by its clock
// or, once its plots come too late to be used, as losing reports. The other radar never is, and a
// clock right or half a second slow names none.
// REQ: OA-REG-098, OA-REG-105
#[test]
fn a_slow_radar_clock_is_named_from_one_second_with_adsb() {
    for slow_ms in [0, 500] {
        let run = slow_run(slow_ms, true, true);
        assert!(run.lines.is_empty(), "{slow_ms}: {:?}", run.lines);
        assert_eq!((run.most_tracks, run.alerts.len()), (12, 0), "{slow_ms}");
    }
    for slow_ms in (1_000..=9_000).step_by(1_000) {
        let run = slow_run(slow_ms, true, true);
        let first = run.lines.values().min().copied();
        assert!(first.is_some_and(|s| s <= 65), "{slow_ms}: {:?}", run.lines);
        assert!(run.lines.keys().all(|(name, _)| name == "A"), "{slow_ms}");
        assert_eq!(
            run.lines.contains_key(&("A".to_string(), true)),
            slow_ms <= 7_000,
            "{slow_ms}"
        );
        // At 9 s none of its plots is used, and the picture is the ADS-B reports'.
        assert_eq!(!run.alerts.is_empty(), slow_ms <= 8_000, "{slow_ms}");
    }
}

// Without ADS-B nothing says where the aircraft were, and the clock shows only in how old the plots are
// at their receipt: from 3 s slow the radar is named, and below that it is not. The plots lie ahead of
// the aircraft, by its speed times the error.
// REQ: OA-REG-098
#[test]
fn a_slow_radar_clock_without_adsb_is_named_from_three_seconds() {
    let run = slow_run(2_000, false, false);
    assert!(run.lines.is_empty(), "{:?}", run.lines);
    let ahead = 2.0 * SPEED_MPS;
    assert!(
        (0.9 * ahead..1.1 * ahead).contains(&run.ahead_mean_m),
        "{} m",
        run.ahead_mean_m
    );
    for slow_ms in [3_000, 6_000, 9_000] {
        let run = slow_run(slow_ms, false, true);
        assert!(!run.lines.is_empty(), "{slow_ms}");
        assert!(run.lines.keys().all(|(name, _)| name == "A"), "{slow_ms}");
    }
}

/// `n` radars of 4.8 s in a ring of 0.8 degree about the aircraft, named R0, R1 and so on.
fn ring_sites(n: usize) -> RadarSites {
    let mut text = format!("{SITES_HEADER}\n");
    for i in 0..n {
        let (sin, cos) = (std::f64::consts::TAU * i as f64 / n as f64).sin_cos();
        text.push_str(&format!(
            "1\t{i}\tR{i}\t{:.5}\t{:.5}\t30.0\t4.8\t200\t0.000\t0.00000\n",
            41.0 + 0.8 * sin,
            -87.0 + 1.06 * cos
        ));
    }
    parse_sites(text.as_bytes()).expect("test site table")
}

/// Every line about a source that a run over `sources` showed.
fn lines_over(
    sources: &[Source],
    adsb_ms: Option<(i64, i64)>,
    seconds: i64,
) -> Vec<(String, bool)> {
    let sites = ring_sites(sources.len());
    let rows = rows_of(&sites, sources, seconds);
    let reports = adsb_ms.map_or_else(Vec::new, |latency| reports_of(seconds, latency));
    let mut s = session_over(&sites);
    let mut lines = BTreeSet::new();
    run_arrivals(&mut s, seconds, &rows, &reports, |s, second, _| {
        lines.extend(source_lines(s, second));
    });
    let st = surveillance_fusion_stats(&s).unwrap();
    println!(
        "SOURCES {} ADS-B {adsb_ms:?}: lines {lines:?}; first radar {} given {} superseded, all {} \
         superseded; ADS-B {} given {} superseded",
        sources.len(),
        st.plots_in_radar[0],
        st.plots_superseded_radar[0],
        st.plots_superseded,
        st.adsb_in,
        st.adsb_superseded,
    );
    lines.into_iter().collect()
}

// A radar 8 s behind over aircraft that ADS-B and four other radars see: twelve newer reports are in
// before each of its plots, which is superseded, and the radar is named as one whose reports are of
// no use. So is an ADS-B feed 8 s behind over aircraft that twelve radars see; with nine it loses 41 %
// of its reports so, less than the half that names it.
// REQ: OA-REG-098
#[test]
fn a_source_always_passed_by_newer_reports_is_named() {
    let behind = Source {
        latency_ms: (8_000, 8_400),
        ..TERMINAL
    };
    let mut sources = [TERMINAL; 5];
    sources[0] = behind;
    assert_eq!(
        lines_over(&sources, Some(REALISTIC.adsb_ms), 90),
        [("R0".to_string(), false)]
    );
    assert_eq!(
        lines_over(&[TERMINAL; 12], Some((8_000, 8_400)), 90),
        [("ADSB".to_string(), false)]
    );
}

// Two to twenty-four radars with the latency plots ordinarily have, with ADS-B and without: none
// is named.
// REQ: OA-REG-098
#[test]
fn ordinary_latency_of_many_radars_names_none() {
    for radars in [2, 4, 8, 16, 24] {
        for adsb in [None, Some(REALISTIC.adsb_ms)] {
            let lines = lines_over(&vec![TERMINAL; radars], adsb, 60);
            assert!(
                lines.is_empty(),
                "{radars} radars, ADS-B {adsb:?}: {lines:?}"
            );
        }
    }
}

/// An aircraft that reports every second to `seconds`, the reports of `held` all received at the
/// second after the last of them, and one bucket already processed taken in each advance. Gives
/// the times applied in each frame, and the frames that show the backlog.
fn run_held(held: std::ops::RangeInclusive<i64>, seconds: i64) -> (Vec<Vec<i64>>, Vec<i64>) {
    let mut s = radar_session(false);
    surveillance_late_work_max(&mut s, 1);
    let sent = held.end() + 1;
    let (mut applied, mut shown) = (Vec::new(), Vec::new());
    for second in 1..=seconds {
        let t = second * SECOND_NS;
        surveillance_begin(&mut s, t).expect("begin");
        // The newest first, so that the order they are taken in is not the order they came in.
        let now = held.clone().rev().filter(|_| second == sent);
        for source in now.chain((!held.contains(&second)).then_some(second)) {
            let speed = (SPEED_MPS * 1000.0) as i32;
            let mut event = adsb_event(source, ADDRESS, at(source as f64, 0.0, 0.0), speed);
            (event.input_receipt_ns, event.receipt_ns) = (t, t);
            surveillance_event(&mut s, &event).expect("position");
        }
        surveillance_finish(&mut s, None).expect("frame");
        let taken = &mut s.tracks.radar_mut().expect("fusion").test_applied;
        applied.push(taken.drain(..).map(|t_ns| t_ns / SECOND_NS).collect());
        let lines = source_lines(&s, second);
        if !lines.is_empty() {
            assert_eq!(lines, [("BACKLOG".to_string(), false)], "{second}");
            shown.push(second);
        }
    }
    (applied, shown)
}

// Nine seconds that wait for work are taken oldest first, one in each frame, and each before the
// frame's own second, which is never held back. That they wait is shown from the fifth frame in a row
// that leaves some waiting until 30 s after the last; four frames in a row show nothing.
// REQ: OA-REG-098, OA-TRK-088
#[test]
fn waiting_seconds_are_taken_oldest_first_and_a_wait_that_lasts_is_shown() {
    let (applied, shown) = run_held(18..=26, 70);
    for (k, second) in (27..=35).enumerate() {
        let want = [18 + k as i64, second];
        assert_eq!(applied[second as usize - 1], want, "{second}");
    }
    assert_eq!(applied[35], [36]);
    // Something waits after frames 27 to 34: the fifth is 31, and 34 + 30 = 64.
    assert_eq!(shown, (31..64).collect::<Vec<_>>());
    // After frames 27 to 30 only.
    let (_, shown) = run_held(22..=26, 40);
    assert!(shown.is_empty(), "{shown:?}");
}

/// Radar A alone over `traffic` with ADS-B, for `seconds`. Gives, for each frame, whether A's clock
/// line is up and whether there are more tracks than aircraft.
fn clock_lines(a: Source, traffic: Traffic, seconds: i64) -> Vec<(bool, bool)> {
    let sites = timed_sites();
    let rows = rows_over(&sites, &[a], seconds, traffic);
    let reports = reports_from(traffic.aircraft, seconds, REALISTIC.adsb_ms);
    let mut s = session_over(&sites);
    let mut frames = Vec::new();
    run_arrivals(&mut s, seconds, &rows, &reports, |s, second, frame| {
        let lines = source_lines(s, second);
        assert!(lines.iter().all(|(name, _)| name == "A"), "{lines:?}");
        frames.push((
            lines.contains(&("A".to_string(), true)),
            frame.tracks.len() > traffic.aircraft as usize,
        ));
    });
    frames
}

/// Every offset of `slow_ms` over `traffic` for ten minutes: at 150, 300 and 600 s the line is up,
/// and once up it never goes. What is wrong of each is listed.
fn assert_line_stays(slow_ms: impl Iterator<Item = i64>, traffic: Traffic) {
    let mut wrong = Vec::new();
    for slow_ms in slow_ms {
        let a = Source {
            slow_ms,
            ..TERMINAL
        };
        let frames = clock_lines(a, traffic, 600);
        let at = [150, 300, 600].map(|second: usize| frames[second - 1]);
        let first = frames.iter().position(|(line, _)| *line);
        let down = first.map(|n| frames[n..].iter().filter(|(line, _)| !line).count());
        let text = format!(
            "{slow_ms} ms, {} aircraft, addresses {}: line from {:?}, down {down:?} frames after; (line, \
             double tracks) at 150, 300 and 600 s {at:?}",
            traffic.aircraft,
            traffic.addressed,
            first.map(|n| n + 1),
        );
        say(&format!("STAYS {text}"));
        if down != Some(0) || at.iter().any(|(line, _)| !line) {
            wrong.push(text);
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

// A clock 2.0 to 3.0 s slow is named and stays named while it is slow, though most of its plots then
// go to the second tracks, and with few aircraft too.
// REQ: OA-REG-098
#[test]
fn a_slow_clock_stays_named_while_it_is_slow() {
    assert_line_stays((2_000..=3_000).step_by(100), TWELVE);
}

// REQ: OA-REG-098
#[test]
fn a_slow_clock_stays_named_with_mode_s_addresses() {
    let addressed = Traffic {
        addressed: true,
        ..TWELVE
    };
    assert_line_stays((2_000..=3_000).step_by(200), addressed);
}

// REQ: OA-REG-098
#[test]
fn a_slow_clock_stays_named_over_three_aircraft() {
    for addressed in [false, true] {
        let light = Traffic {
            aircraft: 3,
            addressed,
        };
        assert_line_stays((2_000..=3_000).step_by(250), light);
    }
}

// A radar that sends every plot twice, the second time with the code 7700 the first did not have, at
// once or two seconds later: every aircraft shows 7700 in the frame the second plot is in, no aircraft
// has a second track and the radar is not named as losing reports.
// REQ: OA-REG-098, OA-TRK-088
#[test]
fn a_radar_that_repeats_its_plots_with_an_emergency_code_is_not_named() {
    for later_ms in [0, 2_000] {
        let sites = timed_sites();
        let mut rows = Vec::new();
        for first in rows_of(&sites, &[TERMINAL], 90) {
            let mut again = first.clone();
            again.block = with_code(&first.block, 0o7700);
            again.receipt_ns += later_ms * MS;
            rows.extend([first, again]);
        }
        rows.sort_by_key(|row| row.receipt_ns);
        let reports = reports_of(90, REALISTIC.adsb_ms);
        let mut s = session_over(&sites);
        run_arrivals(&mut s, 90, &rows, &reports, |s, second, frame| {
            assert_eq!(source_lines(s, second), [], "{later_ms} ms at {second} s");
            if second < 30 {
                return;
            }
            assert_eq!(frame.tracks.len(), 12, "{later_ms} ms at {second} s");
            for i in 0..TIMED_AIRCRAFT {
                let held = oa_track_core::tracker_held_ident(s.trk(), timed_address(i))
                    .map(|(code, conflict, _)| (code, conflict));
                assert_eq!(held, Some((0o7700, 0)), "{later_ms} ms at {second} s");
            }
        });
        let st = surveillance_fusion_stats(&s).unwrap();
        // The repeats of the last plots come after the run.
        let used = st.plots_applied + st.plots_repeated;
        assert_eq!(used, st.plots_in, "{later_ms} ms: {st:?}");
        assert!(st.plots_repeated + 12 > st.plots_applied, "{later_ms} ms");
    }
}

/// The CAT048 block of `block` with the Mode 3/A code `code`.
fn with_code(block: &[u8], code: u16) -> Vec<u8> {
    let Ok((Block::Cat048(mut records), _)) = oa_asterix::decode_block(block) else {
        unreachable!("one CAT048 block");
    };
    records[0].mode3a = Some(Mode3a {
        code,
        garbled: false,
        ..Mode3a::default()
    });
    encode_block(&Block::Cat048(records)).unwrap()
}

// Put right after five minutes, the clock's line goes within the time the test states and stays away.
// REQ: OA-REG-098
#[test]
fn a_clock_put_right_is_cleared_within_the_stated_time() {
    for slow_ms in [2_000, 2_500, 3_000, 5_000] {
        let a = Source {
            slow_ms,
            right_from_s: 300,
            ..TERMINAL
        };
        let frames = clock_lines(a, TWELVE, 500);
        let up: Vec<usize> = (1..=500).filter(|&s| frames[s - 1].0).collect();
        say(&format!(
            "CLEARED {slow_ms} ms: up {:?} to {:?}",
            up.first(),
            up.last()
        ));
        assert!(up.first().is_some_and(|&s| s <= 95), "{slow_ms}: {up:?}");
        assert!(
            frames[up[0] - 1..299].iter().all(|f| f.0),
            "{slow_ms}: {up:?}"
        );
        assert!(up.last().is_some_and(|&s| s < 395), "{slow_ms}: {up:?}");
    }
}

// A radar named for its clock that then sends nothing: the line of a lost radar takes the clock's
// place within 30 s.
// REQ: OA-REG-098
#[test]
fn a_radar_named_for_its_clock_and_then_silent_is_shown_as_lost() {
    let sites = timed_sites();
    let a = Source {
        slow_ms: 2_500,
        silent_from_s: 200,
        ..TERMINAL
    };
    let rows = rows_of(&sites, &[a], 300);
    let reports = reports_of(300, REALISTIC.adsb_ms);
    let mut s = session_over(&sites);
    let mut frames = Vec::new();
    for sensor in [0, 1] {
        s.separation.note_marker(sensor, SECOND_NS);
    }
    let (mut row, mut report) = (0, 0);
    for second in 1..=300 {
        let t = second * SECOND_NS;
        surveillance_begin(&mut s, t).expect("begin");
        for sensor in 0..2 {
            if sensor == 1 || second < 200 {
                s.separation.note_marker(sensor, t);
            }
        }
        let end = row + rows[row..].iter().take_while(|r| r.receipt_ns <= t).count();
        surveillance_offer_radar(&mut s, &rows[row..end]);
        row = end;
        while let Some(event) = reports.get(report).filter(|e| e.receipt_ns <= t) {
            surveillance_event(&mut s, event).expect("position");
            report += 1;
        }
        surveillance_finish(&mut s, None).expect("frame");
        let lost = feed_statuses_with_track_period(&s, t, SECOND_NS)
            .expect("feeds")
            .iter()
            .any(|f| f.name[0] == b'A' && matches!(f.state, FeedState::Lost { .. }));
        let clock = source_lines(&s, second).contains(&("A".to_string(), true));
        frames.push((clock, lost));
    }
    assert_eq!(frames[198], (true, false));
    assert_eq!(frames[234], (false, true), "{:?}", &frames[198..235]);
    assert!(frames[234..].iter().all(|f| *f == (false, true)));
    assert!(frames[198..].iter().all(|(clock, lost)| *clock || *lost));
}

// A radar with a right clock whose plots all take 4 to 8 s: with ADS-B the positions lie right, so from
// 65 s on it is not said to have a wrong clock; without, nothing can tell the two apart and it is.
// REQ: OA-REG-098
#[test]
fn a_right_clock_on_a_slow_link_is_not_called_wrong_where_positions_can_tell() {
    for latency_ms in [(4_000, 5_000), (6_000, 8_000)] {
        let sites = timed_sites();
        let a = Source {
            latency_ms,
            ..TERMINAL
        };
        let rows = rows_of(&sites, &[a], 300);
        for adsb in [true, false] {
            let reports = if adsb {
                reports_of(300, REALISTIC.adsb_ms)
            } else {
                Vec::new()
            };
            let mut s = session_over(&sites);
            let mut up = Vec::new();
            run_arrivals(&mut s, 300, &rows, &reports, |s, second, _| {
                if source_lines(s, second).contains(&("A".to_string(), true)) {
                    up.push(second);
                }
            });
            say(&format!(
                "LINK {latency_ms:?} ADS-B {adsb}: {:?} to {:?}",
                up.first(),
                up.last()
            ));
            if adsb {
                assert!(up.last().is_none_or(|&s| s < 65), "{latency_ms:?}: {up:?}");
            } else {
                let from = up[0];
                assert!(from <= 30, "{latency_ms:?}: {up:?}");
                assert_eq!(up, (from..=300).collect::<Vec<_>>(), "{latency_ms:?}");
            }
        }
    }
}

// ADS-B reports that state times 1.5 s after their positions put every radar ahead alike: the line is
// the ADS-B feed's and names none of four radars. One that is slow besides has its own. Two radars are named
// beside it, since they can be slow by one cause.
// REQ: OA-REG-098
#[test]
fn reports_with_late_times_are_named_and_not_the_radars() {
    for (radars, extra_ms, want) in [
        (4, 0, &["ADSB"][..]),
        (4, 1_500, &["ADSB", "R0"][..]),
        (2, 0, &["ADSB", "R0", "R1"][..]),
    ] {
        let sites = ring_sites(radars);
        let mut sources = vec![TERMINAL; radars];
        sources[0].slow_ms = extra_ms;
        let rows = rows_of(&sites, &sources, 200);
        let mut reports = reports_of(200, REALISTIC.adsb_ms);
        for event in &mut reports {
            // It says where the aircraft was 1.5 s before the time it states.
            event.source_ns += 1_500 * MS;
            event.input_receipt_ns += 1_500 * MS;
            event.receipt_ns = (event.input_receipt_ns + SECOND_NS - 1) / SECOND_NS * SECOND_NS;
        }
        reports.sort_by_key(|e| (e.receipt_ns, e.identity.aircraft_address));
        for (n, event) in reports.iter_mut().enumerate() {
            event.sequence = n as u64 + 1;
        }
        let mut s = session_over(&sites);
        let mut last = Vec::new();
        run_arrivals(&mut s, 200, &rows, &reports, |s, second, _| {
            last = source_lines(s, second);
        });
        let want: Vec<_> = want.iter().map(|n| (n.to_string(), true)).collect();
        assert_eq!(last, want, "{radars} radars, {extra_ms} ms");
    }
}

// A session that begins while reports of the last minute are still arriving, each 12 to 15 s late:
// those timed before its first frame name no source in the first 30 s.
// REQ: OA-REG-098
#[test]
fn reports_from_before_the_session_name_no_source() {
    let sites = timed_sites();
    let late = Source {
        latency_ms: (12_000, 15_000),
        ..TERMINAL
    };
    let right = Source {
        period_ms: 12_000,
        ..TERMINAL
    };
    let start = 60;
    let rows: Vec<RadarRow> = rows_of(&sites, &[late, right], 90)
        .into_iter()
        .filter(|row| row.receipt_ns > (start - 1) * SECOND_NS)
        .collect();
    let old = reports_of(start, (12_000, 15_000));
    let now = reports_of(90, REALISTIC.adsb_ms);
    let mut reports: Vec<NormalizedEvent> = old
        .into_iter()
        .chain(now.into_iter().filter(|e| e.source_ns >= start * SECOND_NS))
        .filter(|e| e.receipt_ns > (start - 1) * SECOND_NS)
        .collect();
    reports.sort_by_key(|e| (e.receipt_ns, e.identity.aircraft_address));
    for (n, event) in reports.iter_mut().enumerate() {
        event.sequence = n as u64 + 1;
    }
    let mut s = session_over(&sites);
    let (mut row, mut report) = (0, 0);
    let mut named = Vec::new();
    for second in start..90 {
        let t = second * SECOND_NS;
        surveillance_begin(&mut s, t).expect("begin");
        let end = row + rows[row..].iter().take_while(|r| r.receipt_ns <= t).count();
        surveillance_offer_radar(&mut s, &rows[row..end]);
        row = end;
        while let Some(event) = reports.get(report).filter(|e| e.receipt_ns <= t) {
            surveillance_event(&mut s, event).expect("position");
            report += 1;
        }
        surveillance_finish(&mut s, None).expect("frame");
        named.extend(source_lines(&s, second).into_iter().map(|l| (second, l)));
    }
    // Radar A's plots stay as late after the session has begun, and those are its own fault.
    assert!(
        named
            .iter()
            .all(|(second, (name, _))| name == "A" && *second >= start + 10),
        "{named:?}"
    );
    assert!(!named.is_empty());
}
