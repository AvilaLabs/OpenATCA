//! The kit's checks of the silence rule, run against displays written here: one that keeps the
//! rule and several that break it in one way each (OA-DIF-048). A check that fails on the right
//! display and passes on the honest one is a check that looks at what it says it looks at.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_display_kit::dif::{self, PresentationFrame};
use oa_display_kit::{
    evaluate, load_dir, play, DisplayUnderTest, Reply, Scenario, SilenceShown, Status, Step,
    Verdict,
};

const MS: u64 = 1_000_000;

fn frame(sequence: u64, limit_ms: Option<i64>) -> Vec<u8> {
    let mut f = PresentationFrame::default();
    f.header.sequence = sequence;
    f.header.engine_time_ns = i64::try_from(sequence).unwrap() * 1_000_000_000;
    f.facts = limit_ms.map(|ms| dif::PictureFacts {
        frozen_limit_ns: ms * 1_000_000,
        ..dif::PictureFacts::default()
    });
    let mut out = Vec::new();
    dif::encode(&f, &mut out).unwrap();
    out
}

fn step(bytes: Vec<u8>) -> Step {
    Step::Frame {
        file: "f.hex".into(),
        bytes,
        answers_entry: false,
        refused_version: false,
    }
}

fn wait(ms: u64) -> Step {
    Step::Wait(ms * MS)
}

fn select() -> dif::EntryRequest {
    dif::EntryRequest {
        display_seq: 7,
        kind: dif::request_kind::SELECT,
        flags: 0,
        position: 1,
        principal: *b"ALICE\0\0\0",
        args: vec![dif::Arg::U32(0x00A1_B2C3)],
    }
}

/// The scenario the recorded ones follow: frames, a gap that crosses the limit, a repeated frame,
/// a frame that does not decode, an entry, the frame that ends it; then a frame that gives a limit
/// of its own and a gap that crosses that; then a frame that gives a limit above 5 s, which is
/// held to 5 s.
fn steps() -> Vec<Step> {
    let a = frame(1, None);
    let mut garbage = frame(9, None);
    // A byte of the body changed: the digest no longer matches, so it does not decode.
    let at = garbage.len() - 1;
    garbage[at] ^= 0xFF;
    assert!(dif::decode(&garbage).is_err());
    vec![
        step(a.clone()),
        wait(4_999),
        wait(1),
        wait(250),
        wait(2_000),
        step(a),
        wait(0),
        step(garbage),
        wait(0),
        Step::Enter(select()),
        wait(0),
        step(frame(2, None)),
        wait(250),
        step(frame(3, Some(2_000))),
        wait(1_999),
        wait(1),
        wait(250),
        step(frame(4, Some(60_000))),
        wait(4_999),
        wait(1),
        wait(250),
    ]
}

