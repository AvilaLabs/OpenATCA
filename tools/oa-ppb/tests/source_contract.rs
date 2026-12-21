//! The playback reader against the source contract (OA-TRK-461, OA-TRK-462, OA-TRK-469): every
//! plot line of a radar sensor is a plot of its sensor or is counted under one named reason, the
//! lines of the ADS-B sensor likewise under the ADS-B sensor, and a radar-only report is a
//! primary return. A playback file is read whole with no clock, so the reader has no feed state
//! (the script is empty and the contract skips it). Synthetic lines written for these tests.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_ppb::reader::{read_capture, Calib, Options, ReadCounts, REFUSAL_NAMES};
use oa_ppb::row::parse_time;
use oa_ppb::run::ADSB_SENSOR;
use oa_track::source_contract::{
    conform, Admission, Bound, Cases, ContractSource, SourceCounts, SourceFeed, Verdict, NO_SENSOR,
};
use oa_track::M_PRIMARY_ONLY;
use std::io::Cursor;

const HEADER: &str = "Start Date and Time (UTC) of Plot/Playback File:   Jan 02 2024 00:00:00.\r\n\r\nSite Adapted Sensors and coordinates wrt reference point:\r\n                                     AAA:          X: 0.00 nm - Y: 0.00 nm\r\n                                     BBB:          X: -43.14 nm - Y: 3.50 nm\r\n                                     ADS:          X: 0.00 nm - Y: 0.00 nm\r\n\r\nSelected Reference Point:                          354844N - 0840035W\r\n\r\nStart Of Data\r\n\r\n";

const T: &str = "Jan 02 2024 00:00:01.250";
const T_NS: i64 = 1_704_153_601_250_000_000;

const UNKNOWN: usize = 0;
const OUTSIDE_WINDOW: usize = 1;
const SEALED: usize = 2;
const NO_RANGE: usize = 3;
const BAD_RANGE: usize = 4;
const NO_AZIMUTH: usize = 5;
const BAD_AZIMUTH: usize = 6;
const NO_ADDRESS: usize = 7;
const NO_POSITION: usize = 8;

fn line(vals: &[(usize, &str)]) -> String {
    let mut f = vec![" ".to_owned(); 80];
    for (i, v) in vals {
        f[*i] = (*v).to_owned();
    }
    f.join("\t")
}

/// A plot line of `sensor` at `t`, with the report type column.
fn plot_of(sensor: &str, t: &str, range: &str, acp: &str, report: &str) -> String {
    line(&[
        (0, t),
        (1, sensor),
        (11, range),
        (12, acp),
        (13, "10.000"),
        (14, "20.000"),
        (15, "R"),
        (20, report),
    ])
}

fn plot(sensor: &str, range: &str, acp: &str) -> String {
    plot_of(sensor, T, range, acp, "Reinforced")
}

fn ads(icao: &str, lat: &str) -> String {
    line(&[
        (0, T),
        (1, "ADS"),
        (15, "R"),
        (40, lat),
        (41, "0825248W"),
        (48, icao),
    ])
}

/// A line and the way it is read.
type In = (String, Options);

fn plain(l: String) -> In {
    (
        l,
        Options {
            ads_sensors: vec!["ADS".to_owned()],
            ..Options::default()
        },
    )
}

fn windowed(l: String, from: &str, to: &str) -> In {
    (
        l,
        Options {
            ads_sensors: vec!["ADS".to_owned()],
            from_ns: parse_time(from),
            to_ns: parse_time(to),
        },
    )
}

struct PpbSource {
    counts: SourceCounts,
}

fn make() -> PpbSource {
    PpbSource {
        counts: SourceCounts::new(REFUSAL_NAMES),
    }
}

impl ContractSource for PpbSource {
    type Input = In;

    fn names(&self) -> &'static [&'static str] {
        REFUSAL_NAMES
    }

    fn offer(&mut self, (l, opts): &In) -> Verdict {
        let mut text = HEADER.to_owned();
        text.push_str(l);
        text.push_str("\r\n");
        let cap = read_capture(&mut Cursor::new(text.into_bytes()), opts).unwrap();
        let one = cap.counts.contract_counts(&cap.ads_sites);
        assert!(one.balanced());
        self.counts.merge(&one);
        let tally = &one.sensors()[0];
        assert_eq!(tally.received, 1);
        if tally.admitted == 1 {
            let toa_ns = cap
                .plots
                .first()
                .map(|p| p.time_ns)
                .or_else(|| cap.ads.first().map(|a| a.time_ns));
            Verdict::Admitted(Admission {
                toa_ns: toa_ns.unwrap(),
                sensor: tally.sensor,
            })
        } else {
            Verdict::Refused {
                sensor: tally.sensor,
                reason: tally.refused.iter().position(|&n| n > 0).unwrap(),
            }
        }
    }

    fn counts(&self) -> SourceCounts {
        self.counts.clone()
    }

    fn feed(&self, _sensor: u16, _now_ns: i64) -> SourceFeed {
        SourceFeed::Unseen
    }
}

