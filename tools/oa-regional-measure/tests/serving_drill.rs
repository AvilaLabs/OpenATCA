#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

//! The switch drill of two engines of ours on one machine (row w5-04): a recorded clip is the feed, an
//! engine hangs, is killed, aborts and is ordered off, and a display that stays over every switch is the
//! judge, beside a run of the same feed that nobody interrupts.
//!
//! `OA_DRILL_CLIP` names the clip of the ignored runs: on GitHub the recorded hour (`validation/real-hour`).
//! Without it they run on the clip the test makes, and say so.

mod common;

use common::switches::{
    connect, enter, in_step, scratch, send, spread, switch, Arrival, Picture, Switch, Watch,
    GAP_LIMIT, HOW,
};
use common::Session;
use oa_display_interface as dif;
use oa_display_stream::Client;
use oa_regional_input::recordings::test_support::{adsb_frame, encode_adsb_frame, valid_adsb_row};
use oa_regional_measure::serving::served_runtime;
use oa_regional_measure::serving_feed::{cutoffs, Hearer, Source};
use oa_regional_session::durable_sync::Pacing;
use oa_regional_session::entry_audit::Stamp;
use oa_regional_session::input_log::{LogInput, StreamReader};
use oa_regional_session::input_log_file::{open_log, FileLog};
use oa_regional_session::runtime::regional_adaptation_sha256;
use oa_regional_session::scale_load::LoadVariant;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The cutoffs of a session's feed: more than any session here lasts.
const LAST: u32 = 30_000;
/// The longest a standby is waited for. One that joins an hour of traffic read about 6 minutes (measured
/// on runners at 10 cutoffs a second).
const JOIN: Duration = Duration::from_secs(2_400);
const CONTROLLERS: [&str; 4] = ["ALPHA", "BRAVO", "CHARLIE", "DELTA"];
const VARIANT: [&str; 2] = ["--variant", "conus"];

fn wall_ms() -> i64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    i64::try_from(now.as_millis()).unwrap()
}

/// A clip of 600 seconds of 30 aircraft flying east, two of them 220 m apart at one altitude, so a
/// conflict alert stands.
fn made_clip(dir: &Path) -> PathBuf {
    const BASE_NS: i64 = 1_893_456_780_000_000_000;
    let mut bytes = Vec::new();
    for second in 0..600_i32 {
        let time = BASE_NS + i64::from(second) * 1_000_000_000;
        let rows: Vec<_> = (0..30_u32)
            .map(|n| {
                let lat = match n {
                    1 => 370_020_000,
                    _ => 370_000_000 + i32::try_from(n).unwrap() * 2_000_000,
                };
                let lon = -980_000_000 + second * 26_800;
                valid_adsb_row(time, 0x00a0_0001 + n, lat, lon)
            })
            .collect();
        let sequence = u64::try_from(second).unwrap() + 1;
        let frame = adsb_frame(1, 0, sequence, time, None, 0, &rows).unwrap();
        bytes.extend(encode_adsb_frame(&frame).unwrap());
    }
    let clip = dir.join("made.oaf");
    std::fs::write(&clip, bytes).unwrap();
    clip
}

/// What the run nobody interrupts has at each receipt second, for the `count` cutoffs from `from_s` of
/// the clip. It steps the batches the engines hear through a log of its own, as they do.
fn uninterrupted(clip: &Path, from_s: u32, count: u32) -> BTreeMap<i64, Picture> {
    let (dir, _) = scratch("reference");
    let mut runtime = served_runtime(LoadVariant::Conus, true).unwrap();
    let adaptation = regional_adaptation_sha256(&runtime);
    let mut log = FileLog::create(&dir.join("log"), adaptation).unwrap();
    log.set_pacing(Pacing::Unpaced);
    oa_regional_session::input_log_audit::start(&mut log, &mut runtime).unwrap();
    let (mut run, origin) = (BTreeMap::new(), Instant::now());
    let source = Source::Clip {
        path: clip.to_path_buf(),
        from_s,
    };
    let mut wanted = |_: u32| true;
    let mut take = |batch: oa_regional_session::ReceiptBatch| {
        let second = batch.receipt_ns / 1_000_000_000;
        let stamp = Stamp {
            wall_ms: wall_ms(),
            monotonic_ns: u64::try_from(origin.elapsed().as_nanos()).unwrap(),
        };
        let applied = log.apply(&mut runtime, &LogInput::Step { batch, stamp });
        assert!(applied.frame.is_some(), "{}", applied.evidence.line());
        run.insert(second, Picture::of(runtime.presentation_frame().unwrap()));
        true
    };
    let hearer = Hearer {
        wanted: &mut wanted,
        take: &mut take,
    };
    cutoffs(&source, count, hearer).unwrap();
    log.finish();
    let _ = std::fs::remove_dir_all(dir);
    run
}