fn scenario(steps: Vec<Step>) -> Scenario {
    Scenario {
        name: "s".into(),
        exercises: "a test".into(),
        steps,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    /// Implements nothing: the trait's defaults.
    Mute,
    /// Says silent a second after the limit, not within the 250 ms.
    Late,
    /// Says silent a second before the limit.
    Early,
    /// Always 5 s, whatever the frame gave.
    FixedLimit,
    /// Takes a limit above 5 s as given, so a frame that gives 60 s switches the rule off for 60 s.
    LongLimit,
    /// States an age of 0.
    NoAge,
    /// States the age in whole seconds, rounded down.
    WholeSeconds,
    /// Blanks the picture while silent.
    Blanks,
    /// A repeated frame clears the notice.
    RepeatClears,
    /// A frame that does not decode clears the notice.
    GarbageClears,
    /// The notice stays up once shown: a new frame does not clear it.
    NeverClears,
    /// An entry made during silence is shown accepted (counted none).
    EntryAccepted,
    /// The entry count is not cleared with the silence.
    EntryStays,
}

struct Watcher {
    fault: Fault,
    now: u64,
    watch: dif::SilenceWatch,
    entries: u32,
    stuck: bool,
    /// The limit the newest frame gave, as given (0 when none).
    given: u64,
}

impl Watcher {
    fn new(fault: Fault) -> Self {
        Self {
            fault,
            now: 0,
            watch: dif::SilenceWatch::default(),
            entries: 0,
            stuck: false,
            given: 0,
        }
    }

    fn state(&self) -> dif::Silence {
        let mut watch = self.watch;
        match self.fault {
            Fault::FixedLimit => watch.limit_ns = dif::SILENCE_LIMIT_MAX_NS,
            Fault::LongLimit => watch.limit_ns = self.given.max(watch.limit_ns),
            Fault::Late => watch.limit_ns += 1_000_000_000,
            Fault::Early => watch.limit_ns = watch.limit_ns.saturating_sub(1_000_000_000),
            _ => {}
        }
        dif::silence_of(&watch, self.now)
    }
}

impl DisplayUnderTest for Watcher {
    fn present(&mut self, bytes: &[u8]) -> Reply {
        match dif::decode(bytes) {
            Ok((f, _)) => {
                let new = dif::silence_take_frame(&mut self.watch, self.now, &f);
                if new {
                    self.given = f
                        .facts
                        .map_or(0, |facts| u64::try_from(facts.frozen_limit_ns).unwrap_or(0));
                }
                if self.fault == Fault::RepeatClears && !new {
                    self.watch.arrived_ns = self.now;
                }
                let cleared = new || self.fault == Fault::RepeatClears;
                if cleared && self.fault != Fault::EntryStays {
                    self.entries = 0;
                }
            }
            Err(_) => {
                if self.fault == Fault::GarbageClears {
                    self.watch.arrived_ns = self.now;
                }
            }
        }
        Reply::default()
    }

    fn enter(&mut self, entry: &dif::EntryRequest) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        dif::encode_request(entry, &mut out).ok()?;
        if matches!(self.state(), dif::Silence::Silent { .. }) && self.fault != Fault::EntryAccepted
        {
            self.entries += 1;
        }
        Some(out)
    }

    fn at(&mut self, mono_ns: u64) {
        self.now = mono_ns;
    }

    fn silence(&mut self) -> Option<SilenceShown> {
        if self.fault == Fault::Mute {
            return None;
        }
        let state = self.state();
        let mut silent = matches!(state, dif::Silence::Silent { .. });
        if self.fault == Fault::NeverClears {
            self.stuck |= silent;
            silent = self.stuck;
        }
        let age_ns = match (state, self.fault) {
            (dif::Silence::Silent { .. }, Fault::NoAge) => 0,
            (dif::Silence::Silent { age_ns }, Fault::WholeSeconds) => {
                age_ns / 1_000_000_000 * 1_000_000_000
            }
            (dif::Silence::Silent { age_ns }, _) => age_ns,
            _ if silent => 1_000_000_000,
            _ => 0,
        };
        Some(SilenceShown {
            shown: silent,
            age_ns,
            picture_kept: !(silent && self.fault == Fault::Blanks),
            entries_unanswered: if silent || self.fault == Fault::EntryStays {
                self.entries
            } else {
                0
            },
            entries_not_made: None,
        })
    }
}

fn verdicts(fault: Fault) -> Vec<Verdict> {
    evaluate(&play(&mut Watcher::new(fault), &[scenario(steps())]))
}

fn of<'a>(v: &'a [Verdict], id: &str) -> &'a Verdict {
    v.iter().find(|v| v.id == id).unwrap()
}

/// The three checks of the silence fail exactly in `failing`, and pass in the rest.
fn assert_silence(fault: Fault, failing: &[&str]) {
    assert_silence_with(fault, failing, &[]);
}

/// As [`assert_silence`], with the checks in `unchecked` not checkable.
fn assert_silence_with(fault: Fault, failing: &[&str], unchecked: &[&str]) {
    let v = verdicts(fault);
    for id in ["silence_stated", "silence_quiet", "silence_entries"] {
        let want = if failing.contains(&id) {
            Status::Fail
        } else if unchecked.contains(&id) {
            Status::NotCheckable
        } else {
            Status::Pass
        };
        let got = of(&v, id);
        assert_eq!(got.status, want, "{id}: {} {:?}", got.reason, got.notes);
    }
}

// REQ: OA-DIF-048
#[test]
fn a_display_that_keeps_the_rule_passes_the_three_checks() {
    // Derivation: the steps stop the frames for 5 s, then 7.25 s after a repeated and a corrupt
    // frame with an entry between, then a frame with a 2 s limit. A display that runs the interface's
    // own rule meets each question. The same is true when it writes the age in whole seconds.
    assert_silence(Fault::None, &[]);
    assert_silence(Fault::WholeSeconds, &[]);
    let v = verdicts(Fault::None);
    // Five questions while silent (250 ms after the limit, 2 s on, the repeat, the corrupt frame,
    // the entry), the last of the second gap and the last of the third (the frame that gives 60 s,
    // held to 5 s); the live ones are 4,999 ms, 250 ms after frame 2, 1,999 ms into the 2 s limit
    // and 4,999 ms into the 60 s one.
    assert!(
        of(&v, "silence_stated").reason.starts_with("7 questions"),
        "{}",
        of(&v, "silence_stated").reason
    );
    assert!(
        of(&v, "silence_quiet").reason.starts_with("4 questions"),
        "{}",
        of(&v, "silence_quiet").reason
    );
}

