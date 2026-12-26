//! An adversary for the marked emergency, through the session (OA-CA-097). Simulated aircraft
//! have an identity the engine never sees: each moves on its own, and the test knows which
//! aircraft every track is from the reports it delivered and the codes of the radar plots it
//! made, and which aircraft every mark was made for. The truth is not worked out from the
//! engine's own rules: what is read of the engine is what the frame publishes and which tracks its
//! tracker holds.
//!
//! A mark on another aircraft is a failure whether or not CHECK is up. Two things the engine
//! cannot see are counted apart and reported, not failed: an address that two aircraft use while
//! one track of it lives, and another aircraft with the marked one's address or flight that says
//! its callsign too. The session ending on its own is a failure like any other.

use super::*;

use crate::input_log::{apply_input, decode_input, encode_input, LogInput};
use crate::radar_fusion::RadarFusionOptions;
use crate::radar_input::{parse_sites, RadarRow, RadarSites, SITES_HEADER};
use crate::runtime::{
    regional_attach_radar, regional_inject_fusion_drill, regional_inject_tracker_failure,
    regional_offer_radar, regional_select_automation_mode, RegionalAutomationMode,
};
use std::collections::{BTreeMap, BTreeSet};

/// Sequences over reported positions alone, and over radar with them.
static DIAG: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
const PLAIN: u64 = 6_000;
const RADAR: u64 = 1_500;
/// Sequences in which another aircraft takes a lost one's address before a mark of that one is
/// too old to go on it, as many over positions alone as with radar.
const REUSED: u64 = 500;
/// Events of one sequence.
const EVENTS: u32 = 40;
const AIRCRAFT: usize = 4;
/// The anonymous (non-ICAO) address the aircraft share.
const ANONYMOUS: u32 = (1 << 24) | 0x12_3456;
/// The callsigns an aircraft may broadcast.
const CALLS: [&str; 4] = ["UAL101", "DAL202", "N123AB", "SKW404"];
/// The callsigns a controller may mark by `EMERGENCY_FLIGHT`; the last is of no flight.
const ASKED: [&str; 3] = ["UAL101", "DAL202", "NOFP1"];
/// A key is another aircraft's alone only when the first has not reported for this long, tenths
/// of a second, so that its track is gone.
const FREE_AFTER: i64 = 750;
/// The tenths of a second between the frame's time and zero.
const TENTH_NS: i64 = 100_000_000;
const KNOT: f64 = 0.514_444;
/// Metres in a degree of latitude.
const DEG_M: f64 = 111_319.49;

struct Rng(u64);

impl Rng {
    fn next(&mut self, below: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) % below
    }

    fn index(&mut self, below: usize) -> usize {
        usize::try_from(self.next(below as u64)).unwrap()
    }
}

#[derive(Clone, Copy)]
struct Aircraft {
    /// The address its transponder reports.
    address: u32,
    call: Option<usize>,
    silent: bool,
    /// Its position reports are on (radar sessions; a plain one is `silent` instead).
    reports: bool,
    lat: f64,
    lon: f64,
    alt_ft: f64,
    /// Ground speed, metres a second, and track, radians from north.
    speed: f64,
    heading: f64,
    /// Radians a second and feet a minute.
    turn: f64,
    climb: f64,
}

impl Aircraft {
    /// A tenth of a second of flight, held inside the test's area.
    fn fly(&mut self) {
        let dt = 0.1;
        self.heading += self.turn * dt;
        let out = self.lat < 40.4 || self.lat > 41.6 || self.lon < -87.9 || self.lon > -86.1;
        if out && self.speed > 0.0 {
            self.turn = 0.0;
            self.heading = (-87.0 - self.lon).atan2(41.0 - self.lat);
        }
        self.lat += self.speed * self.heading.cos() * dt / DEG_M;
        self.lon += self.speed * self.heading.sin() * dt / (DEG_M * self.lat.to_radians().cos());
        self.alt_ft = (self.alt_ft + self.climb * dt / 60.0).clamp(18_000.0, 25_000.0);
    }

    fn place(&self) -> (i32, i32) {
        ((self.lat * 1e7) as i32, (self.lon * 1e7) as i32)
    }
}

/// What the test knows of a mark from the last frame.
#[derive(Clone, Copy)]
struct Seen {
    /// The aircraft it was made for; `None` for a flight or a name marked while on no track.
    truth: Option<usize>,
    on: Option<u32>,
    /// It has been on a track.
    had: bool,
    /// It came off a track and nobody has acknowledged that.
    owed: bool,
    callsign: [u8; 8],
    of_flight: bool,
    /// Marked by a name no flight has.
    typed: bool,
    position_ns: i64,
}

/// Whether a mark is off and unacknowledged, its changed label, and when it went on by itself.
type Notices = (bool, Option<([u8; 8], [u8; 8])>, i64);

const NO_NOTICE: Notices = (false, None, i64::MIN);

fn checked(ids: Vec<u32>) -> AlertControlRequest {
    AlertControlRequest::EmergencyChecked { ids }
}

fn passed(id: u32, callsign: [u8; 8]) -> AlertControlRequest {
    AlertControlRequest::EmergencyPassed { id, callsign }
}

/// One thing done to the session, as a restart does it again.
enum Op {
    Log(u8, Vec<u8>),
    Fail(bool),
    Drill(u32),
    Mode(RegionalAutomationMode),
}

struct World {
    f: Fixture,
    radar: Option<RadarSites>,
    /// Tenths of a second.
    now: i64,
    sequence: u64,
    aircraft: [Aircraft; AIRCRAFT],
    /// The aircraft each track key is.
    owner: BTreeMap<u32, usize>,
    /// When each address was last delivered.
    fed: BTreeMap<u32, i64>,
    /// The callsign last delivered under each address.
    said: BTreeMap<u32, Option<usize>>,
    /// The aircraft that have used a key while one track of it lived.
    shared: BTreeMap<u32, BTreeSet<usize>>,
    /// The flights each mark has been of, and the keys it has been on.
    of: BTreeMap<u32, BTreeSet<u128>>,
    keys: BTreeMap<u32, BTreeSet<u32>>,
    /// What a controller clears of each mark as it stands, and since which frame.
    noticed: BTreeMap<u32, (Notices, i64)>,
    /// The voice passes of the last frame: mark and flight.
    due: BTreeSet<(u32, u128)>,
    /// The marks checked and passed by an entry since the last frame.
    cleared: BTreeSet<u32>,
    passed: BTreeSet<u32>,
    /// The address of each flight's row.
    flights: [u32; 2],
    marks: BTreeMap<u32, Seen>,
    /// The mark entered and not yet in a frame.
    entered: Option<Seen>,
    data_only: bool,
    /// An aircraft that is gone leaves its address to another.
    reused: bool,
    feed_down: bool,
    radar_down: bool,
    raw: bool,
    ops: Vec<Op>,
    /// Faults the engine cannot see the cause of: the frames of an address two aircraft use, and
    /// the marks that went on another aircraft that says the same callsign.
    limits: (u64, u64),
    /// The marks that wait for a report, and since which frame; how many waited, and the longest.
    waiting: BTreeMap<u32, i64>,
    waits: (u64, i64),
    faults: Vec<(&'static str, String)>,
    diag_named: BTreeMap<u32, String>,
    history: Vec<String>,
}

fn position(i: usize) -> (f64, f64) {
    (41.0, -87.3 + 0.1 * i as f64)
}

fn home(i: usize) -> u32 {
    0x00ac_0000 + u32::try_from(i).unwrap()
}

fn code(i: usize) -> u16 {
    0o1201 + u16::try_from(i).unwrap()
}

fn two_sites() -> RadarSites {
    let text = format!(
        "{SITES_HEADER}\n1\t0\tA\t40.50000\t-87.80000\t30.0\t5\t200\t0.000\t0.00000\n1\t1\tB\t41.50000\t-86.20000\t30.0\t5\t200\t0.000\t0.00000\n"
    );
    parse_sites(text.as_bytes()).unwrap()
}

/// One CAT048 row of the site `site` seeing aircraft `i` at `t_ns`.
fn plot_row(sites: &RadarSites, site: usize, i: usize, a: &Aircraft, t_ns: i64) -> RadarRow {
    use oa_asterix::cat048::{Cat048, FlightLevel048, Polar, Trd048};
    use oa_asterix::{encode_block, ms_to_time128, Block, Mode3a, SourceId};
    let list = sites.fusion_sites();
    let geometry = oa_track::radar::radar_geom(&list[site]);
    let (range_m, az) = oa_track::radar::polar_of(&geometry, a.lat, a.lon, a.alt_ft * 0.3048);
    let row = &sites.rows()[site];
    let rec = Cat048 {
        source: SourceId {
            sac: row.sac,
            sic: row.sic,
        },
        time_of_day: Some(ms_to_time128(u32::try_from(t_ns / 1_000_000).unwrap())),
        descriptor: Some(Trd048 {
            typ: 2,
            simulated: true,
            ..Trd048::default()
        }),
        polar: Some(Polar {
            rho: (range_m / 7.234375).round() as u16,
            theta: ((az / 360.0 * 65_536.0).round() as u32 % 65_536) as u16,
        }),
        mode3a: Some(Mode3a {
            code: code(i),
            garbled: false,
            ..Mode3a::default()
        }),
        flight_level: Some(FlightLevel048 {
            not_validated: false,
            garbled: false,
            raw: (a.alt_ft / 25.0).round() as i16,
        }),
        ..Cat048::default()
    };
    RadarRow {
        receipt_ns: t_ns,
        sac: row.sac,
        sic: row.sic,
        block: encode_block(&Block::Cat048(vec![rec])).unwrap(),
    }
}

fn wide_runtime() -> RegionalRuntime {
    let mut profile = DEFAULT_REGIONAL_RUN_PROFILE;
    profile.surveillance.max_tracks = 16;
    profile.surveillance.max_candidate_pairs = 120;
    profile.surveillance.max_open_alerts = 16;
    profile.surveillance.render_scope = false;
    profile.max_flights = 6;
    let model = synthetic_model().expect("public synthetic adaptation");
    let snapshot = oa_airspace::core::snapshot::encode(&model).expect("encode synthetic model");
    let cfg = SurveillanceConfig {
        centre_lat_e7: 410_000_000,
        centre_lon_e7: -870_000_000,
        range_nm: 90.0,
    };
    regional_new_with_ca_preset_and_profile_for_test(
        model,
        oa_sha256::sha256(&snapshot),
        *b"ZAU1",
        cfg,
        profile,
        PRESET.as_bytes(),
    )
    .expect("sixteen-track runtime")
}

/// A new session, with its audit chain and, with `radar`, two radars.
fn built(radar: bool) -> (Fixture, Option<RadarSites>) {
    let mut f = fixture();
    f.runtime = wide_runtime();
    regional_set_entry_audit(
        &mut f.runtime,
        AlertControlAudit {
            audit_log: f.audit.audit_log.clone(),
            checkpoint: f.audit.checkpoint,
            registry: oa_audit_core::parse_principal_registry(UNITS_REGISTRY)
                .expect("synthetic principal registry"),
        },
    );
    let radar = radar.then(|| {
        let sites = two_sites();
        regional_attach_radar(
            &mut f.runtime,
            &sites,
            [0x5A; 32],
            RadarFusionOptions::new(false),
        )
        .expect("radar fusion");
        sites
    });
    (f, radar)
}

/// The input as the log keeps it and a replay reads it.
fn logged(input: &LogInput) -> Op {
    let (kind, body) = encode_input(input).expect("the input is logged");
    Op::Log(kind, body)
}

impl World {
    fn new(radar: bool) -> Self {
        let (f, radar) = built(radar);
        let aircraft = core::array::from_fn(|i| Aircraft {
            address: home(i),
            call: (i < 2).then_some(i),
            silent: false,
            reports: radar.is_none() || i < 2,
            lat: position(i).0,
            lon: position(i).1,
            alt_ft: 20_000.0 + 1_000.0 * i as f64,
            speed: 0.0,
            heading: 0.0,
            turn: 0.0,
            climb: 0.0,
        });
        Self {
            f,
            radar,
            now: 0,
            sequence: 0,
            aircraft,
            owner: BTreeMap::new(),
            fed: BTreeMap::new(),
            said: BTreeMap::new(),
            shared: BTreeMap::new(),
            of: BTreeMap::new(),
            keys: BTreeMap::new(),
            noticed: BTreeMap::new(),
            due: BTreeSet::new(),
            cleared: BTreeSet::new(),
            passed: BTreeSet::new(),
            flights: [home(0), home(2)],
            marks: BTreeMap::new(),
            entered: None,
            data_only: false,
            reused: false,
            feed_down: false,
            radar_down: false,
            raw: false,
            ops: Vec::new(),
            limits: (0, 0),
            waiting: BTreeMap::new(),
            waits: (0, 0),
            faults: Vec::new(),
            diag_named: BTreeMap::new(),
            history: Vec::new(),
        }
    }

