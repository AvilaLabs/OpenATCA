//! What a controller sees of a scenario in the browser demo (OA-DEMO-021 to OA-DEMO-023): the banner, the job loop of
//! handoffs in and out, and each scenario completed from its own instruction text.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_demo_engine::core::jobs::JobCounts;
use oa_demo_engine::web::Assets;
use oa_demo_engine::WebDemo;

const CUT_PATH: &str = "../../validation/demo-cut/denver-evaluation-sector-1.oadc";
const SECTOR_PATH: &str = "../../validation/demo-cut/denver-sector-1.oads";
const SECTOR_SHA256: &str = "ea0f05f29b7ad659dd2fbed968e4b55921fecfb9837894179bad65f101505bcf";
const TERRAIN_PATH: &str = "../../validation/demo-cut/denver-terrain-1.oadt";
const TERRAIN_SHA256: &str = "ad02addf04f73015402826ba663c84f34f62cd7a1fbc737b6f964c1cae494648";
const CUT_SHA256: &str = "5b300d10eaae2abfd72f5170642c8e1306e6a1a99bc44d31c9fd1a7df8f76209";

fn unhex(text: &str) -> [u8; 32] {
    let mut want = [0u8; 32];
    for (n, b) in want.iter_mut().enumerate() {
        *b = u8::from_str_radix(&text[n * 2..n * 2 + 2], 16).unwrap();
    }
    want
}

struct Owned {
    cut: Vec<u8>,
    sector: Vec<u8>,
    terrain: Vec<u8>,
}

impl Owned {
    fn new() -> Self {
        Self {
            cut: std::fs::read(CUT_PATH).unwrap(),
            sector: std::fs::read(SECTOR_PATH).unwrap(),
            terrain: std::fs::read(TERRAIN_PATH).unwrap(),
        }
    }

    fn assets(&self) -> Assets<'_> {
        Assets {
            cut: &self.cut,
            cut_sha256: unhex(CUT_SHA256),
            sector: &self.sector,
            sector_sha256: unhex(SECTOR_SHA256),
            terrain: &self.terrain,
            terrain_sha256: unhex(TERRAIN_SHA256),
        }
    }
}

/// The page's own stack is large; the tests give the engine room as the page does.
fn with_room(body: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(body)
        .unwrap()
        .join()
        .unwrap();
}

fn step(demo: &mut WebDemo, seconds: usize) {
    for _ in 0..seconds {
        assert!(!demo.step().unwrap());
    }
}

/// A scenario at its own position, run to `seconds` into it and drawn.
fn scenario(owned: &Owned, choice: u32, seconds: usize) -> WebDemo {
    let mut demo = WebDemo::new(&owned.assets(), choice).unwrap();
    step(&mut demo, seconds);
    demo.render().unwrap();
    demo
}

/// The two names of the first row of the conflict alert banner, and how many rows the banner has: the texts after its title
/// come two to a row, apart from the marks of a row's grade (`!`, `!!`), which stand between its names.
fn banner(demo: &mut WebDemo) -> (Vec<String>, usize) {
    demo.render().unwrap();
    let texts = demo.scope_texts();
    let at = texts
        .iter()
        .position(|t| t == "CONFLICT ALERT")
        .expect("a banner");
    let names: Vec<String> = texts[at + 1..]
        .iter()
        .take_while(|t| !t.is_empty() && !t.starts_with('+') && !t.starts_with('>'))
        .filter(|t| !t.chars().all(|c| c == '!'))
        .cloned()
        .collect();
    let rows = names.len() / 2;
    (names.into_iter().take(2).collect(), rows)
}

