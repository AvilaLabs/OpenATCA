//! A session with radar written, read into a fresh one, restarted from and stood by
//! (OA-REG-158). Synthetic only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::*;
use crate::input::{EventKind, Identity, NormalizedEvent, PositionAccuracy, SourceKind};
use crate::input_log::{apply_input, InputSide};
use crate::input_log_file::{state_path, FileLog};
use crate::input_log_recover::{resume_from_state, NewLog};
use crate::radar_fusion::{RadarFusionOptions, SessionRadar};
use crate::radar_input::{parse_sites, RadarRow, RadarSites, SITES_HEADER};
use crate::runtime::{
    regional_adaptation_sha256, regional_attach_radar, regional_new_with_profile,
};
use crate::standby::{stand_by_from_state, LOG_FILE};
use crate::surveillance::{self, SurveillanceConfig};
use crate::ReceiptBatch;
use oa_asterix::cat048::{Cat048, FlightLevel048, Polar, Trd048};
use oa_asterix::{encode_block, ms_to_time128, Block, Mode3a, SourceId};
use oa_track::fusion::{fusion_held, fusion_registration, fusion_stats};
use oa_track::radar::{polar_of, radar_geom};

const S: i64 = 1_000_000_000;
const SHA: [u8; 32] = [9; 32];
/// The cut: a second at which the first radar gives plots, which then wait in the queue.
const CUT: i64 = 60;

/// Runs `test` on a stack of the size of a main thread's: a debug build makes the radars' state in
/// temporaries that a test thread's 2 MiB do not hold beside a second session.
fn roomy(test: fn()) {
    let thread = std::thread::Builder::new().stack_size(8 << 20);
    thread.spawn(test).unwrap().join().unwrap();
}

/// Three radars; the third gives nothing.
fn sites() -> RadarSites {
    let rows = [
        "0\tA\t40.50000\t-87.80000",
        "1\tB\t41.50000\t-86.20000",
        "2\tC\t40.50000\t-86.20000",
    ]
    .map(|row| format!("1\t{row}\t30.0\t5\t200\t0.000\t0.00000\n"));
    parse_sites(format!("{SITES_HEADER}\n{}", rows.concat()).as_bytes()).unwrap()
}

fn options() -> RadarFusionOptions {
    RadarFusionOptions::new(true).with_primary_paths(true)
}

/// A new session with radar, as the run's configuration makes it, over the site table `sha`.
fn runtime_over(sha: [u8; 32]) -> RegionalRuntime {
    let model = crate::cli::synthetic_model().unwrap();
    let snapshot = oa_airspace::core::snapshot::encode(&model).unwrap();
    let config = SurveillanceConfig {
        centre_lat_e7: 410_000_000,
        centre_lon_e7: -870_000_000,
        range_nm: 90.0,
    };
    let profile = crate::runtime::DEFAULT_REGIONAL_RUN_PROFILE;
    let digest = oa_sha256::sha256(&snapshot);
    let mut runtime = regional_new_with_profile(model, digest, *b"ZAU1", config, profile).unwrap();
    regional_attach_radar(&mut runtime, &sites(), sha, options()).unwrap();
    runtime
}

fn runtime() -> RegionalRuntime {
    runtime_over(SHA)
}

/// One aircraft flying east at 200 m/s.
#[derive(Clone, Copy)]
struct Craft {
    address: u32,
    /// Degrees north and east of 41 N, 87 W at 0 s.
    place: (f64, f64),
    /// The radars' records name the address.
    named: bool,
    /// Its ADS-B reports from this second on.
    adsb_from: Option<i64>,
    /// The second from which its reports carry the radars' code; until then they carry 1200.
    squawk_from: i64,
    /// Its code, and the code from the second given.
    codes: (u16, u16, i64),
    /// The second radar sees it from this second on, and puts it this many degrees north.
    second_radar: (i64, f64),
}

impl Craft {
    fn code(&self, second: i64) -> u16 {
        let (first, then, at) = self.codes;
        if second >= at {
            then
        } else {
            first
        }
    }
}

fn craft(address: u32, north: f64, named: bool, adsb_from: Option<i64>, code: u16) -> Craft {
    Craft {
        address,
        place: (north, -0.3),
        named,
        adsb_from,
        squawk_from: 0,
        codes: (code, code, 0),
        second_radar: (0, 0.0),
    }
}

