//! What a session keeps of an aircraft's altitude, rate and level with radar fusion (OA-REG-098):
//! the same as a session without it, given the same reports.

use super::super::super::alert_state::{level_bust_decode, level_bust_encode};
use super::super::super::fused_notes::note_fused_change;
use super::*;
use oa_display::core::traffic::{TrafficBlockDetail, TrafficBlockPolicy, TrafficGround};

/// Another aircraft that reports every second, so that the tracker's clock is not [`ADDRESS`]'s alone.
const OTHER: u32 = 0xABC124;
const LEVEL_FT: i32 = 10_000;

/// One report of [`ADDRESS`], a tenth of a second its unit of time, `east_deg` off its path.
#[derive(Clone, Copy)]
struct Said {
    tenth: i64,
    east_deg: f64,
    alt_ft: Option<i32>,
    rate_fpm: Option<i32>,
}

fn level(second: i64) -> Said {
    Said {
        tenth: second * 10,
        east_deg: 0.0,
        alt_ft: Some(LEVEL_FT),
        rate_fpm: None,
    }
}

/// What the session keeps after a frame.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Kept {
    /// The newest altitude measured: its time in tenths, the feet, and the rate of the altitudes.
    altitude: Option<(i64, i32, Option<i32>)>,
    /// The time and value of a reported rate that widens the bound.
    fast_rate: Option<(i64, i32)>,
    /// The aircraft has left its level of 10,000 ft for the hold.
    bust: bool,
    resyncs: u64,
}

fn kept(s: &Surveillance) -> Kept {
    let tenths = |ns: i64| ns / (SECOND_NS / 10);
    Kept {
        altitude: s
            .baro_seen
            .get(&ADDRESS)
            .map(|e| (tenths(e.source_ns()), e.alt_ft(), e.own.altitude_rate_fpm())),
        fast_rate: s
            .fast_rates
            .get(&ADDRESS)
            .map(|r| (tenths(r.source_ns), r.rate_fpm)),
        bust: s.alt_conform.get(&ADDRESS).is_some_and(|slot| slot.alert),
        resyncs: tracker_stats(s.trk()).resyncs,
    }
}

/// Runs seconds 1 to `seconds` with the plots of `rows` and what `says` gives for each frame, the
/// aircraft assigned 10,000 ft. The answer has the state after second n at place n.
fn run_said(
    s: &mut Surveillance,
    seconds: i64,
    rows: &[RadarRow],
    says: &dyn Fn(i64) -> Vec<Said>,
) -> Vec<Kept> {
    let mut selector = |track: &ObservedTrack, _| {
        Ok(TrafficBlockPolicy {
            address: track.address,
            detail: TrafficBlockDetail::AltitudeOnly,
            flight_callsign: None,
            ground: TrafficGround::NotReported,
            flight_plan_in_doubt: false,
            identity_claims: 0,
            assigned_ft: Some(LEVEL_FT),
            interim_ft: None,
            owner_unit: None,
        })
    };
    let mut out = vec![kept(s)];
    let (mut next, mut sequence) = (0, 0);
    for second in 1..=seconds {
        let t = second * SECOND_NS;
        surveillance_begin(s, t).expect("begin");
        let end = rows.iter().take_while(|r| r.receipt_ns <= t).count();
        surveillance_offer_radar(s, &rows[next..end]);
        next = end;
        let mut events: Vec<NormalizedEvent> = says(second)
            .iter()
            .map(|said| {
                let place = at(said.tenth as f64 / 10.0, 0.0, said.east_deg);
                let mut event = adsb_event(second, ADDRESS, place, (SPEED_MPS * 1000.0) as i32);
                event.source_ns = said.tenth * (SECOND_NS / 10);
                if let EventKind::Position {
                    altitude_ft,
                    vertical_rate_fpm,
                    ..
                } = &mut event.kind
                {
                    *altitude_ft = said.alt_ft;
                    *vertical_rate_fpm = said.rate_fpm;
                }
                event
            })
            .collect();
        events.push(adsb_event(
            second,
            OTHER,
            at(second as f64, 0.5, 0.0),
            (SPEED_MPS * 1000.0) as i32,
        ));
        for mut event in events {
            sequence += 1;
            event.sequence = sequence;
            surveillance_event(s, &event).expect("position");
        }
        surveillance_finish_with_traffic_policy_and_track_period(
            s,
            None,
            true,
            None,
            &mut selector,
            SECOND_NS,
        )
        .expect("frame");
        out.push(kept(s));
    }
    out
}

