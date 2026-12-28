//! A pair is alerted by the minimum of where it will lose separation (OA-CA-070): sessions in which
//! that is larger than the minimum of where the pair is.

use super::*;

const WORLD: &str = "box,-900000000,900000000,-1800000000,1800000000";
/// The east edge of the 3 NM area.
const EDGE_LON_E7: i32 = -860_000_000;
/// 200 m/s east at 41 degrees north, 1e-7 degree a second.
const EAST_E7: i32 = 23_806;
/// The second both aircraft are at the edge, or the upper one at the floor of the upper volume.
const AT_EDGE: i64 = 171;

/// A session at 5 NM and 1,000 ft outside `volume`, whose tracks are eligible for 3 NM by ADS-B.
fn session_with(volume: &str) -> Surveillance {
    let bytes = format!(
        "OACA-PRESET-1\nfacility=ZAU\ndefault={WORLD},-2000,60000,9260,1000\nmax_alert_suppression_ns=none\nallow_military_group_suppression=false\nvolume={volume}\n"
    );
    let preset = oa_ca::ca_preset_parse(bytes.as_bytes(), "ZAU").expect("test preset parses");
    let mut s = surveillance_new_with_profile_and_ca(
        test_model(),
        test_config(100.0),
        DEFAULT_SURVEILLANCE_PROFILE,
        Some((&preset, oa_sha256::sha256(bytes.as_bytes()))),
    )
    .expect("session on the preset");
    s.separation.set_settings(SeparationSettings {
        basis: Basis::Track,
        adsb_validated: true,
        feed_labels_non_direct: true,
    });
    s
}

/// An aircraft at the edge's longitude at second [`AT_EDGE`], flying east at 200 m/s.
#[derive(Clone, Copy)]
struct Flown {
    /// Latitude at that second, 1e-7 degree, and the speed north, metres a second.
    lat_e7: i32,
    north_mps: i32,
    /// Altitude at that second, feet, and the climb, feet a minute.
    altitude_ft: i32,
    climb_fpm: i32,
}

impl Flown {
    fn at(self, second: i64, k: u32) -> NormalizedEvent {
        let mut event = report(second, k, ReportKind::Direct, false);
        let after = i32::try_from(second - AT_EDGE).unwrap();
        if let EventKind::Position {
            latitude_e7,
            longitude_e7,
            altitude_ft,
            east_mmps,
            north_mmps,
            vertical_rate_fpm,
            ..
        } = &mut event.kind
        {
            // A metre of latitude is 90.05e-7 degree at 41 degrees north.
            *latitude_e7 = self.lat_e7 + after * self.north_mps * 9_005 / 100;
            *longitude_e7 = EDGE_LON_E7 + after * EAST_E7;
            *altitude_ft = Some(self.altitude_ft + after * self.climb_fpm / 60);
            *east_mmps = 200_000;
            *north_mmps = self.north_mps * 1_000;
            *vertical_rate_fpm = Some(self.climb_fpm);
        }
        event
    }
}

/// The second of the first frame with the pair's conflict alert, and whether the pair was in loss
/// at it, in a run to 20 s past [`AT_EDGE`]; then whether both were eligible for 3 NM at second 40.
fn first_alert(s: &mut Surveillance, pair: [Flown; 2]) -> (Option<(i64, bool)>, bool) {
    let (mut first, mut eligible) = (None, false);
    for second in 1..=AT_EDGE + 20 {
        surveillance_begin(s, second * SECOND_NS).expect("begin");
        for (k, flown) in (0..).zip(pair) {
            surveillance_event(s, &flown.at(second, k)).expect("position");
        }
        surveillance_finish(s, None).expect("frame");
        if second == 40 {
            eligible = (0..2).all(|k| s.separation.is_eligible(address_of(k)));
        }
        if let ([alert], None) = (oa_ca::ca_open(&s.ca), first) {
            first = Some((second, alert.ticks_current > 0));
        }
    }
    (first, eligible)
}

/// A session with a 3 NM area, and two aircraft that leave it together under 5 NM apart.
fn leaving_three_miles() -> (Surveillance, [Flown; 2]) {
    let level = |lat_e7, north_mps| Flown {
        lat_e7,
        north_mps,
        altitude_ft: 10_000,
        climb_fpm: 0,
    };
    (
        session_with("box,400000000,420000000,-880000000,-860000000,-2000,60000,5556,1000"),
        [level(410_000_000, 0), level(410_783_435, -16)],
    )
}

