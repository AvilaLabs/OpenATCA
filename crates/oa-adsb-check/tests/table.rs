//! The table: M of N, the window, recovery, staleness, a full table, replacement and ordering.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use oa_adsb_check::*;

/// One result for `addr` at `time`: the plot is on the aircraft (`good`) or 5 km out in range.
fn obs<const N: usize>(
    t: &mut CheckTable<N>,
    addr: u32,
    time: u64,
    good: bool,
    c: &Config,
) -> Result<Residual, Refusal> {
    let rep = Report {
        address: addr,
        time_ns: time,
        ..report_north()
    };
    let plot = Plot {
        time_ns: time,
        range_m: if good {
            NORTH_RANGE
        } else {
            NORTH_RANGE + 5000.0
        },
        ..plot_north()
    };
    t.observe(&rep, &plot, c)
}

fn expect_states(s: &str) -> Vec<State> {
    s.chars()
        .map(|c| match c {
            'U' => State::Unchecked,
            'A' => State::Agrees,
            'S' => State::Suspect,
            'T' => State::Stale,
            _ => panic!("bad state letter"),
        })
        .collect()
}

/// The state after each result of `seq` ('G' agrees, 'B' is outside the bound), one second apart.
fn run_seq(seq: &str, c: &Config) -> Vec<State> {
    let mut t = CheckTable::<4>::new();
    let mut out = Vec::new();
    for (k, ch) in seq.chars().enumerate() {
        let time = T0 + (k as u64) * SEC;
        obs(&mut t, 7, time, ch == 'G', c).unwrap();
        out.push(t.state(7, time, c).unwrap());
    }
    out
}

fn cfg(window: u8, bad_needed: u8) -> Config {
    Config {
        window,
        bad_needed,
        ..config()
    }
}

fn addresses<const N: usize>(t: &CheckTable<N>) -> Vec<u32> {
    t.list(T0, &config())
        .entries()
        .iter()
        .map(|e| e.address)
        .collect()
}

#[test]
fn the_good_and_bad_plots_are_what_they_say() {
    let mut t = CheckTable::<2>::new();
    assert!(obs(&mut t, 1, T0, true, &config()).unwrap().inside());
    let bad = obs(&mut t, 1, T0, false, &config()).unwrap();
    assert!(!bad.range_inside && bad.azimuth_inside);
}

#[test]
fn m_of_n_at_one_below_m_at_m_and_above() {
    let c = config(); // 3 of 5
    assert_eq!(run_seq("BB", &c), expect_states("AA"));
    assert_eq!(run_seq("BBB", &c), expect_states("AAS"));
    assert_eq!(run_seq("BBBB", &c), expect_states("AASS"));
    assert_eq!(run_seq("GGGGGG", &c), expect_states("AAAAAA"));
}

#[test]
fn the_window_slides_over_results_that_are_not_consecutive() {
    let c = config();
    assert_eq!(run_seq("GBGBGBG", &c), expect_states("AAAAASA"));
}

#[test]
fn recovery_from_suspect_needs_the_bad_results_to_leave_the_window() {
    let c = config();
    assert_eq!(run_seq("BBBGGG", &c), expect_states("AASSSA"));
    // And a second fault after recovery makes it suspect again.
    assert_eq!(run_seq("BBBGGGBBB", &c), expect_states("AASSSAAAS"));
}

#[test]
fn a_window_of_sixteen_forgets_the_seventeenth_oldest_result() {
    let c = cfg(16, 1);
    let mut seq = String::from("B");
    seq.push_str(&"G".repeat(15));
    let states = run_seq(&seq, &c);
    assert_eq!(states.len(), 16);
    assert_eq!(states[0], State::Suspect);
    assert_eq!(states[14], State::Suspect);
    assert_eq!(states[15], State::Suspect); // the bad result is the oldest of the 16
    seq.push('G');
    assert_eq!(run_seq(&seq, &c)[16], State::Agrees); // and now it has left
}

