//! The status of a training session, on the reference display: every frame of a training run
//! carries the required status of kind 26 first, the display draws and reports it as presented,
//! and no required item is left unshown; a frame of a live run has none (row w6-09, OA-DSP-193
//! to OA-DSP-196, OA-TRN-004). The session's own side is in `tools/oa-regional-session`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_display_interface as dif;
use oa_display_kit_reference::{reference_display, ReferenceDisplay};
use oa_regional_session::runtime::{
    regional_accept_report, regional_display_report, regional_set_session_mode, regional_step,
    RegionalRuntime,
};
use oa_regional_session::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use oa_regional_session::scale_run::{centre_for, new_runtime, profile_for};
use oa_regional_session::training::SessionMode;

const SEED: u64 = 20_261_221;

struct Rig {
    runtime: RegionalRuntime,
    load: ScaleLoad,
    display: ReferenceDisplay,
    second: u32,
}

struct Seen {
    frame: dif::PresentationFrame,
    report: dif::PresentationReport,
    alone: dif::PresentationReport,
    required_not_presented: u32,
}

impl Rig {
    fn new(training: bool) -> Self {
        let mut runtime =
            new_runtime(centre_for(LoadVariant::Dense), profile_for(true), false).expect("runtime");
        if training {
            regional_set_session_mode(&mut runtime, SessionMode::Training).expect("the mode");
        }
        Self {
            runtime,
            load: ScaleLoad::new(LoadSpec {
                seed: SEED,
                aircraft: 20,
                variant: LoadVariant::Dense,
            }),
            display: reference_display().expect("display"),
            second: 0,
        }
    }

    fn step(&mut self) -> Seen {
        self.second += 1;
        let batch = self.load.batch(self.second).expect("batch");
        regional_step(&mut self.runtime, &batch).expect("step");
        let frame = self.runtime.presentation_frame().expect("a frame").clone();
        let bytes = self.runtime.presentation_bytes().to_vec();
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
}

impl Seen {
    fn presented(&self, report: &dif::PresentationReport) -> bool {
        report.items.iter().any(|i| {
            i.section == dif::ITEM_STATUS
                && i.index == 0
                && i.class == dif::STATUS_TRAINING
                && i.outcome == dif::OUTCOME_PRESENTED
        })
    }
}

// REQ: OA-DSP-194, OA-DSP-195, OA-TRN-004
#[test]
fn the_display_draws_and_reports_the_training_status_in_every_frame() {
    let mut rig = Rig::new(true);
    for _ in 0..8 {
        let seen = rig.step();
        let first = &seen.frame.statuses[0];
        assert_eq!(first.kind, dif::STATUS_TRAINING);
        assert_eq!(first.flags, dif::FLAG_REQUIRED);
        assert_eq!(first.next_step, dif::STEP_NONE);
        assert_eq!(first.msg, 763);
        assert_eq!(first.text.as_str(), "TRAINING");
        // Shown and reported by the engine's report and by the display on its own, and no
        // required item of the frame is left unshown.
        assert!(seen.presented(&seen.report), "{:?}", seen.report.items);
        assert!(seen.presented(&seen.alone), "{:?}", seen.alone.items);
        assert_eq!(seen.report.items, seen.alone.items);
        assert_eq!(seen.required_not_presented, 0);
    }
}

// REQ: OA-DSP-195
#[test]
fn a_live_frame_has_no_such_status_and_the_display_reports_none() {
    let mut rig = Rig::new(false);
    for _ in 0..4 {
        let seen = rig.step();
        assert!(seen
            .frame
            .statuses
            .iter()
            .all(|s| s.kind != dif::STATUS_TRAINING));
        assert!(seen
            .report
            .items
            .iter()
            .all(|i| i.class != dif::STATUS_TRAINING));
        assert_eq!(seen.required_not_presented, 0);
    }
}

// A display that does not know kind 26 draws no line for it (the reference display reports a kind
// it does not know as not drawn, `crates/oa-reference-display/tests/report.rs`). Its report says so,
// the engine counts a required status not presented, and the next frame says it on the scope.
// REQ: OA-TRN-004, OA-DSP-194
#[test]
fn a_display_that_does_not_draw_the_training_status_is_counted_and_the_next_frame_says_so() {
    let mut rig = Rig::new(true);
    rig.step();
    let said = |frame: &dif::PresentationFrame| {
        frame
            .statuses
            .iter()
            .any(|s| s.kind == dif::STATUS_REQUIRED_NOT_PRESENTED)
    };
    let step = |rig: &mut Rig| {
        rig.second += 1;
        let batch = rig.load.batch(rig.second).expect("batch");
        regional_step(&mut rig.runtime, &batch).expect("step");
    };
    step(&mut rig);
    assert!(!said(rig.runtime.presentation_frame().expect("a frame")));
    let bytes = regional_display_report(&mut rig.runtime, 1, 5_000_000)
        .expect("a report")
        .0
        .to_vec();
    let mut report = dif::decode_report(&bytes).expect("the report reads");
    let item = report
        .items
        .iter_mut()
        .find(|i| i.section == dif::ITEM_STATUS && i.class == dif::STATUS_TRAINING)
        .expect("the training status is listed");
    item.outcome = dif::OUTCOME_NOT_PRESENTED;
    item.reason = dif::REASON_NOT_DRAWN;
    let mut undrawn = Vec::new();
    dif::encode_report(&report, &mut undrawn).expect("encodes");
    let taken = regional_accept_report(&mut rig.runtime, &undrawn).expect("taken");
    assert_eq!(taken.not_presented.iter().sum::<u32>(), 1);
    step(&mut rig);
    assert!(said(rig.runtime.presentation_frame().expect("a frame")));
}
