//! The console under a picture with more required alerts than a presentation report holds
//! (OA-DIF-053): it goes on, and it says how many the report left out.
use super::*;
use oa_display_interface as dif;

/// Aircraft of the crowd: every pair of them is in conflict, 1,770 pairs.
const AIRCRAFT: u32 = 60;
const SECONDS: u64 = 12;

/// The crowd: in line at one altitude, 0.08 NM apart, each slower than the one behind it, so every
/// pair closes and sounds.
fn crowd() -> String {
    let mut text = String::from("OA-RS\t1\n");
    for t in 1..=SECONDS {
        let ns = t * 1_000_000_000;
        for n in 0..AIRCRAFT {
            let speed = 130_000 - 500 * i64::from(n);
            // 1 mm/s is 0.119e-7 degrees of longitude a second here.
            let lon = -870_000_000
                + 18_000 * i64::from(n)
                + speed * 119 * i64::try_from(t).unwrap() / 1_000;
            text.push_str(&format!(
                "v1\t{ns}\t{ns}\t{}\tSURVEILLANCE\t{:032X}\t{:06X}\tZAU1\tPOS\t410000000\t{lon}\t10000\t{speed}\t0\t0\tCALLSIGN\tCRD{n:03}\n",
                t * 1_000 + u64::from(n),
                0,
                0xAB_0000 + n,
            ));
        }
    }
    text
}

fn required(frame: &dif::PresentationFrame) -> usize {
    let alerts = frame.alerts.iter().map(|a| a.flags);
    let flags = alerts.chain(frame.statuses.iter().map(|s| s.flags));
    flags.filter(|f| f & dif::FLAG_REQUIRED != 0).count()
}

