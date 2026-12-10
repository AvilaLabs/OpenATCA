//! Bounded scalar-only FFI exports for the web demo. This is the sole source file of the crate
//! permitted to contain C ABI export attributes; it uses no unsafe operation or pointer
//! dereference. Pointers leave only as integers packed with a length, and nothing enters as one:
//! the page types, clicks and feeds a replay log byte by byte.
#![allow(unsafe_code)] // RULESET A0: only the fixed ws_* extern names below use ABI export attributes.

use core::cell::RefCell;
use oa_demo_engine::web::{self, Assets, WebDemo};
use oa_demo_engine::{EngineError, InputLog};

const ABI_INPUT_ERROR: i32 = -10;
const ABI_STATE_ERROR: i32 = -127;
const FRAME_WIDTH: i32 = 960;
const FRAME_HEIGHT: i32 = 960;

// The pinned public traffic cut of the Denver evaluation sector (validation/demo-cut/PIN); the engine
// refuses any other bytes, so a changed file fails the first start.
static CUT: &[u8] = include_bytes!("../../../validation/demo-cut/denver-evaluation-sector-1.oadc");
const CUT_SHA256: [u8; 32] = [
    0x5b, 0x30, 0x0d, 0x10, 0xea, 0xae, 0x2a, 0xbf, 0xd7, 0x2f, 0x51, 0x70, 0x64, 0x2c, 0x8e, 0x13,
    0x06, 0xe6, 0xa1, 0xa9, 0x9b, 0xc4, 0x4d, 0x31, 0xc9, 0xfd, 0x1a, 0x7d, 0xf8, 0xf7, 0x62, 0x09,
];

// The pinned sector asset: our own sector inside Denver Center, drawn from NASR, and the synthetic flight plans of
// the cut's aircraft (validation/demo-cut/PIN). The engine refuses any other bytes, and a sector made for another cut.
static SECTOR: &[u8] = include_bytes!("../../../validation/demo-cut/denver-sector-1.oads");
const SECTOR_SHA256: [u8; 32] = [
    0xea, 0x0f, 0x05, 0xf2, 0x9b, 0x7a, 0xd6, 0x59, 0xdd, 0x2f, 0xbe, 0xd9, 0x68, 0xe4, 0xb5, 0x59,
    0x21, 0xfe, 0xcf, 0xb9, 0x83, 0x78, 0x94, 0x17, 0x9b, 0xad, 0x65, 0xf1, 0x01, 0x50, 0x5b, 0xcf,
];

// The pinned terrain of the terrain warning: the highest ground of the Denver circle from twelve USGS 3DEP tiles and the
// Colorado obstacles of the FAA Digital Obstacle File (validation/demo-cut/PIN, `.github/scripts/demo_terrain.py`).
static TERRAIN: &[u8] = include_bytes!("../../../validation/demo-cut/denver-terrain-1.oadt");
const TERRAIN_SHA256: [u8; 32] = [
    0xad, 0x02, 0xad, 0xdf, 0x04, 0xf7, 0x30, 0x15, 0x40, 0x28, 0x26, 0xba, 0x66, 0x3c, 0x84, 0xf3,
    0x4f, 0x62, 0xcd, 0x7a, 0x1f, 0xbc, 0x73, 0x7b, 0x6f, 0x96, 0x4c, 0x1c, 0xae, 0x49, 0x46, 0x48,
];

/// The three assets as the engine takes them. A function and not a constant, so that the bytes are not copied into the module a second time.
fn assets() -> Assets<'static> {
    Assets {
        cut: CUT,
        cut_sha256: CUT_SHA256,
        sector: SECTOR,
        sector_sha256: SECTOR_SHA256,
        terrain: TERRAIN,
        terrain_sha256: TERRAIN_SHA256,
    }
}

struct State {
    demo: Option<Box<WebDemo>>,
    log_bytes: Vec<u8>,
    guide_text: String,
    flight_text: String,
    entry_text: String,
    replay_bytes: Vec<u8>,
    digests: Vec<[u8; 32]>,
}

thread_local! {
    static STATE: RefCell<State> = const {
        RefCell::new(State {
            demo: None,
            log_bytes: Vec::new(),
            guide_text: String::new(),
            flight_text: String::new(),
            entry_text: String::new(),
            replay_bytes: Vec::new(),
            digests: Vec::new(),
        })
    };
}

