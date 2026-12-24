//! The kit's checks of a report that has no room for every required item (OA-DIF-053): a report
//! that is full, holds the most urgent and counts the rest passes, and each way of leaving an item
//! out that the rules do not allow fails.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_display_kit::dif::{self, PresentationFrame, PresentationReport};
use oa_display_kit::{
    evaluate, load_dir, play, DisplayUnderTest, Reply, Scenario, Status, Step, Verdict,
};
use std::path::PathBuf;

/// What is done to a good report before it is given.
type Fault = fn(&mut PresentationReport);

/// A display that reports the frame as the rules ask, then changes the report by `fault`.
struct Crowded {
    fault: Fault,
}

fn full_report(f: &PresentationFrame, digest: [u8; 32]) -> PresentationReport {
    let mut report = PresentationReport {
        frame_digest: digest,
        visible_ns: f.header.engine_time_ns,
        rows_stated: true,
        text: Some(dif::ReportText::default()),
        ..PresentationReport::default()
    };
    let order = dif::ReportOrder::of(&f.alerts);
    let alerts = f.alerts.iter().enumerate().map(|(at, a)| {
        let item = dif::ReportItem {
            section: dif::ITEM_ALERT,
            class: a.net,
            index: at as u16,
            key_a: a.key_a,
            key_b: a.key_b,
            outcome: dif::OUTCOME_PRESENTED,
            ..dif::ReportItem::default()
        };
        (order.urgency(at, a), item)
    });
    let statuses = f.statuses.iter().enumerate().map(|(at, s)| {
        let item = dif::ReportItem {
            section: dif::ITEM_STATUS,
            class: s.kind,
            subject: s.subject,
            index: at as u16,
            outcome: dif::OUTCOME_PRESENTED,
            ..dif::ReportItem::default()
        };
        (dif::URGENCY_STATUS, item)
    });
    let mut items: Vec<_> = alerts.chain(statuses).collect();
    items.sort_by_key(|(urgency, _)| *urgency);
    for (_, item) in items.drain(dif::REPORT_ITEMS_MAX..) {
        report.leave_out(item.section, item.class);
    }
    report.items = items.into_iter().map(|(_, item)| item).collect();
    report.items.sort_by_key(|i| (i.section, i.index));
    let mut aural: Vec<_> = (0..f.aural.len() as u16)
        .map(|index| dif::ReportAural {
            index,
            outcome: dif::AURAL_SHOWN,
        })
        .collect();
    for event in f.aural.iter().skip(dif::REPORT_AURAL_MAX) {
        report.leave_out(dif::LEFT_OUT_AURAL, event.net);
    }
    aural.truncate(dif::REPORT_AURAL_MAX);
    report.aural = Some(aural);
    report
}

impl DisplayUnderTest for Crowded {
    fn present(&mut self, frame: &[u8]) -> Reply {
        let (f, info) = dif::decode(frame).unwrap();
        let mut report = full_report(&f, info.digest);
        (self.fault)(&mut report);
        let mut out = Vec::new();
        dif::encode_report(&report, &mut out).unwrap();
        Reply {
            report: Some(out),
            ..Reply::default()
        }
    }
}

fn verdict(scenario: &Scenario, check: &str, fault: Fault) -> Verdict {
    let scenarios = std::slice::from_ref(scenario);
    let all = evaluate(&play(&mut Crowded { fault }, scenarios));
    all.into_iter().find(|v| v.id == check).unwrap()
}

fn committed() -> Scenario {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/interface/vectors/kit");
    let scenarios = load_dir(&dir).unwrap();
    scenarios.into_iter().find(|s| s.name == "crowded").unwrap()
}

// Derivation: the frame has 1,101 alerts and 2 statuses, 79 more than the 1,024 items of a report.
// Its least urgent items are the statuses, then the advisories, so 77 of the conflict alerts are
// left out and the last alert, the terrain warning at place 1,100, has an item.
// REQ: OA-DIF-053, OA-DIF-020
#[test]
fn a_full_report_that_counts_what_it_left_out_passes_and_any_other_fails() {
    let scenario = committed();
    let of = |fault| verdict(&scenario, "reported_required", fault);
    let good = of(|r| {
        assert_eq!(r.items.last().unwrap().index, 1_100);
        assert_eq!(r.left_out_of(dif::ITEM_ALERT), 77);
        assert_eq!(r.left_out_of(dif::ITEM_STATUS), 2);
    });
    assert_eq!(good.status, Status::Pass, "{}", good.reason);
    let faults: [(&str, Fault); 5] = [
        ("is not reported", |r| r.left_out.clear()),
        ("has room", |r| {
            let item = r.items.pop().unwrap();
            r.leave_out(item.section, item.class);
        }),
        ("not as many", |r| r.left_out[0].count += 1),
        ("not as many", |r| r.left_out[0].class = dif::NET_TERRAIN),
        ("more urgent", |r| {
            // The first warning is left out for an advisory that had no room.
            let item = r.items.remove(0);
            let warning = r.items.pop().unwrap();
            let advisory = u16::try_from(1_024).unwrap();
            r.items.push(dif::ReportItem {
                index: advisory,
                key_a: item.key_a + 1_024,
                key_b: item.key_b + 1_024,
                ..item
            });
            r.items.push(warning);
        }),
    ];
    for (says, fault) in faults {
        let bad = of(fault);
        assert_eq!(bad.status, Status::Fail, "{says}");
        assert!(bad.notes[0].contains(says), "{says}: {:?}", bad.notes);
    }
}

