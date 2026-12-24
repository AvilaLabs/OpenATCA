//! The faults of the host, one by one: each notice the input log gives the session is a required
//! status of kind 24 in the next frame, shown and reported by the display, and cleared when the
//! fault ends (row w5-05, OA-REG-109 to OA-REG-111, OA-DIF-042). The drills that inject the faults
//! into a running engine are `tools/oa-regional-session/tests/os_faults.rs`; this is the display
//! side of their statuses, with the reference display and the engine taking its report.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_display_interface as dif;
use oa_display_kit_reference::{reference_display, ReferenceDisplay};
use oa_regional_session::host_faults::{
    HostNotice, CLASS_CLOCK_STEP, CLASS_FRAME_NUMBER, CLASS_LATE, CLASS_RESTARTED, NOTICE_SHOWN_NS,
};
use oa_regional_session::runtime::{
    regional_accept_report, regional_display_report, regional_set_host_notice, regional_step,
    RegionalRuntime,
};
use oa_regional_session::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use oa_regional_session::scale_run::{centre_for, new_runtime, profile_for};

const SEED: u64 = 20_261_218;
const SECOND_NS: i64 = 1_000_000_000;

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
    fn new() -> Self {
        Self {
            runtime: new_runtime(centre_for(LoadVariant::Dense), profile_for(true), false)
                .expect("runtime"),
            load: ScaleLoad::new(LoadSpec {
                seed: SEED,
                aircraft: 20,
                variant: LoadVariant::Dense,
            }),
            display: reference_display().expect("display"),
            second: 0,
        }
    }

    fn notice(&mut self, class: u8, value: i64) {
        regional_set_host_notice(&mut self.runtime, HostNotice { class, value }).unwrap();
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

    fn steps(&mut self, seconds: u32) -> Seen {
        let mut last = self.step();
        for _ in 1..seconds {
            last = self.step();
        }
        last
    }
}

impl Seen {
    fn status(&self, subject: u8) -> Option<(usize, &dif::StatusRecord)> {
        self.frame
            .statuses
            .iter()
            .enumerate()
            .find(|(_, s)| s.kind == dif::STATUS_HOST_FAULT && s.subject == subject)
    }

    fn standing(&self) -> Vec<u8> {
        self.frame
            .statuses
            .iter()
            .filter(|s| s.kind == dif::STATUS_HOST_FAULT)
            .map(|s| s.subject)
            .collect()
    }

    /// The status of `subject` is raised: required, with the message number of the table, the
    /// technician as its next step, shown and reported by both displays, and no required item of
    /// the frame left unshown. Gives the text.
    fn raised(&self, subject: u8, msg: u16) -> String {
        let (place, status) = self
            .status(subject)
            .unwrap_or_else(|| panic!("subject {subject} does not stand"));
        assert_eq!(status.flags, dif::FLAG_REQUIRED);
        assert_eq!(status.next_step, dif::STEP_REPORT_TO_TECHNICIAN);
        assert_eq!(status.msg, msg, "{}", status.text.as_str());
        let shown = |report: &dif::PresentationReport| {
            report.items.iter().any(|i| {
                i.section == dif::ITEM_STATUS
                    && usize::from(i.index) == place
                    && i.class == dif::STATUS_HOST_FAULT
                    && i.outcome == dif::OUTCOME_PRESENTED
            })
        };
        assert!(
            shown(&self.report) && shown(&self.alone),
            "{}",
            status.text.as_str()
        );
        assert_eq!(self.required_not_presented, 0);
        assert_eq!(self.report.items, self.alone.items);
        status.text.as_str().to_owned()
    }
}

// REQ: OA-REG-109, OA-DIF-042
#[test]
fn a_restart_is_published_with_the_time_the_picture_was_absent_and_lapses_after_sixty_seconds() {
    let mut rig = Rig::new();
    assert!(rig.steps(3).standing().is_empty());
    rig.notice(CLASS_RESTARTED, 12_345);
    let first = rig.step();
    assert_eq!(
        first.raised(0, 700),
        "ENGINE RESTARTED - PICTURE ABSENT 12.3 S - REPORT TO TECHNICIAN"
    );
    assert_eq!(first.standing(), vec![0]);
    // It stands for NOTICE_SHOWN_NS of engine time from the first frame that showed it: 59 more
    // frames, and is gone in the 60th after.
    let seconds = u32::try_from(NOTICE_SHOWN_NS / SECOND_NS).unwrap();
    assert!(rig.steps(seconds - 1).status(0).is_some());
    assert!(rig.step().status(0).is_none());
    // A restart to the tenth: no absence is 0.0 S, not a missing notice.
    rig.notice(CLASS_RESTARTED, 0);
    assert!(rig.step().raised(0, 700).contains("PICTURE ABSENT 0.0 S"));
}

