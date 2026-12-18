//! The degraded states, one by one: a fault injected into a session is raised as a status of the
//! presentation frame, shown and reported by the display, and cleared when the fault ends (row
//! w5-18, OA-DIF-037 to OA-DIF-040). The faults are the ones the session can detect; the states it
//! cannot are in `docs/design/DEGRADED_STATES.md` with why.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_display_interface as dif;
use oa_display_kit_reference::{reference_display, ReferenceDisplay};
use oa_regional_session::radar_input::{parse_sites, RadarSites, SensorFeed, SITES_HEADER};
use oa_regional_session::runtime::{
    regional_accept_report, regional_clock_tick, regional_display_report,
    regional_inject_tracker_failure, regional_set_radar, regional_step, RegionalRuntime,
};
use oa_regional_session::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use oa_regional_session::scale_run::{centre_for, new_runtime, profile_for};
use oa_regional_session::{parse_event_line, NormalizedEvent};

const SEED: u64 = 20_261_217;
const SECOND_NS: i64 = 1_000_000_000;
/// The feeds besides the track feed, in the session's feed list after it: the source name of an
/// event, and the feed's place in the list.
const FEEDS: [(&str, u8); 4] = [
    ("FLIGHT", 1),
    ("ROUTE", 2),
    ("WEATHER", 3),
    ("ADAPTATION", 4),
];
/// The feed list's place of the track feed.
const TRACK: u8 = 0;

fn doc(path: &str) -> String {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::fs::read_to_string(root.join(path)).unwrap()
}

/// A session of the dense synthetic load, a display with no engine behind it, and the faults on.
struct Rig {
    runtime: RegionalRuntime,
    load: ScaleLoad,
    display: ReferenceDisplay,
    second: u32,
    /// The feeds of [`FEEDS`] that are down.
    down: [bool; 4],
    /// The track feed is down: no position is taken, and its own down event is sent.
    track_down: bool,
    /// A radar table of one site, ORDRDR, with the radar's feed state and the second of its latest
    /// north marker; none until a drill gives one.
    radar: Option<(RadarSites, SensorFeed, u32)>,
}

/// What one update gave: the frame, and what the display and the engine made of it.
struct Seen {
    frame: dif::PresentationFrame,
    report: dif::PresentationReport,
    /// The report of the display that links nothing of the engine, which must be the same.
    alone: dif::PresentationReport,
    required_not_presented: u32,
}

impl Rig {
    fn new() -> Self {
        let load = ScaleLoad::new(LoadSpec {
            seed: SEED,
            aircraft: 20,
            variant: LoadVariant::Dense,
        });
        Self {
            runtime: new_runtime(centre_for(LoadVariant::Dense), profile_for(true), false)
                .expect("runtime"),
            load,
            display: reference_display().expect("display"),
            second: 0,
            down: [false; 4],
            track_down: false,
            radar: None,
        }
    }

    fn row(&self, source: &str, seq: u64, body: &str) -> NormalizedEvent {
        let t = i64::from(self.second) * SECOND_NS;
        parse_event_line(&format!(
            "v1\t{t}\t{t}\t{seq}\t{source}\t{:032X}\t{:06X}\tZAU1\t{body}",
            0, 0
        ))
        .expect("a valid feed row")
    }

    /// One second: positions unless the track feed is down, and the state of every feed.
    fn step(&mut self) -> Seen {
        self.second += 1;
        if let Some((sites, feed, marker_s)) = &self.radar {
            let marker = Some(i64::from(*marker_s) * SECOND_NS);
            let now = i64::from(self.second) * SECOND_NS;
            regional_set_radar(&mut self.runtime, sites, &[], &[*feed], &[marker], now);
        }
        let full = self.load.batch(self.second).expect("batch");
        let mut batch = if self.track_down {
            regional_clock_tick(&full)
        } else {
            full
        };
        let base = u64::from(self.second) << 20;
        let word = |down: bool| if down { "FEED\tDOWN\t1" } else { "FEED\tUP\t1" };
        // The feed states close the batch, after the positions of the same receipt time.
        let track = self.row("SURVEILLANCE", base + 1_000_000, word(self.track_down));
        let mut events = std::mem::take(&mut batch.events);
        events.push(track);
        for (at, (source, _)) in FEEDS.iter().enumerate() {
            events.push(self.row(source, base + 1, word(self.down[at])));
        }
        batch.events = events;
        regional_step(&mut self.runtime, &batch).expect("step");
        self.observe()
    }