/// Gives `each` the records of the log of the engine in `folder`, as far as they are whole.
fn records_of(folder: &Path, each: &mut dyn FnMut(LogInput)) {
    let runtime = served_runtime(LoadVariant::Conus, true).unwrap();
    let adaptation = regional_adaptation_sha256(&runtime);
    let log = open_log(&folder.join("session.oalog")).unwrap();
    let mut records = StreamReader::new(log, &adaptation).unwrap();
    // A record the engine was writing when it was ended ends the reading.
    while let Ok(Some((_, input))) = records.next_record() {
        each(input);
    }
}

/// How many times the log of the engine in `folder` holds each entry request, by the display's number.
fn requests(folder: &Path) -> BTreeMap<u64, usize> {
    let mut held = BTreeMap::new();
    records_of(folder, &mut |input| {
        if let LogInput::EntryRequest(bytes) = input {
            let request = dif::decode_request(&bytes).unwrap();
            *held.entry(request.display_seq).or_default() += 1;
        }
    });
    held
}

/// The cutoffs from `first` that the log of the engine in `folder` leaves out, up to the last it holds or
/// to `reached`, whichever is later. What it had shown and not yet written when it was ended is not asked
/// of it.
fn left_out(folder: &Path, first: i64, reached: i64) -> Vec<i64> {
    let mut logged = BTreeSet::new();
    records_of(folder, &mut |input| {
        if let LogInput::Step { batch, .. } = input {
            logged.insert(batch.receipt_ns / 1_000_000_000);
        }
    });
    let last = logged.last().map_or(reached, |&last| last.max(reached));
    (first..=last).filter(|s| !logged.contains(s)).collect()
}

/// One session of the drill.
struct Plan<'a> {
    clip: &'a Path,
    from_s: u32,
    /// Seconds from now to the start of the feed: the first engine reads its clip up to `from_s` in them.
    lead_s: u64,
    hows: [&'static str; 4],
    /// Which entries are not waited for: those of the switches of this parity.
    unwaited: usize,
    /// How far into a cutoff's second an engine is lost.
    into: Duration,
}

/// What one switch of a session showed.
struct Seen {
    switch: Switch,
    /// Cutoffs the session had shown when the engine was lost.
    age: i64,
    /// From the new engine's first frame to the next standby having the cutoff then shown, and to it
    /// hearing its feed as well.
    uncovered_ms: i64,
    deaf_ms: i64,
}

/// An entry made before a switch: its number, position and controller, and whether it was answered.
struct Entry {
    seq: u64,
    position: u32,
    name: [u8; 8],
    accepted: Option<bool>,
}

/// Waits until engine `standby` has the last cutoff shown, and then until it hears its feed: it says
/// where it is at each cutoff its log gives and at each its feed gives, so one heard twice is from the
/// feed. A standby that does not yet hear cannot go on in time, though it follows.
fn ready(session: &mut Session, standby: usize) -> (i64, i64) {
    let (live, standby) = ((standby - 1).to_string(), standby.to_string());
    let (mut shown, mut said, mut followed) = (None, None, None);
    let mut hears = false;
    let begun = Instant::now();
    session.until(|cells| {
        assert!(begun.elapsed() < JOIN, "no standby {standby} in step");
        match cells {
            [from, "frame", _, second, ..] if *from == live => {
                shown = second.parse::<i64>().ok();
            }
            [from, "follows", second, ..] if *from == standby => {
                let second = second.parse::<i64>().ok();
                hears |= said == second;
                said = second;
                if followed.is_none() && shown.is_some() && second >= shown {
                    followed = Some(wall_ms());
                }
            }
            _ => {}
        }
        followed.filter(|_| hears).map(|at| (at, wall_ms()))
    })
}

