//! Two machines and a disk that sticks on the one that serves (row w5-04): no sync of its log returns.

use super::*;

/// A pair called `name` with a display on both, at the moment the disk of machine 1 has stuck.
fn stuck(name: &str) -> (Two, Screen) {
    let two = Two::begun(name);
    let screen = Screen::on(&two);
    within("the screen shows frames", BACK, || screen.taken().len() > 2);
    let hang = two.dir.join("hang1");
    std::fs::write(&hang, "disk").unwrap();
    // The engine takes the file as it sticks its disk.
    within("the disk sticks", BACK, || !hang.exists());
    (two, screen)
}

/// The longest time between two frames of the screen, in ms, from the one it showed last when it had
/// taken `before`.
fn longest_gap(screen: &Screen, before: usize) -> i64 {
    let taken = screen.taken();
    let after = &taken[before.saturating_sub(1)..];
    after.windows(2).map(|p| p[1].1 - p[0].1).max().unwrap()
}

// Derivation: the disk of the machine that serves sticks, and at once a controller enters a command at the
// display, which holds the frames. The engine gives its right up, the other serves, and the display goes over
// by itself. The longest time without a frame on the screen is under 5 s, a command it shows accepted is on
// the machine that took over, and no two engines served.
// REQ: OA-REG-157
#[test]
fn seat_supervisors_a_command_entered_on_a_stuck_disk() {
    let _one_at_a_time = alone();
    let (mut two, screen) = stuck("stuck");
    let command = parse_request("SIGNIN 1 C000", 1, 0, [0; 8]).unwrap();
    let mut bytes = Vec::new();
    dif::encode_request(&command, &mut bytes).unwrap();
    let before = screen.taken().len();
    screen.seen.lock().unwrap().entry = Some(bytes);
    within("the other serves", BACK, || !two.frames(2).is_empty());
    std::thread::sleep(Duration::from_secs(10));

    let longest = longest_gap(&screen, before);
    let new: Vec<u64> = two.frames(2).iter().map(|frame| frame.0).collect();
    let taken = screen.taken();
    let of_the_other = taken.iter().filter(|frame| new.contains(&frame.0)).count();
    let results = screen.seen.lock().unwrap().results.clone();
    let accepted = results.contains(&(1, dif::ENTRY_ACCEPTED));
    say(format!(
        "stuck disk: the longest time without a frame on the screen {longest} ms; {of_the_other} frames of \
         machine 2 shown; the command shown accepted: {accepted}"
    ));
    for machine in [1, 2] {
        let lines = two.node(machine).lines();
        let of = lines
            .iter()
            .filter(|l| !l.contains("\tframe\t") && !l.contains("\tfollows\t"));
        of.for_each(|line| say(format!("machine {machine}: {line}")));
    }
    assert!(longest < 5_000, "{longest}");
    assert!(of_the_other > 0, "the screen did not go over");
    let given_up = two.node(1).lines();
    assert!(given_up.iter().any(|l| l.contains("DISK STUCK")));
    assert!(!given_up.iter().any(|l| l.contains("NO YES")));
    if accepted {
        let lacked = lacks(&two.life(2), &["C000".to_owned()]);
        assert!(
            lacked.is_empty(),
            "shown accepted and not on machine 2: {lacked:?}"
        );
    }
    screen.in_order();
    two.never_two();
}

