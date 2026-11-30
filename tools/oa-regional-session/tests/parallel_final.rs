//! Shell integration check: synthetic sensor measurements pass through the public tracker and
//! the tracker output, rather than truth points, feeds the parallel-final monitor.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use oa_runway::final_monitor::{
    prepare_centerline_pair, update, FinalAlertBuffer, FinalMonitorConfig, FinalMonitorState,
    FinalSeverity, PredictedTracks, RunwayFinalSelection, UpdateError,
    DEFAULT_CENTERLINE_EXTENSION_M, DEFAULT_CONFIG, DEGRADED_AFTER_NS,
};
use oa_runway::plane::{plane_new, to_local, Geo, Local};
use oa_runway::runway::{build_runway, DeclaredFt, EndInput, Runway, RunwayInput};
use oa_sensorsim::plots::{plots_len, plots_row, Plot, Plots};
use oa_sensorsim::profile::{RadarProfile, EARTH_K_STANDARD, MODE_S_ATC302};
use oa_sensorsim::radar::{simulate_radar, RadarSite as SimRadarSite, SimStats};
use oa_track::radar::{plot_convert, radar_geom, RadarPlot, RadarSite, NO_BIAS};
use oa_track::synth_truth::{build_synthetic_truth, Seg, Traj};
use oa_track::{
    output_clear, output_len, output_new, tracker_new, tracker_update, TrackOutput, Tracker,
    TrackerConfig, DEFAULT_CONFIG as TRACKER,
};

const EPOCH_NS: i64 = 1_700_000_000_000_000_000;
const DEFAULT_SENSOR_PERIOD_NS: i64 = 1_200_000_000;
const TERMINAL_SENSOR_PERIOD_NS: i64 = 4_800_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScanTimingFixture {
    BeamCrossing,
    ExactRadial,
}

