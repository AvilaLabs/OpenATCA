//! Weather in the session (OA-WX-021): the two logged inputs, the window of the scope the file is
//! cut to, and the directory the shell watches.
//!
//! The engine reads no network and no clock. A run that is given `--weather DIR` logs one setup
//! record before its first cutoff, and then the size and digest of each new file of the directory
//! before the cutoff that first shows it; the bytes are kept beside the log, so a replay of both
//! gives the same frames with no directory at all. The age of the data is taken from the frame's
//! own time, which only moves forward in the feed.

use std::path::PathBuf;

use oa_display::core::project::{project, unproject, Projection};
use oa_wx::{Config, Layer, Mode, WeatherFeed, Window};

use crate::weather_watch::Decoded;

/// The longest file that is read. The CONUS composite is 2.1 MB.
pub const MAX_FILE_BYTES: usize = crate::input_log::MAX_RECORD_BODY_BYTES - 64;
/// The mode of a run that names none: the en route scope.
pub const DEFAULT_MODE: Mode = Mode::EnRoute;

/// The `--weather-mode` words.
pub fn parse_mode(word: &str) -> Option<Mode> {
    match word {
        "en-route" => Some(Mode::EnRoute),
        "terminal" => Some(Mode::Terminal),
        _ => None,
    }
}

/// What the two options of a run make: a mode without a directory is refused.
pub(crate) fn chosen(
    dir: Option<PathBuf>,
    mode: Option<Mode>,
) -> Result<Option<(PathBuf, WeatherSetup)>, String> {
    match (dir, mode) {
        (Some(dir), mode) => Ok(Some((dir, WeatherSetup::new(mode.unwrap_or(DEFAULT_MODE))))),
        (None, None) => Ok(None),
        (None, Some(_)) => Err("--weather-mode needs --weather".into()),
    }
}

/// What a run that draws weather is given, as its log holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct WeatherSetup {
    pub mode: Mode,
    /// The age past which the layer is stale, seconds.
    pub stale_s: u32,
    /// The rectangles the engine sends and the display has room for.
    pub max_cells: u32,
}

impl WeatherSetup {
    /// The defaults for `mode`.
    pub fn new(mode: Mode) -> WeatherSetup {
        let nowhere = Window {
            south_e7: 0,
            west_e7: 0,
            north_e7: 1,
            east_e7: 1,
        };
        let cfg = Config::new(mode, nowhere);
        WeatherSetup {
            mode,
            stale_s: cfg.stale_s,
            max_cells: u32::try_from(cfg.max_cells).unwrap_or(u32::MAX),
        }
    }

    /// The layer's configuration over `window` from `centre`, refused when it is not possible.
    pub(crate) fn config(&self, window: Window, centre: (i32, i32)) -> Result<Config, String> {
        let mut cfg = Config::new(self.mode, window);
        cfg.centre = Some(centre);
        cfg.stale_s = self.stale_s;
        cfg.max_cells = usize::try_from(self.max_cells).map_err(|_| "weather cell budget")?;
        cfg.check().map_err(|e| e.to_string())?;
        Ok(cfg)
    }
}

/// The steps each edge of the map area is walked in; even, so its middle is one of them.
const EDGE_STEPS: i64 = 32;

/// Half a source point of the product and a little, 1e-7 degree: a window this much wider than the
/// map takes in every point whose own area reaches into it, not only those centred on it.
const HALF_POINT_E7: i64 = 51_000;

/// The window that holds the map area of the picture `p` draws: the bounds of the positions under
/// its edge, with a margin of a two-hundredth for what lies between the steps and half a source point. An edge off the
/// globe gives the whole of it; a picture over a pole or the antimeridian takes every longitude.
pub(crate) fn window_of(p: &Projection) -> Window {
    const LAT: i64 = 900_000_000;
    const LON: i64 = 1_800_000_000;
    let whole = Window {
        south_e7: -900_000_000,
        west_e7: -1_800_000_000,
        north_e7: 900_000_000,
        east_e7: 1_800_000_000,
    };
    let (right, top, bottom) = (
        i64::from(p.width) * 16,
        i64::from(p.top_inset) * 16,
        i64::from(p.height) * 16,
    );
    let at = |from: i64, to: i64, step: i64| from + (to - from) * step / EDGE_STEPS;
    // Once around the edge, so that neighbours in the walk are neighbours on the picture.
    let walk = (0..EDGE_STEPS)
        .map(|i| (at(0, right, i), top))
        .chain((0..EDGE_STEPS).map(|i| (right, at(top, bottom, i))))
        .chain((0..EDGE_STEPS).map(|i| (at(right, 0, i), bottom)))
        .chain((0..=EDGE_STEPS).map(|i| (0, at(bottom, top, i))));
    let (mut south, mut north, mut west, mut east) = (LAT, -LAT, LON, -LON);
    let (mut last, mut all_lon) = (None, false);
    for (x, y) in walk {
        let (Ok(x), Ok(y)) = (i32::try_from(x), i32::try_from(y)) else {
            return whole;
        };
        let Some((lat, lon)) = unproject(p, x, y) else {
            return whole;
        };
        let (lat, lon) = (i64::from(lat), i64::from(lon));
        all_lon |= last.is_some_and(|l: i64| (lon - l).abs() > LON);
        last = Some(lon);
        (south, north) = (south.min(lat), north.max(lat));
        (west, east) = (west.min(lon), east.max(lon));
    }
    let (tall, wide) = (
        (north - south) / 200 + HALF_POINT_E7,
        (east - west) / 200 + HALF_POINT_E7,
    );
    (south, north) = (south - tall, north + tall);
    (west, east) = (west - wide, east + wide);
    // A pole on the map is inside the edge, not on it.
    for pole in [-LAT, LAT] {
        let inside = i32::try_from(pole)
            .ok()
            .and_then(|lat| project(p, lat, p.centre_lon_e7))
            .is_some_and(|(x, y)| {
                (0..=right).contains(&i64::from(x)) && (top..=bottom).contains(&i64::from(y))
            });
        if inside {
            all_lon = true;
            (south, north) = (south.min(pole), north.max(pole));
        }
    }
    if all_lon {
        (west, east) = (-LON, LON);
    }
    let e7 = |v: i64, bound: i64| i32::try_from(v.clamp(-bound, bound)).unwrap_or_default();
    Window {
        south_e7: e7(south, LAT),
        west_e7: e7(west, LON),
        north_e7: e7(north, LAT),
        east_e7: e7(east, LON),
    }
}