/// The same reports to a session without radar and to one with it.
fn both(seconds: i64, says: &dyn Fn(i64) -> Vec<Said>) -> [Vec<Kept>; 2] {
    [new_surveillance(), radar_session(false)].map(|mut s| run_said(&mut s, seconds, &[], says))
}

fn assert_alike([plain, fused]: &[Vec<Kept>; 2]) {
    for (second, (plain, fused)) in plain.iter().zip(fused).enumerate() {
        assert_eq!(fused, plain, "with radar, after {second} s");
    }
}

/// The first second after which the tracker has started the filter again.
fn restart(kept: &[Kept]) -> usize {
    kept.iter().position(|k| k.resyncs > 0).expect("a restart")
}

// Derivation: an aircraft at 10,000 ft whose last report gives a fast descent, and from 21 s another
// of the same address 25 km east at 5,000 ft with no rate. While the tracker refuses the second as a
// jump nothing it says is kept: the altitude is that of 20 s. In the frame of the restart the altitude is
// the second's, with no rate of climb between the two aircraft's, and the first's fast rate is gone.
// REQ: OA-REG-098
#[test]
fn with_radar_a_restarted_filter_takes_the_altitude_and_the_rate_with_it() {
    let runs = both(30, &|second| {
        let said = level(second);
        vec![match second {
            ..=19 => said,
            20 => Said {
                rate_fpm: Some(-19_264),
                ..said
            },
            _ => Said {
                east_deg: 0.3,
                alt_ft: Some(5_000),
                ..said
            },
        }]
    });
    let fused = &runs[1];
    let at = restart(fused);
    assert!(at > 21, "{at}");
    for held in &fused[20..at] {
        assert_eq!(held.altitude.map(|a| (a.0, a.1)), Some((200, LEVEL_FT)));
        assert_eq!(held.fast_rate, Some((200, -19_264)));
    }
    let new = i64::try_from(at).unwrap() * 10;
    assert_eq!(fused[at].altitude, Some((new, 5_000, None)));
    assert_eq!(fused[at].fast_rate, None);
    assert_alike(&runs);
}

/// Level at 10,000 ft for 20 s, 400 ft up in 10 s, and on at 10,400.
fn leaves_level(second: i64) -> Said {
    let up = (second - 20).clamp(0, 10) as i32;
    Said {
        alt_ft: Some(LEVEL_FT + 40 * up),
        rate_fpm: Some(if (1..10).contains(&up) { 2_400 } else { 0 }),
        ..level(second)
    }
}

// Derivation: the aircraft leaves its assigned level and is in alert by 60 s. From 61 s another of the
// same address reports at the same 10,400 ft from 25 km east. What it did before is not known: with
// the restart of the filter the alert of the first aircraft ends, as without radar.
// REQ: OA-REG-098, OA-CA-064
#[test]
fn with_radar_a_restarted_filter_ends_the_level_bust_of_the_aircraft_before() {
    let runs = both(75, &|second| {
        let east_deg = if second > 60 { 0.3 } else { 0.0 };
        vec![Said {
            east_deg,
            ..leaves_level(second)
        }]
    });
    let fused = &runs[1];
    let at = restart(fused);
    assert!(at > 61, "{at}");
    assert!(fused[60].bust && fused[at - 1].bust, "the alert stood");
    assert!(!fused[at].bust, "at the restart, {at} s");
    assert_alike(&runs);
}

