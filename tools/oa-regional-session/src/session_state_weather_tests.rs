//! A session that draws weather written, read into a fresh one, restarted from and
//! stood by (OA-REG-155). Synthetic only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::*;
use crate::input_log::apply_input;
use crate::input_log_file::{state_path, FileLog};
use crate::input_log_recover::{resume_from_state, NewLog};
use crate::runtime::{
    regional_adaptation_sha256, regional_new_with_profile, regional_stage_weather,
};
use crate::standby::{stand_by_from_state, LOG_FILE};
use crate::surveillance::rest_state::test_passed_over;
use crate::surveillance::{surveillance_set_view, surveillance_weather_layer, SurveillanceConfig};
use crate::weather::{store_of, WeatherFile, WeatherSetup};
use crate::ReceiptBatch;
use oa_wx::testenc::{gzip, message, Spec, SMALL_VALID_S};

const S: i64 = 1_000_000_000;

/// A new session over the files' grid.
fn runtime() -> RegionalRuntime {
    let model = crate::cli::synthetic_model().unwrap();
    let snapshot = oa_airspace::core::snapshot::encode(&model).unwrap();
    let config = SurveillanceConfig {
        centre_lat_e7: 398_000_000,
        centre_lon_e7: -997_000_000,
        range_nm: 40.0,
    };
    let profile = crate::runtime::DEFAULT_REGIONAL_RUN_PROFILE;
    let digest = oa_sha256::sha256(&snapshot);
    regional_new_with_profile(model, digest, *b"ZAU1", config, profile).unwrap()
}

/// A file valid `after` seconds past [`SMALL_VALID_S`], 0, 60 or 120.
fn picture(after: u32) -> Vec<u8> {
    let mut spec = Spec::small(64, 48);
    spec.time = match after {
        0 => spec.time,
        60 => (2026, 12, 20, 23, 59, 42),
        _ => (2026, 12, 21, 0, 0, 42),
    };
    let echo = move |col: u32, row: u32| ((col + after / 4) / 8 + row / 8).is_multiple_of(2);
    gzip(&message(&spec, &|col, row| echo(col, row).then_some(450)))
}

fn step(second: i64) -> LogInput {
    LogInput::Step {
        batch: ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: (SMALL_VALID_S + second) * S,
            source_clock_regressions: 0,
            events: Vec::new(),
        },
        stamp: crate::scale_recovery::second_stamp(u32::try_from(second).unwrap()),
    }
}

/// Stages the grid of `bytes`, as the watch does, and gives the record of the file.
fn weather_file(runtime: &mut RegionalRuntime, bytes: &[u8]) -> LogInput {
    let sha256 = oa_sha256::sha256(bytes);
    regional_stage_weather(runtime, sha256, crate::weather_watch::decode(bytes));
    LogInput::WeatherFile(WeatherFile {
        size: bytes.len() as u64,
        sha256,
        stored: true,
    })
}

fn take(runtime: &mut RegionalRuntime, beside: &mut Beside, input: &LogInput) -> Evidence {
    let evidence = apply_input(runtime, input).evidence;
    assert!(!matches!(evidence, Evidence::Refused(_)), "{evidence:?}");
    beside.setup.note(input, &evidence);
    evidence
}

fn state(runtime: &RegionalRuntime, beside: &Beside) -> Vec<u8> {
    encode(runtime, beside, Position::default()).expect("a state")
}

fn load(runtime: &mut RegionalRuntime, bytes: &[u8]) -> Result<Beside, StateFault> {
    decode(bytes, runtime, &mut InputSide::none(), &|_| true).map(|(beside, _)| beside)
}

/// The written session and one read from its state, each given the same input.
struct Two {
    written: (RegionalRuntime, Beside),
    fresh: (RegionalRuntime, Beside),
}

