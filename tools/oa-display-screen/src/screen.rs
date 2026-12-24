//! The picture of a display: the last frame as the reference display draws it, the notice of the silence
//! rule over it, and at the bottom the line being typed with what came of the last entries.

use oa_display::core::list::{
    list_clear, list_new, push_rect, push_text, DisplayList, ListCaps, ALIGN_LEFT,
};
use oa_display::core::palette;
use oa_display::core::profile::TEXT_SIZES_TODAY;
use oa_display::core::raster::{frame_len, rasterize_in, rasterize_over_in, FrameSpec};
use oa_display::core::safety::{LAYER_BANNER, LAYER_BANNER_BG};
use oa_display_interface as dif;
use oa_reference_display::display::{Display, DisplaySetup};
use oa_reference_display::report::ReportId;

/// Refused, since the map would not be the one the engine separates on.
const OTHER_MAP: &str =
    "THE ENGINE RUNS ON ANOTHER ADAPTATION - START THIS DISPLAY WITH THE ENGINE'S SNAPSHOT";

/// Pixels round the text of the entry rows.
const PAD_PX: i32 = 3;
/// The most of one entry row that is drawn.
const ROW_TEXT: usize = 160;

/// A frame that was drawn, and the report of the draw with no time of visibility yet.
pub struct Drawn {
    pub frame: dif::PresentationFrame,
    pub report: dif::PresentationReport,
}

pub struct Screen {
    display: Display,
    /// The digest of the snapshot the map is drawn from.
    adaptation: [u8; 32],
    spec: FrameSpec,
    rows: DisplayList,
    scope: Vec<u8>,
    pixels: Vec<u8>,
    /// Whether the scope's pixels are of its last list.
    scope_drawn: bool,
    position: u32,
    reports: u64,
}

impl Screen {
    /// The screen of the display at `position`, of the size of the profile in `setup`.
    pub fn new(setup: &DisplaySetup<'_>, position: u32) -> Result<Self, String> {
        let (width, height) = (setup.profile.frame_width, setup.profile.frame_height);
        let spec = FrameSpec {
            width,
            height,
            stride: width.saturating_mul(4),
        };
        let rows = list_new(ListCaps {
            lines: 0,
            rects: 1,
            circles: 0,
            polylines: 0,
            poly_vertices: 0,
            texts: 2,
            text_bytes: 2 * ROW_TEXT,
        });
        Ok(Self {
            display: Display::new(setup)?,
            adaptation: oa_sha256::sha256(setup.snapshot),
            spec,
            rows: rows.map_err(|e| e.to_string())?,
            scope: vec![0; frame_len(&spec)],
            pixels: vec![0; frame_len(&spec)],
            scope_drawn: false,
            position,
            reports: 0,
        })
    }

    pub fn size(&self) -> (u32, u32) {
        (self.spec.width, self.spec.height)
    }

    /// Draws `frame`, which came at `now_ns` of the display's clock, `late_ns` after the engine made it; none
    /// when the display has shown it or a later one, which only a late frame can be. An error is the words
    /// of a frame the display cannot show; the picture before it stays.
    pub fn take(
        &mut self,
        now_ns: u64,
        late_ns: Option<u64>,
        frame: &[u8],
    ) -> Result<Option<Drawn>, String> {
        let (frame, info) = dif::decode(frame).map_err(|e| e.reason().to_owned())?;
        if frame.header.adaptation != self.adaptation {
            return Err(OTHER_MAP.to_owned());
        }
        match late_ns {
            None => {
                self.display.draw_at(now_ns, &frame)?;
            }
            Some(late_ns) => {
                if self.display.draw_late(now_ns, late_ns, &frame)?.is_none() {
                    return Ok(None);
                }
            }
        }
        self.scope_drawn = false;
        self.reports += 1;
        let id = ReportId {
            frame_digest: info.digest,
            position: self.position,
            display_seq: self.reports,
            visible_ns: 0,
        };
        let mut report = dif::PresentationReport::default();
        self.display.report(&frame, &id, &mut report);
        Ok(Some(Drawn { frame, report }))
    }

    /// An entry was made: shown as not confirmed while the picture is not live.
    pub fn entered(&mut self, now_ns: u64) -> Result<(), String> {
        self.display.entered(now_ns)
    }

    /// Whether the picture is not live at `now_ns`: its notice then counts on, and is painted again.
    pub fn silent(&mut self, now_ns: u64) -> Result<bool, String> {
        Ok(self.display.silence(now_ns)? != dif::Silence::Live)
    }

    /// The words of the silence notice, none while the picture is live.
    pub fn notice(&self) -> &str {
        oa_reference_display::silence::silence_screen_text(self.display.silence_screen())
    }

    /// The pixels at `now_ns`, with the line being `typed`, the `words` on the last entries and, above
    /// them, the notice of entries `not_made`, empty when there is none.
    pub fn paint(
        &mut self,
        now_ns: u64,
        not_made: &str,
        typed: &str,
        words: &str,
    ) -> Result<&[u8], String> {
        self.display.silence(now_ns)?;
        let table = &palette::PALETTE;
        if !self.scope_drawn {
            let scope = self.display.scope_list();
            rasterize_in(scope, &self.spec, &mut self.scope, table).map_err(|e| e.to_string())?;
            self.scope_drawn = true;
        }
        self.entry_rows(not_made, typed, words)?;
        self.pixels.copy_from_slice(&self.scope);
        // The notice last: nothing covers it.
        for list in [&self.rows, &self.display.silence_screen().list] {
            rasterize_over_in(list, &self.spec, &mut self.pixels, table)
                .map_err(|e| e.to_string())?;
        }
        Ok(&self.pixels)
    }

    fn entry_rows(&mut self, not_made: &str, typed: &str, words: &str) -> Result<(), String> {
        let px = |n: i32| n.saturating_mul(16);
        let size = TEXT_SIZES_TODAY.banner;
        let pitch = i32::from(size) + 2 * PAD_PX;
        let width = i32::try_from(self.spec.width).map_err(|_| "frame width")?;
        let height = i32::try_from(self.spec.height).map_err(|_| "frame height")?;
        list_clear(&mut self.rows);
        let above = i32::from(!not_made.is_empty());
        let top = height - (2 + above) * pitch;
        push_rect(
            &mut self.rows,
            (0, px(top)),
            (px(width), px(height)),
            palette::BACKGROUND,
            LAYER_BANNER_BG,
        )
        .map_err(|e| e.to_string())?;
        let first = top + above * pitch;
        let rows = [
            (top, not_made.to_owned()),
            (first, words.to_owned()),
            (first + pitch, format!(">{typed}")),
        ];
        // With no notice its place is the words'.
        for (at, text) in rows.into_iter().skip(usize::from(not_made.is_empty())) {
            let text: String = text.chars().take(ROW_TEXT).collect();
            push_text(
                &mut self.rows,
                (px(PAD_PX), px(at + PAD_PX)),
                size,
                ALIGN_LEFT,
                palette::TEXT,
                LAYER_BANNER,
                &text,
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}