    fn line(&mut self, source: &str, flight: u128, address: u32, body: &str) -> NormalizedEvent {
        self.sequence += 1;
        let t = self.now * TENTH_NS;
        oa_regional_input::test_texts::parse(&format!(
            "v1\t{t}\t{t}\t{}\t{source}\t{flight:032X}\t{address:06X}\tZAU1\t{body}",
            self.sequence
        ))
        .expect("valid row")
    }

    /// The position reports of the moment `t_ns`, received in the frame of `receipt_ns`.
    fn reports(&mut self, t_ns: i64, receipt_ns: i64, events: &mut Vec<NormalizedEvent>) {
        for i in 0..AIRCRAFT {
            let a = self.aircraft[i];
            if a.silent || !a.reports || self.feed_down {
                continue;
            }
            self.sequence += 1;
            let mut e = report(&self.f.runtime, t_ns, 0, self.sequence);
            (e.receipt_ns, e.input_receipt_ns) = (receipt_ns, receipt_ns);
            e.identity.aircraft_address = a.address;
            if let EventKind::Position {
                latitude_e7,
                longitude_e7,
                altitude_ft,
                east_mmps,
                north_mmps,
                vertical_rate_fpm,
                track_callsign,
                squawk,
                ..
            } = &mut e.kind
            {
                (*latitude_e7, *longitude_e7) = a.place();
                *altitude_ft = Some(a.alt_ft as i32);
                *east_mmps = (a.speed * a.heading.sin() * 1000.0) as i32;
                *north_mmps = (a.speed * a.heading.cos() * 1000.0) as i32;
                *vertical_rate_fpm = Some(a.climb as i32);
                *track_callsign = a.call.map(|c| named(CALLS[c]));
                *squawk = self.radar.is_some().then(|| code(i));
            }
            events.push(e);
            let recent = self
                .fed
                .get(&a.address)
                .is_some_and(|&at| self.now - at <= FREE_AFTER);
            if let Some(&o) = self.owner.get(&a.address).filter(|&&o| recent && o != i) {
                self.shared.entry(a.address).or_default().extend([o, i]);
            }
            self.owner.insert(a.address, i);
            self.fed.insert(a.address, self.now);
            self.said.insert(a.address, a.call);
            if let Some(c) = a.call {
                if DIAG.load(Ordering::Relaxed) != 0 && self.said.len() < 64 {
                    let at = format!(
                        "named {:08X} by aircraft {i} call {} at {}",
                        a.address, CALLS[c], self.now
                    );
                    self.diag_named.insert(a.address, at);
                }
            }
        }
    }

    /// `dt` seconds pass and the frame of the last is made; with `half`, each aircraft also
    /// reported half a second before it.
    fn frame(&mut self, dt: i64, half: bool, rows: &[(u128, u32, String)], moved: Option<u32>) {
        let dt = dt * 10;
        let end = (self.now + dt) * TENTH_NS;
        let mut plots = Vec::new();
        let mut events = Vec::new();
        for tenth in self.now + 1..=self.now + dt {
            for a in &mut self.aircraft {
                a.fly();
            }
            // Radar A scans at 1, 6, 11 s and so on, B at 3.5, 8.5 s and so on.
            for (site, phase) in [(0, 10), (1, 35)] {
                let Some(sites) = self.radar.as_ref().filter(|_| !self.radar_down) else {
                    continue;
                };
                if tenth % 50 == phase % 50 {
                    for (i, a) in self.aircraft.iter().enumerate() {
                        if !a.silent {
                            plots.push(plot_row(sites, site, i, a, tenth * TENTH_NS));
                        }
                    }
                }
            }
            if half && tenth == self.now + dt - 5 {
                self.reports(tenth * TENTH_NS, end, &mut events);
            }
        }
        self.now += dt;
        let t = end;
        self.reports(t, t, &mut events);
        for (flight, address, body) in rows {
            let e = self.line("FLIGHT", *flight, *address, body);
            events.push(e);
        }
        if self.now > 40 {
            for (at, gufi) in [1_u128, 2].into_iter().enumerate() {
                let e = self.line("FLIGHT", gufi, self.flights[at], "FLIGHT\tLIVE");
                events.push(e);
            }
        }
        if self.feed_down {
            let e = self.line("SURVEILLANCE", 0, 0, "FEED\tDOWN\t1");
            events.push(e);
        }
        if !plots.is_empty() {
            self.ops.push(logged(&LogInput::Radar(plots.clone())));
            regional_offer_radar(&mut self.f.runtime, &plots).expect("radar rows");
        }
        let batch = ReceiptBatch {
            route_text: oa_regional_input::test_texts::all(),
            receipt_ns: t,
            source_clock_regressions: 0,
            events,
        };
        let step = LogInput::Step {
            batch: batch.clone(),
            stamp: crate::entry_audit::Stamp::default(),
        };
        self.ops.push(logged(&step));
        if let Err(error) = regional_step(&mut self.f.runtime, &batch) {
            panic!(
                "the session ended: {error}, after:\n  {}",
                self.history.join("\n  ")
            );
        }
        self.check(moved);
    }

    /// `seconds` pass and the frame of the last is made.
    fn tick(&mut self, seconds: i64, rows: &[(u128, u32, String)], moved: Option<u32>) {
        self.frame(seconds, false, rows, moved);
    }

    fn fail(&mut self, on: bool) {
        self.raw = on;
        self.ops.push(Op::Fail(on));
        regional_inject_tracker_failure(&mut self.f.runtime, on);
    }