/// What the scope holds of the weather between frames.
#[derive(Clone, Debug)]
// A7.2: cold struct, size guard waived; one per scope.
pub(crate) struct WeatherState {
    pub feed: WeatherFeed,
    /// The layer of the last frame made.
    pub layer: Option<Layer>,
}

/// A file of the watched directory, as the log names it. A file too long to read has no digest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct WeatherFile {
    pub size: u64,
    pub sha256: [u8; 32],
    /// Whether its bytes were put in the store beside the log.
    pub stored: bool,
}

/// What the engine is given beside a file's record: the grid the reading thread decoded, or in a
/// replay the store to read it from.
#[derive(Clone, Debug, Default)]
// A7.2: cold struct, size guard waived; one per scope.
pub(crate) struct WeatherInput {
    pub staged: Option<([u8; 32], Decoded)>,
    pub replay: Option<WeatherReplay>,
}

pub use crate::weather_watch::{store_of, WeatherEvent, WeatherReplay, WeatherWatch};

/// The record of what the directory gave, with a file's grid staged for the engine.
pub(crate) fn take(
    runtime: &mut crate::runtime::RegionalRuntime,
    event: WeatherEvent,
) -> crate::input_log::LogInput {
    match event {
        WeatherEvent::File(file, decoded) => {
            if let Some(decoded) = decoded {
                crate::runtime::regional_stage_weather(runtime, file.sha256, decoded);
            }
            crate::input_log::LogInput::WeatherFile(file)
        }
        WeatherEvent::Trouble(trouble, on) => {
            crate::input_log::LogInput::WeatherTrouble { trouble, on }
        }
    }
}

/// The weather records applied. What is said of a file is its record's alone, so that a replay
/// that cannot have the file says the same.
pub(crate) fn apply(
    runtime: &mut crate::runtime::RegionalRuntime,
    input: &crate::input_log::LogInput,
) -> crate::input_log::Applied {
    use crate::input_log::LogInput;
    crate::input_log::done_evidence(match input {
        LogInput::WeatherSetup(setup) => crate::runtime::regional_enable_weather(runtime, *setup)
            .map(|()| "weather layer on".to_owned()),
        LogInput::WeatherFile(file) => crate::runtime::regional_offer_weather(runtime, file)
            .map(|()| format!("weather file {}", oa_sha256::to_hex(&file.sha256))),
        LogInput::WeatherTrouble { trouble, on } => {
            crate::runtime::regional_weather_trouble(runtime, *trouble, *on)
                .map(|()| format!("weather trouble {} {}", *trouble as u8, u8::from(*on)))
        }
        _ => Err("not a weather record".into()),
    })
}

/// A watched folder's record applied by a session that keeps no log.
pub(crate) fn apply_unlogged(
    runtime: &mut crate::runtime::RegionalRuntime,
    input: &crate::input_log::LogInput,
) -> Result<(), String> {
    let applied = match input {
        crate::input_log::LogInput::Metar(record) => {
            return crate::msaw_bridge::altimeter::apply(runtime, record).map(|_| ());
        }
        crate::input_log::LogInput::Notam(record) => {
            return crate::notam_sua::apply(runtime, record).map(|_| ());
        }
        _ => apply(runtime, input),
    };
    match applied.evidence {
        crate::input_log::Evidence::Refused(why) => Err(why),
        _ => Ok(()),
    }
}

/// Gives the engine what the watched folders have at `receipt_ns`, before the cutoff whose frame
/// shows it, through the input log when there is one: the weather directory (OA-WX-021) and the
/// altimeter folder of the MSAW files (OA-MSAW-094) and the notice folder of the area file
/// (OA-DSP-204). The run is a recorded one and waits for them.
pub(crate) fn feed(
    watch: Option<&mut WeatherWatch>,
    runtime: &mut crate::runtime::RegionalRuntime,
    mut log: Option<&mut crate::input_log_file::FileLog>,
    receipt_ns: i64,
) -> Result<(), String> {
    let found = watch.map(|watch| watch.before_cutoff(receipt_ns));
    let mut inputs: Vec<_> = found
        .into_iter()
        .flatten()
        .map(|event| take(runtime, event))
        .collect();
    let path = log
        .as_deref()
        .and_then(|log| log.path().map(std::path::Path::to_owned));
    inputs.extend(crate::msaw_bridge::altimeter::poll(
        runtime,
        receipt_ns,
        path.as_deref(),
        true,
    ));
    inputs.extend(crate::notam_sua::poll(
        runtime,
        receipt_ns,
        path.as_deref(),
        true,
    ));
    for input in inputs {
        match log.as_deref_mut() {
            Some(log) => {
                log.apply_strict(runtime, &input)?;
            }
            None => apply_unlogged(runtime, &input)?,
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "weather_tests.rs"]
mod tests;
