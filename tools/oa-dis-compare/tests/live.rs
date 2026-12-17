//! The live comparison with a session directory and a simple-thread stream written by the test.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use oa_deflate::GzipWriter;
use oa_dis_compare::compare::Config;
use oa_dis_compare::live::{Live, LiveConfig, Source};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn setup(name: &str) -> PathBuf {
    // Once per process: tests run in parallel, and rewriting the marker while another test
    // reads it lets that test see an empty file and refuse the data root.
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let root = std::env::temp_dir().join(format!("oa-dis-live-root-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(".openatca-data-root"), b"openatca-data-root-v1\n").unwrap();
        std::env::set_var("OPENATCA_DATA", &root);
    });
    let d = std::env::temp_dir().join(format!("oa-dis-live-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A session update: one track at the given longitude.
fn block(index: u32, lon: i32) -> Vec<u8> {
    let time_ns = (1_800_000_000 + i64::from(index)) * 1_000_000_000;
    let mut b = Vec::new();
    b.extend_from_slice(&index.to_le_bytes());
    b.extend_from_slice(&time_ns.to_le_bytes());
    b.extend_from_slice(&1u32.to_le_bytes());
    for v in [0xa00001i32, 300_000_000, lon, 35_000, 0, 0] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&[0, 0]);
    b
}

fn cycle(i: i64, lon: i64, status: &str, pairs: bool) -> String {
    let t = (1_800_000_000 + i) * 1000;
    let p = if pairs {
        format!("P a00001 a00002 {t} {t} 1 60000\n")
    } else {
        String::new()
    };
    format!(
        "B {t}\nT a00001 300000000 {lon} 35000 0 0 A 100\n{p}H wall_ms={} input_age_ms=5 cycle_us=9 status={status}\nE {t} 1 {}\n",
        t % 100_000,
        u8::from(pairs)
    )
}

fn live(d: &std::path::Path, stale_s: u64, now: Instant) -> Live {
    Live::new(
        LiveConfig {
            main_dir: d.to_path_buf(),
            simple_path: d.join("simple.dis"),
            want_open: true,
            compare: Config::default(),
            stale: Duration::from_secs(stale_s),
        },
        now,
    )
}

// Derivation: the session writes updates 0 to 2 (the track 2.0 km east of the simple thread's in
// update 2, so over the 1 NM gate) and the simple thread writes the same three seconds; each joined
// second gets an R line, the totals count one disagreement of position and nothing else, and the
// pair opened in both at the same second has a first-alert difference of zero.
// REQ: OA-DIS-017
#[test]
fn joined_seconds_are_compared() {
    let d = setup("join");
    let mut tracks = File::create(d.join("tracks-0000.bin.gz")).unwrap();
    let mut gz = GzipWriter::new(1);
    let mut open = File::create(d.join("open-alerts.tsv")).unwrap();
    let mut simple = File::create(d.join("simple.dis")).unwrap();
    simple.write_all(b"DIS2 dis-thread 0.1.0\n").unwrap();
    for i in 0..3u32 {
        // 2 km east at 30 N is 207,730 in 1e-7 degree.
        let lon = if i == 2 {
            -820_000_000 + 207_730
        } else {
            -820_000_000
        };
        gz.write::<std::io::Error>(&block(i, lon), &mut |b| tracks.write_all(b))
            .unwrap();
        gz.flush::<std::io::Error>(&mut |b| tracks.write_all(b))
            .unwrap();
        writeln!(
            open,
            "{i}\t{}\t1\t11-22",
            (1_800_000_000 + i64::from(i)) * 1_000_000_000
        )
        .unwrap();
        simple
            .write_all(cycle(i64::from(i), -820_000_000, "ok", true).as_bytes())
            .unwrap();
    }
    let t0 = Instant::now();
    let mut live = live(&d, 3, t0);
    let mut lines = Vec::new();
    live.poll(t0, 1_000, &mut lines);
    let r: Vec<&String> = lines.iter().filter(|l| l.starts_with("R\t")).collect();
    assert_eq!(r.len(), 3, "{lines:#?}");
    assert!(
        r[2].contains("pos_far=1") && r[0].contains("pos_ok=1"),
        "{}",
        r[2]
    );
    assert!(
        r[0].contains("pairs_both=0"),
        "the pair is a00001-a00002 in simple, 11-22 in main: {}",
        r[0]
    );
    let text = live.summary();
    assert!(text.contains("track position over the gate: 1"), "{text}");
    assert_eq!(live.source, Source::Main);
    std::fs::remove_dir_all(&d).unwrap();
}

// Derivation: four seconds of one track, the session's 0, 1,000, 2,000 and 1,000 m east of the
// simple thread's (104 in 1e-7 degree of longitude is 1.0015 m at 30 N, so each stated distance is
// right to 0.2 per cent). The gate is 1 NM, 1,852 m: 1,001 m is 851 m inside it and 2,003 m is 151
// m outside, so one second in four is over it: `pos_far` 1 of `both` 4. The wall-second line, sent a
// second after the first poll, carries those running counts, and a later one carries them unchanged
// when no new second is joined.
// REQ: OA-DIS-034
#[test]
fn the_wall_second_line_carries_the_running_count_of_positions_over_the_gate() {
    let d = setup("far");
    let mut tracks = File::create(d.join("tracks-0000.bin.gz")).unwrap();
    let mut gz = GzipWriter::new(1);
    let mut open = File::create(d.join("open-alerts.tsv")).unwrap();
    let mut simple = File::create(d.join("simple.dis")).unwrap();
    simple.write_all(b"DIS2 dis-thread 0.1.0\n").unwrap();
    for (i, metres) in [0i32, 1_000, 2_000, 1_000].into_iter().enumerate() {
        let lon = -820_000_000 + metres * 104;
        gz.write::<std::io::Error>(&block(i as u32, lon), &mut |b| tracks.write_all(b))
            .unwrap();
        gz.flush::<std::io::Error>(&mut |b| tracks.write_all(b))
            .unwrap();
        writeln!(
            open,
            "{i}\t{}\t0",
            (1_800_000_000 + i as i64) * 1_000_000_000
        )
        .unwrap();
        simple
            .write_all(cycle(i as i64, -820_000_000, "ok", false).as_bytes())
            .unwrap();
    }
    let t0 = Instant::now();
    let mut live = live(&d, 30, t0);
    let mut lines = Vec::new();
    live.poll(t0, 1_000, &mut lines);
    assert_eq!(lines.iter().filter(|l| l.starts_with("R\t")).count(), 4);
    assert!(lines.iter().all(|l| !l.starts_with("W\t")), "{lines:#?}");
    lines.clear();
    live.poll(t0 + Duration::from_secs(1), 2_000, &mut lines);
    let w: Vec<&String> = lines.iter().filter(|l| l.starts_with("W\t")).collect();
    assert_eq!(w.len(), 1, "{lines:#?}");
    assert!(w[0].ends_with("\tboth=4\tpos_far=1"), "{}", w[0]);
    lines.clear();
    live.poll(t0 + Duration::from_secs(2), 3_000, &mut lines);
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("W\t") && l.ends_with("\tboth=4\tpos_far=1")),
        "{lines:#?}"
    );
    assert_eq!(live.totals().sum.pos_far, 1);
    std::fs::remove_dir_all(&d).unwrap();
}