    fn observe(&mut self) -> Seen {
        let frame = self.runtime.presentation_frame().expect("a frame").clone();
        let bytes = self.runtime.presentation_bytes().to_vec();
        // The session's own display and report, and the engine taking the report.
        let report_bytes = regional_display_report(&mut self.runtime, 1, 5_000_000)
            .expect("a report")
            .0
            .to_vec();
        let report = dif::decode_report(&report_bytes).expect("the report reads");
        let taken = regional_accept_report(&mut self.runtime, &report_bytes).expect("taken");
        assert!(taken.on_time);
        let alone = self.display.draw(&bytes).expect("drawn").report;
        Seen {
            frame,
            report,
            alone,
            required_not_presented: taken.not_presented.iter().sum(),
        }
    }

    fn steps(&mut self, seconds: u32) -> Seen {
        let mut last = self.step();
        for _ in 1..seconds {
            last = self.step();
        }
        last
    }
}

impl Seen {
    /// The standing status of `kind` and `subject`, and its place in the frame.
    fn status(&self, kind: u8, subject: u8) -> Option<(usize, &dif::StatusRecord)> {
        self.frame
            .statuses
            .iter()
            .enumerate()
            .find(|(_, s)| s.kind == kind && s.subject == subject)
    }

    fn kind_stands(&self, kind: u8) -> bool {
        self.frame.statuses.iter().any(|s| s.kind == kind)
    }

    /// Whether both displays report the status at `place` presented.
    fn presented(&self, place: usize, kind: u8) -> bool {
        let shown = |report: &dif::PresentationReport| {
            report.items.iter().any(|i| {
                i.section == dif::ITEM_STATUS
                    && usize::from(i.index) == place
                    && i.class == kind
                    && i.outcome == dif::OUTCOME_PRESENTED
            })
        };
        shown(&self.report) && shown(&self.alone)
    }

    /// The status is raised: required, with the text and the message number of the table, a next
    /// step for the technician, shown and reported by both displays, and no required item of the
    /// frame left unshown. Gives the text.
    fn raised(&self, kind: u8, subject: u8) -> String {
        let (place, status) = self
            .status(kind, subject)
            .unwrap_or_else(|| panic!("kind {kind} subject {subject} does not stand"));
        assert_eq!(status.flags, dif::FLAG_REQUIRED);
        // The next step is the one the words state.
        assert_eq!(
            status.next_step == dif::STEP_REPORT_TO_TECHNICIAN,
            status.text.as_str().contains("REPORT TO TECHNICIAN")
        );
        assert_ne!(status.msg, 0, "{}", status.text.as_str());
        assert!(self.presented(place, kind), "{}", status.text.as_str());
        assert_eq!(self.required_not_presented, 0);
        assert_eq!(self.report.items, self.alone.items);
        status.text.as_str().to_owned()
    }
}