/// One the second radar first sees late and places wrong, one of no address whose code changes,
/// one by which the radars register, and one of no address that ADS-B names just before the cut
/// with a code that agrees only at the end.
fn traffic() -> [Craft; 7] {
    // Registration takes references from four aircraft at least; these three are the others.
    let known = |address, north| craft(address, north, true, Some(20), 0o1200);
    [
        Craft {
            second_radar: (50, 0.025),
            ..craft(0xAC_0011, -0.3, false, None, 0o1234)
        },
        Craft {
            codes: (0o4321, 0o2301, 40),
            ..craft(0xAC_0012, -0.1, false, None, 0)
        },
        known(0xAC_0013, 0.1),
        Craft {
            squawk_from: 54,
            ..craft(0xAC_0014, 0.3, false, Some(50), 0o3456)
        },
        known(0xAC_0015, -0.5),
        known(0xAC_0016, 0.5),
        known(0xAC_0017, 0.7),
    ]
}

fn position(c: &Craft, second: i64) -> (f64, f64) {
    let east = 200.0 / (111_320.0 * 0.7547) * second as f64;
    (41.0 + c.place.0, -87.0 + c.place.1 + east)
}

/// The record of radar `site` for the aircraft at `second`.
fn row(sites: &RadarSites, site: usize, c: &Craft, second: i64) -> RadarRow {
    let (lat, lon) = position(c, second);
    let lat = if site == 1 {
        lat + c.second_radar.1
    } else {
        lat
    };
    let g = radar_geom(&sites.fusion_sites()[site]);
    let (range_m, az) = polar_of(&g, lat, lon, 10_000.0 * 0.3048);
    let at = &sites.rows()[site];
    let record = Cat048 {
        source: SourceId {
            sac: at.sac,
            sic: at.sic,
        },
        time_of_day: Some(ms_to_time128(u32::try_from(second * 1000).unwrap())),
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
            code: c.code(second),
            garbled: false,
            ..Mode3a::default()
        }),
        flight_level: Some(FlightLevel048 {
            not_validated: false,
            garbled: false,
            raw: 400,
        }),
        address: c.named.then_some(c.address),
        ..Cat048::default()
    };
    RadarRow {
        receipt_ns: second * S,
        sac: at.sac,
        sic: at.sic,
        block: encode_block(&Block::Cat048(vec![record])).unwrap(),
    }
}

fn report(c: &Craft, second: i64) -> NormalizedEvent {
    let (lat, lon) = position(c, second);
    NormalizedEvent {
        receipt_ns: second * S,
        input_receipt_ns: second * S,
        source_ns: second * S,
        sequence: u64::try_from(second).unwrap() * 10_000 + u64::from(c.address & 0xfff),
        source_message_id: None,
        source: SourceKind::Surveillance,
        identity: Identity {
            flight_gufi: 0,
            aircraft_address: c.address,
        },
        centre: *b"ZAU1",
        kind: EventKind::Position {
            latitude_e7: (lat * 1e7).round() as i32,
            longitude_e7: (lon * 1e7).round() as i32,
            altitude_ft: Some(10_000),
            east_mmps: 200_000,
            north_mmps: 0,
            vertical_rate_fpm: Some(0),
            track_callsign: None,
            accuracy: PositionAccuracy::FIXED_10M,
            squawk: Some(if second >= c.squawk_from {
                c.code(second)
            } else {
                0o1200
            }),
        },
    }
}

/// What arrives in second `second`: the radars' records, then the cutoff with its reports. The
/// first radar turns on the seconds divisible by five, the second two later.
fn inputs(traffic: &[Craft], second: i64) -> [LogInput; 2] {
    let sites = sites();
    let turning = (0..2).filter(|&site| second % 5 == 2 * site as i64);
    let rows = turning.flat_map(|site| {
        let sites = &sites;
        traffic
            .iter()
            .filter(move |c| site == 0 || second >= c.second_radar.0)
            .map(move |c| row(sites, site, c, second))
    });
    let events = traffic
        .iter()
        .filter(|c| c.adsb_from.is_some_and(|from| second >= from))
        .map(|c| report(c, second))
        .collect();
    let step = LogInput::Step {
        batch: ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: second * S,
            source_clock_regressions: 0,
            events,
        },
        stamp: crate::scale_recovery::second_stamp(u32::try_from(second).unwrap()),
    };
    [LogInput::Radar(rows.collect()), step]
}

/// A session with its setup taken and `seconds` of the traffic behind it.
fn flown(traffic: &[Craft], seconds: i64) -> (RegionalRuntime, Beside) {
    let (mut runtime, mut beside) = (runtime(), Beside::default());
    let setup = LogInput::RadarSetup {
        sha256: SHA,
        options: options(),
    };
    let all = std::iter::once(setup).chain((1..=seconds).flat_map(|s| inputs(traffic, s)));
    for input in all {
        let evidence = apply_input(&mut runtime, &input).evidence;
        assert!(!matches!(evidence, Evidence::Refused(_)), "{evidence:?}");
        beside.setup.note(&input, &evidence);
    }
    (runtime, beside)
}