// Derivation: the session's output stops after update 1 and the simple thread keeps writing cycles,
// healthy. Polls at 1 s and 2 s after the last update do not mark; the poll at 3 s (the stale
// limit) does, once: the X line carries the age (3,000 ms), the input time of the session's last
// update, the simple thread's tracks and open pairs at the mark; later polls do not mark again.
// REQ: OA-DIS-018
#[test]
fn a_stale_session_is_replaced_by_the_simple_thread_once() {
    let d = setup("select");
    let mut tracks = File::create(d.join("tracks-0000.bin.gz")).unwrap();
    let mut gz = GzipWriter::new(1);
    let mut open = File::create(d.join("open-alerts.tsv")).unwrap();
    // seal-allow: test appends to a file it wrote in its temp dir
    let mut simple = OpenOptions::new()
        .create(true)
        .append(true)
        .open(d.join("simple.dis"))
        .unwrap();
    simple.write_all(b"DIS2 dis-thread 0.1.0\n").unwrap();
    for i in 0..2u32 {
        gz.write::<std::io::Error>(&block(i, -820_000_000), &mut |b| tracks.write_all(b))
            .unwrap();
        gz.flush::<std::io::Error>(&mut |b| tracks.write_all(b))
            .unwrap();
        writeln!(
            open,
            "{i}\t{}\t0",
            (1_800_000_000 + i64::from(i)) * 1_000_000_000
        )
        .unwrap();
        simple
            .write_all(cycle(i64::from(i), -820_000_000, "ok", false).as_bytes())
            .unwrap();
    }
    let t0 = Instant::now();
    let mut live = live(&d, 3, t0);
    let mut lines = Vec::new();
    live.poll(t0, 10_000, &mut lines);
    assert!(lines.iter().all(|l| !l.starts_with("X")));
    for (s, i) in [(1u64, 2i64), (2, 3)] {
        simple
            .write_all(cycle(i, -820_000_000, "ok", i == 3).as_bytes())
            .unwrap();
        lines.clear();
        live.poll(
            t0 + Duration::from_secs(s),
            10_000 + s as i64 * 1000,
            &mut lines,
        );
        assert!(lines.iter().all(|l| !l.starts_with("X")), "marked at {s} s");
    }
    simple
        .write_all(cycle(4, -820_000_000, "ok", true).as_bytes())
        .unwrap();
    lines.clear();
    live.poll(t0 + Duration::from_secs(3), 13_000, &mut lines);
    let x: Vec<&String> = lines.iter().filter(|l| l.starts_with("X")).collect();
    assert_eq!(x.len(), 1, "{lines:#?}");
    assert!(
        x[0].contains("main_age_ms=3000") && x[0].contains("select=simple"),
        "{}",
        x[0]
    );
    assert!(
        x[0].contains("main_last_time_ms=1800000001000")
            && x[0].contains("simple_pairs=1")
            && x[0].contains("main_pairs=0"),
        "{}",
        x[0]
    );
    assert_eq!(live.source, Source::Simple);
    lines.clear();
    live.poll(t0 + Duration::from_secs(9), 19_000, &mut lines);
    assert!(lines.iter().all(|l| !l.starts_with("X")));
    std::fs::remove_dir_all(&d).unwrap();
}

