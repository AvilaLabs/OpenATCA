//! The feed and the last layer as bytes, for a session's saved state (OA-REG-155): the picture
//! itself, a mosaic without its samples and its blocks as runs. The cut is not written, since
//! [`crate::layer::cut`] makes the same rectangles of the same blocks. The configuration is the
//! run's and is written to be held against the reader's; the window and centre follow the view.

use crate::blocks::{Blk, Blocks, BASE_FACTOR, HOLE};
use crate::feed::{Good, WeatherFeed, WAITING_MAX};
use crate::layer::{Cell, Config, Freshness, Layer, Window, MAX_CELLS_LIMIT};
use crate::levels::Mode;
use crate::mrms::{Counts, Grid, Mosaic};
use crate::{MAX_GRID_POINTS, MAX_SIDE};
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};
use std::sync::Arc;

/// The longest reason or row of text written, in bytes.
const TEXT_BYTES_MAX: usize = 4096;
/// The bytes of one run: the block byte and how many follow.
const RUN_BYTES: usize = 5;
/// The highest level a block holds.
const LEVEL_MAX: u8 = 6;

impl WeatherFeed {
    /// Appends what the feed holds. `Err` names what is over its bound or is not written.
    pub fn state_encode(&self, enc: &mut Enc) -> Result<(), &'static str> {
        // Taken apart with no `..`, here and below, so that a new field is judged.
        let WeatherFeed {
            cfg,
            good,
            waiting,
            offered,
            lost_at,
            now_s,
            accepted,
            refused,
            passed_over,
            last_error,
            troubles,
        } = self;
        // The window and the centre follow the view, which the reader has of its own.
        let Config {
            mode,
            window: _,
            centre: _,
            stale_s,
            max_cells,
        } = cfg;
        enc.u8(mode_tag(*mode));
        enc.u32(*stale_s);
        enc.usize(*max_cells);
        enc.bool(good.is_some());
        if let Some(good) = good {
            // The cut is made again from the blocks when the layer is next asked for.
            let Good {
                valid_s,
                age_s,
                offered,
                mosaic,
                cut: _,
            } = good;
            enc.i64(*valid_s);
            enc.i64(*age_s);
            enc.u32(*offered);
            mosaic_encode(mosaic, enc)?;
        }
        enc.usize(waiting.len());
        for (offered, mosaic) in waiting {
            enc.u32(*offered);
            mosaic_encode(mosaic, enc)?;
        }
        enc.u32(*offered);
        opt_put(enc, *lost_at, Enc::u32);
        opt_put(enc, *now_s, Enc::i64);
        enc.u32(*accepted);
        enc.u32(*refused);
        enc.u32(*passed_over);
        enc.bool(last_error.is_some());
        if let Some(reason) = last_error {
            text_put(enc, reason, "weather.last_error")?;
        }
        enc.u8(*troubles);
        Ok(())
    }

    /// Reads into a feed of the same configuration what [`WeatherFeed::state_encode`] wrote. A
    /// refusal leaves the feed not to be used.
    pub fn state_decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        let same = dec.u8()? == mode_tag(self.cfg.mode)
            && dec.u32()? == self.cfg.stale_s
            && dec.usize()? == self.cfg.max_cells;
        refuse_unless(same, "weather.setup")?;
        self.good = if dec.bool()? {
            Some(Good {
                valid_s: dec.i64()?,
                age_s: dec.i64()?,
                offered: dec.u32()?,
                mosaic: Arc::new(mosaic_decode(dec)?),
                cut: None,
            })
        } else {
            None
        };
        self.waiting.clear();
        for _ in 0..dec.len(WAITING_MAX, "weather.waiting")? {
            let offered = dec.u32()?;
            self.waiting.push((offered, Arc::new(mosaic_decode(dec)?)));
        }
        self.offered = dec.u32()?;
        self.lost_at = opt_take(dec, Dec::u32)?;
        self.now_s = opt_take(dec, Dec::i64)?;
        self.accepted = dec.u32()?;
        self.refused = dec.u32()?;
        self.passed_over = dec.u32()?;
        self.last_error = if dec.bool()? {
            Some(text_take(dec, "weather.last_error")?)
        } else {
            None
        };
        self.troubles = dec.u8()?;
        Ok(())
    }
}