// REQ: OA-DIF-037, OA-DIF-040
#[test]
fn a_lost_flight_feed_is_a_loss_of_flight_data_with_the_feed_lines_words_until_it_returns() {
    let mut rig = Rig::new();
    let before = rig.steps(8);
    // Nothing of it stands while the feeds are up, and the flight feed has no status of kind 8.
    assert!(!before.kind_stands(dif::STATUS_FLIGHT_DATA_LOST));
    assert!(before.status(dif::STATUS_FEED, 1).is_none());
    assert!(!before.kind_stands(dif::STATUS_SURVEILLANCE_LOST));

    rig.down[0] = true;
    let during = rig.step();
    let text = during.raised(dif::STATUS_FLIGHT_DATA_LOST, 1);
    assert!(
        text.starts_with("FEED FLIGHT LOST - REPORT TO TECHNICIAN, AGE "),
        "{text}"
    );
    let (_, status) = during.status(dif::STATUS_FLIGHT_DATA_LOST, 1).unwrap();
    assert_eq!(
        (status.msg, status.next_step),
        (68, dif::STEP_REPORT_TO_TECHNICIAN)
    );
    // It is the one status of the loss: the feed's kind 8 is not sent beside it.
    assert!(during.status(dif::STATUS_FEED, 1).is_none());
    // Surveillance is not lost with it: the picture goes on, with its tracks.
    assert!(!during.kind_stands(dif::STATUS_SURVEILLANCE_LOST));
    assert!(!during.frame.tracks.is_empty());
    // The statuses stand in the frame's ranking.
    for (rank, s) in during.frame.statuses.iter().enumerate() {
        assert_eq!(usize::from(s.rank), rank);
    }
    // It stands as long as the feed is down.
    assert!(rig.steps(3).kind_stands(dif::STATUS_FLIGHT_DATA_LOST));

    rig.down[0] = false;
    let after = rig.step();
    assert!(!after.kind_stands(dif::STATUS_FLIGHT_DATA_LOST));
    assert!(after.status(dif::STATUS_FEED, 1).is_none());
    assert_eq!(after.required_not_presented, 0);
}

// REQ: OA-DIF-038
#[test]
fn a_flight_feed_that_has_not_sent_is_not_a_loss_of_flight_data() {
    // The flight feed's first state, before any message: the feed status of kind 8, not a loss.
    let mut rig = Rig::new();
    rig.second += 1;
    let batch = rig.load.batch(rig.second).expect("batch");
    regional_step(&mut rig.runtime, &batch).expect("step");
    let seen = rig.observe();
    assert!(!seen.kind_stands(dif::STATUS_FLIGHT_DATA_LOST));
    let text = seen.raised(dif::STATUS_FEED, 1);
    assert_eq!(text, "FEED FLIGHT NO MESSAGE SEEN - REPORT TO TECHNICIAN");
}

// REQ: OA-DIF-037, OA-DIF-040
#[test]
fn a_lost_route_weather_or_adaptation_feed_is_a_feed_status_that_names_the_feed_until_it_returns() {
    for (at, (_, subject)) in FEEDS.iter().enumerate().skip(1) {
        let mut rig = Rig::new();
        rig.steps(8);
        rig.down[at] = true;
        let during = rig.step();
        let text = during.raised(dif::STATUS_FEED, *subject);
        let name = ["FLIGHT", "ROUTE", "WEATHER", "ADAPT"][at];
        assert!(
            text.starts_with(&format!("FEED {name} LOST - REPORT TO TECHNICIAN, AGE ")),
            "{text}"
        );
        // Only the feed that failed is named, and it is not a loss of flight data.
        assert_eq!(
            during
                .frame
                .statuses
                .iter()
                .filter(|s| s.kind == dif::STATUS_FEED)
                .count(),
            1
        );
        assert!(!during.kind_stands(dif::STATUS_FLIGHT_DATA_LOST));
        rig.down[at] = false;
        let after = rig.step();
        assert!(after.status(dif::STATUS_FEED, *subject).is_none());
    }
}

