#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use super::*;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-power-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// One supply of the directory: its files, each a line.
fn supply(dir: &Path, name: &str, files: &[(&str, &str)]) {
    let at = dir.join(name);
    std::fs::create_dir_all(&at).unwrap();
    for (file, text) in files {
        std::fs::write(at.join(file), format!("{text}\n")).unwrap();
    }
}

// REQ: OA-REG-121
#[test]
fn a_mains_entry_online_is_mains_and_one_offline_is_battery() {
    let dir = scratch("mains");
    supply(&dir, "AC", &[("type", "Mains"), ("online", "1")]);
    supply(
        &dir,
        "BAT0",
        &[("type", "Battery"), ("time_to_empty_now", "5400")],
    );
    assert_eq!(
        read_power(&dir),
        Some(Power {
            on_mains: true,
            runtime_left_s: 0
        })
    );
    supply(&dir, "AC", &[("type", "Mains"), ("online", "0")]);
    // 5,400 s is 90 minutes: the figure is kept in whole minutes.
    assert_eq!(
        read_power(&dir),
        Some(Power {
            on_mains: false,
            runtime_left_s: 5_400
        })
    );
}

// REQ: OA-REG-121
#[test]
fn the_runtime_is_the_batterys_own_figure_or_its_energy_over_its_draw_in_whole_minutes() {
    let dir = scratch("runtime");
    supply(&dir, "AC", &[("type", "Mains"), ("online", "0")]);
    // The energy and the power in micro-watt-hours and micro-watts: 30 Wh at 20 W is 90 minutes.
    supply(
        &dir,
        "BAT0",
        &[
            ("type", "Battery"),
            ("energy_now", "30000000"),
            ("power_now", "20000000"),
        ],
    );
    assert_eq!(read_power(&dir).unwrap().runtime_left_s, 5_400);
    // A figure of the battery's own wins, and is rounded down to the minute.
    supply(
        &dir,
        "BAT0",
        &[("type", "Battery"), ("time_to_empty_now", "754")],
    );
    assert_eq!(read_power(&dir).unwrap().runtime_left_s, 720);
    // Under a minute is 1, which is not "the host does not say" (0).
    supply(
        &dir,
        "BAT0",
        &[("type", "Battery"), ("time_to_empty_now", "42")],
    );
    assert_eq!(read_power(&dir).unwrap().runtime_left_s, 1);
    // No figure and no draw: the host does not say.
    supply(
        &dir,
        "BAT0",
        &[
            ("type", "Battery"),
            ("time_to_empty_now", "0"),
            ("energy_now", "30000000"),
            ("power_now", "0"),
        ],
    );
    assert_eq!(read_power(&dir).unwrap().runtime_left_s, 0);
}

// REQ: OA-REG-121
#[test]
fn a_ups_entry_is_a_mains_source_and_a_battery() {
    let dir = scratch("ups");
    supply(
        &dir,
        "ups0",
        &[
            ("type", "UPS"),
            ("online", "0"),
            ("time_to_empty_now", "600"),
        ],
    );
    assert_eq!(
        read_power(&dir),
        Some(Power {
            on_mains: false,
            runtime_left_s: 600
        })
    );
    supply(&dir, "ups0", &[("type", "UPS"), ("online", "1")]);
    assert!(read_power(&dir).unwrap().on_mains);
}

// REQ: OA-REG-121
#[test]
fn a_directory_with_no_mains_entry_is_mains_with_no_status() {
    let dir = scratch("none");
    assert_eq!(read_power(&dir), None);
    // A battery alone (a host that reports no adapter) says nothing of mains.
    supply(
        &dir,
        "BAT0",
        &[("type", "Battery"), ("time_to_empty_now", "60")],
    );
    // A stray file and an entry with no type are not supplies.
    std::fs::write(dir.join("stray"), "x").unwrap();
    supply(&dir, "odd", &[("online", "0")]);
    assert_eq!(read_power(&dir), None);
    // A directory that does not exist is the same.
    assert_eq!(read_power(&dir.join("missing")), None);
}

// REQ: OA-REG-121
#[test]
fn the_watch_gives_a_record_only_when_the_power_changes_and_none_for_mains_at_the_start() {
    let dir = scratch("watch");
    supply(&dir, "AC", &[("type", "Mains"), ("online", "1")]);
    supply(
        &dir,
        "BAT0",
        &[("type", "Battery"), ("time_to_empty_now", "3600")],
    );
    let mut watch = PowerWatch::new(dir.clone());
    // The engine starts on mains: telling it mains again writes nothing.
    assert_eq!(watch.before_cutoff(), None);
    supply(&dir, "AC", &[("type", "Mains"), ("online", "0")]);
    let lost = watch.before_cutoff().unwrap();
    assert_eq!(
        lost,
        Power {
            on_mains: false,
            runtime_left_s: 3_600
        }
    );
    assert_eq!(watch.before_cutoff(), None);
    // The minutes left running down is a change, and a few seconds of it is not.
    supply(
        &dir,
        "BAT0",
        &[("type", "Battery"), ("time_to_empty_now", "3590")],
    );
    assert_eq!(watch.before_cutoff().unwrap().runtime_left_s, 3_540);
    supply(
        &dir,
        "BAT0",
        &[("type", "Battery"), ("time_to_empty_now", "3545")],
    );
    assert_eq!(watch.before_cutoff(), None);
    supply(&dir, "AC", &[("type", "Mains"), ("online", "1")]);
    assert_eq!(
        watch.before_cutoff(),
        Some(Power {
            on_mains: true,
            runtime_left_s: 0
        })
    );
}
