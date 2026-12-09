//! Class: core (RULESET B1, B7). The text size of the scope (OA-DEMO-031): the controller's choice of one of five steps,
//! 100 to 200 percent of the sizes the scope draws today, and what follows from it. Every scope text is drawn at the
//! sizes [`oa_display::core::profile::text_sizes_scaled`] gives; the console band at the bottom of the frame keeps today's
//! size, because the page shows its lines in large type of its own. At 100 percent nothing here is used and the frame is
//! the frame it always was. Above it the header band is a column of rows at the left, each cut into lines at the frame's
//! width, so that no row meets another however wide its text, and the band takes the height its rows need.

use super::{
    DemoEngine, EngineError, DEMO_CONSOLE_TOP_PX, DEMO_HEADER_PX, NOT_IN_DEMO, SCOPE_FRAME_PX,
};
extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use oa_display::core::alert_list;
use oa_display::core::eram;
use oa_display::core::list::{DisplayList, ALIGN_LEFT};
use oa_display::core::palette;
use oa_display::core::profile::{follow_size, scaled_px, text_sizes_scaled, TextSizes};
use oa_display::core::traffic::caps_add;

/// The steps the page offers, percent of today's sizes.
pub const TEXT_STEPS: [u16; 5] = [100, 125, 150, 175, 200];

/// Where the header's first row starts and how far its last row's text is from the band's bottom, pixels.
const HEADER_TOP_PX: i32 = 4;
const HEADER_BOTTOM_PX: i32 = 4;
/// The left edge of the header's rows, and the widest a line of them may be, pixels.
const HEADER_LEFT_PX: i32 = 8;
const HEADER_LINE_PX: i32 = SCOPE_FRAME_PX as i32 - 2 * HEADER_LEFT_PX;
/// The least height the map area keeps under the header, pixels: a step that leaves less is refused.
const MIN_MAP_PX: u32 = 420;
/// The gap between the header band and the conflict alert banner under it, pixels (`BANNER_GAP_PX`).
const BANNER_GAP_PX: i32 = 8;
/// The smallest size a status line is cut down to when it is too wide: today's.
const STATUS_FLOOR_PX: u8 = 12;
/// The rows of the interaction status the header holds: the selection and the command status.
const INTERACTION_ROWS: i32 = 2;
/// Lines the header band holds at most above 100 percent, and the bytes each takes in the display list.
const HEADER_LINES_MAX: usize = 24;
const HEADER_LINE_BYTES: usize = 96;

/// One line of text the header draws itself above 100 percent.
pub(super) struct HeaderLine {
    pub x: i32,
    pub y: i32,
    pub size: u8,
    pub align: u8,
    pub text: String,
}

/// The header band at a text size above 100 percent.
pub(super) struct HeaderPlan {
    /// The lines the engine draws: the readout, the map label, the terrain, desk and job lines, and what the demo lacks.
    pub lines: Vec<HeaderLine>,
    /// The band's height, pixels.
    pub height: u32,
    /// The top of the first row of the interaction status, and of the conflict alert status line.
    pub interaction_y: i32,
    pub ca_status_y: i32,
}

/// `base` at `percent`, the scope's own rounding; `base` where the percent is refused.
pub(super) fn scaled(percent: u16, base: u8) -> u8 {
    scaled_px(percent, base).unwrap_or(base)
}

/// The distance between two rows of text of `size`, pixels: 14 at today's 10, growing as the display crate's rows do.
pub(super) fn row_pitch(size: u8) -> i32 {
    follow_size(14, 10, size)
        .and_then(|v| i32::try_from(v).ok())
        .unwrap_or(14)
}

/// The longest a line of `size` text may be, in characters, to stand in `max_px`: `n` characters take `(6n - 2) * size / 6`.
fn chars_per_line(size: u8, max_px: i32) -> usize {
    let size = i32::from(size.max(1));
    usize::try_from((max_px * 6 / size + 2) / 6)
        .unwrap_or(1)
        .max(1)
}

