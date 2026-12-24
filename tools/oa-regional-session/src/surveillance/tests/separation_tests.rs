//! The 3 NM separation mode in the session (OA-CA-090, OA-CA-093, OA-DSP-181, OA-DSP-182): the
//! ADS-B reports the tracker applied reach the mode with their kind and quality, the ISR mark
//! reaches the block policy and the drawn block, and nothing is changed by default. Synthetic only.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use crate::separation_mode::{Basis, SeparationSettings};
use oa_display::core::safety::FeedState;
use oa_display::core::traffic::{TrafficBlockDetail, TrafficBlockPolicy, TrafficGround, MARK_ISR};
use oa_track::source_contract::ReportKind;

mod meeting_place;

/// A preset with one 3 NM volume over the synthetic area (40 to 42 N, 88 to 86 W, to 60,000 ft).
fn preset_bytes() -> Vec<u8> {
    b"OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-2000,60000,1300,300\nmax_alert_suppression_ns=none\nallow_military_group_suppression=false\nvolume=box,400000000,420000000,-880000000,-860000000,-2000,60000,5556,1000\n".to_vec()
}

fn session() -> Surveillance {
    let bytes = preset_bytes();
    let preset = oa_ca::ca_preset_parse(&bytes, "ZAU").expect("test preset parses");
    surveillance_new_with_profile_and_ca(
        test_model(),
        test_config(100.0),
        DEFAULT_SURVEILLANCE_PROFILE,
        Some((&preset, oa_sha256::sha256(&bytes))),
    )
    .expect("session on a 3 NM preset")
}

/// Aircraft `k` of the test: its address, 0.3 degree of longitude from the next.
fn address_of(k: u32) -> u32 {
    0x0030_0000 + k
}

fn report(second: i64, k: u32, kind: ReportKind, low_quality: bool) -> NormalizedEvent {
    let t = second * SECOND_NS;
    let mut event = position(
        t,
        t,
        address_of(k),
        u64::try_from(second).unwrap() * 100 + u64::from(k),
    );
    event.identity.flight_gufi = u128::from(address_of(k));
    if let EventKind::Position {
        longitude_e7,
        accuracy,
        ..
    } = &mut event.kind
    {
        *longitude_e7 += 3_000_000 * i32::try_from(k).unwrap();
        *accuracy = crate::input::PositionAccuracy {
            low_quality,
            kind,
            ..crate::input::PositionAccuracy::FIXED_10M
        };
    }
    event
}

/// A plot of aircraft `k` at `second` from radar 0, where the aircraft reports itself.
fn plot_of(k: u32, second: i64) -> crate::radar_input::RadarReport {
    crate::radar_input::RadarReport {
        address: address_of(k),
        sensor: 0,
        time_ns: second * SECOND_NS,
        lat_e7: 410_000_000,
        lon_e7: -870_000_000 + 3_000_000 * i32::try_from(k).unwrap(),
        alt_ft: oa_track::radar::NONE_ALT,
        late: false,
    }
}

/// Runs `seconds` frames, each with a report from each `(aircraft, kind, low quality)`; returns the
/// last frame's block policies and the text the scope drew.
fn run(
    s: &mut Surveillance,
    seconds: i64,
    sources: &[(u32, ReportKind, bool)],
) -> (Vec<TrafficBlockPolicy>, Vec<String>) {
    for second in 1..=seconds {
        surveillance_begin(s, second * SECOND_NS).expect("begin");
        for &(k, kind, low) in sources {
            surveillance_event(s, &report(second, k, kind, low)).expect("position");
        }
        let mut policy = |track: &ObservedTrack, _: Option<TrackCallsignEvidence>| {
            Ok(TrafficBlockPolicy {
                address: track.address,
                detail: TrafficBlockDetail::AltitudeOnly,
                flight_callsign: None,
                ground: TrafficGround::NotReported,
                flight_plan_in_doubt: false,
                identity_claims: 0,
                assigned_ft: None,
                interim_ft: None,
                owner_unit: None,
            })
        };
        surveillance_finish_with_traffic_policy_and_track_period(
            s,
            None,
            true,
            None,
            &mut policy,
            SECOND_NS,
        )
        .expect("frame");
    }
    let text = surveillance_text_rows(s)
        .unwrap()
        .into_iter()
        .map(|row| row.text)
        .collect();
    (surveillance_published_policies(s).to_vec(), text)
}