// REQ: OA-DIF-037, OA-DIF-040
#[test]
fn a_lost_radar_is_a_feed_status_named_by_its_site_and_clears_when_its_markers_return() {
    let sites = parse_sites(
        format!("{SITES_HEADER}\n1\t0\tordrdr\t40.5\t-87.8\t30.0\t1\t200\t0.0\t0.0\n").as_bytes(),
    )
    .unwrap();
    let mut rig = Rig::new();
    rig.steps(8);
    let marker = rig.second + 1;
    rig.radar = Some((sites, SensorFeed::Up, marker));
    let before = rig.step();
    assert!(before.status(dif::STATUS_FEED, 5).is_none());
    // The markers stop; more than three of its 1 s scans later the radar is lost, and the
    // surveillance feed is not.
    if let Some(radar) = rig.radar.as_mut() {
        radar.1 = SensorFeed::Lost;
    }
    let during = rig.steps(5);
    let text = during.raised(dif::STATUS_FEED, 5);
    assert_eq!(text, "FEED ORDRDR LOST - REPORT TO TECHNICIAN, AGE 5.0S");
    assert!(during.status(dif::STATUS_FEED, TRACK).is_none());
    assert!(!during.kind_stands(dif::STATUS_SURVEILLANCE_LOST));
    // A radar that is only degraded (its markers still come) is not a lost feed; this row
    // publishes no status for it.
    let now = rig.second + 1;
    if let Some(radar) = rig.radar.as_mut() {
        radar.1 = SensorFeed::Degraded;
        radar.2 = now;
    }
    assert!(rig.step().status(dif::STATUS_FEED, 5).is_none());
    // Its markers return.
    let second = rig.second + 1;
    rig.radar = rig
        .radar
        .take()
        .map(|(sites, _, _)| (sites, SensorFeed::Up, second));
    let after = rig.steps(2);
    assert!(after.status(dif::STATUS_FEED, 5).is_none());
    assert_eq!(after.required_not_presented, 0);
}

// REQ: OA-DIF-037, OA-DIF-040
#[test]
fn a_lost_track_feed_is_a_feed_status_and_the_loss_of_surveillance_until_the_positions_return() {
    let mut rig = Rig::new();
    let before = rig.steps(8);
    assert!(before.status(dif::STATUS_FEED, TRACK).is_none());
    assert!(!before.kind_stands(dif::STATUS_SURVEILLANCE_LOST));

    rig.track_down = true;
    let during = rig.step();
    let text = during.raised(dif::STATUS_FEED, TRACK);
    assert!(
        text.starts_with("FEED TRACK LOST - REPORT TO TECHNICIAN, AGE "),
        "{text}"
    );
    let mode = during.raised(dif::STATUS_SURVEILLANCE_LOST, 0);
    assert_eq!(
        mode,
        "MODE FLIGHT DATA ONLY | SURVEILLANCE LOST | FUSION OFF - REPORT TO TECHNICIAN"
    );
    // The flight data goes on: it is not reported lost.
    assert!(!during.kind_stands(dif::STATUS_FLIGHT_DATA_LOST));
    // The picture is frozen once the newest update is old enough, and says so.
    let later = rig.steps(6);
    later.raised(dif::STATUS_FROZEN, 0);
    later.raised(dif::STATUS_FEED, TRACK);

    rig.track_down = false;
    let after = rig.steps(2);
    assert!(after.status(dif::STATUS_FEED, TRACK).is_none());
    assert!(!after.kind_stands(dif::STATUS_SURVEILLANCE_LOST));
    assert!(!after.kind_stands(dif::STATUS_FROZEN));
    assert_eq!(after.required_not_presented, 0);
}

// REQ: OA-DIF-037, OA-DIF-038
#[test]
fn when_the_track_feed_and_the_flight_feed_are_both_lost_the_mode_says_neither_is_in_use() {
    let mut rig = Rig::new();
    rig.steps(8);
    // The track feed alone: flight data goes on, and the mode says so.
    rig.track_down = true;
    let one = rig.step();
    assert_eq!(
        one.raised(dif::STATUS_SURVEILLANCE_LOST, 0),
        "MODE FLIGHT DATA ONLY | SURVEILLANCE LOST | FUSION OFF - REPORT TO TECHNICIAN"
    );
    // Both: the words must not claim flight data.
    rig.down[0] = true;
    let both = rig.step();
    let mode = both.raised(dif::STATUS_SURVEILLANCE_LOST, 0);
    assert_eq!(
        mode,
        "MODE NO SURVEILLANCE | NO FLIGHT DATA | FUSION OFF - REPORT TO TECHNICIAN"
    );
    assert!(!mode.contains("FLIGHT DATA ONLY"));
    both.raised(dif::STATUS_FLIGHT_DATA_LOST, 1);
    both.raised(dif::STATUS_FEED, TRACK);
    assert!(doc("docs/operations/MESSAGES.md").contains(&mode.replace('|', "\\|")));
    assert!(doc("docs/design/DEGRADED_STATES.md").contains(&mode));
    // The flight feed returns: the mode goes back to the one that is true.
    rig.down[0] = false;
    let back = rig.step();
    assert!(back
        .raised(dif::STATUS_SURVEILLANCE_LOST, 0)
        .starts_with("MODE FLIGHT DATA ONLY | SURVEILLANCE LOST"));
    rig.track_down = false;
    let clear = rig.steps(2);
    assert!(!clear.kind_stands(dif::STATUS_SURVEILLANCE_LOST));
    assert_eq!(clear.required_not_presented, 0);
}