    fn drill(&mut self, every: u32) {
        self.ops.push(Op::Drill(every));
        regional_inject_fusion_drill(&mut self.f.runtime, every);
    }

    fn mode(&mut self, mode: RegionalAutomationMode) {
        self.ops.push(Op::Mode(mode));
        regional_select_automation_mode(&mut self.f.runtime, mode).expect("mode");
    }

    /// The session is stopped and built again from what was logged: its marks are the same.
    fn restart(&mut self) {
        let (mut f, _) = built(self.radar.is_some());
        for op in &self.ops {
            match op {
                Op::Log(kind, body) => {
                    let input = decode_input(*kind, body).expect("the log is read");
                    apply_input(&mut f.runtime, &input);
                }
                Op::Fail(on) => regional_inject_tracker_failure(&mut f.runtime, *on),
                Op::Drill(every) => regional_inject_fusion_drill(&mut f.runtime, *every),
                Op::Mode(mode) => {
                    regional_select_automation_mode(&mut f.runtime, *mode).expect("mode");
                }
            }
        }
        let live = crate::surveillance::surveillance_emergency_marks(&self.f.runtime.surveillance);
        let again = crate::surveillance::surveillance_emergency_marks(&f.runtime.surveillance);
        if live != again {
            let detail = format!("live {live:?}\n  restarted {again:?}");
            self.fault("a restart from the log changes the marks", 0);
            self.note("a restart from the log changes the marks", &detail);
        }
        self.f = f;
    }

    /// The tracks the session's tracker holds.
    fn held_keys(&self) -> Vec<u32> {
        crate::runtime::regional_track_keys(&self.f.runtime)
    }

    /// Reads the frame against the truth.
    fn check(&mut self, moved: Option<u32>) {
        use oa_display_interface as dif;
        let frame = self
            .f
            .runtime
            .presentation_frame()
            .expect("a frame")
            .clone();
        let held = self.held_keys();
        self.shared.retain(|k, _| held.contains(k));
        // A radar track is the aircraft whose code it carries.
        for track in &frame.tracks {
            let by_code = (0..AIRCRAFT).find(|&i| code(i) == track.beacon_code);
            if let (Some(i), true) = (by_code, track.key >= oa_track_core::RADAR_KEY_BASE) {
                self.owner.insert(track.key, i);
            }
        }
        let checks: Vec<(u32, String)> = frame
            .statuses
            .iter()
            .filter(|s| s.kind == dif::STATUS_EMERGENCY_CHECK)
            .map(|s| (u32::from(s.subject), s.text.as_str().to_owned()))
            .collect();
        let ids: Vec<u32> = frame.emergencies.iter().map(|r| r.id).collect();
        let gone: Vec<u32> = self
            .marks
            .keys()
            .copied()
            .filter(|id| !ids.contains(id))
            .collect();
        for id in gone {
            self.fault("a mark is gone without an end", id);
            self.marks.remove(&id);
        }
        for record in &frame.emergencies {
            let id = record.id;
            if !self.marks.contains_key(&id) {
                if let Some(mut entered) = self.entered.take() {
                    entered.callsign = record.callsign;
                    entered.position_ns = record.position_ns;
                    self.history.push(format!(
                        "E{id} is aircraft {:?} on {:08X?}",
                        entered.truth, entered.on
                    ));
                    // It was on it from the entry, whether or not the track lived to the frame.
                    self.keys.entry(id).or_default().extend(entered.on);
                    self.marks.insert(id, entered);
                }
            }
            let Some(mut seen) = self.marks.get(&id).copied() else {
                continue;
            };
            let on = (record.flags & dif::EMERGENCY_ON_TRACK != 0).then_some(record.key);
            seen.of_flight = record.flags & dif::EMERGENCY_OF_FLIGHT != 0;
            if seen.of_flight {
                seen.typed = false;
                let gufi = u128::from_be_bytes(record.gufi);
                self.of.entry(id).or_default().insert(gufi);
            }
            let by_controller = moved == Some(id);
            if on.is_none()
                && record.found_ns == i64::MIN
                && record.flags & dif::EMERGENCY_WAITS != 0
            {
                let since = *self.waiting.entry(id).or_insert_with(|| {
                    self.waits.0 += 1;
                    self.now
                });
                self.waits.1 = self.waits.1.max(self.now - since);
            } else {
                self.waiting.remove(&id);
            }
            let mine: Vec<&str> = checks
                .iter()
                .filter(|(subject, _)| *subject == id)
                .map(|(_, text)| text.as_str())
                .collect();
            // The line of this change: another label, or gone on a track by itself.
            let check = mine.iter().any(|t| {
                ["NOW ", "FOUND AGAIN", " ON TRACK"]
                    .iter()
                    .any(|w| t.contains(w))
            });
            let moved_to = mine
                .iter()
                .any(|t| ["FOUND AGAIN", " ON TRACK"].iter().any(|w| t.contains(w)));
            // What the mark's own line says must be so.
            let says = |words: &str| mine.iter().any(|t| t.contains(words));
            if on.is_none() && (says("FOUND AGAIN") || says(" ON TRACK")) {
                self.fault("says it is on a track and it is on none", id);
            }
            if on.is_none() && record.found_ns != i64::MIN {
                self.fault("found on a track and it is on none", id);
            }
            if says("FOUND AGAIN") && !seen.had {
                self.fault("says found again of a mark that never had a track", id);
            }
            if let Some(k) = on {
                if !held.contains(&k) {
                    self.fault("on a track the tracker does not hold", id);
                }
                let owner = self.owner.get(&k).copied();
                self.keys.entry(id).or_default().insert(k);
                if seen.on.is_none() && !by_controller && owner != seen.truth {
                    let seed = DIAG.load(Ordering::Relaxed);
                    if seed != 0 {
                        let held = crate::surveillance::surveillance_held_callsign(
                            &self.f.runtime.surveillance,
                            k,
                        );
                        println!(
                            "DIAG {seed} went-on E{id} now {} key {k:08X} owner {owner:?} truth {:?} said {:?} engine-held {:?} mark {:?} owner-says {:?} truth-says {:?} truth-silent {:?} shared {:?} last-{:?}",
                            self.now,
                            seen.truth,
                            self.said.get(&k),
                            held.map(|h| String::from_utf8(name_of(h))),
                            String::from_utf8(name_of(seen.callsign)),
                            owner.map(|o| self.aircraft[o].call.map(|c| CALLS[c])),
                            seen.truth.map(|o| self.aircraft[o].call.map(|c| CALLS[c])),
                            seen.truth.map(|o| self.aircraft[o].silent),
                            self.shared.get(&k),
                            self.diag_named.get(&k),
                        );
                    }
                }
                if seen.on.is_none() && !by_controller {
                    self.went_on(&seen, record, k, moved_to);
                    if owner != seen.truth && self.says_the_same(&seen, k) {
                        // Nothing the engine is given tells the two apart: it is that one's now.
                        self.limits.1 += u64::from(seen.truth.is_some());
                        seen.truth = owner;
                    }
                    seen.truth = seen.truth.or(owner);
                }
                if let (Some(truth), Some(owner)) = (seen.truth, owner) {
                    if owner != truth {
                        let what = if check {
                            "on an aircraft that is not its own, with CHECK"
                        } else {
                            "on an aircraft that is not its own, with no CHECK"
                        };
                        self.astray(what, id, k, (truth, owner));
                    }
                }
                seen.had = true;
                seen.owed = false;
            } else {
                if record.key != 0 && !held.contains(&record.key) {
                    self.fault("may be a track the tracker does not hold", id);
                }
                if seen.on.is_some() {
                    seen.owed = true;
                }
            }
            if let Some(k) = seen.on {
                if held.contains(&k) && on != Some(k) && !by_controller {
                    self.fault("came off a track the tracker still holds", id);
                    let detail = format!("was on {k:08X}, now {on:08X?}, raw {}", self.raw);
                    self.note("came off a track the tracker still holds", &detail);
                }
            }
            if on.is_none() && DIAG.load(Ordering::Relaxed) == 5082 {
                let tracks: Vec<String> = held
                    .iter()
                    .map(|&k| {
                        let name = crate::surveillance::surveillance_held_callsign(
                            &self.f.runtime.surveillance,
                            k,
                        );
                        format!(
                            "{k:08X}: owner {:?} held {:?} said {:?}",
                            self.owner.get(&k),
                            name.map(|h| String::from_utf8(name_of(h))),
                            self.said.get(&k),
                        )
                    })
                    .collect();
                println!(
                    "DIAG wait E{id} now {} waits {} truth {:?} mark {:?} of_flight {} may-be {:08X} history {} | {}",
                    self.now,
                    record.flags & dif::EMERGENCY_WAITS != 0,
                    seen.truth,
                    String::from_utf8(name_of(record.callsign)),
                    seen.of_flight,
                    record.key,
                    self.history.len(),
                    tracks.join("; "),
                );
            }
            seen.on = on;
            seen.callsign = record.callsign;
            self.notices_stand(record, seen.owed, by_controller);
            seen.position_ns = record.position_ns;
            self.marks.insert(id, seen);
        }
        self.owed_is_told(&checks);
        self.page_is_true();
        self.passes_are_true(&frame);
        self.same_is_true(&frame, &checks);
        self.entered = None;
        self.cleared.clear();
        self.passed.clear();
    }