/// The data blocks that draw the tag: a row that has `ISR` as a word of its own, which the strip's
/// `ISR n` is not.
fn tags_drawn(text: &[String]) -> usize {
    text.iter()
        .filter(|row| !row.starts_with("ISR ") && row.split(' ').any(|word| word == "ISR"))
        .count()
}

fn marked(policies: &[TrafficBlockPolicy], k: u32) -> bool {
    policies
        .iter()
        .find(|p| p.address == address_of(k))
        .is_some_and(|p| p.identity_claims & MARK_ISR != 0)
}

// Derivation: aircraft 0 reports good direct ADS-B every second for 12 s, aircraft 1 reports ones
// that fail the 91.227 bar, aircraft 2 reports ADS-R that pass it, aircraft 3 multilateration;
// all four are in the 3 NM volume at 20,000 ft. With the areas declared validated only aircraft 0
// is eligible (no radar is attached to this session); the others are held at 5 NM, carry the mark
// in their block policy and have the tag drawn on the block, and the strip counts 3.
// REQ: OA-CA-090, OA-CA-093, OA-DSP-182
#[test]
fn with_the_areas_validated_a_good_direct_adsb_track_is_eligible_and_the_others_carry_the_isr_mark()
{
    let mut s = session();
    s.separation.set_settings(SeparationSettings {
        basis: Basis::Radar,
        adsb_validated: true,
        feed_labels_non_direct: true,
    });
    let sources = [
        (0, ReportKind::Direct, false),
        (1, ReportKind::Direct, true),
        (2, ReportKind::Adsr, false),
        (3, ReportKind::Mlat, false),
    ];
    let (policies, text) = run(&mut s, 12, &sources);
    assert!(s.separation.is_eligible(address_of(0)));
    assert_eq!(s.separation.isr_tracks(), 3);
    assert!(!marked(&policies, 0));
    for k in 1..=3 {
        assert!(marked(&policies, k), "aircraft {k}");
        assert!(s.separation.is_isr(address_of(k)), "aircraft {k}");
    }
    assert_eq!(tags_drawn(&text), 3, "{text:?}");
    assert!(text.iter().any(|row| row.starts_with("ISR 3")), "{text:?}");
}

// By default ADS-B is not a basis for 3 NM: the same good reports leave every track ISR, so a
// session that does not declare the areas validated is held at 5 NM as it was.
// REQ: OA-CA-090, OA-DSP-182
#[test]
fn by_default_adsb_alone_is_not_a_basis_and_every_track_in_the_area_carries_the_mark() {
    let mut s = session();
    let (policies, text) = run(&mut s, 12, &[(0, ReportKind::Direct, false)]);
    assert_eq!(s.separation.settings(), SeparationSettings::default());
    assert!(!s.separation.is_eligible(address_of(0)));
    assert!(marked(&policies, 0));
    assert_eq!(tags_drawn(&text), 1, "{text:?}");
}

// Derivation: the same good direct reports for 12 s. ADS-B is a basis only when the host declares
// both that the areas are validated and that its feed labels every report that is not direct; a row
// with no label is read as direct, so either declaration alone leaves the track ISR.
// REQ: OA-CA-090
#[test]
fn either_declaration_alone_leaves_an_adsb_track_at_five_miles() {
    for (adsb_validated, feed_labels_non_direct) in
        [(false, false), (true, false), (false, true), (true, true)]
    {
        let mut s = session();
        s.separation.set_settings(SeparationSettings {
            basis: Basis::Radar,
            adsb_validated,
            feed_labels_non_direct,
        });
        let (policies, _) = run(&mut s, 12, &[(0, ReportKind::Direct, false)]);
        let both = adsb_validated && feed_labels_non_direct;
        assert_eq!(
            s.separation.is_eligible(address_of(0)),
            both,
            "areas {adsb_validated}, feed {feed_labels_non_direct}"
        );
        assert_eq!(marked(&policies, 0), !both);
    }
}

