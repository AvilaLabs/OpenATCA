#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::super::loop_tests::long_recording;
use super::*;
use crate::entry_request::parse_request;
use crate::interfacility::NeighbourInput;
use crate::runtime::{regional_replay_weather, regional_signin_holder};
use crate::standby::{stand_by_console, Own, LOG_FILE};
use oa_display_interface::{
    encode_request, EntryResult, ENTRY_ACCEPTED, ENTRY_NOT_RECORDED, ENTRY_RECORDING, ENTRY_REFUSED,
};
use std::cell::RefCell;
use std::rc::Rc;

type Sent = Rc<RefCell<Vec<FromDisplay>>>;

fn runtime() -> RegionalRuntime {
    replay_runtime(&crate::cli::ModelSource::Synthetic, None, Loaded::default()).unwrap()
}

fn new_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-served-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// The cutoffs of two flights that report each second, ABC101 one of position 1.
fn cutoffs(seconds: u64) -> Vec<ReceiptBatch> {
    batches(&long_recording(seconds))
}

fn batches(recording: &str) -> Vec<ReceiptBatch> {
    let recording = parse_recording(recording.as_bytes()).unwrap();
    let batch = |it: RecordedBatch| ReceiptBatch {
        receipt_ns: it.receipt_ns,
        source_clock_regressions: it.source_clock_regressions,
        events: it.events.into_iter().map(|row| row.event).collect(),
        route_text: it.route_text,
    };
    recording.into_iter().map(batch).collect()
}

/// The entry `line` as a display sends it: number `seq` of its own, with its claim.
fn entry(display: u64, seq: u64, line: &str, claim: (u32, [u8; 8])) -> FromDisplay {
    let request = parse_request(line, seq, claim.0, claim.1).unwrap();
    let mut bytes = Vec::new();
    encode_request(&request, &mut bytes).unwrap();
    FromDisplay {
        display,
        said: Said::Request(bytes),
    }
}

/// A session served in `dir`, and what its displays send it.
struct Session {
    served: Served<'static>,
    sent: Sent,
    feed: std::vec::IntoIter<ReceiptBatch>,
}

impl Session {
    fn new(dir: &Path, controllers: Option<&Path>) -> Self {
        Self::over(runtime(), dir, controllers)
    }

    fn over(mut runtime: RegionalRuntime, dir: &Path, controllers: Option<&Path>) -> Self {
        let sent = Sent::default();
        let from = Rc::clone(&sent);
        let take = Box::leak(Box::new(move |to: &mut Vec<FromDisplay>| {
            to.append(&mut from.borrow_mut());
        }));
        let model = crate::cli::ModelSource::Synthetic;
        let console = Console::new(&mut runtime, model, controllers, take).unwrap();
        Self {
            served: console.begin(runtime, &dir.join(LOG_FILE)).unwrap(),
            sent,
            feed: cutoffs(40).into_iter(),
        }
    }

    /// Takes `entries` and settles them, then steps one cutoff. Returns the results its frame gives.
    fn cutoff(&mut self, entries: &[(u64, u64, &str)]) -> Vec<EntryResult> {
        let (position, principal) = self.served.runner.console_claim();
        for (display, seq, line) in entries {
            // The claim a display makes is its own: it knows the position it has entered.
            let claim = if line.starts_with("ACTOR") {
                (0, [0; 8])
            } else {
                (position, principal)
            };
            self.sent
                .borrow_mut()
                .push(entry(*display, *seq, line, claim));
            self.served.look().unwrap();
        }
        let until = Instant::now() + Duration::from_secs(10);
        while !super::super::loop_tests::nothing_waits(&self.served.runner) {
            assert!(Instant::now() < until, "the disk did not answer");
            self.served.look().unwrap();
            std::thread::sleep(Duration::from_millis(1));
        }
        self.served.step(self.feed.next().unwrap(), None).unwrap();
        let frame = self.served.runner.runtime.presentation_frame().unwrap();
        frame.entries.clone()
    }

    fn assigned(&self) -> Option<i32> {
        assigned(&self.served.runner.runtime)
    }
}

/// The first document a subscriber at `path` is given.
fn first_document(path: &Path) -> String {
    let mut client = oa_display_stream::Client::connect(path, 1).unwrap();
    loop {
        use oa_display_stream::FromEngine::{Frame, Newest};
        match client.receive().unwrap() {
            Some(Frame { frame, .. } | Newest { frame, .. }) => {
                return String::from_utf8(frame).unwrap()
            }
            Some(_) => {}
            None => return String::new(),
        }
    }
}

