//! What the tests of the browser demo share: the committed assets and the steps of a page choice.
//! Not every test file uses every item.
#![allow(dead_code)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_demo_engine::web::Assets;
use oa_demo_engine::WebDemo;
use oa_display::core::eram::{palette_of, Look};

pub const CUT_PATH: &str = "../../validation/demo-cut/denver-evaluation-sector-1.oadc";
pub const SECTOR_PATH: &str = "../../validation/demo-cut/denver-sector-1.oads";
pub const SECTOR_SHA256: &str = "ea0f05f29b7ad659dd2fbed968e4b55921fecfb9837894179bad65f101505bcf";
pub const TERRAIN_PATH: &str = "../../validation/demo-cut/denver-terrain-1.oadt";
pub const TERRAIN_SHA256: &str = "ad02addf04f73015402826ba663c84f34f62cd7a1fbc737b6f964c1cae494648";
pub const CUT_SHA256: &str = "5b300d10eaae2abfd72f5170642c8e1306e6a1a99bc44d31c9fd1a7df8f76209";

pub fn unhex(text: &str) -> [u8; 32] {
    let mut want = [0u8; 32];
    for (n, b) in want.iter_mut().enumerate() {
        *b = u8::from_str_radix(&text[n * 2..n * 2 + 2], 16).unwrap();
    }
    want
}

/// The page's assets, owned: the cut, the sector and the terrain.
pub struct Owned {
    pub cut: Vec<u8>,
    pub sector: Vec<u8>,
    pub terrain: Vec<u8>,
}

impl Owned {
    pub fn new() -> Self {
        Self {
            cut: std::fs::read(CUT_PATH).unwrap(),
            sector: std::fs::read(SECTOR_PATH).unwrap(),
            terrain: std::fs::read(TERRAIN_PATH).unwrap(),
        }
    }

    pub fn assets(&self) -> Assets<'_> {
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
pub fn with_room(body: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(body)
        .unwrap()
        .join()
        .unwrap();
}

pub fn step(demo: &mut WebDemo, seconds: usize) {
    for _ in 0..seconds {
        assert!(!demo.step().unwrap());
    }
}

/// A scenario at its own position, run to `seconds` into it and drawn.
pub fn scenario(owned: &Owned, choice: u32, seconds: usize) -> WebDemo {
    let mut demo = WebDemo::new(&owned.assets(), choice).unwrap();
    step(&mut demo, seconds);
    demo.render().unwrap();
    demo
}

/// The RGBA of a palette entry as the page's frame has it.
pub fn rgba_of(entry: u8) -> [u8; 4] {
    let c = palette_of(Look::Eram)[usize::from(entry)];
    [(c >> 16) as u8, (c >> 8) as u8, c as u8, 255]
}

/// The key of a character of an entry, as the page sends it.
pub fn key_of(ch: u8) -> (u32, u32) {
    match ch {
        b'A'..=b'Z' => (0x04 + u32::from(ch - b'A'), 0),
        b'a'..=b'z' => (0x04 + u32::from(ch - b'a'), 0),
        b'1'..=b'9' => (0x1e + u32::from(ch - b'1'), 0),
        b'0' => (0x27, 0),
        b' ' => (0x2c, 0),
        b'_' => (0x2d, 1),
        _ => panic!("no key for {ch}"),
    }
}

pub fn type_text(demo: &mut WebDemo, text: &str) {
    for ch in text.bytes() {
        let (usage, modifiers) = key_of(ch);
        demo.key(usage, modifiers).unwrap();
    }
}

pub fn centre(b: [i32; 4]) -> (i32, i32) {
    ((b[0] + b[2]) / 2, (b[1] + b[3]) / 2)
}
