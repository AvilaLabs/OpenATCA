//! The frame's rows are the tracks the tracker holds at the frame's time (OA-REG-135): every row
//! has a live track, every live track has one row where the tracker has it now, and a track that
//! ended or began again after a row was made for it in the frame does not end the session.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::radar_fusion_tests::{plot_row_at, sites};
use super::*;
use crate::radar_fusion::RadarFusionOptions;
use crate::radar_input::RadarRow;
use oa_track::fusion_params::KEY_RADAR_BASE;

const A: u32 = 0xABC123;
const CODE: u16 = 0o1234;
const TENTH_NS: i64 = SECOND_NS / 10;
/// Metres in a degree of latitude.
const DEG_M: f64 = 111_319.49;

fn plain(max_tracks: usize) -> Surveillance {
    let profile = SurveillanceProfile {
        max_tracks,
        max_candidate_pairs: max_tracks * (max_tracks - 1) / 2,
        max_open_alerts: max_tracks,
        render_scope: false,
        ..DEFAULT_SURVEILLANCE_PROFILE
    };
    surveillance_new_with_profile(test_model(), test_config(100.0), profile).expect("session")
}

fn fused(max_tracks: usize) -> Surveillance {
    let mut s = plain(max_tracks);
    let options = RadarFusionOptions {
        registration: false,
    };
    surveillance_attach_radar(&mut s, &sites(), [7; 32], options).expect("radar");
    s
}

/// What an aircraft says of itself at `tenth`, received in the frame of `second`.
#[derive(Clone, Copy)]
struct Said {
    tenth: i64,
    address: u32,
    place: (f64, f64),
    /// East and north, metres a second.
    speed: (f64, f64),
    alt_ft: i32,
    code: Option<u16>,
}

fn event(said: &Said, second: i64, sequence: u64) -> NormalizedEvent {
    let t = second * SECOND_NS;
    let mut event = position(t, said.tenth * TENTH_NS, said.address, sequence);
    event.identity.flight_gufi = u128::from(said.address);
    if let EventKind::Position {
        latitude_e7,
        longitude_e7,
        altitude_ft,
        east_mmps,
        north_mmps,
        squawk,
        ..
    } = &mut event.kind
    {
        *latitude_e7 = (said.place.0 * 1e7).round() as i32;
        *longitude_e7 = (said.place.1 * 1e7).round() as i32;
        *altitude_ft = Some(said.alt_ft);
        *east_mmps = (said.speed.0 * 1000.0) as i32;
        *north_mmps = (said.speed.1 * 1000.0) as i32;
        *squawk = said.code;
    }
    event
}

/// The frame of `second` with the radar rows and the reports received in it, in that order.
fn frame(
    s: &mut Surveillance,
    second: i64,
    rows: &[RadarRow],
    said: &[Said],
) -> Result<SurveillanceFrame, String> {
    surveillance_begin(s, second * SECOND_NS)?;
    surveillance_offer_radar(s, rows);
    for (n, one) in said.iter().enumerate() {
        let sequence = u64::try_from(second).unwrap() * 1_000 + n as u64;
        surveillance_event(s, &event(one, second, sequence))?;
    }
    surveillance_finish(s, None)
}

/// What is wrong between the rows of `frame` and the tracks the tracker holds; `None` when every
/// row is one live track's, at the place the tracker has it at the frame's time, and every live
/// track without a row is counted as one.
fn mismatch(s: &Surveillance, frame: &SurveillanceFrame) -> Option<String> {
    let mut live: Vec<u32> = tracker_live_iter(s.trk()).map(|(key, _)| key).collect();
    live.sort_unstable();
    let rows: Vec<u32> = frame.tracks.iter().map(|t| t.address).collect();
    if !rows.windows(2).all(|w| w[0] < w[1]) {
        return Some(format!(
            "rows not ascending, or two of one track: {rows:08X?}"
        ));
    }
    if let Some(key) = rows.iter().find(|key| live.binary_search(key).is_err()) {
        return Some(format!("row {key:08X} has no live track"));
    }
    let without = live.len() - rows.len();
    if usize::try_from(frame.track_loss.live_without_row).unwrap() != without {
        return Some(format!(
            "{without} live tracks without a row, {} counted",
            frame.track_loss.live_without_row
        ));
    }
    frame.tracks.iter().find_map(|track| {
        let (row, _, _) = oa_track::tracker_predict(s.trk(), track.address, frame.time_ns)?;
        ((row.lat_e7, row.lon_e7) != (track.lat_e7, track.lon_e7))
            .then(|| format!("row {:08X} is not where its track is", track.address))
    })
}