fn end(name: &'static str, alignment: f64, lat: f64, lon: f64) -> EndInput<'static> {
    EndInput {
        name,
        true_alignment_deg: Some(alignment),
        position: Some(Geo {
            lat_deg: lat,
            lon_deg: lon,
        }),
        displaced_position: None,
        displaced_len_ft: None,
        elev_ft: None,
        displaced_elev_ft: None,
        declared: DeclaredFt::default(),
        cifp_threshold: None,
    }
}

fn kord_pair(
    config: FinalMonitorConfig,
) -> (
    oa_runway::plane::Plane,
    Runway,
    Runway,
    oa_runway::final_monitor::FinalPair,
) {
    let plane = plane_new(41.97694027, -87.90814972).expect("pinned KORD reference point");
    // Public NASR APT_RWY_END fixture values, cycle 2026-10-29; these are source facts, not a
    // procedure fix. The monitor's outer endpoints are explicitly derived from the centerlines.
    let r27r = build_runway(
        &plane,
        &RunwayInput {
            length_ft: Some(7_500.0),
            width_ft: Some(150.0),
            a: end("27R", 270.0, 42.0028308, -87.89908325),
            b: end("09L", 90.0, 42.00283205, -87.92667608),
        },
    )
    .expect("KORD public 09L/27R runway");
    let r27l = build_runway(
        &plane,
        &RunwayInput {
            length_ft: Some(11_260.0),
            width_ft: Some(150.0),
            a: end("27L", 270.0, 41.98390033, -87.89015488),
            b: end("09R", 90.0, 41.98389366, -87.93156908),
        },
    )
    .expect("KORD public 09R/27L runway");
    let pair = prepare_centerline_pair(
        RunwayFinalSelection {
            runway_id: 27_001,
            runway: &r27r,
            end_name: *b"27R",
        },
        RunwayFinalSelection {
            runway_id: 27_002,
            runway: &r27l,
            end_name: *b"27L",
        },
        DEFAULT_CENTERLINE_EXTENSION_M,
        config,
    )
    .expect("pinned parallel centerlines");
    (plane, r27r, r27l, pair)
}

fn synthetic_truth(
    pair: oa_runway::final_monitor::FinalPair,
    timing: ScanTimingFixture,
) -> oa_truth::Truth {
    let reference = oa_geo::aeqd::frame_new(41.97694027, -87.90814972);
    let cross = -(pair.ntz_half_width_m + 500.0);
    let (along, cross, heading, speed_mps) = match timing {
        ScanTimingFixture::BeamCrossing => (
            -3_500.0,
            cross,
            (pair.axis_east * 0.866_025_403_784_438_6 + pair.normal_east * 0.5)
                .atan2(pair.axis_north * 0.866_025_403_784_438_6 + pair.normal_north * 0.5)
                .to_degrees()
                .rem_euclid(360.0),
            130.0,
        ),
        ScanTimingFixture::ExactRadial => (
            0.0,
            cross,
            pair.normal_east
                .atan2(pair.normal_north)
                .to_degrees()
                .rem_euclid(360.0),
            50.0,
        ),
    };
    let east = pair.origin.east_m + pair.axis_east * along + pair.normal_east * cross;
    let north = pair.origin.north_m + pair.axis_north * along + pair.normal_north * cross;
    let (lat, lon) = oa_geo::aeqd::unproject(&reference, east, north).expect("synthetic start");
    build_synthetic_truth(
        lat,
        lon,
        EPOCH_NS,
        &[Traj {
            addr: 0xA00001,
            t0_s: 0.0,
            x0: 0.0,
            y0: 0.0,
            heading_deg: heading,
            speed_mps,
            alt_ft: 3_000.0,
            segs: vec![Seg {
                dur_s: 60.0,
                turn_dps: 0.0,
                vrate_fpm: 0.0,
            }],
        }],
    )
    .expect("synthetic truth")
}

// Shared implementation exercised by both named sensor-cadence tests below.
// HAZARD: HZ-CA-001, HZ-NET-STATE-001
struct ScenarioConfig {
    sensor_period_ns: i64,
    monitor_update_ns: u64,
    minimum_reports: usize,
    timing: ScanTimingFixture,
}

struct Scenario {
    config: ScenarioConfig,
    plane: oa_runway::plane::Plane,
    pair: oa_runway::final_monitor::FinalPair,
    plots: Plots,
    sim_stats: SimStats,
    sensor_site: RadarSite,
    sensor_geom: oa_track::radar::RadarGeom,
}

fn prepare_scenario(config: ScenarioConfig) -> Scenario {
    let monitor_config = FinalMonitorConfig {
        update_ns: config.monitor_update_ns,
        ..DEFAULT_CONFIG
    };
    let (plane, _r27r, _r27l, mut pair) = kord_pair(monitor_config);
    if config.timing == ScanTimingFixture::ExactRadial {
        // Place the final zone north of the sensor and make the flight course radial from it.
        // This preserves real simulated timestamps while producing one report each revolution.
        pair.origin = Local {
            east_m: 0.0,
            north_m: 10_000.0,
        };
        pair.axis_east = 1.0;
        pair.axis_north = 0.0;
        pair.normal_east = 0.0;
        pair.normal_north = 1.0;
    }
    let truth = synthetic_truth(pair, config.timing);
    // Keep this deterministic scenario focused on pipeline timing, not detection-probability
    // luck. Geometry/noise remain the named Mode S profile; the explicit synthetic run sets
    // detection to 1 and false/split rates to zero so the test has no silently lost target work.
    let profile = RadarProfile {
        pd: 1.0,
        // The tracker cannot convert a first report without Mode C before association; keep
        // altitude present so this synthetic pipeline test measures end-to-end detector behavior.
        pd_alt: 1.0,
        false_rate: 0.0,
        split_rate: 0.0,
        ..MODE_S_ATC302
    };
    let simulated_site = SimRadarSite {
        lat_deg: 41.97694027,
        lon_deg: -87.90814972,
        height_m: 207.264,
        rotation_period_s: config.sensor_period_ns as f64 / 1_000_000_000.0,
        // Avoid solving a fixed radial bearing at the revolution boundary.
        initial_az_deg: match config.timing {
            ScanTimingFixture::BeamCrossing => 0.0,
            ScanTimingFixture::ExactRadial => 15.0,
        },
        epoch_ns: EPOCH_NS,
        coverage_range_m: 60.0 * 1_852.0,
        earth_k: EARTH_K_STANDARD,
        profile,
        bias_range_m: 0.0,
        bias_az_deg: 0.0,
        split_dr_m: 0.0,
        split_daz_deg: 0.0,
        sac: 1,
        sic: 1,
    };
    let revolutions = 60_000_000_000_i64 / config.sensor_period_ns;
    let simulation_duration_ns = revolutions
        .checked_mul(config.sensor_period_ns)
        .expect("bounded synthetic simulation duration");
    let simulation_end_ns = EPOCH_NS
        .checked_add(simulation_duration_ns)
        .expect("bounded synthetic simulation end");
    let (plots, sim_stats) = simulate_radar(
        &truth,
        &simulated_site,
        0xA2_2026,
        EPOCH_NS,
        simulation_end_ns,
    )
    .expect("bounded synthetic radar scans");
    assert_eq!(sim_stats.aircraft, 1);
    assert!(
        sim_stats.missed == 0 && sim_stats.unsolved == 0 && sim_stats.no_truth == 0,
        "simulator did not produce a complete set of true plots: timing={:?}, window=[{EPOCH_NS},{simulation_end_ns}) duration_ns={simulation_duration_ns} revolutions={revolutions}, stats={sim_stats:?}",
        config.timing
    );
    let sensor_site = RadarSite {
        lat_deg: simulated_site.lat_deg,
        lon_deg: simulated_site.lon_deg,
        height_m: simulated_site.height_m,
        sigma_range_m: profile.range_sigma_m,
        sigma_az_deg: profile.az_sigma_deg,
        range_quantum_m: profile.range_quantum_m,
        alt_quantum_ft: profile.alt_quantum_ft as u16,
        period_ns: config.sensor_period_ns,
        epoch_ns: EPOCH_NS,
        sensor: 1,
    };
    let tracker_config = TrackerConfig {
        expected_interval_ns: config.sensor_period_ns,
        init_interval_ns: config.sensor_period_ns,
        init_confirm_window_ns: 3 * config.sensor_period_ns,
        ..TRACKER
    };
    assert_eq!(tracker_config.expected_interval_ns, sensor_site.period_ns);
    assert_eq!(tracker_config.init_interval_ns, sensor_site.period_ns);
    assert_eq!(tracker_config.init_m, 2);
    assert_eq!(tracker_config.init_n, 3);
    Scenario {
        config,
        plane,
        pair,
        sensor_geom: radar_geom(&sensor_site),
        sensor_site,
        plots,
        sim_stats,
    }
}

struct Pipeline {
    tracker: Tracker,
    output: TrackOutput,
    monitor: FinalMonitorState,
    alert_addresses: [u32; 1],
    pair_ids: [oa_runway::final_monitor::FinalPairId; 1],
    severities: [FinalSeverity; 1],
    lat_e7: [i32; 1],
    lon_e7: [i32; 1],
    seconds_to_entry_milli: [u32; 1],
    report_times: Vec<i64>,
    last_report: Option<i64>,
    caution_at: Option<i64>,
    warning_at: Option<i64>,
    true_plots: usize,
    unconfirmed_first_report_rows: u64,
    empty_confirmed_tracker_outputs: u64,
    malformed_plot_rows: u64,
    conversion_refusals: u64,
    missing_tracker_addresses: u64,
    unprojectable_tracker_rows: u64,
    monitor_calls: u64,
    monitor_due_updates: u64,
    monitor_degraded_due_updates: u64,
    monitor_not_due_updates: u64,
    monitor_examined_rows: u64,
    monitor_alert_rows: u64,
    monitor_bad_input_refusals: u64,
    monitor_capacity_refusals: u64,
    monitor_clock_refusals: u64,
    monitor_degraded_updates: u64,
    monitor_expected_degraded_updates: u64,
    previous_monitor_input_ns: Option<u64>,
}

impl Pipeline {
    fn new(scenario: &Scenario) -> Self {
        let tracker_config = TrackerConfig {
            expected_interval_ns: scenario.config.sensor_period_ns,
            init_interval_ns: scenario.config.sensor_period_ns,
            init_confirm_window_ns: 3 * scenario.config.sensor_period_ns,
            ..TRACKER
        };
        Self {
            tracker: tracker_new(&tracker_config).expect("sensor-cadence tracker config"),
            output: output_new(4096),
            monitor: FinalMonitorState::new(),
            alert_addresses: [0_u32; 1],
            pair_ids: [scenario.pair.id; 1],
            severities: [FinalSeverity::Caution; 1],
            lat_e7: [0_i32; 1],
            lon_e7: [0_i32; 1],
            seconds_to_entry_milli: [0_u32; 1],
            report_times: Vec::with_capacity(plots_len(&scenario.plots)),
            last_report: None,
            caution_at: None,
            warning_at: None,
            true_plots: 0,
            unconfirmed_first_report_rows: 0,
            empty_confirmed_tracker_outputs: 0,
            malformed_plot_rows: 0,
            conversion_refusals: 0,
            missing_tracker_addresses: 0,
            unprojectable_tracker_rows: 0,
            monitor_calls: 0,
            monitor_due_updates: 0,
            monitor_degraded_due_updates: 0,
            monitor_not_due_updates: 0,
            monitor_examined_rows: 0,
            monitor_alert_rows: 0,
            monitor_bad_input_refusals: 0,
            monitor_capacity_refusals: 0,
            monitor_clock_refusals: 0,
            monitor_degraded_updates: 0,
            monitor_expected_degraded_updates: 0,
            previous_monitor_input_ns: None,
        }
    }

    fn process_plot(&mut self, plot: Plot, scenario: &Scenario) {
        if plot.addr != 0xA00001 {
            return;
        }
        self.true_plots += 1;
        if let Some(previous) = self.last_report {
            self.report_times.push(plot.time_ns - previous);
        }
        self.last_report = Some(plot.time_ns);
        let sensor_plot = RadarPlot {
            time_ns: plot.time_ns,
            range_m: plot.range_m,
            az_deg: plot.az_deg,
            alt_ft: plot.alt_ft,
            addr: plot.addr,
            // The simulator's truth label is carried only as the tracker's non-decision label.
            label: plot.truth_addr,
            mode_a: plot.mode_a,
        };
        let measurement = match plot_convert(
            &scenario.sensor_geom,
            &scenario.sensor_site,
            &sensor_plot,
            &NO_BIAS,
            None,
            sensor_plot.addr,
        ) {
            Ok(converted) => converted.m,
            Err(_) => {
                self.conversion_refusals += 1;
                return;
            }
        };
        output_clear(&mut self.output);
        tracker_update(&mut self.tracker, &measurement, &mut self.output);
        let rows = output_len(&self.output);
        if rows == 0 {
            // The tracker deliberately does not expose a one-hit tentative track. This first
            // report is still processed; it is not a lost sensor sample or a monitor refusal.
            if self.true_plots == 1 {
                self.unconfirmed_first_report_rows += 1;
            } else {
                self.empty_confirmed_tracker_outputs += 1;
            }
            return;
        }
        let Some(row) = (0..rows).find(|&row| {
            self.output
                .addr
                .get(row)
                .is_some_and(|address| *address == measurement.addr)
        }) else {
            self.missing_tracker_addresses += 1;
            return;
        };
        self.consume_tracker_row(row, measurement, scenario);
    }

    fn consume_tracker_row(
        &mut self,
        row: usize,
        measurement: oa_track::Measurement,
        scenario: &Scenario,
    ) {
        let row_addr = self.output.addr[row];
        let Some(local) = to_local(
            &scenario.plane,
            Geo {
                lat_deg: f64::from(self.output.lat_e7[row]) / 10_000_000.0,
                lon_deg: f64::from(self.output.lon_e7[row]) / 10_000_000.0,
            },
        ) else {
            self.unprojectable_tracker_rows += 1;
            return;
        };
        let report_ns = u64::try_from(measurement.toa_ns).expect("nonnegative sensor time");
        let expected_degraded = self
            .previous_monitor_input_ns
            .is_some_and(|previous| report_ns.saturating_sub(previous) > DEGRADED_AFTER_NS);
        let east = [local.east_m];
        let north = [local.north_m];
        let vx = [f64::from(self.output.vel_east_mps[row])];
        let vy = [f64::from(self.output.vel_north_mps[row])];
        let r95 = [oa_track::r95_m_of(&self.output.pos_cov_m2[row])];
        let addresses = [row_addr];
        let lats = [self.output.lat_e7[row]];
        let lons = [self.output.lon_e7[row]];
        let result = update(
            scenario.pair,
            &mut self.monitor,
            report_ns,
            report_ns,
            PredictedTracks {
                addresses: &addresses,
                east_m: &east,
                north_m: &north,
                velocity_east_mps: &vx,
                velocity_north_mps: &vy,
                r95_m: &r95,
                lat_e7: &lats,
                lon_e7: &lons,
            },
            FinalAlertBuffer {
                addresses: &mut self.alert_addresses,
                pair_ids: &mut self.pair_ids,
                severity: &mut self.severities,
                lat_e7: &mut self.lat_e7,
                lon_e7: &mut self.lon_e7,
                seconds_to_entry_milli: &mut self.seconds_to_entry_milli,
            },
        );
        self.record_monitor_result(result, expected_degraded, report_ns, measurement.toa_ns);
    }

    fn record_monitor_result(
        &mut self,
        result: Result<oa_runway::final_monitor::UpdateResult, UpdateError>,
        expected_degraded: bool,
        report_ns: u64,
        measurement_time_ns: i64,
    ) {
        let result = match result {
            Ok(result) => result,
            Err(UpdateError::BadInput) => {
                self.monitor_bad_input_refusals += 1;
                return;
            }
            Err(UpdateError::Capacity) => {
                self.monitor_capacity_refusals += 1;
                return;
            }
            Err(UpdateError::ClockRegression) => {
                self.monitor_clock_refusals += 1;
                return;
            }
            Err(UpdateError::UnusableUncertainty | UpdateError::CoordinateMismatch) => {
                self.monitor_bad_input_refusals += 1;
                return;
            }
        };
        self.monitor_calls += 1;
        if result.due {
            self.monitor_due_updates += 1;
            self.monitor_examined_rows += u64::from(result.examined);
            if result.degraded {
                self.monitor_degraded_due_updates += 1;
            }
        } else {
            self.monitor_not_due_updates += 1;
        }
        self.monitor_alert_rows += u64::from(result.alerts);
        if result.degraded {
            self.monitor_degraded_updates += 1;
        }
        if expected_degraded {
            self.monitor_expected_degraded_updates += 1;
        }
        assert_eq!(
            result.degraded, expected_degraded,
            "degraded status follows the actual interval between monitor inputs"
        );
        self.previous_monitor_input_ns = Some(report_ns);
        assert!(
            result.alerts <= 1,
            "one predicted track fits the alert buffer"
        );
        if result.alerts > 0 {
            match self.severities[0] {
                FinalSeverity::Caution => self.caution_at.get_or_insert(measurement_time_ns),
                FinalSeverity::Warning => self.warning_at.get_or_insert(measurement_time_ns),
            };
        }
    }

    fn assert_pipeline_results(&self, scenario: &Scenario) {
        assert!(
            self.true_plots >= scenario.config.minimum_reports,
            "simulator omitted too many target scans for the configured sensor cadence"
        );
        assert_eq!(self.malformed_plot_rows, 0);
        assert_eq!(scenario.sim_stats.missed, 0);
        assert_eq!(scenario.sim_stats.unsolved, 0);
        assert_eq!(scenario.sim_stats.no_truth, 0);
        assert_eq!(scenario.sim_stats.out_of_range, 0);
        assert_eq!(scenario.sim_stats.below_horizon, 0);
        assert_eq!(scenario.sim_stats.non_finite, 0);
        assert_eq!(scenario.sim_stats.false_plots, 0);
        assert_eq!(scenario.sim_stats.split_plots, 0);
        assert_eq!(
            scenario.sim_stats.detected,
            u64::try_from(self.true_plots).expect("bounded plot count")
        );
        assert_eq!(scenario.sim_stats.in_coverage, scenario.sim_stats.detected);
        assert_eq!(self.conversion_refusals, 0);
        assert_eq!(self.unconfirmed_first_report_rows, 1);
        assert_eq!(self.empty_confirmed_tracker_outputs, 0);
        assert_eq!(self.missing_tracker_addresses, 0);
        assert_eq!(self.unprojectable_tracker_rows, 0);
        assert_eq!(self.monitor_bad_input_refusals, 0);
        assert_eq!(self.monitor_capacity_refusals, 0);
        assert_eq!(self.monitor_clock_refusals, 0);
        assert_eq!(
            self.monitor_degraded_updates,
            self.monitor_expected_degraded_updates
        );
        assert_eq!(
            self.monitor_calls,
            self.monitor_due_updates + self.monitor_not_due_updates
        );
        assert!(self.monitor_due_updates > 0);
        // Mutation killed: degraded due frames must not be counted as examined track rows.
        assert_eq!(
            self.monitor_examined_rows,
            self.monitor_due_updates
                .checked_sub(self.monitor_degraded_due_updates)
                .expect("degraded due updates cannot exceed due updates")
        );
        assert!(self.monitor_alert_rows > 0);
        assert!(!self.report_times.is_empty());
        let sensor_period_ns = scenario.config.sensor_period_ns;
        let cadence_tolerance_ns = 200_000_000;
        assert!(
            self.report_times.iter().all(|&dt| {
                (sensor_period_ns - cadence_tolerance_ns..=sensor_period_ns + cadence_tolerance_ns)
                    .contains(&dt)
            }),
            "beam-crossing timestamps, not tracker ticks, define report cadence"
        );
        if scenario.config.timing == ScanTimingFixture::ExactRadial {
            assert!(self.report_times.iter().all(|&dt| dt == sensor_period_ns));
            assert_eq!(self.monitor_degraded_updates, 0);
        } else if sensor_period_ns == TERMINAL_SENSOR_PERIOD_NS {
            assert!(self
                .report_times
                .iter()
                .any(|&dt| { u64::try_from(dt).is_ok_and(|gap| gap > DEGRADED_AFTER_NS) }));
            assert!(self.monitor_expected_degraded_updates > 0);
        }
        self.assert_alert_progression(scenario);
    }

    fn assert_alert_progression(&self, scenario: &Scenario) {
        let tracker_stats = oa_track::tracker_stats(&self.tracker);
        assert_eq!(tracker_stats.refused.iter().sum::<u64>(), 0);
        assert_eq!(tracker_stats.capacity_refused, 0);
        assert_eq!(tracker_stats.rows_unrepresentable, 0);
        assert!(
            self.caution_at.is_some(),
            "the real tracker output should predict NTZ entry"
        );
        if scenario.config.timing == ScanTimingFixture::BeamCrossing
            && scenario.config.sensor_period_ns == TERMINAL_SENSOR_PERIOD_NS
        {
            // Mutation killed: do not publish a warning using state whose later sensor updates were
            // correctly withheld as cadence-degraded.
            assert!(
                self.warning_at.is_none(),
                "jittered reports must not produce a stale warning: simulator={:?}, plots={}, degraded={}, expected_degraded={}, examined={}, alerts={}, caution_at={:?}, warning_at={:?}, tracker_stats={:?}",
                scenario.sim_stats,
                self.true_plots,
                self.monitor_degraded_updates,
                self.monitor_expected_degraded_updates,
                self.monitor_examined_rows,
                self.monitor_alert_rows,
                self.caution_at,
                self.warning_at,
                oa_track::tracker_stats(&self.tracker)
            );
            assert!(self.monitor_degraded_updates > 0);
            assert_eq!(
                self.monitor_degraded_updates,
                self.monitor_expected_degraded_updates
            );
        } else {
            assert!(
                self.warning_at.is_some(),
                "the real tracker output should later enter the NTZ: timing={:?}, simulator={:?}, plots={}, conversion_refusals={}, empty_outputs={}, missing_addresses={}, unprojectable_rows={}, monitor_calls={}, due={}, not_due={}, degraded={}, expected_degraded={}, examined={}, alerts={}, bad_input={}, capacity_refusals={}, clock_refusals={}, tracker_stats={:?}, caution_at={:?}, warning_at={:?}",
                scenario.config.timing,
                scenario.sim_stats,
                self.true_plots,
                self.conversion_refusals,
                self.empty_confirmed_tracker_outputs,
                self.missing_tracker_addresses,
                self.unprojectable_tracker_rows,
                self.monitor_calls,
                self.monitor_due_updates,
                self.monitor_not_due_updates,
                self.monitor_degraded_updates,
                self.monitor_expected_degraded_updates,
                self.monitor_examined_rows,
                self.monitor_alert_rows,
                self.monitor_bad_input_refusals,
                self.monitor_capacity_refusals,
                self.monitor_clock_refusals,
                oa_track::tracker_stats(&self.tracker),
                self.caution_at,
                self.warning_at
            );
            assert!(
                self.caution_at < self.warning_at,
                "the track should progress from caution to warning"
            );
        }
    }
}

fn run_blunder_pipeline(config: ScenarioConfig) {
    let scenario = prepare_scenario(config);
    let mut pipeline = Pipeline::new(&scenario);
    for plot_ix in 0..plots_len(&scenario.plots) {
        let Some(plot) = plots_row(&scenario.plots, plot_ix) else {
            pipeline.malformed_plot_rows += 1;
            continue;
        };
        pipeline.process_plot(plot, &scenario);
    }
    pipeline.assert_pipeline_results(&scenario);
}

// REQ: OA-RWY-015, OA-RWY-016
#[test]
fn synthetic_1_2s_reports_track_a_blunder_from_caution_to_warning() {
    run_blunder_pipeline(ScenarioConfig {
        sensor_period_ns: DEFAULT_SENSOR_PERIOD_NS,
        monitor_update_ns: DEFAULT_SENSOR_PERIOD_NS as u64,
        minimum_reports: 30,
        timing: ScanTimingFixture::BeamCrossing,
    });
}

// REQ: OA-RWY-015, OA-RWY-016, OA-RWY-017
#[test]
fn jittered_4_8s_beam_reports_degrade_only_after_an_actual_over_limit_gap() {
    assert_eq!(DEGRADED_AFTER_NS, TERMINAL_SENSOR_PERIOD_NS as u64);
    run_blunder_pipeline(ScenarioConfig {
        sensor_period_ns: TERMINAL_SENSOR_PERIOD_NS,
        monitor_update_ns: TERMINAL_SENSOR_PERIOD_NS as u64,
        minimum_reports: 10,
        timing: ScanTimingFixture::BeamCrossing,
    });
}

// REQ: OA-RWY-015, OA-RWY-016, OA-RWY-017
#[test]
fn exact_4_8s_radial_reports_track_a_blunder_without_degradation() {
    assert_eq!(DEGRADED_AFTER_NS, TERMINAL_SENSOR_PERIOD_NS as u64);
    run_blunder_pipeline(ScenarioConfig {
        sensor_period_ns: TERMINAL_SENSOR_PERIOD_NS,
        monitor_update_ns: TERMINAL_SENSOR_PERIOD_NS as u64,
        minimum_reports: 10,
        timing: ScanTimingFixture::ExactRadial,
    });
}
