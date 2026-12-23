//! What crowding does to the data blocks of aircraft in an alert, and how long a frame of them takes to
//! place, over made-up aircraft. The numbers are printed and not judged: both are run by hand or by
//! the two-sided job of `measure.yml`, in release:
//! `cargo test -p oa-regional-measure --release --test alerting_blocks -- --ignored --nocapture`.
//! It names nothing an earlier commit lacks, so the job can run it on both of its sides.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_display::core::list::{list_new, DisplayList};
use oa_display::core::project::{projection_new, Projection};
use oa_display::core::traffic::{
    block_span, block_spans_new, build_traffic_marked, targets_columns, targets_new, targets_push,
    traffic_caps, AlertState, BlockAlertMark, BlockMarks, BlockSpans, Flash, Target, TargetSet,
    TrafficBlockDetail, TrafficBlockPolicy, TrafficGround, DEFAULT_STYLE, IDENT_OBSERVED,
    MAX_TRAIL, NO_REACQ, NO_U16, T_LOW_QUALITY,
};
use oa_reference_display::block_grid::{BlockGrid, BLOCK_GRID_TEXT_ENTRIES};
use oa_reference_display::declutter::{declutter_blocks, BlockCounts, BlockPass};
use std::sync::Mutex;
use std::time::Instant;

/// Held by each test for its whole run: two at once would time each other.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

const CENTRE: (i32, i32) = (410_000_000, -870_000_000);

/// Aircraft at scattered places, one in `alerting` of them with an unacknowledged conflict alert and
/// one in four of low quality.
struct Crowd {
    projection: Projection,
    set: TargetSet,
    alerts: Vec<BlockAlertMark>,
    policy: Vec<TrafficBlockPolicy>,
    in_alert: usize,
}

/// A number from minus `half` up to `half`.
fn within(state: &mut u64, half: i64) -> i32 {
    *state = state
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    i32::try_from(i64::try_from(*state >> 33).unwrap() % (2 * half) - half).unwrap()
}

fn crowd(
    state: &mut u64,
    count: usize,
    in_alert: usize,
    projection: Projection,
    half: (i64, i64),
    detail: TrafficBlockDetail,
) -> Crowd {
    let mut set = targets_new(count).unwrap();
    let (mut alerts, mut policy) = (Vec::new(), Vec::new());
    for index in 0..count {
        let address = 0x10_0000 + u32::try_from(index).unwrap();
        let mut callsign = [0u8; 8];
        let name = format!("TST{index:03}");
        callsign[..name.len()].copy_from_slice(name.as_bytes());
        targets_push(
            &mut set,
            &Target {
                lat_e7: CENTRE.0 + within(state, half.0),
                lon_e7: CENTRE.1 + within(state, half.1),
                alt_ft: 27_000,
                addr: address,
                ident: 0o1200,
                ident_age_s: 3,
                ident_state: IDENT_OBSERVED,
                r95_m: 500.0,
                trail: [(0, 0); MAX_TRAIL],
                callsign,
                track_ddeg: NO_U16,
                gs_dkt: 4_200,
                reacq_age_s: NO_REACQ,
                meas_age_s: 0,
                flags: if index % 4 == 0 { T_LOW_QUALITY } else { 0 },
                vrate_fpm: 0,
                trail_len: 0,
            },
        )
        .unwrap();
        if index % in_alert == 0 {
            alerts.push(BlockAlertMark {
                address,
                conflict: AlertState::Unacknowledged,
                terrain: AlertState::None,
                altitude: AlertState::None,
                route: AlertState::None,
                sua: AlertState::None,
                conflict_grade: 0,
            });
        }
        policy.push(TrafficBlockPolicy {
            address,
            detail,
            flight_callsign: (detail == TrafficBlockDetail::Full).then_some(callsign),
            ground: TrafficGround::NotReported,
            flight_plan_in_doubt: false,
            identity_claims: 0,
            assigned_ft: None,
            interim_ft: None,
            owner_unit: None,
        });
    }
    Crowd {
        projection,
        set,
        alerts,
        policy,
        in_alert,
    }
}

/// The blocks as the traffic build draws them in this half of the flash.
fn draw(crowd: &Crowd, flash: Flash) -> (DisplayList, BlockSpans) {
    let count = crowd.policy.len();
    let mut list = list_new(traffic_caps(count, &DEFAULT_STYLE).unwrap()).unwrap();
    let mut spans = block_spans_new(count);
    build_traffic_marked(
        &mut list,
        &crowd.projection,
        &oa_geo::wgs84(),
        &crowd.set,
        &DEFAULT_STYLE,
        &mut spans,
        &BlockMarks {
            alerts: &crowd.alerts,
            policy: Some(&crowd.policy),
            flash,
            ..BlockMarks::default()
        },
    )
    .unwrap();
    (list, spans)
}

/// The `passes` a frame takes over the blocks.
fn place(
    crowd: &Crowd,
    (list, spans): &mut (DisplayList, BlockSpans),
    grid: &mut BlockGrid,
    passes: usize,
) {
    let mut groups = Vec::new();
    for _ in 0..passes {
        declutter_blocks(
            list,
            &BlockPass {
                projection: &crowd.projection,
                targets: &targets_columns(&crowd.set),
                symbol_only: &[],
                spans,
                obstacle_start: None,
                obstacle_rects: 0..0,
                keep_out: (0, 0),
            },
            &mut groups,
            &mut BlockCounts::default(),
            grid,
        )
        .unwrap();
    }
}