/// A second display signs `entry`'s controller out at the position it signed in at: taken only if the
/// sign-in is in force at the engine that serves now.
fn signed_in(client: &mut Client, seq: &mut u64, entry: &Entry) -> bool {
    *seq += 2;
    let line = format!("ACTOR {}", entry.position);
    let actor = enter(client, *seq - 1, &line, (0, [0; 8]));
    // Nobody is signed in there, so there is no one to sign out: the sign-in is not in force.
    if actor.0 != dif::ENTRY_ACCEPTED {
        assert!(actor.1.contains("no controller is signed in"), "{actor:?}");
        return false;
    }
    let line = format!("SIGNOUT {}", entry.position);
    let out = enter(client, *seq, &line, (entry.position, entry.name));
    out.0 == dif::ENTRY_ACCEPTED
}

/// The sign-ins of a session, one before each switch, and what became of them.
struct Entries {
    path: PathBuf,
    /// The last number the second display has used.
    seq: u64,
    made: Vec<Entry>,
    /// Whether each was in force after its switch.
    held: Vec<bool>,
    wrong: Vec<String>,
}

impl Entries {
    /// Looks at the engine that serves now for the last sign-in, on the connection it returns.
    fn look(&mut self) -> Client {
        let mut client = connect(&self.path);
        if let Some(entry) = self.made.get(self.held.len()) {
            let now = signed_in(&mut client, &mut self.seq, entry);
            self.held.push(now);
            if entry.accepted == Some(true) && !now {
                let seq = entry.seq;
                self.wrong
                    .push(format!("entry {seq}: accepted and then lost"));
            }
        }
        client
    }

    /// Signs the controller of `turn` in: waited for, or else returned to be sent just before the engine
    /// is lost.
    fn sign_in(&mut self, client: &mut Client, turn: usize, waited: bool) -> Option<String> {
        self.seq += 1;
        // A session has two units, and each sign-in is taken back before the next is made.
        let (seq, position) = (self.seq, u32::try_from(turn % 2).unwrap() + 1);
        let mut name = [0; 8];
        name[..CONTROLLERS[turn].len()].copy_from_slice(CONTROLLERS[turn].as_bytes());
        let line = format!("SIGNIN {position} {}", CONTROLLERS[turn]);
        let accepted = waited.then(|| {
            let (state, words) = enter(client, seq, &line, (0, [0; 8]));
            if state != dif::ENTRY_ACCEPTED {
                self.wrong
                    .push(format!("entry {seq}: {line} refused: {words}"));
            }
            state == dif::ENTRY_ACCEPTED
        });
        self.made.push(Entry {
            seq,
            position,
            name,
            accepted,
        });
        (!waited).then_some(line)
    }

    /// Each sign-in is on the log of the engine that served last once, or, for one with no answer and
    /// not in force, not at all.
    fn judge(mut self, folder: &Path) -> Vec<String> {
        let log = requests(folder);
        for (entry, held) in self.made.iter().zip(&self.held) {
            let times = log.get(&entry.seq).copied().unwrap_or(0);
            let due = if *held || entry.accepted.is_some() {
                1
            } else {
                times.min(1)
            };
            if times != due {
                let (seq, accepted) = (entry.seq, entry.accepted);
                self.wrong.push(format!(
                    "entry {seq}: answered {accepted:?}, in force {held}, on the log {times} times"
                ));
            }
        }
        self.wrong
    }
}

/// What the display had of a session, taken while its engines still served: the run beside takes long, and
/// a display left looking meanwhile would rightly call the session's end a silence.
struct Shown {
    arrivals: Vec<Arrival>,
    told_silent: bool,
    older: Vec<(i64, i64)>,
}

/// What the figures of one session are judged against, in words; empty when all of it holds.
fn judge(shown: &Shown, reference: &BTreeMap<i64, Picture>, seen: &[Seen]) -> Vec<String> {
    let mut wrong = Vec::new();
    for Seen { switch, .. } in seen {
        if switch.shown >= GAP_LIMIT {
            wrong.push(format!("{}: a gap of {:?}", switch.how, switch.shown));
        }
    }
    if shown.told_silent {
        wrong.push("the silence notice stood".into());
    }
    for (had, given) in &shown.older {
        wrong.push(format!("shown cutoff {given} after cutoff {had}"));
    }
    for arrival in &shown.arrivals {
        let (due, here) = (&reference[&arrival.second], &arrival.picture);
        let at = arrival.second;
        if due.tracks != here.tracks {
            wrong.push(format!("cutoff {at}: the tracks differ"));
        }
        if due.flights != here.flights {
            wrong.push(format!(
                "cutoff {at}: flights {:?} for {:?}",
                here.flights, due.flights
            ));
        }
        let missing: Vec<_> = due.alerts.difference(&here.alerts).collect();
        if !missing.is_empty() {
            wrong.push(format!("cutoff {at}: alerts missing {missing:?}"));
        }
        let silent: Vec<_> = due.sounds.difference(&here.sounds).collect();
        if !silent.is_empty() {
            wrong.push(format!(
                "cutoff {at}: sounds still due and not given {silent:?}"
            ));
        }
    }
    wrong
}