impl Layer {
    /// Appends the layer. `Err` names what is over its bound.
    pub fn state_encode(&self, enc: &mut Enc) -> Result<(), &'static str> {
        let Layer {
            mode,
            freshness,
            refused,
            outside,
            age_s,
            limit_s,
            valid_s,
            extent,
            factor,
            blocks,
            cells,
            text,
        } = self;
        enc.u8(mode_tag(*mode));
        enc.u8(match freshness {
            Freshness::None => 0,
            Freshness::Current => 1,
            Freshness::Stale => 2,
        });
        enc.bool(*refused);
        enc.bool(*outside);
        opt_put(enc, *age_s, Enc::i64);
        enc.u32(*limit_s);
        opt_put(enc, *valid_s, Enc::i64);
        enc.bool(extent.is_some());
        if let Some(window) = extent {
            let Window {
                south_e7,
                west_e7,
                north_e7,
                east_e7,
            } = window;
            for edge in [south_e7, west_e7, north_e7, east_e7] {
                enc.i32(*edge);
            }
        }
        enc.u32(*factor);
        for count in blocks {
            enc.u32(*count);
        }
        if cells.len() > MAX_CELLS_LIMIT {
            return Err("weather.cells");
        }
        enc.usize(cells.len());
        for cell in cells {
            let Cell {
                level,
                south_e7,
                west_e7,
                north_e7,
                east_e7,
            } = cell;
            enc.u8(*level);
            for edge in [south_e7, west_e7, north_e7, east_e7] {
                enc.i32(*edge);
            }
        }
        text_put(enc, text, "weather.text")
    }

    /// Reads what [`Layer::state_encode`] wrote.
    pub fn state_decode(dec: &mut Dec<'_>) -> Result<Layer, CodecError> {
        let mode = match dec.u8()? {
            0 => Mode::EnRoute,
            1 => Mode::Terminal,
            _ => return Err(CodecError::BadValue("weather.mode")),
        };
        let freshness = match dec.u8()? {
            0 => Freshness::None,
            1 => Freshness::Current,
            2 => Freshness::Stale,
            _ => return Err(CodecError::BadValue("weather.freshness")),
        };
        let (refused, outside) = (dec.bool()?, dec.bool()?);
        let age_s = opt_take(dec, Dec::i64)?;
        let limit_s = dec.u32()?;
        let valid_s = opt_take(dec, Dec::i64)?;
        let extent = if dec.bool()? {
            Some(Window {
                south_e7: dec.i32()?,
                west_e7: dec.i32()?,
                north_e7: dec.i32()?,
                east_e7: dec.i32()?,
            })
        } else {
            None
        };
        let factor = dec.u32()?;
        let mut blocks = [0; 8];
        for count in &mut blocks {
            *count = dec.u32()?;
        }
        let count = dec.len(MAX_CELLS_LIMIT, "weather.cells")?;
        let mut cells = Vec::with_capacity(count);
        for _ in 0..count {
            cells.push(Cell {
                level: dec.u8()?,
                south_e7: dec.i32()?,
                west_e7: dec.i32()?,
                north_e7: dec.i32()?,
                east_e7: dec.i32()?,
            });
        }
        Ok(Layer {
            mode,
            freshness,
            refused,
            outside,
            age_s,
            limit_s,
            valid_s,
            extent,
            factor,
            blocks,
            cells,
            text: text_take(dec, "weather.text")?,
        })
    }
}

fn mode_tag(mode: Mode) -> u8 {
    match mode {
        Mode::EnRoute => 0,
        Mode::Terminal => 1,
    }
}

fn opt_put<T: Copy + Default>(enc: &mut Enc, value: Option<T>, put: fn(&mut Enc, T)) {
    enc.bool(value.is_some());
    put(enc, value.unwrap_or_default());
}

fn opt_take<'a, T>(
    dec: &mut Dec<'a>,
    take: fn(&mut Dec<'a>) -> Result<T, CodecError>,
) -> Result<Option<T>, CodecError> {
    let present = dec.bool()?;
    let value = take(dec)?;
    Ok(present.then_some(value))
}