/// Metres between a row and a place.
fn metres(track: &ObservedTrack, place: (f64, f64)) -> f64 {
    let north = (f64::from(track.lat_e7) * 1e-7 - place.0) * DEG_M;
    let east = (f64::from(track.lon_e7) * 1e-7 - place.1) * DEG_M * place.0.to_radians().cos();
    north.hypot(east)
}

/// Why each row made at the time of the frame just finished is of no live track now: its track
/// ended into the address track of the same aircraft, took an address, began again, was dropped
/// as the clock stepped back (`stepped`), or for no reason this test knows.
fn ended(s: &Surveillance, time_ns: i64, stepped: bool) -> Vec<&'static str> {
    use oa_track::fusion::{ADOPT_RETIRED, ADOPT_TAKEN};
    let live: Vec<u32> = tracker_live_iter(s.trk()).map(|(key, _)| key).collect();
    let begun: Vec<u32> = oa_track_core::tracker_tentative_iter(s.trk()).collect();
    let rows = s.drain.t_ns.iter().zip(&s.drain.addr);
    let mut keys: Vec<u32> = rows
        .filter(|&(&t, key)| t == time_ns && !live.contains(key))
        .map(|(_, &key)| key)
        .collect();
    keys.sort_unstable();
    keys.dedup();
    let renamed = |key: u32, kind: u8| {
        let renames = s.key_renames.frame();
        renames.iter().any(|r| r.old == key && r.kind == kind)
    };
    keys.into_iter()
        .map(|key| match key {
            _ if renamed(key, ADOPT_RETIRED) => "ended into the address track",
            _ if renamed(key, ADOPT_TAKEN) => "took an address",
            _ if stepped => "the clock stepped back",
            _ if begun.contains(&key) => "began again",
            _ => "gone",
        })
        .collect()
}

fn keys(frame: &SurveillanceFrame) -> Vec<u32> {
    frame.tracks.iter().map(|t| t.address).collect()
}

// Derivation: one aircraft flies east at 200 m/s, seen by one radar every 5 s from 1 s, each plot
// timed at the frame itself, and from 20 s by its own reports, 100 m north of the radar's plots
// and until 30 s 600 ft higher, so its address is not taken by the radar's track and it is two
// tracks. From 30 s the two agree; the plots at 36, 41 and 46 s are nearer the radar's track, and
// the third ends it into the address track. The plot at 46 s has by then given the ended track a
// row at the frame's own time: the frame has the aircraft once, under its address, where it is.
// REQ: OA-REG-135
#[test]
fn a_radar_track_ended_by_the_plot_that_gave_it_a_row_leaves_its_aircraft_one_row() {
    let sites = sites();
    let mut s = fused(12);
    let place = |second: i64| (41.0, -87.0 + 0.002_38 * second as f64);
    for second in 1..=60_i64 {
        let rows: Vec<RadarRow> = (second % 5 == 1)
            .then(|| {
                plot_row_at(
                    &sites,
                    0,
                    second * SECOND_NS,
                    place(second),
                    Some(CODE),
                    400,
                )
            })
            .into_iter()
            .collect();
        let said = Said {
            tenth: second * 10,
            address: A,
            place: (place(second).0 + 100.0 / DEG_M, place(second).1),
            speed: (200.0, 0.0),
            alt_ft: if second < 30 { 10_600 } else { 10_000 },
            code: Some(CODE),
        };
        let said: &[Said] = if second < 20 { &[] } else { &[said] };
        let frame = frame(&mut s, second, &rows, said).expect("frame");
        assert_eq!(mismatch(&s, &frame), None, "{second} s");
        let radar = KEY_RADAR_BASE + 1;
        match second {
            22..=45 => assert_eq!(keys(&frame), [A, radar], "{second} s"),
            46.. => assert_eq!(keys(&frame), [A], "{second} s"),
            _ => {}
        }
        if second >= 46 {
            let off = metres(&frame.tracks[0], place(second));
            assert!((50.0..150.0).contains(&off), "{second} s: {off} m");
        }
        if second == 46 {
            let why = ended(&s, frame.time_ns, false);
            assert_eq!(why, ["ended into the address track"]);
        }
        assert_eq!(surveillance_ended_rows(&s), u64::from(second >= 46));
    }
}