// Derivation: the disk sticks, and an operator orders the switch when the call on it has run over a second
// and under the 1.75 s after which the engine goes by itself. The order is carried out by giving the right up:
// the other serves, the screen is without a frame under 5 s, and no two engines served.
// REQ: OA-REG-157
#[test]
fn seat_supervisors_a_switch_ordered_from_a_stuck_disk() {
    let _one_at_a_time = alone();
    let (mut two, screen) = stuck("stuck-order");
    // The call began within a second of the disk sticking, at the next cutoff.
    std::thread::sleep(Duration::from_millis(2_200));
    let before = screen.taken().len();
    two.node(1).tell("switch");
    within("the other serves", BACK, || !two.frames(2).is_empty());
    std::thread::sleep(Duration::from_secs(5));

    let longest = longest_gap(&screen, before);
    say(format!(
        "stuck disk, ordered: the longest time without a frame on the screen {longest} ms"
    ));
    let lines = two.node(1).lines();
    assert!(
        lines.iter().any(|l| l.contains("SWITCH, DISK STUCK")),
        "not by the order: {lines:#?}"
    );
    assert!(longest < 5_000, "{longest}");
    screen.in_order();
    two.never_two();
}

/// Sticks the whole disk of machine 1: the syncs of its log, or every file call of it, and the making of the
/// files its seat writes, its record and its trial write. Each is made by name (the record beside itself
/// first), and a pipe of that name, which nobody reads, holds the call that makes the file.
fn stick_whole(two: &Two, every_call: bool) {
    let seat = two.dir.join("s1");
    // A trial write of before is there.
    let _ = std::fs::remove_file(seat.join("disk"));
    let made = Command::new("mkfifo")
        .args([seat.join("record.part"), seat.join("disk")])
        .status();
    assert!(made.unwrap().success());
    let hang = two.dir.join("hang1");
    std::fs::write(&hang, if every_call { "every" } else { "disk" }).unwrap();
    within("the disk sticks", BACK, || !hang.exists());
}

/// The whole disk of machine 1 sticks, its log and the folder of its seat: the syncs of the log do not
/// return, or with `every_call` no file call of the log does, and the seat's next write of its record does
/// not return from making the file. A controller enters a command then, when `command` says so.
fn whole_disk(name: &str, every_call: bool, command: bool, copy_quiet: bool) {
    let _one_at_a_time = alone();
    let mut two = Two::begun(name);
    let screen = Screen::on(&two);
    within("the screen shows frames", BACK, || screen.taken().len() > 2);
    let before = screen.taken().len();
    stick_whole(&two, every_call);
    if copy_quiet {
        two.logs.cut(true);
    }
    if command {
        let command = parse_request("SIGNIN 1 C000", 1, 0, [0; 8]).unwrap();
        let mut bytes = Vec::new();
        dif::encode_request(&command, &mut bytes).unwrap();
        screen.seen.lock().unwrap().entry = Some(bytes);
    }
    std::thread::sleep(Duration::from_secs(20));

    // To now as well: the frames may have stopped for good.
    let since_last = wall_ms() - screen.taken().last().unwrap().1;
    let longest = longest_gap(&screen, before).max(since_last);
    let new: Vec<u64> = two.frames(2).iter().map(|frame| frame.0).collect();
    let taken = screen.taken();
    let of_the_other = taken.iter().filter(|frame| new.contains(&frame.0)).count();
    let results = screen.seen.lock().unwrap().results.clone();
    let accepted = results.contains(&(1, dif::ENTRY_ACCEPTED));
    let seats_yes = !two.record_says(1, "engine 1");
    let witness = std::fs::read_to_string(two.dir.join("w").join("record")).unwrap();
    say(format!(
        "{name}: the longest time without a frame on the screen {longest} ms; {of_the_other} frames of \
         machine 2 shown; the command shown accepted: {accepted}; a yes of engine 1 on its disk: \
         {seats_yes}; the witness's record: {}",
        witness.replace('\n', " ")
    ));
    for machine in [1, 2] {
        let lines = two.node(machine).lines();
        let of = lines
            .iter()
            .filter(|l| !l.contains("\tframe\t") && !l.contains("\tfollows\t"));
        of.for_each(|line| say(format!("machine {machine}: {line}")));
    }
    assert!(longest < 5_000, "{longest}");
    assert!(of_the_other > 0, "the screen did not go over");
    if accepted {
        let lacked = lacks(&two.life(2), &["C000".to_owned()]);
        assert!(
            lacked.is_empty(),
            "shown accepted and not on machine 2: {lacked:?}"
        );
    }
    screen.in_order();
    two.never_two();
}