// Derivation: 9,000 ft away in a second, the tracker takes the position of the report at 15 s and
// refuses its altitude, so the altitude measured last is that of 14 s; its rate is kept, as without
// radar.
// REQ: OA-REG-098
#[test]
fn with_radar_an_altitude_the_tracker_refused_is_not_kept() {
    let runs = both(20, &|second| {
        vec![if second == 15 {
            Said {
                alt_ft: Some(LEVEL_FT + 9_000),
                rate_fpm: Some(-19_264),
                ..level(second)
            }
        } else {
            level(second)
        }]
    });
    let held = runs[1][15];
    assert_eq!(held.altitude.map(|a| (a.0, a.1)), Some((140, LEVEL_FT)));
    assert_eq!(held.fast_rate, Some((150, -19_264)));
    assert_alike(&runs);
}

// Derivation: a report of an aircraft with no track, 30 s old when it comes, is older than the 10 s a
// report may be: neither tracker takes it, and its altitude is not kept.
// REQ: OA-REG-098
#[test]
fn with_radar_the_altitude_of_a_report_too_old_to_use_is_not_kept() {
    let runs = both(45, &|second| {
        if second == 40 {
            vec![level(10)]
        } else {
            Vec::new()
        }
    });
    assert!(runs[1].iter().all(|k| k.altitude.is_none()));
    assert_alike(&runs);
}

// Derivation: of two reports of one time the tracker takes the first and ignores the second, whose
// altitude is 300 ft higher.
// REQ: OA-REG-098
#[test]
fn with_radar_the_altitude_of_a_report_that_was_ignored_is_not_kept() {
    let runs = both(12, &|second| {
        let twin = Said {
            alt_ft: Some(LEVEL_FT + 300),
            ..level(second)
        };
        vec![level(second), twin]
    });
    let held = runs[1][12];
    assert_eq!(held.altitude.map(|a| (a.0, a.1)), Some((120, LEVEL_FT)));
    assert_alike(&runs);
}

// Derivation: of two ADS-B sources one is 1.5 s behind, so that each of its reports is older than the
// newest one applied. None forgets anything or makes the altitude older: the aircraft that
// left its level is in alert as with one source.
// REQ: OA-REG-098
#[test]
fn with_radar_a_source_that_runs_behind_hides_no_level_bust() {
    let mut s = radar_session(false);
    let fused = run_said(&mut s, 60, &[], &|second| {
        let behind = Said {
            tenth: second * 10 - 15,
            ..leaves_level(second - 2)
        };
        match second {
            ..=2 => vec![leaves_level(second)],
            _ => vec![leaves_level(second), behind],
        }
    });
    let stats = tracker_stats(s.trk());
    assert!(stats.refiltered > 50, "{stats:?}");
    for (second, held) in fused.iter().enumerate().skip(1) {
        let newest = i64::try_from(second).unwrap() * 10;
        assert_eq!(held.altitude.map(|a| a.0), Some(newest), "after {second} s");
    }
    let first = fused.iter().position(|k| k.bust).expect("the alert");
    assert!(fused[first..].iter().all(|k| k.bust), "from {first} s");
}

// Derivation: the aircraft is one track of reports and plots, and leaves its level. From 33 s every
// report comes 2.5 s after its time, so that each plot is on the track before the last report older
// than it. A plot says nothing of the reports: none is older than the newest one, the alert comes and
// stays, and each report's altitude is kept.
// REQ: OA-REG-098
#[test]
fn with_radar_a_report_that_a_plot_has_passed_forgets_nothing() {
    let sites = sites();
    let one = [(0.0, 0.0, 1.0)];
    let mut rows = plots(&sites, 20, &one, [None, None]);
    // FL104, the level the aircraft holds from 30 s.
    let above = plots_at(&sites, 75, &one, [None, None], 416);
    rows.extend(above.into_iter().filter(|r| r.receipt_ns > 31 * SECOND_NS));
    let newest = |second: i64| match second {
        ..=30 => second * 10,
        31 | 32 => 300,
        _ => second * 10 - 25,
    };
    let mut s = radar_session(false);
    let fused = run_said(&mut s, 75, &rows, &|second| match second {
        31 | 32 => Vec::new(),
        _ => vec![Said {
            tenth: newest(second),
            ..leaves_level(second)
        }],
    });
    let stats = tracker_stats(s.trk());
    assert!(stats.refiltered > 5, "plots came first: {stats:?}");
    for (second, held) in fused.iter().enumerate().skip(1) {
        let right = newest(i64::try_from(second).unwrap());
        assert_eq!(held.altitude.map(|a| a.0), Some(right), "after {second} s");
    }
    let first = fused.iter().position(|k| k.bust).expect("the alert");
    assert!(fused[first..].iter().all(|k| k.bust), "from {first} s");
}

