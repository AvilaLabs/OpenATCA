//! The reference display's silence notice (row w2-73, OA-DIF-047, `docs/interface/PRESENTATION_FRAME.md`
//! section 8): when no new frame has come for the silence limit, a band across the top of the frame
//! says the picture is not being updated, with the age of the last frame and what the controller
//! does, and says when an entry made meanwhile is not confirmed. The same band says how many entries
//! an engine that went on did not take. Shell (B3): the caller gives the time; nothing here reads a
//! clock.
//!
//! The notice is a display list of its own, drawn over the scope's list after it
//! (`oa_display::core::raster::rasterize_over_in`), on the highest layers. It is not part of the
//! scope's list, so what the scope draws, however full its tables or however its layers are
//! ordered, cannot cover it or leave no room for it, and the picture the last frame made is not
//! touched: it stays under the band.

use oa_display::core::font::{text_width_units, CAP_HEIGHT};
use oa_display::core::list::{
    list_clear, list_new, push_line_w, push_rect, push_text, DisplayList, ListCaps, ALIGN_CENTRE,
};
use oa_display::core::palette;
use oa_display::core::profile::TEXT_SIZES_TODAY;
use oa_display::core::safety::{LAYER_BANNER, LAYER_BANNER_BG};
use oa_display_interface as dif;

/// Rows of the notice at most: the age words, the entry words and the words of entries not made, each
/// of three pieces between dashes.
const ROWS_MAX: usize = 9;
/// Pixels above and below the text of a row.
const ROW_PAD_PX: i32 = 3;

/// What the display holds for the rule: plain data, one per display.
// A7.2: cold struct, size guard waived (one per display).
pub struct SilenceScreen {
    pub watch: dif::SilenceWatch,
    /// Entries made while the picture was not live, shown as not confirmed.
    pub entries_unanswered: u32,
    /// Entries no engine took, shown until the controller clears them.
    pub entries_not_made: u32,
    /// The notice, over the scope's list; empty while the picture is live.
    pub list: DisplayList,
    /// The words of the notice, one for each message it states, as the list was built from.
    pub messages: Vec<(u16, String)>,
    pub width_px: u32,
}

/// The notice's list for a frame `width_px` wide.
pub fn silence_screen_new(width_px: u32) -> Result<SilenceScreen, String> {
    let list = list_new(ListCaps {
        lines: 1,
        rects: 1,
        circles: 0,
        polylines: 0,
        poly_vertices: 0,
        texts: ROWS_MAX,
        text_bytes: ROWS_MAX * (dif::TEXT_MAX + 1),
    })
    .map_err(|e| e.to_string())?;
    Ok(SilenceScreen {
        watch: dif::SilenceWatch::default(),
        entries_unanswered: 0,
        entries_not_made: 0,
        list,
        messages: Vec::new(),
        width_px,
    })
}

/// Takes a frame the display has drawn, at monotonic `now_ns`. Returns whether it was new: a new
/// frame clears the silence and the entries not confirmed; one that is not (a repeat) changes
/// nothing, and the display plays no sound from it.
pub fn silence_screen_take(
    screen: &mut SilenceScreen,
    now_ns: u64,
    frame: &dif::PresentationFrame,
) -> bool {
    let new = dif::silence_take_frame(&mut screen.watch, now_ns, frame);
    if new {
        screen.entries_unanswered = 0;
    }
    new
}

/// A controller entry made at `now_ns`: while the picture is not live it is shown as not
/// confirmed, because the engine answers an entry in a frame and none can come.
pub fn silence_screen_entry(screen: &mut SilenceScreen, now_ns: u64) {
    if dif::silence_of(&screen.watch, now_ns) != dif::Silence::Live {
        screen.entries_unanswered = screen.entries_unanswered.saturating_add(1);
    }
}

/// Builds the notice for the state at `now_ns` and returns the state.
pub fn silence_screen_refresh(
    screen: &mut SilenceScreen,
    now_ns: u64,
) -> Result<dif::Silence, String> {
    let state = dif::silence_of(&screen.watch, now_ns);
    list_clear(&mut screen.list);
    screen.messages.clear();
    if let Some(first) = dif::silence_words(state) {
        screen.messages.push(first);
        if screen.entries_unanswered > 0 {
            screen.messages.push((
                dif::SILENCE_ENTRY_MSG,
                String::from(dif::SILENCE_ENTRY_WORDS),
            ));
        }
    }
    if screen.entries_not_made > 0 {
        let words = format!("{} {}", screen.entries_not_made, dif::SWITCH_NOT_MADE_WORDS);
        screen.messages.push((dif::SWITCH_NOT_MADE_MSG, words));
    }
    if !screen.messages.is_empty() {
        build(screen)?;
    }
    Ok(state)
}

/// The rows of `words` for a frame `width_px` wide: one row when it fits, otherwise the pieces
/// between its " - " joined from the left while they fit, so no word is left out. A piece that is
/// wider than the frame by itself is a row of its own.
fn rows_of(words: &str, width_px: i64, size: u8) -> Vec<String> {
    let fits = |s: &str| {
        i64::from(text_width_units(s.len())) * i64::from(size) / i64::from(CAP_HEIGHT) <= width_px
    };
    if fits(words) {
        return vec![words.to_owned()];
    }
    let mut rows: Vec<String> = Vec::new();
    for piece in words.split(" - ") {
        match rows.last_mut() {
            Some(row) if fits(&format!("{row} - {piece}")) => {
                row.push_str(" - ");
                row.push_str(piece);
            }
            _ => rows.push(piece.to_owned()),
        }
    }
    rows
}

fn build(screen: &mut SilenceScreen) -> Result<(), String> {
    let size = TEXT_SIZES_TODAY.banner;
    let width = i64::from(screen.width_px);
    let px = |n: i32| n.saturating_mul(16);
    let width_i = i32::try_from(screen.width_px).map_err(|_| "frame width")?;
    let pitch = i32::from(size) + 2 * ROW_PAD_PX;
    let mut at = 0i32;
    let mut rows: Vec<(i32, String)> = Vec::new();
    for (_, words) in &screen.messages {
        for row in rows_of(words, width, size) {
            rows.push((at, row));
            at = at.saturating_add(pitch);
        }
    }
    // The band is opaque, so nothing of the scope shows through the words, and a line under it
    // in the alert colour sets it apart.
    push_rect(
        &mut screen.list,
        (0, 0),
        (px(width_i), px(at)),
        palette::BACKGROUND,
        LAYER_BANNER_BG,
    )
    .map_err(|e| e.to_string())?;
    push_line_w(
        &mut screen.list,
        (0, px(at)),
        (px(width_i), px(at)),
        palette::ALERT,
        LAYER_BANNER,
        2,
    )
    .map_err(|e| e.to_string())?;
    for (top, row) in rows {
        push_text(
            &mut screen.list,
            (px(width_i / 2), px(top + ROW_PAD_PX)),
            size,
            ALIGN_CENTRE,
            palette::ALERT,
            LAYER_BANNER,
            &row,
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// The words the notice put on the screen, one row after another with no separator.
pub fn silence_screen_text(screen: &SilenceScreen) -> &str {
    &screen.list.text
}
