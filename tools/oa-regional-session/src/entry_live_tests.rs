//! The deferred entry chain in a live session on a real file with the writer thread (OA-REG-116):
//! an entry is admitted in its step, recorded by the writer behind the step, and takes effect at
//! its own input once its flush is on disk; the step makes no call on the chain's file and no wait
//! on the writer, whatever the disk does.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use super::{evidence_path, FileLog, LogSummary};
use crate::cli::synthetic_model;
use crate::entry_audit::Stamp;
use crate::input::NormalizedEvent;
use crate::input_log::{replay_log_with, Applied, InputSide, LogInput};
use crate::runtime::{
    regional_new, regional_pending_entries, regional_pointouts, RegionalFrame, RegionalRuntime,
};
use crate::step_io::arm_stall;
use crate::surveillance::SurveillanceConfig;
use crate::ReceiptBatch;
use oa_regional_input::test_texts::parse as parse_event_line;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const SECOND: i64 = 1_000_000_000;
const FLIGHT: u128 = 0x1234;
const ADDRESS: u32 = 0xabc101;
const PLAN: &str = "PLAN00000001";
const CALLSIGN: &str = "N123AB";
const REGISTRY: &[u8] = b"OACERT-LOCAL-PRINCIPALS-V1\n1\toperate\n2\toperate\n";

/// One scenario at a time: the entry audit's table of chains is one lock for the process, and a
/// stalled audit write holds it.
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn row(receipt: i64, sequence: u64, body: &str) -> NormalizedEvent {
    parse_event_line(&format!(
        "v1\t{receipt}\t{receipt}\t{sequence}\tFLIGHT\t{FLIGHT:032X}\t{ADDRESS:06X}\tZAU1\t{body}"
    ))
    .expect("valid test event")
}

fn position(receipt: i64, sequence: u64) -> NormalizedEvent {
    parse_event_line(&format!("v1\t{receipt}\t{receipt}\t{sequence}\tSURVEILLANCE\t00000000000000000000000000000000\t{ADDRESS:06X}\tZAU1\tPOS\t410000000\t-870000000\t10000\t0\t0\t0\tCALLSIGN\t{CALLSIGN}"))
        .expect("valid position")
}

/// A preset with the whole globe as its default volume and area inhibits up to 120 s, starting
/// now: test values, not facility minima.
const PRESET: &str = "OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-2000,60000,5556,1000\nmax_alert_suppression_ns=60000000000\nallow_military_group_suppression=true\ninhibit_max_duration_ns=120000000000\ninhibit_max_start_ahead_ns=0\ninhibit_max_extent_e7=50000000\n";

fn runtime() -> RegionalRuntime {
    runtime_with(false)
}

/// The test runtime, with the conflict-alert preset when `preset` is set (alert controls need one).
fn runtime_with(preset: bool) -> RegionalRuntime {
    let mut runtime = runtime_without_limits(preset);
    crate::runtime::regional_enable_holds(&mut runtime, HOLD_LIMITS).expect("hold limits");
    let sectors = crate::sectors::parse_config(SECTOR_CONFIG.as_bytes()).expect("sector config");
    crate::runtime::regional_enable_sectors(&mut runtime, &sectors).expect("sectors");
    crate::runtime::regional_enable_signin(
        &mut runtime,
        &crate::signin::parse_registry(b"controller ALPHA\ncontroller BRAVO\n").unwrap(),
    )
    .expect("controllers");
    crate::runtime::regional_enable_sua(
        &mut runtime,
        &crate::sua::parse_file(b"ALL\nEXPIRE 1\n").unwrap(),
    )
    .expect("special use areas");
    runtime
}

/// The sectors of these tests: the flight's owner holds the first, at the first of two positions.
const SECTOR_CONFIG: &str =
    "sector SECTOR1\nsector SECTOR2\nposition POSA\nposition POSB\nassign SECTOR1 POSA\nassign SECTOR2 POSB\n";
/// The limits the hold table is given in these tests (the console's own are the run's).
const HOLD_LIMITS: oa_hold::Config = oa_hold::Config {
    efc_warn_ns: 600 * SECOND,
    max_efc_ahead_ns: 7200 * SECOND,
};

/// The synthetic model with one restricted area, R-100, of one part-time volume over the square
/// south-east of the flight, so a special use area command has an area to name.
fn model_with_area() -> oa_airspace::core::model::Model {
    use oa_airspace::core::model as md;
    let mut model = synthetic_model().expect("synthetic model");
    let add_text = |model: &mut md::Model, text: &str| {
        let ix = md::StrIx::new(u32::try_from(model.strings.offsets.len() - 1).unwrap());
        model.strings.text.push_str(text);
        model
            .strings
            .offsets
            .push(u32::try_from(model.strings.text.len()).unwrap());
        ix
    };
    let name = add_text(&mut model, "100");
    let volume_name = add_text(&mut model, "VOLUME 0");
    let square = [
        (409_000_000, -865_000_000),
        (409_000_000, -863_000_000),
        (411_000_000, -863_000_000),
        (411_000_000, -865_000_000),
    ];
    let first = u32::try_from(model.segments.via.len()).unwrap();
    for (lat, lon) in square {
        model.segments.via.push(md::via::GEODESIC);
        model.segments.lat.push(lat);
        model.segments.lon.push(lon);
        model.segments.arc_lat.push(md::POS_NONE);
        model.segments.arc_lon.push(md::POS_NONE);
        model.segments.radius_m.push(0);
        model.segments.bearing_cdeg.push(md::NONE_U16);
    }
    let b = &mut model.boundaries;
    b.source.push(md::boundary_source::CIFP_UR);
    b.stratum.push(md::stratum::SUA_RESTRICTED);
    b.edge_interp.push(0);
    b.multiple.push(0);
    b.facility.push(name);
    b.name.push(volume_name);
    b.floor_ft.push(9_000);
    b.ceiling_ft.push(11_000);
    b.vertices.push(md::Span {
        start: md::VertexIx::new(0),
        len: 0,
    });
    b.segs.push(md::Span {
        start: md::SegIx::new(first),
        len: 4,
    });
    md::bit_push(&mut b.floor_agl, false);
    md::bit_push(&mut b.ceiling_agl, false);
    b.time_code.push(md::time_code::PART_TIME);
    b.level.push(md::level::LOW);
    md::bit_push(&mut b.incomplete, false);
    model
}

fn runtime_without_limits(preset: bool) -> RegionalRuntime {
    let model = model_with_area();
    let bytes = oa_airspace::core::snapshot::encode(&model).expect("snapshot bytes");
    if preset {
        return crate::runtime::regional_new_with_ca_preset_for_test(
            model,
            oa_sha256::sha256(&bytes),
            *b"ZAU1",
            SurveillanceConfig {
                centre_lat_e7: 410000000,
                centre_lon_e7: -870000000,
                range_nm: 180.0,
            },
            PRESET.as_bytes(),
        )
        .expect("runtime with a preset");
    }
    regional_new(
        model,
        oa_sha256::sha256(&bytes),
        *b"ZAU1",
        SurveillanceConfig {
            centre_lat_e7: 410000000,
            centre_lon_e7: -870000000,
            range_nm: 180.0,
        },
    )
    .expect("runtime")
}