/// Whether the safety nets take the track of [`ADDRESS`] as coasting, by its age at the frame: the
/// last report is of 20 s.
fn coasts(mut s: Surveillance) -> Vec<bool> {
    run_said(&mut s, 20, &[], &|second| vec![level(second)]);
    (20..=26)
        .map(|second| coasting_by_report_age(&s, ADDRESS, second * SECOND_NS, 0))
        .collect()
}

// Derivation: the reports are 1 s apart, so a track coasts when the last is more than 3 s old, with
// radar as without. The row of the fusion says so only after 3 of its radars' scans, 15 s.
// REQ: OA-REG-098
#[test]
fn with_radar_the_nets_take_a_track_as_coasting_as_soon_as_without() {
    for s in [new_surveillance(), radar_session(false)] {
        assert_eq!(coasts(s), [false, false, false, false, true, true, true]);
    }
}

// Derivation: the drawn block of a track carries the time of the track's newest update, whichever
// tracker holds it.
// REQ: OA-REG-098
#[test]
fn with_radar_the_audit_of_the_drawn_blocks_reads_the_time_of_the_track() {
    for mut s in [new_surveillance(), radar_session(false)] {
        for second in 1..=20 {
            surveillance_begin(&mut s, second * SECOND_NS).expect("begin");
            surveillance_event(&mut s, &calling(second, 0.0, None)).expect("position");
            surveillance_finish(&mut s, None).expect("frame");
        }
        let (drawn, _) = crate::surveillance::tag_audit::drawn_blocks(&s).expect("a drawn frame");
        let block = drawn.iter().find(|d| d.address == ADDRESS).expect("block");
        assert_eq!(block.track_ns, 20 * SECOND_NS);
    }
}

// Derivation: a step back of the fusion's clock, which no report causes (the fusion refuses the
// old ones as late), drops what was kept by address, as without radar. The aircraft that has
// a track can still report on the ground, and its next report is kept.
// REQ: OA-REG-098, OA-REG-011
#[test]
fn with_radar_a_step_back_of_the_clock_clears_what_was_kept() {
    let mut s = radar_session(false);
    run_said(&mut s, 60, &[], &|second| vec![leaves_level(second)]);
    s.fast_rates.insert(
        ADDRESS,
        FastRate {
            source_ns: 60 * SECOND_NS,
            rate_fpm: -19_264,
        },
    );
    let held = kept(&s);
    assert!(held.bust && held.altitude.is_some() && held.fast_rate.is_some());
    // A step forward takes nothing away.
    note_fused_change(&mut s, TrackChange::ClockStepped { back: false });
    assert_eq!(kept(&s), held);
    note_fused_change(&mut s, TrackChange::ClockStepped { back: true });
    let none = Kept {
        altitude: None,
        fast_rate: None,
        bust: false,
        resyncs: held.resyncs,
    };
    assert_eq!(kept(&s), none);
    assert!(s.track_callsigns.is_empty());

    surveillance_begin(&mut s, 61 * SECOND_NS).expect("begin");
    let mut ground = calling(61, 0.0, None);
    ground.kind = EventKind::Ground;
    ground.identity.flight_gufi = 0;
    surveillance_event(&mut s, &ground).expect("a ground report of a live track");
    let mut next = calling(61, 0.0, None);
    next.sequence += 1;
    if let EventKind::Position { altitude_ft, .. } = &mut next.kind {
        *altitude_ft = Some(LEVEL_FT + 400);
    }
    surveillance_event(&mut s, &next).expect("position");
    surveillance_finish(&mut s, None).expect("frame");
    assert_eq!(kept(&s).altitude, Some((610, LEVEL_FT + 400, None)));
}