fn adm(sensor: u16) -> Admission {
    Admission {
        toa_ns: T_NS,
        sensor,
    }
}

fn cases(random: Vec<In>) -> Cases<In> {
    Cases {
        exact: vec![
            (plain(plot("AAA", "111.62", "1639")), adm(1)),
            (plain(plot("BBB", "50.00", "0")), adm(2)),
            (plain(ads("0xa2679a", "353248N")), adm(ADSB_SENSOR)),
        ],
        refusals: vec![
            (plain(plot("ZZZ", "50.00", "10")), UNKNOWN),
            (
                windowed(
                    plot("AAA", "50.0", "10"),
                    "Jan 02 2024 00:00:02.000",
                    "Jan 02 2024 00:00:03.000",
                ),
                OUTSIDE_WINDOW,
            ),
            (
                plain(plot_of(
                    "AAA",
                    "Nov 20 2026 12:00:00.000",
                    "50.0",
                    "10",
                    "Reinforced",
                )),
                SEALED,
            ),
            (plain(plot("AAA", " ", "10")), NO_RANGE),
            (plain(plot("AAA", "0.29", "10")), BAD_RANGE),
            (plain(plot("AAA", "50.0", " ")), NO_AZIMUTH),
            (plain(plot("AAA", "50.0", "4096")), BAD_AZIMUTH),
            (plain(ads(" ", "353248N")), NO_ADDRESS),
            (plain(ads("0xa2679a", " ")), NO_POSITION),
        ],
        random,
        bounds: vec![
            Bound {
                name: "range, nearest 0.3 NM",
                edge: plain(plot("AAA", "0.3", "10")),
                edge_admits: adm(1),
                past: plain(plot("AAA", "0.29", "10")),
                past_refuses: BAD_RANGE,
            },
            Bound {
                name: "range, furthest 324 NM",
                edge: plain(plot("AAA", "324.0", "10")),
                edge_admits: adm(1),
                past: plain(plot("AAA", "324.01", "10")),
                past_refuses: BAD_RANGE,
            },
            Bound {
                name: "azimuth, last count of 4096",
                edge: plain(plot("AAA", "50.0", "4095")),
                edge_admits: adm(1),
                past: plain(plot("AAA", "50.0", "4096")),
                past_refuses: BAD_AZIMUTH,
            },
            Bound {
                name: "azimuth, first count",
                edge: plain(plot("AAA", "50.0", "0")),
                edge_admits: adm(1),
                past: plain(plot("AAA", "50.0", "-1")),
                past_refuses: BAD_AZIMUTH,
            },
            Bound {
                name: "window, the first instant kept",
                edge: windowed(
                    plot("AAA", "50.0", "10"),
                    "Jan 02 2024 00:00:01.250",
                    "Jan 02 2024 00:00:02.000",
                ),
                edge_admits: adm(1),
                past: windowed(
                    plot("AAA", "50.0", "10"),
                    "Jan 02 2024 00:00:01.251",
                    "Jan 02 2024 00:00:02.000",
                ),
                past_refuses: OUTSIDE_WINDOW,
            },
            Bound {
                name: "window, the first instant not kept",
                edge: windowed(
                    plot("AAA", "50.0", "10"),
                    "Jan 02 2024 00:00:01.000",
                    "Jan 02 2024 00:00:01.251",
                ),
                edge_admits: adm(1),
                past: windowed(
                    plot("AAA", "50.0", "10"),
                    "Jan 02 2024 00:00:01.000",
                    "Jan 02 2024 00:00:01.250",
                ),
                past_refuses: OUTSIDE_WINDOW,
            },
        ],
        // A playback file is read whole and has no clock: no feed state of its own.
        feed: Vec::new(),
    }
}

/// A small generator, so the random lines are the same on every run.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 24
    }
}