#[test]
fn sixteen_of_sixteen() {
    let c = cfg(16, 16);
    assert_eq!(*run_seq(&"B".repeat(15), &c).last().unwrap(), State::Agrees);
    assert_eq!(
        *run_seq(&"B".repeat(16), &c).last().unwrap(),
        State::Suspect
    );
    let seq = format!("G{}", "B".repeat(16));
    assert_eq!(*run_seq(&seq, &c).last().unwrap(), State::Suspect);
    let seq = format!("{}G{}", "B".repeat(8), "B".repeat(8));
    assert_eq!(*run_seq(&seq, &c).last().unwrap(), State::Agrees);
}

#[test]
fn a_window_of_one() {
    let c = cfg(1, 1);
    assert_eq!(run_seq("BGBBG", &c), expect_states("SASSA"));
}

#[test]
fn the_listing_carries_the_counts_of_the_window() {
    let c = config();
    let mut t = CheckTable::<4>::new();
    for (k, ch) in "BBBGGG".chars().enumerate() {
        obs(&mut t, 7, T0 + (k as u64) * SEC, ch == 'G', &c).unwrap();
    }
    let now = T0 + 5 * SEC;
    let l = t.list(now, &c);
    let e = l.entries();
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].address, 7);
    assert_eq!(e[0].state, State::Agrees);
    assert_eq!(e[0].outside_in_window, 2);
    assert_eq!(e[0].results_in_window, 5);
    assert_eq!(e[0].last_ns, T0 + 5 * SEC);
    assert_eq!(t.counts().accepted, 6);
    // Fewer results than the window: all of them count.
    let mut t = CheckTable::<4>::new();
    obs(&mut t, 7, T0, false, &c).unwrap();
    obs(&mut t, 7, T0, true, &c).unwrap();
    let e = t.list(T0, &c).entries()[0];
    assert_eq!((e.outside_in_window, e.results_in_window), (1, 2));
    // A narrower window than the one used so far counts only the newest results.
    let narrow = cfg(1, 1);
    let e = t.list(T0, &narrow).entries()[0];
    assert_eq!((e.outside_in_window, e.results_in_window), (0, 1));
}

#[test]
fn registered_means_unchecked_until_a_result_arrives() {
    let c = config();
    let mut t = CheckTable::<4>::new();
    assert!(t.register(5, T0, &c).is_ok());
    assert_eq!(t.state(5, T0, &c), Some(State::Unchecked));
    let e = t.list(T0, &c).entries()[0];
    assert_eq!(
        (e.results_in_window, e.outside_in_window, e.last_ns),
        (0, 0, T0)
    );
    // Registering again changes nothing.
    assert!(t.register(5, T0 + 30 * SEC, &c).is_ok());
    assert_eq!(t.list(T0, &c).entries()[0].last_ns, T0);
    assert_eq!(t.len(), 1);
    // A refused pair leaves it unchecked.
    let rep = Report {
        address: 5,
        radius_95_m: None,
        ..report_north()
    };
    assert_eq!(
        t.observe(&rep, &plot_north(), &c),
        Err(Refusal::RadiusMissing)
    );
    assert_eq!(t.state(5, T0, &c), Some(State::Unchecked));
    // A result makes it checked.
    obs(&mut t, 5, T0 + 10 * SEC, true, &c).unwrap();
    assert_eq!(t.state(5, T0 + 10 * SEC, &c), Some(State::Agrees));
}

#[test]
fn register_refuses_and_counts() {
    let c = config();
    let mut t = CheckTable::<4>::new();
    assert_eq!(
        t.register(MAX_ADDRESS + 1, T0, &c),
        Err(Refusal::AddressOutOfRange)
    );
    assert!(t.register(MAX_ADDRESS, T0, &c).is_ok());
    let bad = cfg(0, 0);
    assert_eq!(
        t.register(MAX_ADDRESS + 1, T0, &bad),
        Err(Refusal::ConfigWindowOutOfRange)
    );
    assert_eq!(t.counts().count(Refusal::AddressOutOfRange), 1);
    assert_eq!(t.counts().count(Refusal::ConfigWindowOutOfRange), 1);
    assert_eq!(t.len(), 1);
    assert_eq!(t.counts().accepted, 0);
}