// Derivation: 60 aircraft within 5 NM of one another at one altitude are 60 * 59 / 2 = 1,770 pairs,
// over the 1,024 items a report holds and the 1,024 sounds.
// REQ: OA-DIF-053
#[test]
fn a_picture_with_more_alerts_than_a_report_holds_does_not_stop_the_console() {
    let name = "crowd";
    let output = std::env::temp_dir().join(format!("oa-loop-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&output);
    let batches = parse_recording(crowd().as_bytes()).unwrap();
    let source = crate::cli::ModelSource::Synthetic;
    let (mut runner, _, _) = init_runner(&output, &source, batches, None).unwrap();
    // A machine under load is not what the test is about: the report says it took a millisecond.
    runner.frame_time_ns = Some(1_000_000);
    let (mut most, mut left_out, mut sounds) = (0, 0, 0);
    for second in 1..=SECONDS {
        let stepped = runner.action(
            parse_action("NEXT").unwrap(),
            ClockStamp {
                wall_ms: 1_000,
                monotonic_ns: 0,
            },
        );
        let frame = runner.runtime.presentation_frame().unwrap();
        let items = required(frame);
        most = most.max(items);
        let sounding = frame.aural.iter().filter(|e| e.phase != dif::AURAL_STOP);
        sounds = sounds.max(sounding.count());
        assert_eq!(
            stepped,
            Ok(false),
            "second {second}, {items} required items"
        );
        // What the report before this frame left out stands in this frame.
        let of = |kind| frame.statuses.iter().filter(move |s| s.kind == kind);
        let words = of(dif::STATUS_REQUIRED_NOT_PRESENTED).map(|s| s.text.as_str());
        let words = words.collect::<String>();
        let part = format!("NOT REPORTED {left_out}");
        assert_eq!(words.contains(&part), left_out > 0, "{second}: {words}");
        assert_eq!(of(dif::STATUS_DISPLAY_NOT_PRESENTING).count(), 0);
        // The status is left out with the rest and does not count itself.
        let own = of(dif::STATUS_REQUIRED_NOT_PRESENTED).count();
        left_out = items.saturating_sub(dif::REPORT_ITEMS_MAX + own);
    }
    assert!(most > dif::REPORT_ITEMS_MAX, "{most} required items");
    assert!(left_out > 0);
    assert!(sounds > dif::REPORT_AURAL_MAX, "{sounds} sounds");
    let counts = runner.runtime.display_report_counts();
    assert_eq!((counts.taken, counts.refused), (SECONDS, [0; 4]));
    let _ = fs::remove_dir_all(output);
}

// Derivation: the second engine makes no report of its own, as one that only listens to a display on
// the stream or replays a log; its buffers are those of a new session (672 items).
// REQ: OA-DIF-053, OA-DIF-016
#[test]
fn a_full_report_is_taken_by_an_engine_that_made_none_and_refused_when_its_account_is_wrong() {
    use crate::display_report::Refusal;
    use crate::runtime::{
        regional_accept_report_answering as accept, regional_display_report, regional_step,
    };
    let new = || {
        let view = crate::scale_run::centre_for(crate::scale_load::LoadVariant::Dense);
        let profile = crate::scale_run::profile_for(true);
        crate::scale_run::new_runtime(view, profile, false).unwrap()
    };
    let (mut display, mut listener) = (new(), new());
    let told = |report: &dif::PresentationReport| {
        let mut bytes = Vec::new();
        dif::encode_report(report, &mut bytes).unwrap();
        bytes
    };
    let mut full = 0;
    for batch in parse_recording(crowd().as_bytes()).unwrap() {
        let batch = ReceiptBatch {
            receipt_ns: batch.receipt_ns,
            source_clock_regressions: 0,
            events: batch.events.iter().map(|e| e.event).collect(),
            route_text: batch.route_text,
        };
        regional_step(&mut display, &batch).unwrap();
        regional_step(&mut listener, &batch).unwrap();
        let (bytes, answers) = regional_display_report(&mut display, 1, 1_000_000).unwrap();
        let bytes = bytes.to_vec();
        let good = dif::decode_report(&bytes).unwrap();
        if !good.left_out.is_empty() {
            full += 1;
            let mut wrong = vec![good.clone(); 5];
            wrong[0].left_out[0].count += 1;
            wrong[1].left_out.remove(0);
            // The count is right and the net is not: only the frame itself shows it.
            wrong[2].left_out[0].class = dif::NET_LEVEL_BUST;
            // An item moved to the account of a report that then has room for it.
            let moved = wrong[3].items.pop().unwrap();
            wrong[3].leave_out(moved.section, moved.class);
            wrong[4].items[0].key_a ^= 1;
            for (case, report) in wrong.iter().enumerate() {
                let refused = accept(&mut listener, answers, &told(report));
                assert_eq!(refused, Err(Refusal::ItemsMismatch), "{case}");
            }
        }
        for runtime in [&mut display, &mut listener] {
            assert!(accept(runtime, answers, &bytes).unwrap().on_time);
        }
        assert_eq!(
            display.presentation_digest(),
            listener.presentation_digest()
        );
    }
    assert!(full > 0);
    let counts = listener.display_report_counts();
    assert_eq!(counts.refused, [0, 0, 0, 5 * full]);
    assert!(counts.left_out > 0);
}

// Derivation: the first update of the crowd has no alert, so its report is short; the report of a later
// update is full, 1,024 items, over the 672 that every engine took under the rules before 4. A log of
// earlier rules, or of none named, that holds the full one is told of; one of rules 4 or with the short
// one alone is not.
// REQ: OA-REG-136, OA-DIF-053
#[test]
fn a_replay_says_the_report_rule_changed_only_for_a_long_report_in_a_log_of_earlier_rules() {
    use crate::input_log_file::FileLog;
    use crate::runtime::{regional_display_report, regional_step};
    use crate::session_rules::REPORT_RULE_CHANGED;
    let new = || {
        let view = crate::scale_run::centre_for(crate::scale_load::LoadVariant::Dense);
        let profile = crate::scale_run::profile_for(true);
        crate::scale_run::new_runtime(view, profile, false).unwrap()
    };
    let mut display = new();
    let mut inputs = Vec::new();
    let mut longest = 0;
    for batch in parse_recording(crowd().as_bytes()).unwrap() {
        let batch = ReceiptBatch {
            receipt_ns: batch.receipt_ns,
            source_clock_regressions: 0,
            events: batch.events.iter().map(|e| e.event).collect(),
            route_text: batch.route_text,
        };
        regional_step(&mut display, &batch).unwrap();
        let (bytes, answers) = regional_display_report(&mut display, 1, 1_000_000).unwrap();
        let bytes = bytes.to_vec();
        longest = dif::decode_report(&bytes).unwrap().items.len();
        crate::runtime::regional_accept_report_answering(&mut display, answers, &bytes).unwrap();
        inputs.push((batch, LogInput::DisplayReport { answers, bytes }));
        if longest > 672 {
            break;
        }
    }
    assert!(longest > 672 && inputs.len() > 1, "{longest}");
    for (number, seconds, said) in [
        (None, inputs.len(), true),
        (Some(3), inputs.len(), true),
        (Some(4), inputs.len(), false),
        (Some(3), 1, false),
    ] {
        let name = format!("oa-report-rule-{}-{number:?}-{seconds}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        let path = dir.join("run.oalog");
        let mut runtime = new();
        let model = crate::runtime::regional_adaptation_sha256(&runtime);
        let mut log = FileLog::create(&path, model).unwrap();
        if let Some(number) = number {
            log.apply_strict(&mut runtime, &LogInput::SessionRules { number })
                .unwrap();
        }
        for (batch, report) in inputs.iter().take(seconds) {
            let stamp = crate::entry_audit::Stamp::default();
            let batch = batch.clone();
            log.apply_strict(&mut runtime, &LogInput::Step { batch, stamp })
                .unwrap();
            log.apply_strict(&mut runtime, report).unwrap();
        }
        assert_eq!(log.finish().stop, None);
        let msaw = crate::cli::MsawSource::Disabled;
        let text = crate::cli::replay_runtime_log(new(), &path, &msaw, None).unwrap();
        assert_eq!(
            text.contains(REPORT_RULE_CHANGED),
            said,
            "{number:?} {seconds}"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}

/// The crowd with a flight for each aircraft in its first second: the first ten owned by `SECTOR1` and
/// the others by `SECTOR2`.
fn owned_crowd() -> Vec<ReceiptBatch> {
    let batches = parse_recording(crowd().as_bytes()).unwrap();
    let mut out: Vec<ReceiptBatch> = Vec::new();
    for batch in batches {
        let mut events: Vec<_> = batch.events.iter().map(|e| e.event).collect();
        let ns = batch.receipt_ns;
        for n in (0..AIRCRAFT).filter(|_| out.is_empty()) {
            let bodies = [
                format!("FLIGHT\tPLAN\tPLAN{n:08}\t2"),
                "FLIGHT\tADDRESS".to_owned(),
                format!("FLIGHT\tIDENTITY_PARTIAL\tCRD{n:03}\t-\t-"),
                format!("FLIGHT\tOWNER\tSECTOR{}", if n < 10 { 1 } else { 2 }),
            ];
            for (at, body) in (1..).zip(bodies) {
                events.push(
                    crate::test_texts::parse(&format!(
                        "v1\t{ns}\t{ns}\t{}\tFLIGHT\t{:032X}\t{:06X}\tZAU1\t{body}",
                        n * 4 + at,
                        n + 1,
                        0xAB_0000 + n,
                    ))
                    .unwrap(),
                );
            }
        }
        out.push(ReceiptBatch {
            receipt_ns: ns,
            source_clock_regressions: 0,
            route_text: crate::test_texts::compact(&mut events),
            events,
        });
    }
    out
}

/// A session on the crowd with two sectors, one at each of two positions.
fn sector_session() -> crate::runtime::RegionalRuntime {
    let view = crate::scale_run::centre_for(crate::scale_load::LoadVariant::Dense);
    let profile = crate::scale_run::profile_for(true);
    let mut runtime = crate::scale_run::new_runtime(view, profile, false).unwrap();
    let config = b"sector SECTOR1\nsector SECTOR2\nposition POS1\nposition POS2\n\
        assign SECTOR1 POS1\nassign SECTOR2 POS2\n";
    let config = crate::sectors::parse_config(config).unwrap();
    crate::runtime::regional_enable_sectors(&mut runtime, &config).unwrap();
    runtime
}

fn at_position(name: &str) -> LogInput {
    LogInput::Sector(crate::sectors::SectorCommand {
        principal: 1,
        time_ns: 1,
        request: crate::sectors::SectorRequest::Scope {
            position: Some(crate::sectors::parse_name(name).unwrap()),
        },
    })
}

// Derivation: the position holds the sector of the first ten of the sixty, so its alerts are the pairs
// with one of them. The session with no position gives the written order; the position's is that order
// with its own first inside each grade, the same alerts and no other difference but the mark and rank.
// REQ: OA-DSP-203
#[test]
fn the_conflict_list_of_a_position_has_its_own_first_within_each_grade_and_every_other_after() {
    use crate::runtime::regional_step;
    let (mut nobody, mut first) = (sector_session(), sector_session());
    crate::input_log::apply_input(&mut first, &at_position("POS1"));
    let (mut both, mut most) = (0, 0);
    for batch in owned_crowd() {
        regional_step(&mut nobody, &batch).unwrap();
        regional_step(&mut first, &batch).unwrap();
        let conflicts = |r: &crate::runtime::RegionalRuntime| -> Vec<dif::AlertRecord> {
            let alerts = &r.presentation_frame().unwrap().alerts;
            let pairs = alerts.iter().filter(|a| a.net == dif::NET_CONFLICT_ALERT);
            pairs.copied().collect()
        };
        let mut expected = conflicts(&nobody);
        assert!(expected.iter().all(|a| a.flags == dif::FLAG_REQUIRED));
        let mine = |a: &dif::AlertRecord| a.key_a.min(a.key_b) < 0xAB_0000 + 10;
        expected.sort_by_key(|a| (std::cmp::Reverse(a.grade), !mine(a)));
        let shown = conflicts(&first);
        assert_eq!(shown.len(), expected.len());
        for (rank, (is, was)) in shown.iter().zip(&expected).enumerate() {
            let marked = is.flags & dif::FLAG_POSITION != 0;
            assert_eq!(marked, mine(is), "{:06X}/{:06X}", is.key_a, is.key_b);
            assert_eq!(usize::from(is.rank), rank);
            let as_was = dif::AlertRecord {
                rank: was.rank,
                tie: was.tie,
                flags: was.flags,
                ..*is
            };
            assert_eq!(as_was, *was);
        }
        let own = shown.iter().filter(|a| mine(a)).count();
        both += usize::from(own > 0 && own < shown.len());
        most = most.max(shown.len());
    }
    assert!(both > 0 && most > 8, "{both} {most}");
}

// Derivation: the lists of a log of earlier rules were the same for every position, so its replay says
// that they changed when the session had a position with an alert of its own, and not otherwise.
// REQ: OA-REG-136, OA-DSP-203
#[test]
fn a_replay_says_the_lists_changed_only_for_a_log_of_earlier_rules_with_a_position() {
    use crate::input_log_file::FileLog;
    use crate::session_rules::{OWN_FIRST, OWN_FIRST_CHANGED, PRESENT};
    let batches = owned_crowd();
    for (number, position, said) in [
        (OWN_FIRST - 1, true, true),
        (OWN_FIRST - 1, false, false),
        (PRESENT, true, false),
    ] {
        let name = format!("oa-own-first-{}-{number}-{position}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        let path = dir.join("run.oalog");
        let mut runtime = sector_session();
        let model = crate::runtime::regional_adaptation_sha256(&runtime);
        let mut log = FileLog::create(&path, model).unwrap();
        log.apply_strict(&mut runtime, &LogInput::SessionRules { number })
            .unwrap();
        if position {
            log.apply_strict(&mut runtime, &at_position("POS1"))
                .unwrap();
        }
        for batch in &batches {
            let (batch, stamp) = (batch.clone(), Default::default());
            log.apply_strict(&mut runtime, &LogInput::Step { batch, stamp })
                .unwrap();
        }
        assert_eq!(log.finish().stop, None);
        assert_eq!(runtime.alerts_sent().1, position);
        let msaw = crate::cli::MsawSource::Disabled;
        let text = crate::cli::replay_runtime_log(sector_session(), &path, &msaw, None).unwrap();
        assert_eq!(
            text.contains(OWN_FIRST_CHANGED),
            said,
            "{number} {position}"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
