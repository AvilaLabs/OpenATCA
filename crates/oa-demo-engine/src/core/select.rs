//! Class: core (RULESET B1, B7). How the recorded demo picks, shows and names an aircraft (OA-DEMO-019, OA-DSP-160):
//! where a click lands (the symbol, or anywhere on the data block), which of two aircraft under the cursor it takes,
//! the box and the hover mark, the words of the selection, the flight identifiers an entry may name an aircraft by
//! (the callsign or the computer ID of the block), and who owns an aircraft. Nothing here draws a frame the page
//! has not asked for: a hover is state of the page and is never logged, so a log replays to the same frames.

extern crate alloc;
use super::handoff::Handoff;
use super::{
    callsign_text, point_in_ring, text_at, text_bounds, DemoEngine, DisplayError, LabelBounds,
    NO_ALT, TARGET_PICK_RADIUS_PX,
};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use oa_display::core::flyout::{dwell_keeps, DWELL_MARGIN_PX};
use oa_display::core::{
    interaction,
    list::{push_line, push_text},
    palette,
    project::project,
    traffic::{alt_text, cid_of, on_map, Ownership, LAYER_BLOCK},
};

/// Where an aircraft was drawn in the last frame, in pixels: its symbol, and its data block when it has one.
#[derive(Clone, Copy, Debug)]
// A7.2: cold struct, one per aircraft of a frame.
pub(super) struct DrawnAircraft {
    pub address: u32,
    pub symbol: (i32, i32),
    pub block: Option<[i32; 4]>,
    /// The box of the altitude field of the block, its second row.
    pub alt_row: Option<[i32; 4]>,
    /// The box of the rows under the altitude field, the fourth line's zone (OA-UI-031).
    pub fourth_zone: Option<[i32; 4]>,
}

/// An aircraft of a frame as the tests read it: its address, its symbol and its block's box `[x0, y0, x1, y1]`.
pub type AircraftMark = (u32, (i32, i32), Option<[i32; 4]>);

/// Clicks this near each other, pixels, are the same spot.
const SAME_SPOT_PX: i32 = 2;
/// The half-size of the box about a selected symbol, pixels.
const SYMBOL_BOX_PX: i32 = 11;
/// The layer of the box and the hover mark: with the data blocks, drawn after them.
const MARK_LAYER: u8 = LAYER_BLOCK;
/// Lines the marks add to a frame: a block box and a symbol box for the selection and for the hover.
pub(super) const MARK_LINES: usize = 16;
/// Room for the selection words that replace the product's.
pub(super) const SELECTION_TEXT_BYTES: usize = 64;

impl DemoEngine {
    /// Notes where each aircraft of the frame was drawn: `blocks` are the boxes the placement gave the data
    /// blocks, by the index of their target.
    pub(super) fn note_drawn(&mut self, blocks: &[(usize, LabelBounds)]) {
        self.drawn_aircraft.clear();
        for (ix, (view, &(lat, lon))) in self
            .target_views
            .iter()
            .zip(&self.target_positions)
            .enumerate()
        {
            if !on_map(&self.projection, lat, lon) {
                continue;
            }
            let Some((x16, y16)) = project(&self.projection, lat, lon) else {
                continue;
            };
            let block = blocks
                .iter()
                .find(|(source, _)| *source == ix)
                .map(|(_, b)| [b.x0, b.y0, b.x1, b.y1]);
            let (alt_row, fourth_zone) = block.map_or((None, None), |b| self.block_fields(&b));
            self.drawn_aircraft.push(DrawnAircraft {
                address: view.address,
                symbol: (x16 / 16, y16 / 16),
                block,
                alt_row,
                fourth_zone,
            });
        }
    }