    /// A change of label, and that a mark went on by itself, go only by an entry that names the
    /// mark, a move, or its coming off.
    fn notices_stand(
        &mut self,
        record: &oa_display_interface::EmergencyRecord,
        owed: bool,
        moved: bool,
    ) {
        let id = record.id;
        let changed = record.flags & oa_display_interface::EMERGENCY_LABEL_CHANGED != 0;
        let now = (
            owed,
            changed.then_some((record.was, record.callsign)),
            record.found_ns,
        );
        let (before, since) = self.noticed.get(&id).copied().unwrap_or((NO_NOTICE, 0));
        if !moved && !self.cleared.contains(&id) {
            if before.1.is_some() && now.1.is_none() {
                self.fault("a change of label is cleared unread", id);
            }
            if before.2 != i64::MIN && now.2 == i64::MIN && !now.0 {
                self.fault("that a mark went on a track is cleared unread", id);
            }
        }
        let since = if now == before { since } else { self.now };
        self.noticed.insert(id, (now, since));
    }

    /// Each voice pass names a flight of the mark that is away, and stands while that flight is,
    /// until the pass is entered.
    fn passes_are_true(&mut self, frame: &oa_display_interface::PresentationFrame) {
        use oa_display_interface as dif;
        let away = |gufi: u128| {
            let flight = frame
                .flights
                .iter()
                .find(|f| u128::from_be_bytes(f.gufi) == gufi)?;
            let offered = matches!(
                flight.handoff_state,
                oa_flight::HO_OFFERED | oa_flight::HO_ACCEPTED
            ) && flight.handoff_to == named("ZKC");
            Some((offered || flight.owner == named("ZKC"), flight.callsign))
        };
        let mut said = BTreeSet::new();
        for status in &frame.statuses {
            if status.kind != dif::STATUS_EMERGENCY_NOT_PASSED {
                continue;
            }
            let id = u32::from(status.subject);
            let mut words = status.text.as_str().split(' ').skip(2);
            let name = words.next().unwrap_or("");
            let flights = self.of.get(&id).cloned().unwrap_or_default();
            let right: Vec<u128> = flights
                .iter()
                .copied()
                .filter(|&g| {
                    away(g).is_none_or(|(gone, call)| gone && name_of(call) == name.as_bytes())
                })
                .collect();
            if right.is_empty() {
                self.fault("a voice pass names a flight that is not to be passed", id);
                let detail = format!("{} of {flights:?}", status.text.as_str());
                self.note(
                    "a voice pass names a flight that is not to be passed",
                    &detail,
                );
            }
            said.extend(right.into_iter().map(|g| (id, g)));
        }
        let lost: Vec<u32> = self
            .due
            .iter()
            .filter(|&&(id, gufi)| {
                self.marks.contains_key(&id)
                    && !self.passed.contains(&id)
                    && away(gufi).is_some_and(|(gone, _)| gone)
                    && !said.contains(&(id, gufi))
            })
            .map(|&(id, _)| id)
            .collect();
        for id in lost {
            self.fault("a voice pass still due is no longer said", id);
        }
        self.due = said;
    }

    /// Two marks of one name, flight or track say so unless a line says something newer, and what
    /// is said to be the same is.
    fn same_is_true(
        &mut self,
        frame: &oa_display_interface::PresentationFrame,
        checks: &[(u32, String)],
    ) {
        use oa_display_interface as dif;
        let records = &frame.emergencies;
        let of_flight = |r: &dif::EmergencyRecord| r.flags & dif::EMERGENCY_OF_FLIGHT != 0;
        let on = |r: &dif::EmergencyRecord| r.flags & dif::EMERGENCY_ON_TRACK != 0;
        let mut wrong = Vec::new();
        for a in records {
            let line = checks.iter().find(|(id, _)| *id == a.id).map(|(_, t)| t);
            let alike = records.iter().any(|b| {
                b.id != a.id
                    && ((a.callsign != [0; 8] && a.callsign == b.callsign)
                        || (of_flight(a) && of_flight(b) && a.gufi == b.gufi)
                        || (on(a) && on(b) && a.key == b.key))
            });
            let quiet = self.noticed.get(&a.id).is_none_or(|(n, _)| *n == NO_NOTICE);
            if alike && quiet && !line.is_some_and(|t| t.contains(" SAME ")) {
                wrong.push(("two marks that are alike do not say so", a.id));
            }
            let Some((head, rest)) = line.and_then(|t| t.split_once(" SAME ")) else {
                continue;
            };
            let other = rest
                .split([' ', ':'])
                .find_map(|w| w.strip_prefix('E')?.parse::<u32>().ok());
            let other = other.and_then(|id| records.iter().find(|r| r.id == id));
            let true_of = other.is_some_and(|b| {
                if rest.starts_with("NAME") {
                    a.callsign == b.callsign
                } else {
                    let truth = |id| self.marks.get(&id).and_then(|s| s.truth);
                    let shared = self
                        .keys
                        .get(&a.id)
                        .is_some_and(|k| self.keys.get(&b.id).is_some_and(|l| !k.is_disjoint(l)));
                    (of_flight(a) && of_flight(b) && a.gufi == b.gufi)
                        || (truth(a.id).is_some() && truth(a.id) == truth(b.id))
                        || shared
                }
            });
            if !true_of {
                let what = "a line says two marks are the same and they are not";
                self.history
                    .push(format!("{head} SAME {rest}, of {records:?}"));
                wrong.push((what, a.id));
            }
        }
        for (what, id) in wrong {
            self.fault(what, id);
        }
    }

    /// Every mark that came off and was not acknowledged is told: one by its number and more
    /// by their count, in one line.
    fn owed_is_told(&mut self, checks: &[(u32, String)]) {
        let owed: Vec<u32> = self
            .marks
            .iter()
            .filter(|(_, s)| s.owed)
            .map(|(id, _)| *id)
            .collect();
        let off: Vec<&str> = checks
            .iter()
            .map(|(_, text)| text.as_str())
            .filter(|text| text.contains("OFF TRACK"))
            .collect();
        // Every mark owed is named in such a line, no other is, and more than one is counted.
        let numbers: BTreeSet<u32> = off
            .iter()
            .flat_map(|text| text.split([' ', ':', ',']))
            .filter_map(|w| w.strip_prefix('E')?.parse().ok())
            .collect();
        let count = format!("{} OFF TRACK", owed.len());
        let told = numbers == owed.iter().copied().collect()
            && (owed.len() < 2 || off.iter().any(|text| text.starts_with(&count)));
        if !told {
            let what = "a mark that came off is not told, or one that did not is";
            self.fault(what, owed.first().copied().unwrap_or(0));
            self.note(what, &format!("owed {owed:?}, told {off:?}"));
        }
    }

    /// The console's list says NO TRACK of exactly the marks that are on none.
    fn page_is_true(&mut self) {
        let mut pages = String::new();
        for page in 1..=4 {
            pages += &crate::runtime::regional_emergency_page(&self.f.runtime, page);
        }
        let wrong: Vec<u32> = self
            .marks
            .iter()
            .filter(|(id, seen)| {
                let entry = pages
                    .split_once(&format!(" E{id} "))
                    .map(|(_, rest)| rest.split(';').next().unwrap_or(""));
                entry.is_none_or(|e| e.contains("NO TRACK") == seen.on.is_some())
            })
            .map(|(id, _)| *id)
            .collect();
        for id in wrong {
            self.fault(
                "the console list says the wrong thing of a mark's track",
                id,
            );
        }
    }

    /// A mark that went on the track `k` by itself.
    fn went_on(
        &mut self,
        seen: &Seen,
        record: &oa_display_interface::EmergencyRecord,
        k: u32,
        check: bool,
    ) {
        let id = record.id;
        if !check {
            self.fault("went on a track with no CHECK", id);
        }
        if seen.typed {
            self.fault("a typed name went on a track by itself", id);
        }
        if k & (1 << 24) != 0 && k < oa_track_core::RADAR_KEY_BASE && !seen.of_flight {
            self.fault("found again by an anonymous address", id);
        }
        if seen.had && self.now * TENTH_NS - seen.position_ns > 300 * S {
            self.fault("found again after five minutes", id);
        }
    }

    /// Whether the track `k` was last given the callsign the mark had when it was lost.
    fn says_the_same(&self, seen: &Seen, k: u32) -> bool {
        let said = self.said.get(&k).copied().flatten();
        said.is_some_and(|c| {
            seen.callsign != [0; 8] && name_of(seen.callsign) == CALLS[c].as_bytes()
        })
    }

    /// A mark seen on another aircraft: a fault, unless two aircraft used the track's address.
    fn astray(&mut self, what: &'static str, id: u32, k: u32, pair: (usize, usize)) {
        // Excused only between the aircraft that share that key, or for a radar track between
        // two that share an address now.
        let (truth, owner) = pair;
        let excused = self.shared.iter().any(|(&shared, users)| {
            (shared == k || k >= oa_track_core::RADAR_KEY_BASE)
                && users.contains(&truth)
                && users.contains(&owner)
        });
        if excused {
            self.limits.0 += 1;
        } else {
            self.fault(what, id);
        }
    }