fn row_text(list: &DisplayList, row: usize) -> &str {
    let (start, len) = (list.texts.start[row] as usize, list.texts.len[row] as usize);
    &list.text[start..start + len]
}

/// Of the blocks placed: in an alert with the altitude, without it, with no block, then the others
/// with a block and with none.
fn count_blocks(crowd: &Crowd, (list, spans): &(DisplayList, BlockSpans)) -> [usize; 5] {
    let mut counts = [0; 5];
    for index in 0..crowd.policy.len() {
        let (start, rows) = block_span(spans, index).unwrap();
        let texts = || (start..start + rows).map(|row| row_text(list, row));
        let placed = texts().any(|text| !text.is_empty());
        let altitude = texts().any(|text| text.starts_with("270"));
        let kind = match (index % crowd.in_alert == 0, placed, altitude) {
            (true, true, true) => 0,
            (true, true, false) => 1,
            (true, false, _) => 2,
            (false, true, _) => 3,
            (false, false, _) => 4,
        };
        counts[kind] += 1;
    }
    counts
}

// How many aircraft in an alert keep their altitude, lose it, and have no block at all, in 25 made-up
// scenes of each size on 800 by 600, one aircraft in three in an alert.
// REQ: OA-DSP-085
#[test]
#[ignore = "prints the counts of crowded alerting blocks; run on request"]
fn the_blocks_of_aircraft_in_an_alert_by_how_crowded_the_scope_is() {
    let _alone = ONE_AT_A_TIME.lock();
    for detail in [TrafficBlockDetail::Full, TrafficBlockDetail::AltitudeOnly] {
        for count in [50, 100, 200, 400] {
            for flash in [Flash::On, Flash::Off] {
                let mut sums = [0; 5];
                let mut state = 12_345;
                for _ in 0..25 {
                    let view = projection_new(CENTRE.0, CENTRE.1, 180.0, 800, 600, 104).unwrap();
                    let half = (20_000_000, 30_000_000);
                    let crowd = crowd(&mut state, count, 3, view, half, detail);
                    let mut drawn = draw(&crowd, flash);
                    let mut grid =
                        BlockGrid::new(count, 800, 600, BLOCK_GRID_TEXT_ENTRIES).unwrap();
                    place(&crowd, &mut drawn, &mut grid, 1);
                    for (sum, more) in sums.iter_mut().zip(count_blocks(&crowd, &drawn)) {
                        *sum += more;
                    }
                }
                let [altitude, without, none, others, others_none] = sums;
                println!(
                    "blocks {detail:?} {count} {flash:?}: in an alert {altitude} with the altitude, {without} \
                     without, {none} with no block; others {others} placed, {others_none} not"
                );
            }
        }
    }
}

// The median and the longest of 21 frames, milliseconds, with every aircraft in an alert and with one in
// ten: the draw of the traffic list, then the two passes of a frame over its blocks.
// REQ: OA-DSP-085
#[test]
#[ignore = "prints the time of a frame of alerting blocks; run on request"]
fn the_time_of_a_frame_of_alerting_blocks() {
    let _alone = ONE_AT_A_TIME.lock();
    for (count, width, height) in [(1_000, 1_920, 1_080), (5_000, 3_840, 2_160)] {
        for in_alert in [1, 10] {
            for (place_name, half) in [
                ("scattered", (28_000_000, 50_000_000)),
                ("crowded", (8_388_608, 8_388_608)),
                ("piled", (1, 1)),
            ] {
                let view = projection_new(CENTRE.0, CENTRE.1, 180.0, width, height, 0).unwrap();
                let detail = TrafficBlockDetail::Full;
                let crowd = crowd(&mut 12_345, count, in_alert, view, half, detail);
                let mut grid =
                    BlockGrid::new(count, width, height, BLOCK_GRID_TEXT_ENTRIES).unwrap();
                let (mut draws, mut places) = (Vec::new(), Vec::new());
                for frame in 0..21 {
                    let flash = if frame % 2 == 0 {
                        Flash::On
                    } else {
                        Flash::Off
                    };
                    let start = Instant::now();
                    let mut drawn = draw(&crowd, flash);
                    let drawn_at = start.elapsed();
                    place(&crowd, &mut drawn, &mut grid, 2);
                    draws.push(drawn_at.as_micros());
                    places.push((start.elapsed() - drawn_at).as_micros());
                }
                let text = |times: &mut Vec<u128>| {
                    times.sort_unstable();
                    let ms = |us: u128| format!("{}.{:02}", us / 1_000, us % 1_000 / 10);
                    format!(
                        "{} {}",
                        ms(times[times.len() / 2]),
                        ms(times[times.len() - 1])
                    )
                };
                println!(
                    "frame {count} aircraft, one in {in_alert} in an alert, {place_name}: draw {} place {}",
                    text(&mut draws),
                    text(&mut places)
                );
            }
        }
    }
}