// Derivation, with no radar: the report at 2 s, the frame's own time, is the second of its
// address, confirms its track and gives it a row. One that arrives after it, timed at 1.5 s, is
// 55 km away (another aircraft of that address, or a wrong position): in the order of their times
// neither 1.5 s after 1 s nor 2 s after 1.5 s can be one aircraft, so the track begins again at
// the last and is confirmed at 3 s. The frames are those of the same reports received in order.
// REQ: OA-REG-135
#[test]
fn a_late_report_that_starts_a_track_again_after_its_row_gives_the_frames_of_the_reports_in_order()
{
    let run = |in_order: bool| {
        let mut s = plain(12);
        let said = |tenth: i64, lat: f64| Said {
            tenth,
            address: A,
            place: (lat, -87.0),
            speed: (0.0, 0.0),
            alt_ft: 10_000,
            code: None,
        };
        let mut second_two = [said(20, 41.0), said(15, 41.5)];
        if in_order {
            second_two.reverse();
        }
        let mut frames = Vec::new();
        for second in 1..=4_i64 {
            let one = [said(second * 10, 41.0)];
            let reports = if second == 2 { &second_two[..] } else { &one };
            let frame = frame(&mut s, second, &[], reports).expect("frame");
            assert_eq!(mismatch(&s, &frame), None, "{second} s");
            if second == 2 && !in_order {
                assert_eq!(ended(&s, frame.time_ns, false), ["began again"]);
            }
            frames.push(keys(&frame));
        }
        (frames, surveillance_ended_rows(&s))
    };
    let frames = vec![vec![], vec![], vec![A], vec![A]];
    assert_eq!(run(false), (frames.clone(), 1));
    assert_eq!(run(true), (frames, 0));
}

// Derivation, with no radar: after the reports of three aircraft at 40 s, the frame's own time, a
// backlog of eight old ones arrives in the same frame, 10 to 24 s and so older than the tracker's
// 10 s window and spanning 14 s: it takes its clock to have been ahead, steps back and drops the
// three tracks, which have rows. The session goes on, and the next reports begin the three again.
// REQ: OA-REG-135
#[test]
fn a_clock_that_steps_back_after_a_row_does_not_end_the_session() {
    let mut s = plain(12);
    let place = |k: u32| (41.0 + 0.3 * f64::from(k), -87.0);
    let said = |tenth: i64, k: u32| Said {
        tenth,
        address: A + k,
        place: place(k),
        speed: (0.0, 0.0),
        alt_ft: 10_000,
        code: None,
    };
    for second in 30..=43_i64 {
        let mut reports: Vec<Said> = (0..3).map(|k| said(second * 10, k)).collect();
        if second == 40 {
            reports.extend((0..8).map(|n| said(100 + 20 * n, u32::try_from(n % 3).unwrap())));
        }
        let frame = frame(&mut s, second, &[], &reports).expect("frame");
        assert_eq!(mismatch(&s, &frame), None, "{second} s");
        let stepped = second >= 40;
        assert_eq!(
            tracker_stats(s.trk()).time_steps_back,
            u64::from(stepped),
            "{second} s"
        );
        assert_eq!(surveillance_ended_rows(&s), 3 * u64::from(stepped));
        if second == 39 || second == 43 {
            assert_eq!(keys(&frame), [A, A + 1, A + 2]);
            for (track, k) in frame.tracks.iter().zip(0..) {
                assert!(metres(track, place(k)) < 50.0, "{second} s");
            }
        }
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self, below: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) % below
    }

    fn one_in(&mut self, n: u64) -> bool {
        self.next(n) == 0
    }
}

#[derive(Clone, Copy)]
struct Flier {
    address: u32,
    code: u16,
    place: (f64, f64),
    speed: (f64, f64),
    alt_ft: i32,
    /// Its reports are on, and how far they are from the truth: metres north, feet up.
    reports: bool,
    off: (f64, i32),
    /// Radars see it.
    seen: bool,
}