    fn fault(&mut self, what: &'static str, id: u32) {
        if self.faults.iter().all(|(w, _)| *w != what) {
            let at = format!(
                "E{id} at {} tenths after:\n  {}",
                self.now,
                self.history.join("\n  ")
            );
            self.faults.push((what, at));
        }
    }

    /// Adds what the engine showed to the first fault of the kind `what`.
    fn note(&mut self, what: &str, detail: &str) {
        if let Some((_, at)) = self
            .faults
            .iter_mut()
            .find(|(w, at)| *w == what && !at.contains("\n  engine: "))
        {
            at.push_str("\n  engine: ");
            at.push_str(detail);
        }
    }

    /// The track key that is aircraft `i` now, if the test knows one the tracker holds.
    fn key_of(&self, i: usize) -> Option<u32> {
        let held = self.held_keys();
        if self.radar.is_none() {
            let a = self.aircraft[i].address;
            return (self.owner.get(&a) == Some(&i) && held.contains(&a)).then_some(a);
        }
        held.into_iter().find(|k| self.owner.get(k) == Some(&i))
    }

    /// One command of the position `principal`; the refusal's words.
    fn enter(&mut self, principal: u64, request: AlertControlRequest) -> Result<(), String> {
        let command = AlertControlCommand {
            principal,
            time_ns: u64::try_from(self.now * TENTH_NS).unwrap(),
            reason: "SECTOR COORDINATION".to_owned(),
            role: None,
            request,
        };
        self.ops
            .push(logged(&LogInput::AlertControl(command.clone())));
        regional_ca_control(&mut self.f.runtime, &command)
            .map(|_| ())
            .map_err(|refusal| refusal.reason)
    }

    /// Whether a refusal of a command about the track `key`, which the tracker holds, is false.
    fn refused(&mut self, key: u32, result: &Result<(), String>) {
        let Err(why) = result else { return };
        if !self.held_keys().contains(&key) {
            return;
        }
        if why.contains("track has that key") || why.contains("the tracker has failed") {
            self.fault("a track the tracker holds is refused as none", 0);
            let detail = format!("{key:08X}: {why}, raw {}", self.raw);
            self.note("a track the tracker holds is refused as none", &detail);
        }
    }

    fn entry(&mut self, truth: Option<usize>, on: Option<u32>, typed: bool) {
        self.entered = Some(Seen {
            truth,
            on,
            had: on.is_some(),
            owed: false,
            callsign: [0; 8],
            of_flight: false,
            typed,
            position_ns: i64::MIN,
        });
    }

    fn mark(&mut self, i: usize) {
        let Some(key) = self.key_of(i) else { return };
        let result = self.enter(51, mark_track(key));
        self.refused(key, &result);
        if result.is_ok() {
            self.entry(Some(i), Some(key), false);
        }
    }

    /// `EMERGENCY_FLIGHT` with a name a pilot may have given, and a plan number or none.
    fn mark_flight(&mut self, name: &str, plan: &str) {
        let mut number = [0; 12];
        number[..plan.len()].copy_from_slice(plan.as_bytes());
        let result = self.enter(
            51,
            AlertControlRequest::EmergencyFlight {
                callsign: named(name),
                plan: number,
            },
        );
        self.history
            .push(format!("EMERGENCY_FLIGHT {name} {plan}: {result:?}"));
        match result {
            Ok(()) => self.entry(None, None, name == "NOFP1"),
            Err(why) if why.contains("already has this emergency") || why.contains("32 ") => {}
            // The answer to the name again names a mark that has it.
            Err(why) if why.contains(" has that name") => {
                let id = why
                    .split(' ')
                    .find_map(|w| w.strip_prefix('E')?.parse().ok());
                let held =
                    id.and_then(|id| crate::runtime::regional_emergency_name(&self.f.runtime, id));
                if held.as_deref() != Some(name) {
                    self.fault("the answer to a name names a mark that does not have it", 0);
                }
            }
            Err(why) => {
                self.fault("a pilot is refused for his name", 0);
                self.note("a pilot is refused for his name", &why);
            }
        }
    }

    /// The controller may enter what he read on a frame some seconds old.
    fn delay(&mut self, rng: &mut Rng) {
        if rng.next(3) == 0 {
            for _ in 0..=rng.next(5) {
                self.tick(1, &[], None);
            }
        }
    }

    fn pick(&self, rng: &mut Rng) -> Option<u32> {
        let ids: Vec<u32> = self.marks.keys().copied().collect();
        (!ids.is_empty()).then(|| ids[rng.index(ids.len())])
    }

    /// Whether aircraft `i` may report under `address` now with no track shared: no other does,
    /// and the track of the last one that did is gone.
    fn free(&self, address: u32, i: usize) -> bool {
        self.aircraft
            .iter()
            .enumerate()
            .all(|(other, a)| other == i || a.address != address)
            && (self.owner.get(&address).is_none_or(|&o| o == i)
                || self
                    .fed
                    .get(&address)
                    .is_none_or(|&at| self.now - at > FREE_AFTER))
    }

    /// Time goes by in steps the tracker takes for one clock.
    fn pass(&mut self, seconds: i64) {
        for _ in 0..seconds / 6 {
            self.tick(6, &[], None);
        }
    }

    /// A controller's drop, start or tag of the track of aircraft `i`.
    fn track_entry(&mut self, rng: &mut Rng, i: usize) {
        let Some(key) = self.key_of(i) else { return };
        let op = match rng.next(3) {
            0 => crate::track_control::TrackOp::Drop,
            1 => crate::track_control::TrackOp::Start,
            _ => crate::track_control::TrackOp::Tag {
                callsign: named(CALLS[rng.index(2)]),
                key,
            },
        };
        let command = crate::track_control::TrackCommand {
            principal: 1,
            time_ns: self.now * TENTH_NS,
            op,
            address: key,
            gufi: u128::from(rng.next(2)) + 1,
        };
        self.ops.push(logged(&LogInput::Track(command)));
        if crate::runtime::regional_track_entry(&mut self.f.runtime, &command).is_ok() {
            self.history
                .push(format!("track entry {op:?} on aircraft {i}"));
        }
    }

    /// The console leaves surveillance for flight data only, or comes back.
    fn flight_data_only(&mut self) {
        self.data_only = !self.data_only;
        self.history
            .push(format!("flight data only: {}", self.data_only));
        self.mode(if self.data_only {
            RegionalAutomationMode::FlightDataOnly
        } else {
            RegionalAutomationMode::Surveillance
        });
    }

    /// A new speed, turn or climb for aircraft `i`.
    fn steer(&mut self, rng: &mut Rng, i: usize) {
        let a = &mut self.aircraft[i];
        match rng.next(4) {
            0 => a.speed = (100.0 + rng.next(401) as f64) * KNOT,
            1 => a.turn = (rng.next(7) as f64 - 3.0).to_radians(),
            2 => a.climb = (rng.next(5) as f64 - 2.0) * 1_000.0,
            _ => a.heading = (rng.next(360) as f64).to_radians(),
        }
    }

    /// Aircraft `j` takes the address of `i`, which is gone and has one of its own from then on, and
    /// says another callsign than `i` did, or the same or none.
    fn take_address(&mut self, rng: &mut Rng, i: usize, j: usize) {
        let address = self.aircraft[i].address;
        self.aircraft[i].address = 0x00ad_0000 + u32::try_from(i).unwrap();
        let call = rng.index(CALLS.len() + 1);
        let a = &mut self.aircraft[j];
        (a.address, a.silent, a.reports) = (address, false, true);
        a.call = (call < CALLS.len()).then_some(call);
        let says = a.call.map_or("nothing", |c| CALLS[c]);
        self.history.push(format!(
            "aircraft {j} reports as {address:07X}, which {i} had, and says {says}"
        ));
    }

