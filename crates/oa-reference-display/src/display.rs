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
        })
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
        let on_map = targets_columns(&self.scope.set).addr;
        build_report(
            out,
            frame,
            &Placed {
                scratch: &self.scratch,
                on_map,
                blockless: &self.symbol_only_targets,
                sizes: &self.sizes,
            },
            id,
        );
    }
}