// Derivation: the committed frame with its conflict alerts all warnings and 129 level busts added, each
// newer than the one before it. The first 128 go ahead of the warnings and the last does not, so a
// report with a warning in the place of one of the 128, or with the last in it, left out the more urgent.
// REQ: OA-DIF-053, OA-DIF-020
#[test]
fn a_report_that_keeps_a_warning_or_a_newer_level_bust_for_one_of_the_oldest_128_fails() {
    let mut scenario = committed();
    for step in &mut scenario.steps {
        if let Step::Frame { bytes, .. } = step {
            let (mut f, _) = dif::decode(bytes).unwrap();
            let conflicts = f
                .alerts
                .iter_mut()
                .filter(|a| a.net == dif::NET_CONFLICT_ALERT);
            conflicts.for_each(|a| a.grade = dif::GRADE_WARNING);
            f.alerts.extend((0..129).map(|n| dif::AlertRecord {
                net: dif::NET_LEVEL_BUST,
                key_a: 0x50_0000 + n,
                start_ns: i64::from(n),
                flags: dif::FLAG_REQUIRED,
                ..dif::AlertRecord::default()
            }));
            bytes.clear();
            dif::encode(&f, bytes).unwrap();
        }
    }
    let of = |fault| verdict(&scenario, "reported_required", fault);
    let good = of(|r| {
        // 1,101 alerts of the frame, then the level busts.
        assert_eq!(r.items.last().unwrap().index, 1_101 + 127);
        assert_eq!(r.left_out[1].class, dif::NET_LEVEL_BUST);
        assert_eq!(r.left_out[1].count, 1);
    });
    assert_eq!(good.status, Status::Pass, "{}", good.reason);
    let faults: [Fault; 2] = [
        |r| {
            let last = r.items.last_mut().unwrap();
            last.index += 1;
            last.key_a += 1;
        },
        |r| {
            // The first conflict warning that had no room.
            r.items.pop();
            let at = r
                .items
                .iter()
                .position(|i| i.class != dif::NET_CONFLICT_ALERT);
            let at = at.unwrap();
            let last = r.items[at - 1];
            r.items.insert(
                at,
                dif::ReportItem {
                    index: last.index + 1,
                    key_a: last.key_a + 1,
                    key_b: last.key_b + 1,
                    ..last
                },
            );
            r.left_out[0].count -= 1;
            r.left_out[1].count += 1;
        },
    ];
    for fault in faults {
        let bad = of(fault);
        assert_eq!(bad.status, Status::Fail);
        assert!(bad.notes[0].contains("more urgent"), "{:?}", bad.notes);
    }
}

// REQ: OA-DIF-053, OA-DIF-034
#[test]
fn a_report_full_of_sounds_counts_the_rest() {
    let mut scenario = committed();
    for step in &mut scenario.steps {
        if let Step::Frame { bytes, .. } = step {
            let (mut f, _) = dif::decode(bytes).unwrap();
            f.aural = vec![f.aural[0]; dif::REPORT_AURAL_MAX + 3];
            bytes.clear();
            dif::encode(&f, bytes).unwrap();
        }
    }
    let of = |fault| verdict(&scenario, "aural_presented", fault);
    let good = of(|r| assert_eq!(r.left_out_of(dif::LEFT_OUT_AURAL), 3));
    assert_eq!(good.status, Status::Pass, "{}", good.reason);
    let last = |r: &mut PresentationReport| r.left_out.last_mut().unwrap().count -= 1;
    assert_eq!(of(last).status, Status::Fail);
    let short = |r: &mut PresentationReport| {
        r.aural.as_mut().unwrap().pop();
    };
    assert_eq!(of(short).status, Status::Fail);
    let silent = |r: &mut PresentationReport| {
        r.left_out.pop();
    };
    assert_eq!(of(silent).status, Status::Fail);
}