/// Sixty frames of up to six aircraft close together, drawn from `seed`: reports and plots that
/// come on time, late, out of order, in a backlog, twice or from a wrong place, addresses and codes
/// used by two, silences, gaps between frames and tables too small. In half of the runs with radar
/// the first is seen by its reports too from a time on, at another altitude for a while. How many
/// rows of tracks that were no longer there each reason gave, or the first frame that is wrong.
fn random_run(seed: u64) -> Result<BTreeMap<&'static str, u64>, String> {
    let mut rng = Rng(seed);
    let radar = !rng.one_in(4);
    let room = [4, 6, 16][rng.next(3) as usize];
    let mut s = if radar { fused(room) } else { plain(room) };
    let sites = sites();
    let mut fliers: Vec<Flier> = (0..2 + rng.next(5) as u32)
        .map(|k| Flier {
            address: 0x00a0_0000 + k,
            code: 0o1201 + rng.next(4) as u16,
            place: (
                41.0 + 0.01 * rng.next(20) as f64,
                -87.0 + 0.01 * rng.next(20) as f64,
            ),
            speed: (rng.next(400) as f64 - 200.0, rng.next(400) as f64 - 200.0),
            alt_ft: 10_000 + 500 * rng.next(3) as i32,
            reports: !radar || rng.one_in(2),
            off: (0.0, 0),
            seen: true,
        })
        .collect();
    let joins = (radar && rng.one_in(2)).then(|| 14 + rng.next(8));
    fliers[0].reports &= joins.is_none();
    let mut now = 10 + rng.next(3) as i64;
    let mut waiting: Vec<(i64, Said)> = Vec::new();
    let mut plots: Vec<RadarRow> = Vec::new();
    let mut said_last: Vec<Said> = Vec::new();
    let mut why = BTreeMap::new();
    for n in 0..60 {
        let dt = match rng.next(20) {
            0 => 6,
            1 => 13,
            2 => 40,
            3 | 4 => 2,
            _ => 1,
        };
        change(&mut rng, &mut fliers);
        if joins == Some(n) {
            fliers[0].reports = true;
            fliers[0].off = (50.0 * rng.next(4) as f64, 600);
        } else if joins.is_some_and(|at| at + 8 == n) {
            fliers[0].off.1 = 0;
        }
        for tenth in now * 10 + 1..=(now + dt) * 10 {
            for (k, flier) in fliers.iter_mut().enumerate() {
                fly(flier);
                let half = tenth % 10 == 5 && k % 2 == 1;
                if flier.reports && (tenth % 10 == 0 || half) && !rng.one_in(8) {
                    waiting.push(say(&mut rng, flier, tenth));
                }
                for (site, phase) in [(0, 10), (1, 35)] {
                    if radar && flier.seen && tenth % 50 == phase {
                        let (t, raw) = (tenth * TENTH_NS, (flier.alt_ft / 25) as i16);
                        let mut row =
                            plot_row_at(&sites, site, t, flier.place, Some(flier.code), raw);
                        row.receipt_ns += TENTH_NS * [0, 0, 0, 7, 21][rng.next(5) as usize];
                        plots.push(row);
                    }
                }
            }
        }
        now += dt;
        let mut said = take_ready(&mut waiting, |(at, _)| *at <= now * 10);
        // The order of arrival: by time, newest first (a backlog after the live reports), or any.
        match rng.next(4) {
            0 => said.reverse(),
            1 => {
                for i in (1..said.len()).rev() {
                    said.swap(i, rng.next(i as u64 + 1) as usize);
                }
            }
            _ => {}
        }
        let mut said: Vec<Said> = said.into_iter().map(|(_, one)| one).collect();
        if rng.one_in(10) {
            said.extend(said_last.iter().copied());
        }
        let mut rows = take_ready(&mut plots, |row| row.receipt_ns <= now * SECOND_NS);
        rows.sort_by_key(|row| row.receipt_ns);
        let (steps, counted) = (
            tracker_stats(s.trk()).time_steps_back,
            surveillance_ended_rows(&s),
        );
        let frame = frame(&mut s, now, &rows, &said)
            .map_err(|error| format!("seed {seed}, {now} s: {error}"))?;
        if let Some(what) = mismatch(&s, &frame) {
            return Err(format!("seed {seed}, {now} s: {what}"));
        }
        let stepped = tracker_stats(s.trk()).time_steps_back > steps;
        let ended = ended(&s, frame.time_ns, stepped);
        if surveillance_ended_rows(&s) - counted != ended.len() as u64 {
            return Err(format!("seed {seed}, {now} s: {ended:?} not counted"));
        }
        for reason in ended {
            *why.entry(reason).or_insert(0) += 1;
        }
        said_last = said;
    }
    Ok(why)
}

/// Takes out of `waiting` what is `ready`, in its order.
fn take_ready<T>(waiting: &mut Vec<T>, ready: impl Fn(&T) -> bool) -> Vec<T> {
    let (now, later) = waiting.drain(..).partition(|one| ready(one));
    *waiting = later;
    now
}