// Derivation: with room for one change in the fusion's record the second report's is lost. What
// was kept stands, so that no aircraft is without an altitude for a frame, and the next report is
// kept.
// REQ: OA-REG-098
#[test]
fn with_radar_the_altitudes_stand_when_the_fusions_record_lost_a_change() {
    let mut s = radar_session(false);
    for second in 1..=12 {
        surveillance_begin(&mut s, second * SECOND_NS).expect("begin");
        let room = if second == 11 {
            1
        } else {
            crate::adsb_check::EVENT_ROOM
        };
        s.tracks.radar_mut().expect("radar").enable_applied(room);
        let mut early = calling(second, 0.0, None);
        early.source_ns -= SECOND_NS / 2;
        early.sequence -= 1;
        for event in [early, calling(second, 0.0, None)] {
            surveillance_event(&mut s, &event).expect("position");
        }
        surveillance_finish(&mut s, None).expect("frame");
        let newest = second * 10 - if second == 11 { 5 } else { 0 };
        assert_eq!(kept(&s).altitude.map(|a| a.0), Some(newest), "{second} s");
        assert_eq!(s.baro_table_full, u64::from(second >= 11), "{second} s");
    }
}

// Derivation: a radar-only track at 10,000 ft takes an address at 62 s that another aircraft had at
// 31,000 ft a second before: the altitude kept is the report's, with no rate of descent between the two.
// REQ: OA-REG-098, OA-REG-100
#[test]
fn an_address_a_radar_track_takes_has_forgotten_its_last_aircraft() {
    let mut s = radar_session(false);
    key_change_pair_with(&mut s, 62, 0, 62, 10_000, &mut |s, second| {
        if second == 61 {
            s.baro_seen
                .insert(0x111111, baro_evidence(61 * SECOND_NS, 31_000));
        }
    });
    assert_eq!(surveillance_key_rename_log(&s).0.len(), 1);
    let held = s.baro_seen[&0x111111];
    assert_eq!((held.source_ns(), held.alt_ft()), (62 * SECOND_NS, 10_000));
    assert_eq!(held.own.altitude_rate_fpm(), None);
}

/// The plots of an aircraft at 600 ft by two radars out of step, 2 and 3 s apart, each naming the
/// aircraft or not. With `again`, a second copy of every plot names it.
fn low_plots(seconds: i64, named: Option<u32>, again: bool) -> Vec<RadarRow> {
    let sites = sites();
    let mut rows = Vec::new();
    for second in 1..=seconds {
        let site = match second % 5 {
            1 => 0,
            3 => 1,
            _ => continue,
        };
        let place = at(second as f64, 0.0, 0.0);
        let mut plot = |address| {
            let who = (address, Some(PROBE_CODE));
            rows.push(plot_row_from(
                &sites,
                site,
                second * SECOND_NS,
                place,
                who,
                24,
            ));
        };
        plot(named);
        if again {
            plot(Some(ADDRESS));
        }
    }
    rows
}

/// Flies the aircraft of `rows` over the flat 500 ft terrain. `says` gives how far east of its
/// place its ADS-B position is, or that it sends none. For each second: the keys in terrain alert
/// and the age of the altitude kept for [`ADDRESS`], in tenths of a second.
fn fly_low(
    s: &mut Surveillance,
    seconds: i64,
    rows: &[RadarRow],
    says: &dyn Fn(i64) -> Option<f64>,
) -> Vec<(Vec<u32>, u16)> {
    let model = crate::msaw_bridge::regional_msaw_synthetic(32).unwrap();
    surveillance_enable_msaw(s, model, 4).expect("terrain warning attaches");
    let mut next = 0;
    let mut out = Vec::new();
    for second in 1..=seconds {
        let t = second * SECOND_NS;
        surveillance_begin(s, t).expect("begin");
        let end = rows.iter().take_while(|r| r.receipt_ns <= t).count();
        surveillance_offer_radar(s, &rows[next..end]);
        next = end;
        if let Some(east_deg) = says(second) {
            let mut event = calling(second, east_deg, None);
            if let EventKind::Position { altitude_ft, .. } = &mut event.kind {
                *altitude_ft = Some(600);
            }
            surveillance_event(s, &event).expect("position");
        }
        let frame = surveillance_finish(s, None).expect("frame");
        let open = &frame.msaw.as_ref().expect("terrain warning").open;
        let keys = open.iter().map(|a| a.addr).collect();
        out.push((keys, altitude_age_ds(s, ADDRESS, t)));
    }
    out
}