/// Each alert of the run nobody interrupted whose sound no frame the display was given had, with the
/// cutoffs it sounded at and the first switch whose new engine showed a cutoff not before the first of
/// them. Its sound was over before a display could be given it: one still due is wrong in `judge`.
fn unheard(arrivals: &[Arrival], reference: &BTreeMap<i64, Picture>, seen: &[Seen]) -> Vec<String> {
    let given: BTreeSet<_> = arrivals.iter().flat_map(|a| &a.picture.sounds).collect();
    let mut sounded = BTreeMap::new();
    for (&second, picture) in reference {
        for sound in picture.sounds.iter().filter(|s| !given.contains(s)) {
            sounded.entry(*sound).or_insert((second, second)).1 = second;
        }
    }
    let of = |((net, a, b, start), (from, to))| {
        let at = seen.iter().position(|s| s.switch.first.0 >= from);
        let switch = at.map_or_else(
            || "after the last switch".to_owned(),
            |n| {
                let Switch { how, first, .. } = seen[n].switch;
                format!("switch {} ({how}), first shown cutoff {}", n + 1, first.0)
            },
        );
        format!(
            "net {net} ({a:#x}, {b:#x}) from {start}: sounded at cutoffs {from} to {to}\t{switch}"
        )
    };
    sounded.into_iter().map(of).collect()
}

/// Starts the supervised session of `plan` in `dir`, its displays at `dir/s.sock`.
fn started(plan: &Plan<'_>, dir: &Path) -> Session {
    let text = |path: &Path| path.to_str().unwrap().to_owned();
    let registry = dir.join("controllers");
    let lines: String = CONTROLLERS.map(|c| format!("controller {c}\n")).concat();
    std::fs::write(&registry, lines).unwrap();
    let (at, controllers) = (text(&dir.join("s.sock")), text(&registry));
    let (clip, from_s) = (text(plan.clip), plan.from_s.to_string());
    let more = [
        "--displays",
        &at,
        "--controllers",
        &controllers,
        "--feed-clip",
        &clip,
        &from_s,
    ];
    let start = wall_ms() / 1_000 + i64::try_from(plan.lead_s).unwrap();
    let (engines, last) = (dir.join("engines"), LAST.to_string());
    Session::start_from(&engines, &more, &VARIANT, start.to_string(), &last)
}

/// Runs the four switches of `plan`, with a sign-in before each, seen by `display`. Returns what each
/// showed and the receipt second of the session's first frame.
fn switches(
    plan: &Plan<'_>,
    live: &mut Session,
    display: &Watch,
    entries: &mut Entries,
) -> (Vec<Seen>, i64) {
    let (first_second, _) = live.frame_of(0);
    let mut seen: Vec<Seen> = Vec::new();
    for turn in 0..=plan.hows.len() {
        let (followed, hears) = ready(live, turn + 1);
        if let Some(last) = seen.last_mut() {
            last.uncovered_ms = followed - last.switch.first.1;
            last.deaf_ms = hears - last.switch.first.1;
        }
        let mut client = entries.look();
        let Some(&how) = plan.hows.get(turn) else {
            break;
        };
        let line = entries.sign_in(&mut client, turn, turn % 2 != plan.unwaited);
        let seq = entries.seq;
        // One that is not waited for goes with its connection still open, just before the engine does.
        let mut client = line.is_some().then_some(client);
        let age = live.frame_of(turn).0 - first_second;
        let done = switch(live, display, turn, how, &mut || {
            sleep(plan.into);
            if let (Some(client), Some(line)) = (client.as_mut(), line.as_deref()) {
                send(client, seq, line, (0, [0; 8]));
            }
        });
        seen.push(Seen {
            switch: done,
            age,
            uncovered_ms: 0,
            deaf_ms: 0,
        });
    }
    (seen, first_second)
}