// Derivation: level at 10,000 ft and 200 m/s, 8,700 m (4.7 NM) apart abreast when both leave the 3 NM
// area at second 171, and closing at 16 m/s, so under 5 NM apart from 35 s before that and under 3 NM
// only 196 s after it. Inside the area that is separated and outside it is not: the loss is at second 171,
// and the 120 s look-ahead first holds it at second 51. By the minimum of where the pair is, the alert
// would begin at second 171, with the pair already in loss. In the first seconds, before the reports make
// the pair eligible for 3 NM, it is over 5 NM apart for the whole look-ahead.
// REQ: OA-CA-070, OA-CA-008
#[test]
fn a_pair_that_will_be_under_five_miles_outside_its_three_mile_area_is_alerted_a_look_ahead_before()
{
    let (mut s, pair) = leaving_three_miles();
    let (first, eligible) = first_alert(&mut s, pair);
    assert!(eligible);
    let (second, in_loss) = first.expect("an alert");
    assert!((51..=54).contains(&second), "began at second {second}");
    assert!(!in_loss, "began with the pair in loss");
}

// Derivation: abreast 1 NM apart and 1,500 ft one above the other, both climbing at 1,000 ft/min, so
// separated by 1,000 ft until the upper one is at 41,300 ft at second 171, where 2,000 ft holds, and
// not after. The climb is known to the tracker within a rate's tolerance, so the look-ahead first
// holds the loss within a few seconds of second 51.
// REQ: OA-CA-070, OA-CA-008
#[test]
fn a_pair_that_will_climb_into_two_thousand_feet_is_alerted_before_it_is_there() {
    let mut s = session_with(&format!("{WORLD},41300,60000,9260,2000"));
    let climbing = |lat_e7, altitude_ft| Flown {
        lat_e7,
        north_mps: 0,
        altitude_ft,
        climb_fpm: 1_000,
    };
    let pair = [climbing(410_000_000, 39_800), climbing(410_167_000, 41_300)];
    let (second, in_loss) = first_alert(&mut s, pair).0.expect("an alert");
    assert!((41..=61).contains(&second), "began at second {second}");
    assert!(!in_loss, "began with the pair in loss");
}

/// The last second of [`shown_and_sounding`].
const LAST: i64 = AT_EDGE + 40;

/// The seconds at which the pair's alert is shown, and those at which its sound starts, with the alert
/// suppressed for 120 s after the frame of each second of `suppressed`; `by_now_only` without the minima of a
/// later place.
fn shown_and_sounding(suppressed: &[i64], by_now_only: bool) -> (Vec<i64>, Vec<i64>) {
    use oa_display_interface as dif;
    let (mut s, pair) = leaving_three_miles();
    if by_now_only {
        oa_ca::ca_judge_by_now_only(&mut s.ca);
    }
    let mut policy = oa_safety::inhibit::inhibit_config_none();
    policy.max_alert_suppression_ns = Some(120 * SECOND_NS);
    let mut book = crate::aural_events::AuralBook::new();
    let (mut shown, mut starts, mut events) = (Vec::new(), Vec::new(), Vec::new());
    for second in 1..=LAST {
        surveillance_begin(&mut s, second * SECOND_NS).expect("begin");
        for (k, flown) in (0..).zip(pair) {
            surveillance_event(&mut s, &flown.at(second, k)).expect("position");
        }
        let frame = surveillance_finish(&mut s, None).expect("frame");
        let mut pairs = Vec::new();
        surveillance_ca_pairs_into(&s, &frame.ca_open, &mut pairs);
        let records: Vec<_> = pairs
            .iter()
            .map(|(a, state)| dif::AlertRecord {
                net: dif::NET_CONFLICT_ALERT,
                key_a: a.addr_a,
                key_b: a.addr_b,
                start_ns: a.start_ns,
                ack: if *state == CaPairState::Suppressed {
                    dif::ACK_SUPPRESSED
                } else {
                    dif::ACK_UNACKNOWLEDGED
                },
                ..dif::AlertRecord::default()
            })
            .collect();
        book.update((second * SECOND_NS, 0), &records, &[], &mut events);
        if events.iter().any(|e| e.phase == dif::AURAL_START) {
            starts.push(second);
        }
        if !frame.ca_open.is_empty() {
            shown.push(second);
        }
        if suppressed.contains(&second) {
            let (alert, _) = pairs[0];
            let request = oa_safety::inhibit::PairSuppressRequest {
                addr_a: alert.addr_a,
                addr_b: alert.addr_b,
                alert_start_ns: alert.start_ns,
                start_ns: second * SECOND_NS,
                end_ns: (second + 120) * SECOND_NS,
                text: oa_safety::inhibit::AlertControlText {
                    reason: "TEST",
                    author: "TEST",
                },
            };
            oa_safety::inhibit::pair_suppress_create(
                &mut s.inhibits,
                &policy,
                &request,
                second * SECOND_NS,
            )
            .expect("suppressed");
        }
    }
    (shown, starts)
}