fn state(runtime: &RegionalRuntime, beside: &Beside) -> Vec<u8> {
    encode(runtime, beside, Position::default()).expect("a state")
}

fn load(runtime: &mut RegionalRuntime, bytes: &[u8]) -> Result<Beside, StateFault> {
    decode(bytes, runtime, &mut InputSide::none(), &|_| true).map(|(beside, _)| beside)
}

// REQ: OA-REG-158
#[test]
fn a_radar_session_read_into_a_fresh_one_goes_on_as_the_written_one() {
    roomy(a_radar_session_read_into_a_fresh_one_goes_on_as_the_written_one_run);
}

fn a_radar_session_read_into_a_fresh_one_goes_on_as_the_written_one_run() {
    let traffic = traffic();
    // Taken between the radars' records of the cut's second and its cutoff: at a cutoff nothing
    // waits, the fusion being advanced to the end of the cutoff's second.
    let (mut written, beside) = flown(&traffic, CUT - 1);
    let [records, cutoff] = inputs(&traffic, CUT);
    apply_input(&mut written, &records);
    let radar = surveillance::surveillance_radar(&written.surveillance).unwrap();
    let held = fusion_held(radar.fusion());
    // Derivation: the first radar's plots of 60 s wait, not yet advanced over.
    assert!(held.pending_plots > 0, "{held:?}");
    // The second radar, from 50 s, places the first aircraft 2.8 km north: its plots are rejected.
    assert!(held.split_records > 0 && held.rejected_runs > 0, "{held:?}");
    // The fourth's reports agree in code from 54 s: two plots agree, and a third retires the track.
    assert!(held.adoption_pairs > 0, "{held:?}");
    // The second changed its code at 40 s.
    assert!(held.code_records > 0, "{held:?}");
    let (registration, _) = fusion_registration(radar.fusion(), 0).unwrap();
    assert!(registration.used > 0, "no reference taken");
    assert!(
        crate::adsb_check::site_bias(registration).is_none(),
        "settled"
    );
    assert!(fusion_stats(radar.fusion()).plots_applied > 0);

    let taken = state(&written, &beside);
    let mut fresh = runtime();
    let read = load(&mut fresh, &taken).expect("read");
    assert_eq!(read.setup, beside.setup);
    assert!(state(&fresh, &read) == taken);
    let after = (CUT + 1..=CUT + 60).flat_map(|s| inputs(&traffic, s).map(|input| (s, input)));
    for (second, input) in std::iter::once((CUT, cutoff)).chain(after) {
        let said = apply_input(&mut written, &input);
        let again = apply_input(&mut fresh, &input);
        assert_eq!(again.evidence, said.evidence, "at {second} s");
        assert!(
            state(&fresh, &read) == state(&written, &beside),
            "{second} s"
        );
    }
    let radar = surveillance::surveillance_radar(&fresh.surveillance).unwrap();
    // Each plot that waited at the cut was judged, and once.
    assert_eq!(
        oa_track::fusion::fusion_plots_unaccounted(radar.fusion()),
        0
    );
}

// REQ: OA-REG-158
#[test]
fn a_radar_state_is_refused_by_a_session_with_other_radars() {
    roomy(a_radar_state_is_refused_by_a_session_with_other_radars_run);
}

fn a_radar_state_is_refused_by_a_session_with_other_radars_run() {
    let (written, beside) = flown(&traffic(), 20);
    let taken = state(&written, &beside);
    // Another site file: the setup record of the state names the one it was written under.
    let other = load(&mut runtime_over([8; 32]), &taken);
    assert!(
        matches!(&other, Err(StateFault::Setup(why)) if why.contains("radar site table")),
        "{:?}",
        other.map(drop)
    );
}

// REQ: OA-REG-158
#[test]
fn the_radars_part_of_a_state_is_refused_by_other_radars_by_name() {
    roomy(the_radars_part_of_a_state_is_refused_by_other_radars_by_name_run);
}

fn the_radars_part_of_a_state_is_refused_by_other_radars_by_name_run() {
    // With no setup record to refuse it.
    let (written, _) = flown(&traffic(), 20);
    let radar = surveillance::surveillance_radar(&written.surveillance).unwrap();
    let mut enc = Enc::new();
    radar.state_encode(&mut enc).unwrap();
    for (sha, options, field) in [
        ([8; 32], options(), "radar.sites"),
        (SHA, RadarFusionOptions::new(false), "radar.registration"),
        (SHA, RadarFusionOptions::new(true), "radar.primary_paths"),
    ] {
        let base = oa_track::DEFAULT_CONFIG;
        let mut other = Box::new(SessionRadar::new(&sites(), sha, &base, options).unwrap());
        let read = other.state_decode(&mut Dec::new(&enc.bytes));
        assert_eq!(read, Err(CodecError::BadValue(field)));
    }
}

