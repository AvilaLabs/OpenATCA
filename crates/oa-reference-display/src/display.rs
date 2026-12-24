//! The reference display on its own (row w2-73, step 7): the scope's state and the draw of a
//! decoded presentation frame, with no engine behind it. It is built from the adaptation (a
//! snapshot the display reads) and a [`ScopeProfile`], takes frames, draws them and builds the
//! report of each draw. The session keeps the same state in its own console and draws with the same
//! function ([`crate::scope::draw_base`]); this is what a display that is not the console links.

use crate::block_grid::{BlockGrid, BLOCK_GRID_TEXT_ENTRIES};
use crate::block_marks::SceneMarks;
use crate::declutter::{BlockGroup, OverlayBase};
use crate::report::{build_report, Placed, ReportId};
use crate::scope::{draw_base, DisplayParts, DisplayScratch, Drawn};
use crate::setup::{new_regional_scope, published_policy_scratch, ScopeProfile, ScopeView};
use crate::silence::{
    silence_screen_entry, silence_screen_new, silence_screen_refresh, silence_screen_take,
    SilenceScreen,
};
use oa_display::core::profile::{TextSizes, TEXT_SIZES_TODAY};
use oa_display::core::traffic::targets_columns;
use oa_display_interface as dif;
use oa_scope_core::frame::Replay;

/// What a display is built from.
#[derive(Clone, Debug)]
pub struct DisplaySetup<'a> {
    /// The adaptation the map is drawn from: the bytes of an airspace snapshot.
    pub snapshot: &'a [u8],
    pub view: ScopeView,
    pub profile: ScopeProfile,
    /// The most terrain markers the display draws; 0 draws none.
    pub msaw_marker_budget: usize,
}

/// The scope state of one display.
pub struct Display {
    scope: Replay,
    traffic_blocks: Vec<BlockGroup>,
    symbol_only_targets: Vec<u32>,
    block_grid: BlockGrid,
    overlay_base: Option<OverlayBase>,
    priority_text_start: Option<usize>,
    map_labels_yielded: usize,
    data_blocks_not_placed: usize,
    data_blocks_decluttered: usize,
    first_reports_shown: u32,
    scene: SceneMarks,
    scratch: DisplayScratch,
    sizes: TextSizes,
    scope_unit: Option<[u8; 8]>,
    msaw_marker_budget: usize,
    /// What the display holds for the silence rule and the notice drawn over the scope.
    silence: SilenceScreen,
}

impl Display {
    /// A display of the adaptation in `setup`.
    pub fn new(setup: &DisplaySetup<'_>) -> Result<Display, String> {
        let model = oa_airspace::core::snapshot::decode(setup.snapshot)
            .map_err(|e| format!("adaptation snapshot: {e:?}"))?;
        let profile = setup.profile;
        let scope = new_regional_scope(model, setup.view, profile)?;
        let block_grid = BlockGrid::new(
            if profile.render_scope {
                profile.max_tracks
            } else {
                0
            },
            profile.frame_width,
            profile.frame_height,
            BLOCK_GRID_TEXT_ENTRIES,
        )?;
        Ok(Display {
            scope,
            traffic_blocks: Vec::new(),
            symbol_only_targets: Vec::new(),
            block_grid,
            overlay_base: None,
            priority_text_start: None,
            map_labels_yielded: 0,
            data_blocks_not_placed: 0,
            data_blocks_decluttered: 0,
            first_reports_shown: 0,
            scene: SceneMarks::default(),
            scratch: published_policy_scratch(profile),
            sizes: TEXT_SIZES_TODAY,
            scope_unit: profile.scope_unit,
            msaw_marker_budget: setup.msaw_marker_budget,
            silence: silence_screen_new(profile.frame_width)?,
        })
    }

    /// Draws `frame`, which the display took at its monotonic time `now_ns`, and starts its
    /// silence from that time. A frame that is new clears the notice and the entries it shows as
    /// not confirmed; one that is not new (the sequence of the newest) leaves them, and a frame
    /// that cannot be drawn is not taken at all. The scope is drawn from the frame alone, so
    /// during a silence nothing of it moves or ages.
    pub fn draw_at(
        &mut self,
        now_ns: u64,
        frame: &dif::PresentationFrame,
    ) -> Result<Drawn, String> {
        let drawn = self.draw(frame)?;
        silence_screen_take(&mut self.silence, now_ns, frame);
        silence_screen_refresh(&mut self.silence, now_ns)?;
        Ok(drawn)
    }