    /// A change of what an aircraft sends, or of the flight data.
    fn traffic(&mut self, rng: &mut Rng, i: usize, rows: &mut Vec<(u128, u32, String)>) {
        let j = (i + 1 + rng.index(AIRCRAFT - 1)) % AIRCRAFT;
        match rng.next(12) {
            0 => {
                self.history
                    .push(format!("aircraft {i} is quiet until its track is gone"));
                self.aircraft[i].silent = true;
                self.pass(84);
                if self.reused {
                    self.take_address(rng, i, j);
                }
            }
            1 => {
                let quiet = !self.aircraft[i].silent;
                self.history.push(format!("aircraft {i} quiet: {quiet}"));
                self.aircraft[i].silent = quiet;
            }
            2 => {
                let call = rng.index(CALLS.len() + 1);
                self.aircraft[i].call = (call < CALLS.len()).then_some(call);
                let says = self.aircraft[i].call.map_or("nothing", |c| CALLS[c]);
                self.history.push(format!("aircraft {i} says {says}"));
            }
            3 if self.radar.is_some() => {
                let on = !self.aircraft[i].reports;
                self.history
                    .push(format!("aircraft {i} reports positions: {on}"));
                self.aircraft[i].reports = on;
            }
            3 | 4 => {
                let address = match rng.next(4) {
                    0 | 1 => ANONYMOUS,
                    2 => home(j),
                    _ => home(i),
                };
                // A duplicate, both live, now and then.
                let both = rng.next(8) == 0;
                if address != self.aircraft[i].address && (both || self.free(address, i)) {
                    self.history
                        .push(format!("aircraft {i} reports as {address:07X}"));
                    self.aircraft[i].address = address;
                    self.aircraft[i].silent = false;
                }
            }
            5 => {
                let (a, b) = (self.aircraft[i].call, self.aircraft[j].call);
                self.history
                    .push(format!("aircraft {i} and {j} swap callsigns"));
                self.aircraft[i].call = b;
                self.aircraft[j].call = a;
                let (at, to) = (self.aircraft[i].address, self.aircraft[j].address);
                for flight in 0..2 {
                    let new = match self.flights[flight] {
                        f if f == at => to,
                        f if f == to => at,
                        f => f,
                    };
                    if new != self.flights[flight] && new < ANONYMOUS {
                        self.flights[flight] = new;
                        rows.push((flight as u128 + 1, new, "FLIGHT\tADDRESS".to_owned()));
                    }
                }
            }
            6 => {
                let at = rng.index(2);
                let address = self.aircraft[i].address;
                if address < ANONYMOUS && self.flights[1 - at] != address {
                    self.history
                        .push(format!("flight {} is refiled to aircraft {i}", at + 1));
                    self.flights[at] = address;
                    rows.push((at as u128 + 1, address, "FLIGHT\tADDRESS".to_owned()));
                }
            }
            7 => {
                let at = rng.index(2);
                let body = ["COMPLETE", "CANCEL", "DROP"][rng.index(3)];
                self.history.push(format!("flight {} {body}", at + 1));
                rows.push((at as u128 + 1, self.flights[at], format!("FLIGHT\t{body}")));
            }
            8 => {
                let at = rng.index(2);
                let body = [
                    "HO_OFFER\tZKC",
                    "HO_ACCEPT\tZKC",
                    "HO_TAKE\tZKC",
                    "HO_RETRACT\tSECTOR1",
                    "OWNER\tZKC",
                ][rng.index(5)];
                self.history.push(format!("flight {} {body}", at + 1));
                rows.push((at as u128 + 1, self.flights[at], format!("FLIGHT\t{body}")));
            }
            9 => {
                let at = rng.index(2);
                let call = CALLS[rng.index(2)];
                self.history
                    .push(format!("flight {} is called {call}", at + 1));
                let body = format!("FLIGHT\tIDENTITY_PARTIAL\t{call}\t-\t-");
                rows.push((at as u128 + 1, self.flights[at], body));
            }
            _ => self.track_entry(rng, i),
        }
    }

    /// An entry of one of the two controllers.
    fn controller(&mut self, rng: &mut Rng, i: usize, moved: &mut Option<u32>) {
        let who = if rng.next(3) == 0 { 1 } else { 51 };
        match rng.next(12) {
            0..=2 => self.mark(i),
            3 => {
                let plan = ["", "", "PLAN00000001", "PLAN00000002", "NONE"][rng.index(5)];
                self.mark_flight(ASKED[rng.index(ASKED.len())], plan);
            }
            4 | 5 => {
                let Some(id) = self.pick(rng) else { return };
                // To the aircraft asked for, or to the track the list says it may be.
                let may_be = self.f.runtime.presentation_frame().and_then(|f| {
                    let record = f.emergencies.iter().find(|r| r.id == id)?;
                    let on = record.flags & oa_display_interface::EMERGENCY_ON_TRACK != 0;
                    (!on && record.key != 0 && rng.next(2) == 0).then_some(record.key)
                });
                let Some(key) = may_be.or_else(|| self.key_of(i)) else {
                    return;
                };
                self.delay(rng);
                let result = self.enter(who, AlertControlRequest::EmergencyMove { id, key });
                self.refused(key, &result);
                if result.is_ok() {
                    self.history.push(format!("E{id} moved to {key:08X}"));
                    let owner = self.owner.get(&key).copied();
                    self.keys.entry(id).or_default().insert(key);
                    if let Some(seen) = self.marks.get_mut(&id) {
                        seen.truth = owner;
                        // On it from the entry: it may come off again before the frame.
                        (seen.on, seen.had, seen.owed) = (Some(key), true, false);
                        seen.typed = false;
                        *moved = Some(id);
                    }
                }
            }
            6 => {
                let Some(id) = self.pick(rng) else { return };
                self.delay(rng);
                let selected = self.marks.get(&id).and_then(|s| s.on);
                let name = crate::runtime::regional_emergency_name(&self.f.runtime, id);
                let end = AlertControlRequest::EmergencyEnd {
                    id,
                    selected,
                    named: selected.is_none().then(|| named(&name.unwrap_or_default())),
                };
                if self.enter(who, end).is_ok() {
                    self.history.push(format!("E{id} ended"));
                    self.marks.remove(&id);
                }
            }
            7 | 8 => self.pass_by_voice(rng, who),
            _ => {
                let Some(id) = self.pick(rng) else { return };
                let mut ids = vec![id];
                ids.extend(
                    self.pick(rng)
                        .filter(|&other| other != id && rng.next(2) == 0),
                );
                self.delay(rng);
                self.acknowledge(who, ids);
            }
        }
    }

    fn pass_by_voice(&mut self, rng: &mut Rng, who: u64) {
        let due: Vec<(u32, u128)> = self.due.iter().copied().collect();
        if due.is_empty() {
            return;
        }
        let (id, gufi) = due[rng.index(due.len())];
        let name = self.f.runtime.presentation_frame().and_then(|f| {
            f.flights
                .iter()
                .find(|x| u128::from_be_bytes(x.gufi) == gufi)
                .map(|x| x.callsign)
        });
        let name = name.unwrap_or([0; 8]);
        self.delay(rng);
        if self.enter(who, passed(id, name)).is_ok() {
            self.history.push(format!("E{id} passed"));
            self.passed.insert(id);
        }
    }

    fn acknowledge(&mut self, who: u64, ids: Vec<u32>) {
        if self.enter(who, checked(ids.clone())).is_err() {
            return;
        }
        self.history.push(format!("{ids:?} checked"));
        for id in ids {
            let (notices, since) = self.noticed.get(&id).copied().unwrap_or((NO_NOTICE, 0));
            if notices != NO_NOTICE && self.now - since < 20 {
                self.fault("a line that had stood under two seconds is cleared", id);
            }
            self.cleared.insert(id);
            // The controller has looked at the mark where it is, and accepted it.
            let on = self.marks.get(&id).and_then(|s| s.on);
            let owner = on.and_then(|k| self.owner.get(&k).copied());
            if let Some(seen) = self.marks.get_mut(&id) {
                seen.owed = false;
                seen.truth = owner.or(seen.truth);
            }
        }
    }