    /// The altitude field and the rows under it of a data block just placed: the block's own text rows inside its box, the
    /// alert tag row left out, the second of them the altitude and the rest the fourth line's zone.
    fn block_fields(&self, block: &[i32; 4]) -> (Option<[i32; 4]>, Option<[i32; 4]>) {
        let list = &self.display_list;
        let mut rows: Vec<[i32; 4]> = Vec::new();
        for n in 0..list.texts.x.len() {
            if list.texts.layer.get(n) != Some(&LAYER_BLOCK) {
                continue;
            }
            let text = text_at(list, n);
            if text.is_empty() || oa_display::core::traffic::is_alert_tag_line(text) {
                continue;
            }
            let b = text_bounds(list, n, n + 1);
            if b.x0 >= block[0] - 2
                && b.x1 <= block[2] + 2
                && b.y0 >= block[1] - 2
                && b.y1 <= block[3] + 2
            {
                rows.push([b.x0, b.y0, b.x1, b.y1]);
            }
        }
        rows.sort_unstable_by_key(|r| (r[1], r[0]));
        // The rows of one block share a left edge; a row of another block that overlaps this one does not.
        let left = rows.first().map(|r| r[0]);
        rows.retain(|r| Some(r[0]) == left);
        let (Some(alt), Some(first)) = (rows.get(1).copied(), rows.get(2).copied()) else {
            return (
                rows.get(1)
                    .copied()
                    .map(|r| [block[0], r[1], block[2], r[3]]),
                None,
            );
        };
        let last = rows.last().copied().unwrap_or(first);
        (
            Some([block[0], alt[1], block[2], alt[3]]),
            Some([block[0], first[1], block[2], last[3]]),
        )
    }

    /// The aircraft under a pixel, nearest first, as (squared distance, address): one whose symbol is within the
    /// pick radius of it, or whose data block it is on. The distance is to the middle of what was hit.
    fn aircraft_at(&self, x: i32, y: i32) -> Vec<(i64, u32)> {
        let radius = i64::from(TARGET_PICK_RADIUS_PX);
        let mut found: Vec<(i64, u32)> = Vec::new();
        for aircraft in &self.drawn_aircraft {
            let near = |dx: i64, dy: i64| dx * dx + dy * dy;
            let mut best: Option<i64> = None;
            let (dx, dy) = (
                i64::from(x) - i64::from(aircraft.symbol.0),
                i64::from(y) - i64::from(aircraft.symbol.1),
            );
            if dx.abs() <= radius && dy.abs() <= radius && near(dx, dy) <= radius * radius {
                best = Some(near(dx, dy));
            }
            if let Some([x0, y0, x1, y1]) = aircraft.block {
                if (x0..x1).contains(&x) && (y0..y1).contains(&y) {
                    let (mx, my) = (
                        i64::from(x) - i64::from(x0 + x1) / 2,
                        i64::from(y) - i64::from(y0 + y1) / 2,
                    );
                    let d = near(mx, my);
                    best = Some(best.map_or(d, |old| old.min(d)));
                }
            }
            if let Some(d) = best {
                found.push((d, aircraft.address));
            }
        }
        found.sort_unstable();
        found
    }

    /// Every aircraft under a pixel, nearest first: what a click there could take.
    pub fn aircraft_under(&self, x: i32, y: i32) -> Vec<u32> {
        self.aircraft_at(x, y).into_iter().map(|(_, a)| a).collect()
    }

    /// Where each aircraft of the last frame was drawn: its address, its symbol and its data block's box
    /// `[x0, y0, x1, y1]` in pixels, when it has one.
    pub fn drawn_aircraft(&self) -> Vec<AircraftMark> {
        self.drawn_aircraft
            .iter()
            .map(|a| (a.address, a.symbol, a.block))
            .collect()
    }

    /// The room the frame's display list was made with.
    pub fn list_caps(&self) -> oa_display::core::list::ListCaps {
        self.display_list.caps
    }

    /// The selected aircraft, if there is one.
    pub fn selected_address(&self) -> Option<u32> {
        interaction::selected_address(&self.interaction)
    }

    /// The address of the aircraft a click at this pixel would select, if there is one: the nearer of two.
    pub fn pick_address(&self, x: i32, y: i32) -> Option<u32> {
        self.aircraft_at(x, y).first().map(|&(_, address)| address)
    }

    /// The aircraft a click at this pixel selects. It is the nearest; a second click on the same spot as the last
    /// takes the next one under the cursor when the selected one is the nearest, and so on round.
    pub fn pick_for_click(&mut self, x: i32, y: i32) -> Option<u32> {
        let found = self.aircraft_at(x, y);
        let same_spot = self.last_click.is_some_and(|(lx, ly)| {
            (lx - x).abs() <= SAME_SPOT_PX && (ly - y).abs() <= SAME_SPOT_PX
        });
        self.last_click = Some((x, y));
        let selected = interaction::selected_address(&self.interaction);
        if same_spot {
            if let Some(at) = found.iter().position(|&(_, a)| Some(a) == selected) {
                return found.get((at + 1) % found.len()).map(|&(_, a)| a);
            }
        }
        found.first().map(|&(_, address)| address)
    }