fn text_put(enc: &mut Enc, text: &str, field: &'static str) -> Result<(), &'static str> {
    if text.len() > TEXT_BYTES_MAX {
        return Err(field);
    }
    enc.usize(text.len());
    enc.raw(text.as_bytes());
    Ok(())
}

fn text_take(dec: &mut Dec<'_>, field: &'static str) -> Result<String, CodecError> {
    let len = dec.len(TEXT_BYTES_MAX, field)?;
    let text = core::str::from_utf8(dec.rest(len)?).map_err(|_| CodecError::BadValue(field))?;
    Ok(text.to_owned())
}

/// The blocks a grid of `grid`'s size is made into.
fn block_count(grid: &Grid) -> (usize, usize) {
    let side = |points: u32| usize::try_from(points.div_ceil(BASE_FACTOR)).unwrap_or(0);
    (side(grid.ni), side(grid.nj))
}

fn mosaic_encode(m: &Mosaic, enc: &mut Enc) -> Result<(), &'static str> {
    let Mosaic {
        valid_s,
        grid,
        counts,
        blocks,
        r_tenths,
        // Not written: a session's mosaic has let them go, and one that has not is refused.
        samples,
        bytes,
    } = m;
    if !samples.is_empty() {
        return Err("weather.samples");
    }
    // How many blocks a row has is the grid's.
    let Blocks { wide: _, rows } = blocks;
    let Grid {
        ni,
        nj,
        la1_e7,
        lo1_e7,
        di_e7,
        dj_e7,
    } = grid;
    let Counts {
        points,
        no_coverage,
        no_echo,
        dbz,
    } = counts;
    enc.i64(*valid_s);
    enc.u32(*ni);
    enc.u32(*nj);
    for angle in [la1_e7, lo1_e7, di_e7, dj_e7] {
        enc.i32(*angle);
    }
    for count in [points, no_coverage, no_echo, dbz] {
        enc.u64(*count);
    }
    enc.i32(*r_tenths);
    enc.u8(*bytes);
    // Written where they stay; their number is set after them.
    let at = enc.bytes.len();
    enc.u64(0);
    let mut runs = 0u64;
    for run in rows.chunk_by(|a, b| a == b) {
        let Some(first) = run.first() else { continue };
        enc.u8(first.0);
        enc.u32(u32::try_from(run.len()).map_err(|_| "weather.blocks")?);
        runs += 1;
    }
    if let Some(held) = enc.bytes.get_mut(at..at + 8) {
        held.copy_from_slice(&runs.to_le_bytes());
    }
    Ok(())
}

fn mosaic_decode(dec: &mut Dec<'_>) -> Result<Mosaic, CodecError> {
    let valid_s = dec.i64()?;
    let grid = Grid {
        ni: dec.u32()?,
        nj: dec.u32()?,
        la1_e7: dec.i32()?,
        lo1_e7: dec.i32()?,
        di_e7: dec.i32()?,
        dj_e7: dec.i32()?,
    };
    let side = 1..=MAX_SIDE;
    let points = u64::from(grid.ni) * u64::from(grid.nj);
    let taken = side.contains(&grid.ni)
        && side.contains(&grid.nj)
        && points <= MAX_GRID_POINTS
        && grid.di_e7 > 0
        && grid.dj_e7 > 0;
    refuse_unless(taken, "weather.grid")?;
    let counts = Counts {
        points: dec.u64()?,
        no_coverage: dec.u64()?,
        no_echo: dec.u64()?,
        dbz: dec.u64()?,
    };
    let (r_tenths, bytes) = (dec.i32()?, dec.u8()?);
    Ok(Mosaic {
        valid_s,
        grid,
        counts,
        blocks: blocks_decode(dec, block_count(&grid))?,
        r_tenths,
        samples: Vec::new(),
        bytes,
    })
}

/// Reads the runs of a grid of `wide` by `tall` blocks. They add up to exactly that.
fn blocks_decode(dec: &mut Dec<'_>, (wide, tall): (usize, usize)) -> Result<Blocks, CodecError> {
    let count = wide * tall;
    let runs = dec.len(count, "weather.runs")?;
    let mut rows = Vec::with_capacity(count);
    for run in dec.rest(runs * RUN_BYTES)?.chunks_exact(RUN_BYTES) {
        let mut run = Dec::new(run);
        let byte = run.u8()?;
        refuse_unless(byte & !HOLE <= LEVEL_MAX, "weather.block")?;
        let len = usize::try_from(run.u32()?).unwrap_or(usize::MAX);
        refuse_unless(len >= 1 && len <= count - rows.len(), "weather.runs")?;
        rows.resize(rows.len() + len, Blk(byte));
    }
    refuse_unless(rows.len() == count, "weather.runs")?;
    Ok(Blocks { wide, rows })
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