// In a scenario its own pair is listed first in the conflict alert banner, though other alerts are open; the blocks keep the tags
// the product draws and nothing else is marked.
// REQ: OA-DEMO-021
#[test]
fn the_scenarios_pair_is_listed_first_in_the_banner() {
    with_room(|| {
        let owned = Owned::new();
        let pair = |a: &str, b: &str, got: &[String]| got == [a, b] || got == [b, a];
        for (choice, seconds, a, b) in [
            (1 + 2 * 4, 185, "DAL530", "UAL1305"),
            (3, 185, "UAL2050", "UAL1604"),
        ] {
            let mut demo = scenario(&owned, choice, seconds);
            let (first, rows) = banner(&mut demo);
            assert!(pair(a, b, &first), "{choice}: {first:?} of {rows} rows");
            assert!(rows >= 1);
        }
        // With other alerts open, the first row of the same moment in free play is not the pair.
        let mut busy = None;
        for seconds in [185, 200, 230, 260, 300, 400, 600] {
            let mut free = scenario(&owned, 8, 1_181 + seconds);
            let (first, rows) = banner(&mut free);
            if rows >= 2 && !pair("DAL530", "UAL1305", &first) {
                busy = Some(seconds);
                break;
            }
        }
        assert!(
            busy.is_some(),
            "free play shows several alerts, the pair not first"
        );
    });
}

/// The grade rank of each listed row of the banner, top down (1 no mark, 2 `!`, 3 `!!`), and the count its last row
/// gives of the pairs not listed: none when it has no such row.
fn banner_grades(demo: &WebDemo) -> (Vec<u8>, Option<usize>) {
    let texts = demo.scope_texts();
    let places = demo.scope_text_places();
    let title = texts
        .iter()
        .position(|t| t == "CONFLICT ALERT")
        .expect("a banner");
    let column = places[title + 1].0;
    let mut rows: Vec<(i32, u8)> = Vec::new();
    let mut more = None;
    for n in title + 1..texts.len() {
        let t = &texts[n];
        if t.is_empty() {
            break;
        }
        if let Some(count) = t.strip_prefix('+').and_then(|r| r.strip_suffix(" MORE")) {
            more = count.parse().ok();
            break;
        }
        if places[n].0 == column {
            rows.push((places[n].1, 1));
        } else if t.chars().all(|c| c == '!') {
            if let Some(row) = rows.iter_mut().find(|r| r.0 == places[n].1) {
                row.1 = 1 + t.len() as u8;
            }
        }
    }
    (rows.into_iter().map(|r| r.1).collect(), more)
}

// With more alerts open than the banner has rows, it lists the most urgent first, by the grade marks, and says how
// many it left out. Free play, where no scenario pair is held first.
// REQ: OA-CA-073, OA-DSP-173
#[test]
fn a_banner_with_more_alerts_than_rows_lists_the_most_urgent_first_and_counts_the_rest() {
    with_room(|| {
        let owned = Owned::new();
        let mut found = None;
        for seconds in [
            185, 200, 230, 260, 300, 400, 600, 800, 1000, 1200, 1500, 1800,
        ] {
            let free = scenario(&owned, 8, 1_181 + seconds);
            let (grades, more) = banner_grades(&free);
            if let Some(more) = more {
                found = Some((seconds, grades, more));
                break;
            }
        }
        let (seconds, grades, more) = found.expect("a moment with more alerts than rows");
        assert_eq!(grades.len(), 4, "{seconds}");
        assert!(more >= 1);
        assert!(
            grades.windows(2).all(|w| w[0] >= w[1]),
            "{seconds}: {grades:?} is not most urgent first"
        );
    });
}

/// Block-over-block and block-over-symbol overlaps in the frame as drawn: pairs of data block boxes that cross, and
/// blocks that cover another aircraft's symbol (12 px box about it).
fn overlaps(demo: &WebDemo) -> (usize, usize) {
    let marks = demo.aircraft_marks();
    let (mut blocks, mut symbols) = (0, 0);
    for (n, &(_, s, b)) in marks.iter().enumerate() {
        let Some(b) = b else { continue };
        for (m, &(_, s2, b2)) in marks.iter().enumerate() {
            if n == m {
                continue;
            }
            if let Some(b2) = b2.filter(|_| m > n) {
                if b[0] < b2[2] && b2[0] < b[2] && b[1] < b2[3] && b2[1] < b[3] {
                    blocks += 1;
                }
            }
            if b[0] < s2.0 + 6 && s2.0 - 6 < b[2] && b[1] < s2.1 + 6 && s2.1 - 6 < b[3] {
                symbols += 1;
            }
        }
        let _ = s;
    }
    (blocks, symbols)
}