// REQ: OA-DIF-048
#[test]
fn a_display_that_states_nothing_fails_where_the_rule_asks_and_a_run_with_no_wait_is_not_checkable()
{
    // Derivation: the trait's defaults state nothing, which is a failure wherever the rule makes the
    // display answer. A scenario with no wait asks nothing, so the three are not checkable.
    assert_silence_with(
        Fault::Mute,
        &["silence_stated", "silence_quiet"],
        &["silence_entries"],
    );
    let v = evaluate(&play(
        &mut Watcher::new(Fault::None),
        &[scenario(vec![step(frame(1, None))])],
    ));
    for id in ["silence_stated", "silence_quiet", "silence_entries"] {
        assert_eq!(of(&v, id).status, Status::NotCheckable, "{id}");
    }
}

// REQ: OA-DIF-048
#[test]
fn a_notice_that_comes_late_or_early_or_from_the_wrong_limit_fails() {
    // Derivation: at 5,250 ms the rule has been silent for 250 ms, so the notice is due; a display
    // that waits a second more fails the stated check. A notice a second early shows at 4,999 ms,
    // which the rule says is live, so the quiet check fails. A display that holds the default 5 s
    // against a frame that gave 2 s is silent too late at 2,250 ms, and one that takes the 60 s of a
    // later frame as given is not silent at 5,250 ms, when the rule holds the limit to 5 s.
    assert_silence(Fault::Late, &["silence_stated"]);
    assert_silence(Fault::LongLimit, &["silence_stated"]);
    assert_silence(Fault::Early, &["silence_quiet"]);
    assert_silence(Fault::FixedLimit, &["silence_stated"]);
}

// REQ: OA-DIF-048
#[test]
fn a_notice_with_no_age_or_a_blank_picture_fails() {
    // Derivation: the age stated must be within a second of the rule's; 0 is not. A display that
    // blanks the picture states that it did, and fails.
    assert_silence(Fault::NoAge, &["silence_stated"]);
    assert_silence(Fault::Blanks, &["silence_stated"]);
}

// REQ: OA-DIF-048
#[test]
fn a_repeated_frame_or_one_that_does_not_decode_clears_nothing_and_a_new_frame_clears() {
    // Derivation: the steps repeat frame 1 and then hand a frame with a wrong digest while the
    // silence stands, and ask at once; a display that is cleared by either is asked while the rule
    // says silent. A display that is not cleared by the new frame is asked while the rule says live.
    assert_silence(Fault::RepeatClears, &["silence_stated", "silence_entries"]);
    assert_silence(Fault::GarbageClears, &["silence_stated", "silence_entries"]);
    assert_silence(Fault::NeverClears, &["silence_quiet"]);
}

// REQ: OA-DIF-048
#[test]
fn an_entry_made_during_silence_must_be_shown_not_confirmed_and_the_notice_for_it_must_end() {
    // Derivation: the kit made one entry while silent. A display that counts none shows it as if
    // accepted; one that keeps the count after the frame that ends the silence leaves a notice up.
    assert_silence(Fault::EntryAccepted, &["silence_entries"]);
    assert_silence(Fault::EntryStays, &["silence_entries"]);
}

// REQ: OA-DIF-063
#[test]
fn a_display_that_says_nothing_of_entries_not_made_fails_the_switch_check() {
    // Derivation: the committed scenario makes two entries, and the engine that goes on answers
    // for the second alone, so the first is not made 10 s after its first frame.
    let kit =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/interface/vectors/kit");
    let all = load_dir(&kit).unwrap();
    let mine: Vec<Scenario> = all
        .into_iter()
        .filter(|s| s.name == "switch_answers")
        .collect();
    let v = evaluate(&play(&mut Watcher::new(Fault::None), &mine));
    let check = v.iter().find(|v| v.id == "switch_entries").unwrap();
    assert_eq!(check.status, Status::Fail, "{}", check.reason);
}