// Derivation: from 21 s the ADS-B positions are 25 km off and refused, and the plots keep the filter
// from starting again at them. The aircraft's altitude is then the one its plots gave it: no older
// than 5 s and the 3 s to the next plot at first, and than the 3 s between plots after that. The
// terrain alert stays on. So it is when the radars name no aircraft.
// REQ: OA-REG-098
#[test]
fn with_radar_an_aircraft_whose_position_is_jammed_keeps_its_terrain_alert() {
    for named in [Some(ADDRESS), None] {
        let mut s = radar_session(false);
        let rows = low_plots(90, named, false);
        let flown = fly_low(&mut s, 90, &rows, &|second| {
            Some(if second > 20 { 0.3 } else { 0.0 })
        });
        let stats = tracker_stats(s.trk());
        assert_eq!(stats.resyncs, 0, "{named:?} {stats:?}");
        assert!(stats.jump_rejected > 60, "{named:?} {stats:?}");
        for (i, (open, age_ds)) in flown.iter().enumerate().skip(10) {
            let second = i + 1;
            let limit = if second <= 28 { 80 } else { 30 };
            assert!(*age_ds <= limit, "{named:?} {second} s: {age_ds}");
            assert_eq!(open[..], [ADDRESS], "{named:?} {second} s");
        }
    }
}

// Derivation: the radars send each plot again with the address the first copy did not have, and the
// radar track takes the address from the second copy, after its own plot was applied. What is kept of
// the radar track goes to the address and is not forgotten with the address's last aircraft: the
// alert has no gap. The plot applied in the frame of the change is not read again under the address, so
// the altitude is 4 s old before the next plot, 5 s after the one of 13 s; then at most 2.
// REQ: OA-REG-098, OA-REG-100
#[test]
fn an_address_taken_from_a_plot_keeps_the_altitude_of_the_radar_track() {
    let mut s = radar_session(false);
    let flown = fly_low(&mut s, 60, &low_plots(60, None, true), &|_| None);
    assert_eq!(surveillance_key_rename_log(&s).0.len(), 1);
    let first = flown.iter().position(|f| !f.0.is_empty()).expect("alert");
    let taken = flown.iter().position(|f| f.0 == [ADDRESS]).expect("taken");
    assert!(first < taken, "{first} {taken}");
    for (second, (open, age_ds)) in flown.iter().enumerate().skip(first) {
        assert_eq!(open.len(), 1, "after {second} s");
        assert!(
            second < taken || *age_ds <= 40,
            "after {second} s: {age_ds}"
        );
    }
}

/// Three aircraft assigned FL300, one of them on an interim 25,000 ft, and what each reports at a
/// second: the first is level and then climbs away, returns, and climbs again; the second leaves
/// later; the third's track is gone for a while.
fn levels(second: i64) -> Vec<(ObservedTrack, TrafficBlockPolicy)> {
    let first = match second {
        0..=40 => 30_000,
        41..=60 => 30_000 + 25 * (second as i32 - 40),
        61..=80 => 30_000,
        _ => 30_600,
    };
    let second_ft = if second < 70 { 30_000 } else { 29_400 };
    let mut out = Vec::new();
    for (address, altitude_ft, interim_ft) in [
        (1, first, None),
        (2, second_ft, None),
        (3, 25_000 + if second > 55 { 800 } else { 0 }, Some(25_000)),
    ] {
        if address == 3 && (75..80).contains(&second) {
            continue;
        }
        let track = ObservedTrack {
            state_ns: second * SECOND_NS,
            newest_source_ns: second * SECOND_NS,
            address,
            lat_e7: 0,
            lon_e7: 0,
            altitude_ft,
            vertical_rate_fpm: 0,
            east_mmps: 0,
            north_mmps: 0,
            r95_mm: 0,
        };
        let policy = TrafficBlockPolicy {
            address,
            detail: TrafficBlockDetail::AltitudeOnly,
            flight_callsign: None,
            ground: TrafficGround::NotReported,
            flight_plan_in_doubt: false,
            identity_claims: 0,
            assigned_ft: Some(30_000),
            interim_ft,
            owner_unit: None,
        };
        out.push((track, policy));
    }
    out
}