// Label crowding at each position over frames of the busiest minutes: the count printed for the record and bounded.
// REQ: OA-DEMO-022
#[test]
fn the_blocks_of_each_position_overlap_no_more_than_the_ceiling() {
    with_room(|| {
        let owned = Owned::new();
        // Block pairs and covered symbols, summed over 60 frames a position, with the room measured and a little over.
        // Before the alert tag and the destination row were placed with their blocks the sums were (113, 68), (95, 76),
        // (69, 25) and (71, 23), and the aircraft offered by a neighbour are drawn before they are in the band. What is left is the traffic around the airport, where the ring places run out.
        let ceilings = [(82, 66), (40, 28), (16, 4), (14, 9)];
        for (position, ceiling) in (1..=4_u32).zip(ceilings) {
            let mut demo = WebDemo::new(&owned.assets(), position << 2).unwrap();
            let (mut total, mut frames) = ((0, 0), 0);
            let (mut engine_own, mut placed_all) = (0, 0);
            for second in 1..=1_200_usize {
                step(&mut demo, 1);
                if second % 20 != 0 {
                    continue;
                }
                demo.render().unwrap();
                let (b, s) = overlaps(&demo);
                let (own, placed) = demo.placement_overlaps();
                engine_own += own;
                placed_all += placed;
                total = (total.0 + b, total.1 + s);
                frames += 1;
            }
            // The placement's own count is of the same boxes, so the two agree on block pairs.
            assert_eq!(engine_own, total.0 as u64, "position {position}");
            assert!(placed_all > 1_900, "{placed_all}");
            assert_eq!(frames, 60);
            assert!(
                total.0 <= ceiling.0 && total.1 <= ceiling.1,
                "position {position}: {total:?} over the ceiling {ceiling:?}"
            );
        }
    });
}

/// The five aircraft of the scenarios, by callsign.
fn address_of(callsign: &str) -> u32 {
    match callsign {
        "DAL530" => 0xA4_3B91,
        "UAL1305" => 0xA5_DCDE,
        "UAL499" => 0xA1_272F,
        "UAL2050" => 0xA0_B867,
        "UAL1604" => 0xAD_22E1,
        other => panic!("no aircraft {other}"),
    }
}

/// Types a line and presses Enter, as the page does.
fn enter(demo: &mut WebDemo, line: &str) {
    for ch in line.bytes() {
        let (usage, shift) = match ch {
            b'A'..=b'Z' => (0x04 + u32::from(ch - b'A'), 0),
            b'1'..=b'9' => (0x1e + u32::from(ch - b'1'), 0),
            b'0' => (0x27, 0),
            b' ' => (0x2c, 0),
            _ => panic!("no key for {ch}"),
        };
        demo.key(usage, shift).unwrap();
    }
    demo.submit().unwrap();
}

/// What a controller does with the words of a brief, in order: the aircraft it says to select, and each entry it says to
/// enter (the capitals and digits after the word enter, up to the first other word).
fn follow(brief: &str) -> Vec<(Option<String>, Option<String>)> {
    let words: Vec<&str> = brief.split_whitespace().collect();
    let all_caps = |w: &str| {
        w.chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    };
    let mut steps = Vec::new();
    for (n, word) in words.iter().enumerate() {
        let word = word.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        if word.eq_ignore_ascii_case("select") && n + 1 < words.len() {
            let name = words[n + 1].trim_matches(|c: char| !c.is_ascii_alphanumeric());
            steps.push((Some(name.to_owned()), None));
        } else if word.eq_ignore_ascii_case("enter") {
            let mut line = Vec::new();
            for w in &words[n + 1..] {
                let bare = w.trim_end_matches(['.', ';', ',']);
                if !all_caps(bare) {
                    break;
                }
                line.push(bare);
                if bare.len() != w.len() {
                    break;
                }
            }
            steps.push((None, Some(line.join(" "))));
        }
    }
    steps
}

