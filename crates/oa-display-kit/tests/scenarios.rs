//! Reading scenarios, and the program's output and exit decision (OA-DIF-021, OA-DIF-022).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_display_kit::{load, load_dir, run_dir, DisplayUnderTest, Reply, Step};
use std::path::{Path, PathBuf};

fn dir(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(dir: &Path, name: &str, text: &str) {
    std::fs::write(dir.join(name), text).unwrap();
}

/// A display that answers nothing.
struct Mute;

impl DisplayUnderTest for Mute {
    fn present(&mut self, _frame: &[u8]) -> Reply {
        Reply::default()
    }
}

// REQ: OA-DIF-021
#[test]
fn a_manifest_names_its_frames_entries_and_flags() {
    let d = dir("manifest");
    write(&d, "f1.hex", "00ff\n10 20\n");
    write(&d, "f2.hex", "ab\n");
    write(
        &d,
        "a.scenario",
        "# a comment\n\nname: a\nexercises: one line\nframe: f1.hex\n\
         enter: seq=7 kind=2 position=1 principal=ALICE args=u32:10597059\n\
         frame: f2.hex answers-entry\nframe: f2.hex refused-version\n",
    );
    let s = load(&d.join("a.scenario")).unwrap();
    assert_eq!((s.name.as_str(), s.exercises.as_str()), ("a", "one line"));
    assert_eq!(s.steps.len(), 4);
    assert_eq!(
        s.steps[0],
        Step::Frame {
            file: "f1.hex".into(),
            bytes: vec![0x00, 0xFF, 0x10, 0x20],
            answers_entry: false,
            refused_version: false
        }
    );
    let Step::Enter(request) = &s.steps[1] else {
        panic!("not an entry")
    };
    assert_eq!(request.display_seq, 7);
    assert_eq!(request.kind, 2);
    assert_eq!(request.principal, *b"ALICE\0\0\0");
    assert_eq!(
        request.args,
        vec![oa_display_kit::dif::Arg::U32(10_597_059)]
    );
    assert!(matches!(
        &s.steps[2],
        Step::Frame {
            answers_entry: true,
            ..
        }
    ));
    assert!(matches!(
        &s.steps[3],
        Step::Frame {
            refused_version: true,
            ..
        }
    ));
}

// REQ: OA-DIF-048
#[test]
fn a_wait_is_whole_milliseconds_with_the_unit_and_anything_else_is_refused() {
    // Derivation: `wait: 4999ms` is 4,999,000,000 ns and `wait: 0ms` only asks; a wait with no
    // unit, a fraction, a negative number, a different unit or a number that overflows
    // nanoseconds names its line.
    let d = dir("wait");
    write(&d, "f.hex", "00\n");
    write(
        &d,
        "a.scenario",
        "name: a\nexercises: x\nframe: f.hex\nwait: 4999ms\nwait: 0ms\nwait: 1 ms\n",
    );
    let s = load(&d.join("a.scenario")).unwrap();
    assert_eq!(
        s.steps[1..],
        [
            Step::Wait(4_999_000_000),
            Step::Wait(0),
            Step::Wait(1_000_000)
        ]
    );
    for (n, bad) in ["5", "5s", "1.5ms", "-1ms", "ms", "18446744073709551615ms"]
        .into_iter()
        .enumerate()
    {
        let file = format!("bad{n}.scenario");
        write(
            &d,
            &file,
            &format!("name: x\nexercises: x\nframe: f.hex\nwait: {bad}\n"),
        );
        let e = load(&d.join(&file)).unwrap_err();
        assert!(e.0.contains("line 4: bad wait"), "{bad}: {e}");
    }
}

// REQ: OA-DIF-021
#[test]
fn a_manifest_that_cannot_be_read_is_refused_by_the_line_at_fault() {
    let d = dir("bad");
    write(&d, "f.hex", "00\n");
    write(&d, "odd.hex", "0\n");
    let cases = [
        (
            "no_name.scenario",
            "exercises: x\nframe: f.hex\n",
            "no name",
        ),
        (
            "no_exercises.scenario",
            "name: x\nframe: f.hex\n",
            "no exercises",
        ),
        ("no_frame.scenario", "name: x\nexercises: x\n", "no frame"),
        (
            "key.scenario",
            "name: x\nexercises: x\nwhat: y\n",
            "unknown key what",
        ),
        (
            "flag.scenario",
            "name: x\nexercises: x\nframe: f.hex nope\n",
            "unknown flag nope",
        ),
        (
            "no_colon.scenario",
            "name: x\nexercises: x\nframe\n",
            "line 3: no key",
        ),
        (
            "missing.scenario",
            "name: x\nexercises: x\nframe: gone.hex\n",
            "gone.hex",
        ),
        (
            "odd.scenario",
            "name: x\nexercises: x\nframe: odd.hex\n",
            "not hex",
        ),
        (
            "enter.scenario",
            "name: x\nexercises: x\nframe: f.hex\nenter: kind=2 args=u9:1\n",
            "bad entry",
        ),
    ];
    for (file, text, why) in cases {
        write(&d, file, text);
        let e = load(&d.join(file)).unwrap_err();
        assert!(e.0.contains(why), "{file}: {e}");
    }
    // A directory with no scenario.
    let empty = dir("empty");
    assert!(load_dir(&empty)
        .unwrap_err()
        .0
        .contains("no .scenario file"));
    assert!(load_dir(&empty.join("nowhere")).is_err());
}

// REQ: OA-DIF-022
#[test]
fn the_program_fails_when_a_check_fails_and_names_the_scenarios_it_was_asked_for() {
    let d = dir("run");
    // A frame is any bytes the kit may not read; the display answers nothing, so the report-form
    // check fails for a frame the kit could read, and passes for one it could not.
    write(&d, "f.hex", "00\n");
    write(
        &d,
        "a.scenario",
        "name: a\nexercises: x\nframe: f.hex refused-version\n",
    );
    write(&d, "b.scenario", "name: b\nexercises: y\nframe: f.hex\n");
    let (text, failed) = run_dir(&mut Mute, &d, &["a".to_owned()]).unwrap();
    assert!(text.starts_with(oa_display_kit::FIRST_LINE));
    assert!(text.contains("1 scenarios, 1 frames"));
    // The display refused nothing and said nothing: the unknown-section check fails.
    assert!(failed);
    assert!(text.contains("FAIL: unknown_required_section - "));
    let e = run_dir(&mut Mute, &d, &["c".to_owned()]).unwrap_err();
    assert!(e.0.contains("no scenario named"));
    let (text, _) = run_dir(&mut Mute, &d, &[]).unwrap();
    assert!(text.contains("2 scenarios, 2 frames"));
}