/// What one session of the drill came to.
struct Ran {
    seen: Vec<Seen>,
    wrong: Vec<String>,
    /// The sounds no display was given, counted apart from what is wrong.
    unheard: Vec<String>,
    /// The cutoffs the last engine's log leaves out.
    left_out: usize,
    /// The reference's count of seconds with an alert and of handoff states.
    alerts: usize,
    states: usize,
}

/// A supervised session of `plan` with its four switches.
fn session(plan: &Plan<'_>) -> Ran {
    let (dir, _) = scratch("drill");
    let mut live = started(plan, &dir);
    let path = dir.join("s.sock");
    let display = Watch::start(path.to_str().unwrap());
    let mut entries = Entries {
        path,
        seq: 1_000,
        made: Vec::new(),
        held: Vec::new(),
        wrong: Vec::new(),
    };
    let (seen, first) = switches(plan, &mut live, &display, &mut entries);
    // On its own: its lock would be held to the end of a longer statement, and `older` takes it too.
    let arrivals = display.arrivals.lock().unwrap().clone();
    let shown = Shown {
        arrivals,
        told_silent: display.told_silent(),
        older: display.older(),
    };
    drop((display, live));
    let engine = dir.join("engines").join(plan.hows.len().to_string());
    let reached = seen.last().map_or(first, |last| last.switch.first.0);
    let left = left_out(&engine, first, reached);
    let mut wrong = entries.judge(&engine);
    if !left.is_empty() {
        wrong.push(format!("cutoffs left out of the log {left:?}"));
    }
    let arrivals = &shown.arrivals;
    let newest = arrivals.iter().map(|a| a.second).max().unwrap();
    // The reference begins at the cutoff of the clip asked for, and so did the session, unless its first
    // engine was still reading its clip when that was due.
    let count = u32::try_from(newest - first + 1).unwrap();
    let reference = uninterrupted(plan.clip, plan.from_s, count);
    assert_eq!(
        reference.keys().next(),
        Some(&first),
        "the first engine missed cutoffs: a longer lead is needed"
    );
    wrong.extend(judge(&shown, &reference, &seen));
    let unheard = unheard(arrivals, &reference, &seen);
    let alerts = reference.values().filter(|p| !p.alerts.is_empty()).count();
    let mut states: Vec<u8> = reference
        .values()
        .flat_map(|p| p.flights.iter().map(|f| f.handoff_state))
        .collect();
    states.sort_unstable();
    states.dedup();
    let size = arrivals.last().map(|a| a.size);
    let from_s = plan.from_s;
    say!("session\tfrom {from_s} s\tcutoffs {count}\tlast frame, aircraft and bytes {size:?}");
    let _ = std::fs::remove_dir_all(&dir);
    Ran {
        seen,
        wrong,
        unheard,
        left_out: left.len(),
        alerts,
        states: states.len(),
    }
}

fn print(seen: &Seen) {
    let Switch {
        how,
        shown,
        made_ms,
        unseen,
        ..
    } = seen.switch;
    say!(
        "switch\t{how}\tage {} s\tgap at the display {} ms\tat the engines {made_ms} ms\tcutoffs not seen {unseen}\tno standby {} ms\tnot hearing {} ms",
        seen.age,
        shown.as_millis(),
        seen.uncovered_ms,
        seen.deaf_ms
    );
}

// Derivation: the clip has two aircraft in conflict, and its feed a plan that is offered, accepted and
// offered again, so what the display is held to is there to lose. Each of the four ways an engine is lost
// happens once, with a sign-in before it: two waited for and two sent just before the engine goes. Every
// gap is under 5 s, no frame is of an older cutoff than one before it, every frame has the tracks and
// flights of the run nobody interrupted, no alert due is missing and no sound due is silent, and a sign-in
// is on the log once or not at all.
// REQ: OA-REG-139, OA-REG-140
#[test]
fn a_clip_served_over_four_switches_shows_what_an_uninterrupted_run_shows() {
    let (dir, _) = scratch("small");
    let clip = made_clip(&dir);
    let plan = Plan {
        clip: &clip,
        from_s: 5,
        lead_s: 3,
        hows: HOW,
        unwaited: 1,
        into: Duration::ZERO,
    };
    let ran = session(&plan);
    ran.seen.iter().for_each(print);
    say!("cutoffs left out of the log\t{}", ran.left_out);
    say!("sounds no display was given\t{}", ran.unheard.len());
    ran.unheard.iter().for_each(|what| say!("UNHEARD\t{what}"));
    assert!(
        ran.alerts > 0 && ran.states >= 3,
        "{} {}",
        ran.alerts,
        ran.states
    );
    assert!(ran.wrong.is_empty(), "{:#?}", ran.wrong);
    let _ = std::fs::remove_dir_all(dir);
}

