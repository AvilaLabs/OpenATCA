//! The bounds and the round trip of the feed's and the layer's bytes (OA-REG-155).
#![allow(clippy::unwrap_used)]

use super::*;
use crate::layer::Config;
use crate::notice::Trouble;
use crate::testenc::{gzip, message, Spec, SMALL_VALID_S};

const WINDOW: Window = Window {
    south_e7: 395_000_000,
    west_e7: -1_005_000_000,
    north_e7: 405_000_000,
    east_e7: -995_000_000,
};

fn config() -> Config {
    Config::new(Mode::EnRoute, WINDOW)
}

/// A file valid at [`SMALL_VALID_S`] and `after` seconds, without its samples.
fn mosaic(after: u8) -> Mosaic {
    let mut spec = Spec::small(64, 48);
    spec.time.5 += after;
    let echo = |col: u32, row: u32| (col / 8 + row / 8).is_multiple_of(2).then_some(450);
    let mut m = crate::mrms::decode_gz(&gzip(&message(&spec, &echo))).unwrap();
    m.drop_samples();
    m
}

fn bytes_of(feed: &WeatherFeed) -> Vec<u8> {
    let mut enc = Enc::new();
    feed.state_encode(&mut enc).unwrap();
    enc.bytes
}

/// A feed with a file held, one that waits, a refusal that stands and a trouble on.
fn busy() -> WeatherFeed {
    let mut feed = WeatherFeed::new(config());
    feed.offer_mosaic(mosaic(0));
    feed.layer(SMALL_VALID_S + 30);
    feed.refuse_words("not a file");
    feed.offer_mosaic(mosaic(2));
    feed.refuse_words("not a file either");
    feed.set_trouble(Trouble::Directory);
    feed
}

fn read(cfg: Config, bytes: &[u8]) -> Result<WeatherFeed, CodecError> {
    let mut feed = WeatherFeed::new(cfg);
    let mut dec = Dec::new(bytes);
    feed.state_decode(&mut dec)?;
    dec.finish()?;
    Ok(feed)
}

// REQ: OA-REG-155
#[test]
fn a_feed_read_back_makes_the_layers_the_written_one_makes() {
    // Derivation: the written feed and the one read are asked the same from here on, across the
    // waiting file's judgment and past the stale limit: every layer and the bytes are equal.
    let mut written = busy();
    let taken = bytes_of(&written);
    let mut fresh = read(config(), &taken).unwrap();
    assert_eq!(bytes_of(&fresh), taken);
    for after in [31, 60, 500] {
        let layer = written.layer(SMALL_VALID_S + after);
        assert_eq!(fresh.layer(SMALL_VALID_S + after), layer);
        assert_eq!(bytes_of(&fresh), bytes_of(&written));
        let mut enc = Enc::new();
        layer.state_encode(&mut enc).unwrap();
        assert_eq!(Layer::state_decode(&mut Dec::new(&enc.bytes)), Ok(layer));
    }
}

// REQ: OA-REG-155
#[test]
fn a_feed_of_another_setup_refuses_the_bytes() {
    let taken = bytes_of(&busy());
    let mut terminal = config();
    terminal.mode = Mode::Terminal;
    let mut stale = config();
    stale.stale_s += 1;
    let mut cells = config();
    cells.max_cells -= 1;
    for other in [terminal, stale, cells] {
        let refused = read(other, &taken).map(drop);
        assert_eq!(refused, Err(CodecError::BadValue("weather.setup")));
    }
}

/// The blocks of 4 by 2 blocks read from `runs`, each a block byte and a length.
fn blocks_of(runs: &[(u8, u32)]) -> Result<Blocks, CodecError> {
    let mut enc = Enc::new();
    enc.usize(runs.len());
    for &(byte, len) in runs {
        enc.u8(byte);
        enc.u32(len);
    }
    blocks_decode(&mut Dec::new(&enc.bytes), (4, 2))
}

// REQ: OA-REG-155
#[test]
fn runs_that_are_not_the_grids_blocks_are_refused_by_name() {
    let refused = |field| Err(CodecError::BadValue(field));
    assert!(blocks_of(&[(HOLE, 3), (LEVEL_MAX | HOLE, 5)]).is_ok());
    assert_eq!(blocks_of(&[(0, 7)]), refused("weather.runs"));
    assert_eq!(blocks_of(&[(0, 9)]), refused("weather.runs"));
    assert_eq!(blocks_of(&[(0, 4), (1, 5)]), refused("weather.runs"));
    assert_eq!(blocks_of(&[(0, 0), (1, 8)]), refused("weather.runs"));
    assert_eq!(blocks_of(&[(LEVEL_MAX + 1, 8)]), refused("weather.block"));
}

// REQ: OA-REG-155
#[test]
fn a_file_too_many_waiting_is_refused_by_name() {
    let mut feed = WeatherFeed::new(config());
    feed.offer_mosaic(mosaic(0));
    feed.offer_mosaic(mosaic(1));
    feed.waiting.push((3, Arc::new(mosaic(2))));
    let refused = read(config(), &bytes_of(&feed)).map(drop);
    assert_eq!(refused, Err(CodecError::BadValue("weather.waiting")));
}

/// Prints what a CONUS composite of nothing but runs of one block costs, and reads it back.
// REQ: OA-REG-155
#[test]
fn the_largest_conus_composite_is_measured_and_read_back() {
    let mut m = mosaic(0);
    (m.grid.ni, m.grid.nj) = (7000, 3500);
    let rows = (0..1750 * 875_u32)
        .map(|at| Blk(u8::from(at.is_multiple_of(2))))
        .collect();
    m.blocks = Blocks { wide: 1750, rows };
    let mut enc = Enc::new();
    let begun = std::time::Instant::now();
    mosaic_encode(&m, &mut enc).unwrap();
    let (bytes, ms) = (enc.bytes.len(), begun.elapsed().as_millis());
    let begun = std::time::Instant::now();
    assert_eq!(mosaic_decode(&mut Dec::new(&enc.bytes)), Ok(m));
    let read = begun.elapsed().as_millis();
    let said = format!("weather state: {bytes} bytes, written in {ms} ms, read in {read} ms\n");
    // Not `eprintln!`, which the harness keeps from a run that passes.
    std::io::Write::write_all(&mut std::io::stderr(), said.as_bytes()).unwrap();
}