/// `text` cut into lines of `size` text no wider than `max_px`, at the spaces; a word longer than a line is cut where
/// the line ends.
pub(super) fn wrap_words(text: &str, size: u8, max_px: i32) -> Vec<String> {
    let width = chars_per_line(size, max_px);
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    for word in text.split(' ').filter(|w| !w.is_empty()) {
        let mut word = word;
        loop {
            let have = line.chars().count();
            let need = word.chars().count();
            if have == 0 && need <= width {
                line.push_str(word);
                break;
            }
            if have != 0 && have + 1 + need <= width {
                line.push(' ');
                line.push_str(word);
                break;
            }
            if have != 0 {
                lines.push(core::mem::take(&mut line));
                continue;
            }
            let cut: String = word.chars().take(width).collect();
            let rest = word.get(cut.len()..).unwrap_or("");
            lines.push(cut);
            word = rest;
            if word.is_empty() {
                break;
            }
        }
    }
    if !line.is_empty() || lines.is_empty() {
        lines.push(line);
    }
    lines
}

/// Cuts the size of text row `n` of `list` down, never below `floor`, to the largest at which it fits `max_px`: for the
/// rows the display crate draws whole, whose text the engine cannot cut into lines.
pub(super) fn fit_row_width(list: &mut DisplayList, n: usize, max_px: i32, floor: u8) {
    let chars = list.texts.len.get(n).copied().unwrap_or(0) as usize;
    if chars == 0 {
        return;
    }
    let units = i32::try_from(6 * chars)
        .unwrap_or(i32::MAX)
        .saturating_sub(2);
    let fit = max_px.saturating_mul(6) / units.max(1);
    if let Some(size) = list.texts.size.get_mut(n) {
        let fit = u8::try_from(fit.clamp(0, 255)).unwrap_or(255);
        *size = (*size).min(fit).max(floor);
    }
}

/// Moves the rows of the selection and command status to their place in the header, a row under the one before, each at
/// the size the display crate drew it.
pub(super) fn place_interaction_rows(list: &mut DisplayList, plan: &HeaderPlan) {
    let mut rows: Vec<usize> = (0..list.texts.y.len())
        .filter(|&n| {
            list.texts.layer.get(n) == Some(&oa_display::core::interaction::LAYER_INTERACTION)
                && ["SELECT ", "CMD ", "REFUSED"]
                    .iter()
                    .any(|prefix| super::text_at(list, n).starts_with(prefix))
        })
        .collect();
    rows.sort_by_key(|&n| list.texts.y.get(n).copied().unwrap_or(0));
    let mut y = plan.interaction_y;
    for n in rows {
        let size = list.texts.size.get(n).copied().unwrap_or(12);
        if let Some(slot) = list.texts.y.get_mut(n) {
            *slot = y * 16;
        }
        if let Some(slot) = list.texts.x.get_mut(n) {
            *slot = HEADER_LEFT_PX * 16;
        }
        y += row_pitch(size);
    }
}

impl DemoEngine {
    /// The text size of the scope, percent of today's: one of [`TEXT_STEPS`].
    pub const fn text_percent(&self) -> u16 {
        self.text_percent
    }

    /// Sets the text size of the scope to one of [`TEXT_STEPS`]. A value not in the list is refused, and so is a step at
    /// which the layout does not fit the frame: the header band would leave the map less than [`MIN_MAP_PX`], the conflict
    /// alert banner or list would reach the console band, or the ORD preview, which has no room for larger text. A
    /// refused step changes nothing.
    pub fn set_text_percent(&mut self, percent: u16) -> Result<(), EngineError> {
        if !TEXT_STEPS.contains(&percent) {
            return Err(EngineError::Workstation(
                "text size is not one of the steps",
            ));
        }
        let sizes = text_sizes_scaled(percent)
            .map_err(|_| EngineError::Workstation("text size is out of range"))?;
        if percent != 100 {
            if !self.config.recorded {
                return Err(EngineError::Workstation(
                    "the preview has no room for larger text",
                ));
            }
            self.text_layout_fits(percent, &sizes)?;
        }
        self.header_height = if percent == 100 {
            DEMO_HEADER_PX
        } else {
            self.header_plan(percent, &sizes).height
        };
        // The list has the room of 100 percent, and above it the room for the header's lines cut at the frame's width.
        let extra = oa_display::core::list::ListCaps {
            texts: if percent == 100 { 0 } else { HEADER_LINES_MAX },
            text_bytes: if percent == 100 {
                0
            } else {
                HEADER_LINES_MAX * HEADER_LINE_BYTES
            },
            ..oa_display::core::list::ListCaps {
                lines: 0,
                rects: 0,
                circles: 0,
                polylines: 0,
                poly_vertices: 0,
                texts: 0,
                text_bytes: 0,
            }
        };
        self.display_list = oa_display::core::list::list_new(caps_add(&self.base_caps, &extra)?)
            .map_err(EngineError::Display)?;
        self.text_percent = percent;
        self.sizes = sizes;
        Ok(())
    }

