#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;

const SECOND: u64 = 1_000 * MS;

/// A display of two engines that both said their standing at 0.
fn two_engines(first: (u64, bool), second: (u64, bool)) -> Choice {
    let mut choice = Choice::new(2, 0);
    choice.up(0);
    choice.up(1);
    choice.standing(0, first.0, first.1, 0);
    choice.standing(1, second.0, second.1, 0);
    choice
}

fn beat(choice: &mut Choice, i: usize, now: u64) -> u64 {
    choice.beat(i, now).unwrap().0
}

// REQ: OA-DIF-065
#[test]
fn a_counter_is_good_for_two_seconds_and_one_never_sent_for_none() {
    let mut choice = two_engines((1, true), (1, false));
    let counter = beat(&mut choice, 0, 5 * SECOND);
    let at = |ms| 5 * SECOND + ms * MS;
    assert_eq!(choice.frame(0, 1, Some(counter), at(1_999)), Ok(()));
    assert_eq!(
        choice.frame(0, 1, Some(counter), at(2_001)),
        Err(Not::Counter)
    );
    for never in [0, counter + 1] {
        assert_eq!(choice.frame(0, 1, Some(never), at(1)), Err(Not::Counter));
    }
    // A counter of the other engine's beats is not one of this engine's.
    let other = beat(&mut choice, 1, at(0));
    assert_eq!(choice.frame(0, 1, Some(other), at(1)), Err(Not::Counter));
    // Nor is one of a connection that has ended.
    choice.down(0, at(1));
    choice.up(0);
    assert_eq!(choice.frame(0, 1, Some(counter), at(2)), Err(Not::Counter));
}

// REQ: OA-DIF-065
#[test]
fn two_that_serve_in_one_term_are_stated_until_one_steps_back() {
    type Step = fn(&mut Choice);
    let steps: [(Step, u64); 3] = [
        (|c| c.standing(1, 3, false, SECOND), SECOND),
        (|c| c.standing(1, 4, true, SECOND), SECOND),
        (|c| c.down(1, SECOND), SECOND + GONE_NS),
    ];
    for (n, (step, ended)) in steps.into_iter().enumerate() {
        let mut choice = two_engines((3, true), (3, true));
        let first = beat(&mut choice, 0, 0);
        let second = beat(&mut choice, 1, 0);
        assert_eq!(choice.frame(0, 3, Some(first), 1), Ok(()));
        assert_eq!(choice.frame(1, 3, Some(second), 2), Err(Not::Other));
        assert!(choice.two(3));
        assert_eq!(choice.entries(3), None);
        step(&mut choice);
        assert_eq!(choice.two(ended - 1), n == 2, "step {n}");
        assert!(!choice.two(ended), "step {n}");
        // With the other in a higher term the kept one is not the one to enter at.
        assert_eq!(choice.entries(ended), (n != 1).then_some(0), "step {n}");
    }
}

// REQ: OA-DIF-065
#[test]
fn a_display_just_started_waits_a_second_or_for_both_to_say_their_standing() {
    let mut choice = Choice::new(2, 0);
    choice.up(0);
    choice.standing(0, 1, true, 0);
    assert_eq!(choice.frame(0, 1, None, START_NS - 1), Err(Not::Start));
    assert_eq!(choice.frame(0, 1, None, START_NS), Ok(()));
    let mut choice = two_engines((1, true), (1, false));
    assert_eq!(choice.frame(0, 1, None, 1), Ok(()));
    let mut alone = Choice::new(1, 0);
    alone.up(0);
    alone.standing(0, 0, true, 0);
    assert_eq!(alone.frame(0, 0, None, 0), Ok(()));
}

// Derivation: 1,000,000,000 s after 1970 was 01:46:40 of a day. An order's generation is twice its time
// plus the engine's bit, over the 24 bits that count within it. Before any order there is nothing to state.
// REQ: OA-DIF-065
#[test]
fn an_order_is_stated_with_its_time_and_a_switch_states_nothing() {
    for bit in [0, 1] {
        let term = (2_000_000_000 + bit) << 24 | 1;
        let said = "SERVED BY ORDER 01:46:40Z: CHECK ENTRIES MADE BEFORE IT";
        assert_eq!(served_by_order(term), said);
        assert_eq!(served_by_order(term + 1), said);
    }
    assert_eq!(served_by_order((1 << 24) - 1), "");
}

fn draw(seed: &mut u64, below: u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed % below
}

/// What a test knows of one engine, apart from the choice.
#[derive(Default)]
struct Told {
    up: bool,
    standing: Option<(u64, bool)>,
    sent: Vec<(u64, u64)>,
}

// Derivation: whatever comes in whatever order, what the display takes is of the highest term it was ever
// told and no older than 2 s, and where its entries go is one engine that alone serves in that term.
// REQ: OA-DIF-065
#[test]
fn in_20_000_orders_of_what_comes_no_old_frame_is_taken_and_no_entry_goes_to_two() {
    let (mut taken, mut two) = (0u32, 0u32);
    for start in 1..=20_000u64 {
        let mut seed = start.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut choice = Choice::new(2, 0);
        let mut told: [Told; 2] = Default::default();
        let (mut now, mut highest) = (0u64, 0u64);
        for _ in 0..80 {
            now += draw(&mut seed, 700) * MS;
            let i = usize::from(draw(&mut seed, 2) == 1);
            let engine = &mut told[i];
            let term = highest.max(1) + draw(&mut seed, 8) / 7 - draw(&mut seed, 6) / 5;
            match draw(&mut seed, 10) {
                0 => {
                    choice.up(i);
                    *engine = Told {
                        up: true,
                        ..Told::default()
                    };
                }
                1 => {
                    choice.down(i, now);
                    *engine = Told::default();
                }
                2 | 3 => {
                    if engine.up {
                        let serves = draw(&mut seed, 4) != 0;
                        choice.standing(i, term, serves, now);
                        engine.standing = Some((term, serves));
                        highest = highest.max(term);
                    }
                }
                4 | 5 => {
                    if let Some((counter, heard)) = choice.beat(i, now) {
                        assert_eq!(heard, highest, "seed {start}");
                        engine.sent.push((counter, now));
                    }
                }
                _ => {
                    let back = usize::try_from(draw(&mut seed, 6)).unwrap();
                    let counter = engine.sent.iter().rev().nth(back).map_or(0, |beat| beat.0);
                    highest = highest.max(term);
                    if choice.frame(i, term, Some(counter), now).is_ok() {
                        taken += 1;
                        assert_eq!(term, highest, "seed {start}");
                        let sent = engine.sent.iter().find(|beat| beat.0 == counter);
                        assert!(now - sent.unwrap().1 <= OPEN_NS, "seed {start}");
                    }
                }
            }
            let entries = choice.entries(now);
            let serving = |t: &Told| t.up && t.standing == Some((highest, true));
            if serving(&told[0]) && serving(&told[1]) {
                two += 1;
                assert_eq!(entries, None, "seed {start}");
            }
            if let Some(to) = entries {
                assert!(serving(&told[to]), "seed {start}");
                assert_eq!(choice.kept(), Some(to));
            }
        }
    }
    assert!(taken > 1_000 && two > 1_000, "{taken} taken, {two} two");
}