fn with_state<T>(f: impl FnOnce(&mut State) -> T) -> Option<T> {
    STATE.with(|cell| cell.try_borrow_mut().ok().map(|mut state| f(&mut state)))
}

fn status(result: Result<(), EngineError>) -> i32 {
    result.map_or_else(|error| error.status_code(), |()| 0)
}

fn with_demo(f: impl FnOnce(&mut WebDemo) -> Result<(), EngineError>) -> i32 {
    with_state(|state| {
        state
            .demo
            .as_mut()
            .map_or(ABI_STATE_ERROR, |demo| status(f(demo)))
    })
    .unwrap_or(ABI_STATE_ERROR)
}

/// A linear-memory offset and a length in one value; zero when either does not fit in 32 bits.
fn packed(ptr: usize, len: usize) -> u64 {
    match (u32::try_from(ptr), u32::try_from(len)) {
        (Ok(offset), Ok(length)) => (u64::from(offset) << 32) | u64::from(length),
        _ => 0,
    }
}

fn packed_str(text: &str) -> u64 {
    packed(text.as_ptr() as usize, text.len())
}

fn seconds(ms: u64) -> u32 {
    u32::try_from(ms / 1000).unwrap_or(u32::MAX)
}

/// Starts a choice (0 free play, 1 to 3 the scenarios, plus 4 for LOW or 8 for HIGH), replacing the one running.
#[no_mangle]
pub extern "C" fn ws_start(choice: u32) -> i32 {
    with_state(|state| {
        state.demo = None;
        match WebDemo::new(&assets(), choice) {
            Ok(demo) => {
                state.demo = Some(Box::new(demo));
                0
            }
            Err(error) => error.status_code(),
        }
    })
    .unwrap_or(ABI_STATE_ERROR)
}

/// Runs one second of session time: 0, or 1 when the choice has ended.
#[no_mangle]
pub extern "C" fn ws_step() -> i32 {
    with_state(|state| match state.demo.as_mut().map(|demo| demo.step()) {
        Some(Ok(ended)) => i32::from(ended),
        Some(Err(error)) => error.status_code(),
        None => ABI_STATE_ERROR,
    })
    .unwrap_or(ABI_STATE_ERROR)
}

/// One key of the entry line or a view key; `shift` and `ctrl` are each 0 or 1. Ctrl with R recalls the last line entered,
/// and Ctrl with the left and right arrows moves the cursor.
#[no_mangle]
pub extern "C" fn ws_key(hid_usage: u32, shift: u32, ctrl: u32) -> i32 {
    if shift > 1 || ctrl > 1 {
        return ABI_INPUT_ERROR;
    }
    with_demo(|demo| demo.key(hid_usage, shift | (ctrl << 1)))
}

/// How much of the toolbar is drawn: 0 off, 1 folded to its row, 2 open. 0 when set; nonzero for another value or with no
/// session. The page opens it at start; nothing is logged.
#[no_mangle]
pub extern "C" fn ws_set_toolbar(mode: u32) -> u32 {
    with_state(|state| match (state.demo.as_mut(), mode) {
        (None, _) => 2,
        (Some(demo), 0) => {
            demo.set_toolbar_mode(web::ToolbarMode::Off);
            0
        }
        (Some(demo), 1) => {
            demo.set_toolbar_mode(web::ToolbarMode::Folded);
            0
        }
        (Some(demo), 2) => {
            demo.set_toolbar_mode(web::ToolbarMode::Open);
            0
        }
        (Some(_), _) => 1,
    })
    .unwrap_or(2)
}

/// Enter on the entry line.
#[no_mangle]
pub extern "C" fn ws_submit() -> i32 {
    with_demo(WebDemo::submit)
}

/// A click at a pixel of the 960 by 960 frame.
#[no_mangle]
pub extern "C" fn ws_click(x: i32, y: i32) -> i32 {
    if !(0..FRAME_WIDTH).contains(&x) || !(0..FRAME_HEIGHT).contains(&y) {
        return ABI_INPUT_ERROR;
    }
    with_demo(|demo| demo.click(x, y))
}

/// The pointer is over a pixel of the 960 by 960 frame, or a pixel off it when it has left: the aircraft there is
/// marked in the next frame. Nothing is logged.
#[no_mangle]
pub extern "C" fn ws_hover(x: i32, y: i32) -> i32 {
    with_demo(|demo| {
        demo.hover(x, y);
        Ok(())
    })
}