    /// Whether the scope's layout at `percent` fits the frame: the band of the header, the banner under it and the list.
    fn text_layout_fits(&self, percent: u16, sizes: &TextSizes) -> Result<(), EngineError> {
        let refuse = |why: &'static str| Err(EngineError::Workstation(why));
        let plan = self.header_plan(percent, sizes);
        let console = i32::try_from(DEMO_CONSOLE_TOP_PX).unwrap_or(i32::MAX);
        if DEMO_CONSOLE_TOP_PX.saturating_sub(plan.height) < MIN_MAP_PX {
            return refuse("the header at this text size leaves the map too little room");
        }
        let rows = eram::BANNER_ROWS;
        let banner_bottom = i32::try_from(plan.height)
            .unwrap_or(i32::MAX)
            .saturating_add(BANNER_GAP_PX)
            .saturating_add(eram::banner_height_px_at(rows, 1, sizes.banner));
        if banner_bottom > console || eram::banner_width_px_at(sizes.banner) > SCOPE_FRAME_PX as i32
        {
            return refuse("the conflict alert banner at this text size does not fit the frame");
        }
        // The product look's list: a heading and its rows under the header, and its widest heading across the frame.
        let pitch = alert_list::pitch_px(sizes.alert_list).and_then(|v| i32::try_from(v).ok());
        let lines = i32::try_from(alert_list::CA_LINES).unwrap_or(i32::MAX);
        let list_bottom = pitch.map(|p| {
            i32::try_from(plan.height)
                .unwrap_or(i32::MAX)
                .saturating_add(BANNER_GAP_PX)
                .saturating_add(p.saturating_mul(lines))
        });
        let list_width = i32::try_from(alert_list::HEADING_CHARS)
            .unwrap_or(i32::MAX)
            .saturating_mul(i32::from(sizes.alert_list));
        if list_bottom.is_none_or(|b| b > console) || list_width > HEADER_LINE_PX {
            return refuse("the conflict alert list at this text size does not fit the frame");
        }
        Ok(())
    }

    /// The height of the header band, pixels: today's constant, or what the rows of the plan take above 100 percent.
    pub(super) fn header_px(&self) -> u32 {
        self.header_height
    }

    /// The text of the readout at the top right of the header: the time, the altimeter setting, the range and the
    /// altitude filter.
    pub(super) fn readout_text(&self) -> String {
        use oa_display::core::text::{text_new, text_push_dec, text_push_str, text_str};
        let secs = i64::rem_euclid(i64::div_euclid(self.current_ns, 1_000_000_000), 86_400);
        let mut readout = text_new();
        text_push_dec(
            &mut readout,
            (secs / 3_600 * 100 + secs / 60 % 60) as u64,
            4,
        );
        text_push_str(&mut readout, " ");
        text_push_dec(&mut readout, (secs % 60) as u64, 2);
        text_push_str(&mut readout, "Z  ALTIM --.--  RNG ");
        text_push_dec(&mut readout, u64::from(self.position.range_nm), 1);
        text_push_str(&mut readout, " NM  ");
        self.altitude_filter().status_text(&mut readout);
        String::from(text_str(&readout))
    }

    /// The text of the demo's own conflict alert setting, at the right of the dim line.
    pub(super) fn setting_text(&self) -> String {
        use oa_display::core::text::{text_new, text_push_dec, text_push_str, text_str};
        let mut setting = text_new();
        text_push_str(&mut setting, "CA DEMO SETTING ");
        text_push_dec(&mut setting, (self.config.ca_h_m / 1852.0) as u64, 1);
        text_push_str(&mut setting, " NM ");
        text_push_dec(&mut setting, self.config.ca_v_ft as u64, 1);
        text_push_str(&mut setting, " FT ");
        text_push_dec(
            &mut setting,
            (self.config.ca_look_ahead_ns / 1_000_000_000) as u64,
            1,
        );
        text_push_str(&mut setting, " S");
        String::from(text_str(&setting))
    }