#[test]
fn stale_from_the_first_nanosecond_past_the_limit() {
    let c = config(); // stale after 60 s
    let mut t = CheckTable::<4>::new();
    obs(&mut t, 7, T0, true, &c).unwrap();
    assert_eq!(t.state(7, T0 + 60 * SEC, &c), Some(State::Agrees));
    assert_eq!(t.state(7, T0 + 60 * SEC + 1, &c), Some(State::Stale));
    // A time before the last result is not stale.
    assert_eq!(t.state(7, T0 - 1, &c), Some(State::Agrees));
    assert_eq!(t.state(8, T0, &c), None);
    // An unchecked aircraft goes stale the same way.
    t.register(9, T0, &c).unwrap();
    assert_eq!(t.state(9, T0 + 60 * SEC, &c), Some(State::Unchecked));
    assert_eq!(t.state(9, T0 + 60 * SEC + 1, &c), Some(State::Stale));
    // A new result ends it.
    obs(&mut t, 7, T0 + 100 * SEC, true, &c).unwrap();
    assert_eq!(t.state(7, T0 + 100 * SEC, &c), Some(State::Agrees));
}

#[test]
fn a_stale_suspect_reads_stale_and_is_still_held() {
    let c = config();
    let mut t = CheckTable::<4>::new();
    for _ in 0..3 {
        obs(&mut t, 7, T0, false, &c).unwrap();
    }
    assert_eq!(t.state(7, T0, &c), Some(State::Suspect));
    assert_eq!(t.state(7, T0 + 61 * SEC, &c), Some(State::Stale));
    assert_eq!(t.len(), 1);
}

#[test]
fn an_older_plot_does_not_move_the_last_time_back() {
    let c = config();
    let mut t = CheckTable::<4>::new();
    obs(&mut t, 7, T0 + 10 * SEC, true, &c).unwrap();
    obs(&mut t, 7, T0 + 5 * SEC, true, &c).unwrap();
    assert_eq!(t.list(T0, &c).entries()[0].last_ns, T0 + 10 * SEC);
    obs(&mut t, 7, T0 + 12 * SEC, true, &c).unwrap();
    assert_eq!(t.list(T0, &c).entries()[0].last_ns, T0 + 12 * SEC);
}

#[test]
fn a_full_table_refuses_a_new_address_and_counts_it() {
    let c = config();
    let mut t = CheckTable::<3>::new();
    for a in [30, 10, 20] {
        obs(&mut t, a, T0, true, &c).unwrap();
    }
    let before = t.list(T0, &c);
    // At the stale limit exactly, nothing may be replaced.
    let now = T0 + 60 * SEC;
    assert_eq!(obs(&mut t, 5, now, true, &c), Err(Refusal::TableFull));
    assert_eq!(t.counts().count(Refusal::TableFull), 1);
    assert_eq!(t.counts().accepted, 3);
    assert_eq!(t.list(T0, &c), before);
    // Known addresses still work in a full table.
    assert!(obs(&mut t, 20, now, true, &c).is_ok());
    assert_eq!(t.counts().accepted, 4);
    // A table of no entries refuses everything.
    let mut zero = CheckTable::<0>::new();
    assert_eq!(obs(&mut zero, 1, T0, true, &c), Err(Refusal::TableFull));
    assert_eq!(zero.register(1, T0, &c), Err(Refusal::TableFull));
    assert_eq!(zero.counts().count(Refusal::TableFull), 2);
}