// Derivation: the cutoff of a served session only keeps its flights, so nothing is opened until the
// frame is given to the displays; a standby that follows applies no cutoff here and gives none. A path in
// a folder that is not there cannot be opened: it is said at the next cutoff and tried again.
// REQ: OA-FIXM-029
#[test]
fn a_served_session_publishes_only_where_its_frame_is_given_and_tries_its_socket_again() {
    use crate::runtime::fixm_out::{publish_at, send};
    let dir = new_dir("fixm-served");
    let path = dir.join("out").join("fixm.sock");
    publish_at(&path);
    let mut session = Session::new(&dir, None);
    session.cutoff(&[]);
    send();
    session.cutoff(&[]);
    let journal = operator_journal_bytes(&session.served.runner.journal);
    let journal = String::from_utf8_lossy(journal).into_owned();
    assert!(journal.contains("FIXM OUTPUT NOT OPENED"), "{journal}");
    std::fs::create_dir(dir.join("out")).unwrap();
    session.cutoff(&[]);
    assert!(!path.exists(), "a cutoff alone opened the socket");
    send();
    assert!(first_document(&path).contains("\nfull-state: true\n"));
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: a console sends at its frame, with no displays to ask for; in training its traffic is made
// up and nothing is opened, and at the start the option is refused with the text of a refused link.
// REQ: OA-FIXM-029, OA-TRN-005
#[test]
fn a_console_publishes_its_frame_and_a_training_one_is_refused_and_sends_nothing() {
    let refused = session::admit_training_links(None, false, None, true).unwrap_err();
    let text = "TRAINING REFUSES OUTPUT TO A LIVE CONSUMER: FIXM OUTPUT (OPENATCA_FIXM_OUT)";
    assert!(refused.starts_with(text), "{refused}");
    let dir = new_dir("fixm-console");
    let path = dir.join("fixm.sock");
    crate::runtime::fixm_out::publish_at(&path);
    let mut session = Session::new(&dir, None);
    session.cutoff(&[]);
    let runner = &mut session.served.runner;
    let frame = runner.current_frame.take().unwrap();
    runner.fed = None;
    runner.links = crate::training::LinkGuard::new(crate::training::SessionMode::Training);
    runner.publish_fixm(&frame).unwrap();
    assert!(!path.exists(), "a training session opened the socket");
    runner.links = crate::training::LinkGuard::new(crate::training::SessionMode::Live);
    runner.publish_fixm(&frame).unwrap();
    assert!(first_document(&path).contains("\nfull-state: true\n"));
    let _ = std::fs::remove_dir_all(dir);
}

/// The altitude assigned to ABC101 in the frame last made.
fn assigned(runtime: &RegionalRuntime) -> Option<i32> {
    let frame = runtime.presentation_frame().unwrap();
    let mut of = frame.flights.iter().filter(|it| it.key == 0x00AB_C101);
    of.next().map(|it| it.assigned_ft)
}

/// The last state given for the entry `seq`.
fn state(results: &[EntryResult], seq: u64) -> Option<u8> {
    let mut of = results.iter().filter(|it| it.entry_seq == seq);
    of.next_back().map(|it| it.state)
}

// Derivation: display 7 enters a position, selects and assigns 15,000 ft, over three cutoffs: the flight is
// still selected at the second. The altitude waits at the first frame after it, and is accepted and in
// force at the next. Display 8 then
// enters and is refused under its own number, and what display 7 selected stands. NEXT is refused to the
// display that has the entries. When 7 is gone 8 has them, with no position and no selection: an altitude
// of its own is refused, and 15,000 ft stands.
// REQ: OA-REG-141
#[test]
fn one_display_enters_at_a_time_and_its_selection_lasts_until_another_has_the_entries() {
    let dir = new_dir("entries");
    let mut session = Session::new(&dir, None);
    session.cutoff(&[]);
    session.cutoff(&[(7, 700, "ACTOR 1")]);
    session.cutoff(&[(7, 701, "SELECT ABC101")]);
    assert!(session.served.runner.selected.is_some());
    let results = session.cutoff(&[(7, 702, "ASSIGNED 15000")]);
    assert_eq!(state(&results, 702), Some(ENTRY_RECORDING));
    let results = session.cutoff(&[]);
    assert_eq!(state(&results, 702), Some(ENTRY_ACCEPTED));
    assert_eq!(session.assigned(), Some(15_000));

    let results = session.cutoff(&[(8, 800, "SELECT ABC102"), (7, 703, "NEXT")]);
    assert_eq!(state(&results, 800), Some(ENTRY_REFUSED));
    assert_eq!(state(&results, 703), Some(ENTRY_REFUSED));
    let selected = session.served.runner.selected.unwrap();
    assert_eq!(selected.view.address, 0x00AB_C101);

    let gone = FromDisplay {
        display: 7,
        said: Said::Gone,
    };
    session.sent.borrow_mut().push(gone);
    session.served.look().unwrap();
    let request = entry(8, 801, "ASSIGNED 17000", (0, [0; 8]));
    session.sent.borrow_mut().push(request);
    session.served.look().unwrap();
    let results = session.cutoff(&[]);
    assert_eq!(state(&results, 801), Some(ENTRY_REFUSED));
    session.cutoff(&[]);
    assert_eq!(session.assigned(), Some(15_000));
    session.served.close().unwrap();
    // The record of what display 8 was refused does not say that it had selected ABC101: display 7 had.
    let chain = oa_sealed::read(dir.join(ENTRY_AUDIT_FILE)).unwrap();
    let chain = String::from_utf8_lossy(&chain).into_owned();
    let before = chain
        .split("ANOTHER DISPLAY HAS THE ENTRIES")
        .next()
        .unwrap();
    assert!(before.len() < chain.len());
    let selected = before.rsplit("selected\t").next().unwrap();
    assert!(selected.starts_with("none"), "{selected}");
    let _ = fs::remove_dir_all(dir);
}

// Derivation: ALPHA signs in at position 1 and assigns 15,000 ft, which takes effect. 17,000 ft is then
// entered and queued, and the engine dies before the next cutoff. The standby has ALPHA signed in and
// 15,000 ft, and 17,000 ft in no frame. Its display sends 17,000 ft at once and is refused, since nothing is
// selected; it enters the position, selects and enters 19,000 ft, which is in force. The new log gives
// the whole session again: a third engine that follows it ends with the same altitude.
// REQ: OA-REG-141
#[test]
fn a_standby_takes_entries_with_the_sign_in_kept_and_an_entry_not_sent_is_in_force_nowhere() {
    let dir = new_dir("switch");
    let registry = dir.join("controllers");
    fs::write(&registry, "controller ALPHA\n").unwrap();
    let old = dir.join("old");
    fs::create_dir(&old).unwrap();
    let mut session = Session::new(&old, Some(&registry));
    session.cutoff(&[]);
    session.cutoff(&[(7, 700, "SIGNIN 1 ALPHA")]);
    session.cutoff(&[(7, 701, "ACTOR 1")]);
    session.cutoff(&[(7, 702, "SELECT ABC101")]);
    session.cutoff(&[(7, 703, "ASSIGNED 15000")]);
    session.cutoff(&[]);
    assert_eq!(session.assigned(), Some(15_000));
    let claim = session.served.runner.console_claim();
    let lost = entry(7, 704, "ASSIGNED 17000", claim);
    let Said::Request(bytes) = lost.said.clone() else {
        unreachable!()
    };
    session.sent.borrow_mut().push(lost);
    session.served.look().unwrap();
    assert_eq!(session.served.runner.queue.len(), 1);
    // What the disk has of an engine that dies here, with the lost entry on its log, and a free lock.
    let until = Instant::now() + Duration::from_secs(10);
    let has_it = |log: Vec<u8>| log.windows(bytes.len()).any(|at| at == bytes);
    while !has_it(oa_sealed::read(old.join(LOG_FILE)).unwrap()) {
        assert!(Instant::now() < until, "the log was not written");
        std::thread::sleep(Duration::from_millis(5));
    }
    let died = dir.join("died");
    fs::create_dir(&died).unwrap();
    for name in [LOG_FILE, ENTRY_AUDIT_FILE] {
        // seal-allow: test copies the logs it wrote in its temp dir
        fs::copy(old.join(name), died.join(name)).unwrap();
    }
    drop(crate::log_lock::hold(&died.join(LOG_FILE)).unwrap());

    let entries = [
        "ASSIGNED 17000",
        "ACTOR 1",
        "SELECT ABC101",
        "ASSIGNED 19000",
    ];
    let taken = std::cell::Cell::new(0);
    let in_force = std::cell::Cell::new(false);
    let own_dir = dir.join("standby");
    let chain = own_dir.join(ENTRY_AUDIT_FILE);
    let mut take = |to: &mut Vec<FromDisplay>| {
        // The disk is given time to take the records: the cutoffs do not wait for the clock here.
        std::thread::sleep(Duration::from_millis(50));
        let next = taken.get();
        taken.set(next + 1);
        // The last entry is in force at the cutoff after it was given, where its record is made. At the
        // second look from then the writer has the record, and no cutoff goes on until it is on the chain.
        if next == entries.len() + 1 {
            wait_on_chain(&chain, "SetAssignedAltitude(19000)");
        }
        // It is in force once the record is synced too, which a slow disk takes longer over. The looks left
        // wait longer than `RECORDING_LATE_AFTER`, so one that never comes in force ends as late.
        if next > entries.len() + 1 && !in_force.get() {
            std::thread::sleep(Duration::from_secs(2));
        }
        if let Some(line) = entries.get(next) {
            let claim = if *line == "ACTOR 1" {
                (0, [0; 8])
            } else {
                claim
            };
            to.push(entry(3, 900 + next as u64, line, claim));
        }
    };
    let mut rebuilt = runtime();
    let model = crate::cli::ModelSource::Synthetic;
    let console = Console::new(&mut rebuilt, model, Some(&registry), &mut take).unwrap();
    let (heard, feed) = std::sync::mpsc::channel();
    for batch in session.feed.take(20) {
        heard.send(batch).unwrap();
    }
    drop(heard);
    let mut shown = Vec::new();
    // All twenty are held, and what each frame shows is read: as when a second has passed.
    crate::standby::test_clock::each_look_takes(Duration::from_secs(1));
    let own = Own {
        feed,
        at: &mut |_| (),
        ordered: &AtomicBool::new(false),
        closed: &AtomicBool::new(false),
        taken: &mut || (),
        shown: &mut |runtime, _| {
            let results = runtime.presentation_frame().unwrap().entries.clone();
            let holder = regional_signin_holder(runtime, 1);
            in_force.set(assigned(runtime) == Some(19_000));
            shown.push((assigned(runtime), holder, results));
        },
        old_chain: None,
        cover: &|| None,
        seat: None,
    };
    let followed = stand_by_console(rebuilt, &died.join(LOG_FILE), &own_dir, own, console);
    let followed = followed.unwrap();
    assert!(followed.in_step(), "{}", followed.text());
    assert_eq!(followed.took_over, Some(20));
    assert_eq!((shown[0].0, shown[0].1), (Some(15_000), Some(claim.1)));
    assert!(shown.iter().all(|(feet, ..)| *feet != Some(17_000)));
    let results: Vec<_> = shown.iter().flat_map(|it| it.2.iter().cloned()).collect();
    assert_eq!(state(&results, 900), Some(ENTRY_REFUSED));
    assert_eq!(state(&results, 903), Some(ENTRY_ACCEPTED));
    assert!(results.iter().all(|it| it.state != ENTRY_NOT_RECORDED));
    assert_eq!(shown[19].0, Some(19_000));

    let mut again = runtime();
    let signin = load_signin(&ConsoleFiles {
        controllers: Some(&registry),
        ..ConsoleFiles::default()
    });
    crate::runtime::regional_enable_signin(&mut again, &signin.unwrap().unwrap().registry).unwrap();
    regional_replay_weather(&mut again, None);
    let log = own_dir.join(LOG_FILE);
    let third = crate::standby::follow(again, &log, &dir.join("third")).unwrap();
    assert!(third.in_step(), "{}", third.text());
    let _ = fs::remove_dir_all(dir);
}

/// Waits until the entry audit chain at `chain` holds a record that says `what`.
fn wait_on_chain(chain: &Path, what: &str) {
    let until = Instant::now() + Duration::from_secs(10);
    let holds = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).contains(what);
    while !oa_sealed::read(chain).is_ok_and(holds) {
        assert!(Instant::now() < until, "{what} is not on the chain");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Whether DISPLAY NOT PRESENTING stands in each frame, over `cutoffs` cutoffs with no report.
fn not_presenting(session: &mut Session, cutoffs: u64) -> Vec<bool> {
    let mut stands = Vec::new();
    for _ in 0..cutoffs {
        session.cutoff(&[]);
        let runtime = &session.served.runner.runtime;
        stands.push(runtime.display_report_statuses_stand().0);
    }
    stands
}

/// Sends the report `display` makes of the frame just made, 10 ms after it.
fn report(session: &mut Session, display: u64) {
    let runtime = &mut session.served.runner.runtime;
    let (bytes, _) = crate::runtime::regional_display_report(runtime, 1, 10_000_000).unwrap();
    let said = Said::Report(bytes.to_vec());
    let report = FromDisplay { display, said };
    session.sent.borrow_mut().push(report);
    session.served.look().unwrap();
}

// Derivation: the engine names a display that has reported after 4 frames without a report (OA-DIF-017), so in
// the fifth, whether its process died or hangs with its connection up. Another display's report ends that once
// the first is gone. While the first is connected and has the entries it does not: that display is not
// presenting still.
// REQ: OA-REG-141
#[test]
fn a_display_that_died_and_one_that_hangs_are_both_told_as_not_presenting() {
    for died in [true, false] {
        let dir = new_dir(if died { "died" } else { "hangs" });
        let mut session = Session::new(&dir, None);
        session.cutoff(&[]);
        session.cutoff(&[(7, 700, "ACTOR 1")]);
        for _ in 0..3 {
            report(&mut session, 7);
            assert_eq!(not_presenting(&mut session, 1), [false]);
        }
        report(&mut session, 7);
        if died {
            let (display, said) = (7, Said::Gone);
            session
                .sent
                .borrow_mut()
                .push(FromDisplay { display, said });
            session.served.look().unwrap();
        }
        let stands = not_presenting(&mut session, 6);
        assert_eq!(stands, [false, false, false, false, true, true]);
        report(&mut session, 8);
        assert_eq!(not_presenting(&mut session, 1), [!died]);
        session.served.close().unwrap();
        let _ = fs::remove_dir_all(dir);
    }
}

// Derivation: display 7 has the entries and hangs with its connection up. An entry of display 8 is refused
// while 7 was heard inside 5 s, and taken when it was not. The position and the selection of 7 are not 8's, and
// 7 is refused when it wakes. A report of 7 is a word of it as an entry is.
// REQ: OA-REG-141
#[test]
fn a_display_that_hangs_with_the_entries_loses_them_to_the_next_that_enters_after_five_seconds() {
    let dir = new_dir("silent");
    let mut session = Session::new(&dir, None);
    session.cutoff(&[]);
    session.cutoff(&[(7, 700, "ACTOR 1")]);
    session.cutoff(&[(7, 701, "SELECT ABC101")]);
    let silent = |session: &mut Session| {
        let long_ago = Instant::now().checked_sub(HOLDER_SILENT).unwrap();
        session.served.entering = Some((7, long_ago));
    };
    let results = session.cutoff(&[(8, 800, "ACTOR 1")]);
    assert_eq!(state(&results, 800), Some(ENTRY_REFUSED));
    silent(&mut session);
    report(&mut session, 7);
    let results = session.cutoff(&[(8, 801, "ACTOR 1")]);
    assert_eq!(state(&results, 801), Some(ENTRY_REFUSED));
    assert!(session.served.runner.selected.is_some());

    silent(&mut session);
    let results = session.cutoff(&[(8, 802, "ACTOR 1")]);
    assert_eq!(state(&results, 802), Some(ENTRY_ACCEPTED));
    assert!(session.served.runner.selected.is_none());
    let results = session.cutoff(&[(7, 702, "SELECT ABC101")]);
    assert_eq!(state(&results, 702), Some(ENTRY_REFUSED));
    session.served.close().unwrap();
    let _ = fs::remove_dir_all(dir);
}

// Derivation: the feed ends just as an entry arrives. The session is over at that look, so the entry is left
// with the displays' connection, which ends with no answer to it, and is not in the log.
// REQ: OA-REG-141
#[test]
fn an_entry_that_comes_as_the_session_is_closed_is_not_taken() {
    let dir = new_dir("closing");
    let session = Session::new(&dir, None);
    let (mut feed, sent) = (session.feed.take(2), Rc::clone(&session.sent));
    let late = entry(7, 700, "ACTOR 1", (0, [0; 8]));
    let Said::Request(bytes) = late.said.clone() else {
        unreachable!()
    };
    let mut late = Some(late);
    let mut next = |_| match feed.next() {
        Some(batch) => Next::Cutoff(batch),
        None => {
            sent.borrow_mut().extend(late.take());
            Next::Ended
        }
    };
    let ended = session.served.run(&mut next, &mut |_, _| (), &|| None);
    assert_eq!(ended.unwrap().0, 2);
    assert_eq!(session.sent.borrow().len(), 1);
    let log = oa_sealed::read(dir.join(LOG_FILE)).unwrap();
    assert!(!log.windows(bytes.len()).any(|at| at == bytes));
    let _ = fs::remove_dir_all(dir);
}

// Derivation: nobody is signed in at position 1, no area is called R-9999 and no view is 0 miles wide, so each of
// the three is refused, after its record is on the audit chain. The display goes by the state, so none may
// be told as accepted, not even while the record is on its way. The entry of the position is.
// REQ: OA-REG-141
#[test]
fn a_refused_command_is_never_told_to_its_display_as_accepted() {
    let dir = new_dir("refused");
    let registry = dir.join("controllers");
    fs::write(&registry, "controller ALPHA\n").unwrap();
    let mut session = Session::new(&dir, Some(&registry));
    session.cutoff(&[]);
    let mut told = session.cutoff(&[(7, 700, "SIGNOUT 1")]);
    told.extend(session.cutoff(&[]));
    session.cutoff(&[(7, 701, "SIGNIN 1 ALPHA")]);
    session.cutoff(&[(7, 702, "ACTOR 1")]);
    for entry in [(7, 703, "RANGE 0"), (7, 704, "SUA R-9999 ACTIVE")] {
        told.extend(session.cutoff(&[entry]));
        told.extend(session.cutoff(&[]));
    }
    for seq in [700, 703, 704] {
        let states: Vec<u8> = told
            .iter()
            .filter(|it| it.entry_seq == seq)
            .map(|it| it.state)
            .collect();
        assert_eq!(states.last(), Some(&ENTRY_REFUSED), "{seq}: {told:?}");
        assert!(!states.contains(&ENTRY_ACCEPTED), "{seq}: {told:?}");
    }
    session.served.close().unwrap();
    let _ = fs::remove_dir_all(dir);
}

/// A served session with the simulated neighbour, ABC101 a flight the link can name, the link up and
/// ABC101 selected by position 1.
fn with_neighbour(dir: &Path) -> Session {
    link_up(Session::new(dir, None))
}

/// [`with_neighbour`] of the session given.
fn link_up(mut session: Session) -> Session {
    let named = "IDENTITY\tABC101\tKAAA\tKBBB\n";
    let beacon =
        "v1\t1000000000\t1000000000\t10\tFLIGHT\t00000000000000000000000000000001\tABC101\tZAU1\t\
                  FLIGHT\tBEACON\t4123\n";
    let text = long_recording(40).replace(named, &format!("{named}{beacon}"));
    session.feed = batches(&text).into_iter();
    let neighbour =
        crate::operator::neighbour::option("--simulated-neighbour", "KZMP=ZMP,KZDC=ZDC").unwrap();
    let runner = &mut session.served.runner;
    runner.start_neighbour(Some(&neighbour)).unwrap();
    for _ in 0..6 {
        session.cutoff(&[]);
    }
    session.cutoff(&[(7, 700, "ACTOR 1")]);
    session.cutoff(&[(7, 701, "SELECT ABC101")]);
    session
}

/// How many records of the chain at `path` are of an entry to a neighbour.
fn neighbour_records(path: &Path) -> usize {
    let chain = oa_sealed::read(path).unwrap();
    String::from_utf8_lossy(&chain).matches("NBR-V1").count()
}

// Derivation: display 7 hands ABC101 to KZDC with request 150. Its record is on the chain before the cutoff's
// step, so the frame tells the display it is accepted, and the chain has the one record of it.
// REQ: OA-IFC-035
#[test]
fn a_display_hands_a_flight_to_the_neighbour() {
    let dir = new_dir("handoff");
    let mut session = with_neighbour(&dir);
    let results = session.cutoff(&[(7, 702, "NBR KZDC HANDOFF 11")]);
    assert_eq!(state(&results, 702), Some(ENTRY_ACCEPTED), "{results:?}");
    session.served.close().unwrap();
    assert_eq!(neighbour_records(&dir.join(ENTRY_AUDIT_FILE)), 1);
    let _ = fs::remove_dir_all(dir);
}

/// The log `bytes` up to the record of the entry to a neighbour, or with `flushed` to the record that
/// says its audit record is on the chain.
fn cut_at_the_entry(bytes: &[u8], flushed: bool) -> &[u8] {
    let adaptation = crate::runtime::regional_adaptation_sha256(&runtime());
    let mut reader = crate::input_log::StreamReader::new(bytes, &adaptation).unwrap();
    let mut entered = false;
    while let Some((_, input)) = reader.next_record().unwrap() {
        entered |= matches!(input, LogInput::Neighbour(NeighbourInput::Entry(_)));
        if entered && (!flushed || matches!(input, LogInput::ChainFlush { .. })) {
            break;
        }
    }
    &bytes[..usize::try_from(reader.consumed_bytes()).unwrap()]
}

/// What the log at `path` has from the entry to a neighbour on: how often it was entered, how often it was
/// let take effect, and the reasons it was refused with.
fn of_the_entry(path: &Path) -> (usize, usize, Vec<String>) {
    let bytes = oa_sealed::read(path).unwrap();
    let adaptation = crate::runtime::regional_adaptation_sha256(&runtime());
    let mut reader = crate::input_log::StreamReader::new(&bytes[..], &adaptation).unwrap();
    let (mut entered, mut applied, mut refused) = (0, 0, Vec::new());
    while let Some((_, input)) = reader.next_record().unwrap() {
        match input {
            LogInput::Neighbour(NeighbourInput::Entry(_)) => entered += 1,
            LogInput::EntryApply { .. } if entered > 0 => applied += 1,
            LogInput::EntryRefuse { reason, .. } if entered > 0 => refused.push(reason),
            _ => {}
        }
    }
    (entered, applied, refused)
}

// Derivation: the engine dies with a handoff to the neighbour waiting, either before its log says the record
// is on the chain or just after. The standby refuses it in the first case, as a restart does, and in the
// second lets it take effect, which finds the old engine's link gone and refuses it behind its record.
// Either way the log has the entry once, and the chain has it as asked and then as refused.
// REQ: OA-IFC-035, OA-REG-139
#[test]
fn a_standby_makes_no_entry_to_a_neighbour_that_waited_and_records_that() {
    for flushed in [false, true] {
        let dir = new_dir(if flushed {
            "nbr-flushed"
        } else {
            "nbr-waiting"
        });
        let old = dir.join("old");
        fs::create_dir(&old).unwrap();
        let mut session = with_neighbour(&old);
        session.cutoff(&[(7, 702, "NBR KZDC HANDOFF 11")]);
        session.cutoff(&[]);
        session.served.close().unwrap();
        let died = dir.join("died");
        fs::create_dir(&died).unwrap();
        let whole = oa_sealed::read(old.join(LOG_FILE)).unwrap();
        let log = died.join(LOG_FILE);
        fs::write(&log, cut_at_the_entry(&whole, flushed)).unwrap();
        let old_chain = died.join(ENTRY_AUDIT_FILE);
        let chain = oa_sealed::read(old.join(ENTRY_AUDIT_FILE)).unwrap();
        fs::write(&old_chain, chain).unwrap();
        drop(crate::log_lock::hold(&log).unwrap());

        let (heard, feed) = std::sync::mpsc::channel();
        for batch in session.feed.take(3) {
            heard.send(batch).unwrap();
        }
        drop(heard);
        let own = Own {
            feed,
            at: &mut |_| (),
            ordered: &AtomicBool::new(false),
            closed: &AtomicBool::new(false),
            taken: &mut || (),
            shown: &mut |_, _| {
                std::thread::sleep(Duration::from_millis(100));
            },
            old_chain: Some(&old_chain),
            cover: &|| None,
            seat: None,
        };
        let own_dir = dir.join("standby");
        let ended = crate::standby::stand_by(runtime(), &log, &own_dir, Some(own)).unwrap();
        assert!(ended.in_step(), "{}", ended.text());
        let (entered, applied, refused) = of_the_entry(&own_dir.join(LOG_FILE));
        let restarted = "the session restarted before the entry was recorded";
        if flushed {
            assert_eq!((entered, applied, refused), (1, 1, vec![]));
        } else {
            assert_eq!(
                (entered, applied, refused),
                (1, 0, vec![restarted.to_owned()])
            );
        }
        assert_eq!(neighbour_records(&own_dir.join("entry.audit")), 2);
        let _ = fs::remove_dir_all(dir);
    }
}

/// A runtime with hold limits and one sector held, so that a hold and a sector move wait for their records.
fn adapted() -> RegionalRuntime {
    let mut runtime = runtime();
    let limits = oa_hold::Config {
        efc_warn_ns: 600_000_000_000,
        max_efc_ahead_ns: 7_200_000_000_000,
    };
    crate::runtime::regional_enable_holds(&mut runtime, limits).unwrap();
    let config = "sector SECTOR1\nposition POSA\nposition POSB\nassign SECTOR1 POSA\n";
    let sectors = crate::sectors::parse_config(config.as_bytes()).unwrap();
    crate::runtime::regional_enable_sectors(&mut runtime, &sectors).unwrap();
    runtime
}

/// What an engine that died leaves in `died`: the first bytes `log`, the chain `chain` and a free lock.
fn leave(died: &Path, log: &[u8], chain: &[u8]) {
    fs::create_dir(died).unwrap();
    fs::write(died.join(LOG_FILE), log).unwrap();
    fs::write(died.join(ENTRY_AUDIT_FILE), chain).unwrap();
    drop(crate::log_lock::hold(&died.join(LOG_FILE)).unwrap());
}

/// The log `bytes` up to the first flush of the chain behind the request `seq`.
fn cut_before_the_flush(bytes: &[u8], seq: u64) -> &[u8] {
    let adaptation = crate::runtime::regional_adaptation_sha256(&adapted());
    let mut reader = crate::input_log::StreamReader::new(bytes, &adaptation).unwrap();
    let (mut entered, mut end) = (false, reader.consumed_bytes());
    while let Some((_, input)) = reader.next_record().unwrap() {
        match input {
            LogInput::EntryRequest(request) => {
                let request = oa_display_interface::decode_request(&request).unwrap();
                entered |= request.display_seq == seq;
            }
            LogInput::ChainFlush { .. } if entered => break,
            _ => {}
        }
        end = reader.consumed_bytes();
    }
    &bytes[..usize::try_from(end).unwrap()]
}

/// The results in each frame of a standby that goes on from `died` over `cutoffs` of `feed`, with no
/// display that enters. Its log is in `dir/standby`.
fn taken_over(
    dir: &Path,
    died: &Path,
    feed: &mut std::vec::IntoIter<ReceiptBatch>,
) -> Vec<Vec<EntryResult>> {
    // Ten cutoffs behind one sync stop a log: a slow disk has time for one.
    let mut take = |_: &mut Vec<FromDisplay>| std::thread::sleep(Duration::from_millis(150));
    let mut rebuilt = adapted();
    let model = crate::cli::ModelSource::Synthetic;
    let console = Console::new(&mut rebuilt, model, None, &mut take).unwrap();
    let (heard, from_feed) = std::sync::mpsc::channel();
    for batch in feed.take(12) {
        heard.send(batch).unwrap();
    }
    drop(heard);
    let mut shown = Vec::new();
    // All are held, and what each frame shows is read: as when a second has passed.
    crate::standby::test_clock::each_look_takes(Duration::from_secs(1));
    let own = Own {
        feed: from_feed,
        at: &mut |_| (),
        ordered: &AtomicBool::new(false),
        closed: &AtomicBool::new(false),
        taken: &mut || (),
        shown: &mut |runtime, _| {
            shown.push(runtime.presentation_frame().unwrap().entries.clone());
        },
        old_chain: None,
        cover: &|| None,
        seat: None,
    };
    let own_dir = dir.join("standby");
    let followed = stand_by_console(rebuilt, &died.join(LOG_FILE), &own_dir, own, console);
    let followed = followed.unwrap();
    assert!(followed.in_step(), "{}", followed.text());
    shown
}

/// The entries a display makes that wait for their records, each on a table of its own.
const WAITING: [(u64, &str); 4] = [
    (710, "HOLD FIX=KUBBS CRS=270 TURN=R LEG=60S"),
    (711, "SECTORS MOVE SECTOR1 TO POSB"),
    (712, "TRACK SUSPEND"),
    (713, "NBR KZDC HANDOFF 11"),
];

/// A session in `dir/old` whose engine dies with the entries of [`WAITING`] waiting, a list asked for
/// (715) and an entry of another display refused (800). Returns what it left and its feed.
fn died_waiting(dir: &Path) -> (PathBuf, std::vec::IntoIter<ReceiptBatch>) {
    let old = dir.join("old");
    fs::create_dir(&old).unwrap();
    let mut session = link_up(Session::over(adapted(), &old, None));
    session.cutoff(&[]);
    let held = crate::step_io::arm_held_after(&old, "audit-write", 0);
    let chain = oa_sealed::read(old.join(ENTRY_AUDIT_FILE)).unwrap();
    let claim = session.served.runner.console_claim();
    let more = [(7, 715, "HOLDS"), (8, 800, "SELECT ABC102")];
    let entries = WAITING.iter().map(|(seq, line)| (7, *seq, *line));
    for (display, seq, line) in entries.chain(more) {
        let said = entry(display, seq, line, claim);
        session.sent.borrow_mut().push(said);
        session.served.look().unwrap();
    }
    assert_eq!(session.served.runner.waiting_controls.len(), 4);
    held.release();
    session.served.close().unwrap();
    let whole = oa_sealed::read(old.join(LOG_FILE)).unwrap();
    let died = dir.join("died");
    leave(&died, cut_before_the_flush(&whole, 710), &chain);
    (died, session.feed)
}

/// The states and words of `seq` in `results`.
fn told(results: &[EntryResult], seq: u64) -> impl Iterator<Item = (u8, &str)> {
    let of = results.iter().filter(move |it| it.entry_seq == seq);
    of.map(|it| (it.state, it.text.as_str()))
}

/// The answers of the engine before, over the frames of the one that went on: in each of the first ten,
/// none after, the four that waited refused by the restart, the other display's by its own words and the list
/// not at all.
fn check_answers(shown: &[Vec<EntryResult>]) {
    for (at, frame) in shown.iter().enumerate() {
        for (seq, _) in WAITING.iter().copied().chain([(800, "")]) {
            assert_eq!(told(frame, seq).count(), usize::from(at < 10), "{at} {seq}");
        }
        assert_eq!(told(frame, 715).count(), 0, "{at}");
    }
    for (seq, line) in WAITING {
        let (state, text) = told(&shown[9], seq).next().unwrap();
        assert_eq!(state, ENTRY_REFUSED, "{line}: {text}");
        // The console's rows are in capitals.
        let restarted = crate::input_log::entry_pump::RESTARTED.to_ascii_uppercase();
        assert!(text.ends_with(&restarted), "{line}: {text}");
    }
    let other = told(&shown[9], 800).next().unwrap();
    assert_eq!(other, (ENTRY_REFUSED, ANOTHER_ENTERS));
}

// Derivation: a hold, a sector move, a track entry and a handoff to the neighbour wait for their records when
// the engine dies. The standby refuses each, and each frame of its first 10 s says so under the number the
// display gave it, so a display that connects in the sixth second has them and one in the eleventh has not. The
// entry of the other display was refused before the switch and is said again in its words. The list is not
// answered. The new log begins with the old one's records, and no answer is written after them.
// REQ: OA-REG-139, OA-REG-141
#[test]
fn a_standby_answers_for_the_entries_that_waited_when_the_engine_died() {
    let dir = new_dir("answers");
    let (died, mut feed) = died_waiting(&dir);
    let shown = taken_over(&dir, &died, &mut feed);
    assert_eq!(shown.len(), 12);
    check_answers(&shown);

    let records = |path: PathBuf| {
        let bytes = oa_sealed::read(path).unwrap();
        let adaptation = crate::runtime::regional_adaptation_sha256(&adapted());
        let mut reader = crate::input_log::StreamReader::new(&bytes[..], &adaptation).unwrap();
        let mut all = Vec::new();
        while let Some((_, input)) = reader.next_record().unwrap() {
            all.push(input);
        }
        all
    };
    let old = records(died.join(LOG_FILE));
    let new = records(dir.join("standby").join(LOG_FILE));
    assert_eq!(format!("{:?}", &new[..old.len()]), format!("{old:?}"));
    // The new engine writes rows of its own as it goes. None says an old answer again, and it adds no request.
    let again = |it: &LogInput| match it {
        LogInput::EntryRequest(_) => true,
        LogInput::Console(row) => row.contains(ANOTHER_ENTERS),
        _ => false,
    };
    assert!(!new[old.len()..].iter().any(again));
    let _ = fs::remove_dir_all(dir);
}

// Derivation: the same engine's log and chain, restarted from: the frames of the run that goes on from it
// say what a standby's say.
// REQ: OA-REG-139, OA-REG-109
#[test]
fn a_restart_from_the_log_answers_as_a_switch_does() {
    let dir = new_dir("resumed");
    let (died, feed) = died_waiting(&dir);
    let mut rebuilt = adapted();
    let adaptation = crate::runtime::regional_adaptation_sha256(&rebuilt);
    let mut log = FileLog::create(&dir.join("again.log"), adaptation).unwrap();
    log.side_mut().entry_audit_path = Some(dir.join("again.audit"));
    let old_chain = died.join(ENTRY_AUDIT_FILE);
    let (mut log, _) =
        crate::input_log_recover::resume(&died.join(LOG_FILE), Some(&old_chain), log, &mut rebuilt)
            .unwrap();
    let shown: Vec<_> = feed
        .take(12)
        .zip(1..)
        .map(|(batch, at)| {
            let stamp = crate::entry_audit::Stamp {
                wall_ms: at,
                monotonic_ns: at.unsigned_abs(),
            };
            let applied = log.apply(&mut rebuilt, &LogInput::Step { batch, stamp });
            assert!(applied.frame.is_some(), "{:?}", applied.evidence);
            std::thread::sleep(Duration::from_millis(50));
            rebuilt.presentation_frame().unwrap().entries.clone()
        })
        .collect();
    check_answers(&shown);
    let _ = log.finish();
    let _ = fs::remove_dir_all(dir);
}

// Derivation: 15,000 ft is applied after its record, and the engine dies before the frame that would say so.
// The standby's frames say it, accepted, under the display's number.
// REQ: OA-REG-139, OA-REG-141
#[test]
fn an_entry_that_took_effect_unseen_is_answered_as_accepted_by_the_standby() {
    let dir = new_dir("unseen");
    let old = dir.join("old");
    fs::create_dir(&old).unwrap();
    let mut session = Session::over(adapted(), &old, None);
    session.cutoff(&[]);
    session.cutoff(&[(7, 700, "ACTOR 1")]);
    session.cutoff(&[(7, 701, "SELECT ABC101")]);
    session.cutoff(&[(7, 702, "ASSIGNED 15000")]);
    let until = Instant::now() + Duration::from_secs(10);
    while !super::super::loop_tests::nothing_waits(&session.served.runner) {
        assert!(Instant::now() < until, "the disk did not answer");
        session.served.look().unwrap();
        std::thread::sleep(Duration::from_millis(1));
    }
    session.served.close().unwrap();
    let died = dir.join("died");
    let log = oa_sealed::read(old.join(LOG_FILE)).unwrap();
    leave(
        &died,
        &log,
        &oa_sealed::read(old.join(ENTRY_AUDIT_FILE)).unwrap(),
    );
    let shown = taken_over(&dir, &died, &mut session.feed);
    assert_eq!(
        state(&shown[0], 702),
        Some(ENTRY_ACCEPTED),
        "{:?}",
        shown[0]
    );
    let _ = fs::remove_dir_all(dir);
}

// Derivation: the altitude waits for its record when the journal has no room, and the next entry is refused
// under its own number. The altitude's result then comes under the altitude's number, not under the refused
// entry's. A notice of the console, here that the preferences were not saved, is under no entry's number.
// REQ: OA-REG-141
#[test]
fn a_line_of_the_console_is_never_the_answer_to_another_entry() {
    let dir = new_dir("numbers");
    let mut session = Session::new(&dir, None);
    session.cutoff(&[]);
    session.cutoff(&[(7, 700, "ACTOR 1")]);
    session.cutoff(&[(7, 701, "SELECT ABC101")]);
    let results = session.cutoff(&[(7, 702, "ASSIGNED 15000")]);
    assert_eq!(state(&results, 702), Some(ENTRY_RECORDING));
    let peak = session.served.runner.entry_peak;
    session.served.runner.entry_peak.0 = usize::MAX / 2;
    let results = session.cutoff(&[(7, 705, "ASSIGNED 17000")]);
    session.served.runner.entry_peak = peak;
    assert_eq!(state(&results, 705), Some(ENTRY_REFUSED), "{results:?}");
    assert_eq!(state(&results, 702), Some(ENTRY_ACCEPTED), "{results:?}");

    let results = session.cutoff(&[(7, 706, "ACTOR 1")]);
    assert_eq!(state(&results, 706), Some(ENTRY_ACCEPTED));
    let archive = session.served.runner.archive.clone();
    assert!(archive.submit_preferences(dir.clone(), "x".into()));
    let until = Instant::now() + Duration::from_secs(10);
    while archive.prefs_failed().0 == 0 {
        assert!(Instant::now() < until, "the write did not fail");
        std::thread::sleep(Duration::from_millis(1));
    }
    session.served.look().unwrap();
    let results = session.cutoff(&[]);
    // The entry's own result is said again; the notice is not taken for it.
    assert_eq!(state(&results, 706), Some(ENTRY_ACCEPTED), "{results:?}");
    assert_eq!(state(&results, 0), Some(ENTRY_REFUSED), "{results:?}");
    session.served.close().unwrap();
    let _ = fs::remove_dir_all(dir);
}

type Source = crate::sectors::Source;

fn source_of_sector1(runtime: &RegionalRuntime) -> Option<Source> {
    let sector = crate::sectors::parse_name("SECTOR1").unwrap();
    let positions = crate::runtime::regional_positions(runtime);
    positions
        .sectors
        .and_then(|sectors| sectors.source(&sector))
}

/// A switch-over runtime of one sector, its orders from position 2.
fn switching() -> RegionalRuntime {
    let mut runtime = runtime();
    let config = "sector SECTOR1\nposition POSA\nposition POSB\nassign SECTOR1 POSA\n";
    let config = crate::sectors::parse_config(config.as_bytes()).unwrap();
    let config = config.switching_over(2).unwrap();
    crate::runtime::regional_enable_sectors(&mut runtime, &config).unwrap();
    runtime
}

/// Enters `lines` at the console and waits out their records on two cutoffs.
fn told_to(session: &mut Session, lines: &[&str]) {
    for line in lines {
        let runner = &mut session.served.runner;
        // Legacy holds nothing of the sector, so a cutover finds no difference.
        if let Some(sector) = line.strip_prefix("CUTOVER ") {
            runner.state_legacy(sector, Vec::new());
        }
        super::super::log_limit_tests::run_line(runner, line);
    }
    session.cutoff(&[]);
    session.cutoff(&[]);
}

/// Ends the engine `served`, which ran in `dir/old`, and leaves its log and chain in `dir/died`.
fn die(served: Served<'static>, dir: &Path) -> PathBuf {
    // A session whose log stopped says so at its close.
    let _ = served.close();
    let died = dir.join("died");
    let log = oa_sealed::read(dir.join("old").join(LOG_FILE)).unwrap();
    let chain = oa_sealed::read(dir.join("old").join(ENTRY_AUDIT_FILE)).unwrap();
    leave(&died, &log, &chain);
    died
}

/// What each of the first three frames of the standby that takes over from `died` shows: the source
/// of SECTOR1 and the console lines.
fn served_after(
    dir: &Path,
    died: &Path,
    feed: &mut std::vec::IntoIter<ReceiptBatch>,
) -> Vec<(Option<Source>, String)> {
    let mut rebuilt = switching();
    let mut take = |_: &mut Vec<FromDisplay>| std::thread::sleep(Duration::from_millis(150));
    let model = crate::cli::ModelSource::Synthetic;
    let console = Console::new(&mut rebuilt, model, None, &mut take).unwrap();
    let (heard, from_feed) = std::sync::mpsc::channel();
    for batch in feed.take(3) {
        heard.send(batch).unwrap();
    }
    drop(heard);
    let mut served = Vec::new();
    crate::standby::test_clock::each_look_takes(Duration::from_secs(1));
    let own = Own {
        feed: from_feed,
        at: &mut |_| (),
        ordered: &AtomicBool::new(false),
        closed: &AtomicBool::new(false),
        taken: &mut || (),
        shown: &mut |runtime, _| {
            let entries = runtime.presentation_frame().map(|frame| &frame.entries);
            served.push((source_of_sector1(runtime), format!("{entries:?}")));
        },
        old_chain: None,
        cover: &|| None,
        seat: None,
    };
    let standby = dir.join("standby");
    let followed = stand_by_console(rebuilt, &died.join(LOG_FILE), &standby, own, console);
    assert!(followed.unwrap().in_step());
    served
}

// Derivation: the supervisor gives SECTOR1 to this system and the engine then dies. The standby
// that takes over follows the log, so it serves the same source. Were the source not in the log it
// would read LEGACY.
// REQ: OA-MIG-503
#[test]
fn a_standby_that_takes_over_serves_the_same_sources() {
    let dir = new_dir("sources");
    fs::create_dir(dir.join("old")).unwrap();
    let mut session = Session::over(switching(), &dir.join("old"), None);
    session.cutoff(&[]);
    told_to(&mut session, &["ACTOR 2", "CUTOVER SECTOR1"]);
    let runtime = &session.served.runner.runtime;
    assert_eq!(source_of_sector1(runtime), Some(Source::OpenAtca));
    let died = die(session.served, &dir);
    let served = served_after(&dir, &died, &mut session.feed);
    let sources: Vec<_> = served.iter().map(|(source, _)| *source).collect();
    assert_eq!(sources, vec![Some(Source::OpenAtca); 3]);
}

// Derivation: the input log stops with SECTOR1 on this system, the supervisor rolls it back and the
// engine dies. Only the chain has the rollback. The standby gives it again, so it serves LEGACY,
// says so, and its own chain has the order; were the chain not read it would serve OPENATCA while
// legacy works the sector.
// REQ: OA-MIG-503
#[test]
fn a_rollback_that_only_the_chain_holds_is_given_again_at_a_takeover() {
    let dir = new_dir("chain-rollback");
    fs::create_dir(dir.join("old")).unwrap();
    let mut session = Session::over(switching(), &dir.join("old"), None);
    session.cutoff(&[]);
    told_to(&mut session, &["ACTOR 2", "CUTOVER SECTOR1"]);
    let log = session.served.runner.log.as_mut().unwrap();
    log.stop_for_test("the disk did not answer");
    told_to(&mut session, &["ROLLBACK SECTOR1"]);
    let died = die(session.served, &dir);
    let served = served_after(&dir, &died, &mut session.feed);
    let sources: Vec<_> = served.iter().map(|(source, _)| *source).collect();
    assert_eq!(sources, vec![Some(Source::Legacy); 3]);
    let said = "ROLLBACK SECTOR1 APPLIED FROM THE OLD CHAIN";
    assert!(served[0].1.contains(said), "{}", served[0].1);
    let chain = oa_sealed::read(dir.join("standby").join(ENTRY_AUDIT_FILE)).unwrap();
    assert!(String::from_utf8_lossy(&chain).contains("op\trollback"));
}

// Derivation: the other way round. The cutover is given with the log stopped, so the log does not
// hold it: it is not given again, and the standby says that SECTOR1 is on legacy.
// REQ: OA-MIG-503
#[test]
fn a_cutover_that_only_the_chain_holds_is_not_given_at_a_takeover() {
    let dir = new_dir("chain-cutover");
    fs::create_dir(dir.join("old")).unwrap();
    let mut session = Session::over(switching(), &dir.join("old"), None);
    session.cutoff(&[]);
    told_to(&mut session, &["ACTOR 2"]);
    let log = session.served.runner.log.as_mut().unwrap();
    log.stop_for_test("the disk did not answer");
    told_to(&mut session, &["CUTOVER SECTOR1"]);
    let died = die(session.served, &dir);
    let served = served_after(&dir, &died, &mut session.feed);
    let sources: Vec<_> = served.iter().map(|(source, _)| *source).collect();
    assert_eq!(sources, vec![Some(Source::Legacy); 3]);
    let said = "CUTOVER SECTOR1 NOT APPLIED; ON LEGACY";
    assert!(served[0].1.contains(said), "{}", served[0].1);
}

// Derivation: a session with SECTOR1 on this system is restarted from its log. Before its first
// frame the supervisor rolls it back. Were ACTOR or the rollback held for a frame, both would be
// refused and the source would read OPENATCA.
// REQ: OA-MIG-503
#[test]
fn a_rollback_is_taken_before_the_first_frame_of_a_restarted_session() {
    let dir = new_dir("early-rollback");
    fs::create_dir(dir.join("old")).unwrap();
    let mut session = Session::over(switching(), &dir.join("old"), None);
    session.cutoff(&[]);
    told_to(&mut session, &["ACTOR 2", "CUTOVER SECTOR1"]);
    let died = die(session.served, &dir);

    let mut rebuilt = switching();
    let mut take = |_: &mut Vec<FromDisplay>| {};
    let model = crate::cli::ModelSource::Synthetic;
    let console = Console::new(&mut rebuilt, model, None, &mut take).unwrap();
    let own = dir.join("again");
    fs::create_dir(&own).unwrap();
    let adaptation = crate::runtime::regional_adaptation_sha256(&rebuilt);
    let mut log = FileLog::create(&own.join(LOG_FILE), adaptation).unwrap();
    log.side_mut().entry_audit_path = Some(own.join(ENTRY_AUDIT_FILE));
    let old_chain = died.join(ENTRY_AUDIT_FILE);
    let (log, resumed) =
        crate::input_log_recover::resume(&died.join(LOG_FILE), Some(&old_chain), log, &mut rebuilt)
            .unwrap();
    let mut served = console.go_on(rebuilt, log, &own, resumed.console).unwrap();
    assert!(served.runner.current_frame.is_none());
    for line in ["ACTOR 2", "ROLLBACK SECTOR1"] {
        super::super::log_limit_tests::run_line(&mut served.runner, line);
    }
    assert_eq!(
        source_of_sector1(&served.runner.runtime),
        Some(Source::Legacy)
    );
}

// Derivation: the frame of a switch-over says that it is one, names the source of each sector and
// states in a required status those of this scope that are on legacy: SECTOR1 at the start, none
// once it is cut over. A session with no switch-over writes neither record nor status.
// REQ: OA-MIG-504
#[test]
fn a_switch_over_frame_states_each_sectors_source() {
    use oa_display_interface as dif;
    let said = |runtime: &RegionalRuntime| {
        let frame = runtime.presentation_frame().unwrap();
        let switch = frame.overlays.iter();
        let switch = switch.filter(|o| o.kind == dif::OVERLAY_SWITCHOVER).count();
        let sectors = frame.overlays.iter();
        let sectors = sectors.filter(|o| o.kind == dif::OVERLAY_SECTOR);
        let status = frame
            .statuses
            .iter()
            .find(|s| s.kind == dif::STATUS_SOURCE)
            .map(|s| (s.flags, s.msg, s.text.as_str().to_owned()));
        (switch, sectors.map(|o| o.state).collect::<Vec<_>>(), status)
    };
    let dir = new_dir("frame-sources");
    let mut session = Session::over(switching(), &dir, None);
    session.cutoff(&[]);
    let on_legacy = "ON LEGACY - DO NOT WORK: SECTOR1".to_owned();
    let status = Some((dif::FLAG_REQUIRED, 926, on_legacy));
    let runtime = &session.served.runner.runtime;
    assert_eq!(said(runtime), (1, vec![dif::SOURCE_LEGACY], status));
    told_to(&mut session, &["ACTOR 2", "CUTOVER SECTOR1"]);
    let runtime = &session.served.runner.runtime;
    assert_eq!(said(runtime), (1, vec![dif::SOURCE_OPENATCA], None));
    let _ = session.served.close();

    let plain = dir.join("plain");
    fs::create_dir(&plain).unwrap();
    let mut session = Session::over(adapted(), &plain, None);
    session.cutoff(&[]);
    let (switch, sectors, status) = said(&session.served.runner.runtime);
    assert!(sectors.iter().all(|state| *state == 0));
    assert_eq!((switch, status), (0, None));
    let _ = fs::remove_dir_all(dir);
}