// Derivation: when the simple thread's own cycles say `degraded`, or its stream has gone quiet for as
// long as the stale limit, a stale session is not replaced by it: no mark is made, and the summary
// says so.
// REQ: OA-DIS-018
#[test]
fn an_unhealthy_simple_thread_is_not_marked() {
    let d = setup("unhealthy");
    let mut tracks = File::create(d.join("tracks-0000.bin.gz")).unwrap();
    let mut gz = GzipWriter::new(1);
    let mut open = File::create(d.join("open-alerts.tsv")).unwrap();
    gz.write::<std::io::Error>(&block(0, -820_000_000), &mut |b| tracks.write_all(b))
        .unwrap();
    gz.flush::<std::io::Error>(&mut |b| tracks.write_all(b))
        .unwrap();
    writeln!(open, "0\t1800000000000000000\t0").unwrap();
    let mut simple = File::create(d.join("simple.dis")).unwrap();
    simple.write_all(b"DIS2 dis-thread 0.1.0\n").unwrap();
    simple
        .write_all(cycle(0, -820_000_000, "degraded", false).as_bytes())
        .unwrap();
    let t0 = Instant::now();
    let mut live = live(&d, 3, t0);
    let mut lines = Vec::new();
    live.poll(t0, 0, &mut lines);
    live.poll(t0 + Duration::from_secs(5), 5_000, &mut lines);
    assert!(lines.iter().all(|l| !l.starts_with("X")));
    assert!(live.summary().contains("no switch"));
    std::fs::remove_dir_all(&d).unwrap();
}