// The tag follows the verdict frame by frame: a track whose reports stop is eligible while its last
// report is fresh and then carries the mark, and one whose reports resume needs five more.
// REQ: OA-CA-090, OA-DSP-182
#[test]
fn the_mark_follows_the_reports_as_they_stop_and_resume() {
    let mut s = session();
    s.separation.set_settings(SeparationSettings {
        basis: Basis::Radar,
        adsb_validated: true,
        feed_labels_non_direct: true,
    });
    let a = [(0, ReportKind::Direct, false)];
    let (p, _) = run(&mut s, 8, &a);
    assert!(!marked(&p, 0));
    // Frames at 9 to 20 s with no report from it: the report of 8 s is fresh to 14 s. Aircraft 7
    // reports, so the frames go on.
    let mut seen = Vec::new();
    for second in 9..=20 {
        surveillance_begin(&mut s, second * SECOND_NS).unwrap();
        surveillance_event(&mut s, &report(second, 7, ReportKind::Direct, false)).unwrap();
        surveillance_finish(&mut s, None).unwrap();
        let (eligible, isr) = (
            s.separation.is_eligible(address_of(0)),
            s.separation.is_isr(address_of(0)),
        );
        seen.push((second, eligible, isr));
    }
    // The verdict is read for a row the frame has: at 14 s the track has its row and is eligible, at
    // 15 s it has its row and is ISR (neither would hold for a track with no row).
    let at = |second: i64| seen.iter().find(|(t, ..)| *t == second).copied().unwrap();
    assert_eq!(at(14), (14, true, false), "fresh at 6 s, with its row");
    assert_eq!(at(15), (15, false, true), "not fresh at 7 s, with its row");
    // Reports resume at 21 s: the old record is gone, so five passing reports in a row are needed.
    let mut verdicts = Vec::new();
    for second in 21..=25 {
        surveillance_begin(&mut s, second * SECOND_NS).unwrap();
        surveillance_event(&mut s, &report(second, 0, ReportKind::Direct, false)).unwrap();
        surveillance_event(&mut s, &report(second, 7, ReportKind::Direct, false)).unwrap();
        surveillance_finish(&mut s, None).unwrap();
        verdicts.push((
            s.separation.is_eligible(address_of(0)),
            s.separation.is_isr(address_of(0)),
        ));
    }
    assert_eq!(
        verdicts,
        [
            (false, true),
            (false, true),
            (false, true),
            (false, true),
            (true, false)
        ],
        "five reports after the stop"
    );
}

// Derivation: two aircraft on one address make the tracker restart or refuse the track at every
// alternation (their positions are 15 NM apart a second apart), so no report is applied cleanly
// five times in a row and the address is never eligible by ADS-B, whatever the reports claim.
// REQ: OA-CA-090
#[test]
fn two_aircraft_on_one_address_alternating_at_one_hertz_never_become_eligible() {
    let mut s = session();
    s.separation.set_settings(SeparationSettings {
        basis: Basis::Radar,
        adsb_validated: true,
        feed_labels_non_direct: true,
    });
    for second in 1..=24 {
        surveillance_begin(&mut s, second * SECOND_NS).unwrap();
        let mut event = report(second, 0, ReportKind::Direct, false);
        if let EventKind::Position {
            longitude_e7,
            altitude_ft,
            ..
        } = &mut event.kind
        {
            // The second aircraft is 0.3 degree east and 3,000 ft higher.
            if second % 2 == 0 {
                *longitude_e7 += 3_000_000;
                *altitude_ft = Some(23_000);
            }
        }
        surveillance_event(&mut s, &event).unwrap();
        surveillance_finish(&mut s, None).unwrap();
        assert!(
            !s.separation.is_eligible(address_of(0)),
            "eligible at {second} s"
        );
    }
}