// Derivation: a machine has one disk, so what stops its log stops its seat's folder. The other engine
// serves and the screen is without a frame under 5 s, by the witness's yes, and no two engines served.
// REQ: OA-REG-157
#[test]
fn seat_supervisors_the_whole_disk_stuck() {
    whole_disk("whole", false, false, false);
}

// Derivation: the same with a command entered at once, which holds the frames.
// REQ: OA-REG-157
#[test]
fn seat_supervisors_the_whole_disk_stuck_with_a_command() {
    whole_disk("whole-command", false, true, false);
}

// Derivation: the same where the disk holds every file call, making and opening a file too.
// REQ: OA-REG-157
#[test]
fn seat_supervisors_the_whole_disk_holding_every_call() {
    whole_disk("whole-every", true, false, false);
}

// Derivation: every file call held, and a command entered at once.
// REQ: OA-REG-157
#[test]
fn seat_supervisors_the_whole_disk_holding_every_call_with_a_command() {
    whole_disk("whole-every-command", true, true, false);
}

// Derivation: the program that sends the log reads and writes the same disk, so on a machine with one disk the
// copy goes quiet as the disk sticks. The other engine still serves, under 5 s, and no two engines served.
// REQ: OA-REG-157
#[test]
fn seat_supervisors_the_whole_disk_stuck_and_the_copy_quiet_with_it() {
    whole_disk("whole-quiet", false, false, true);
}

// Derivation: two faults. The witness has been lost for a while when the whole disk of the machine that
// serves sticks. Its engine is ALONE by then and stays: it goes on serving, with no write of its seat.
// REQ: OA-REG-157
#[test]
fn seat_supervisors_the_whole_disk_stuck_with_the_witness_lost() {
    let _one_at_a_time = alone();
    let two = Two::begun("whole-no-witness");
    let screen = Screen::on(&two);
    within("the screen shows frames", BACK, || screen.taken().len() > 2);
    two.witness.iter().for_each(|link| link.cut(true));
    std::thread::sleep(Duration::from_secs(3));
    let before = screen.taken().len();
    stick_whole(&two, false);
    std::thread::sleep(Duration::from_secs(15));

    let since_last = wall_ms() - screen.taken().last().unwrap().1;
    let longest = longest_gap(&screen, before).max(since_last);
    say(format!(
        "stuck disk, witness lost: the longest time without a frame on the screen {longest} ms"
    ));
    let lines = two.nodes[0].as_ref().unwrap().lines();
    assert!(longest < 5_000, "{longest}");
    assert!(
        lines.iter().any(|l| l.contains("goes on without its log")),
        "it did not stay: {lines:#?}"
    );
    assert!(two.frames(2).is_empty());
    screen.in_order();
    two.never_two();
}

// Derivation: the standby's machine is lost whole. The engine that serves has ALONE on its record after the
// silence that counts, and a write of its own that shows its disk takes: within 5 s. The times are printed,
// for what that write costs.
// REQ: OA-REG-157
#[test]
fn seat_supervisors_a_lost_standby_leaves_the_other_alone_within_seconds() {
    let _one_at_a_time = alone();
    let mut two = Two::begun("lost-standby");
    let mut took = Vec::new();
    for _ in 0..5 {
        assert_eq!(two.pair(), 1);
        let lost = wall_ms();
        two.node(2).lose();
        within("ALONE", BACK, || two.record_says(1, "alone 1"));
        took.push(wall_ms() - lost);
        two.nodes[1] = None;
        two.started_again(2);
        two.start(2, false);
    }
    took.sort_unstable();
    say(format!("a lost standby: ALONE written after {took:?} ms"));
    assert!(took[4] < 5_000, "{took:?}");
    two.never_two();
}