impl Two {
    fn read(written: (RegionalRuntime, Beside), mut fresh: RegionalRuntime) -> Two {
        let taken = state(&written.0, &written.1);
        let beside = load(&mut fresh, &taken).expect("read");
        assert!(state(&fresh, &beside) == taken);
        let fresh = (fresh, beside);
        Two { written, fresh }
    }

    fn both(&mut self, input: &dyn Fn(&mut RegionalRuntime) -> LogInput) {
        let [said, again] = [&mut self.written, &mut self.fresh].map(|(runtime, beside)| {
            let input = input(runtime);
            take(runtime, beside, &input)
        });
        assert_eq!(again, said);
    }

    fn same(&self) {
        let layer =
            |runtime: &RegionalRuntime| surveillance_weather_layer(&runtime.surveillance).cloned();
        assert_eq!(layer(&self.fresh.0), layer(&self.written.0));
        assert!(state(&self.fresh.0, &self.fresh.1) == state(&self.written.0, &self.written.1));
    }
}

/// A session with a file held, one that waits, one refused and a trouble on, after its cutoff
/// at 99 s.
fn drawing() -> (RegionalRuntime, Beside) {
    let (mut runtime, mut beside) = (runtime(), Beside::default());
    let setup = LogInput::WeatherSetup(WeatherSetup::new(oa_wx::Mode::EnRoute));
    take(&mut runtime, &mut beside, &setup);
    for second in [1, 10, 50, 99] {
        if second == 10 {
            let held = weather_file(&mut runtime, &picture(0));
            take(&mut runtime, &mut beside, &held);
        }
        take(&mut runtime, &mut beside, &step(second));
    }
    let waits = weather_file(&mut runtime, &picture(60));
    take(&mut runtime, &mut beside, &waits);
    let refused = weather_file(&mut runtime, b"not a file");
    take(&mut runtime, &mut beside, &refused);
    let trouble = LogInput::WeatherTrouble {
        trouble: oa_wx::Trouble::Directory,
        on: true,
    };
    take(&mut runtime, &mut beside, &trouble);
    (runtime, beside)
}

// REQ: OA-REG-155
#[test]
fn a_session_with_weather_read_into_a_fresh_one_goes_on_as_the_written_one() {
    // Derivation: a redraw first, then 60 cutoffs ten seconds apart: the waiting file is judged,
    // the trouble ends and the refusal stands, a newer file comes at 200 s and is stale by 700 s.
    let mut two = Two::read(drawing(), runtime());
    two.both(&|_| LogInput::ClearSelection);
    two.same();
    for k in 0..60 {
        let second = 100 + 10 * k;
        if k == 2 {
            two.both(&|_| LogInput::WeatherTrouble {
                trouble: oa_wx::Trouble::Directory,
                on: false,
            });
        }
        if k == 10 {
            two.both(&|runtime| weather_file(runtime, &picture(120)));
        }
        two.both(&|_| step(second));
        two.same();
        let layer = surveillance_weather_layer(&two.fresh.0.surveillance).unwrap();
        assert_eq!(layer.refused, k < 10, "{second} s: {}", layer.text);
    }
    let layer = surveillance_weather_layer(&two.fresh.0.surveillance).unwrap();
    assert_eq!(layer.freshness, oa_wx::Freshness::Stale);
}

// REQ: OA-REG-155
#[test]
fn a_view_moved_after_the_reading_cuts_the_read_file_as_the_written_one() {
    let mut two = Two::read(drawing(), runtime());
    for runtime in [&mut two.written.0, &mut two.fresh.0] {
        let view = &mut runtime.surveillance;
        surveillance_set_view(view, 398_000_000, -997_000_000, 100.0).unwrap();
    }
    two.both(&|_| step(110));
    two.same();
    let layer = surveillance_weather_layer(&two.fresh.0.surveillance).unwrap();
    assert!(!layer.cells.is_empty());
}