#[test]
fn the_oldest_stale_entry_is_replaced_and_the_lower_address_wins_a_tie() {
    let c = config();
    let past = T0 + 60 * SEC + 1; // one nanosecond past the stale limit of T0
                                  // All three the same age: the lowest address goes.
    let mut t = CheckTable::<3>::new();
    for a in [30, 10, 20] {
        obs(&mut t, a, T0, true, &c).unwrap();
    }
    obs(&mut t, 25, past, true, &c).unwrap();
    assert_eq!(addresses(&t), vec![20, 25, 30]);
    assert_eq!(t.state(10, past, &c), None);
    // The oldest goes, whatever its address: 30 is oldest.
    let mut t = CheckTable::<3>::new();
    obs(&mut t, 10, T0 + 2 * SEC, true, &c).unwrap();
    obs(&mut t, 20, T0 + 3 * SEC, true, &c).unwrap();
    obs(&mut t, 30, T0, true, &c).unwrap();
    obs(&mut t, 15, T0 + 70 * SEC, true, &c).unwrap();
    assert_eq!(addresses(&t), vec![10, 15, 20]);
    // A tie for oldest between 20 and 30: 20 goes, not the younger 10.
    let mut t = CheckTable::<3>::new();
    obs(&mut t, 10, T0 + SEC, true, &c).unwrap();
    obs(&mut t, 20, T0, true, &c).unwrap();
    obs(&mut t, 30, T0, true, &c).unwrap();
    obs(&mut t, 99, T0 + 70 * SEC, true, &c).unwrap();
    assert_eq!(addresses(&t), vec![10, 30, 99]);
    // The same tie, entered in the other order.
    let mut t = CheckTable::<3>::new();
    obs(&mut t, 30, T0, true, &c).unwrap();
    obs(&mut t, 20, T0, true, &c).unwrap();
    obs(&mut t, 10, T0 + SEC, true, &c).unwrap();
    obs(&mut t, 5, T0 + 70 * SEC, true, &c).unwrap();
    assert_eq!(addresses(&t), vec![5, 10, 30]);
}

#[test]
fn a_replaced_entry_starts_clean() {
    let c = config();
    let mut t = CheckTable::<1>::new();
    obs(&mut t, 10, T0, false, &c).unwrap();
    obs(&mut t, 10, T0, false, &c).unwrap();
    let past = T0 + 60 * SEC + 1;
    obs(&mut t, 20, past, true, &c).unwrap();
    let e = t.list(past, &c).entries()[0];
    assert_eq!(e.address, 20);
    assert_eq!((e.outside_in_window, e.results_in_window), (0, 1));
    assert_eq!(e.last_ns, past);
    assert_eq!(t.state(20, past, &c), Some(State::Agrees));
    // The replaced one comes back as a new aircraft, with none of its old results.
    let way_past = past + 61 * SEC;
    obs(&mut t, 10, way_past, true, &c).unwrap();
    let e = t.list(way_past, &c).entries()[0];
    assert_eq!(
        (e.address, e.outside_in_window, e.results_in_window),
        (10, 0, 1)
    );
}

#[test]
fn a_suspect_is_never_replaced_even_when_stale() {
    let c = config();
    let mut t = CheckTable::<3>::new();
    for _ in 0..3 {
        obs(&mut t, 10, T0, false, &c).unwrap();
        obs(&mut t, 30, T0, false, &c).unwrap();
    }
    obs(&mut t, 20, T0, true, &c).unwrap();
    let later = T0 + 61 * SEC;
    // Only 20 is stale and not suspect.
    obs(&mut t, 5, later, true, &c).unwrap();
    assert_eq!(addresses(&t), vec![5, 10, 30]);
    assert_eq!(t.state(10, later, &c), Some(State::Stale));
    assert_eq!(t.state(30, later, &c), Some(State::Stale));
    // Now every other entry is suspect or fresh: the next new address is refused.
    assert_eq!(obs(&mut t, 7, later, true, &c), Err(Refusal::TableFull));
    let much_later = later + 1_000 * SEC;
    assert!(obs(&mut t, 7, much_later, true, &c).is_ok());
    // (5 went stale, was not suspect, and was replaced; 10 and 30 stay.)
    assert_eq!(addresses(&t), vec![7, 10, 30]);
    assert_eq!(
        obs(&mut t, 8, much_later, true, &c),
        Err(Refusal::TableFull)
    );
    assert_eq!(t.counts().count(Refusal::TableFull), 2);
}

