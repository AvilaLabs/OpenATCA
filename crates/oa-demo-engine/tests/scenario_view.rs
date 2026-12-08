//! What a controller sees of a scenario in the browser demo (OA-DEMO-021 to OA-DEMO-023): the banner, the job loop of
//! handoffs in and out, and each scenario completed from its own instruction text.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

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
/// come two to a row.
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
