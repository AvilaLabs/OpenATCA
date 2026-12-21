//! The status of the shed work, one by one: each state the input log gives the session is a
//! required status of kind 25 in the next frame, shown and reported by the display, and cleared
//! when the work is restored (row w5-13, OA-REG-120, OA-DIF-049 to OA-DIF-052). The drill that
//! runs the engine through a power loss is `tools/oa-regional-session/tests/power_shed.rs`; this
//! is the display side of the status, with the reference display and the engine taking its report.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_display_interface as dif;
use oa_display_kit_reference::{reference_display, ReferenceDisplay};
use oa_regional_session::frame_work::{Power, MAINS};
use oa_regional_session::host_faults::{HostNotice, CLASS_LATE};
use oa_regional_session::runtime::{
    regional_accept_report, regional_display_report, regional_set_host_notice, regional_set_power,
    regional_step, RegionalRuntime,
};
use oa_regional_session::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use oa_regional_session::scale_run::{centre_for, new_runtime, profile_for};

const SEED: u64 = 20_261_220;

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
    fn status(&self) -> Option<(usize, &dif::StatusRecord)> {
        self.frame
            .statuses
            .iter()
            .enumerate()
            .find(|(_, s)| s.kind == dif::STATUS_SHED)
    }

    /// The status stands: required, with the message number of the table and no next step, shown
    /// and reported by both displays, and no required item of the frame left unshown.
    fn raised(&self, subject: u8, msg: u16) -> String {
        let (place, status) = self.status().expect("the status of kind 25 stands");
        assert_eq!(status.subject, subject);
        assert_eq!(status.flags, dif::FLAG_REQUIRED);
        assert_eq!(status.next_step, dif::STEP_NONE);
        assert_eq!(status.msg, msg, "{}", status.text.as_str());
        let shown = |report: &dif::PresentationReport| {
            report.items.iter().any(|i| {
                i.section == dif::ITEM_STATUS
                    && usize::from(i.index) == place
                    && i.class == dif::STATUS_SHED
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

fn battery(runtime_left_s: u32) -> Power {
    Power {
        on_mains: false,
        runtime_left_s,
    }
}

// REQ: OA-REG-120, OA-DIF-049, OA-DIF-050
#[test]
fn a_host_on_battery_is_published_with_the_minutes_left_and_what_is_shed() {
    let mut rig = Rig::new();
    for _ in 0..3 {
        assert!(rig.step().status().is_none());
    }
    regional_set_power(&mut rig.runtime, battery(2_700));
    assert_eq!(
        rig.step().raised(0, 743),
        "ON BATTERY 45 MIN, SHED: STATS ADSB QUAR PROBE"
    );
    regional_set_power(&mut rig.runtime, battery(30));
    assert_eq!(
        rig.step().raised(0, 746),
        "ON BATTERY, UNDER 1 MIN, SHED: STATS ADSB QUAR PROBE"
    );
    regional_set_power(&mut rig.runtime, battery(0));
    assert_eq!(
        rig.step().raised(0, 744),
        "ON BATTERY, RUNTIME UNKNOWN, SHED: STATS ADSB QUAR PROBE"
    );
    // Mains back: the status goes with the shed, and nothing is left unshown.
    regional_set_power(&mut rig.runtime, MAINS);
    let back = rig.step();
    assert!(back.status().is_none());
    assert_eq!(back.required_not_presented, 0);
}

// REQ: OA-REG-120, OA-DIF-049, OA-DIF-050
#[test]
fn late_frames_say_nothing_until_the_probe_is_shed_and_the_status_goes_when_it_is_back() {
    let mut rig = Rig::new();
    rig.step();
    regional_set_host_notice(
        &mut rig.runtime,
        HostNotice {
            class: CLASS_LATE,
            value: 400,
        },
    )
    .unwrap();
    // The ranks no controller sees go are shed in silence, one more each late frame.
    for _ in 0..3 {
        assert!(rig.step().status().is_none());
    }
    assert_eq!(rig.step().raised(1, 745), "SHED: PROBE");
    assert_eq!(rig.step().raised(1, 745), "SHED: PROBE");
    regional_set_host_notice(
        &mut rig.runtime,
        HostNotice {
            class: CLASS_LATE,
            value: 0,
        },
    )
    .unwrap();
    // The probe is back the frame the notice is cleared, and the status with it.
    assert!(rig.step().status().is_none());
}

// REQ: OA-DIF-049
#[test]
fn the_status_changes_no_other_status_and_none_is_written_while_nothing_is_shed() {
    let mut rig = Rig::new();
    rig.step();
    let quiet = rig.step();
    regional_set_power(&mut rig.runtime, battery(600));
    let shed = rig.step();
    let others = |seen: &Seen| {
        seen.frame
            .statuses
            .iter()
            .filter(|s| s.kind != dif::STATUS_SHED)
            .map(|s| (s.kind, s.subject, s.text.as_str().to_owned()))
            .collect::<Vec<_>>()
    };
    assert_eq!(others(&quiet), others(&shed));
    // A frame of an engine that sheds nothing has no status of kind 25 at all.
    assert!(quiet.status().is_none());
    assert_eq!(quiet.frame.statuses.len(), shed.frame.statuses.len() - 1);
}