/// The clip of an ignored run, with the seconds between the sessions' starts in it.
fn drill_clip(dir: &Path) -> (PathBuf, u32) {
    match std::env::var_os("OA_DRILL_CLIP") {
        Some(clip) => (PathBuf::from(clip), 100),
        None => {
            say!("OA_DRILL_CLIP names no clip: the run is on the made clip, not the recorded hour");
            (made_clip(dir), 10)
        }
    }
}

// 25 sessions, each from another second of the clip, each with a hang, a kill, an ordered switch and an
// abort in an order that goes round, so there are 25 of each. Its figures are the result; a gap of 5 s or
// more, an older picture, an entry lost or made twice and an alert missing fail it. `OA_DRILL_PART=k` runs
// the five sessions from the 5k-th alone, for a part of the drill on a machine of its own.
#[test]
#[ignore = "the drill of 100 switches, hours; run in release"]
fn a_hundred_switches_on_a_recorded_hour() {
    const SESSIONS: u32 = 25;
    let part = std::env::var("OA_DRILL_PART").map_or(0..SESSIONS, |part| {
        let first = part.parse::<u32>().unwrap() * 5;
        assert!(first < SESSIONS, "the drill has parts 0 to 4");
        first..first + 5
    });
    say!("cores\t{:?}", std::thread::available_parallelism());
    let (dir, _) = scratch("hundred");
    let (clip, apart) = drill_clip(&dir);
    let (mut all, mut wrong) = (Vec::new(), Vec::new());
    let (mut unheard, mut lost) = (0, 0);
    for n in part {
        let begun = Instant::now();
        let mut hows = HOW;
        hows.rotate_left(n as usize % HOW.len());
        let from_s = n * apart;
        let plan = Plan {
            clip: &clip,
            from_s,
            lead_s: 10 + u64::from(from_s) / 40,
            hows,
            unwaited: n as usize / HOW.len() % 2,
            into: Duration::from_millis(u64::from(n) * 1_000 / u64::from(SESSIONS)),
        };
        let Ran {
            seen,
            wrong: found,
            unheard: silent,
            left_out,
            ..
        } = session(&plan);
        seen.iter().for_each(print);
        say!("session\t{n}\ttook {} s", begun.elapsed().as_secs());
        unheard += silent.len();
        lost += left_out;
        silent
            .iter()
            .for_each(|what| say!("UNHEARD\tsession {n}\t{what}"));
        found
            .iter()
            .for_each(|what| say!("WRONG\tsession {n}\t{what}"));
        wrong.extend(found.into_iter().map(|what| format!("session {n}: {what}")));
        all.extend(seen);
    }
    say!("cutoffs left out of the log\t{lost}");
    say!("sounds no display was given\t{unheard}");
    for how in HOW {
        let of = |value: fn(&Seen) -> i64| {
            let kind = all.iter().filter(|seen| seen.switch.how == how);
            kind.map(value).collect::<Vec<_>>()
        };
        let gap = |seen: &Seen| i64::try_from(seen.switch.shown.as_millis()).unwrap();
        spread(&format!("{how}, gap at the display, ms"), of(gap));
        spread(
            &format!("{how}, gap at the engines, ms"),
            of(|s| s.switch.made_ms),
        );
        spread(&format!("{how}, cutoffs not seen"), of(|s| s.switch.unseen));
        spread(&format!("{how}, no standby, ms"), of(|s| s.uncovered_ms));
        spread(&format!("{how}, not hearing, ms"), of(|s| s.deaf_ms));
        spread(&format!("{how}, session age, s"), of(|s| s.age));
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    let _ = std::fs::remove_dir_all(dir);
}

// The time with no standby at 5, 15 and 60 minutes of session: the first cutoffs come five a second, then
// one a second; the standby has followed from the start; the engine is killed, and the next standby has to
// read the whole log. Past the clip's end the feed gives empty seconds.
#[test]
#[ignore = "a measurement of about half an hour; run in release"]
fn the_time_with_no_standby_grows_with_the_session() {
    const FAST_MS: u32 = 200;
    let (dir, _) = scratch("aged");
    let (clip, _) = drill_clip(&dir);
    let ages: &[u32] = match std::env::var_os("OA_DRILL_CLIP") {
        // The kill comes 3 s later: behind a new file the first time, then 10 s before one.
        Some(_) => &[300, 1_187, 3_287],
        None => &[60],
    };
    for &age in ages {
        let (folder, _) = scratch(&format!("aged-{age}"));
        let path = folder.join("s.sock").to_str().unwrap().to_owned();
        let (clip, fast, cutoffs) = (clip.to_str().unwrap(), FAST_MS.to_string(), age.to_string());
        let more = [
            "--displays",
            &path,
            "--feed-clip",
            clip,
            "0",
            "--feed-fast",
            &fast,
            &cutoffs,
        ];
        let display = Watch::start(&path);
        let from = (wall_ms() / 1_000 + 10).to_string();
        let engines = folder.join("engines");
        let mut live = Session::start_from(&engines, &more, &VARIANT, from, &LAST.to_string());
        let (first, _) = live.frame_of(0);
        while live.frame_of(0).0 < first + i64::from(age) {}
        assert!(in_step(&mut live, 1, JOIN), "no standby at {age} s");
        let done = switch(&mut live, &display, 0, "kill", &mut || {});
        let (followed, hears) = ready(&mut live, 2);
        let seen = Seen {
            uncovered_ms: followed - done.first.1,
            deaf_ms: hears - done.first.1,
            age: done.first.0 - first,
            switch: done,
        };
        print(&seen);
        assert!(seen.switch.shown < GAP_LIMIT, "{:?}", seen.switch);
        assert!(!display.told_silent());
        assert_eq!(display.older(), []);
        drop(live);
        drop(display);
        let _ = std::fs::remove_dir_all(&folder);
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Takes away the states of the logs under `dir`, so that a restart reads from the first record.
fn without_states(dir: &Path) {
    for folder in std::fs::read_dir(dir).unwrap() {
        for file in std::fs::read_dir(folder.unwrap().path()).unwrap() {
            let path = file.unwrap().path();
            if path.extension().is_some_and(|end| end == "state") {
                std::fs::remove_file(path).unwrap();
            }
        }
    }
}

// The time a restart takes at 5, 20 and 55 minutes of session, from the start of the new process to its
// first frame, with the parts the restart says, and at 5 minutes also from the first record. The first
// cutoffs come five a second; then the supervisor and both engines are killed and the supervisor is
// started again on its folder.
#[test]
#[ignore = "a measurement of about half an hour; run in release"]
fn the_time_a_restart_takes() {
    const FAST_MS: u32 = 200;
    let (dir, _) = scratch("restart");
    let (clip, _) = drill_clip(&dir);
    let cases: &[(u32, bool)] = match std::env::var_os("OA_DRILL_CLIP") {
        Some(_) => &[(303, false), (303, true), (1_190, false), (3_290, false)],
        None => &[(60, false), (60, true)],
    };
    for &(age, from_first) in cases {
        let (folder, _) = scratch(&format!("restart-{age}-{from_first}"));
        let path = folder.join("s.sock").to_str().unwrap().to_owned();
        let (clip, fast, cutoffs) = (clip.to_str().unwrap(), FAST_MS.to_string(), age.to_string());
        let more = [
            "--displays",
            &path,
            "--feed-clip",
            clip,
            "0",
            "--feed-fast",
            &fast,
            &cutoffs,
        ];
        let from = (wall_ms() / 1_000 + 10).to_string();
        let engines = folder.join("engines");
        let last = LAST.to_string();
        let mut live = Session::start_from(&engines, &more, &VARIANT, from.clone(), &last);
        let (first, _) = live.frame_of(0);
        while live.frame_of(0).0 < first + i64::from(age) {}
        live.lose_power();
        if from_first {
            without_states(&engines);
        }
        let started = wall_ms();
        let mut again = Session::start_from(&engines, &more, &VARIANT, from, &last);
        let (number, said) = again.until(|cells| match cells {
            [number, "resumed", said @ ..] => Some((number.to_string(), said.join("\t"))),
            _ => None,
        });
        let (_, made) = again.frame_of(number.parse().unwrap());
        say!(
            "restart\tage {age} s\tfrom the first record {from_first}\tfirst frame {} ms\tstarted {started}\t{said}",
            made - started
        );
        again.lose_power();
        let _ = std::fs::remove_dir_all(&folder);
    }
    let _ = std::fs::remove_dir_all(dir);
}
