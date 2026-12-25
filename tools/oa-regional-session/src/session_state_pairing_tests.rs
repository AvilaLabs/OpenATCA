//! A session that pairs runways written and read into a fresh one (OA-REG-155). Synthetic only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::crda_session::{parse_config, CrdaConfig};
use crate::input::{EventKind, Identity, NormalizedEvent, PositionAccuracy, SourceKind};
use crate::input_log::apply_input;
use crate::runtime::{
    regional_crda_config_sha256, regional_crda_frame, regional_enable_crda,
    regional_new_with_profile,
};
use crate::surveillance::rest_state::test_pairing_drawn;
use crate::surveillance::SurveillanceConfig;
use crate::ReceiptBatch;
use oa_wx::testenc::SMALL_VALID_S;

const S: i64 = 1_000_000_000;

fn runtime_at(centre_lat_e7: i32, centre_lon_e7: i32) -> RegionalRuntime {
    let model = crate::cli::synthetic_model().unwrap();
    let snapshot = oa_airspace::core::snapshot::encode(&model).unwrap();
    let config = SurveillanceConfig {
        centre_lat_e7,
        centre_lon_e7,
        range_nm: 40.0,
    };
    let profile = crate::runtime::DEFAULT_REGIONAL_RUN_PROFILE;
    let digest = oa_sha256::sha256(&snapshot);
    regional_new_with_profile(model, digest, *b"ZAU1", config, profile).unwrap()
}

fn step(second: i64, events: Vec<NormalizedEvent>) -> LogInput {
    LogInput::Step {
        batch: ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: (SMALL_VALID_S + second) * S,
            source_clock_regressions: 0,
            events,
        },
        stamp: crate::scale_recovery::second_stamp(u32::try_from(second).unwrap()),
    }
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
        let drawn = |runtime: &RegionalRuntime| test_pairing_drawn(&runtime.surveillance);
        assert_eq!(drawn(&self.fresh.0), drawn(&self.written.0));
        assert!(state(&self.fresh.0, &self.fresh.1) == state(&self.written.0, &self.written.1));
    }
}

/// A pair that crosses: the first approach flies west to 41.95 N, 87.9 W.
fn pairs(stagger_m: u32) -> CrdaConfig {
    let text = format!(
        "pair\nmode stagger {stagger_m}\n\
         approach 28R lat_e7=419500000 lon_e7=-879000000 course_mdeg=270000 length_m=10000 half_width_m=500 floor_ft=-2000 ceiling_ft=60000\n\
         approach 33 lat_e7=419600000 lon_e7=-879000000 course_mdeg=330000 length_m=8000 half_width_m=400 floor_ft=-2000 ceiling_ft=60000\n"
    );
    parse_config(text.as_bytes()).unwrap()
}

fn paired(stagger_m: u32) -> RegionalRuntime {
    let mut runtime = runtime_at(419_500_000, -878_500_000);
    regional_enable_crda(&mut runtime, &pairs(stagger_m)).unwrap();
    runtime
}

/// What the two aircraft report at `second`, west along the first approach at 80 m/s: one from
/// 5 km out at 1 s, one from 12.5 km, outside the approach until 32 s.
fn approaching(second: i64) -> Vec<NormalizedEvent> {
    [(0xAB_C101, 5_000), (0xAB_C102, 12_500)]
        .map(|(address, from_m)| {
            let out_m = from_m - 80 * (second - 1);
            NormalizedEvent {
                receipt_ns: (SMALL_VALID_S + second) * S,
                input_receipt_ns: (SMALL_VALID_S + second) * S,
                source_ns: (SMALL_VALID_S + second) * S,
                sequence: u64::try_from(second).unwrap() * 10 + u64::from(address & 3),
                source_message_id: None,
                source: SourceKind::Surveillance,
                identity: Identity {
                    flight_gufi: 0,
                    aircraft_address: address,
                },
                centre: *b"ZAU1",
                kind: EventKind::Position {
                    latitude_e7: 419_500_000,
                    longitude_e7: -879_000_000
                        + i32::try_from(out_m * 10_000_000 / 82_790).unwrap(),
                    altitude_ft: Some(3_000),
                    east_mmps: -80_000,
                    north_mmps: 0,
                    vertical_rate_fpm: Some(0),
                    track_callsign: None,
                    accuracy: PositionAccuracy::FIXED_10M,
                    squawk: None,
                },
            }
        })
        .to_vec()
}

/// A paired session that has flown 20 s.
fn pairing() -> (RegionalRuntime, Beside) {
    let (mut runtime, mut beside) = (paired(300), Beside::default());
    let sha256 = regional_crda_config_sha256(&runtime).unwrap();
    take(&mut runtime, &mut beside, &LogInput::CrdaConfig { sha256 });
    for second in 1..=20 {
        take(
            &mut runtime,
            &mut beside,
            &step(second, approaching(second)),
        );
    }
    (runtime, beside)
}

fn ghosts_of(runtime: &RegionalRuntime) -> Vec<u32> {
    let frame = regional_crda_frame(runtime).unwrap();
    frame.ghosts.iter().map(|ghost| ghost.address).collect()
}

// REQ: OA-REG-155
#[test]
fn a_session_with_a_runway_pairing_read_into_a_fresh_one_goes_on_as_the_written_one() {
    let written = pairing();
    let first = ghosts_of(&written.0);
    assert!(!first.is_empty());
    let mut two = Two::read(written, paired(300));
    assert_eq!(ghosts_of(&two.fresh.0), first);
    two.both(&|_| LogInput::ClearSelection);
    two.same();
    let (mut began, mut ended) = (false, false);
    for second in 21..=80 {
        two.both(&|_| step(second, approaching(second)));
        two.same();
        let now = ghosts_of(&two.fresh.0);
        began |= now.iter().any(|address| !first.contains(address));
        ended |= first.iter().any(|address| !now.contains(address));
    }
    assert!(began && ended, "began {began}, ended {ended}");
}

// REQ: OA-REG-155
#[test]
fn a_pairing_state_is_refused_by_a_session_with_another_pair_file_or_none() {
    let (written, beside) = pairing();
    let taken = state(&written, &beside);
    let none = runtime_at(419_500_000, -878_500_000);
    for mut other in [paired(400), none] {
        let refused = load(&mut other, &taken);
        assert!(
            matches!(&refused, Err(StateFault::Setup(why)) if why.contains("crda config")),
            "{:?}",
            refused.map(drop)
        );
    }
    // With no setup record to refuse it.
    let mut enc = Enc::new();
    pairing_frame_encode(written.crda.as_deref(), &mut enc);
    let mut other = paired(400);
    let mut without = runtime_at(419_500_000, -878_500_000);
    for (session, field) in [
        (&mut other, "crda.config"),
        (&mut without, "runway pairing"),
    ] {
        let read = pairing_frame_decode(session.crda.as_deref_mut(), &mut Dec::new(&enc.bytes));
        assert_eq!(read, Err(CodecError::BadValue(field)));
    }
}