// Derivation: a radar and ADS-B give the mode their evidence together. The radar (5 s scans, at the
// origin of the aircraft) makes its tracks eligible after two plots after the first, with or
// without the areas declared validated; ADS-B makes a track eligible only when declared. Aircraft
// 0 has both, 1 only the radar (its reports are multilateration), 2 only ADS-B, 3 neither.
// REQ: OA-CA-090, OA-CA-092, OA-CA-093, OA-DSP-182
#[test]
fn a_radar_and_adsb_together_make_a_track_eligible_each_by_its_own_conditions() {
    let sites = crate::radar_input::parse_sites(
        format!(
            "{}\n1\t0\tR\t41.0\t-87.0\t30.0\t5\t200\t0\t0\n",
            crate::radar_input::SITES_HEADER
        )
        .as_bytes(),
    )
    .unwrap();
    for validated in [false, true] {
        let mut s = session();
        s.separation.set_settings(SeparationSettings {
            basis: Basis::Radar,
            adsb_validated: validated,
            feed_labels_non_direct: true,
        });
        let sources = [
            (0, ReportKind::Direct, false),
            (1, ReportKind::Mlat, false),
            (2, ReportKind::Direct, false),
            (3, ReportKind::Mlat, false),
        ];
        for second in 1..=20 {
            surveillance_begin(&mut s, second * SECOND_NS).unwrap();
            // Aircraft 2 reports only ADS-B; the others' ADS-B reports are as in `sources`.
            for &(k, kind, low) in &sources {
                surveillance_event(&mut s, &report(second, k, kind, low)).unwrap();
            }
            let plots: Vec<crate::radar_input::RadarReport> = if second % 5 == 0 {
                [0, 1].iter().map(|k| plot_of(*k, second)).collect()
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
            surveillance_finish(&mut s, None).unwrap();
        }
        let eligible = |k| s.separation.is_eligible(address_of(k));
        assert!(eligible(0), "radar and ADS-B, validated {validated}");
        assert!(eligible(1), "radar only, validated {validated}");
        assert_eq!(eligible(2), validated, "ADS-B only, validated {validated}");
        assert!(!eligible(3), "neither, validated {validated}");
        assert_eq!(s.separation.isr_tracks(), if validated { 1 } else { 2 });
    }
}

// Derivation: a text row with no ACCURACY group and no KIND is the engine's UNKNOWN accuracy, which
// fails the 91.227 bar, so it is never a basis for 3 NM whatever the areas' declaration.
// REQ: OA-CA-090
#[test]
fn a_row_with_no_accuracy_is_never_a_basis_for_three_miles() {
    let mut s = session();
    s.separation.set_settings(SeparationSettings {
        basis: Basis::Radar,
        adsb_validated: true,
        feed_labels_non_direct: true,
    });
    for second in 1..=12 {
        surveillance_begin(&mut s, second * SECOND_NS).unwrap();
        let mut event = report(second, 0, ReportKind::Direct, false);
        if let EventKind::Position { accuracy, .. } = &mut event.kind {
            *accuracy = crate::input::PositionAccuracy::UNKNOWN;
        }
        surveillance_event(&mut s, &event).unwrap();
        surveillance_finish(&mut s, None).unwrap();
    }
    assert!(!s.separation.is_eligible(address_of(0)));
    assert!(s.separation.is_isr(address_of(0)));
}

/// Gives the mode one plot of aircraft 0 at `second` from a radar at the aircraft's origin that
/// turns every 12 s, so that the plot stays fresh for 24 s after the frames stop bringing one. A run
/// counts scans, so the first three plots, at 1, 13 and 25 s ([`slow_scan`]), complete it.
fn slow_radar_plot(s: &mut Surveillance, second: i64) {
    assert!(slow_scan(second));
    let sites = crate::radar_input::parse_sites(
        format!(
            "{}\n1\t0\tR\t41.0\t-87.0\t30.0\t12\t200\t0\t0\n",
            crate::radar_input::SITES_HEADER
        )
        .as_bytes(),
    )
    .unwrap();
    let plot = plot_of(0, second);
    surveillance_set_radar(
        s,
        Some(&sites),
        &[plot],
        &[crate::radar_input::SensorFeed::Up],
        &[],
        second * SECOND_NS,
    );
}

fn slow_scan(second: i64) -> bool {
    second % 12 == 1
}

// Derivation: aircraft 0 has three radar plots from a 12 s radar, so its run is complete and
// stays fresh for 24 s. It then reports 0.3 degree east of where it was: the tracker refuses the jump and after a
// few reports restarts the filter there. From that frame the track is ISR, as the runs of a track
// that begins again begin again.
// REQ: OA-CA-092
#[test]
fn a_restarted_filter_takes_the_tracks_radar_run_with_it() {
    let mut s = session();
    for second in 1..=26 {
        surveillance_begin(&mut s, second * SECOND_NS).unwrap();
        surveillance_event(&mut s, &report(second, 0, ReportKind::Direct, false)).unwrap();
        if slow_scan(second) {
            slow_radar_plot(&mut s, second);
        }
        surveillance_finish(&mut s, None).unwrap();
    }
    assert!(s.separation.is_eligible(address_of(0)));
    let resyncs = tracker_stats(s.trk()).resyncs;
    for second in 27..=38 {
        surveillance_begin(&mut s, second * SECOND_NS).unwrap();
        let mut event = report(second, 0, ReportKind::Direct, false);
        if let EventKind::Position { longitude_e7, .. } = &mut event.kind {
            *longitude_e7 += 3_000_000;
        }
        surveillance_event(&mut s, &event).unwrap();
        surveillance_finish(&mut s, None).unwrap();
        if tracker_stats(s.trk()).resyncs > resyncs {
            assert!(!s.separation.is_eligible(address_of(0)), "at {second} s");
            assert!(s.separation.is_isr(address_of(0)), "at {second} s");
            return;
        }
        assert!(
            s.separation.is_eligible(address_of(0)),
            "before the restart, at {second} s"
        );
    }
    let restarts = tracker_stats(s.trk()).resyncs;
    assert!(restarts > resyncs, "the tracker never restarted the filter");
}

// Derivation: the same radar plots, then aircraft 0 reports nothing while aircraft 7 keeps the frames
// going. The radar still plots it every 12 s, and without the fusion a plot does not feed the
// tracker: its record stays fresh to the frame in which the tracker drops the track, 60 s after its
// last report. No age takes the record in that frame, the plot being under 24 s old, so it goes with
// the track. When the aircraft returns it has no run, and it is ISR.
// REQ: OA-CA-092
#[test]
fn a_dropped_track_that_returns_does_not_keep_its_radar_run() {
    let mut s = session();
    let mut second = 1;
    let step = |s: &mut Surveillance, second: i64, aircraft: &[u32]| {
        surveillance_begin(s, second * SECOND_NS).unwrap();
        for &k in aircraft {
            surveillance_event(s, &report(second, k, ReportKind::Direct, false)).unwrap();
        }
        if slow_scan(second) {
            slow_radar_plot(s, second);
        }
        surveillance_finish(s, None).unwrap();
    };
    while second <= 26 {
        step(&mut s, second, &[0, 7]);
        second += 1;
    }
    assert!(s.separation.is_eligible(address_of(0)));
    let has_record = |s: &Surveillance| {
        s.separation
            .snapshot()
            .iter()
            .any(|(address, ..)| *address == address_of(0))
    };
    let held = |s: &Surveillance| tracker_last_update_ns(s.trk(), address_of(0)).is_some();
    let mut latest_plot = 25;
    loop {
        step(&mut s, second, &[7]);
        if !held(&s) {
            break;
        }
        if slow_scan(second) {
            latest_plot = second;
        }
        assert!(has_record(&s), "at {second} s the track has its record");
        second += 1;
        assert!(second < 120, "the tracker never dropped the track");
    }
    assert!(second - latest_plot < 24, "the record is not too old");
    assert!(!has_record(&s), "the record outlived the track");
    second += 1;
    // Its first report back starts a tentative track, which has no row; the second gives it one.
    step(&mut s, second, &[0, 7]);
    step(&mut s, second + 1, &[0, 7]);
    assert!(!s.separation.is_eligible(address_of(0)));
    assert!(s.separation.is_isr(address_of(0)));
}

// Derivation: good reports each second first make aircraft 0 eligible at some second E (five
// applied reports). A second session is given the same reports to E - 1 and at E one whose altitude
// is 10,000 ft off, which the filter refuses while it takes the position: that report does not
// count, so the track is still ISR at E, and the good report of E + 1 makes the fifth.
// REQ: OA-CA-090
#[test]
fn a_report_the_filter_did_not_take_whole_does_not_count_toward_the_adsb_run() {
    let declared = || {
        let mut s = session();
        s.separation.set_settings(SeparationSettings {
            basis: Basis::Radar,
            adsb_validated: true,
            feed_labels_non_direct: true,
        });
        s
    };
    let step = |s: &mut Surveillance, second: i64, altitude: i32| {
        surveillance_begin(s, second * SECOND_NS).unwrap();
        let mut event = report(second, 0, ReportKind::Direct, false);
        if let EventKind::Position { altitude_ft, .. } = &mut event.kind {
            *altitude_ft = Some(altitude);
        }
        surveillance_event(s, &event).unwrap();
        surveillance_finish(s, None).unwrap();
    };
    let mut clean = declared();
    let first = (1..=12)
        .find(|&second| {
            step(&mut clean, second, 20_000);
            clean.separation.is_eligible(address_of(0))
        })
        .expect("good reports make the track eligible");
    let mut s = declared();
    for second in 1..first {
        step(&mut s, second, 20_000);
    }
    let refused = tracker_stats(s.trk()).alt_rejected;
    step(&mut s, first, 30_000);
    assert!(tracker_stats(s.trk()).alt_rejected > refused);
    assert!(s.separation.is_isr(address_of(0)));
    step(&mut s, first + 1, 20_000);
    assert!(s.separation.is_eligible(address_of(0)));
}

// The built-in development settings are outside the rule by their mark, not by their numbers. A
// preset with the very same default volume (1300 m, 300 ft) and no other is guarded: an
// ineligible pair gets 5 NM. A session on the built-in settings marks no aircraft ISR and still
// reports conflict alert degraded for them.
// REQ: OA-CA-070, OA-CA-011
#[test]
fn a_preset_with_the_development_numbers_is_guarded_and_the_built_in_settings_are_not() {
    let same = b"OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-2000,60000,1300,300\nmax_alert_suppression_ns=none\nallow_military_group_suppression=false\n";
    let preset = oa_ca::ca_preset_parse(same, "ZAU").expect("test preset parses");
    let built_in = regional_ca_config(DEFAULT_SURVEILLANCE_PROFILE, None);
    let issued = regional_ca_config(DEFAULT_SURVEILLANCE_PROFILE, Some(&preset));
    assert!(built_in.development_settings && !issued.development_settings);
    for (cfg, guarded) in [(&built_in, false), (&issued, true)] {
        assert_eq!(
            (cfg.default_volume.h_m, cfg.default_volume.v_ft),
            (1300.0, 300.0)
        );
        assert_eq!(oa_ca::has_reduced_minimum(cfg), guarded);
        let (h, _) = oa_ca::pair_minima(cfg, 410_000_000, -870_000_000, Some(20_000.0), true);
        assert_eq!(h, if guarded { oa_ca::FIVE_NM_M } else { 1300.0 });
    }
    let on_preset = surveillance_new_with_profile_and_ca(
        test_model(),
        test_config(100.0),
        DEFAULT_SURVEILLANCE_PROFILE,
        Some((&preset, oa_sha256::sha256(same))),
    )
    .expect("session on the preset");
    for (mut s, isr) in [(new_surveillance(), 0), (on_preset, 1)] {
        run(&mut s, 3, &[(0, ReportKind::Direct, false)]);
        assert_eq!(s.separation.isr_tracks(), isr);
        let degraded = matches!(
            ca_state(&s, 3 * SECOND_NS),
            oa_safety::net::NetState::Degraded {
                reason: Reason::DevelopmentParameters,
                ..
            }
        );
        assert_eq!(degraded, isr == 0);
    }
}

// Derivation: a session with a radar past its north markers, a source losing reports, a
// registration notice and aircraft held at 5 NM. Each kind of feed notice keeps a line
// (OA-REG-098) and the strip still counts the ISR tracks beside them.
// REQ: OA-REG-098, OA-DSP-182
#[test]
fn a_lost_radar_a_losing_source_a_registration_notice_and_the_isr_count_are_all_drawn() {
    let mut text = format!("{}\n", crate::radar_input::SITES_HEADER);
    for (i, name) in ["A", "B"].iter().enumerate() {
        text.push_str(&format!(
            "1\t{i}\t{name}\t4{i}.50000\t-87.80000\t30.0\t5\t200\t0.000\t0.00000\n"
        ));
    }
    let mut s = session();
    surveillance_attach_radar(
        &mut s,
        &crate::radar_input::parse_sites(text.as_bytes()).unwrap(),
        [7; 32],
        crate::radar_fusion::RadarFusionOptions { registration: true },
    )
    .expect("attach radar");
    for second in 1..=60 {
        surveillance_begin(&mut s, second * SECOND_NS).unwrap();
        if second == 1 {
            s.separation.note_marker(0, SECOND_NS);
        }
        // From second 31 a report 30 s old each second, past the input's time window: the ADS-B
        // source is losing reports.
        if second > 30 {
            let mut late = report(second - 30, 2, ReportKind::Direct, true);
            late.receipt_ns = second * SECOND_NS;
            late.sequence += 1_000_000;
            surveillance_event(&mut s, &late).unwrap();
        }
        surveillance_event(&mut s, &report(second, 1, ReportKind::Direct, true)).unwrap();
        // The other feeds are live, so that their states take none of the strip's room.
        for (n, source) in [
            SourceKind::Flight,
            SourceKind::Route,
            SourceKind::Weather,
            SourceKind::Adaptation,
        ]
        .into_iter()
        .enumerate()
        {
            let t = second * SECOND_NS;
            let sequence = u64::try_from(second).unwrap() * 100 + 90 + n as u64;
            let mut event = position(t, t, 0, sequence);
            event.source = source;
            event.identity = crate::input::Identity {
                flight_gufi: 0,
                aircraft_address: 0,
            };
            event.kind = EventKind::FeedState {
                available: true,
                reason: 0,
            };
            surveillance_event(&mut s, &event).unwrap();
        }
        let radar = s.tracks.radar_mut().unwrap();
        radar.test_notices = vec![oa_display::core::safety::FeedStatus {
            name: *b"B\0\0\0\0\0\0\0",
            state: FeedState::RegistrationSuspect { events: 1 },
        }];
        surveillance_finish(&mut s, None).unwrap();
    }
    let rows: Vec<String> = surveillance_text_rows(&s)
        .unwrap()
        .into_iter()
        .map(|row| row.text)
        .collect();
    let feeds = feed_statuses_with_track_period(&s, 60 * SECOND_NS, SECOND_NS).unwrap();
    for state in [
        |state: &FeedState| matches!(state, FeedState::Lost { .. }),
        |state: &FeedState| matches!(state, FeedState::CoverageLimited),
        |state: &FeedState| matches!(state, FeedState::RegistrationSuspect { .. }),
    ] {
        assert!(feeds[5..].iter().any(|f| state(&f.state)), "{feeds:?}");
    }
    // The strip draws the lost radar first and counts the others; the ISR count is on its own
    // row and takes none of their room.
    for part in ["FEED A LOST", "MORE STATES NOT SHOWN", "ISR 1"] {
        assert!(
            rows.iter().any(|row| row.contains(part)),
            "{part}: {rows:#?}"
        );
    }
}
