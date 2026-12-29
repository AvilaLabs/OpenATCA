//! Two machines and a disk that sticks on the one that serves (row w5-04): no sync of its log returns, and
//! no order is given.

use super::*;

// Derivation: the disk of the machine that serves sticks, and at once a controller enters a command at the
// display, which holds the frames. The engine gives its right up, the other serves, and the display goes over
// by itself. The longest time without a frame on the screen is under 5 s, a command it shows accepted is on
// the machine that took over, and no two engines served.
// REQ: OA-REG-157
#[test]
fn seat_supervisors_a_command_entered_on_a_stuck_disk() {
    let _one_at_a_time = alone();
    let mut two = Two::begun("stuck");
    let screen = Screen::on(&two);
    within("the screen shows frames", BACK, || screen.taken().len() > 2);
    let hang = two.dir.join("hang1");
    std::fs::write(&hang, "disk").unwrap();
    // The engine takes the file as it sticks its disk.
    within("the disk sticks", BACK, || !hang.exists());
    let command = parse_request("SIGNIN 1 C000", 1, 0, [0; 8]).unwrap();
    let mut bytes = Vec::new();
    dif::encode_request(&command, &mut bytes).unwrap();
    let before = screen.taken().len();
    screen.seen.lock().unwrap().entry = Some(bytes);
    within("the other serves", BACK, || !two.frames(2).is_empty());
    std::thread::sleep(Duration::from_secs(10));

    let taken = screen.taken();
    let after = &taken[before.saturating_sub(1)..];
    let gaps = after.windows(2).map(|pair| pair[1].1 - pair[0].1);
    let longest = gaps.max().unwrap();
    let new: Vec<u64> = two.frames(2).iter().map(|frame| frame.0).collect();
    let of_the_other = after.iter().filter(|frame| new.contains(&frame.0)).count();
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