// REQ: OA-REG-110, OA-DIF-042
#[test]
fn a_clock_step_is_published_forward_and_back_and_changes_no_other_status() {
    let mut rig = Rig::new();
    rig.steps(3);
    let quiet = rig.step();
    rig.notice(CLASS_CLOCK_STEP, 3_600_000);
    let forward = rig.step();
    assert_eq!(
        forward.raised(1, 701),
        "HOST CLOCK STEPPED FORWARD 3600.0 S - LOG TIMES NOT RELIABLE - REPORT TO TECHNICIAN"
    );
    // Nothing else of the frame's statuses moved with it.
    let others = |seen: &Seen| {
        seen.frame
            .statuses
            .iter()
            .filter(|s| s.kind != dif::STATUS_HOST_FAULT)
            .map(|s| (s.kind, s.subject, s.text.as_str().to_owned()))
            .collect::<Vec<_>>()
    };
    assert_eq!(others(&forward).len(), others(&quiet).len());
    rig.notice(CLASS_CLOCK_STEP, -7_200_000);
    let back = rig.step();
    assert!(back
        .raised(1, 701)
        .starts_with("HOST CLOCK STEPPED BACK 7200.0 S - LOG TIMES NOT RELIABLE"));
    // One status for the clock at a time: the second step replaces the first.
    assert_eq!(back.standing(), vec![1]);
}

// REQ: OA-REG-111, OA-DIF-042
#[test]
fn late_frames_are_published_until_the_record_that_clears_them() {
    let mut rig = Rig::new();
    rig.steps(3);
    rig.notice(CLASS_LATE, 400);
    assert_eq!(
        rig.step().raised(2, 702),
        "PICTURE LATE 400 MS - REPORT TO TECHNICIAN"
    );
    // A later, larger lateness replaces it; the notice does not lapse with time.
    rig.notice(CLASS_LATE, 1_200);
    assert_eq!(
        rig.step().raised(2, 702),
        "PICTURE LATE 1200 MS - REPORT TO TECHNICIAN"
    );
    assert!(rig.steps(90).status(2).is_some());
    rig.notice(CLASS_LATE, 0);
    let cleared = rig.step();
    assert!(cleared.status(2).is_none());
    assert_eq!(cleared.required_not_presented, 0);
}

// REQ: OA-REG-109, OA-REG-110, OA-REG-111, OA-DIF-042
#[test]
fn all_three_stand_together_each_in_its_own_status_and_all_are_presented() {
    let mut rig = Rig::new();
    rig.steps(2);
    rig.notice(CLASS_RESTARTED, 4_000);
    rig.notice(CLASS_CLOCK_STEP, 5_000);
    rig.notice(CLASS_LATE, 300);
    let all = rig.step();
    assert_eq!(all.standing(), vec![0, 1, 2]);
    all.raised(0, 700);
    all.raised(1, 701);
    all.raised(2, 702);
    // The same frame, drawn by the display with no engine behind it, reports the same.
    assert_eq!(all.required_not_presented, 0);
}

// Derivation: two sessions of the same traffic, one with a frame number that steps by a million and a
// half between its 5th and 6th frames. The step is in the number and in the digest over it: the rest
// of the frame, what the reference display reports it drew, and that its report is taken are those of
// the other session. To the silence rule the frame is new, and the same frame again is not.
// REQ: OA-REG-109, OA-DIF-042
#[test]
fn a_frame_number_that_steps_by_a_million_changes_nothing_a_display_shows() {
    let (mut plain, mut stepped) = (Rig::new(), Rig::new());
    let before = (plain.steps(5), stepped.steps(5)).1;
    stepped.notice(CLASS_FRAME_NUMBER, 1_500_000);
    let mut watch = dif::SilenceWatch::default();
    let mut new = |frame: &dif::PresentationFrame| {
        let now = u64::try_from(frame.header.engine_time_ns).unwrap();
        dif::silence_take_frame(&mut watch, now, frame)
    };
    assert!(new(&before.frame));
    for count in 6..=8 {
        let (a, b) = (plain.step(), stepped.step());
        assert_eq!(a.frame.header.sequence, count);
        assert_eq!(b.frame.header.sequence, count + 1_500_000);
        assert!(new(&b.frame) && !new(&b.frame));
        assert_eq!(a.report.items, b.report.items);
        assert_eq!(a.alone.items, b.alone.items);
        assert_eq!(b.required_not_presented, a.required_not_presented);
        let mut same = b.frame.clone();
        same.header = a.frame.header;
        assert!(same == a.frame, "frame {count}");
    }
}