/// An empty directory of the test's own.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A live engine with radar whose log has gone on in new files at 300 s and 600 s, each with a
/// state, and `after` seconds more.
fn live(dir: &Path, after: i64) -> PathBuf {
    let mut runtime = runtime();
    let path = dir.join("live.oalog");
    let mut log = FileLog::create(&path, regional_adaptation_sha256(&runtime)).unwrap();
    log.go_on_in_new_files();
    log.go_on_at_frame_out();
    crate::input_log_audit::start(&mut log, &mut runtime).unwrap();
    let setup = LogInput::RadarSetup {
        sha256: SHA,
        options: options(),
    };
    log.apply(&mut runtime, &setup);
    log.sync_beside_step();
    log.set_behind_after_for_test(u64::MAX);
    let traffic = traffic();
    for second in 1..=600 + after {
        for input in inputs(&traffic, second) {
            log.apply(&mut runtime, &input);
        }
        log.frame_out(&mut runtime);
        let until = Instant::now() + Duration::from_secs(60);
        while !log.states_for_test().0 {
            assert!(Instant::now() < until, "the state thread");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    assert!(state_path(&path, 1).exists() && state_path(&path, 2).exists());
    assert!(log.finish().stop.is_none());
    path
}

// REQ: OA-REG-158
#[test]
fn a_radar_session_is_restarted_from_its_state() {
    roomy(a_radar_session_is_restarted_from_its_state_run);
}

fn a_radar_session_is_restarted_from_its_state_run() {
    let dir = scratch("radar-restart");
    let old = live(&dir, 25);
    let own = dir.join("own");
    std::fs::create_dir(&own).unwrap();
    let (side, fresh) = (|| InputSide::in_dir(&own), || Ok(runtime()));
    let new = NewLog {
        path: &own.join(LOG_FILE),
        side: &side,
        fresh: &fresh,
    };
    let (log, resumed) = resume_from_state(&old, None, &new, &mut runtime()).unwrap();
    assert_eq!(
        resumed.from.map(|from| from.0),
        Some(2),
        "{:?}",
        resumed.said
    );
    assert!(resumed.said.is_empty(), "{:?}", resumed.said);
    assert!(log.finish().stop.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-REG-158
#[test]
fn a_standby_of_a_radar_session_begins_from_its_state() {
    roomy(a_standby_of_a_radar_session_begins_from_its_state_run);
}

fn a_standby_of_a_radar_session_begins_from_its_state_run() {
    let dir = scratch("radar-standby");
    let log = live(&dir, 25);
    let own = dir.join("standby");
    let fresh = || Ok(runtime());
    let followed = stand_by_from_state(runtime(), &fresh, &log, &own, None, None).unwrap();
    assert_eq!(
        followed.from.map(|from| from.0),
        Some(2),
        "{:?}",
        followed.said
    );
    // Every frame digest it made from the state on is the live engine's.
    assert!(
        followed.in_step() && followed.said.is_empty(),
        "{:?}",
        followed.said
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// How many aircraft the measured state has.
const MANY: u32 = 600;

/// Prints the size of the state of a session with [`MANY`] aircraft on two radars and the time the
/// loop spends writing it, and reads it back.
// REQ: OA-REG-158
#[test]
fn the_state_of_a_loaded_radar_session_is_measured_and_read_back() {
    roomy(the_state_of_a_loaded_radar_session_is_measured_and_read_back_run);
}

// Not `eprintln!`, which the harness keeps from a run that passes.
#[allow(clippy::explicit_write)]
fn the_state_of_a_loaded_radar_session_is_measured_and_read_back_run() {
    let many: Vec<Craft> = (0..MANY)
        .map(|k| Craft {
            address: 0xB0_0000 + k,
            place: (
                -0.5 + 0.04 * f64::from(k % 25),
                -0.6 + 0.05 * f64::from(k / 25),
            ),
            ..craft(0, 0.0, true, (k % 2 == 0).then_some(1), 0o1200)
        })
        .collect();
    let (written, beside) = flown(&many, 30);
    let begun = Instant::now();
    let bytes = encode_into(&written, &beside, Position::default(), Vec::new()).unwrap();
    let encoded = begun.elapsed();
    let radar = surveillance::surveillance_radar(&written.surveillance).unwrap();
    let mut part = Enc::new();
    radar.state_encode(&mut part).unwrap();
    // Written to the stream itself, so that a run that passes still says it.
    writeln!(
        std::io::stderr(),
        "radar state: {MANY} aircraft, {} bytes, of them radars {}, encoded in {} ms",
        bytes.len(),
        part.bytes.len(),
        encoded.as_millis()
    )
    .unwrap();
    let mut fresh = runtime();
    load(&mut fresh, &seal(bytes)).expect("read");
}