    /// The rows of the header at `percent` above 100: one column at the left, each row cut into lines of the frame's
    /// width, the readout first and the interaction status held two rows; the workstation's own mark is under the opaque
    /// band, as at 100 percent, and takes no row. No row shares a line with
    /// another, so the band is as high as its lines.
    pub(super) fn header_plan(&self, percent: u16, sizes: &TextSizes) -> HeaderPlan {
        let (small, dim) = (scaled(percent, 9), scaled(percent, 10));
        let mut lines: Vec<HeaderLine> = Vec::new();
        let mut y = HEADER_TOP_PX;
        fn put(lines: &mut Vec<HeaderLine>, y: &mut i32, text: &str, size: u8) {
            for line in wrap_words(text, size, HEADER_LINE_PX) {
                lines.push(HeaderLine {
                    x: HEADER_LEFT_PX,
                    y: *y,
                    size,
                    align: ALIGN_LEFT,
                    text: line,
                });
                *y += row_pitch(size);
            }
        }
        put(&mut lines, &mut y, &self.readout_text(), dim);
        let interaction_y = y;
        y += INTERACTION_ROWS * row_pitch(scaled(percent, 12));
        if let super::MapKind::Custom(data) = &self.map {
            if let Some(label) = &data.label {
                let (whose, position) = label.split_once("  POSITION ").unwrap_or((label, ""));
                put(&mut lines, &mut y, whose, small);
                if !position.is_empty() {
                    let mut rest = String::from("POSITION ");
                    rest.push_str(position);
                    put(&mut lines, &mut y, &rest, small);
                }
            }
        }
        let ca_status_y = y;
        y += row_pitch(sizes.ca_status);
        let terrain = self.terrain_status_line();
        let desk = self
            .desk
            .status_text(self.sector_position, self.last_tick_ns);
        put(&mut lines, &mut y, &terrain, dim);
        put(&mut lines, &mut y, &desk, dim);
        let job = self.job_status_text();
        if !job.is_empty() {
            put(&mut lines, &mut y, &job, dim);
        }
        put(&mut lines, &mut y, NOT_IN_DEMO, small);
        put(&mut lines, &mut y, &self.setting_text(), small);
        let height = u32::try_from(y + HEADER_BOTTOM_PX).unwrap_or(DEMO_HEADER_PX);
        HeaderPlan {
            lines,
            height,
            interaction_y,
            ca_status_y,
        }
    }

    /// The status block and readout of the recorded demo above 100 percent, in the rows of `plan`.
    pub(super) fn draw_status_rows_scaled(
        &mut self,
        plan: &HeaderPlan,
    ) -> Result<(), oa_display::core::list::DisplayError> {
        use oa_display::core::list::push_text;
        let starting = self.ca_starting();
        let at = (HEADER_LEFT_PX * 16, plan.ca_status_y * 16);
        let before = self.display_list.texts.x.len();
        if starting {
            oa_display::core::safety::build_ca_starting_with(
                &mut self.display_list,
                at,
                ALIGN_LEFT,
                &self.sizes,
            )?;
        } else {
            oa_display::core::safety::build_ca_status_with(
                &mut self.display_list,
                &self.safety_states,
                &self.safety_inhibits,
                self.current_ns,
                self.counters.ca_open_alerts,
                oa_display::core::safety::CaStatusPlace {
                    at,
                    align: ALIGN_LEFT,
                },
                &self.sizes,
            )?;
        }
        // The line is drawn whole by the display crate, so a long one is made smaller and not cut.
        fit_row_width(
            &mut self.display_list,
            before,
            HEADER_LINE_PX,
            STATUS_FLOOR_PX,
        );
        for line in &plan.lines {
            push_text(
                &mut self.display_list,
                (line.x * 16, line.y * 16),
                line.size,
                line.align,
                palette::DIM_TEXT,
                15,
                &line.text,
            )?;
        }
        Ok(())
    }

    /// The bottom of the conflict alert banner or list in its largest form at the current size, pixels: where the drill
    /// notices start under them.
    pub(super) fn conflict_alerts_bottom_px(&self) -> i32 {
        let top = i32::try_from(self.header_px())
            .unwrap_or(0)
            .saturating_add(BANNER_GAP_PX);
        top.saturating_add(eram::banner_height_px_at(
            eram::BANNER_ROWS,
            1,
            self.sizes.banner,
        ))
    }

    /// Whether the conflict alert has not yet reported: its net is running and its first scan has not completed.
    pub(super) fn ca_starting(&self) -> bool {
        self.counters.ca_cycles == 0
            && matches!(
                oa_safety::net::net_status(
                    &self.safety_states,
                    &self.safety_inhibits,
                    oa_safety::net::NetId::ConflictAlert,
                    self.current_ns
                )
                .state,
                oa_safety::net::NetState::Unavailable {
                    reason: oa_safety::net::Reason::NeverReported
                }
            )
    }
}