// Derivation: the pair of the first test, whose alert begins a look-ahead before the edge. A suppression made while
// only the minimum outside the area gives a loss hides it up to the second at which it would begin without the
// minima of later places, and from that second it is shown and sounds. One made from that second on hides it to the
// end of the run, 40 s on, and does not come undone.
// REQ: OA-CA-070, OA-CA-061, OA-CA-083
#[test]
fn an_alert_suppressed_a_look_ahead_before_is_shown_and_sounds_when_it_would_without_later_places()
{
    let (without, sound) = shown_and_sounding(&[], true);
    let main = without[0];
    assert_eq!((&without, sound), (&(main..=LAST).collect(), vec![main]));
    let (ahead, sound) = shown_and_sounding(&[], false);
    let first = ahead[0];
    assert!(first + 100 < main, "{first} {main}");
    assert_eq!((ahead, sound), ((first..=LAST).collect(), vec![first]));
    for at in [60, 170] {
        let expected: Vec<_> = (first..=at).chain(main..=LAST).collect();
        let run = shown_and_sounding(&[at], false);
        assert_eq!(run, (expected, vec![first, main]), "{at}");
    }
    let again = main + 5;
    let expected: Vec<_> = (first..=60).chain(main..=again).collect();
    let run = shown_and_sounding(&[60, again], false);
    assert_eq!(run, (expected, vec![first, main]));
}

/// The second of the first frame with a conflict alert, and whether both aircraft were eligible for 3 NM at
/// it, of two radar-only aircraft 7 km apart abreast that fly north out of their radar's 40 NM at second 80;
/// `by_now_only` without the minima of a later place. One is 1,500 ft above the other up to second 20, then
/// descends to it.
fn first_alert_on_the_way_out(by_now_only: bool) -> Option<(i64, bool)> {
    let sites = crate::radar_input::parse_sites(
        format!(
            "{}\n1\t0\tR\t41.0\t-87.0\t30.0\t5\t200\t0\t0\n",
            crate::radar_input::SITES_HEADER
        )
        .as_bytes(),
    )
    .unwrap();
    let mut s = session();
    s.separation.set_settings(SeparationSettings {
        basis: Basis::Radar,
        adsb_validated: false,
        feed_labels_non_direct: true,
    });
    if by_now_only {
        oa_ca::ca_judge_by_now_only(&mut s.ca);
    }
    for second in 1..=100 {
        // 40 NM north of the radar at second 80, at 200 m/s; 7 km is 831,948e-7 degree of longitude.
        let lat_e7 = 416_662_220 + i32::try_from(second - 80).unwrap() * 18_006;
        let lon_e7 = [-870_415_974, -869_584_026];
        let descended = i32::try_from((second - 20).clamp(0, 30)).unwrap() * 50;
        let alt_ft = [20_000, 21_500 - descended];
        let climb_fpm = [
            0,
            if (21..=50).contains(&second) {
                -3_000
            } else {
                0
            },
        ];
        surveillance_begin(&mut s, second * SECOND_NS).expect("begin");
        for (k, at) in (0..).zip(0..2usize) {
            let mut event = report(second, k, ReportKind::Mlat, false);
            if let EventKind::Position {
                latitude_e7,
                longitude_e7,
                altitude_ft,
                east_mmps,
                north_mmps,
                vertical_rate_fpm,
                ..
            } = &mut event.kind
            {
                (*latitude_e7, *longitude_e7) = (lat_e7, lon_e7[at]);
                *altitude_ft = Some(alt_ft[at]);
                (*east_mmps, *north_mmps) = (0, 200_000);
                *vertical_rate_fpm = Some(climb_fpm[at]);
            }
            surveillance_event(&mut s, &event).expect("position");
        }
        let plots: Vec<_> = if second % 5 == 0 {
            (0..)
                .zip(lon_e7)
                .map(|(k, lon_e7)| crate::radar_input::RadarReport {
                    lat_e7,
                    lon_e7,
                    ..plot_of(k, second)
                })
                .collect()
        } else {
            Vec::new()
        };
        surveillance_set_radar(
            &mut s,
            Some(&sites),
            &plots,
            &[crate::radar_input::SensorFeed::Up],
            &[],
            second * SECOND_NS,
        );
        surveillance_finish(&mut s, None).expect("frame");
        if !oa_ca::ca_open(&s.ca).is_empty() {
            let eligible = (0..2).all(|k| s.separation.is_eligible(address_of(k)));
            return Some((second, eligible));
        }
    }
    None
}

// Derivation: 7 km (3.8 NM) is separated while both may have 3 NM and not once one is past 40 NM, at second
// 80. Until second 20 the 1,500 ft between them separates them under either minimum; from second 50 both are
// level at 20,000 ft, and the pair is to be lost at second 80, inside the look-ahead. By the minima of where
// it is, the alert can only begin when one is no longer eligible.
// REQ: OA-CA-089, OA-CA-070
#[test]
fn a_pair_on_its_way_out_of_radar_range_is_alerted_while_both_are_still_eligible() {
    let (ahead, eligible) = first_alert_on_the_way_out(false).expect("an alert");
    assert!(eligible, "began at second {ahead}, one no longer eligible");
    let (by_now, eligible) = first_alert_on_the_way_out(true).expect("an alert");
    assert!(!eligible, "began at second {by_now}, both still eligible");
    assert!(ahead < by_now, "{ahead} {by_now}");
}
