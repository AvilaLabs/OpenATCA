#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use std::collections::BTreeSet;
use std::path::Path;

/// The names between the quotes of a line.
fn quoted(line: &str) -> Vec<&str> {
    line.split('"').skip(1).step_by(2).collect()
}

// Derivation: each hazard of the log has its entry in the monitoring file, with one to three counts
// or the reason it has none; each name the console writes is one of the table, and each of
// the table is some hazard's. Only the migration hazard has no program that could count it.
// REQ: OA-REG-163
#[test]
fn every_count_in_service_is_in_the_table_and_every_hazard_has_one() {
    let safety = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/safety");
    let file = oa_sealed::read(safety.join("field-monitoring.toml")).unwrap();
    let file = String::from_utf8(file).unwrap();
    // seal-allow: lists the hazard files of this repository
    let hazards: BTreeSet<String> = std::fs::read_dir(safety.join("hazard-log/hazards"))
        .unwrap()
        .filter_map(|entry| entry.unwrap().file_name().into_string().ok())
        .filter_map(|name| name.strip_suffix(".json").map(str::to_owned))
        .collect();
    let (mut entered, mut used, mut uncounted) = (BTreeSet::new(), BTreeSet::new(), Vec::new());
    for entry in file.split("\n[[hazard]]\n").skip(1) {
        let line = |key: &str| entry.lines().find(|line| line.starts_with(key));
        let id = quoted(line("id = ").unwrap())[0];
        assert!(entered.insert(id.to_owned()), "{id}: two entries");
        if line("no_service_counter = ").is_some() {
            uncounted.push(id);
            continue;
        }
        let names = quoted(line("service = [").unwrap_or(""));
        assert!((1..=3).contains(&names.len()), "{id}: {names:?}");
        // A `dis.` name is dis-compare's, whose own test holds it to what it writes.
        for name in names.into_iter().filter(|name| !name.starts_with("dis.")) {
            assert!(NAMES.contains(&name), "{id}: {name} is not in the table");
            used.insert(name);
        }
    }
    assert_eq!(entered, hazards);
    assert_eq!(uncounted, ["HZ-CUTOVER-001"]);
    let table: BTreeSet<&str> = NAMES.iter().copied().collect();
    assert_eq!(table.len(), NAMES.len(), "a name twice in the table");
    assert_eq!(used, table, "a count of the table that no hazard names");
}

const SECOND: i64 = 1_000_000_000;

// Derivation: the first row holds every count; a minute on, a row holds only what changed, and none
// is written where nothing did; an hour after the last full row, and at the close, every count.
// REQ: OA-REG-163
#[test]
fn a_row_holds_every_count_at_the_start_and_each_hour_and_what_changed_between() {
    let mut counts = FieldCounts::default();
    let at = 7 * SECOND;
    assert!(counts.due(at));
    let first = counts.row(at, false).unwrap();
    assert!(
        first.starts_with("COUNTS\t7\tca.not_evaluated=0\t"),
        "{first}"
    );
    assert_eq!(first.matches('=').count(), NAMES.len());
    assert!(!counts.due(at + 59 * SECOND));
    assert!(counts.due(at + 60 * SECOND));
    assert_eq!(counts.row(at + 60 * SECOND, false), None);
    assert!(!counts.due(at + 61 * SECOND));
    counts.add(Count::EntriesRefused, 2);
    let changed = counts.row(at + 120 * SECOND, false).unwrap();
    assert_eq!(changed, "COUNTS\t127\tconsole.entries_refused=2");
    let hourly = counts.row(at + 3_600 * SECOND, false).unwrap();
    assert_eq!(hourly.matches('=').count(), NAMES.len());
    assert_eq!(counts.row(at + 3_660 * SECOND, false), None);
    let close = counts.row(at + 3_661 * SECOND, true).unwrap();
    assert!(close.contains("\tconsole.entries_refused=2"), "{close}");
    assert_eq!(close.matches('=').count(), NAMES.len());
}