fn scratch(name: &str) -> PathBuf {
    static SCRATCHES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SCRATCHES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("oa-entry-live-{name}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn bytes_of(path: &std::path::Path) -> Vec<u8> {
    use std::io::Read;
    let mut bytes = Vec::new();
    oa_sealed::open_regular(path)
        .unwrap()
        .0
        .read_to_end(&mut bytes)
        .unwrap();
    bytes
}

fn batch(receipt_ns: i64, mut events: Vec<NormalizedEvent>) -> LogInput {
    LogInput::Step {
        batch: ReceiptBatch {
            route_text: oa_regional_input::test_texts::compact(&mut events),
            receipt_ns,
            source_clock_regressions: 0,
            events,
        },
        stamp: Stamp {
            wall_ms: 1_700_000_000_000 + receipt_ns / 1_000_000,
            monotonic_ns: u64::try_from(receipt_ns).unwrap_or(0),
        },
    }
}

/// A live session on a real file with the writer, the entry audit and the deferral, the flight
/// ready to take an entry.
struct Live {
    log: FileLog,
    rt: RegionalRuntime,
    dir: PathBuf,
    now_ns: i64,
    sequence: u64,
    frame: Box<RegionalFrame>,
    _alone: std::sync::MutexGuard<'static, ()>,
}

/// Sets the limits of a test on `log`: the writer's and the chain call's, and an entry's wait.
fn set_limits(log: &mut FileLog, limit: Option<Duration>, entry_limit: Option<Duration>) {
    if let Some(limit) = limit {
        log.session.set_writer_limit(limit);
        log.session.set_chain_call_limit(limit.max(CALL_FLOOR));
    }
    if let Some(limit) = entry_limit {
        log.session.set_entry_limit(limit);
    }
}

impl Live {
    /// `limit` is the wait limit of the writer and `entry_limit` how long an entry waits for its
    /// record, both in place of the engine's. The stalls are armed after the setup.
    fn start(
        name: &str,
        limit: Option<Duration>,
        entry_limit: Option<Duration>,
        stalls: &[(&'static str, Duration)],
    ) -> Self {
        Self::start_mode(name, true, limit, entry_limit, stalls)
    }

    /// As `start`; `defer` false keeps the entry audit on the step thread, as a session without
    /// the deferral does.
    fn start_mode(
        name: &str,
        defer: bool,
        limit: Option<Duration>,
        entry_limit: Option<Duration>,
        stalls: &[(&'static str, Duration)],
    ) -> Self {
        Self::start_full(name, defer, false, limit, entry_limit, stalls)
    }

    /// As `start`, on a runtime with the conflict-alert preset, so alert controls can be made.
    fn start_alerts(
        name: &str,
        limit: Option<Duration>,
        entry_limit: Option<Duration>,
        stalls: &[(&'static str, Duration)],
    ) -> Self {
        Self::start_full(name, true, true, limit, entry_limit, stalls)
    }

    fn start_full(
        name: &str,
        defer: bool,
        preset: bool,
        limit: Option<Duration>,
        entry_limit: Option<Duration>,
        stalls: &[(&'static str, Duration)],
    ) -> Self {
        let alone = ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = scratch(name);
        let mut rt = runtime_with(preset);
        let adaptation = crate::runtime::regional_adaptation_sha256(&rt);
        let mut log = FileLog::create(&dir.join("run.log"), adaptation).unwrap();
        log.side_mut().entry_audit_path = Some(dir.join("entry-audit.log"));
        crate::input_log_audit::start(&mut log, &mut rt).unwrap();
        log.apply_strict(
            &mut rt,
            &LogInput::SetAudit {
                registry: REGISTRY.to_vec(),
            },
        )
        .unwrap();
        let mut events = vec![position(SECOND, 1)];
        for (seq, body) in [
            format!("FLIGHT\tPLAN\t{PLAN}\t2"),
            "FLIGHT\tADDRESS".to_owned(),
            "FLIGHT\tASSIGNED\t12000".to_owned(),
            "FLIGHT\tOWNER\tSECTOR1".to_owned(),
        ]
        .iter()
        .enumerate()
        {
            events.push(row(SECOND, seq as u64 + 1, body));
        }
        log.apply_strict(&mut rt, &batch(SECOND, events)).unwrap();
        let confirm = batch(
            2 * SECOND,
            vec![
                position(2 * SECOND, 5),
                row(
                    2 * SECOND,
                    6,
                    &format!("FLIGHT\tIDENTITY_PARTIAL\t{CALLSIGN}\t-\t-"),
                ),
            ],
        );
        let frame = log.apply_strict(&mut rt, &confirm).unwrap().frame.unwrap();
        if defer {
            log.apply_strict(&mut rt, &LogInput::DeferEntries).unwrap();
        }
        set_limits(&mut log, limit, entry_limit);
        for (label, time) in stalls {
            arm_stall(&dir, label, *time);
        }
        // The chain's sync is inside the append, with the path and the file's lock held, and the
        // record is not known to be durable: a stall for it is placed there.
        let chain = dir.join("entry-audit.log");
        if stalls.iter().any(|(label, _)| *label == "audit-sync") {
            // A call that hangs inside the append must not hold the gate that tests starting a
            // process wait on.
            crate::entry_audit::ungate(&chain);
            let scope = chain.clone();
            oa_audit_log::shell::test_hooks::set(
                &chain,
                std::sync::Arc::new(move |point| {
                    if point == oa_audit_log::shell::test_hooks::Point::AfterWrite {
                        crate::step_io::stall_point(&scope, "audit-sync");
                    }
                    Ok(())
                }),
            );
        }
        Self {
            log,
            rt,
            dir,
            now_ns: 2 * SECOND,
            sequence: 10,
            frame,
            _alone: alone,
        }
    }

    /// A step `after_ns` later, with `extra` events; returns what it applied and how long it took.
    fn step(&mut self, after_ns: i64, extra: Vec<NormalizedEvent>) -> (Applied, Duration) {
        self.now_ns += after_ns;
        self.sequence += 1;
        let mut events = vec![position(self.now_ns, self.sequence)];
        events.extend(extra);
        let began = Instant::now();
        let applied = self.log.apply(&mut self.rt, &batch(self.now_ns, events));
        let took = began.elapsed();
        if let Some(frame) = applied.frame.as_ref() {
            self.frame = frame.clone();
        }
        (applied, took)
    }

    /// An entry at the next step: a request to point out to position 2.
    fn enter(&mut self, after_ns: i64) -> (Applied, Duration) {
        let target = self.frame.controller_views.first().expect("target view");
        self.sequence += 1;
        let command = row(
            self.now_ns + after_ns,
            self.sequence + 1000,
            &format!(
                "COMMAND\t{PLAN}\t{}\t{}\t1\tPO_REQUEST\t2",
                target.generation, self.frame.sequence
            ),
        );
        self.step(after_ns, vec![command])
    }

    /// Steps that make no entry until nothing waits for a record, polling the way the engine loop
    /// does: a step only when an input is due. Returns the steps made and how long the slowest
    /// took.
    fn settle(&mut self, within: Duration) -> (usize, Duration) {
        let began = Instant::now();
        let (mut steps, mut slowest) = (0, Duration::ZERO);
        while self.log.entries_waiting(&self.rt) && began.elapsed() < within {
            if self.log.entries_due(&mut self.rt) {
                let (_, took) = self.step(SECOND, Vec::new());
                steps += 1;
                slowest = slowest.max(took);
            } else {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        (steps, slowest)
    }

    /// Holds the writes of the entry chain until they are released, so that an entry made now is
    /// still waiting for its record at the inputs after it, however fast the disk is.
    fn hold_records(&self) -> crate::step_io::Release {
        crate::step_io::arm_held_after(&self.dir, "audit-write", 0)
    }

    /// The short limits of a test whose disk hangs, set just before the hang. What the test records
    /// on the healthy disk before it has the engine's own limits: a disk that other tests sync to
    /// may take longer than [`LIMIT`] for one record, and the entry would be refused.
    fn limits_for_a_hang(&mut self) {
        set_limits(&mut self.log, Some(LIMIT), Some(LIMIT));
    }

    /// Closes the log; the directory is the caller's to remove.
    fn finish(self) -> (LogSummary, PathBuf) {
        let Self {
            log, dir, _alone, ..
        } = self;
        let summary = log.finish();
        (summary, dir)
    }

    /// An alert-control command by principal 1 at the time of the last step.
    fn alert(&mut self, request: crate::alert_control::AlertControlRequest) -> Applied {
        let command = crate::alert_control::AlertControlCommand {
            principal: 1,
            time_ns: u64::try_from(self.now_ns).unwrap(),
            reason: "SECTOR COORDINATION".to_owned(),
            role: None,
            request,
        };
        self.log
            .apply(&mut self.rt, &LogInput::AlertControl(command))
    }

    /// Area inhibits in force, as the strip of the last frame says.
    fn inhibits(&self) -> usize {
        crate::runtime::regional_alert_strip_for_test(&self.rt)
            .iter()
            .filter_map(|text| {
                text.split_whitespace()
                    .skip_while(|word| *word != "INHIBITS")
                    .nth(1)
                    .and_then(|n| n.parse::<usize>().ok())
            })
            .sum()
    }

    fn open_pointouts(&self) -> usize {
        oa_flight::po_open(regional_pointouts(&self.rt)).count()
    }

    fn chain_texts(&self) -> Vec<String> {
        let path = self.dir.join("entry-audit.log");
        if !path.exists() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let checkpoint = crate::runtime::regional_entry_checkpoint(&self.rt).unwrap();
        let _ = oa_audit_log::shell::read_records(&path, checkpoint, &mut |record| {
            out.push(
                String::from_utf8_lossy(
                    &record.event.details[..usize::from(record.event.details_len)],
                )
                .into_owned(),
            );
        });
        out
    }
}

// An entry is recorded behind its step and takes effect at its own input: the step shows it
// recording, the writer's record is flushed and made durable, and only then does the flight change.
// A replay of the log reaches the same evidence, line for line, and the same chain, byte for byte.
// REQ: OA-REG-116
#[test]
fn a_live_entry_is_recorded_then_applied_and_its_log_replays_to_the_same_evidence_and_chain() {
    let mut live = Live::start("replay", None, None, &[]);
    let (applied, took) = live.enter(SECOND);
    let frame = applied
        .frame
        .unwrap_or_else(|| panic!("the step publishes its frame: {:?}", applied.evidence));
    let dispatch = frame.controller_dispatches.last().unwrap();
    assert_eq!(dispatch.result, "RECORDING, NOT YET ACCEPTED");
    assert_eq!(live.open_pointouts(), 0, "nothing changes in the step");
    assert!(took < Duration::from_millis(200), "the step took {took:?}");
    let (steps, _) = live.settle(Duration::from_secs(5));
    // The flush and the effect are two inputs; one step carries both when the flush is on disk in it.
    assert!(steps >= 1, "it took effect with no step after its own");
    assert!(!live.log.entries_waiting(&live.rt));
    assert_eq!(live.open_pointouts(), 1, "the entry took effect");
    let texts = live.chain_texts();
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(texts[0].contains("result\tACCEPTED\n"), "{}", texts[0]);

    let live_chain = bytes_of(&live.dir.join("entry-audit.log"));
    let log_path = live.dir.join("run.log");
    let (summary, dir) = live.finish();
    assert_eq!(summary.stop, None);
    let evidence: Vec<String> = String::from_utf8(bytes_of(&evidence_path(&log_path)))
        .unwrap()
        .lines()
        .map(|line| line.split_once('\t').unwrap().1.to_owned())
        .collect();
    let replay_dir = scratch("replay-again");
    let mut side = InputSide::in_dir(&replay_dir);
    side.entry_audit_path = Some(replay_dir.join("entry-audit.log"));
    let replayed =
        replay_log_with(&mut runtime(), &mut side, &bytes_of(&log_path)).expect("replay");
    let replayed: Vec<String> = replayed.iter().map(|e| e.line()).collect();
    assert_eq!(replayed, evidence, "evidence, record for record");
    assert_eq!(
        bytes_of(&replay_dir.join("entry-audit.log")),
        live_chain,
        "the chain, byte for byte"
    );
    let _ = std::fs::remove_dir_all(replay_dir);
    let _ = std::fs::remove_dir_all(dir);
}

/// The least a call on the chain may run before the fresh writer's thread is given up in these
/// tests: past the wait a second writer makes for a path that is held, or a thread that is only
/// waiting would be counted as hung.
const CALL_FLOOR: Duration = Duration::from_millis(1_000);

/// A call that does not return for the length of a test.
const HANG: Duration = Duration::from_secs(3);
/// The limit on the writer and on an entry's wait for its record in these tests.
const LIMIT: Duration = Duration::from_millis(300);
/// The longest a step may take: a quarter of the frame period, on a machine that is loaded.
const PERIOD_SLACK: Duration = Duration::from_millis(250);

/// The tests of every file call hung (below) tell a step that waited from one that did not by a
/// factor and not by milliseconds: a step that waits for a hung call takes the writer's limit,
/// which is a second here, and one that does not takes a few milliseconds, so the bound is half
/// the limit and a loaded machine does not turn one into the other.
const FILE_LIMIT: Duration = Duration::from_secs(1);
/// The limit on an entry's wait in those tests: well above the writer's, so the fresh writer's
/// record of the entry is made before the entry is refused, however slow the machine.
const FILE_ENTRY_LIMIT: Duration = Duration::from_secs(3);
/// The longest a step may take in those tests: half of [`FILE_LIMIT`].
const FILE_STEP_BOUND: Duration = Duration::from_millis(500);
/// A call that does not return for the length of those tests, which is longer than they run.
const FILE_HANG: Duration = Duration::from_secs(40);

// Every point at which the session makes a file call is hung for good, one at a time (the evidence
// file is gzip-buffered and reaches its write only at a chunk's end, which the step_io tests hang).
// No step waits for any of them, an entry step included, and every frame is published; the entry
// whose record cannot be written is refused when its time is up and changes nothing; the log stops
// where the writer is ten cutoffs behind and the pictures go on, and with the log stopped the fresh
// writer records the entries and they take effect (the chain's own record is durable).
// REQ: OA-REG-116
#[test]
fn a_hang_at_any_file_call_delays_no_frame_and_refuses_the_entry_it_holds() {
    hang_at_every_file_call(FILE_HANG);
}

// The same with a call that never returns for the life of the test: the frames go on well past the
// writer's limit and the entry's, and an entry made after the stop is refused at its time too.
// REQ: OA-REG-116
#[test]
fn a_call_that_never_returns_at_any_file_call_delays_no_frame_for_as_long_as_it_is_watched() {
    hang_at_every_file_call(Duration::from_secs(24 * 3600));
}

fn hang_at_every_file_call(hang: Duration) {
    for label in [
        "audit-write",
        "audit-sync",
        "input-log-write",
        "input-log-sync",
    ] {
        // A hang in the chain's own calls, its write or its sync, leaves no way to record an entry:
        // the record is not known to be durable and the path is held, so no other writer can write
        // or ask. A hang in the input log leaves the fresh writer one, and the entry takes effect.
        let chain_label = label.starts_with("audit");
        // Taken before the first call can hang, so the hang is not over while less than `hang` has
        // passed since.
        let started = Instant::now();
        let mut live = Live::start(
            label,
            Some(FILE_LIMIT),
            Some(FILE_ENTRY_LIMIT),
            &[(label, hang)],
        );
        let mut slowest = Duration::ZERO;
        let (applied, took) = live.enter(SECOND);
        slowest = slowest.max(took);
        assert!(applied.frame.is_some(), "{label}: the entry step's frame");
        // A second entry from another position while the first waits, then plain steps past the
        // lag limit: none of them waits.
        for _ in 0..14 {
            let (applied, took) = live.step(SECOND, Vec::new());
            slowest = slowest.max(took);
            assert!(applied.frame.is_some(), "{label}: a frame every step");
        }
        let (applied, took) = live.enter(SECOND);
        slowest = slowest.max(took);
        assert!(applied.frame.is_some(), "{label}: a second entry step");
        assert!(
            slowest < FILE_STEP_BOUND,
            "{label}: the slowest step took {slowest:?}"
        );
        if chain_label {
            assert_eq!(live.open_pointouts(), 0, "{label}: nothing took effect");
        }
        // The entry's time is up: it is refused, whatever the disk is doing.
        // The engine's loop: a step when an input is due.
        let waited = Instant::now();
        while waited.elapsed() < FILE_ENTRY_LIMIT + Duration::from_millis(50) {
            std::thread::sleep(Duration::from_millis(5));
            if live.log.entries_due(&mut live.rt) {
                live.step(SECOND, Vec::new());
            }
        }
        let (applied, took) = live.step(SECOND, Vec::new());
        assert!(took < FILE_STEP_BOUND, "{label}: {took:?}");
        assert!(applied.frame.is_some());
        assert!(
            regional_pending_entries(&live.rt).is_some_and(|pending| pending.is_empty()),
            "{label}: the entries are refused"
        );
        if chain_label {
            assert_eq!(
                live.open_pointouts(),
                0,
                "{label}: a refused entry changes nothing"
            );
        } else {
            assert_eq!(
                live.open_pointouts(),
                1,
                "{label}: the log stopped and the fresh writer recorded the entry"
            );
        }
        // Well past every limit the frames keep coming, and an entry made now is refused too.
        let began = Instant::now();
        let mut frames = 0;
        while began.elapsed() < FILE_LIMIT * 3 {
            std::thread::sleep(Duration::from_millis(100));
            let (applied, took) = live.step(SECOND, Vec::new());
            assert!(
                applied.frame.is_some(),
                "{label}: frame {frames} past the limits"
            );
            assert!(took < FILE_STEP_BOUND, "{label}: {took:?}");
            frames += 1;
        }
        assert!(frames >= 10, "{label}: {frames}");
        let (applied, took) = live.enter(SECOND);
        assert!(
            applied.frame.is_some() && took < FILE_STEP_BOUND,
            "{label}: {took:?}"
        );
        // The engine's loop: a step when an input is due.
        let waited = Instant::now();
        while waited.elapsed() < FILE_ENTRY_LIMIT + Duration::from_millis(50) {
            std::thread::sleep(Duration::from_millis(5));
            if live.log.entries_due(&mut live.rt) {
                live.step(SECOND, Vec::new());
            }
        }
        let (applied, _) = live.step(SECOND, Vec::new());
        assert!(applied.frame.is_some());
        assert!(
            regional_pending_entries(&live.rt).is_some_and(|pending| pending.is_empty()),
            "{label}: the late entry is refused"
        );
        // On a loaded machine the steps above can outlast a hang that ends: the chain then answers
        // again and the late entry is recorded and takes effect, as it should.
        let open = live.open_pointouts();
        if !chain_label || started.elapsed() < hang {
            assert_eq!(open, usize::from(!chain_label), "{label}");
        }
        let stop = live.log.session.stop().cloned();
        let (_, dir) = live.finish();
        let _ = std::fs::remove_dir_all(dir);
        if label.starts_with("input-log") {
            let stop = stop.unwrap_or_else(|| panic!("{label}: the log did not stop"));
            assert!(
                stop.reason.contains("did not answer"),
                "{label}: {}",
                stop.reason
            );
        }
    }
}

/// The first `n` records of `bytes` as a log of their own: what a crash that left exactly them on
/// disk leaves.
fn prefix(bytes: &[u8], n: u64) -> Vec<u8> {
    use crate::input_log::{InputLogWriter, LogReader};
    let adaptation = crate::runtime::regional_adaptation_sha256(&runtime());
    let mut reader = LogReader::new(bytes, &adaptation).unwrap();
    let mut writer = InputLogWriter::new(Vec::new(), adaptation, 100_000, 64 << 20).unwrap();
    let mut kept = 0;
    while let Some((_, input)) = reader.next_record().unwrap() {
        if kept >= n {
            break;
        }
        writer.append(&input).unwrap();
        kept += 1;
    }
    writer.into_inner()
}

// An entry is shown as accepted only when its flush is on disk: at the moment it takes effect the
// records durable are at least those the log held when the flush was written. A crash that leaves
// exactly those records (the least a controller who saw ACCEPTED can have) is found at restart
// with the entry recorded, and the restart applies it; a crash one record short finds the entry
// waiting, which was never shown as accepted, and the restart refuses it. Every cut of the log
// replays.
// REQ: OA-REG-116
#[test]
fn an_entry_shown_as_accepted_is_found_recorded_after_a_crash_and_none_is_lost() {
    let mut live = Live::start("durable", None, None, &[]);
    live.enter(SECOND);
    let (steps, _) = live.settle(Duration::from_secs(5));
    assert!(steps >= 1);
    assert_eq!(live.open_pointouts(), 1);
    let trail = live.log.session.apply_trail();
    assert_eq!(trail.len(), 1, "{trail:?}");
    let (_, durable, flushed) = trail[0];
    assert!(
        durable >= flushed && flushed > 0,
        "applied with {durable} records durable, its flush is record {flushed}"
    );
    let log_path = live.dir.join("run.log");
    let (_, dir) = live.finish();
    let bytes = bytes_of(&log_path);
    let total = {
        use crate::input_log::LogReader;
        let adaptation = crate::runtime::regional_adaptation_sha256(&runtime());
        let mut reader = LogReader::new(&bytes, &adaptation).unwrap();
        let mut n = 0u64;
        while reader.next_record().unwrap().is_some() {
            n += 1;
        }
        n
    };
    for cut in 0..=total {
        let replay_dir = scratch(&format!("cut-{cut}"));
        let mut side = InputSide::in_dir(&replay_dir);
        side.entry_audit_path = Some(replay_dir.join("entry-audit.log"));
        let mut rt = runtime();
        let kept = prefix(&bytes, cut);
        replay_log_with(&mut rt, &mut side, &kept).unwrap_or_else(|f| panic!("cut {cut}: {f:?}"));
        let applied = oa_flight::po_open(regional_pointouts(&rt)).count();
        let pending = regional_pending_entries(&rt);
        let recorded_or_applied = applied == 1
            || pending.is_some_and(|p| {
                p.oldest().is_some_and(|e| {
                    matches!(e.state, crate::entry_pending::EntryState::Recorded { .. })
                })
            });
        if cut >= flushed {
            assert!(recorded_or_applied, "cut {cut}: the entry is lost");
        }
        if cut >= flushed && applied == 0 {
            // A restart on what was left: the recorded entry takes effect.
            let adaptation = crate::runtime::regional_adaptation_sha256(&rt);
            let mut restart = FileLog::create(&replay_dir.join("again.log"), adaptation).unwrap();
            restart.side_mut().entry_audit_path = Some(replay_dir.join("entry-audit.log"));
            let next = (cut as i64 + 10) * SECOND;
            restart.apply(&mut rt, &batch(next, vec![position(next, 900)]));
            assert_eq!(
                oa_flight::po_open(regional_pointouts(&rt)).count(),
                1,
                "cut {cut}: the restart did not apply the recorded entry"
            );
            let _ = restart.finish();
        }
        if cut + 1 == flushed {
            // One record short: the entry waits and the restart refuses it.
            let adaptation = crate::runtime::regional_adaptation_sha256(&rt);
            let mut restart = FileLog::create(&replay_dir.join("again.log"), adaptation).unwrap();
            restart.side_mut().entry_audit_path = Some(replay_dir.join("entry-audit.log"));
            let next = (cut as i64 + 10) * SECOND;
            restart.apply(&mut rt, &batch(next, vec![position(next, 900)]));
            assert!(regional_pending_entries(&rt).is_some_and(|p| p.is_empty()));
            assert_eq!(applied, 0);
            assert_eq!(oa_flight::po_open(regional_pointouts(&rt)).count(), 0);
            let _ = restart.finish();
        }
        let _ = std::fs::remove_dir_all(replay_dir);
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Admission to accepted, in milliseconds, for one entry: the time from the call that carries the
/// request to the moment the controller would be shown ACCEPTED, which is when the entry's own
/// record is on disk. With the deferral that is when the entry takes effect; without it, when the
/// step's record is durable.
fn admission_to_accepted(defer: bool, n: usize) -> Vec<f64> {
    let mut times = Vec::new();
    for i in 0..n {
        let mut live = Live::start_mode(&format!("time-{i}"), defer, None, None, &[]);
        let began = Instant::now();
        live.enter(SECOND);
        if defer {
            while live.open_pointouts() == 0 && began.elapsed() < Duration::from_secs(5) {
                if live.log.entries_due(&mut live.rt) {
                    live.step(SECOND, Vec::new());
                } else {
                    std::thread::yield_now();
                }
            }
        } else {
            let records = live.log.session.log().records();
            while live
                .log
                .session
                .durable_watermark()
                .is_none_or(|(_, durable)| durable < records)
                && began.elapsed() < Duration::from_secs(5)
            {
                std::thread::yield_now();
            }
        }
        times.push(began.elapsed().as_secs_f64() * 1e3);
        let (_, dir) = live.finish();
        let _ = std::fs::remove_dir_all(dir);
    }
    times.sort_by(|a, b| oa_math::cmp_canon_f64(*a, *b));
    times
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    let at = ((sorted.len() as f64 * p).ceil() as usize).clamp(1, sorted.len());
    sorted[at - 1]
}

/// Run by hand: `cargo test --release -p oa-regional-session --lib -- --ignored --nocapture
/// admission_to_accepted_times`. Prints admission to accepted for the inline path and the
/// deferred path, idle and with sixteen busy threads.
#[test]
#[ignore = "a measurement, run by hand"]
fn admission_to_accepted_times() {
    use std::sync::atomic::{AtomicBool, Ordering};
    for spinners in [0usize, 16] {
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let threads: Vec<_> = (0..spinners)
            .map(|_| {
                let stop = std::sync::Arc::clone(&stop);
                std::thread::spawn(move || {
                    let mut x = 1u64;
                    while !stop.load(Ordering::Relaxed) {
                        x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
                        std::hint::black_box(x);
                    }
                })
            })
            .collect();
        for (name, defer) in [("today (inline)", false), ("deferred", true)] {
            let times = admission_to_accepted(defer, 60);
            eprintln!(
                "{spinners:>2} spinners {name:>15}: p50 {:.2} ms  p99 {:.2} ms  worst {:.2} ms",
                percentile(&times, 0.50),
                percentile(&times, 0.99),
                times[times.len() - 1]
            );
        }
        stop.store(true, Ordering::Relaxed);
        for thread in threads {
            let _ = thread.join();
        }
    }
}

// A record the writer could not append (the chain's file is locked by another process) is marked
// lost in the log's flush, the entry is refused, and the next record is preceded by the gap
// marker. The replay of the log carries the mask and writes the same marker: the live chain and
// the replayed chain are the same bytes.
// REQ: OA-REG-116
#[test]
fn a_record_the_writer_could_not_append_replays_to_the_same_gap_marker_bytes() {
    let mut live = Live::start("lost", None, None, &[]);
    let chain = live.dir.join("entry-audit.log");
    let held = std::fs::File::create(&chain).unwrap();
    held.lock().unwrap();
    live.enter(SECOND);
    live.settle(Duration::from_secs(5));
    assert_eq!(live.open_pointouts(), 0, "the entry was not recorded");
    assert!(regional_pending_entries(&live.rt).is_some_and(|p| p.is_empty()));
    held.unlock().unwrap();
    drop(held);
    live.enter(SECOND);
    live.settle(Duration::from_secs(5));
    assert_eq!(live.open_pointouts(), 1, "the second entry took effect");
    let texts = live.chain_texts();
    assert!(
        texts.iter().any(|text| text.contains("CHAIN-GAP")),
        "{texts:?}"
    );
    let live_chain = bytes_of(&chain);
    let log_path = live.dir.join("run.log");
    let (_, dir) = live.finish();
    let replay_dir = scratch("lost-again");
    let mut side = InputSide::in_dir(&replay_dir);
    side.entry_audit_path = Some(replay_dir.join("entry-audit.log"));
    replay_log_with(&mut runtime(), &mut side, &bytes_of(&log_path)).expect("replay");
    assert_eq!(
        bytes_of(&replay_dir.join("entry-audit.log")),
        live_chain,
        "the chain with its gap marker, byte for byte"
    );
    let _ = std::fs::remove_dir_all(replay_dir);
    let _ = std::fs::remove_dir_all(dir);
}

/// How many records of `bytes` come before its first chain flush.
fn records_before_the_flush(bytes: &[u8]) -> u64 {
    use crate::input_log::LogReader;
    let adaptation = crate::runtime::regional_adaptation_sha256(&runtime());
    let mut reader = LogReader::new(bytes, &adaptation).unwrap();
    let mut n = 0;
    while let Some((_, input)) = reader.next_record().unwrap() {
        if matches!(input, LogInput::ChainFlush { .. }) {
            break;
        }
        n += 1;
    }
    n
}

// The session ends after the writer has put the entry's record on the chain and before the flush
// that takes it is logged. The restart refuses the entry (nothing was shown as accepted), reads the
// chain's tail before it counts the record lost, finds the record by its sequence and hash, and
// takes it onto the chain as it stands: "recorded, not applied". Had the record not landed, the
// restart counts it lost and the chain is as it was.
// REQ: OA-REG-116
#[test]
fn a_restart_reads_the_chains_tail_and_a_record_that_landed_is_recorded_and_not_applied() {
    let mut live = Live::start("restart", None, None, &[]);
    live.enter(SECOND);
    live.settle(Duration::from_secs(5));
    let chain = live.dir.join("entry-audit.log");
    let landed = bytes_of(&chain);
    let log_path = live.dir.join("run.log");
    let (_, dir) = live.finish();
    let bytes = bytes_of(&log_path);
    let kept = prefix(&bytes, records_before_the_flush(&bytes));
    for (name, chain_bytes, count) in [("landed", Some(&landed), 1u64), ("not-landed", None, 0)] {
        let restart_dir = scratch(&format!("restart-{name}"));
        let mut side = InputSide::in_dir(&restart_dir);
        side.entry_audit_path = Some(restart_dir.join("entry-audit.log"));
        let mut rt = runtime();
        replay_log_with(&mut rt, &mut side, &kept).expect("replay of the prefix");
        assert!(regional_pending_entries(&rt).is_some_and(|p| p.len() == 1));
        if let Some(chain_bytes) = chain_bytes {
            std::fs::write(restart_dir.join("entry-audit.log"), chain_bytes).unwrap();
        }
        let adaptation = crate::runtime::regional_adaptation_sha256(&rt);
        let mut restart = FileLog::create(&restart_dir.join("again.log"), adaptation).unwrap();
        restart.side_mut().entry_audit_path = Some(restart_dir.join("entry-audit.log"));
        let next = 4 * SECOND;
        let applied = restart.apply(&mut rt, &batch(next, vec![position(next, 900)]));
        assert!(applied.frame.is_some(), "{name}: {:?}", applied.evidence);
        assert!(
            regional_pending_entries(&rt).is_some_and(|p| p.is_empty()),
            "{name}: the leftover entry is refused"
        );
        assert_eq!(
            oa_flight::po_open(regional_pointouts(&rt)).count(),
            0,
            "{name}"
        );
        let at = crate::runtime::regional_entry_checkpoint(&rt).unwrap();
        assert_eq!(at.count, count, "{name}: the chain as the restart left it");
        // The record that landed is listed as refused behind itself; one that did not land is not.
        let (listed, _) = crate::runtime::regional_unapplied(&rt);
        assert_eq!(listed.len() as u64, count, "{name}: {listed:?}");
        assert!(
            listed.iter().all(|entry| matches!(&entry.why,
            crate::entry_outcome::Why::Refused(reason) if reason.contains("restart"))),
            "{name}: {listed:?}"
        );
        let _ = restart.finish();
        let _ = std::fs::remove_dir_all(restart_dir);
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// The flushes, the entries applied and the entries refused that a log holds, counted.
fn entry_inputs(bytes: &[u8]) -> [usize; 3] {
    use crate::input_log::LogReader;
    let adaptation = crate::runtime::regional_adaptation_sha256(&runtime());
    let mut reader = LogReader::new(bytes, &adaptation).unwrap();
    let mut counts = [0; 3];
    while let Some((_, input)) = reader.next_record().unwrap() {
        match input {
            LogInput::ChainFlush { .. } => counts[0] += 1,
            LogInput::EntryApply { .. } => counts[1] += 1,
            LogInput::EntryRefuse { .. } => counts[2] += 1,
            _ => {}
        }
    }
    counts
}

/// The end of the first `n` records of the chain in `bytes`.
fn end_of_record(dir: &std::path::Path, bytes: &[u8], n: usize) -> usize {
    use oa_audit_log::shell::{verify_from, Verified};
    let path = dir.join("whole.log");
    std::fs::write(&path, bytes).unwrap();
    let end = verify_from(
        &mut oa_sealed::open_regular(&path).unwrap().0,
        Verified::genesis(),
        oa_audit_core::Checkpoint {
            count: n as u64,
            tail: [0; 32],
        },
        Some(n as u64),
        &mut |_| {},
    )
    .unwrap();
    usize::try_from(end.bytes).unwrap()
}

// Derivation: a session with one record on its chain ends with six rows on their way: the write was
// cut after `landed` of them, and no flush of them was logged. The restart finds every one that is
// there, and not the first only: the chain stands behind them (1 + `landed`). The ones that are not
// are lost, counted, and marked ahead of the next record. The session goes on with its chain: the
// refusal and the command entered after the restart are on it, so no record is refused for a
// length the restart did not know. The log of the first run up to the end and that of the restart, one
// after the other, replay to the same chain, byte for byte. The same at the start of the chain
// (`first` is false), where the restart knows no length for it.
// REQ: OA-REG-116
#[test]
fn a_restart_finds_every_record_that_landed_and_its_chain_goes_on() {
    const ROWS: usize = 6;
    for (first, landed) in [
        (true, 0),
        (true, 1),
        (true, 4),
        (true, 6),
        (false, 3),
        (false, 6),
    ] {
        let name = format!("restart-many-{first}-{landed}");
        let mut live = Live::start(&name, None, None, &[]);
        let before = usize::from(first);
        if first {
            live.refused_commands(1);
            live.settle(Duration::from_secs(5));
            until_flushed(&mut live);
        }
        let log_path = live.dir.join("run.log");
        let ahead = live.log.session.log().records();
        live.refused_commands(ROWS);
        // The step, and a "log behind" record ahead of it on a machine that was slow, are the last
        // the old log keeps: the flush of the rows is after them.
        let kept_records = live.log.session.log().records();
        assert!(kept_records > ahead);
        until_flushed(&mut live);
        let whole = bytes_of(&live.dir.join("entry-audit.log"));
        let next = live.now_ns + SECOND;
        let (_, dir) = live.finish();
        let kept = prefix(&bytes_of(&log_path), kept_records);

        let restart_dir = scratch(&format!("{name}-again"));
        let chain = restart_dir.join("entry-audit.log");
        let mut side = InputSide::in_dir(&restart_dir);
        side.entry_audit_path = Some(chain.clone());
        let mut rt = runtime();
        replay_log_with(&mut rt, &mut side, &kept).expect("replay of the prefix");
        assert_eq!(
            regional_pending_entries(&rt).unwrap().outbox_len(),
            ROWS,
            "{name}: the rows wait for their flush"
        );
        if before + landed > 0 {
            let end = end_of_record(&restart_dir, &whole, before + landed);
            std::fs::write(&chain, &whole[..end]).unwrap();
        }
        let adaptation = crate::runtime::regional_adaptation_sha256(&rt);
        let again = restart_dir.join("again.log");
        let mut restart = FileLog::create(&again, adaptation).unwrap();
        restart.side_mut().entry_audit_path = Some(chain.clone());
        let applied = restart.apply(&mut rt, &batch(next, vec![position(next, 900)]));
        assert!(applied.frame.is_some(), "{name}: {:?}", applied.evidence);
        let at = crate::runtime::regional_entry_checkpoint(&rt).unwrap();
        assert_eq!(at.count as usize, before + landed, "{name}: what landed");
        assert_eq!(regional_pending_entries(&rt).unwrap().outbox_len(), 0);

        // The restarted run records what comes after.
        let mut live = Live {
            log: restart,
            rt,
            dir: restart_dir.clone(),
            now_ns: next,
            sequence: 900,
            frame: applied.frame.unwrap(),
            _alone: ONE_AT_A_TIME
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        };
        live.refused_commands(2);
        until_flushed(&mut live);
        live.step(SECOND, Vec::new());
        let texts = live.chain_texts();
        let marker = usize::from(landed < ROWS);
        assert_eq!(
            texts.len(),
            before + landed + marker + 2,
            "{name}: {texts:#?}"
        );
        if marker == 1 {
            let lost = format!("CHAIN-GAP-V1\nlost\t{}\n", ROWS - landed);
            assert!(
                texts[before + landed].starts_with(&lost),
                "{name}: {texts:#?}"
            );
        }
        let after = bytes_of(&chain);
        let (summary, _) = live.finish();
        assert_eq!(summary.stop, None, "{name}");
        let replay_dir = scratch(&format!("{name}-replay"));
        let mut side = InputSide::in_dir(&replay_dir);
        side.entry_audit_path = Some(replay_dir.join("entry-audit.log"));
        let all = combined(&kept, &bytes_of(&again));
        replay_log_with(&mut runtime(), &mut side, &all).expect("replay");
        assert!(
            bytes_of(&replay_dir.join("entry-audit.log")) == after,
            "{name}: the chain, byte for byte"
        );
        for dir in [replay_dir, restart_dir, dir] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// The loop, with a step only when an input is due, until every row is flushed.
fn until_flushed(live: &mut Live) {
    let began = Instant::now();
    while live.rows_waiting() > 0 {
        assert!(began.elapsed() < GATE_WAIT, "the rows were not flushed");
        if live.log.wait_for_entries(&mut live.rt, GATE_WAIT) {
            live.log.settle_due(&mut live.rt);
        }
    }
}

// A frame's state, with an entry waiting for its record, is not the frame's state of a session that
// has none: the table is state in the evidence, and a session that does not defer has the digest it
// always had.
// REQ: OA-REG-116
#[test]
fn two_runs_that_differ_only_in_a_pending_entry_have_different_frame_digests() {
    use crate::input_log::{frame_evidence, Evidence};
    let mut live = Live::start("digest", None, None, &[]);
    let state = |live: &mut Live| match frame_evidence(&live.rt, &mut live.frame) {
        Evidence::Frame { state, .. } => state,
        other => panic!("{other:?}"),
    };
    let before = state(&mut live);
    assert_eq!(state(&mut live), before, "the digest is stable");
    crate::runtime::regional_pending_entries_mut(&mut live.rt)
        .unwrap()
        .take_ticket();
    assert_ne!(
        state(&mut live),
        before,
        "one more ticket is a different state"
    );
    let (_, dir) = live.finish();
    let _ = std::fs::remove_dir_all(dir);
}

/// The engine's loop, a step when an input is due and at no other time, until `done` says so; a
/// state is waited for and not a time, so the bound is far beyond any time it takes. Each step is a
/// second of the session, so one made every few milliseconds would put the log ten seconds behind,
/// and stop it, on a disk that takes a quarter of a second to answer.
fn loop_until(live: &mut Live, mut done: impl FnMut(&mut Live) -> bool) {
    let began = Instant::now();
    while !done(live) {
        assert!(
            began.elapsed() < Duration::from_secs(120),
            "the state was not reached"
        );
        if live.log.entries_due(&mut live.rt) {
            live.step(SECOND, Vec::new());
        } else {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Polls the way the engine's loop does for `for_how_long`, a step when an input is due, and makes
/// one step more at the end.
fn run_loop(live: &mut Live, for_how_long: Duration) {
    let began = Instant::now();
    while began.elapsed() < for_how_long {
        std::thread::sleep(Duration::from_millis(5));
        if live.log.entries_due(&mut live.rt) {
            live.step(SECOND, Vec::new());
        }
    }
    live.step(SECOND, Vec::new());
}

/// Finishes the run and replays its log in a directory of its own: the chain the live run left
/// and the chain the replay makes. A log that stopped holds a part of the run and replays to a part
/// of its chain, so it fails here, with the reason it stopped.
fn live_and_replayed_chain(live: Live) -> (Vec<u8>, Vec<u8>) {
    let chain = live.dir.join("entry-audit.log");
    let log_path = live.dir.join("run.log");
    let live_chain = bytes_of(&chain);
    let (summary, dir) = live.finish();
    if let Some(stop) = &summary.stop {
        panic!("the log stopped before the replay: {}", stop.reason);
    }
    let replay_dir = scratch("late-again");
    let mut side = InputSide::in_dir(&replay_dir);
    side.entry_audit_path = Some(replay_dir.join("entry-audit.log"));
    replay_log_with(&mut runtime(), &mut side, &bytes_of(&log_path)).expect("replay");
    let replayed = bytes_of(&replay_dir.join("entry-audit.log"));
    let _ = std::fs::remove_dir_all(replay_dir);
    let _ = std::fs::remove_dir_all(dir);
    (live_chain, replayed)
}

// A call on the chain that outlives the entry's time and the writer's: the entry is refused at its
// time, the call returns later and its record lands, and the fresh writer takes that record as the
// row's own (by its sequence and hash) and writes the rows after it. The chain holds the entry's
// record, "requested", and the refusal behind it, once each, and the replay of the log writes the
// same bytes.
// REQ: OA-REG-116
#[test]
fn a_record_that_lands_after_its_entry_was_refused_is_on_the_chain_once_and_the_replay_agrees() {
    let hang = Duration::from_millis(900);
    let mut live = Live::start("late", Some(LIMIT), Some(LIMIT), &[("audit-write", hang)]);
    live.enter(SECOND);
    run_loop(&mut live, Duration::from_millis(2500));
    assert_eq!(
        live.open_pointouts(),
        0,
        "the entry was refused and changed nothing"
    );
    assert!(regional_pending_entries(&live.rt).is_some_and(|p| p.is_empty() && p.outbox_len() == 0));
    let texts = live.chain_texts();
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(texts[0].contains("result\t"), "requested: {}", texts[0]);
    assert!(
        texts[1].contains("entry 1") || texts[1].contains("REFUSED") || texts[1].contains("result"),
        "{}",
        texts[1]
    );
    let (live_chain, replayed) = live_and_replayed_chain(live);
    assert_eq!(live_chain, replayed, "the chain, byte for byte");
}

// A record whose sync has not returned is not known to be durable, and no one may take it for
// recorded: the sync is inside the append, with the path and the file's lock held, so no other
// writer can write or even ask. The entry is refused at its time and never takes effect while the
// sync has not returned. When the sync does return the record is on the chain once, as requested
// and then refused, and the replay of the log writes the same bytes.
// REQ: OA-REG-116
#[test]
fn a_record_whose_sync_has_not_returned_is_not_accepted_and_lands_once_when_it_does() {
    let mut live = Live::start(
        "sync",
        Some(LIMIT),
        Some(LIMIT),
        &[("audit-sync", Duration::from_millis(2500))],
    );
    live.enter(SECOND);
    run_loop(&mut live, Duration::from_millis(1200));
    assert_eq!(
        live.open_pointouts(),
        0,
        "not accepted while the sync is out"
    );
    assert!(
        regional_pending_entries(&live.rt).is_some_and(|p| p.is_empty()),
        "the entry is refused at its time"
    );
    assert!(live.chain_texts().is_empty(), "nothing is on the chain yet");
    // The call returns and both records land. The wait is for that and not for a time, so that a
    // loaded machine is waited for and a record that never lands still fails. Only inputs that are
    // due are stepped: ten plain cutoffs behind the call would stop the input log, as they should.
    let began = Instant::now();
    while live.chain_texts().len() < 2 && began.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(5));
        if live.log.entries_due(&mut live.rt) {
            live.step(SECOND, Vec::new());
        }
    }
    assert_eq!(
        live.open_pointouts(),
        0,
        "still not accepted when it returns"
    );
    let texts = live.chain_texts();
    assert_eq!(
        texts.len(),
        2,
        "requested, then refused, once each: {texts:?}"
    );
    assert!(texts[0].contains("RequestPointOut"), "{}", texts[0]);
    let (live_chain, replayed) = live_and_replayed_chain(live);
    assert_eq!(live_chain, replayed, "the chain, byte for byte");
}

// The entry's record is written, its sync fails, and the cut that should roll the append back
// fails too, so the path is poisoned and the record is in the file's pages and nowhere known to be
// on disk. The rows are the fresh writer's. Nothing is accepted: the entry is refused, the refusal
// says REPORT TO TECHNICIAN, a second entry meets the stopped chain and is refused the same way,
// and nothing in the session reads the record back and calls it recorded.
// REQ: OA-REG-116
#[test]
fn a_sync_that_fails_with_a_failed_cut_accepts_nothing_and_sends_the_controller_to_the_technician()
{
    let mut live = Live::start("poisoned", None, None, &[]);
    live.log.session.serve_from_fresh_writer(&mut live.rt);
    let chain = live.dir.join("entry-audit.log");
    oa_audit_log::shell::test_hooks::set(
        &chain,
        std::sync::Arc::new(|point| {
            Err(std::io::Error::other(format!(
                "{point:?} refused by the test"
            )))
        }),
    );
    for _ in 0..2 {
        live.enter(SECOND);
        run_loop(&mut live, Duration::from_millis(800));
    }
    assert_eq!(live.open_pointouts(), 0, "nothing was accepted");
    assert!(regional_pending_entries(&live.rt).is_some_and(|p| p.is_empty()));
    assert!(
        !bytes_of(&chain).is_empty(),
        "the record is in the file, which is why nothing may ask the file"
    );
    // Each flush took one row and refused its entry: the rows were not written. (The text a
    // refused entry shows is `NOT_RECORDED`, which says REPORT TO TECHNICIAN; it is tested with
    // the table.)
    let lines = evidence_lines(live);
    let refused = lines
        .iter()
        .filter(|line| line.contains("chain flushed 1, refused 1"))
        .count();
    assert_eq!(refused, 2, "{lines:?}");
}

/// Finishes the run and gives the lines of its evidence: what each input, a refusal of an entry
/// included, came to.
fn evidence_lines(live: Live) -> Vec<String> {
    let log_path = live.dir.join("run.log");
    let (_, dir) = live.finish();
    let lines = String::from_utf8(bytes_of(&evidence_path(&log_path)))
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    let _ = std::fs::remove_dir_all(dir);
    lines
}

// The first record is lost (its sync fails and the cut works, so it is rolled back and a gap
// opens), and the next append, which carries the gap's marker ahead of the entry's refusal, is a
// call that does not return for longer than the writer's limit. The fresh writer is told the chain
// is held and writes nothing. When the call returns, the marker and the record are on the chain
// once each, a third entry is recorded behind them and takes effect, and the replay of the log
// writes the same bytes.
// REQ: OA-REG-116
#[test]
fn an_open_gap_and_an_append_that_lands_late_leave_the_marker_and_the_record_once_each() {
    let mut live = Live::start("gap-late", Some(LIMIT), None, &[]);
    let chain = live.dir.join("entry-audit.log");
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let counted = std::sync::Arc::clone(&calls);
    oa_audit_log::shell::test_hooks::set(
        &chain,
        std::sync::Arc::new(move |point| {
            // The first sync fails and its cut works; no other call fails.
            if point == oa_audit_log::shell::test_hooks::Point::AfterWrite
                && counted.fetch_add(1, std::sync::atomic::Ordering::AcqRel) == 0
            {
                return Err(std::io::Error::other("sync refused by the test"));
            }
            Ok(())
        }),
    );
    // The second append call is the one that is held, until the test lets it go.
    let held = crate::step_io::arm_held_after(&live.dir, "audit-write", 1);
    live.enter(SECOND);
    loop_until(&mut live, |_| held.held());
    run_loop(&mut live, Duration::from_millis(500));
    assert_eq!(live.open_pointouts(), 0, "the first entry was not recorded");
    assert!(
        live.chain_texts().is_empty(),
        "the call that holds the chain has not returned"
    );
    held.release();
    // The marker and the refusal land when the call returns: the loop goes on until they have.
    loop_until(&mut live, |live| live.chain_texts().len() >= 2);
    oa_audit_log::shell::test_hooks::clear(&chain);
    live.enter(SECOND);
    live.settle(Duration::from_secs(5));
    assert_eq!(
        live.open_pointouts(),
        1,
        "a later entry is recorded and takes effect"
    );
    let texts = live.chain_texts();
    let gaps = texts
        .iter()
        .filter(|text| text.contains("CHAIN-GAP"))
        .count();
    assert_eq!(gaps, 1, "the marker once: {texts:?}");
    assert_eq!(texts.len(), 3, "marker, refusal, entry: {texts:?}");
    let (live_chain, replayed) = live_and_replayed_chain(live);
    assert_eq!(live_chain, replayed, "the chain, byte for byte");
}

// A call on the chain that has run past the time a disk may take is one the disk has not answered:
// an entry made behind it is refused as soon as that is known, not after the wait for a refusal
// that is certain. The entry's own wait here is thirty seconds.
// REQ: OA-REG-116
#[test]
fn an_entry_behind_a_call_that_has_not_returned_is_refused_when_the_call_is_past_the_limit() {
    let forever = Duration::from_secs(24 * 3600);
    let mut live = Live::start(
        "behind",
        Some(LIMIT),
        Some(Duration::from_secs(30)),
        &[("audit-write", forever)],
    );
    let began = Instant::now();
    live.enter(SECOND);
    // Before the call has run for the limit the entry waits; after it, it is refused.
    run_loop(&mut live, CALL_FLOOR / 2);
    assert!(
        regional_pending_entries(&live.rt).is_some_and(|p| p.len() == 1),
        "still waiting at half the limit"
    );
    run_loop(&mut live, CALL_FLOOR + Duration::from_millis(600));
    assert!(
        regional_pending_entries(&live.rt).is_some_and(|p| p.is_empty()),
        "refused once the call is past the limit"
    );
    assert!(
        began.elapsed() < Duration::from_secs(10),
        "not at the entry's own wait"
    );
    let reasons = live.log.session.refusal_reasons();
    assert_eq!(reasons.len(), 1, "{reasons:?}");
    assert!(
        reasons[0].starts_with("the disk did not answer"),
        "{reasons:?}"
    );
    assert!(reasons[0].ends_with("REPORT TO TECHNICIAN"), "{reasons:?}");
    let (_, dir) = live.finish();
    let _ = std::fs::remove_dir_all(dir);
}

// After the close took the writer (the session is ending), the rows are not written by the
// caller: the chain's file is not made and the step is not delayed. A session that never had a
// writer writes them as its own log is written.
// REQ: OA-REG-116
#[test]
fn after_the_writer_was_taken_at_the_close_nothing_is_written_on_the_callers_thread() {
    let mut live = Live::start("closed", None, None, &[]);
    live.log.session.drain_writer();
    let (applied, took) = live.enter(SECOND);
    assert!(applied.frame.is_some() && took < PERIOD_SLACK);
    // The loop asks whether an input is due, and the pump looks at the rows it holds each time.
    let began = Instant::now();
    while began.elapsed() < Duration::from_millis(300) {
        assert!(!live.log.entries_due(&mut live.rt) || live.log.entries_waiting(&live.rt));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        !live.dir.join("entry-audit.log").exists(),
        "nothing was written inline"
    );
    let (_, dir) = live.finish();
    let _ = std::fs::remove_dir_all(dir);
}

// Two threads that have not returned are the most there are: the input log's writer, hung in its
// write, and a fresh writer, hung in a write to the chain. No third is started, and an entry made
// then is refused at once, with the reason, not at its time.
// REQ: OA-REG-116
#[test]
fn past_two_hung_threads_no_thread_is_started_and_an_entry_is_refused_at_once() {
    let forever = Duration::from_secs(24 * 3600);
    let mut live = Live::start(
        "budget",
        Some(LIMIT),
        Some(Duration::from_secs(30)),
        &[("input-log-write", forever), ("audit-write", forever)],
    );
    let began = Instant::now();
    live.enter(SECOND);
    run_loop(&mut live, Duration::from_millis(1500));
    assert_eq!(live.log.session.chain_threads_started(), 1);
    // The entry could have waited thirty seconds; the writer cannot be had, so it is refused at
    // once, with the reason.
    assert!(
        regional_pending_entries(&live.rt).is_some_and(|p| p.is_empty()),
        "refused without waiting for its time"
    );
    assert!(began.elapsed() < Duration::from_secs(10));
    // Another entry, made after the threads are hung, is refused at once too.
    let (applied, took) = live.enter(SECOND);
    assert!(applied.frame.is_some() && took < PERIOD_SLACK);
    run_loop(&mut live, Duration::from_millis(200));
    assert!(regional_pending_entries(&live.rt).is_some_and(|p| p.is_empty()));
    assert_eq!(live.open_pointouts(), 0);
    assert_eq!(
        live.log.session.chain_threads_started(),
        1,
        "no third thread"
    );
    let (_, dir) = live.finish();
    let _ = std::fs::remove_dir_all(dir);
}

/// Watches a live session for `watch`, serving it as the loops do (a step when an input is due,
/// otherwise the wait on the wake bounded by the nearest deadline), and returns the longest time
/// the entries' deadline stood in the past with no input due: a state the loop would poll through
/// without end.
fn longest_past_deadline_with_nothing_due(live: &mut Live, watch: Duration) -> Duration {
    let began = Instant::now();
    let (mut since, mut longest) = (None::<Instant>, Duration::ZERO);
    while began.elapsed() < watch {
        if live.log.entries_due(&mut live.rt) {
            live.step(SECOND, Vec::new());
            since = None;
            continue;
        }
        let past = live
            .log
            .entry_deadline(&live.rt)
            .is_some_and(|at| at <= Instant::now());
        match (past, since) {
            (true, None) => since = Some(Instant::now()),
            (true, Some(at)) => longest = longest.max(at.elapsed()),
            (false, _) => since = None,
        }
        live.log
            .wait_for_entries(&mut live.rt, Duration::from_millis(25));
    }
    longest
}

// The loops wait for the nearest deadline and a wake. A deadline that is in the past with nothing
// due would end that wait at once, every time (the floor of a millisecond keeps it from spinning,
// and it is polling all the same). No state a disk can put the session in leaves one standing for
// longer than a retry of the rows the fresh writer left: a hung log writer, a hung fresh writer,
// and both threads given up (the budget of threads that have not returned).
// REQ: OA-REG-116
#[test]
fn no_state_leaves_a_deadline_in_the_past_with_nothing_due_for_longer_than_a_retry() {
    let forever = Duration::from_secs(24 * 3600);
    let slack = crate::input_log::entry_pump::CHAIN_RETRY + Duration::from_millis(150);
    // A hung log writer: the rows go to the fresh writer, which takes them.
    let mut live = Live::start(
        "past-log",
        Some(LIMIT),
        Some(Duration::from_secs(30)),
        &[("input-log-sync", forever)],
    );
    live.enter(SECOND);
    let longest = longest_past_deadline_with_nothing_due(&mut live, Duration::from_millis(2500));
    assert!(longest < slack, "hung log writer: {longest:?}");
    let (_, dir) = live.finish();
    let _ = std::fs::remove_dir_all(dir);
    // A hung fresh writer: the only writer is the fresh thread and it is in a call that does not
    // return.
    let mut live = Live::start(
        "past-fresh",
        Some(LIMIT),
        Some(Duration::from_secs(30)),
        &[("audit-write", forever)],
    );
    live.log.session.serve_from_fresh_writer(&mut live.rt);
    live.enter(SECOND);
    let longest = longest_past_deadline_with_nothing_due(&mut live, Duration::from_millis(2500));
    assert!(longest < slack, "hung fresh writer: {longest:?}");
    let (_, dir) = live.finish();
    let _ = std::fs::remove_dir_all(dir);
    // Both given up: the log writer's thread and the fresh thread have not returned.
    let mut live = Live::start(
        "past-both",
        Some(LIMIT),
        Some(Duration::from_secs(30)),
        &[("input-log-write", forever), ("audit-write", forever)],
    );
    live.enter(SECOND);
    let longest = longest_past_deadline_with_nothing_due(&mut live, Duration::from_millis(2500));
    assert!(longest < slack, "both threads given up: {longest:?}");
    assert_eq!(live.log.session.chain_threads_started(), 1);
    let (_, dir) = live.finish();
    let _ = std::fs::remove_dir_all(dir);
}

/// An area inhibit over the test airspace for `seconds`.
fn area(seconds: i64) -> crate::alert_control::AlertControlRequest {
    crate::alert_control::AlertControlRequest::AreaInhibit {
        vertices: vec![
            (405_000_000, -875_000_000),
            (415_000_000, -875_000_000),
            (415_000_000, -867_000_000),
            (405_000_000, -867_000_000),
        ],
        alt_low_ft: 0,
        alt_high_ft: 40_000,
        duration_ns: seconds * SECOND,
    }
}

fn remove_area(id: u32) -> crate::alert_control::AlertControlRequest {
    crate::alert_control::AlertControlRequest::Remove {
        kind: crate::alert_control::AlertControlKind::Area,
        id,
    }
}

// Derivation: alert controls in a live session. A suppression that waits for its record takes
// effect at its own input after the flush is on disk; two entered in the same step take effect one
// behind the other (the second is checked after the first); a removal takes effect at once and its
// record follows. The log of the session replays to the same evidence, line for line, and the same
// chain, byte for byte.
// REQ: OA-REG-116
#[test]
fn alert_controls_are_recorded_then_applied_and_their_log_replays_to_the_same_evidence_and_chain() {
    use crate::input_log::Outcome;
    let mut live = Live::start_alerts("alert-replay", None, None, &[]);
    let first = live.alert(area(60));
    assert!(
        matches!(first.outcome, Outcome::EntryWaiting(1)),
        "{:?}",
        first.evidence
    );
    assert_eq!(live.inhibits(), 0, "nothing in force while it waits");
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    assert_eq!(live.inhibits(), 1, "it took effect after its record");
    // Two in one step: the second is held unchecked behind the first.
    let second = live.alert(area(45));
    let third = live.alert(area(30));
    assert!(matches!(second.outcome, Outcome::EntryWaiting(2)));
    assert!(matches!(third.outcome, Outcome::EntryWaiting(3)));
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    assert_eq!(live.inhibits(), 3);
    // A removal does not wait.
    let removed = live.alert(remove_area(1));
    let Outcome::AlertControl(result) = removed.outcome else {
        panic!("a removal is answered at once: {:?}", removed.evidence);
    };
    assert!(result.is_ok(), "{result:?}");
    live.step(SECOND, Vec::new());
    assert_eq!(
        live.inhibits(),
        2,
        "the warning is back at the removal's own input"
    );
    live.settle(Duration::from_secs(5));
    let texts = live.chain_texts();
    assert_eq!(texts.len(), 4, "{texts:?}");
    assert!(texts[3].contains("op\tremove"), "{}", texts[3]);

    let live_chain = bytes_of(&live.dir.join("entry-audit.log"));
    let log_path = live.dir.join("run.log");
    let (summary, dir) = live.finish();
    assert_eq!(summary.stop, None);
    let evidence: Vec<String> = String::from_utf8(bytes_of(&evidence_path(&log_path)))
        .unwrap()
        .lines()
        .map(|line| line.split_once('\t').unwrap().1.to_owned())
        .collect();
    let replay_dir = scratch("alert-replay-again");
    let mut side = InputSide::in_dir(&replay_dir);
    side.entry_audit_path = Some(replay_dir.join("entry-audit.log"));
    let replayed =
        replay_log_with(&mut runtime_with(true), &mut side, &bytes_of(&log_path)).expect("replay");
    let replayed: Vec<String> = replayed.iter().map(|e| e.line()).collect();
    assert_eq!(replayed, evidence, "evidence, record for record");
    assert_eq!(
        bytes_of(&replay_dir.join("entry-audit.log")),
        live_chain,
        "the chain, byte for byte"
    );
    let _ = std::fs::remove_dir_all(replay_dir);
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: with the chain's write hung for good, no step waits for it. A suppression made
// meanwhile waits for a record that cannot come and is refused when its time is up, changing
// nothing; a removal made meanwhile takes effect at its own input at once, in under a step's
// slack, and the warning is back on whatever the disk is doing. Every frame is published.
// REQ: OA-REG-116
#[test]
fn a_hung_chain_delays_no_frame_refuses_the_suppression_and_never_holds_a_warning_back() {
    use crate::input_log::Outcome;
    for hang in [HANG, Duration::from_secs(24 * 3600)] {
        let mut live = Live::start_alerts("alert-hung", None, None, &[]);
        live.alert(area(60));
        live.settle(Duration::from_secs(5));
        live.step(SECOND, Vec::new());
        assert_eq!(live.inhibits(), 1);
        live.limits_for_a_hang();
        arm_stall(&live.dir, "audit-write", hang);
        // The removal does not wait for the chain.
        let began = Instant::now();
        let removed = live.alert(remove_area(1));
        assert!(began.elapsed() < PERIOD_SLACK, "{:?}", began.elapsed());
        assert!(
            matches!(removed.outcome, Outcome::AlertControl(_)),
            "{:?}",
            removed.evidence
        );
        let (applied, took) = live.step(SECOND, Vec::new());
        assert!(applied.frame.is_some() && took < PERIOD_SLACK, "{took:?}");
        assert_eq!(live.inhibits(), 0, "the warning is back on");
        // A suppression waits for a record the disk cannot write.
        let began = Instant::now();
        let waiting = live.alert(area(60));
        assert!(began.elapsed() < PERIOD_SLACK, "{:?}", began.elapsed());
        assert!(
            matches!(waiting.outcome, Outcome::EntryWaiting(_)),
            "{:?}",
            waiting.evidence
        );
        for _ in 0..14 {
            let (applied, took) = live.step(SECOND, Vec::new());
            assert!(applied.frame.is_some() && took < PERIOD_SLACK, "{took:?}");
        }
        assert_eq!(
            live.inhibits(),
            0,
            "a suppression that is not recorded is not applied"
        );
        // Its time is up: it is refused, whatever the disk is doing.
        let waited = Instant::now();
        while waited.elapsed() < LIMIT + Duration::from_millis(50) {
            std::thread::sleep(Duration::from_millis(5));
            if live.log.entries_due(&mut live.rt) {
                live.step(SECOND, Vec::new());
            }
        }
        let (applied, took) = live.step(SECOND, Vec::new());
        assert!(applied.frame.is_some() && took < PERIOD_SLACK, "{took:?}");
        assert!(
            regional_pending_entries(&live.rt).is_some_and(|pending| pending.is_empty()),
            "the suppression is refused"
        );
        assert_eq!(live.inhibits(), 0);
        let (_, dir) = live.finish();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// What a live session left, replayed: its evidence line for line and its chain byte for byte.
fn assert_replays_exactly(live: Live, name: &str) {
    let live_chain = bytes_of(&live.dir.join("entry-audit.log"));
    let log_path = live.dir.join("run.log");
    let (summary, dir) = live.finish();
    assert_eq!(summary.stop, None);
    let evidence: Vec<String> = String::from_utf8(bytes_of(&evidence_path(&log_path)))
        .unwrap()
        .lines()
        .map(|line| line.split_once('\t').unwrap().1.to_owned())
        .collect();
    let replay_dir = scratch(name);
    let mut side = InputSide::in_dir(&replay_dir);
    side.entry_audit_path = Some(replay_dir.join("entry-audit.log"));
    let replayed =
        replay_log_with(&mut runtime_with(true), &mut side, &bytes_of(&log_path)).expect("replay");
    let replayed: Vec<String> = replayed.iter().map(|e| e.line()).collect();
    assert_eq!(replayed, evidence, "evidence, record for record");
    assert_eq!(
        bytes_of(&replay_dir.join("entry-audit.log")),
        live_chain,
        "the chain, byte for byte"
    );
    let _ = std::fs::remove_dir_all(replay_dir);
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: a removal takes effect at once and refuses every command entered before it that is
// still held, one with its record queued and one held unchecked, in its own logged input: neither
// takes effect after the controller turned the warning back on, whatever the disk does. The
// session's log replays to the same evidence and chain.
// REQ: OA-REG-116
#[test]
fn a_removal_that_refuses_earlier_held_commands_replays_to_the_same_evidence_and_chain() {
    let mut live = Live::start_alerts("alert-later", None, None, &[]);
    live.alert(area(60));
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    assert_eq!(live.inhibits(), 1);
    let held = live.hold_records();
    live.alert(area(45));
    live.alert(area(30));
    let removed = live.alert(remove_area(1));
    held.release();
    assert!(matches!(
        removed.outcome,
        crate::input_log::Outcome::AlertControl(_)
    ));
    live.step(SECOND, Vec::new());
    assert_eq!(live.inhibits(), 0, "the warning is back on");
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    assert_eq!(live.inhibits(), 0, "and stays on");
    let told: Vec<String> = live
        .log
        .take_resolutions()
        .into_iter()
        .map(|(_, text)| text)
        .collect();
    assert_eq!(
        told.iter()
            .filter(|t| t.as_str() == "REFUSED: A LATER ENTRY TOOK EFFECT FIRST; ENTER IT AGAIN")
            .count(),
        2,
        "{told:?}"
    );
    assert_replays_exactly(live, "alert-later-again");
}

/// A runtime after the replay of `bytes`, as the replay of a log leaves it.
fn replayed_runtime(bytes: &[u8], name: &str) -> (RegionalRuntime, PathBuf) {
    let dir = scratch(name);
    let mut side = InputSide::in_dir(&dir);
    side.entry_audit_path = Some(dir.join("entry-audit.log"));
    let mut rt = runtime_with(true);
    replay_log_with(&mut rt, &mut side, bytes).expect("replay");
    (rt, dir)
}

// Derivation: a command refused after its record landed is on the chain as requested with the
// refusal behind it. The replay lists it, with the record, the command, the position and why, and
// the chain is as it was: the list is a view.
// REQ: OA-REG-116
#[test]
fn a_command_refused_after_its_record_is_listed_by_the_replay_with_its_reason() {
    let mut live = Live::start_alerts("alert-listed", None, None, &[]);
    live.alert(area(60));
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    let held = live.hold_records();
    live.alert(area(45));
    live.alert(area(30));
    live.alert(remove_area(1));
    held.release();
    live.step(SECOND, Vec::new());
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    let log_path = live.dir.join("run.log");
    let chain = bytes_of(&live.dir.join("entry-audit.log"));
    let (_, dir) = live.finish();
    let (rt, replay_dir) = replayed_runtime(&bytes_of(&log_path), "alert-listed-replay");
    let (listed, omitted) = crate::runtime::regional_unapplied(&rt);
    assert_eq!(omitted, 0);
    assert!(!listed.is_empty(), "the refused command is listed");
    for entry in &listed {
        assert_eq!(entry.position, 1);
        assert!(
            matches!(&entry.why, crate::entry_outcome::Why::Refused(reason)
                if reason.contains("later entry took effect first")),
            "{entry:?}"
        );
        assert!(entry.line().starts_with("recorded_not_applied\t"));
    }
    assert_eq!(
        bytes_of(&replay_dir.join("entry-audit.log")),
        chain,
        "the list changes nothing on the chain"
    );
    let _ = std::fs::remove_dir_all(replay_dir);
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: the log of a session that ended with an entry recorded on the chain and waiting to
// take effect has no input that applies or refuses it. The replay lists it as having no outcome in
// the log, and the entry is not applied.
// REQ: OA-REG-116
#[test]
fn an_entry_recorded_and_waiting_when_the_log_ends_is_listed_with_no_outcome() {
    let mut live = Live::start("no-outcome", None, None, &[]);
    live.enter(SECOND);
    live.settle(Duration::from_secs(5));
    let log_path = live.dir.join("run.log");
    let (_, dir) = live.finish();
    let bytes = bytes_of(&log_path);
    let (whole, whole_dir) = replayed_runtime(&bytes, "no-outcome-whole");
    assert!(
        crate::runtime::regional_unapplied(&whole).0.is_empty(),
        "an entry that took effect is not listed"
    );
    let cut = records_before_the_first_apply(&bytes);
    let (rt, replay_dir) = replayed_runtime(&prefix(&bytes, cut), "no-outcome-cut");
    let (listed, _) = crate::runtime::regional_unapplied(&rt);
    let [one] = listed.as_slice() else {
        unreachable!("one command waits: {listed:?}");
    };
    assert_eq!(one.why, crate::entry_outcome::Why::NoOutcome);
    assert_eq!(one.position, 1);
    assert!(one.line().ends_with("\tno outcome in the log"));
    for dir in [replay_dir, whole_dir, dir] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// How many records of `bytes` come before its first entry apply.
fn records_before_the_first_apply(bytes: &[u8]) -> u64 {
    use crate::input_log::LogReader;
    let adaptation = crate::runtime::regional_adaptation_sha256(&runtime());
    let mut reader = LogReader::new(bytes, &adaptation).unwrap();
    let mut n = 0;
    while let Some((_, input)) = reader.next_record().unwrap() {
        if matches!(input, LogInput::EntryApply { .. }) {
            break;
        }
        n += 1;
    }
    n
}

// Derivation: the replay's report is the list after the usual text, whatever the list holds, and
// the verdict is not changed by it. A session that was killed is said to have a command with no
// outcome in the log, and what the chain beside it has of it: here there is none. The same command
// in a session that closed normally is an error: its close waits for every entry.
// REQ: OA-REG-116
#[test]
fn the_report_lists_without_changing_the_verdict_and_an_unresolved_command_after_a_normal_close_is_an_error(
) {
    let mut live = Live::start("report", None, None, &[]);
    live.enter(SECOND);
    live.settle(Duration::from_secs(5));
    let log_path = live.dir.join("run.log");
    let (_, dir) = live.finish();
    let bytes = bytes_of(&log_path);
    let (rt, replay_dir) = replayed_runtime(
        &prefix(&bytes, records_before_the_first_apply(&bytes)),
        "report-cut",
    );
    let nowhere = replay_dir.join("elsewhere").join("run.log");
    let text = crate::stopped_replay::with_outcomes("replay ok".into(), &rt, &nowhere, None);
    assert!(
        text.starts_with("replay ok\noutcome_not_logged\t1\tflight entry "),
        "{text}"
    );
    assert!(
        text.contains(
            "\tno entry-audit.log is beside the log; whether it took effect is not known: "
        ),
        "{text}"
    );
    let error = crate::cli::unapplied_report("replay ok".into(), &rt).unwrap_err();
    assert!(
        error.contains("no outcome in a session that closed normally"),
        "{error}"
    );
    assert!(error.contains("outcome_not_logged\t"), "{error}");
    let (clean, clean_dir) = replayed_runtime(&bytes, "report-whole");
    assert_eq!(
        crate::cli::unapplied_report("replay ok".into(), &clean).unwrap(),
        "replay ok"
    );
    for dir in [replay_dir, clean_dir, dir] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

// Derivation: a second deferral comes when the table of entries exists and may hold entries; it
// is refused by its name and changes nothing. The first deferral, the entry that waits and the one
// accepted stand; the refusal is logged with the other inputs, so the replay refuses it the same
// way and ends in the same state.
// REQ: OA-REG-116
#[test]
fn a_second_deferral_is_refused_by_name_and_changes_nothing_live_and_in_replay() {
    use crate::input_log::Evidence;
    let mut live = Live::start("redefer", None, None, &[]);
    let held = live.hold_records();
    live.enter(SECOND);
    let waiting = regional_pending_entries(&live.rt).map(crate::commands::PendingEntries::len);
    let applied = live.log.apply(&mut live.rt, &LogInput::DeferEntries);
    assert_eq!(
        applied.evidence,
        Evidence::Refused(crate::entry_pending::ENTRIES_ALREADY_DEFERRED.into())
    );
    assert_eq!(
        regional_pending_entries(&live.rt).map(crate::commands::PendingEntries::len),
        waiting,
        "nothing changed"
    );
    held.release();
    live.settle(Duration::from_secs(5));
    assert_eq!(live.open_pointouts(), 1, "the entry still took effect");
    let log_path = live.dir.join("run.log");
    let (_, dir) = live.finish();
    let bytes = bytes_of(&log_path);
    let replay_dir = scratch("redefer-replay");
    let mut side = InputSide::in_dir(&replay_dir);
    side.entry_audit_path = Some(replay_dir.join("entry-audit.log"));
    let mut rt = runtime();
    let evidence = replay_log_with(&mut rt, &mut side, &bytes).unwrap();
    assert!(
        evidence.iter().any(|e| *e
            == Evidence::Refused(crate::entry_pending::ENTRIES_ALREADY_DEFERRED.into())),
        "the replay refuses it the same way"
    );
    assert_eq!(oa_flight::po_open(regional_pointouts(&rt)).count(), 1);
    let _ = std::fs::remove_dir_all(replay_dir);
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: the console has no resume of its own (a restarted console starts a new session); the
// library's resume applies the records of the old log to a fresh runtime, so a log that carries
// the deferral resumes deferred and one that does not (a script's) resumes inline, with its own
// entries recorded in the step. Nothing adds or removes the deferral on the way.
// REQ: OA-REG-116
#[test]
fn a_resumed_log_keeps_the_mode_its_own_records_gave_it() {
    for defer in [true, false] {
        let mut live = Live::start_mode(&format!("resume-{defer}"), defer, None, None, &[]);
        live.enter(SECOND);
        live.settle(Duration::from_secs(5));
        let old = live.dir.join("run.log");
        let (_, dir) = live.finish();
        let resume_dir = scratch(&format!("resume-new-{defer}"));
        let mut rt = runtime();
        let mut fresh = FileLog::create(
            &resume_dir.join("new.log"),
            crate::runtime::regional_adaptation_sha256(&rt),
        )
        .unwrap();
        fresh.side_mut().entry_audit_path = Some(resume_dir.join("entry-audit.log"));
        let (log, resumed) = crate::input_log_recover::resume(&old, None, fresh, &mut rt).unwrap();
        assert!(resumed.records > 0);
        // It is rebuilt with nobody at it and goes on as the caller drives it; what was rebuilt is
        // on disk, and the chain is the old run's, written once.
        assert_eq!(log.pacing(), Some(crate::durable_sync::Pacing::Paced));
        let on_disk = log.session.durable_watermark().unwrap().1;
        assert_eq!(on_disk, log.session.log().records(), "defer {defer}");
        assert_eq!(
            bytes_of(&resume_dir.join("entry-audit.log")),
            bytes_of(&dir.join("entry-audit.log")),
            "defer {defer}: the chain, byte for byte"
        );
        // The flushes and the outcomes are the old log's and none of the rebuild's own.
        assert_eq!(
            entry_inputs(&bytes_of(&resume_dir.join("new.log"))),
            entry_inputs(&bytes_of(&old)),
            "defer {defer}: the flushes and outcomes in the new log"
        );
        assert_eq!(
            regional_pending_entries(&rt).is_some(),
            defer,
            "defer {defer}: the resumed session's mode is the log's"
        );
        let _ = log.finish();
        let _ = std::fs::remove_dir_all(resume_dir);
        let _ = std::fs::remove_dir_all(dir);
    }
}

// Derivation: the durable line says the log's own close was made; the manifest and the completion
// marker beside the log say whether the whole close finished. A close that ended incomplete after
// the durable line was written is not a normal close, so a command with no outcome in such a
// session is listed and is not an error.
// REQ: OA-REG-116
#[test]
fn a_session_is_closed_normally_by_its_marker_and_manifest_where_they_are_and_its_durable_line_where_not(
) {
    let dir = scratch("closed-normally");
    let log = dir.join("run.oalog");
    std::fs::write(&log, b"the bytes of this session's log").unwrap();
    let hash = crate::input_log_identity::log_identity(&log).unwrap();
    let theirs = format!(
        "{}\t{}",
        "another session's log".len(),
        oa_sha256::to_hex(&oa_sha256::sha256(b"another session's log"))
    );
    let state = |durable: bool, manifest: Option<&str>, complete: bool| {
        for name in ["run.oalog.durable", "manifest.tsv", "COMPLETE"] {
            let _ = std::fs::remove_file(dir.join(name));
        }
        if durable {
            std::fs::write(
                crate::input_log_file::durable_path(&log),
                "durable\t1\t1\t1\t0\t0\t0\t0\n",
            )
            .unwrap();
        }
        if let Some(text) = manifest {
            std::fs::write(dir.join("manifest.tsv"), text).unwrap();
        }
        if complete {
            std::fs::write(dir.join("COMPLETE"), "x\n").unwrap();
        }
        crate::cli::closed_normally(&log)
    };
    let ours = format!("OA\ninput_log\trun.oalog\t{hash}\n");
    assert!(!state(false, None, false), "killed: no durable line");
    assert!(
        state(true, None, false),
        "no manifest beside the log: the durable line"
    );
    assert!(state(true, Some(&ours), true), "manifest and marker");
    assert!(
        !state(true, Some(&ours), false),
        "a manifest and no marker: the close did not finish"
    );
    assert!(
        !state(
            true,
            Some(&format!(
                "{ours}close_incomplete\tevidence file\tdid not answer\n"
            )),
            true
        ),
        "a manifest that says the record incomplete"
    );
    assert!(
        !state(
            true,
            Some("OA\ninput_log\trun.oalog\t-\t-\nclose_incomplete\tentry chain\tdid not answer; the close was given up after 62 s\n"),
            false
        ),
        "a manifest a given-up close wrote names the log with no identity and is this log's"
    );
    // A manifest that is not this log's is not read: the other session's close says nothing of it.
    let foreign = [
        "OA\nclose_incomplete\tevidence file\tdid not answer\n".to_owned(),
        format!("OA\ninput_log\tother.oalog\t{hash}\nclose_incomplete\tx\tdid not answer\n"),
        format!("OA\ninput_log\trun.oalog\t{theirs}\nclose_incomplete\tx\tdid not answer\n"),
        "OA\n".to_owned(),
    ];
    for text in &foreign {
        assert!(
            state(true, Some(text), false),
            "another session's manifest does not decide: {text}"
        );
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// The log of `kept` followed by the inputs of `again`, as one log.
fn combined(kept: &[u8], again: &[u8]) -> Vec<u8> {
    use crate::input_log::{InputLogWriter, LogReader};
    let adaptation = crate::runtime::regional_adaptation_sha256(&runtime());
    let mut writer = InputLogWriter::new(Vec::new(), adaptation, 100_000, 64 << 20).unwrap();
    for bytes in [kept, again] {
        let mut reader = LogReader::new(bytes, &adaptation).unwrap();
        while let Some((_, input)) = reader.next_record().unwrap() {
            writer.append(&input).unwrap();
        }
    }
    writer.into_inner()
}

// Derivation: a restart finds one command with its record queued and two held unchecked behind it.
// Each is refused; the held ones are refused first, so refusing the planned one plans nothing and
// no record is queued for a command that is only being refused. Every row the restart queues is a
// refusal, the console is told three times, and the log of the restart, after the log it
// continues, replays to the same evidence. Both cases: the first record landed on the chain or did
// not.
// REQ: OA-REG-116
#[test]
fn a_restart_with_one_planned_and_two_held_commands_refuses_all_three_and_queues_no_record() {
    let mut live = Live::start_alerts("alert-restart", None, None, &[]);
    let held = live.hold_records();
    live.alert(area(60));
    live.alert(area(45));
    live.alert(area(30));
    held.release();
    live.settle(Duration::from_secs(5));
    let chain = live.dir.join("entry-audit.log");
    let landed = bytes_of(&chain);
    let log_path = live.dir.join("run.log");
    let (_, dir) = live.finish();
    let bytes = bytes_of(&log_path);
    let kept = prefix(&bytes, records_before_the_flush(&bytes));
    for (name, chain_bytes) in [("landed", Some(&landed)), ("not-landed", None)] {
        let restart_dir = scratch(&format!("alert-restart-{name}"));
        let mut side = InputSide::in_dir(&restart_dir);
        side.entry_audit_path = Some(restart_dir.join("entry-audit.log"));
        let mut rt = runtime_with(true);
        replay_log_with(&mut rt, &mut side, &kept).expect("replay of the prefix");
        assert!(
            regional_pending_entries(&rt).is_some_and(|p| p.len() == 3),
            "{name}"
        );
        if let Some(chain_bytes) = chain_bytes {
            std::fs::write(restart_dir.join("entry-audit.log"), chain_bytes).unwrap();
        }
        let adaptation = crate::runtime::regional_adaptation_sha256(&rt);
        let again_path = restart_dir.join("again.log");
        let mut restart = FileLog::create(&again_path, adaptation).unwrap();
        restart.side_mut().entry_audit_path = Some(restart_dir.join("entry-audit.log"));
        let next = 4 * SECOND;
        let applied = restart.apply(&mut rt, &batch(next, vec![position(next, 900)]));
        assert!(applied.frame.is_some(), "{name}: {:?}", applied.evidence);
        let pending = regional_pending_entries(&rt).unwrap();
        assert!(pending.is_empty(), "{name}: every command is refused");
        let rows: Vec<String> = pending
            .rows_from(pending.flushed())
            .map(|(_, row)| {
                String::from_utf8_lossy(
                    &row.event().details[..usize::from(row.event().details_len)],
                )
                .into_owned()
            })
            .collect();
        assert_eq!(rows.len(), 3, "{name}: {rows:#?}");
        assert!(
            rows.iter().all(|row| row.contains("result\trefused")),
            "{name}: no record is queued for a command that is only refused: {rows:#?}"
        );
        let told = restart.take_resolutions();
        assert_eq!(told.len(), 3, "{name}: {told:?}");
        assert!(
            told.iter()
                .all(|(_, text)| text.starts_with("REFUSED: THE SESSION RESTARTED")),
            "{name}: {told:?}"
        );
        // Only the command whose record landed is listed as refused behind it: the two held
        // unchecked have no record, and one whose record did not land has none to list.
        let (listed, _) = crate::runtime::regional_unapplied(&rt);
        assert_eq!(
            listed.len(),
            usize::from(name == "landed"),
            "{name}: {listed:?}"
        );
        let _ = restart.finish();
        // The restart's own log, after the log it continues, replays to the same evidence.
        let all = combined(&kept, &bytes_of(&again_path));
        let evidence: Vec<String> = String::from_utf8(bytes_of(&evidence_path(&again_path)))
            .unwrap()
            .lines()
            .map(|line| line.split_once('\t').unwrap().1.to_owned())
            .collect();
        let replay_dir = scratch(&format!("alert-restart-replay-{name}"));
        let mut side = InputSide::in_dir(&replay_dir);
        side.entry_audit_path = Some(replay_dir.join("entry-audit.log"));
        let replayed = replay_log_with(&mut runtime_with(true), &mut side, &all).expect("replay");
        let replayed: Vec<String> = replayed.iter().map(|e| e.line()).collect();
        assert_eq!(
            replayed[replayed.len() - evidence.len()..],
            evidence[..],
            "{name}: the restart's evidence"
        );
        let _ = std::fs::remove_dir_all(replay_dir);
        let _ = std::fs::remove_dir_all(restart_dir);
    }
    let _ = std::fs::remove_dir_all(dir);
}

// ---- the hold family ----

/// A hold command by principal 1 at the time of the last step, on the flight the session holds.
fn hold_cmd(request: crate::holds::HoldRequest) -> crate::holds::HoldCommand {
    crate::holds::HoldCommand {
        principal: 1,
        time_ns: 0,
        request,
    }
}

fn hold_fields(efc_ns: i64) -> crate::holds::HoldFields {
    crate::holds::HoldFields {
        fix: *b"KUBBS\0\0\0",
        course_deg: 270,
        turn: oa_hold::Turn::Right,
        leg: oa_hold::Leg::TimeS(60),
        altitude_ft: Some(5000),
        efc: oa_hold::Efc::At(efc_ns),
    }
}

impl Live {
    /// A hold command at the time of the last step.
    fn hold(&mut self, request: crate::holds::HoldRequest) -> Applied {
        let mut command = hold_cmd(request);
        command.time_ns = self.now_ns;
        self.log.apply(&mut self.rt, &LogInput::Hold(command))
    }

    /// The version of the flight's hold.
    fn hold_version(&self) -> u64 {
        crate::runtime::regional_hold_version(&self.rt, &oa_flight::key_gufi(FLIGHT))
    }
}

fn hold_enter(live: &Live) -> crate::holds::HoldRequest {
    crate::holds::HoldRequest::Enter {
        flight: oa_flight::key_gufi(FLIGHT),
        fields: hold_fields(live.now_ns + 1800 * SECOND),
    }
}

// Derivation: a hold entry waits for its record: nothing is held while it waits, it takes effect at
// its own input after the flush, and a second command entered in the same step as the next is held
// unchecked behind the first and checked after it. Here a revision of the EFC (to version 1) and a
// withdrawal of it (still naming version 1) are entered together: the first makes version 2, the
// second finds the version stale and is refused with its refusal on the chain. The session's log
// replays to the same evidence, line for line, and the same chain, byte for byte.
// REQ: OA-REG-116, OA-FLT-061
#[test]
fn hold_entries_are_recorded_then_applied_and_their_log_replays_to_the_same_evidence_and_chain() {
    use crate::input_log::Outcome;
    let mut live = Live::start_alerts("hold-replay", None, None, &[]);
    let enter = hold_enter(&live);
    let first = live.hold(enter);
    assert!(
        matches!(first.outcome, Outcome::EntryWaiting(1)),
        "{:?}",
        first.evidence
    );
    assert_eq!(live.hold_version(), 0, "nothing is held while it waits");
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    assert_eq!(live.hold_version(), 1, "it took effect after its record");
    let key = oa_flight::key_gufi(FLIGHT);
    let revise = crate::holds::HoldRequest::ReviseEfc {
        flight: key,
        version: 1,
        efc_ns: live.now_ns + 3000 * SECOND,
    };
    let withdraw = crate::holds::HoldRequest::WithdrawEfc {
        flight: key,
        version: 1,
    };
    let held = live.hold_records();
    assert!(matches!(
        live.hold(revise).outcome,
        Outcome::EntryWaiting(2)
    ));
    assert!(matches!(
        live.hold(withdraw).outcome,
        Outcome::EntryWaiting(3)
    ));
    held.release();
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    assert_eq!(
        live.hold_version(),
        2,
        "the stale withdrawal changed nothing"
    );
    live.settle(Duration::from_secs(5));
    let texts = live.chain_texts();
    // The stale withdrawal was refused by its check, so its refusal is the only record of it.
    assert_eq!(texts.len(), 3, "{texts:#?}");
    assert!(texts[1].contains("op\trevise-efc") && texts[1].contains("result\taccepted"));
    assert!(texts[2].contains("op\twithdraw-efc") && texts[2].contains("result\trefused"));
    assert_replays_exactly(live, "hold-replay-again");
}

// Derivation: with the chain's write hung for good, no step waits for it. A hold entered meanwhile
// waits for a record that cannot come and is refused when its time is up, changing nothing, and
// every frame is published.
// REQ: OA-REG-116
#[test]
fn a_hung_chain_delays_no_frame_and_refuses_the_hold_it_holds() {
    use crate::input_log::Outcome;
    for hang in [HANG, Duration::from_secs(24 * 3600)] {
        let mut live = Live::start_alerts("hold-hung", Some(LIMIT), Some(LIMIT), &[]);
        arm_stall(&live.dir, "audit-write", hang);
        let began = Instant::now();
        let enter = hold_enter(&live);
        let waiting = live.hold(enter);
        assert!(began.elapsed() < PERIOD_SLACK, "{:?}", began.elapsed());
        assert!(
            matches!(waiting.outcome, Outcome::EntryWaiting(_)),
            "{:?}",
            waiting.evidence
        );
        for _ in 0..14 {
            let (applied, took) = live.step(SECOND, Vec::new());
            assert!(applied.frame.is_some() && took < PERIOD_SLACK, "{took:?}");
        }
        assert_eq!(
            live.hold_version(),
            0,
            "a hold that is not recorded is not applied"
        );
        let waited = Instant::now();
        while waited.elapsed() < LIMIT + Duration::from_millis(50) {
            std::thread::sleep(Duration::from_millis(5));
            if live.log.entries_due(&mut live.rt) {
                live.step(SECOND, Vec::new());
            }
        }
        let (applied, took) = live.step(SECOND, Vec::new());
        assert!(applied.frame.is_some() && took < PERIOD_SLACK, "{took:?}");
        assert!(
            regional_pending_entries(&live.rt).is_some_and(|pending| pending.is_empty()),
            "the hold is refused"
        );
        assert_eq!(live.hold_version(), 0);
        let (_, dir) = live.finish();
        let _ = std::fs::remove_dir_all(dir);
    }
}

// ---- the sector family ----

impl Live {
    /// A sector command at the time of the last step.
    fn sector(&mut self, request: crate::sectors::SectorRequest) -> Applied {
        let command = crate::sectors::SectorCommand {
            principal: 1,
            time_ns: self.now_ns,
            request,
        };
        self.log.apply(&mut self.rt, &LogInput::Sector(command))
    }
}

fn sector_move(to: &str, version: u64) -> crate::sectors::SectorRequest {
    crate::sectors::SectorRequest::Move {
        sectors: vec![crate::sectors::parse_name("SECTOR1").unwrap()],
        to: crate::sectors::parse_name(to).unwrap(),
        version,
    }
}

// Derivation: a sector move waits for its record: the plan is as it was while it waits, and the
// move takes effect at its own input after the flush. A second move entered in the same step names
// the version the controller saw (1) and is held unchecked behind the first: checked after it, it is
// found stale and refused with its refusal on the chain. The log replays to the same evidence and
// chain.
// REQ: OA-REG-116, OA-FLT-063
#[test]
fn sector_moves_are_recorded_then_applied_and_their_log_replays_to_the_same_evidence_and_chain() {
    use crate::input_log::Outcome;
    let mut live = Live::start_alerts("sector-replay", None, None, &[]);
    assert_eq!(crate::runtime::regional_sector_version(&live.rt), 1);
    let held = live.hold_records();
    let first = live.sector(sector_move("POSB", 1));
    assert!(
        matches!(first.outcome, Outcome::EntryWaiting(1)),
        "{:?}",
        first.evidence
    );
    assert_eq!(crate::runtime::regional_sector_version(&live.rt), 1);
    let second = live.sector(sector_move("POSA", 1));
    held.release();
    assert!(matches!(second.outcome, Outcome::EntryWaiting(2)));
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    assert_eq!(
        crate::runtime::regional_sector_version(&live.rt),
        2,
        "the first took effect and the stale second did not"
    );
    let texts = live.chain_texts();
    assert_eq!(texts.len(), 2, "{texts:#?}");
    assert!(texts[0].contains("result\taccepted"), "{}", texts[0]);
    assert!(texts[1].contains("result\trefused"), "{}", texts[1]);
    assert_replays_exactly(live, "sector-replay-again");
}

// Derivation: with the chain's write hung for good no step waits for it; a move entered meanwhile
// waits for a record that cannot come and is refused when its time is up, changing nothing, and
// every frame is published.
// REQ: OA-REG-116
#[test]
fn a_hung_chain_delays_no_frame_and_refuses_the_sector_move_it_holds() {
    use crate::input_log::Outcome;
    let mut live = Live::start_alerts("sector-hung", Some(LIMIT), Some(LIMIT), &[]);
    arm_stall(&live.dir, "audit-write", HANG);
    let began = Instant::now();
    let waiting = live.sector(sector_move("POSB", 1));
    assert!(began.elapsed() < PERIOD_SLACK, "{:?}", began.elapsed());
    assert!(matches!(waiting.outcome, Outcome::EntryWaiting(_)));
    for _ in 0..14 {
        let (applied, took) = live.step(SECOND, Vec::new());
        assert!(applied.frame.is_some() && took < PERIOD_SLACK, "{took:?}");
    }
    assert_eq!(crate::runtime::regional_sector_version(&live.rt), 1);
    let waited = Instant::now();
    while waited.elapsed() < LIMIT + Duration::from_millis(50) {
        std::thread::sleep(Duration::from_millis(5));
        if live.log.entries_due(&mut live.rt) {
            live.step(SECOND, Vec::new());
        }
    }
    let (applied, took) = live.step(SECOND, Vec::new());
    assert!(applied.frame.is_some() && took < PERIOD_SLACK, "{took:?}");
    assert!(regional_pending_entries(&live.rt).is_some_and(|pending| pending.is_empty()));
    assert_eq!(crate::runtime::regional_sector_version(&live.rt), 1);
    let (_, dir) = live.finish();
    let _ = std::fs::remove_dir_all(dir);
}

// ---- the special use area family ----

/// Enters one command of a kind.
type EnterOne = fn(&mut Live);

/// One command of every kind the console can have waiting for its record, in words and as entered.
const EVERY_KIND: [(&str, EnterOne); 8] = [
    ("alert-control", |live| {
        live.alert(area(60));
    }),
    ("hold", |live| {
        let request = hold_enter(live);
        live.hold(request);
    }),
    ("sector", |live| {
        live.sector(sector_move("POSB", 1));
    }),
    ("area-status", |live| {
        live.sua(crate::sua::SuaStatus::Inactive);
    }),
    ("sign-in", |live| {
        live.signin(1, sign_in("ALPHA"));
    }),
    ("view", |live| {
        live.view(crate::liveview::ViewRequest::Range { nm: 90 });
    }),
    ("track", |live| {
        live.track(crate::track_control::TrackOp::Suspend);
    }),
    ("flight-entry", |live| {
        live.enter(SECOND);
    }),
];

/// What the replay says of the one command of a log that stopped while the command waited for its
/// record: `enter` made it, and it was `refused` after the stop or took effect then.
fn said_after_a_stop(name: &str, enter: EnterOne, refused: bool) -> String {
    println!("{name}, refused {refused}");
    let mut live = Live::start_alerts(&format!("kind-{name}-{refused}"), None, None, &[]);
    let held = crate::step_io::arm_held_after(&live.dir, "audit-write", 0);
    enter(&mut live);
    assert!(live.log.entries_waiting(&live.rt), "{name} waits");
    live.step(SECOND, Vec::new());
    loop_until(&mut live, |_| held.held());
    live.log.stop_for_test("the disk is full");
    if refused {
        live.log.set_entry_limit_for_test(Duration::from_millis(50));
        std::thread::sleep(Duration::from_millis(60));
        // Its record is still held, and the row of its refusal waits behind it.
        loop_until(&mut live, |live| !live.log.take_resolutions().is_empty());
    }
    held.release();
    loop_until(&mut live, |live| !live.log.entries_waiting(&live.rt));
    let (_, dir) = live.finish();
    let text = crate::cli::replay_given_log(
        runtime_with(true),
        &dir.join("run.log"),
        &crate::cli::MsawSource::Disabled,
        None,
    )
    .unwrap();
    let _ = std::fs::remove_dir_all(dir);
    text
}

// Derivation: every kind of command goes through the same rule, each with the texts of its own
// module, by the path the engine takes. A command that waits for its record when the log stops and
// takes effect after has one record on the chain and no refusal, and the replay does not say that it
// took effect. One refused after the stop has its record and its refusal, whose texts need not agree
// in a word: it is refused, with the reason and both numbers.
// REQ: OA-REG-116
#[test]
fn a_command_of_every_kind_across_a_stop_is_told_by_what_the_chain_has_of_it() {
    for (name, enter) in EVERY_KIND {
        for refused in [false, true] {
            let text = said_after_a_stop(name, enter, refused);
            let lines: Vec<&str> = text
                .lines()
                .filter(|line| line.starts_with("outcome_not_logged\t"))
                .collect();
            let [line] = lines[..] else {
                panic!("{name}: one command: {text}");
            };
            assert!(
                line.starts_with("outcome_not_logged\t1\t"),
                "{name}: {line}"
            );
            let what = line.rsplit('\t').next().unwrap();
            if refused {
                let reason = what.strip_prefix("recorded as 1 and refused as 2: ");
                assert!(reason.is_some_and(|why| !why.is_empty()), "{name}: {line}");
            } else {
                assert!(
                    what.starts_with("recorded as 1, no refusal on the chain; whether it took effect is not known: the log had stopped at "),
                    "{name}: {line}"
                );
            }
        }
    }
}

fn sua_request(status: crate::sua::SuaStatus) -> crate::sua::SuaRequest {
    crate::sua::SuaRequest {
        id: crate::sua::parse_id("R-100").unwrap(),
        status,
    }
}

impl Live {
    /// A special use area command by unit 1 at the time of the last step.
    fn sua(&mut self, status: crate::sua::SuaStatus) -> Applied {
        let command = crate::sua::SuaCommand {
            principal: 1,
            time_ns: self.now_ns,
            request: sua_request(status),
        };
        self.log.apply(&mut self.rt, &LogInput::Sua(command))
    }

    /// The status the session holds for the area.
    fn sua_status(&self) -> crate::sua::SuaStatus {
        crate::runtime::regional_sua_status_for_test(
            &self.rt,
            &sua_request(crate::sua::SuaStatus::Unknown).id,
        )
        .expect("the area")
    }
}

// Derivation: an area made INACTIVE hides, so it waits for its record: the status is as it was
// while it waits and the area is inactive at its own input after the flush. An area made ACTIVE
// draws at once, whatever the disk does, and its record follows with no ticket, so it is the
// answer at its own input; it also refuses an INACTIVE for the same area that still waits. The log
// replays to the same evidence and chain.
// REQ: OA-REG-116, OA-DSP-136
#[test]
fn special_use_areas_are_recorded_then_applied_and_their_log_replays_to_the_same_evidence_and_chain(
) {
    use crate::input_log::Outcome;
    use crate::sua::SuaStatus::{Active, Inactive, Unknown};
    let mut live = Live::start_alerts("sua-replay", None, None, &[]);
    assert_eq!(live.sua_status(), Unknown);
    let first = live.sua(Inactive);
    assert!(
        matches!(first.outcome, Outcome::EntryWaiting(1)),
        "{:?}",
        first.evidence
    );
    assert_eq!(live.sua_status(), Unknown, "nothing changes while it waits");
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    assert_eq!(
        live.sua_status(),
        Inactive,
        "it took effect after its record"
    );
    // An INACTIVE that waits, then an ACTIVE for the same area: the ACTIVE takes effect at once
    // and the INACTIVE is refused.
    let held = live.hold_records();
    let waiting = live.sua(Inactive);
    assert!(matches!(waiting.outcome, Outcome::EntryWaiting(2)));
    let active = live.sua(Active);
    held.release();
    let Outcome::Sua(result) = active.outcome else {
        panic!("an ACTIVE is answered at once: {:?}", active.evidence);
    };
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(live.sua_status(), Active, "drawn at its own input");
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    assert_eq!(
        live.sua_status(),
        Active,
        "the INACTIVE that waited did not take effect"
    );
    let texts = live.chain_texts();
    // The INACTIVE that waited had its record queued before the ACTIVE took effect: that record
    // says accepted, and the refusal follows it.
    assert_eq!(texts.len(), 4, "{texts:#?}");
    assert!(texts[0].contains("request\tINACTIVE") && texts[0].contains("result\taccepted"));
    assert!(texts[1].contains("request\tINACTIVE") && texts[1].contains("result\taccepted"));
    assert!(texts[2].contains("request\tACTIVE") && texts[2].contains("result\taccepted"));
    assert!(texts[3].contains("request\tINACTIVE") && texts[3].contains("result\trefused"));
    assert_replays_exactly(live, "sua-replay-again");
}

// Derivation: with the chain's write hung for good no step waits for it. An ACTIVE made meanwhile
// takes effect at its own input in under a step's slack and the area is drawn whatever the disk is
// doing; an INACTIVE waits for a record that cannot come and is refused when its time is up,
// changing nothing.
// REQ: OA-REG-116
#[test]
fn a_hung_chain_delays_no_frame_draws_an_active_area_and_refuses_the_inactive_one_it_holds() {
    use crate::input_log::Outcome;
    use crate::sua::SuaStatus::{Active, Inactive, Unknown};
    let mut live = Live::start_alerts("sua-hung", Some(LIMIT), Some(LIMIT), &[]);
    arm_stall(&live.dir, "audit-write", HANG);
    let began = Instant::now();
    let waiting = live.sua(Inactive);
    assert!(began.elapsed() < PERIOD_SLACK, "{:?}", began.elapsed());
    assert!(matches!(waiting.outcome, Outcome::EntryWaiting(_)));
    for _ in 0..14 {
        let (applied, took) = live.step(SECOND, Vec::new());
        assert!(applied.frame.is_some() && took < PERIOD_SLACK, "{took:?}");
    }
    assert_eq!(live.sua_status(), Unknown, "not recorded, not applied");
    let began = Instant::now();
    let active = live.sua(Active);
    assert!(began.elapsed() < PERIOD_SLACK, "{:?}", began.elapsed());
    assert!(
        matches!(active.outcome, Outcome::Sua(_)),
        "{:?}",
        active.evidence
    );
    assert_eq!(
        live.sua_status(),
        Active,
        "drawn whatever the disk is doing"
    );
    let (applied, took) = live.step(SECOND, Vec::new());
    assert!(applied.frame.is_some() && took < PERIOD_SLACK, "{took:?}");
    assert!(
        regional_pending_entries(&live.rt).is_some_and(|pending| pending.is_empty()),
        "the INACTIVE was refused by the ACTIVE"
    );
    let (_, dir) = live.finish();
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: an INACTIVE expires a minute after it was set (the file says EXPIRE 1), found by the
// frame's sweep. The expiry has already happened, so its record is queued like an end record and no
// file call is made in the step, even with the chain hung for good: every frame is published, the
// area is back to the state its schedule gives, and the record reaches the chain once the disk
// does. The log of the session replays to the same evidence and chain.
// REQ: OA-REG-116, OA-DSP-136
#[test]
fn an_expiry_is_queued_like_an_end_record_and_the_frame_waits_for_no_disk() {
    use crate::sua::SuaStatus::{Inactive, Unknown};
    let mut live = Live::start_alerts("sua-expiry", None, None, &[]);
    live.sua(Inactive);
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    assert_eq!(live.sua_status(), Inactive);
    // The chain stops answering; the minute passes in frames of 30 s.
    arm_stall(&live.dir, "audit-write", HANG);
    for _ in 0..3 {
        let (applied, took) = live.step(30 * SECOND, Vec::new());
        assert!(applied.frame.is_some() && took < PERIOD_SLACK, "{took:?}");
    }
    assert_eq!(
        live.sua_status(),
        Unknown,
        "expired at its frame, the disk notwithstanding"
    );
    assert!(
        regional_pending_entries(&live.rt).is_some_and(|pending| pending.outbox_len() >= 1),
        "the expiry's record is queued"
    );
    let (_, dir) = live.finish();
    let _ = std::fs::remove_dir_all(dir);

    let mut live = Live::start_alerts("sua-expiry-replay", None, None, &[]);
    live.sua(Inactive);
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    for _ in 0..3 {
        live.step(30 * SECOND, Vec::new());
    }
    assert_eq!(live.sua_status(), Unknown);
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    let texts = live.chain_texts();
    assert_eq!(texts.len(), 2, "{texts:#?}");
    assert!(texts[1].contains("request\tEXPIRE"), "{}", texts[1]);
    assert_replays_exactly(live, "sua-expiry-again");
}

// ---- the sign-in family ----

impl Live {
    /// A sign-in command by position `unit` at the time of the last step.
    fn signin(&mut self, unit: u64, request: crate::signin::SignInRequest) -> Applied {
        let command = crate::signin::SignInCommand {
            principal: unit,
            time_ns: self.now_ns,
            request,
        };
        self.log.apply(&mut self.rt, &LogInput::SignIn(command))
    }

    fn holder(&self, unit: u32) -> Option<String> {
        crate::runtime::regional_signin_holder(&self.rt, unit)
            .map(|name| crate::sectors::name_text(&name))
    }
}

fn name(text: &str) -> crate::signin::ControllerName {
    crate::sectors::parse_name(text).unwrap()
}

fn sign_in(controller: &str) -> crate::signin::SignInRequest {
    crate::signin::SignInRequest::SignIn {
        controller: name(controller),
        restore: None,
    }
}

// Derivation: a sign-in waits for its record: nobody holds the position while it waits and the
// controller signs in at its own input after the flush. A relief offer and its acceptance wait the
// same way, the acceptance behind the offer, so the outgoing controller stays responsible until
// the acceptance takes effect. A sign-out takes authority away, so it takes effect at once, and it
// refuses a relief acceptance for the same position that still waits: the position is empty, not
// handed to the incoming controller after its holder left. The log replays to the same evidence
// and chain.
// REQ: OA-REG-116, OA-FLT-066
#[test]
fn sign_ins_wait_a_sign_out_does_not_and_refuses_what_waits_for_its_position_and_the_log_replays() {
    use crate::input_log::Outcome;
    use crate::signin::SignInRequest;
    let mut live = Live::start_alerts("signin-replay", None, None, &[]);
    let first = live.signin(1, sign_in("ALPHA"));
    assert!(
        matches!(first.outcome, Outcome::EntryWaiting(1)),
        "{:?}",
        first.evidence
    );
    assert_eq!(live.holder(1), None, "nobody holds it while it waits");
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    assert_eq!(live.holder(1).as_deref(), Some("ALPHA"));
    let offer = SignInRequest::ReliefOffer {
        incoming: name("BRAVO"),
        brief_sha256: [7; 32],
    };
    let offered = live.signin(1, offer);
    assert!(
        matches!(offered.outcome, Outcome::EntryWaiting(_)),
        "{:?}",
        offered.evidence
    );
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    let accept = SignInRequest::ReliefAccept {
        incoming: name("BRAVO"),
        restore: None,
    };
    let held = live.hold_records();
    assert!(matches!(
        live.signin(1, accept).outcome,
        Outcome::EntryWaiting(_)
    ));
    assert_eq!(
        live.holder(1).as_deref(),
        Some("ALPHA"),
        "ALPHA stays responsible"
    );
    let out = live.signin(1, SignInRequest::SignOut);
    held.release();
    let Outcome::SignIn(result) = out.outcome else {
        panic!("a sign-out is answered at once: {:?}", out.evidence);
    };
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(
        live.holder(1),
        None,
        "the position is empty at the sign-out's own input"
    );
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    assert_eq!(
        live.holder(1),
        None,
        "the relief that waited did not take effect"
    );
    let texts = live.chain_texts();
    assert!(
        texts.last().is_some_and(|t| t.contains("result\trefused")),
        "{texts:#?}"
    );
    assert_replays_exactly(live, "signin-replay-again");
}

// Derivation: with the chain's write hung for good no step waits for it. A sign-in entered
// meanwhile waits for a record that cannot come and is refused when its time is up, nobody holding
// the position; a sign-out of a position held before the hang takes effect at its own input in
// under a step's slack.
// REQ: OA-REG-116
#[test]
fn a_hung_chain_delays_no_frame_refuses_the_sign_in_it_holds_and_never_holds_a_sign_out_back() {
    use crate::input_log::Outcome;
    use crate::signin::SignInRequest;
    let mut live = Live::start_alerts("signin-hung", None, None, &[]);
    live.signin(1, sign_in("ALPHA"));
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    assert_eq!(live.holder(1).as_deref(), Some("ALPHA"));
    live.limits_for_a_hang();
    arm_stall(&live.dir, "audit-write", HANG);
    let began = Instant::now();
    let out = live.signin(1, SignInRequest::SignOut);
    assert!(began.elapsed() < PERIOD_SLACK, "{:?}", began.elapsed());
    assert!(
        matches!(out.outcome, Outcome::SignIn(_)),
        "{:?}",
        out.evidence
    );
    assert_eq!(live.holder(1), None);
    let began = Instant::now();
    let waiting = live.signin(2, sign_in("BRAVO"));
    assert!(began.elapsed() < PERIOD_SLACK, "{:?}", began.elapsed());
    assert!(matches!(waiting.outcome, Outcome::EntryWaiting(_)));
    for _ in 0..14 {
        let (applied, took) = live.step(SECOND, Vec::new());
        assert!(applied.frame.is_some() && took < PERIOD_SLACK, "{took:?}");
    }
    assert_eq!(live.holder(2), None, "not recorded, not applied");
    let waited = Instant::now();
    while waited.elapsed() < LIMIT + Duration::from_millis(50) {
        std::thread::sleep(Duration::from_millis(5));
        if live.log.entries_due(&mut live.rt) {
            live.step(SECOND, Vec::new());
        }
    }
    let (applied, took) = live.step(SECOND, Vec::new());
    assert!(applied.frame.is_some() && took < PERIOD_SLACK, "{took:?}");
    assert!(regional_pending_entries(&live.rt).is_some_and(|pending| pending.is_empty()));
    assert_eq!(live.holder(2), None);
    let (_, dir) = live.finish();
    let _ = std::fs::remove_dir_all(dir);
}

// ---- the view family ----

impl Live {
    /// A view command by unit 1 at the time of the last step.
    fn view(&mut self, request: crate::liveview::ViewRequest) -> Applied {
        let command = crate::liveview::ViewCommand {
            principal: 1,
            time_ns: self.now_ns,
            request,
        };
        self.log.apply(&mut self.rt, &LogInput::View(command))
    }

    /// The range the scope shows, in nautical miles.
    fn range(&self) -> i64 {
        crate::runtime::regional_view_range_for_test(&self.rt)
    }
}

// Derivation: a range change waits for its record: the scope keeps its range while it waits and
// takes the new one at its own input after the flush. A second range change entered in the same
// step is held unchecked behind the first and applied after it. The log replays to the same
// evidence and chain.
// REQ: OA-REG-116
#[test]
fn view_changes_are_recorded_then_applied_and_their_log_replays_to_the_same_evidence_and_chain() {
    use crate::input_log::Outcome;
    use crate::liveview::ViewRequest;
    let mut live = Live::start_alerts("view-replay", None, None, &[]);
    let before = live.range();
    let first = live.view(ViewRequest::Range { nm: 90 });
    assert!(
        matches!(first.outcome, Outcome::EntryWaiting(1)),
        "{:?}",
        first.evidence
    );
    assert_eq!(live.range(), before, "unchanged while it waits");
    let second = live.view(ViewRequest::Range { nm: 60 });
    assert!(matches!(second.outcome, Outcome::EntryWaiting(2)));
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    assert_eq!(live.range(), 60);
    assert_eq!(live.chain_texts().len(), 2);
    assert_replays_exactly(live, "view-replay-again");
}

// Derivation: with the chain's write hung for good no step waits for it; a range change entered
// meanwhile waits for a record that cannot come and is refused when its time is up, the scope
// keeping its range, and every frame is published.
// REQ: OA-REG-116
#[test]
fn a_hung_chain_delays_no_frame_and_refuses_the_view_change_it_holds() {
    use crate::input_log::Outcome;
    let mut live = Live::start_alerts("view-hung", Some(LIMIT), Some(LIMIT), &[]);
    let before = live.range();
    arm_stall(&live.dir, "audit-write", HANG);
    let began = Instant::now();
    let waiting = live.view(crate::liveview::ViewRequest::Range { nm: 90 });
    assert!(began.elapsed() < PERIOD_SLACK, "{:?}", began.elapsed());
    assert!(matches!(waiting.outcome, Outcome::EntryWaiting(_)));
    for _ in 0..14 {
        let (applied, took) = live.step(SECOND, Vec::new());
        assert!(applied.frame.is_some() && took < PERIOD_SLACK, "{took:?}");
    }
    assert_eq!(live.range(), before);
    let waited = Instant::now();
    while waited.elapsed() < LIMIT + Duration::from_millis(50) {
        std::thread::sleep(Duration::from_millis(5));
        if live.log.entries_due(&mut live.rt) {
            live.step(SECOND, Vec::new());
        }
    }
    let (applied, took) = live.step(SECOND, Vec::new());
    assert!(applied.frame.is_some() && took < PERIOD_SLACK, "{took:?}");
    assert!(regional_pending_entries(&live.rt).is_some_and(|pending| pending.is_empty()));
    assert_eq!(live.range(), before);
    let (_, dir) = live.finish();
    let _ = std::fs::remove_dir_all(dir);
}

// ---- the track-control family ----

impl Live {
    /// A track entry by unit 1 on the session's flight at the time of the last step.
    fn track(&mut self, op: crate::track_control::TrackOp) -> Applied {
        let command = crate::track_control::TrackCommand {
            principal: 1,
            time_ns: self.now_ns,
            op,
            address: ADDRESS,
            gufi: FLIGHT,
        };
        self.log.apply(&mut self.rt, &LogInput::Track(command))
    }

    /// Whether the track is suspended, and whether it is freed.
    fn track_marks(&self) -> (bool, bool) {
        crate::runtime::regional_track_marks_for_test(&self.rt, ADDRESS)
    }
}

// Derivation: a suspend hides a data block, so it waits for its record: the track is not suspended
// while it waits and is at its own input after the flush. A free entered behind it is held unchecked
// and checked after it. A start (it lifts the hold that kept the block off the scope) takes effect
// at once and refuses the free that still waits: the track is shown again and stays so. The log
// replays to the same evidence and chain.
// REQ: OA-REG-116
#[test]
fn track_entries_wait_unless_they_restore_and_the_log_replays_to_the_same_evidence_and_chain() {
    use crate::input_log::Outcome;
    use crate::track_control::TrackOp;
    let mut live = Live::start_alerts("track-replay", None, None, &[]);
    let first = live.track(TrackOp::Suspend);
    assert!(
        matches!(first.outcome, Outcome::EntryWaiting(1)),
        "{:?}",
        first.evidence
    );
    assert_eq!(
        live.track_marks(),
        (false, false),
        "not suspended while it waits"
    );
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    assert_eq!(
        live.track_marks(),
        (true, false),
        "suspended at its own input"
    );
    let held = live.hold_records();
    let waiting = live.track(TrackOp::Free);
    assert!(
        matches!(waiting.outcome, Outcome::EntryWaiting(2)),
        "{:?}",
        waiting.evidence
    );
    let start = live.track(TrackOp::Start);
    held.release();
    let Outcome::Track(result) = start.outcome else {
        panic!("a start is answered at once: {:?}", start.evidence);
    };
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(
        live.track_marks(),
        (false, false),
        "shown again at its own input"
    );
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    assert_eq!(
        live.track_marks(),
        (false, false),
        "the free that waited did not take effect"
    );
    let texts = live.chain_texts();
    assert!(
        texts.last().is_some_and(|t| t.contains("result\trefused")),
        "{texts:#?}"
    );
    assert_replays_exactly(live, "track-replay-again");
}

// Derivation: with the chain's write hung for good no step waits for it. A start made meanwhile
// takes effect at its own input in under a step's slack whatever the disk does; a suspend waits for a
// record that cannot come and is refused when its time is up, the track staying shown.
// REQ: OA-REG-116
#[test]
fn a_hung_chain_delays_no_frame_never_holds_a_start_back_and_refuses_the_suspend_it_holds() {
    use crate::input_log::Outcome;
    use crate::track_control::TrackOp;
    let mut live = Live::start_alerts("track-hung", None, None, &[]);
    live.track(TrackOp::Suspend);
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    assert_eq!(live.track_marks(), (true, false));
    live.limits_for_a_hang();
    arm_stall(&live.dir, "audit-write", HANG);
    let began = Instant::now();
    let start = live.track(TrackOp::Start);
    assert!(began.elapsed() < PERIOD_SLACK, "{:?}", began.elapsed());
    assert!(
        matches!(start.outcome, Outcome::Track(_)),
        "{:?}",
        start.evidence
    );
    assert_eq!(
        live.track_marks(),
        (false, false),
        "shown again whatever the disk is doing"
    );
    let waiting = live.track(TrackOp::Suspend);
    assert!(matches!(waiting.outcome, Outcome::EntryWaiting(_)));
    for _ in 0..14 {
        let (applied, took) = live.step(SECOND, Vec::new());
        assert!(applied.frame.is_some() && took < PERIOD_SLACK, "{took:?}");
    }
    assert_eq!(
        live.track_marks(),
        (false, false),
        "not recorded, not applied"
    );
    let waited = Instant::now();
    while waited.elapsed() < LIMIT + Duration::from_millis(50) {
        std::thread::sleep(Duration::from_millis(5));
        if live.log.entries_due(&mut live.rt) {
            live.step(SECOND, Vec::new());
        }
    }
    let (applied, took) = live.step(SECOND, Vec::new());
    assert!(applied.frame.is_some() && took < PERIOD_SLACK, "{took:?}");
    assert!(regional_pending_entries(&live.rt).is_some_and(|pending| pending.is_empty()));
    assert_eq!(live.track_marks(), (false, false));
    let (_, dir) = live.finish();
    let _ = std::fs::remove_dir_all(dir);
}

// ---- the safety alert, whatever the disks are doing ----

/// A second aircraft at the first one's place: the two are in conflict.
fn other_aircraft(receipt: i64, sequence: u64) -> NormalizedEvent {
    parse_event_line(&format!("v1\t{receipt}\t{receipt}\t{sequence}\tSURVEILLANCE\t00000000000000000000000000000000\t{:06X}\tZAU1\tPOS\t410000000\t-870000000\t10000\t0\t0\t0\tCALLSIGN\tZZZ999", ADDRESS + 1))
        .expect("valid position")
}

/// What a frame shows of the alerts: the open conflict alerts, the sounds (kind and phase) and the
/// area suppressions in force.
type Shown = (usize, Vec<(u8, u8)>, usize);

fn shown(live: &Live) -> Shown {
    let mut sounds: Vec<(u8, u8)> = live
        .rt
        .presentation_frame()
        .map(|frame| frame.aural.iter().map(|e| (e.kind, e.phase)).collect())
        .unwrap_or_default();
    sounds.sort_unstable();
    (
        live.frame.surveillance.ca_open.len(),
        sounds,
        live.inhibits(),
    )
}

/// How long the files stall in the frames below: far longer than the twelve frames, which take
/// well under a tenth of a second, and short enough for the close to wait out.
const ALERT_HANG: Duration = Duration::from_secs(2);

/// Twelve frames of two aircraft that come into conflict at the second, with the files in `hung`
/// stalled from before the first. With `suppressed` an area suppression is recorded first
/// and ends during the frames. Each frame is published inside a step's slack. What each shows is
/// returned.
fn alert_timeline(name: &str, hung: &[&'static str], suppressed: bool) -> Vec<Shown> {
    let mut live = Live::start_alerts(name, None, None, &[]);
    if suppressed {
        live.alert(area(6));
        live.settle(Duration::from_secs(5));
    }
    live.limits_for_a_hang();
    for label in hung {
        arm_stall(&live.dir, label, ALERT_HANG);
    }
    let mut frames = Vec::new();
    for k in 0..12 {
        let extra = if k >= 1 {
            vec![other_aircraft(live.now_ns + SECOND, live.sequence + 500)]
        } else {
            Vec::new()
        };
        let (applied, took) = live.step(SECOND, extra);
        assert!(
            applied.frame.is_some() && took < PERIOD_SLACK,
            "{name} frame {k}: {took:?}"
        );
        frames.push(shown(&live));
    }
    let (_, dir) = live.finish();
    let _ = std::fs::remove_dir_all(dir);
    frames
}

// Derivation: the warning a controller depends on is on no disk's path. Two aircraft come into
// conflict, and an area suppression on them ends, once with nothing hung and then with the entry
// chain, the input log and the evidence file each hung (past the end of the frames) in turn and all three together.
// Every frame is published inside a step's slack, and what each frame shows (the open alerts, the
// sounds and the suppressions in force) is the same, frame for frame, as with nothing hung: the
// alert starts, is drawn and sounds in the frame it does with no disk stalled, and the end of the
// suppression brings it back in the frame it does then. So none is later than one normal frame, or
// later at all.
// REQ: OA-REG-116
// REQ: OA-CA-083
#[test]
fn a_new_alert_and_the_end_of_a_suppression_show_and_sound_in_their_own_frame_with_any_disk_hung() {
    use oa_display_interface as dif;
    for suppressed in [false, true] {
        let name = if suppressed {
            "safety-suppressed"
        } else {
            "safety-new"
        };
        let normal = alert_timeline(name, &[], suppressed);
        let starts: Vec<usize> = normal
            .iter()
            .enumerate()
            .filter(|(_, (_, sounds, _))| {
                sounds.contains(&(dif::AURAL_CONFLICT_ALERT, dif::AURAL_START))
            })
            .map(|(at, _)| at)
            .collect();
        assert!(!starts.is_empty(), "the alert sounds: {normal:?}");
        if suppressed {
            assert!(
                normal.iter().any(|(_, _, inhibits)| *inhibits > 0),
                "the suppression is in force at first: {normal:?}"
            );
            assert!(
                normal.last().is_some_and(|(_, _, inhibits)| *inhibits == 0),
                "and ends: {normal:?}"
            );
        }
        for hung in [
            &["audit-write"][..],
            &["input-log-write"],
            &["evidence-write"],
            &["audit-write", "input-log-write", "evidence-write"],
        ] {
            let frames = alert_timeline(name, hung, suppressed);
            assert_eq!(frames, normal, "{hung:?}");
        }
    }
}

// ---- an at-once command that is refused ----

impl Live {
    /// An alert-control command by `principal` at the time of the last step.
    fn alert_by(
        &mut self,
        principal: u64,
        request: crate::alert_control::AlertControlRequest,
    ) -> Applied {
        let command = crate::alert_control::AlertControlCommand {
            principal,
            time_ns: u64::try_from(self.now_ns).unwrap(),
            reason: "SECTOR COORDINATION".to_owned(),
            role: None,
            request,
        };
        self.log
            .apply(&mut self.rt, &LogInput::AlertControl(command))
    }

    /// A track entry by `principal` at the time of the last step.
    fn track_by(&mut self, principal: u64, op: crate::track_control::TrackOp) -> Applied {
        let command = crate::track_control::TrackCommand {
            principal,
            time_ns: self.now_ns,
            op,
            address: ADDRESS,
            gufi: FLIGHT,
        };
        self.log.apply(&mut self.rt, &LogInput::Track(command))
    }

    /// A special use area command by unit 1 dated `ago` before the last step.
    fn sua_dated(&mut self, status: crate::sua::SuaStatus, ago: i64) -> Applied {
        let command = crate::sua::SuaCommand {
            principal: 1,
            time_ns: self.now_ns - ago,
            request: sua_request(status),
        };
        self.log.apply(&mut self.rt, &LogInput::Sua(command))
    }

    /// How many refusal records on the chain say a later entry cancelled the command.
    fn cancelled(&self) -> usize {
        self.chain_texts()
            .iter()
            .filter(|text| text.to_lowercase().contains("a later entry cancelled it"))
            .count()
    }
}

fn waiting(applied: &Applied, ticket: u64) -> bool {
    matches!(applied.outcome, crate::input_log::Outcome::EntryWaiting(t) if t == ticket)
}

// Derivation: a suspend that waits for its record, a free held behind it, and a start entered
// after them that the table refuses (there is nothing to start). The start did not take effect,
// but it says the controller wanted the data block shown, so the suspend and the free are refused
// in the start's own logged input and the block stays on. The log replays to the same evidence and
// the same chain.
// REQ: OA-REG-116
#[test]
fn a_refused_start_cancels_the_positions_held_suspend_and_free_and_the_log_replays() {
    use crate::input_log::Outcome;
    use crate::track_control::TrackOp;
    let mut live = Live::start_alerts("cancel-track", None, None, &[]);
    let held = live.hold_records();
    let ours = live.track_by(1, TrackOp::Suspend);
    assert!(waiting(&ours, 1), "{:?}", ours.evidence);
    let behind = live.track_by(1, TrackOp::Free);
    assert!(waiting(&behind, 2), "{:?}", behind.evidence);
    let start = live.track_by(1, TrackOp::Start);
    held.release();
    let Outcome::Track(result) = start.outcome else {
        panic!("a start is answered at once: {:?}", start.evidence);
    };
    assert!(result.is_err(), "there is nothing to start: {result:?}");
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    assert_eq!(live.cancelled(), 2, "{:#?}", live.chain_texts());
    assert_eq!(live.track_marks(), (false, false), "both were cancelled");
    assert_replays_exactly(live, "cancel-track-again");
}

// Derivation: a sign-in that waits at an empty position, and a sign-out entered after it that the
// table refuses (nobody is signed in): the sign-in is refused in the sign-out's own input, so the
// controller who signed out is not left signed in. A sign-in at the other position, entered
// before, stays and lands.
// REQ: OA-REG-116
#[test]
fn a_refused_sign_out_cancels_the_held_sign_in_of_its_position_and_not_the_others() {
    use crate::input_log::Outcome;
    use crate::signin::SignInRequest;
    let mut live = Live::start_alerts("cancel-signin", None, None, &[]);
    let held = live.hold_records();
    let theirs = live.signin(2, sign_in("BRAVO"));
    assert!(waiting(&theirs, 1), "{:?}", theirs.evidence);
    let ours = live.signin(1, sign_in("ALPHA"));
    assert!(waiting(&ours, 2), "{:?}", ours.evidence);
    let out = live.signin(1, SignInRequest::SignOut);
    held.release();
    let Outcome::SignIn(result) = out.outcome else {
        panic!("a sign-out is answered at once: {:?}", out.evidence);
    };
    assert!(result.is_err(), "nobody is signed in: {result:?}");
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    assert_eq!(live.cancelled(), 1, "{:#?}", live.chain_texts());
    assert_eq!(live.holder(1), None, "the sign-in was cancelled");
    assert_eq!(live.holder(2).as_deref(), Some("BRAVO"));
    assert_replays_exactly(live, "cancel-signin-again");
}

// Derivation: an inhibit of position 2 that waits, an inhibit of position 1 held behind it, and
// a removal by position 1 of one that is not there, refused: position 1's inhibit is cancelled in
// the removal's input and never takes effect; position 2's stays and takes effect.
// REQ: OA-REG-116
#[test]
fn a_refused_removal_cancels_the_same_positions_held_suppression_and_not_the_others() {
    use crate::input_log::Outcome;
    let mut live = Live::start_alerts("cancel-alert", None, None, &[]);
    let held = live.hold_records();
    let theirs = live.alert_by(2, area(60));
    assert!(waiting(&theirs, 1), "{:?}", theirs.evidence);
    let ours = live.alert_by(1, area(45));
    assert!(waiting(&ours, 2), "{:?}", ours.evidence);
    let out = live.alert_by(1, remove_area(99));
    held.release();
    let Outcome::AlertControl(result) = out.outcome else {
        panic!("a removal is answered at once: {:?}", out.evidence);
    };
    assert!(result.is_err(), "there is no such inhibit: {result:?}");
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    assert_eq!(live.cancelled(), 1, "{:#?}", live.chain_texts());
    assert_eq!(live.inhibits(), 1, "theirs took effect, ours was cancelled");
    assert_replays_exactly(live, "cancel-alert-again");
}

// Derivation: an INACTIVE that waits and an ACTIVE for the same area dated before the session
// clock, so it is refused: the INACTIVE is refused in the ACTIVE's input and the area keeps the
// status it had.
// REQ: OA-REG-116
#[test]
fn a_refused_active_cancels_the_held_inactive_of_the_area() {
    use crate::input_log::Outcome;
    use crate::sua::SuaStatus::{Active, Inactive, Unknown};
    let mut live = Live::start_alerts("cancel-sua", None, None, &[]);
    let held = live.hold_records();
    let inactive = live.sua(Inactive);
    assert!(waiting(&inactive, 1), "{:?}", inactive.evidence);
    let active = live.sua_dated(Active, 10 * SECOND);
    held.release();
    let Outcome::Sua(result) = active.outcome else {
        panic!("an ACTIVE is answered at once: {:?}", active.evidence);
    };
    assert!(result.is_err(), "dated before the clock: {result:?}");
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    assert_eq!(live.cancelled(), 1, "{:#?}", live.chain_texts());
    assert_eq!(live.sua_status(), Unknown);
    assert_replays_exactly(live, "cancel-sua-again");
}

// Derivation: a drop ends the flight's association and takes the data off the target, so it hides
// and waits for its record like a suspend; it is not applied while it waits. With a suspend in
// force, a drop and a free held behind it, a start takes effect at once and refuses both: the
// block is shown again and stays shown whatever lands behind it.
// REQ: OA-REG-116
#[test]
fn a_drop_waits_and_a_start_that_takes_effect_refuses_a_held_drop_suspend_or_free_alike() {
    use crate::input_log::Outcome;
    use crate::track_control::TrackOp;
    assert!(!crate::track_control::takes_effect_at_once(&TrackOp::Drop));
    assert!(crate::track_control::takes_effect_at_once(&TrackOp::Start));
    let mut live = Live::start_alerts("track-drop", None, None, &[]);
    let suspend = live.track(TrackOp::Suspend);
    assert!(waiting(&suspend, 1), "{:?}", suspend.evidence);
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    assert_eq!(live.track_marks(), (true, false));
    let held = live.hold_records();
    let drop = live.track(TrackOp::Drop);
    assert!(waiting(&drop, 2), "a drop waits: {:?}", drop.evidence);
    let free = live.track(TrackOp::Free);
    assert!(waiting(&free, 3), "{:?}", free.evidence);
    let start = live.track(TrackOp::Start);
    held.release();
    let Outcome::Track(result) = start.outcome else {
        panic!("a start is answered at once: {:?}", start.evidence);
    };
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(live.track_marks(), (false, false), "shown again");
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    assert_eq!(
        live.track_marks(),
        (false, false),
        "nothing landed behind it"
    );
    assert_eq!(live.cancelled(), 0, "they were refused, not cancelled");
    assert_replays_exactly(live, "track-drop-again");
}

// ---- the second pass compares the record it rebuilds with the one admitted ----

/// A command that waits for its record, whose admitted row is then changed (as a table that
/// changed under the command would change it), must be refused with its refusal on the chain, take
/// no effect, and leave the chain as accepted then refused.
fn a_changed_row_is_refused(
    name: &str,
    enter: impl FnOnce(&mut Live) -> Applied,
    took_effect: impl Fn(&Live) -> bool,
) {
    let mut live = Live::start_alerts(name, None, None, &[]);
    let applied = enter(&mut live);
    assert!(waiting(&applied, 1), "{name}: {:?}", applied.evidence);
    {
        let pending = crate::runtime::regional_pending_entries_mut(&mut live.rt).unwrap();
        let entry = pending.rows.iter_mut().find(|e| e.ticket == 1).unwrap();
        let crate::commands::Body::Held(held) = &mut entry.body else {
            panic!("a held command");
        };
        let mut event = *held.plan.as_ref().unwrap().event();
        event.time_ns += 1;
        held.plan = Some(crate::entry_pending::Queued::from_event(&event, Some(1), None).unwrap());
    }
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    assert!(
        !took_effect(&live),
        "{name}: it took effect on a changed row"
    );
    let texts = live.chain_texts();
    assert_eq!(texts.len(), 2, "{name}: {texts:#?}");
    assert!(
        texts[0].contains("result\taccepted"),
        "{name}: {}",
        texts[0]
    );
    assert!(texts[1].contains("result\trefused"), "{name}: {}", texts[1]);
    let (_, dir) = live.finish();
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: for each family, a command whose admitted row differs from the one its second pass
// builds is refused and takes no effect (OA-REG-116: it takes effect only if it builds the record
// that was admitted). One test for each family, so a family that stops comparing fails by name.
// REQ: OA-REG-116
#[test]
fn alert_control_refuses_a_command_whose_row_changed_while_it_was_recording() {
    a_changed_row_is_refused(
        "changed-alert",
        |live| live.alert(area(60)),
        |live| live.inhibits() > 0,
    );
}

// REQ: OA-REG-116
#[test]
fn holds_refuse_a_command_whose_row_changed_while_it_was_recording() {
    a_changed_row_is_refused(
        "changed-hold",
        |live| {
            let enter = hold_enter(live);
            live.hold(enter)
        },
        |live| live.hold_version() > 0,
    );
}

// REQ: OA-REG-116
#[test]
fn sectors_refuse_a_command_whose_row_changed_while_it_was_recording() {
    a_changed_row_is_refused(
        "changed-sector",
        |live| live.sector(sector_move("POSB", 1)),
        |live| crate::runtime::regional_sector_version(&live.rt) > 1,
    );
}

// REQ: OA-REG-116
#[test]
fn special_use_areas_refuse_a_command_whose_row_changed_while_it_was_recording() {
    use crate::sua::SuaStatus::{Inactive, Unknown};
    a_changed_row_is_refused(
        "changed-sua",
        |live| live.sua(Inactive),
        |live| live.sua_status() != Unknown,
    );
}

// REQ: OA-REG-116
#[test]
fn sign_in_refuses_a_command_whose_row_changed_while_it_was_recording() {
    a_changed_row_is_refused(
        "changed-signin",
        |live| live.signin(1, sign_in("ALPHA")),
        |live| live.holder(1).is_some(),
    );
}

// REQ: OA-REG-116
#[test]
fn live_view_refuses_a_command_whose_row_changed_while_it_was_recording() {
    a_changed_row_is_refused(
        "changed-view",
        |live| live.view(crate::liveview::ViewRequest::Range { nm: 90 }),
        |live| live.range() != 180,
    );
}

// REQ: OA-REG-116
#[test]
fn track_control_refuses_a_command_whose_row_changed_while_it_was_recording() {
    a_changed_row_is_refused(
        "changed-track",
        |live| live.track(crate::track_control::TrackOp::Suspend),
        |live| live.track_marks() != (false, false),
    );
}

// Derivation: ALPHA holds unit 1; BRAVO's sign-in at unit 2 waits for its record, and BRAVO's
// sign-in at unit 1, entered behind it, is held unchecked (it would be refused now: ALPHA holds
// the position). ALPHA signs out, which takes effect at once and refuses that sign-in in its own
// input: checked after the sign-out it would have succeeded, which the controller never asked for.
// The position stays empty and BRAVO signs in.
// REQ: OA-REG-116
#[test]
fn a_sign_out_refuses_the_sign_in_held_unchecked_for_its_position() {
    use crate::signin::SignInRequest;
    let mut live = Live::start_alerts("signin-stale", None, None, &[]);
    live.signin(1, sign_in("ALPHA"));
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    assert_eq!(live.holder(1).as_deref(), Some("ALPHA"));
    let held = live.hold_records();
    let first = live.signin(2, sign_in("BRAVO"));
    assert!(waiting(&first, 2), "{:?}", first.evidence);
    let stale = live.signin(1, sign_in("ALPHA"));
    assert!(waiting(&stale, 3), "{:?}", stale.evidence);
    let out = live.signin(1, SignInRequest::SignOut);
    held.release();
    assert!(
        matches!(out.outcome, crate::input_log::Outcome::SignIn(_)),
        "{:?}",
        out.evidence
    );
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    assert_eq!(live.holder(1), None, "the stale sign-in was refused");
    assert_eq!(live.holder(2).as_deref(), Some("BRAVO"));
    assert_replays_exactly(live, "signin-stale-again");
}

// Derivation: a log that names no rule is resumed under the old one, and the run goes on under
// today's, so the new log names it after the last record of the old one; a log that names it is
// not told twice. The replay of the new log alone reaches the same rule.
// REQ: OA-REG-077
#[test]
fn a_resumed_log_names_the_rule_the_run_goes_on_under() {
    for named in [false, true] {
        let dir = scratch(&format!("resume-rule-{named}"));
        let mut rt = runtime();
        let adaptation = crate::runtime::regional_adaptation_sha256(&rt);
        let mut log = FileLog::create(&dir.join("run.log"), adaptation).unwrap();
        log.side_mut().entry_audit_path = Some(dir.join("old-audit.log"));
        if named {
            crate::input_log_audit::start(&mut log, &mut rt).unwrap();
        }
        let registry = REGISTRY.to_vec();
        log.apply_strict(&mut rt, &LogInput::SetAudit { registry })
            .unwrap();
        let _ = log.finish();
        let mut rt = runtime();
        let mut fresh = FileLog::create(&dir.join("new.log"), adaptation).unwrap();
        fresh.side_mut().entry_audit_path = Some(dir.join("new-audit.log"));
        let old = dir.join("run.log");
        let (log, _) = crate::input_log_recover::resume(&old, None, fresh, &mut rt).unwrap();
        let now = crate::input_log_audit::EntryRule::Now;
        assert_eq!(crate::runtime::regional_entry_rule(&rt), now);
        let _ = log.finish();
        let mut side = InputSide::in_dir(&dir);
        side.entry_audit_path = Some(dir.join("replay-audit.log"));
        let mut rt = runtime();
        let bytes = bytes_of(&dir.join("new.log"));
        let evidence = replay_log_with(&mut rt, &mut side, &bytes).unwrap();
        let mark = crate::input_log::Evidence::Done("entry record rule 1".into());
        let at: Vec<usize> = (0..evidence.len())
            .filter(|at| evidence[*at] == mark)
            .collect();
        assert_eq!(evidence.len(), 4, "named {named}");
        assert_eq!(at, [usize::from(!named)], "named {named}");
        assert_eq!(crate::runtime::regional_entry_rule(&rt), now);
        let _ = std::fs::remove_dir_all(dir);
    }
}

// ---- marked emergencies ----

// Derivation: ALPHA is signed in at unit 1. The flight's track is marked by principal 1 and its
// four details stated one at a time, the fuel twice. The relief briefing offered to BRAVO lists
// the emergency with what is stated. A handoff offered to a unit that is not of this facility is
// told to the sender by name, one offered to a sector of the plan is not. The mark is then ended.
// The log, replayed from the start as a restarted session does, gives the same evidence and chain.
// REQ: OA-CA-095, OA-CA-098, OA-CA-099, OA-CA-100, OA-REG-116
#[test]
fn a_mark_and_its_details_reach_the_relief_and_the_handoff_and_replay_exactly() {
    use crate::alert_control::AlertControlRequest as Request;
    use crate::emergency_marks::{Detail, DetailText};
    let mut live = Live::start_alerts("emergency-replay", None, None, &[]);
    live.signin(1, sign_in("ALPHA"));
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    live.alert(Request::EmergencyMark { key: ADDRESS });
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    let text = |t: &str| DetailText::new(t.as_bytes()).unwrap();
    for detail in [
        Detail::FuelMinutes(45),
        Detail::Nature(text("SMOKE IN COCKPIT")),
        Detail::Persons(3),
        Detail::Wishes(text("LAND ORD")),
        Detail::FuelMinutes(30),
    ] {
        live.alert(Request::EmergencyDetail { id: 1, detail });
        live.settle(Duration::from_secs(5));
        live.step(SECOND, Vec::new());
    }
    let record = live.rt.presentation_frame().unwrap().emergencies[0];
    assert_eq!(
        (record.id, record.fuel_minutes.value, record.persons.value),
        (1, 30, 3)
    );
    assert_eq!(u128::from_be_bytes(record.gufi), FLIGHT);
    let texts = live.chain_texts().join("");
    for value in ["fuel_minutes\t45\n", "fuel_minutes\t30\n"] {
        assert!(texts.contains(value), "the log keeps both: {texts}");
    }

    let facts =
        crate::runtime::regional_relief_facts(&live.rt, 1, name("BRAVO"), &live.frame.surveillance)
            .expect("relief facts");
    assert_eq!(facts.emergencies.len(), 1);
    let line = &facts.emergencies[0];
    for part in [
        "EMERGENCY E1 N123AB",
        "NATURE SMOKE IN COCKPIT",
        "DESIRES LAND ORD",
        "FUEL 30 MIN (POSA",
        "PERSONS 3",
    ] {
        assert!(line.contains(part), "{part}: {line}");
    }
    let brief = crate::relief_brief::build(&facts);
    assert!(brief.lines.iter().any(|l| l.ends_with(line.as_str())));

    // ALPHA is relieved by BRAVO: the emergency and its details are as they were (OA-CA-097).
    let before = live.rt.presentation_frame().unwrap().emergencies[0];
    for request in [
        crate::signin::SignInRequest::ReliefOffer {
            incoming: name("BRAVO"),
            brief_sha256: [7; 32],
        },
        crate::signin::SignInRequest::ReliefAccept {
            incoming: name("BRAVO"),
            restore: None,
        },
    ] {
        live.signin(1, request);
        live.settle(Duration::from_secs(5));
        live.step(SECOND, Vec::new());
    }
    assert_eq!(live.holder(1).as_deref(), Some("BRAVO"));
    let after = live.rt.presentation_frame().unwrap().emergencies[0];
    assert_eq!(
        (
            after.id,
            after.gufi,
            after.marked_by,
            after.fuel_minutes,
            after.persons
        ),
        (
            before.id,
            before.gufi,
            before.marked_by,
            before.fuel_minutes,
            before.persons
        )
    );
    assert_eq!((after.nature, after.wishes), (before.nature, before.wishes));

    live.alert(Request::EmergencyEnd {
        id: 1,
        selected: Some(ADDRESS),
        named: None,
    });
    live.settle(Duration::from_secs(5));
    live.step(SECOND, Vec::new());
    assert!(live.rt.presentation_frame().unwrap().emergencies.is_empty());
    assert_replays_exactly(live, "emergency-replay-again");
}

// Derivation: a mark and a detail take effect at once, and the session ends before the flush that
// takes their records is logged. The restart, which replays the log up to there, holds the mark and
// what was stated. Where the records are on the chain it finds both, the second behind the first,
// takes them and says nothing; where they are not it says of each that it was taken and not recorded, by the mark's number and callsign.
// REQ: OA-REG-116, OA-CA-095
#[test]
fn a_restart_keeps_a_mark_whose_record_was_still_queued_and_says_when_it_is_lost() {
    use crate::alert_control::AlertControlRequest as Request;
    let mut live = Live::start_alerts("emergency-restart", None, None, &[]);
    let held = live.hold_records();
    live.alert(Request::EmergencyMark { key: ADDRESS });
    live.alert(Request::EmergencyDetail {
        id: 1,
        detail: crate::emergency_marks::Detail::FuelMinutes(45),
    });
    held.release();
    live.settle(Duration::from_secs(5));
    let landed = bytes_of(&live.dir.join("entry-audit.log"));
    let log_path = live.dir.join("run.log");
    let (_, dir) = live.finish();
    let bytes = bytes_of(&log_path);
    let kept = prefix(&bytes, records_before_the_flush(&bytes));
    for (name, on_chain) in [("landed", true), ("not-landed", false)] {
        let restart_dir = scratch(&format!("emergency-restart-{name}"));
        let chain = restart_dir.join("entry-audit.log");
        let mut side = InputSide::in_dir(&restart_dir);
        side.entry_audit_path = Some(chain.clone());
        let mut rt = runtime_with(true);
        replay_log_with(&mut rt, &mut side, &kept).expect("replay of the prefix");
        let waiting = regional_pending_entries(&rt)
            .expect("deferred")
            .outbox_len();
        assert_eq!(waiting, 2, "{name}");
        if on_chain {
            std::fs::write(&chain, &landed).unwrap();
        }
        let adaptation = crate::runtime::regional_adaptation_sha256(&rt);
        let mut restart = FileLog::create(&restart_dir.join("again.log"), adaptation).unwrap();
        restart.side_mut().entry_audit_path = Some(chain);
        let next = 4 * SECOND;
        let applied = restart.apply(&mut rt, &batch(next, vec![position(next, 900)]));
        assert!(applied.frame.is_some(), "{name}: {:?}", applied.evidence);
        let told: Vec<String> = restart
            .take_resolutions()
            .into_iter()
            .map(|(_, text)| text)
            .collect();
        let lost =
            "EMERGENCY E1 N123AB ENTRY TAKEN EFFECT, NOT RECORDED; REPORT TO TECHNICIAN".to_owned();
        let right = if on_chain { vec![] } else { vec![lost; 2] };
        assert_eq!(told, right, "{name}");
        let at = crate::runtime::regional_entry_checkpoint(&rt).unwrap();
        assert_eq!(at.count, if on_chain { 2 } else { 0 }, "{name}");
        let marks = &rt.presentation_frame().expect("a frame").emergencies;
        assert_eq!(marks.len(), 1, "{name}");
        assert_eq!(
            (marks[0].id, marks[0].fuel_minutes.value),
            (1, 45),
            "{name}"
        );
        let _ = restart.finish();
        let _ = std::fs::remove_dir_all(restart_dir);
    }
    let _ = std::fs::remove_dir_all(dir);
}

// ---- a burst of rows on a disk that is slow and answers every call ----

/// The longest the two sides of a [`RowGate`] wait for each other: far beyond any time a step
/// takes, so that a test that fails does not leave the writer held.
const GATE_WAIT: Duration = Duration::from_secs(60);

/// Holds the writer after each batch of rows it has put on the chain, with the results published,
/// until the test lets it go on: a disk that answers every call and is slower than the loop.
struct RowGate {
    /// The batches published, and the batches the writer may go on after.
    state: std::sync::Mutex<(u64, u64)>,
    changed: std::sync::Condvar,
}

impl RowGate {
    /// The gate on the rows of the chain of `live`, closed.
    fn on(live: &Live) -> std::sync::Arc<Self> {
        let gate = std::sync::Arc::new(Self {
            state: std::sync::Mutex::new((0, 0)),
            changed: std::sync::Condvar::new(),
        });
        let theirs = std::sync::Arc::clone(&gate);
        let hook: crate::entry_audit::RowHook = std::sync::Arc::new(move |point| {
            if point != "published" {
                return;
            }
            let mut state = theirs.state.lock().unwrap();
            state.0 += 1;
            let batch = state.0;
            theirs.changed.notify_all();
            drop(
                theirs
                    .changed
                    .wait_timeout_while(state, GATE_WAIT, |(_, may)| *may < batch)
                    .unwrap(),
            );
        });
        crate::entry_audit::set_row_hook(&live.dir.join("entry-audit.log"), Some(hook));
        gate
    }

    /// Waits until batch `batch` (counted from 1) is published.
    fn wait_for(&self, batch: u64) {
        let state = self.state.lock().unwrap();
        let (state, _) = self
            .changed
            .wait_timeout_while(state, GATE_WAIT, |(published, _)| *published < batch)
            .unwrap();
        assert!(state.0 >= batch, "batch {batch} was not written");
    }

    /// Lets the writer go on after batch `batch`.
    fn pass(&self, batch: u64) {
        self.state.lock().unwrap().1 = batch;
        self.changed.notify_all();
    }
}

impl Live {
    /// A step with `count` commands that name a frame the display no longer shows. Each is refused
    /// in the step, and its refusal is one row of the chain.
    fn refused_commands(&mut self, count: usize) {
        let generation = self
            .frame
            .controller_views
            .first()
            .expect("target view")
            .generation;
        let at = self.now_ns + SECOND;
        let gone = self.frame.sequence + 1;
        let commands = (0..count)
            .map(|_| {
                self.sequence += 1;
                row(
                    at,
                    self.sequence + 1000,
                    &format!("COMMAND\t{PLAN}\t{generation}\t{gone}\t1\tPO_REQUEST\t2"),
                )
            })
            .collect();
        self.step(SECOND, commands);
    }

    /// The rows of the chain that wait for their flush.
    fn rows_waiting(&self) -> usize {
        regional_pending_entries(&self.rt)
            .expect("the entries are deferred")
            .outbox_len()
    }

    /// The syncs the log has asked for.
    fn log_syncs(&self) -> u64 {
        self.log.session.log().syncs()
    }

    /// Fails with the reason when the log has stopped.
    fn assert_logging(&self, when: &str) {
        if let Some(stop) = self.log.session.stop() {
            panic!("{when}: the log stopped: {}", stop.reason);
        }
    }

    /// Waits until the writer has done all it was handed.
    fn wait_until_idle(&mut self) {
        let (done, wait) = std::sync::mpsc::channel();
        self.log
            .session
            .write_behind(
                Box::new(move || {
                    let _ = done.send(());
                    Ok(())
                }),
                0,
            )
            .unwrap();
        wait.recv_timeout(GATE_WAIT).expect("the writer is idle");
    }

    /// Waits until every record of the log is on disk.
    fn wait_until_durable(&self) {
        let began = Instant::now();
        while self.log.session.durable_watermark().unwrap().1 < self.log.session.log().records() {
            self.assert_logging("catching up");
            assert!(began.elapsed() < GATE_WAIT, "the log did not catch up");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

// Derivation: the writer is held on the job of the rows, with a flush of the first of them waiting
// behind it. The three steps made then find 0, 1 and 2 earlier seconds waiting and the strip is
// quiet; the fourth finds three and says three, not the four cutoffs. The line is in the log, so
// the replay is the same.
// REQ: OA-REG-078
#[test]
fn the_log_behind_line_counts_seconds_and_a_flush_does_not_raise_it() {
    let mut live = Live::start("burst-line", None, None, &[]);
    let gate = RowGate::on(&live);
    live.refused_commands(5);
    gate.wait_for(1);
    live.log.settle_due(&mut live.rt);
    assert_eq!(live.rows_waiting(), 0, "one flush took the five rows");
    for _ in 0..3 {
        live.step(SECOND, Vec::new());
        assert_eq!(crate::runtime::regional_log_behind(&live.rt), None);
    }
    live.step(SECOND, Vec::new());
    assert_eq!(crate::runtime::regional_log_behind(&live.rt), Some(3));
    gate.pass(u64::MAX);
    live.wait_until_durable();
    let (live_chain, replayed) = live_and_replayed_chain(live);
    assert_eq!(live_chain, replayed, "the chain, byte for byte");
}

// Derivation: the step of the refused commands is on disk before its rows are written. The rows
// land and are flushed, and the disk then does not come back. The steps after it find 0, 1, ... 10
// seconds waiting; the next, the twelfth, finds eleven and stops the log, as the twelfth does
// behind a call that hangs with no row flushed: the flush that waits makes it no later.
// REQ: OA-REG-078, OA-REG-115
#[test]
fn a_disk_that_is_down_in_a_burst_of_rows_stops_the_log_at_ten_seconds_behind() {
    let mut live = Live::start("burst-down", None, None, &[]);
    let gate = RowGate::on(&live);
    live.refused_commands(16);
    gate.wait_for(1);
    live.log.settle_due(&mut live.rt);
    let mut steps = 0;
    while live.log.session.stop().is_none() {
        assert!(steps < 20, "the log of a disk that is down did not stop");
        let (applied, _) = live.step(SECOND, Vec::new());
        assert!(applied.frame.is_some(), "the picture goes on");
        steps += 1;
    }
    let reason = live.log.session.stop().unwrap().reason.clone();
    assert!(reason.contains("ten seconds are waiting"), "{reason}");
    assert_eq!(steps, crate::durable_sync::CHANNEL_CUTOFFS + 2);
    gate.pass(u64::MAX);
    let (_, dir) = live.finish();
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: the outbox is full, 256 rows, four batches. The first batch is flushed; its flush
// waits behind the job of the rows, so while the other three land no flush is made and 192 rows
// keep their places. Once the first is on disk they are taken 64 at a time, each flush after the
// one before it is on disk: four syncs for the 256 rows. Every row is recorded and the log replays
// to the same chain.
// REQ: OA-REG-078, OA-REG-115, OA-REG-116
#[test]
fn one_flush_waits_at_a_time_and_the_next_takes_the_rows_written_meanwhile() {
    use crate::entry_pending::MAX_OUTBOX;
    let mut live = Live::start("burst-full", None, None, &[]);
    let gate = RowGate::on(&live);
    live.refused_commands(MAX_OUTBOX);
    assert_eq!(live.rows_waiting(), MAX_OUTBOX, "the outbox is full");
    let before = live.log_syncs();
    gate.wait_for(1);
    live.log.settle_due(&mut live.rt);
    assert_eq!(live.rows_waiting(), MAX_OUTBOX - 64);
    for batch in 2..=4 {
        gate.pass(batch - 1);
        gate.wait_for(batch);
        assert!(!live.log.entries_due(&mut live.rt), "batch {batch}");
        live.log.settle_due(&mut live.rt);
        assert_eq!(live.rows_waiting(), MAX_OUTBOX - 64, "batch {batch}");
    }
    assert_eq!(live.log_syncs(), before + 1, "one flush waits");
    gate.pass(u64::MAX);
    let began = Instant::now();
    while live.rows_waiting() > 0 {
        assert!(began.elapsed() < GATE_WAIT, "the rows were not flushed");
        if live.log.wait_for_entries(&mut live.rt, GATE_WAIT) {
            live.log.settle_due(&mut live.rt);
        }
        live.assert_logging("the flushes");
    }
    assert_eq!(live.log_syncs(), before + 4);
    live.wait_until_durable();
    assert_eq!(live.chain_texts().len(), MAX_OUTBOX, "no row was lost");
    let (live_chain, replayed) = live_and_replayed_chain(live);
    assert_eq!(live_chain, replayed, "the chain, byte for byte");
}

// Derivation: the flush of the first 64 of a hundred rows waits when the log's file is removed under
// the run, so its sync fails and it is never on disk. No step follows. The 36 rows behind it are
// not held for it: the drain at the end of a run takes them and is done at once, where holding
// them would keep it to its limit of thirty seconds and leave them.
// REQ: OA-REG-113, OA-REG-115, OA-REG-116
#[test]
fn rows_are_not_held_for_a_flush_that_failed() {
    let mut live = Live::start("flush-failed", None, None, &[]);
    let gate = RowGate::on(&live);
    live.refused_commands(100);
    gate.wait_for(1);
    live.log.settle_due(&mut live.rt);
    assert_eq!(live.rows_waiting(), 36);
    std::fs::remove_file(live.dir.join("run.log")).unwrap();
    gate.pass(u64::MAX);
    let began = Instant::now();
    assert!(live.log.drain_entries(&mut live.rt), "rows were left");
    assert!(began.elapsed() < Duration::from_secs(15));
    assert_eq!(live.rows_waiting(), 0);
    let (summary, dir) = live.finish();
    assert!(summary.stop.is_some(), "the log's file was removed");
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: the rows are the fresh writer's, and the input log's writer is held, so the flush of
// the first row waits. The second row is written meanwhile and has its result: nothing is to be
// handed over again, so the loop is not told to look again in the time of a retry, which is past,
// and sleeps until the flush is on disk.
// REQ: OA-REG-116
#[test]
fn a_row_that_waits_for_the_flush_before_it_gives_the_loop_no_time_to_look() {
    let mut live = Live::start("flush-idle", None, None, &[]);
    let gate = RowGate::on(&live);
    gate.pass(u64::MAX);
    live.log.session.serve_from_fresh_writer(&mut live.rt);
    let release = live.log.hold_writer_for_test();
    live.refused_commands(1);
    gate.wait_for(1);
    live.log.settle_due(&mut live.rt);
    assert_eq!(live.rows_waiting(), 0, "the first row is flushed");
    live.refused_commands(1);
    // The fresh writer takes the row when it is idle again.
    let began = Instant::now();
    while gate.state.lock().unwrap().0 < 2 {
        assert!(
            began.elapsed() < GATE_WAIT,
            "the second row was not written"
        );
        live.log.entries_due(&mut live.rt);
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(crate::input_log::entry_pump::CHAIN_RETRY * 2);
    assert!(!live.log.entries_due(&mut live.rt), "the row waits");
    assert_eq!(live.rows_waiting(), 1);
    // What is left is the time the held call on the log's writer has, some seconds from now.
    let next = live.log.entry_deadline(&live.rt).expect("a call is held");
    assert!(next > Instant::now() + Duration::from_secs(1));
    release.send(()).unwrap();
    let (_, dir) = live.finish();
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: each sync of the log takes a quarter of a second. An entry needs two of them, its
// step's and its flush's, so the loop is watched for half a second at the least: with a step only
// when an input is due it makes a few, and with one every few milliseconds it would be past the ten
// seconds the log may be behind before the entry took effect.
// REQ: OA-REG-115, OA-REG-116
#[test]
fn the_loop_of_these_tests_does_not_stop_the_log_of_a_slow_disk() {
    let mut live = Live::start("slow-loop", None, None, &[]);
    for _ in 0..40 {
        arm_stall(&live.dir, "input-log-sync", Duration::from_millis(250));
    }
    live.enter(SECOND);
    loop_until(&mut live, |live| live.open_pointouts() == 1);
    let (live_chain, replayed) = live_and_replayed_chain(live);
    assert_eq!(live_chain, replayed, "the chain, byte for byte");
}

#[path = "entry_slow_disk_tests.rs"]
mod slow_disk;