// The watch is not in the state: a session that goes on is given again the files still in its
// directory.
// REQ: OA-REG-155
#[test]
fn a_file_given_again_after_the_reading_is_passed_over_and_changes_no_picture() {
    let (mut session, mut beside) = drawing();
    take(&mut session, &mut beside, &step(100));
    let mut two = Two::read((session, beside), runtime());
    let before = test_passed_over(&two.fresh.0.surveillance).unwrap();
    let again = weather_file(&mut two.fresh.0, &picture(0));
    take(&mut two.fresh.0, &mut two.fresh.1, &again);
    let layers = [&mut two.written, &mut two.fresh].map(|(runtime, beside)| {
        take(runtime, beside, &step(110));
        surveillance_weather_layer(&runtime.surveillance).cloned()
    });
    assert_eq!(layers[1], layers[0]);
    let after = test_passed_over(&two.fresh.0.surveillance).unwrap();
    assert_eq!(after, before + 1);
}

/// An empty directory of the test's own.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A live engine with weather whose log has gone on in new files at 300 s and 600 s, each with a
/// state, and 25 s more, a file of them after the last state. Also its last frame's layer.
fn live(dir: &Path) -> (PathBuf, oa_wx::Layer) {
    let mut runtime = runtime();
    let path = dir.join("live.oalog");
    let store = store_of(&path);
    std::fs::create_dir_all(&store).unwrap();
    let mut log = FileLog::create(&path, regional_adaptation_sha256(&runtime)).unwrap();
    log.go_on_in_new_files();
    log.go_on_at_frame_out();
    crate::input_log_audit::start(&mut log, &mut runtime).unwrap();
    let setup = LogInput::WeatherSetup(WeatherSetup::new(oa_wx::Mode::EnRoute));
    log.apply(&mut runtime, &setup);
    log.sync_beside_step();
    log.set_behind_after_for_test(u64::MAX);
    for second in 1..=625 {
        let after = match second {
            10 => Some(0),
            400 => Some(60),
            610 => Some(120),
            _ => None,
        };
        if let Some(after) = after {
            let bytes = picture(after);
            let name = oa_sha256::to_hex(&oa_sha256::sha256(&bytes));
            std::fs::write(store.join(name), &bytes).unwrap();
            let file = weather_file(&mut runtime, &bytes);
            log.apply(&mut runtime, &file);
        }
        log.apply(&mut runtime, &step(second));
        log.frame_out(&mut runtime);
        let until = Instant::now() + Duration::from_secs(60);
        while !log.states_for_test().0 {
            assert!(Instant::now() < until, "the state thread");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    assert!(state_path(&path, 1).exists() && state_path(&path, 2).exists());
    assert!(log.finish().stop.is_none());
    let layer = surveillance_weather_layer(&runtime.surveillance).unwrap();
    assert_eq!(layer.valid_s, Some(SMALL_VALID_S + 120));
    (path, layer.clone())
}

// REQ: OA-REG-155
#[test]
fn a_weather_session_is_restarted_from_its_state_with_the_files_after_it() {
    let dir = scratch("weather-restart");
    let (old, layer) = live(&dir);
    let own = dir.join("own");
    std::fs::create_dir(&own).unwrap();
    let (side, fresh) = (|| InputSide::in_dir(&own), || Ok(runtime()));
    let new = NewLog {
        path: &own.join(LOG_FILE),
        side: &side,
        fresh: &fresh,
    };
    let mut restarted = runtime();
    let (log, resumed) = resume_from_state(&old, None, &new, &mut restarted).unwrap();
    assert_eq!(
        resumed.from.map(|from| from.0),
        Some(2),
        "{:?}",
        resumed.said
    );
    assert!(resumed.said.is_empty(), "{:?}", resumed.said);
    let shown = surveillance_weather_layer(&restarted.surveillance);
    assert_eq!(shown, Some(&layer));
    assert!(log.finish().stop.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-REG-155
#[test]
fn a_standby_of_a_weather_session_begins_from_its_state() {
    let dir = scratch("weather-standby");
    let (log, _) = live(&dir);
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