/// Switches a failure drill (1 the surveillance feed, 2 the tracker, 3 conflict alert) on (`on` 1) or off (`on` 0).
/// It is logged as an entry and replays.
#[no_mangle]
pub extern "C" fn ws_drill(kind: u32, on: u32) -> i32 {
    if on > 1 {
        return ABI_INPUT_ERROR;
    }
    with_demo(|demo| demo.drill(kind, on == 1))
}

/// The drills switched on, one bit each (bit 0 the feed, bit 1 the tracker, bit 2 conflict alert); 0 with no session.
#[no_mangle]
pub extern "C" fn ws_drills() -> u32 {
    with_state(|state| {
        state
            .demo
            .as_ref()
            .map_or(0, |demo| u32::from(demo.drills()))
    })
    .unwrap_or(0)
}

/// How many characters of the entry line are typed and not yet entered; 0 with no session.
#[no_mangle]
pub extern "C" fn ws_entry_len() -> u32 {
    with_state(|state| {
        state.demo.as_ref().map_or(0, |demo| {
            u32::try_from(demo.entry_len()).unwrap_or(u32::MAX)
        })
    })
    .unwrap_or(0)
}

/// Sets the text size of the scope, percent of today's: 100, 125, 150, 175 or 200. 0 when set; nonzero when the value is not
/// a step, or the step does not fit the frame, or there is no session (the size is then as it was). Nothing is logged.
#[no_mangle]
pub extern "C" fn ws_set_text_percent(percent: u32) -> u32 {
    let Ok(percent) = u16::try_from(percent) else {
        return 1;
    };
    with_state(|state| {
        state
            .demo
            .as_mut()
            .map_or(2, |demo| u32::from(demo.set_text_percent(percent).is_err()))
    })
    .unwrap_or(2)
}

/// The text size of the scope, percent of today's; 0 with no session.
#[no_mangle]
pub extern "C" fn ws_text_percent() -> u32 {
    with_state(|state| {
        state
            .demo
            .as_ref()
            .map_or(0, |demo| u32::from(demo.text_percent()))
    })
    .unwrap_or(0)
}

/// Where each part of the last frame drawn is, as lines of text at a packed offset and length, for the guide layer.
#[no_mangle]
pub extern "C" fn ws_guide() -> u64 {
    with_state(|state| {
        state.guide_text = state
            .demo
            .as_ref()
            .map(|demo| demo.guide())
            .unwrap_or_default();
        packed_str(&state.guide_text)
    })
    .unwrap_or(0)
}

/// Draws the scope; the RGBA pixels as a packed offset and length, or zero.
#[no_mangle]
pub extern "C" fn ws_render() -> u64 {
    with_state(|state| {
        let demo = state.demo.as_mut()?;
        let pixels = demo.render().ok()?;
        Some(packed(pixels.as_ptr() as usize, pixels.len()))
    })
    .flatten()
    .unwrap_or(0)
}

/// Session seconds reached.
#[no_mangle]
pub extern "C" fn ws_now_s() -> u32 {
    with_state(|state| state.demo.as_ref().map_or(0, |demo| seconds(demo.now_ms()))).unwrap_or(0)
}

/// Session seconds at which the choice ends.
#[no_mangle]
pub extern "C" fn ws_end_s() -> u32 {
    with_state(|state| state.demo.as_ref().map_or(0, |demo| seconds(demo.end_ms()))).unwrap_or(0)
}

/// The cut's licence line, as text at a packed offset and length.
#[no_mangle]
pub extern "C" fn ws_licence() -> u64 {
    with_state(|state| {
        state
            .demo
            .as_ref()
            .map_or(0, |demo| packed_str(demo.licence()))
    })
    .unwrap_or(0)
}