// Each scenario is completed by doing what its own instruction text says, with a click on the aircraft it names and the
// entries typed through the key path: the conflict clears, the level-off is taken, the handoff is accepted by EAST.
// REQ: OA-DEMO-024
#[test]
fn each_scenario_is_completed_by_following_its_own_instruction_text() {
    with_room(|| {
        let owned = Owned::new();
        for (choice, code) in [(1_u32, 1 + 2 * 4), (2, 2), (3, 3)] {
            let text = oa_demo_engine::web::brief(choice);
            let steps = follow(text);
            let entries: Vec<&String> = steps.iter().filter_map(|s| s.1.as_ref()).collect();
            assert!(
                !entries.is_empty() && entries.len() <= 2,
                "{text}: {steps:?}"
            );
            let mut demo = WebDemo::new(&owned.assets(), code).unwrap();
            let mut said = Vec::new();
            for (name, line) in steps {
                if let Some(name) = name {
                    let address = address_of(&name);
                    for _ in 0..900 {
                        step(&mut demo, 1);
                        demo.render().unwrap();
                        let found = demo.aircraft_marks().into_iter().find(|m| m.0 == address);
                        if let Some((_, at, _)) = found {
                            demo.click(at.0, at.1).unwrap();
                            break;
                        }
                    }
                    assert_eq!(demo.selected(), Some(address), "{text}: {name}");
                } else if let Some(line) = line {
                    let mut taken = false;
                    for _ in 0..1_200 {
                        enter(&mut demo, &line);
                        if demo.response() == "ACCEPTED"
                            || demo.response().starts_with("OFFERED TO")
                        {
                            taken = true;
                            break;
                        }
                        step(&mut demo, 1);
                    }
                    assert!(taken, "{text}: {line}: {}", demo.response());
                    said.push(line);
                }
            }
            let mut last = String::new();
            // To the end of the scenario, which is not far.
            while !demo.step().unwrap() {
                demo.render().unwrap();
                if demo.response() != "ACCEPTED" && !demo.response().starts_with("OFFERED TO") {
                    last = demo.response().to_owned();
                }
            }
            match choice {
                1 => {
                    // The pair is out of the banner and the list, whatever other alerts the hour has open.
                    let texts = demo.scope_texts();
                    let at = texts.iter().position(|t| t == "CONFLICT ALERT");
                    let names =
                        at.map_or(&[][..], |at| &texts[at + 1..at + 7.min(texts.len() - at)]);
                    assert!(
                        !names.iter().any(|t| t == "DAL530")
                            || !names.iter().any(|t| t == "UAL1305"),
                        "{names:?}"
                    );
                }
                2 => assert!(last.ends_with("HANDOFF ACCEPTED BY EAST"), "{last}"),
                _ => assert_eq!(said, ["ASSIGNED 10000"]),
            }
        }
    });
}

/// An hour of free play at a position, with a controller who accepts every offer and hands off every aircraft about to
/// leave, or with none: what the job came to.
fn job_hour(
    owned: &Owned,
    position: u32,
    controller: bool,
) -> oa_demo_engine::core::jobs::JobCounts {
    let mut demo = WebDemo::new(&owned.assets(), position << 2).unwrap();
    while !demo.step().unwrap() {
        if controller {
            let (offered, leaving) = demo.job_to_do();
            for (_, name) in offered {
                enter(&mut demo, &name);
            }
            for (_, name) in leaving {
                enter(&mut demo, &format!("EAST {name}"));
            }
        }
    }
    demo.job_counts()
}