    /// The pointer is over this pixel of the frame, or off it (a pixel off the frame): the aircraft there is
    /// marked in the next frame. Nothing is logged.
    ///
    /// Dwell lock (OA-UI-035): a block that is held keeps its mark while the pointer is on nothing else and within
    /// [`DWELL_MARGIN_PX`] of its box, so a pointer that strays a little off the block does not lose it.
    pub fn set_hover(&mut self, x: i32, y: i32) {
        let picked = self.pick_address(x, y);
        if picked.is_none() && x >= 0 && y >= 0 {
            let held = self
                .hover
                .and_then(|h| self.drawn_aircraft.iter().find(|a| a.address == h));
            if held.is_some_and(|a| {
                a.block
                    .is_some_and(|b| dwell_keeps(&b, DWELL_MARGIN_PX, x, y))
                    || dwell_keeps(&super::flyout::symbol_box(a), DWELL_MARGIN_PX, x, y)
            }) {
                return;
            }
        }
        self.hover = picked;
    }

    /// The box of the selected aircraft and the mark of the one the pointer is on, over the data blocks.
    pub(super) fn draw_selection_marks(&mut self) -> Result<(), DisplayError> {
        let selected = interaction::selected_address(&self.interaction);
        for (address, colour) in [
            (
                self.hover.filter(|h| Some(*h) != selected),
                palette::DIM_TEXT,
            ),
            (selected, palette::TEXT),
        ] {
            let Some(address) = address else { continue };
            let Some(aircraft) = self.drawn_aircraft.iter().find(|a| a.address == address) else {
                continue;
            };
            let mut boxes = Vec::with_capacity(2);
            let (sx, sy) = aircraft.symbol;
            boxes.push([
                sx - SYMBOL_BOX_PX,
                sy - SYMBOL_BOX_PX,
                sx + SYMBOL_BOX_PX,
                sy + SYMBOL_BOX_PX,
            ]);
            if let Some([x0, y0, x1, y1]) = aircraft.block {
                boxes.push([x0 - 2, y0 - 1, x1 + 2, y1 + 1]);
            }
            for [x0, y0, x1, y1] in boxes {
                let corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, y0)];
                for edge in corners.windows(2) {
                    let [a, b] = edge else { continue };
                    push_line(
                        &mut self.display_list,
                        (a.0 * 16, a.1 * 16),
                        (b.0 * 16, b.1 * 16),
                        colour,
                        MARK_LAYER,
                    )?;
                }
            }
        }
        Ok(())
    }

    /// The product writes the selection as `SELECT FLT` and the six hex digits of the address. The demo says the
    /// callsign, the altitude and the type: the row is blanked and written again where it was.
    pub(super) fn retitle_selection(&mut self) -> Result<(), DisplayError> {
        let Some(address) = interaction::selected_address(&self.interaction) else {
            return Ok(());
        };
        let list = &mut self.display_list;
        let Some(row) =
            (0..list.texts.x.len()).find(|&n| text_at(list, n).starts_with("SELECT FLT "))
        else {
            return Ok(());
        };
        let place = (
            list.texts.x.get(row).copied().unwrap_or(0),
            list.texts.y.get(row).copied().unwrap_or(0),
        );
        let (size, align, colour, layer) = (
            list.texts.size.get(row).copied().unwrap_or(10),
            list.texts.align.get(row).copied().unwrap_or(0),
            list.texts.colour.get(row).copied().unwrap_or(0),
            list.texts.layer.get(row).copied().unwrap_or(0),
        );
        if let Some(len) = list.texts.len.get_mut(row) {
            *len = 0;
        }
        let mut words = String::from("SELECT ");
        words.push_str(&self.selection_text(address));
        push_text(
            &mut self.display_list,
            place,
            size,
            align,
            colour,
            layer,
            &words,
        )
    }

    /// The name of an aircraft for the controller: its callsign, or when it has none its computer ID. Never the
    /// address.
    pub(super) fn name_of(&self, address: u32) -> String {
        let callsign = self
            .index_of_address(address)
            .and_then(|ix| self.histories.get(ix))
            .map(|h| callsign_text(&h.callsign))
            .unwrap_or_default();
        if callsign.is_empty() {
            let cid = cid_of(address);
            format!("CID {}", String::from_utf8_lossy(&cid))
        } else {
            callsign
        }
    }

    /// What the selection says: the callsign, the altitude in hundreds of feet and the type of the plan.
    pub(super) fn selection_text(&self, address: u32) -> String {
        let mut text = self.name_of(address);
        let alt = self
            .target_views
            .iter()
            .position(|v| v.address == address)
            .and_then(|ix| self.target_alts.get(ix))
            .copied()
            .unwrap_or(NO_ALT);
        let mut digits = oa_display::core::text::text_new();
        alt_text(&mut digits, alt);
        text.push(' ');
        text.push_str(oa_display::core::text::text_str(&digits));
        if let Some(kind) = self
            .plans
            .binary_search_by_key(&address, |p| p.address)
            .ok()
            .and_then(|n| self.plans.get(n))
            .map(|p| p.aircraft_type.as_str())
            .filter(|k| !k.is_empty())
        {
            text.push(' ');
            text.push_str(kind);
        }
        text
    }

    /// The aircraft an entry names: by callsign, or by the computer ID of its block. The callsign comes first, and an
    /// ID that two aircraft of the scope share is refused, with what to type instead.
    pub(super) fn resolve_flid(&self, word: &str) -> Result<u32, String> {
        let word = word.trim();
        let mut by_id: Vec<u32> = Vec::new();
        for view in &self.target_views {
            if self.name_of(view.address) == word {
                return Ok(view.address);
            }
            if word.len() == 3 && cid_of(view.address) == *word.as_bytes() {
                by_id.push(view.address);
            }
        }
        // A flight a handoff has touched is still this position's to enter when its block is off the frame.
        if by_id.is_empty() {
            let held = self.histories.iter().find(|h| {
                h.present
                    && self.handoffs.get(h.address).is_some()
                    && callsign_text(&h.callsign) == word
            });
            if let Some(h) = held {
                return Ok(h.address);
            }
        }
        match by_id.as_slice() {
            [] => Err(format!("NO AIRCRAFT {word} ON THE SCOPE")),
            [one] => Ok(*one),
            many => Err(format!(
                "{} AIRCRAFT HAVE ID {word}; TYPE THE CALLSIGN",
                many.len()
            )),
        }
    }

    /// Who owns an aircraft: the handoff table when a handoff has touched it, otherwise the sector, its ring and
    /// its band, as the blocks are drawn.
    pub fn owner_of(&self, address: u32) -> Ownership {
        if let Some(state) = self.handoffs.get(address) {
            return state.ownership();
        }
        // A demo with no sector draws no ownership: every aircraft is the controller's.
        if self.sector_ring.is_empty() {
            return Ownership::Owned;
        }
        let Some(ix) = self.target_views.iter().position(|v| v.address == address) else {
            return Ownership::NotOwned;
        };
        let (Some(&(lat, lon)), Some(&alt)) =
            (self.target_positions.get(ix), self.target_alts.get(ix))
        else {
            return Ownership::NotOwned;
        };
        let (floor, ceiling) = self.sector_position.band_ft();
        if alt != NO_ALT
            && (floor..=ceiling).contains(&alt)
            && point_in_ring(&self.sector_ring, lat, lon)
        {
            Ownership::Owned
        } else {
            Ownership::NotOwned
        }
    }

    /// Whether this position may change an aircraft: the product's own refusal is `FLIGHT NOT OWNED BY THIS
    /// POSITION` (`oa-workstation`), and the refusal here says it, why, and what to do next.
    pub(super) fn require_owned(&self, address: u32) -> Result<(), String> {
        if self.owner_of(address) == Ownership::Owned {
            return Ok(());
        }
        let name = self.name_of(address);
        let why = match self.handoffs.get(address) {
            Some(Handoff::OfferedToUs(unit)) => {
                format!("{} OFFERED IT. ENTER {name} TO ACCEPT", unit.name())
            }
            Some(Handoff::Held(unit)) => {
                format!("{} HOLDS IT. ACCEPT IT WHEN THEY OFFER IT", unit.name())
            }
            Some(Handoff::Given(unit)) => format!("{} HAS IT NOW", unit.name()),
            _ => String::from("ASK ITS OWNER FOR A HANDOFF. NO POINT-OUT ENTRY HERE"),
        };
        Err(format!("{name} NOT OWNED BY THIS POSITION. {why}"))
    }
}