#[test]
fn a_suspect_that_recovers_may_be_replaced_once_stale() {
    let c = config();
    let mut t = CheckTable::<1>::new();
    for _ in 0..3 {
        obs(&mut t, 10, T0, false, &c).unwrap();
    }
    for _ in 0..3 {
        obs(&mut t, 10, T0, true, &c).unwrap();
    }
    assert_eq!(t.state(10, T0, &c), Some(State::Agrees));
    let past = T0 + 60 * SEC + 1;
    assert!(obs(&mut t, 20, past, true, &c).is_ok());
    assert_eq!(addresses(&t), vec![20]);
}

struct Rng(u64);

impl Rng {
    fn step(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
}

const ADDRS: [u32; 8] = [90, 3, 41, 17, 250, 8, 66, 100];

/// Whether result `k` of `addr` is good.
fn good(addr: u32, k: u64) -> bool {
    addr % 4 != 0 && (u64::from(addr) + k) % 3 != 0
}

fn feed(order: &[usize]) -> Listing<8> {
    let c = config();
    let mut t = CheckTable::<8>::new();
    let mut next = [0_u64; 8];
    for &i in order {
        let k = next[i];
        next[i] += 1;
        obs(&mut t, ADDRS[i], T0 + k * SEC, good(ADDRS[i], k), &c).unwrap();
    }
    t.list(T0 + 6 * SEC, &c)
}

#[test]
fn the_listing_does_not_depend_on_the_order_of_the_calls() {
    // Six results for each of eight aircraft; the order of the calls is the only thing that varies.
    let by_aircraft: Vec<usize> = (0..8).flat_map(|i| [i; 6]).collect();
    let reference = feed(&by_aircraft);
    let l = reference.entries();
    assert_eq!(l.len(), 8);
    assert!(l.windows(2).all(|w| w[0].address < w[1].address));
    assert!(l.iter().any(|e| e.state == State::Suspect));
    assert!(l.iter().any(|e| e.state == State::Agrees));
    let reversed: Vec<usize> = (0..8).rev().flat_map(|i| [i; 6]).collect();
    assert_eq!(feed(&reversed), reference);
    let round_robin: Vec<usize> = (0..6).flat_map(|_| 0..8).collect();
    assert_eq!(feed(&round_robin), reference);
    for seed in 0..20_u64 {
        let mut rng = Rng(seed + 1);
        let mut left = [6_u32; 8];
        let mut order = Vec::new();
        while order.len() < 48 {
            let i = (rng.step() % 8) as usize;
            if left[i] > 0 {
                left[i] -= 1;
                order.push(i);
            }
        }
        assert_eq!(feed(&order), reference, "seed {seed}");
    }
}

#[test]
fn the_replacement_choice_does_not_depend_on_the_order_of_the_calls() {
    // Four stale entries in a table of four, then a new address: the same one goes either way.
    let c = config();
    let mut first: Option<Vec<u32>> = None;
    for order in [[10, 20, 30, 40], [40, 30, 20, 10], [20, 40, 10, 30]] {
        let mut t = CheckTable::<4>::new();
        for a in order {
            obs(&mut t, a, T0, true, &c).unwrap();
        }
        obs(&mut t, 99, T0 + 61 * SEC, true, &c).unwrap();
        let now = addresses(&t);
        assert_eq!(now, vec![20, 30, 40, 99]);
        if let Some(f) = &first {
            assert_eq!(f, &now);
        }
        first = Some(now);
    }
}