    fn event(&mut self, rng: &mut Rng) {
        let i = rng.index(AIRCRAFT);
        let mut rows = Vec::new();
        let mut moved = None;
        match rng.next(100) {
            0..=3 => self.history.push("time passes".to_owned()),
            4 => {
                self.history
                    .push("the input stalls past the drop age".to_owned());
                let were: Vec<bool> = self.aircraft.iter().map(|a| a.silent).collect();
                for a in &mut self.aircraft {
                    a.silent = true;
                }
                self.pass(90);
                for (a, silent) in self.aircraft.iter_mut().zip(were) {
                    a.silent = silent;
                }
            }
            5 => {
                self.history.push("six minutes pass".to_owned());
                self.pass(360);
            }
            6..=15 => self.steer(rng, i),
            16..=45 => self.traffic(rng, i, &mut rows),
            46..=75 => self.controller(rng, i, &mut moved),
            76..=80 => self.flight_data_only(),
            81..=84 => {
                self.feed_down = !self.feed_down;
                self.history
                    .push(format!("track feed down: {}", self.feed_down));
            }
            85..=89 => {
                let on = !self.raw;
                self.history.push(format!("tracker failure: {on}"));
                self.fail(on);
            }
            90..=92 => {
                self.history
                    .push("tracker failure past the drop age".to_owned());
                self.fail(true);
                self.pass(72 + 6 * rng.next(10) as i64);
                if rng.next(2) == 0 {
                    self.history.push("tracker recovers".to_owned());
                    self.fail(false);
                    self.ticks(8);
                }
            }
            93..=94 if self.radar.is_some() => {
                self.radar_down = !self.radar_down;
                let asked = regional_select_automation_mode(
                    &mut self.f.runtime,
                    RegionalAutomationMode::Fusion,
                );
                assert!(asked.is_err(), "fusion is not there to be selected");
                self.history
                    .push(format!("radar down: {}", self.radar_down));
            }
            95 if self.radar.is_some() => {
                let every = [0, 2, 3][rng.index(3)];
                self.history.push(format!("fusion drill {every}"));
                self.drill(every);
            }
            96..=97 => {
                self.history.push("restart".to_owned());
                self.restart();
            }
            _ => self.steer(rng, i),
        }
        // Reports 0.5 s apart, and gaps up to the tracker's clock step and past it.
        let (dt, half) = match rng.next(100) {
            0..=19 => (1, true),
            20..=49 => (1, false),
            50..=69 => (2, false),
            70..=79 => (3, false),
            80..=86 => (6, false),
            87..=93 => (12, false),
            94..=97 => (30, false),
            // The longest gap a frame may follow the last by.
            _ => (60, false),
        };
        self.frame(dt, half, &rows, moved);
    }
}

fn name_of(name: [u8; 8]) -> Vec<u8> {
    name.into_iter().take_while(u8::is_ascii_graphic).collect()
}

/// What a sequence found: its faults, the frames of a shared address and the marks on another
/// aircraft of the same callsign, and how many marks waited for a report with the longest wait,
/// tenths of a second.
type Found = (Vec<(&'static str, String)>, (u64, u64), (u64, i64));

fn run(seed: u64) -> Found {
    let reused = seed >= PLAIN + RADAR;
    let radar = if reused { seed % 2 == 1 } else { seed >= PLAIN };
    let mut rng = Rng(seed);
    let mut world = World::new(radar);
    world.reused = reused;
    let warm = if radar { 16 } else { 4 };
    let mut rows: Vec<(u128, u32, String)> = Vec::new();
    for (flight, k) in [(UAL, 0), (DAL, 2)] {
        for (gufi, _, body) in plan(flight, k) {
            rows.push((gufi, home(k as usize), body));
        }
    }
    world.tick(1, &[], None);
    world.tick(1, &rows, None);
    for _ in 2..warm {
        world.tick(1, &[], None);
    }
    for i in 0..AIRCRAFT {
        for _ in 0..3 {
            world.steer(&mut rng, i);
        }
    }
    for _ in 0..2 {
        let i = rng.index(AIRCRAFT);
        world.mark(i);
        world.tick(1, &[], None);
    }
    for _ in 0..EVENTS {
        world.event(&mut rng);
    }
    (world.faults, world.limits, world.waits)
}

// Derivation: the truth is the test's own. In every picture a mark is on a track only while the
// tracker holds it, and on its own aircraft, CHECK or no CHECK; it comes off only when the tracker
// lets the track go, and that is told until acknowledged; it goes on by itself only where it can
// be identified, and that is told; the list and the lines say nothing false; a held track is
// never refused as none; and a session built again from its log holds the same marks.
// REQ: OA-CA-097
#[test]
fn an_adversary_that_knows_the_aircraft_finds_no_mark_astray() {
    let threads = std::thread::available_parallelism().map_or(2, core::num::NonZero::get);
    let next = std::sync::atomic::AtomicU64::new(0);
    let limits = std::sync::Mutex::new((0, 0));
    let waits = std::sync::Mutex::new((0, 0));
    let found = std::sync::Mutex::new(BTreeMap::<&'static str, BTreeMap<u64, String>>::new());
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                let seed = next.fetch_add(1, Ordering::Relaxed);
                if seed >= PLAIN + RADAR + 2 * REUSED {
                    break;
                }
                let ran = std::panic::catch_unwind(|| run(seed));
                let (faults, unseen, waited) = ran.unwrap_or_else(|why| {
                    let at = why
                        .downcast_ref::<String>()
                        .map_or("a panic", String::as_str);
                    (vec![("the sequence ended", at.to_owned())], (0, 0), (0, 0))
                });
                let mut all = limits.lock().unwrap();
                *all = (all.0 + unseen.0, all.1 + unseen.1);
                drop(all);
                let mut all = waits.lock().unwrap();
                *all = (all.0 + waited.0, all.1.max(waited.1));
                drop(all);
                for (what, at) in faults {
                    let mut found = found.lock().unwrap();
                    found.entry(what).or_default().insert(seed, at);
                }
            });
        }
    });
    let found = found.into_inner().unwrap();
    let report: String = found
        .iter()
        .map(|(what, at)| {
            let seeds: Vec<&u64> = at.keys().take(10).collect();
            let first = at.values().next().map_or("", String::as_str);
            let n = at.len();
            format!("\n{what}: {n} sequences, seeds {seeds:?}, the first: {first}\n")
        })
        .collect();
    let (shared, alike) = limits.into_inner().unwrap();
    println!(
        "stated limits: {shared} frames of an address two aircraft used while its track lived, {alike} marks on another aircraft that says the same callsign"
    );
    let (n, longest) = waits.into_inner().unwrap();
    println!("{n} marks waited for a report of a track, the longest {longest} tenths of a second");
    assert!(found.is_empty(), "{report}");
    assert!(n > 0, "no mark waited: the rule is not reached");
}

// Derivation: three sequences the adversary once set aside. In 2168 and 5082 a controller's tag tied
// the mark's flight to an aircraft that calls itself something else, in a frame whose reports the
// clock gate had held. In 6178, with radar, the plot at the frame's own time gave a radar track a
// row and then ended it into its aircraft's address track, and the session ended (OA-REG-135).
// REQ: OA-CA-097
#[test]
fn the_sequences_the_adversary_once_set_aside_have_no_fault() {
    for (seed, waited) in [(2168, true), (5082, true), (6178, false)] {
        let (faults, _, waits) = run(seed);
        assert!(faults.is_empty(), "seed {seed}: {faults:?}");
        assert!(waits.0 > 0 || !waited, "seed {seed}: no mark waited");
    }
}

impl World {
    /// The mark `id` in the last frame: the track it is on, whether CHECK is up, and the key its
    /// record names.
    fn held(&self, id: u32) -> (Option<u32>, bool, u32) {
        let frame = self.f.runtime.presentation_frame().expect("a frame");
        let record = frame
            .emergencies
            .iter()
            .find(|r| r.id == id)
            .expect("the mark is listed");
        let on =
            (record.flags & oa_display_interface::EMERGENCY_ON_TRACK != 0).then_some(record.key);
        let check = frame.statuses.iter().any(|s| {
            s.kind == oa_display_interface::STATUS_EMERGENCY_CHECK && u32::from(s.subject) == id
        });
        (on, check, record.key)
    }

    fn warm(radar: bool) -> Self {
        let mut world = Self::new(radar);
        for _ in 0..if radar { 16 } else { 4 } {
            world.tick(1, &[], None);
        }
        world
    }

    fn ticks(&mut self, n: u32) {
        for _ in 0..n {
            self.tick(1, &[], None);
        }
    }
}

// Derivation: the track feed is slow (nothing delivered), lost (its source says down) and back,
// the controller then shows flight data only, and the tracker then fails: through every frame of
// it each mark is on its track, with no CHECK. One mark is on an address, one on an aircraft with
// no flight that says another callsign than its tag gives it, and in a radar session one on a
// radar track alone.
// REQ: OA-CA-097
#[test]
fn a_pause_of_the_track_feed_takes_no_mark_off_its_aircraft() {
    for radar in [false, true] {
        let mut world = World::warm(radar);
        let (first, second) = (0, if radar { 2 } else { 1 });
        world.mark(first);
        world.ticks(1);
        world.mark(second);
        world.ticks(1);
        let keys = [1, 2].map(|id| world.held(id).0.expect("on a track"));
        let kept = |world: &mut World, what: &str| {
            for _ in 0..6 {
                world.ticks(1);
                for (id, key) in [(1, keys[0]), (2, keys[1])] {
                    let (on, check, _) = world.held(id);
                    assert_eq!((on, check), (Some(key), false), "radar {radar}: {what}");
                }
            }
        };
        for aircraft in &mut world.aircraft {
            aircraft.reports = false;
        }
        kept(&mut world, "slow");
        world.feed_down = true;
        kept(&mut world, "lost");
        world.feed_down = false;
        for (i, aircraft) in world.aircraft.iter_mut().enumerate() {
            aircraft.reports = !radar || i < 2;
        }
        kept(&mut world, "back");
        world.mode(RegionalAutomationMode::FlightDataOnly);
        kept(&mut world, "flight data only");
        world.mode(RegionalAutomationMode::Surveillance);
        world.fail(true);
        kept(&mut world, "raw picture");
        world.fail(false);
        for _ in 0..3 {
            kept(&mut world, "recovery");
        }
        assert!(world.faults.is_empty(), "{:?}", world.faults);
    }
}