/// A tenth of a second of flight.
fn fly(flier: &mut Flier) {
    let deg = 0.1 / DEG_M;
    flier.place.0 += flier.speed.1 * deg;
    flier.place.1 += flier.speed.0 * deg / flier.place.0.to_radians().cos();
}

/// What `flier` says at `tenth`, now and then from a wrong place, and the tenth it arrives.
fn say(rng: &mut Rng, flier: &Flier, tenth: i64) -> (i64, Said) {
    let wrong = if rng.one_in(40) { 0.5 } else { 0.0 };
    let late = match rng.next(12) {
        0 => 1 + rng.next(3) as i64,
        1 => 12 + rng.next(10) as i64,
        _ => 0,
    };
    let said = Said {
        tenth,
        address: flier.address,
        place: (flier.place.0 + flier.off.0 / DEG_M + wrong, flier.place.1),
        speed: flier.speed,
        alt_ft: flier.alt_ft + flier.off.1,
        code: Some(flier.code),
    };
    (tenth + 10 * late, said)
}

/// A change of what one of the aircraft does or sends, or none.
fn change(rng: &mut Rng, fliers: &mut [Flier]) {
    let other = fliers[rng.next(fliers.len() as u64) as usize];
    let k = rng.next(fliers.len() as u64) as usize;
    let flier = &mut fliers[k];
    match rng.next(20) {
        0 | 1 => flier.reports = !flier.reports,
        2 => flier.off.1 = [0, 0, 600][rng.next(3) as usize],
        3 => flier.off.0 = 100.0 * rng.next(5) as f64,
        4 => flier.seen = !flier.seen,
        5 => flier.address = other.address,
        6 => flier.address = 0x00a0_0100 + rng.next(8) as u32,
        7 => flier.address = (1 << 24) | 0x12_3456,
        8 => flier.code = other.code,
        9 => flier.speed = (rng.next(400) as f64 - 200.0, rng.next(400) as f64 - 200.0),
        _ => {}
    }
}

/// Runs the seeds of `range` on every processor and checks that none is wrong and that each of
/// the ways a row outlives its track came up in them.
fn random_runs(range: core::ops::Range<u64>) {
    use std::sync::atomic::{AtomicU64, Ordering};
    let threads = std::thread::available_parallelism().map_or(2, core::num::NonZero::get);
    let next = AtomicU64::new(range.start);
    let (why, wrong) = std::thread::scope(|scope| {
        let runs: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut why = BTreeMap::<&'static str, u64>::new();
                    let mut wrong = Vec::new();
                    loop {
                        let seed = next.fetch_add(1, Ordering::Relaxed);
                        if seed >= range.end {
                            return (why, wrong);
                        }
                        match random_run(seed) {
                            Ok(reasons) => {
                                for (reason, n) in reasons {
                                    *why.entry(reason).or_insert(0) += n;
                                }
                            }
                            Err(what) => wrong.push(what),
                        }
                    }
                })
            })
            .collect();
        let mut all = (BTreeMap::<&'static str, u64>::new(), Vec::new());
        for run in runs {
            let (why, wrong) = run.join().expect("a run panicked");
            for (reason, n) in why {
                *all.0.entry(reason).or_insert(0) += n;
            }
            all.1.extend(wrong);
        }
        all
    });
    println!(
        "seeds {range:?}: {} sequences wrong; rows of tracks no longer there: {why:?}",
        wrong.len()
    );
    assert!(wrong.is_empty(), "{:?}", &wrong[..wrong.len().min(5)]);
    let reasons: Vec<&str> = why.keys().copied().collect();
    let known = [
        "began again",
        "ended into the address track",
        "the clock stepped back",
    ];
    assert_eq!(reasons, known);
}

// Derivation: in every frame each row is one live track's, where the tracker has that track at the
// frame's time, each live track without a row is counted, and each row left out is counted and of
// a track that ended or began again in the frame, for one of the three reasons known.
// REQ: OA-REG-135
#[test]
fn over_many_seeds_every_row_has_a_live_track_and_every_live_track_a_row() {
    random_runs(0..800);
}

/// The same over 100,000 seeds more, run by hand on GitHub (`lane.yml` with `ignored`).
#[test]
#[ignore = "about ten minutes; run by hand"]
fn over_a_hundred_thousand_seeds_every_row_has_a_live_track_and_every_live_track_a_row() {
    random_runs(800..100_800);
}