/// The title (kind 0), the brief (kind 1) or the position name (kind 2) of a choice, as text at a packed offset
/// and length. Kinds 3 to 6 are the running session's console band for the page's own console: the entry line as
/// typed (3), the answer to the last entry (4), the answer before it (5) and the selected aircraft's flight data, four
/// lines (6); `choice` is then not read. Kinds 7 to 9 are the entry line's mode and cursor and the flyout: `INS` in insert
/// mode and empty in overstrike (7), the cursor's place in the line as a decimal number (8), and the flyout that is open
/// as its kind and the aircraft, empty with none (9).
#[no_mangle]
pub extern "C" fn ws_text(kind: u32, choice: u32) -> u64 {
    match kind {
        0 => packed_str(web::title(choice)),
        1 => packed_str(web::brief(choice)),
        2 => packed_str(web::position_name(choice)),
        3 => with_state(|state| {
            state
                .demo
                .as_ref()
                .map_or(0, |demo| packed_str(demo.entry_text()))
        })
        .unwrap_or(0),
        4 => with_state(|state| {
            state
                .demo
                .as_ref()
                .map_or(0, |demo| packed_str(demo.response()))
        })
        .unwrap_or(0),
        5 => with_state(|state| {
            state
                .demo
                .as_ref()
                .map_or(0, |demo| packed_str(demo.earlier_response()))
        })
        .unwrap_or(0),
        6 => with_state(|state| {
            state.flight_text = state
                .demo
                .as_ref()
                .map(|demo| demo.flight_lines())
                .unwrap_or_default();
            packed_str(&state.flight_text)
        })
        .unwrap_or(0),
        7..=9 => with_state(|state| {
            state.entry_text = state
                .demo
                .as_ref()
                .map(|demo| demo.entry_state(kind))
                .unwrap_or_default();
            packed_str(&state.entry_text)
        })
        .unwrap_or(0),
        _ => 0,
    }
}

/// The input log of the running session, encoded, at a packed offset and length.
#[no_mangle]
pub extern "C" fn ws_log() -> u64 {
    with_state(|state| {
        let log = state.demo.as_ref()?.log().encode().ok()?;
        state.log_bytes = log;
        Some(packed(
            state.log_bytes.as_ptr() as usize,
            state.log_bytes.len(),
        ))
    })
    .flatten()
    .unwrap_or(0)
}

/// The reference controller's log for a choice, encoded, at a packed offset and length.
#[no_mangle]
pub extern "C" fn ws_reference_log(choice: u32) -> u64 {
    let Ok(log) = web::reference_log(&assets(), choice) else {
        return 0;
    };
    let Ok(bytes) = log.encode() else {
        return 0;
    };
    with_state(|state| {
        state.log_bytes = bytes;
        packed(state.log_bytes.as_ptr() as usize, state.log_bytes.len())
    })
    .unwrap_or(0)
}

/// Empties the replay buffer and the digests.
#[no_mangle]
pub extern "C" fn ws_replay_reset() -> i32 {
    with_state(|state| {
        state.replay_bytes.clear();
        state.digests.clear();
        0
    })
    .unwrap_or(ABI_STATE_ERROR)
}

/// Adds one byte of an encoded input log to the replay buffer.
#[no_mangle]
pub extern "C" fn ws_replay_byte(byte: u32) -> i32 {
    let Ok(byte) = u8::try_from(byte) else {
        return ABI_INPUT_ERROR;
    };
    with_state(|state| {
        state.replay_bytes.push(byte);
        0
    })
    .unwrap_or(ABI_STATE_ERROR)
}

/// Replays the buffered log on a fresh engine and keeps the frame digests; their count, or a
/// negative status.
#[no_mangle]
pub extern "C" fn ws_replay_run(choice: u32, interval_ms: u32) -> i32 {
    with_state(|state| {
        let Ok(log) = InputLog::decode(&state.replay_bytes) else {
            return ABI_INPUT_ERROR;
        };
        match web::replay_digests(&assets(), choice, &log, u64::from(interval_ms)) {
            Ok(digests) => {
                state.digests = digests;
                i32::try_from(state.digests.len()).unwrap_or(ABI_STATE_ERROR)
            }
            Err(error) => error.status_code(),
        }
    })
    .unwrap_or(ABI_STATE_ERROR)
}

/// Word `word` (0 to 3, big-endian) of digest `index`.
#[no_mangle]
pub extern "C" fn ws_digest_word(index: u32, word: u32) -> u64 {
    with_state(|state| {
        let digest = state.digests.get(usize::try_from(index).ok()?)?;
        let start = usize::try_from(word).ok()?.checked_mul(8)?;
        let bytes = digest.get(start..start.checked_add(8)?)?;
        Some(u64::from_be_bytes(bytes.try_into().ok()?))
    })
    .flatten()
    .unwrap_or(0)
}