// Derivation: a mark whose track died goes back by itself on an ICAO address that says the callsign
// its aircraft had said, and CHECK is up. It does not on an address that says none, on an anonymous
// one, on a track that says another callsign, or after five minutes: the list names the track it
// may be. With radar the aircraft is
// seen by both, and what it says is read all the same.
// REQ: OA-CA-097
#[test]
fn a_mark_is_found_again_only_by_what_identifies_its_aircraft() {
    let mut wrong = Vec::new();
    for radar in [false, true] {
        for (what, address, later, quiet, found) in [
            ("the same", home(1), Some(1), 84, true),
            ("says nothing", home(1), None, 84, false),
            ("another callsign", home(1), Some(3), 84, false),
            ("anonymous", ANONYMOUS, Some(1), 84, false),
            ("six minutes", home(1), Some(1), 360, false),
        ] {
            let mut world = World::warm(radar);
            world.aircraft[1].address = address;
            world.ticks(3);
            world.mark(1);
            world.ticks(1);
            world.aircraft[1].silent = true;
            world.pass(quiet);
            assert_eq!(world.held(1).0, None, "radar {radar}: {what}");
            world.aircraft[1].silent = false;
            world.aircraft[1].call = later;
            // Every frame from its return on: the mark is never on it, not for one of them.
            let mut on = Vec::new();
            for _ in 0..12 {
                world.ticks(1);
                on.push(world.held(1).0);
            }
            let (_, check, names) = world.held(1);
            let right = if found {
                on.last() == Some(&Some(address))
            } else {
                on.iter().all(Option::is_none)
            };
            // Off the track or back on it, the controller is told which.
            let told = if found { "FOUND AGAIN" } else { "OFF TRACK" };
            let frame = world.f.runtime.presentation_frame().expect("a frame");
            let said = frame
                .statuses
                .iter()
                .any(|s| s.text.as_str().contains(told));
            // An anonymous aircraft that radar sees too comes back under a key of the radar's.
            let named = names == address || (radar && address == ANONYMOUS);
            if !(right && check && said && named) {
                wrong.push(format!(
                    "radar {radar}: {what}: on {on:08X?}, check {check}, {told} {said}, may be {names:08X}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

// Derivation: the marked aircraft said DAL202 and is lost, and another aircraft takes its address.
// While that one says nothing the mark waits, it is on no track in any frame, and the list names
// the track it may be. A controller can move it there at once. When the other says SKW404 the mark
// waits no more; when the lost one is back under its address and says DAL202 the mark is on it.
// REQ: OA-CA-097
#[test]
fn a_mark_waits_while_the_aircraft_on_its_address_says_nothing() {
    for radar in [false, true] {
        let mut world = World::warm(radar);
        world.mark(1);
        world.ticks(1);
        world.aircraft[1].silent = true;
        world.pass(84);
        let (mine, other) = (home(1), world.aircraft[0].address);
        world.aircraft[0].address = mine;
        world.aircraft[0].call = None;
        let mut waited = 0;
        for _ in 0..12 {
            world.ticks(1);
            let (on, check, may_be) = world.held(1);
            assert_eq!((on, check), (None, true), "radar {radar}");
            if says_waits(&world) {
                assert_eq!(may_be, mine, "radar {radar}");
                waited += 1;
            }
        }
        assert!(waited > 5, "radar {radar}: {waited}");
        world.aircraft[0].call = Some(3);
        world.ticks(3);
        assert_eq!(world.held(1), (None, true, mine), "radar {radar}");
        assert!(!says_waits(&world), "radar {radar}");
        world.aircraft[0].address = other;
        world.aircraft[0].silent = true;
        world.pass(84);
        world.aircraft[1].silent = false;
        world.ticks(12);
        assert_eq!(world.held(1), (Some(mine), true, mine), "radar {radar}");
        assert!(world.faults.is_empty(), "radar {radar}: {:?}", world.faults);
    }
}

/// A flight on no track marked by its name, and tagged by a controller to aircraft 1, which has
/// said `call` so far; with the key of that aircraft's track.
fn tagged_elsewhere(radar: bool, call: Option<usize>) -> (World, u32) {
    let mut world = World::new(radar);
    world.aircraft[0].silent = true;
    world.aircraft[1].call = call;
    for aircraft in &mut world.aircraft {
        aircraft.reports = true;
    }
    let mut rows: Vec<(u128, u32, String)> = Vec::new();
    for (gufi, _, body) in plan(UAL, 0) {
        rows.push((gufi, home(0), body));
    }
    world.tick(1, &[], None);
    world.tick(1, &rows, None);
    world.ticks(if radar { 14 } else { 3 });
    world.mark_flight(CALLS[0], "");
    world.ticks(1);
    assert_eq!(world.held(1).0, None, "radar {radar}: {call:?}");
    let key = world.key_of(1).expect("a track");
    let command = crate::track_control::TrackCommand {
        principal: 1,
        time_ns: world.now * TENTH_NS,
        op: crate::track_control::TrackOp::Tag {
            callsign: named(CALLS[0]),
            key,
        },
        address: key,
        gufi: UAL.0,
    };
    crate::runtime::regional_track_entry(&mut world.f.runtime, &command).expect("a tag");
    (world, key)
}

/// Whether the console's list says a mark waits for a report.
fn says_waits(world: &World) -> bool {
    crate::runtime::regional_emergency_page(&world.f.runtime, 1)
        .contains("NO TRACK, WAITS FOR REPORT")
}

// Derivation: a flight on no track is marked, a controller tags it to another aircraft, and the next
// frame comes after 12 s, past the 10 s the tracker's clock takes in one step: the clock gate holds
// that aircraft's report until two more agree, or with no other in the frame holds it past its end.
// Either way what the aircraft now calls itself is not known, though it said nothing before. The
// mark waits, and the list and the frame say so. A second later it is read: DAL202 keeps the mark
// off, and an aircraft that says nothing, or the flight's own name, has it. With the radar fusion the
// same after 24 s: its clock takes 22 s in one step, and its radars, down for the gap, are needed to
// confirm a longer one.
// REQ: OA-CA-097
#[test]
fn a_mark_does_not_go_on_a_track_whose_report_the_clock_gate_held() {
    for (radar, call, alone, goes) in [
        (false, Some(1), false, false),
        (false, None, false, true),
        (false, Some(0), false, true),
        (false, Some(1), true, false),
        (false, Some(0), true, true),
        (true, Some(1), false, false),
        (true, None, false, true),
        (true, Some(0), false, true),
        (true, Some(1), true, false),
        (true, Some(0), true, true),
    ] {
        let what = format!("radar {radar}: {call:?} alone {alone}");
        let (mut world, key) = tagged_elsewhere(radar, None);
        world.radar_down = true;
        world.aircraft[1].call = call;
        (world.aircraft[2].silent, world.aircraft[3].silent) = (alone, alone);
        world.tick(if radar { 24 } else { 12 }, &[], None);
        assert_eq!(world.held(1), (None, false, key), "{what}");
        assert!(says_waits(&world), "{what}");
        assert_eq!(world.waits, (1, 0), "{what}");
        world.ticks(1);
        assert!(!says_waits(&world), "{what}");
        assert_eq!(world.held(1), (goes.then_some(key), goes, key), "{what}");
        assert!(world.faults.is_empty(), "{what}: {:?}", world.faults);
    }
}

// Derivation: the aircraft the marked flight is tagged to says SKW404 and then DAL202. In the frame
// of the change it has no callsign, since the new one is not yet repeated: that is not an aircraft
// that says nothing, so the mark waits. DAL202 again keeps it off. The flight's own name takes it
// on the second time it is said.
// REQ: OA-CA-097
#[test]
fn a_mark_does_not_go_on_a_track_in_the_frame_its_callsign_changes() {
    for radar in [false, true] {
        let (mut world, key) = tagged_elsewhere(radar, Some(3));
        world.ticks(2);
        assert_eq!(world.held(1), (None, false, key), "radar {radar}");
        assert!(!says_waits(&world), "radar {radar}");
        for (call, on) in [(1, None), (0, Some(key))] {
            world.aircraft[1].call = Some(call);
            world.ticks(1);
            assert_eq!(world.held(1).0, None, "radar {radar}: {call} once");
            assert!(says_waits(&world), "radar {radar}: {call} once");
            world.ticks(1);
            assert_eq!(world.held(1).0, on, "radar {radar}: {call} twice");
            assert!(!says_waits(&world), "radar {radar}: {call} twice");
        }
        assert!(world.faults.is_empty(), "radar {radar}: {:?}", world.faults);
    }
}

// Derivation: an aircraft flies a straight line at 250 m/s, is marked, and is heard no more. What
// the mark then gives as its last position is where it was at the time given with it, not where
// it would have flown to since.
// REQ: OA-CA-098
#[test]
fn the_last_position_of_a_lost_mark_is_the_one_at_its_time() {
    last_position_is_true(false);
    last_position_is_true(true);
}

fn last_position_is_true(radar: bool) {
    let mut world = World::warm(radar);
    (world.aircraft[1].speed, world.aircraft[1].heading) = (250.0, 1.0);
    world.ticks(10);
    world.mark(1);
    world.ticks(10);
    world.aircraft[1].silent = true;
    let heard = world.aircraft[1];
    let at_ns = world.now * TENTH_NS;
    world.pass(84);
    let frame = world.f.runtime.presentation_frame().expect("a frame");
    let record = frame.emergencies[0];
    assert_eq!(world.held(1).0, None);
    assert_eq!(record.position_ns, at_ns);
    let north = (f64::from(record.lat_e7) * 1e-7 - heard.lat) * DEG_M;
    let east = (f64::from(record.lon_e7) * 1e-7 - heard.lon) * DEG_M * heard.lat.to_radians().cos();
    assert!(north.hypot(east) < 500.0, "{north} m north, {east} m east");
}

#[test]
fn temp_diag_seeds() {
    for seed in [1216, 1794, 4795, 5082] {
        DIAG.store(seed, Ordering::Relaxed);
        let (faults, limits, waits) = run(seed);
        println!("DIAG seed {seed} limits {limits:?} waits {waits:?}");
        for (what, at) in faults {
            println!("DIAG seed {seed} fault {what}: {at}");
        }
    }
    panic!("shown");
}