/// One frame's level bust pass, and what it shows: the tagged addresses and the strip's names.
fn level_frame(s: &mut Surveillance, second: i64) -> (Vec<u32>, Vec<String>) {
    let (tracks, policies): (Vec<_>, Vec<_>) = levels(second).into_iter().unzip();
    s.frames = second as usize;
    let marks = altitude_deviation_marks(s, &tracks, &policies, (0, None));
    let tagged = marks.iter().map(|mark| mark.address).collect();
    (tagged, s.notice_alt.clone())
}

fn level_bytes(s: &Surveillance) -> Vec<u8> {
    let mut enc = oa_field_codec::Enc::new();
    level_bust_encode(&s.alt_conform, &s.alt_raised, &s.ground, &mut enc);
    enc.bytes
}

fn level_read(max: usize, bytes: &[u8]) -> Result<Surveillance, oa_field_codec::CodecError> {
    let mut s = new_surveillance();
    let mut dec = oa_field_codec::Dec::new(bytes);
    let Surveillance {
        alt_conform,
        alt_raised,
        ground,
        ..
    } = &mut s;
    level_bust_decode(max, alt_conform, alt_raised, ground, &mut dec)?;
    dec.finish()?;
    Ok(s)
}

// Derivation: at 50 s the first aircraft is 250 ft above FL300 and climbing, so its alert is
// raised, and the others hold their levels. The 60 cutoffs after it see that alert end and a
// second one, the other two aircraft leave their levels and one track go and come back.
// REQ: OA-REG-153
#[test]
fn the_level_bust_memory_read_back_raises_in_sixty_cutoffs_what_the_written_one_does() {
    let mut s = new_surveillance();
    for second in 1..=50 {
        level_frame(&mut s, second);
    }
    assert_eq!(s.alt_raised.keys().collect::<Vec<_>>(), [&1]);
    let written = level_bytes(&s);
    let mut back = level_read(s.profile.max_tracks, &written).unwrap();
    assert!(level_bytes(&back) == written);
    for second in 51..=110 {
        let shown = level_frame(&mut s, second);
        assert_eq!(level_frame(&mut back, second), shown, "{second} s");
        assert_eq!(back.ground.alt_alerts_raised, s.ground.alt_alerts_raised);
    }
    assert!(
        s.ground.alt_alerts_raised >= 3,
        "{}",
        s.ground.alt_alerts_raised
    );
    assert!(level_bytes(&back) == level_bytes(&s));
}

// Derivation: the first eight bytes count the tracks held; three are.
// REQ: OA-REG-153
#[test]
fn bytes_that_do_not_fit_the_level_bust_memory_are_refused_by_field() {
    use oa_field_codec::CodecError;
    let mut s = new_surveillance();
    level_frame(&mut s, 1);
    let written = level_bytes(&s);
    assert_eq!(
        level_read(2, &written).err(),
        Some(CodecError::BadValue("level_bust.conform"))
    );
    let cut = written.len() - 1;
    assert_eq!(
        level_read(3, &written[..cut]).err(),
        Some(CodecError::Truncated)
    );
    // In the first record: a false flag with a value (the reference altitude's, the departure's),
    // an alert with no deviation, a deviation with no departure and a term with no alert.
    for (at, value) in [(42, 0), (48, 1), (57, 1), (56, 1), (58, 1)] {
        let mut wrong = written.clone();
        wrong[at] = value;
        assert_eq!(
            level_read(3, &wrong).err(),
            Some(CodecError::BadValue("level_bust.conform")),
            "byte {at}"
        );
    }
    let mut twice = written.clone();
    // The second track's address, after the count and the first's 59 bytes.
    twice[8 + 59] = 1;
    assert_eq!(
        level_read(3, &twice).err(),
        Some(CodecError::BadValue("level_bust.conform"))
    );
}