// Over the hour, at each position, the neighbours offer the aircraft about to enter, the controller's handoffs are
// taken by the neighbour, and those who leave with no handoff stay owned and are counted.
// REQ: OA-DEMO-023
#[test]
fn the_job_of_each_position_over_the_hour_is_offers_in_and_handoffs_out() {
    with_room(|| {
        let owned = Owned::new();
        // (offers in, handoffs out, left with no handoff) of an hour with no controller and of one with the
        // controller who does the whole job.
        let want = [
            ((63, 0, 68), (63, 125, 1)),
            ((88, 0, 70), (88, 101, 0)),
            ((91, 0, 11), (91, 92, 2)),
            ((84, 0, 10), (84, 83, 1)),
        ];
        for (position, (idle_want, worked_want)) in (1..=4_u32).zip(want) {
            let as_tuple = |c: JobCounts| (c.offers_in, c.handoffs_out, c.no_handoff);
            let idle = as_tuple(job_hour(&owned, position, false));
            let worked = as_tuple(job_hour(&owned, position, true));
            assert_eq!(idle, idle_want, "position {position} with no controller");
            assert_eq!(worked, worked_want, "position {position} worked");
            // Every aircraft that leaves unhanded is counted, and the job done leaves almost none.
            assert!(idle.2 > worked.2 && worked.2 <= 2);
        }
    });
}

// The room of the recorded demo's frame is what the placement, the marks and the banner need: pinned so that a change to
// any of its parts is a decision. REQ: OA-DSP-160
#[test]
fn the_list_of_the_recorded_demo_has_the_room_its_parts_add_up_to() {
    with_room(|| {
        let owned = Owned::new();
        let demo = WebDemo::new(&owned.assets(), 4).unwrap();
        assert_eq!(demo.list_caps(), [3178, 2180, 289, 0, 0, 1029, 20959]);
    });
}

// The position line carries the job's counts in free play, as they are, and a scenario has no such line.
// REQ: OA-DEMO-023
#[test]
fn the_position_line_says_the_counts_of_the_job_in_free_play_and_not_in_a_scenario() {
    with_room(|| {
        let owned = Owned::new();
        let mut free = WebDemo::new(&owned.assets(), 4).unwrap();
        step(&mut free, 400);
        free.render().unwrap();
        let c = free.job_counts();
        assert!(c.offers_in > 0 && c.no_handoff > 0);
        let want = format!(
            "IN {}  OUT {}  LEFT UNHANDED {}",
            c.offers_in, c.handoffs_out, c.no_handoff
        );
        assert_eq!(
            free.scope_texts().iter().filter(|t| **t == want).count(),
            1,
            "{want}"
        );
        let at = free.scope_texts().iter().position(|t| *t == want).unwrap();
        assert_eq!(free.scope_text_places()[at], (500, 32));
        let mut scenario = scenario(&owned, 2, 30);
        scenario.render().unwrap();
        assert!(!scenario
            .scope_texts()
            .iter()
            .any(|t| t.starts_with("IN ") && t.contains("LEFT UNHANDED")));
        assert_eq!(scenario.job_counts(), JobCounts::default());
    });
}

// The neighbour that offers an aircraft is the one on the side of the sector it comes from: over the hour the offers at
// each position by WEST, EAST, NORTH and SOUTH are these.
// REQ: OA-DEMO-023
#[test]
fn the_neighbour_that_offers_is_the_one_on_the_side_the_aircraft_comes_from() {
    with_room(|| {
        let owned = Owned::new();
        let want = [
            [8, 32, 14, 9],
            [28, 8, 48, 4],
            [32, 27, 9, 23],
            [36, 13, 22, 13],
        ];
        for position in 1..=4_u32 {
            let mut demo = WebDemo::new(&owned.assets(), position << 2).unwrap();
            let mut seen = std::collections::BTreeMap::new();
            while !demo.step().unwrap() {
                for (address, _) in demo.job_to_do().0 {
                    if let Some(unit) = demo.offered_by(address) {
                        seen.entry(address).or_insert(unit);
                    }
                }
            }
            let count = |unit: &str| seen.values().filter(|u| **u == unit).count();
            let got = [count("WEST"), count("EAST"), count("NORTH"), count("SOUTH")];
            assert_eq!(
                got,
                want[position as usize - 1],
                "position {position}: WEST, EAST, NORTH, SOUTH"
            );
        }
    });
}