// REQ: OA-DIF-037, OA-DIF-040
#[test]
fn a_tracker_that_fails_steps_down_to_the_raw_picture_and_the_nets_say_so_until_it_recovers() {
    let mut rig = Rig::new();
    let before = rig.steps(8);
    assert!(!before.kind_stands(dif::STATUS_RAW_FALLBACK));
    // Conflict alert is degraded by the development settings of the run, not unavailable.
    let ca = |seen: &Seen| {
        seen.status(dif::STATUS_NET, 0)
            .map(|(_, s)| s.text.as_str().to_owned())
    };
    assert!(ca(&before).unwrap().starts_with("CONFLICT ALERT DEGRADED"));

    regional_inject_tracker_failure(&mut rig.runtime, true);
    let during = rig.step();
    let notice = during.raised(dif::STATUS_RAW_FALLBACK, 0);
    assert_eq!(notice, "TRACKING FAILED - RAW POSITIONS ONLY");
    during.raised(dif::STATUS_RAW_FALLBACK, 1);
    // The nets are then unavailable, conflict alert by name.
    let text = during.raised(dif::STATUS_NET, 0);
    assert!(
        text.starts_with("CONFLICT ALERT UNAVAILABLE: MAINTENANCE - REPORT TO TECHNICIAN, AGE "),
        "{text}"
    );
    assert!(during
        .frame
        .facts
        .is_some_and(|f| f.flags & dif::FACT_RAW_PICTURE != 0));

    // The switch is off: the tracks come back once tracking has been healthy for ten frames.
    regional_inject_tracker_failure(&mut rig.runtime, false);
    let mut frames = 0;
    let after = loop {
        frames += 1;
        assert!(frames <= 20, "the raw picture does not end");
        let seen = rig.step();
        if !seen.kind_stands(dif::STATUS_RAW_FALLBACK) {
            break seen;
        }
    };
    assert!(frames >= 10, "{frames}");
    assert!(ca(&after).unwrap().starts_with("CONFLICT ALERT DEGRADED"));
    assert_eq!(after.required_not_presented, 0);
}

// REQ: OA-DIF-038
#[test]
fn the_words_of_a_degraded_status_are_the_handbooks_and_the_designs() {
    let mut rig = Rig::new();
    rig.steps(8);
    rig.down[0] = true;
    let flight = rig.step();
    let (_, status) = flight.status(dif::STATUS_FLIGHT_DATA_LOST, 1).unwrap();
    // The handbook's feed table holds the line with the name and the age as its placeholders, and
    // the message table holds it under the number the frame carries.
    let (head, _) = status.text.as_str().split_once("AGE ").unwrap();
    let template = format!("`{}AGE <age>`", head.replacen("FLIGHT", "<name>", 1));
    assert!(
        doc("docs/guide/reference/feeds.md").contains(&template),
        "{template}"
    );
    let messages = doc("docs/operations/MESSAGES.md");
    assert!(messages.contains(&format!("MSG-{:03}", status.msg)));
    // The design document states each text it publishes.
    let design = doc("docs/design/DEGRADED_STATES.md");
    assert!(design.contains("FEED FLIGHT LOST - REPORT TO TECHNICIAN, AGE <age>"));
    assert!(design.contains("FEED TRACK LOST - REPORT TO TECHNICIAN, AGE <age>"));
    assert!(design
        .contains("MODE FLIGHT DATA ONLY | SURVEILLANCE LOST | FUSION OFF - REPORT TO TECHNICIAN"));
    assert!(design.contains("TRACKING FAILED - RAW POSITIONS ONLY"));
}