fn random_lines(n: usize) -> Vec<In> {
    let mut g = Lcg(0xB0B0_2024);
    let sensors = ["AAA", "BBB", "ADS", "ZZZ"];
    let times = [
        T,
        "Jan 02 2024 00:00:02.000",
        "Jan 02 2024 00:00:03.500",
        "Nov 20 2026 12:00:00.000",
    ];
    (0..n)
        .map(|_| {
            let s = sensors[(g.next() % 4) as usize];
            let t = times[(g.next() % 4) as usize];
            let range = match g.next() % 5 {
                0 => " ".to_owned(),
                1 => format!("{:.2}", (g.next() % 40_000) as f64 / 100.0),
                _ => format!("{:.2}", 0.3 + (g.next() % 30_000) as f64 / 100.0),
            };
            let acp = match g.next() % 6 {
                0 => " ".to_owned(),
                1 => "4096".to_owned(),
                _ => (g.next() % 4096).to_string(),
            };
            let report =
                ["Reinforced", "Radar Only", "Beacon Only", "Non-Radar"][(g.next() % 4) as usize];
            let l = if s == "ADS" {
                let icao = if g.next() % 4 == 0 { " " } else { "0xa2679a" };
                let lat = if g.next() % 4 == 0 { " " } else { "353248N" };
                line(&[
                    (0, t),
                    (1, "ADS"),
                    (15, "R"),
                    (40, lat),
                    (41, "0825248W"),
                    (48, icao),
                ])
            } else {
                plot_of(s, t, &range, &acp, report)
            };
            if g.next() % 3 == 0 {
                windowed(l, "Jan 02 2024 00:00:01.000", "Jan 02 2024 00:00:03.000")
            } else {
                plain(l)
            }
        })
        .collect()
}

// REQ: OA-TRK-461, OA-TRK-462, OA-TRK-465
#[test]
fn the_playback_reader_keeps_the_contract_on_exact_refused_bound_and_random_lines() {
    conform(make, &cases(random_lines(4_000))).unwrap();
}

// REQ: OA-TRK-462
#[test]
fn a_reader_that_counts_a_line_under_the_wrong_sensor_fails_the_contract() {
    struct Wrong(PpbSource);
    impl ContractSource for Wrong {
        type Input = In;
        fn names(&self) -> &'static [&'static str] {
            REFUSAL_NAMES
        }
        fn offer(&mut self, i: &In) -> Verdict {
            self.0.offer(i)
        }
        fn counts(&self) -> SourceCounts {
            // Every sensor's lines counted under the first radar.
            let mut out = SourceCounts::new(REFUSAL_NAMES);
            for t in self.0.counts().sensors() {
                out.add_tally(1, t.received, t.admitted, &t.refused);
            }
            out
        }
        fn feed(&self, s: u16, n: i64) -> SourceFeed {
            self.0.feed(s, n)
        }
    }
    let err = conform(|| Wrong(make()), &cases(random_lines(200))).unwrap_err();
    assert!(matches!(err.check(), "exact" | "refusal"), "{err:?}");
}

// REQ: OA-TRK-461
#[test]
fn a_plot_line_of_a_sensor_the_header_does_not_name_is_counted_under_no_sensor() {
    let mut s = make();
    let v = s.offer(&plain(plot("ZZZ", "50.00", "10")));
    assert_eq!(
        v,
        Verdict::Refused {
            sensor: NO_SENSOR,
            reason: UNKNOWN
        }
    );
    let c: ReadCounts = {
        let mut text = HEADER.to_owned();
        text.push_str(&plot("ZZZ", "50.00", "10"));
        text.push_str("\r\n");
        read_capture(&mut Cursor::new(text.into_bytes()), &Options::default())
            .unwrap()
            .counts
    };
    assert_eq!(c.set_aside_unknown_sensor, 1);
}

// REQ: OA-TRK-469
#[test]
fn a_radar_only_report_is_a_primary_return_and_the_others_are_not() {
    for (report, primary) in [
        ("Radar Only", true),
        ("Reinforced", false),
        ("Beacon Only", false),
        ("Non-Radar", false),
    ] {
        let mut text = HEADER.to_owned();
        text.push_str(&plot_of("AAA", T, "50.0", "10", report));
        text.push_str("\r\n");
        let cap = read_capture(&mut Cursor::new(text.into_bytes()), &Options::default()).unwrap();
        assert_eq!(cap.plots.len(), 1, "{report}");
        let p = cap.plots[0].to_radar_plot(&Calib::default());
        assert_eq!(p.primary_only, primary, "{report}");
        // The sensor's own counts say the same.
        let sc = &cap.counts.per_sensor[0];
        assert_eq!(sc.radar_only, u64::from(primary), "{report}");
    }
    assert_eq!(M_PRIMARY_ONLY, 32);
}