    /// [`Display::draw_at`] of a frame the engine had made `late_ns` before it came. One that is not new
    /// (the frame shown, or one made before it) is not drawn: `None`.
    pub fn draw_late(
        &mut self,
        now_ns: u64,
        late_ns: u64,
        frame: &dif::PresentationFrame,
    ) -> Result<Option<Drawn>, String> {
        let sequence = frame.header.sequence;
        if !dif::silence_is_new(&self.silence.watch, now_ns, late_ns, sequence) {
            return Ok(None);
        }
        let drawn = self.draw_at(now_ns, frame)?;
        self.silence.watch.late_ns = late_ns;
        silence_screen_refresh(&mut self.silence, now_ns)?;
        Ok(Some(drawn))
    }

    /// A controller entry made at `now_ns`: shown as not confirmed while the picture is not live.
    pub fn entered(&mut self, now_ns: u64) -> Result<(), String> {
        silence_screen_entry(&mut self.silence, now_ns);
        silence_screen_refresh(&mut self.silence, now_ns).map(|_| ())
    }

    /// `count` entries were not made: the notice says so from the next frame or question.
    pub fn not_made(&mut self, count: u32) {
        self.silence.entries_not_made = count;
    }

    /// The state of the picture at `now_ns`, with the notice built for it. The caller asks as often
    /// as it redraws; the display reads no clock of its own.
    pub fn silence(&mut self, now_ns: u64) -> Result<dif::Silence, String> {
        silence_screen_refresh(&mut self.silence, now_ns)
    }

    /// The notice of the silence rule, to be drawn over the scope's list; empty while live.
    pub fn silence_screen(&self) -> &SilenceScreen {
        &self.silence
    }

    /// The scope's display list: the picture of the last frame drawn, which the silence notice is
    /// drawn over and never changes.
    pub fn scope_list(&self) -> &oa_display::core::list::DisplayList {
        &self.scope.list
    }

    /// Whether the scope's list still holds the last picture drawn.
    pub fn picture_kept(&self) -> bool {
        let l = &self.scope.list;
        !(l.lines.x0.is_empty() && l.rects.x0.is_empty() && l.texts.x.is_empty())
    }

    /// Draws `frame`. The report of the draw is [`Display::report`], until the next draw.
    pub fn draw(&mut self, frame: &dif::PresentationFrame) -> Result<Drawn, String> {
        draw_base(
            DisplayParts {
                scope: &mut self.scope,
                traffic_blocks: &mut self.traffic_blocks,
                symbol_only_targets: &mut self.symbol_only_targets,
                block_grid: &mut self.block_grid,
                overlay_base: &mut self.overlay_base,
                priority_text_start: &mut self.priority_text_start,
                map_labels_yielded: &mut self.map_labels_yielded,
                data_blocks_not_placed: &mut self.data_blocks_not_placed,
                data_blocks_decluttered: &mut self.data_blocks_decluttered,
                first_reports_shown: &mut self.first_reports_shown,
                scene: &mut self.scene,
                scratch: &mut self.scratch,
                sizes: &self.sizes,
                scope_unit: self.scope_unit,
                msaw_marker_budget: self.msaw_marker_budget,
            },
            frame,
        )
    }

    /// The words of every text the last draw put in its list, one after the other with no
    /// separator: what a test reads to see that a row or a mark was drawn.
    pub fn drawn_text(&self) -> &str {
        &self.scope.list.text
    }

    /// The report of the draw just made of `frame`, in `out`.
    pub fn report(
        &self,
        frame: &dif::PresentationFrame,
        id: &ReportId,
        out: &mut dif::PresentationReport,
    ) {
        build_report(
            out,
            frame,
            &Placed {
                scratch: &self.scratch,
                on_map: targets_columns(&self.scope.set).addr,
                spans: &self.scope.spans,
                list: &self.scope.list,
                sizes: &self.sizes,
            },
            id,
        );
    }
}
