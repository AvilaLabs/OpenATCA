//! Class: core (RULESET B1, B7). The toolbar of the recorded demo (OA-UI-039 to OA-UI-044): the band under the header that
//! the map starts below, what each control sets, and how a frame with a group of the map at less than full brightness is
//! drawn. The pure parts (the controls, their entries, the layout and the palettes) are `oa_display::core::toolbar`, which
//! the product scope draws as well. A control that is pointed at gives the line a keyboard would type, and the session
//! enters that line as a typed one is entered, so the log, the answer and the replay are the typed entry's own. The band is
//! drawn from the overlay list, so a scope with the toolbar off is the frame without this module.

extern crate alloc;
use super::{draw_map, textsize, DemoEngine, EngineError, MapKind, DEMO_HEADER_PX, SCOPE_FRAME_PX};
use alloc::string::String;
use alloc::vec::Vec;
use oa_display::core::eram;
use oa_display::core::list::{list_clear, list_new, DisplayError, ListCaps};
use oa_display::core::raster::{frame_digest, rasterize_in, rasterize_over_in};
use oa_display::core::toolbar::{
    self, data_palette, group_palette, layout, Entry, Group, Layout, Mode, ToolbarState,
};

/// The bit of the map's mask that draws the line saying whose the sector is, which belongs to no group.
pub(super) const MAP_LABEL: u8 = 1 << 4;
/// The text size of the toolbar at 100 percent, pixels.
const BAR_SIZE: u8 = 9;

/// What a pointer press on the scope did to the toolbar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BarPress {
    /// The press was not in the band.
    Outside,
    /// The press was in the band and on no control: it does nothing and selects nothing.
    Band,
    /// The press was on a control: the line a keyboard would type for it, to be entered as a typed line is.
    Line(String),
}

impl DemoEngine {
    /// Sets how much of the toolbar is drawn. It is the page's choice at start and is never logged; the typed `TOOLBAR`
    /// entry is logged and does the same. The view that fits the sector is measured again under the band.
    pub fn set_toolbar_mode(&mut self, mode: Mode) {
        let (was_centre, was_range) = (self.fit_centre, self.fit_range_nm);
        self.toolbar.mode = mode;
        self.refit_under_the_band();
        // A view that was the fitted one stays the fitted one, under the band.
        if (self.view_centre_lat_e7, self.view_centre_lon_e7) == was_centre
            && self.position.range_nm == was_range
        {
            self.view_centre_lat_e7 = self.fit_centre.0;
            self.view_centre_lon_e7 = self.fit_centre.1;
            self.position.range_nm = self.fit_range_nm;
        }
    }

    /// What the toolbar's controls have set.
    pub const fn toolbar(&self) -> &ToolbarState {
        &self.toolbar
    }

    /// The range of the view, nautical miles.
    pub const fn range_nm(&self) -> u16 {
        self.position.range_nm
    }

    /// The band as the last frame laid it out.
    pub const fn toolbar_layout(&self) -> &Layout {
        &self.bar
    }

    /// The text size the toolbar is drawn at, pixels.
    fn bar_size(&self) -> u8 {
        textsize::scaled(self.text_percent, BAR_SIZE)
    }

    /// The band's layout under a header of `base` pixels, and the height of the header with the band under it.
    pub(super) fn lay_out_toolbar(&mut self, base: u32) -> u32 {
        let top = i32::try_from(base).unwrap_or(0);
        self.bar = layout(
            &self.toolbar,
            self.position.range_nm,
            SCOPE_FRAME_PX as i32,
            top,
            self.bar_size(),
        );
        base.saturating_add(u32::try_from(self.bar.height).unwrap_or(0))
    }

    /// The height of the band in pixels, for the layout checks and the fitted view.
    pub(super) fn bar_height_px(&self, percent: u16) -> u32 {
        let size = textsize::scaled(percent, BAR_SIZE);
        let l = layout(
            &self.toolbar,
            self.position.range_nm,
            SCOPE_FRAME_PX as i32,
            0,
            size,
        );
        u32::try_from(l.height).unwrap_or(0)
    }

    /// The view that fits the sector, measured under the header and the band.
    pub(super) fn refit_under_the_band(&mut self) {
        let MapKind::Custom(data) = &self.map else {
            return;
        };
        let top = DEMO_HEADER_PX + self.bar_height_px(self.text_percent);
        let (centre, range) = super::fit_ring_below(
            &data.sector,
            self.config.centre_lat_e7,
            self.config.centre_lon_e7,
            top,
        );
        self.fit_centre = centre;
        self.fit_range_nm = range;
    }

    /// What a press at `(x, y)` does to the toolbar, by the band of the last frame.
    pub fn toolbar_press(&self, x: i32, y: i32) -> BarPress {
        if !self.bar.contains(x, y) {
            return BarPress::Outside;
        }
        match self.bar.hit(x, y) {
            Some(control) => BarPress::Line(control.line(&self.toolbar, self.position.range_nm)),
            None => BarPress::Band,
        }
    }

    /// Applies an entry of the toolbar and returns the answer. A range is the position's own.
    pub(super) fn apply_toolbar_entry(&mut self, entry: Entry) -> Result<String, String> {
        if let Entry::Bright(g, percent) = entry {
            if g.is_map() && percent != 100 {
                self.ensure_group_lists()?;
            }
        }
        let answer = toolbar::apply(&mut self.toolbar, &entry);
        match entry {
            Entry::Range(nm) => self.position.range_nm = nm,
            Entry::Bar(mode) => self.set_toolbar_mode(mode),
            _ => {}
        }
        Ok(answer)
    }

    /// The lists the map groups are drawn into when their brightness is not full: one each, with the room of the whole map.
    fn ensure_group_lists(&mut self) -> Result<(), String> {
        if !self.group_lists.is_empty() {
            return Ok(());
        }
        let MapKind::Custom(data) = &self.map else {
            return Err(String::from("THIS MAP HAS NO GROUPS TO DIM"));
        };
        let caps: ListCaps = data.caps();
        let mut lists = Vec::with_capacity(Group::MAP.len());
        for _ in Group::MAP {
            lists.push(list_new(caps).map_err(|_| String::from("NO ROOM TO DIM THE MAP"))?);
        }
        self.group_lists = lists;
        Ok(())
    }

    /// Whether the frame is drawn in passes: a group of the map, or the data, is not at full brightness.
    pub(super) fn toolbar_passes(&self) -> bool {
        self.config.recorded
            && (self.toolbar.dimmed_map_groups() || self.toolbar.bright(Group::Data) != 100)
    }

    /// Draws the map: the groups that are shown at full brightness into the frame's list, and each shown group that is
    /// dimmed into a list of its own, for its own pass.
    pub(super) fn draw_map_groups(&mut self) -> Result<(), DisplayError> {
        let passes = self.toolbar_passes();
        let mut mask = MAP_LABEL;
        for g in Group::MAP {
            let own = passes && self.toolbar.bright(g) != 100;
            if self.toolbar.group_shown(g) && !own {
                mask |= 1 << g.index();
            }
        }
        draw_map(
            &mut self.display_list,
            &self.projection,
            &self.map,
            self.text_percent,
            mask,
        )?;
        if !passes {
            return Ok(());
        }
        for g in Group::MAP {
            if !self.toolbar.group_shown(g) || self.toolbar.bright(g) == 100 {
                continue;
            }
            if let Some(list) = self.group_lists.get_mut(g.index()) {
                list_clear(list);
                draw_map(
                    list,
                    &self.projection,
                    &self.map,
                    self.text_percent,
                    1 << g.index(),
                )?;
            }
        }
        Ok(())
    }

    /// Draws the frame in passes: the groups of the map that are dimmed first, each in its own palette, then the frame's
    /// list in a palette with the data entries dimmed, then the overlay at full brightness. The alert colour is never
    /// dimmed, and no brightness is under the floor.
    pub(super) fn rasterize_passes(&mut self, overlaid: bool) -> Result<[u8; 32], EngineError> {
        let base = *eram::palette_of(self.look);
        let mut cleared = false;
        for g in Group::MAP {
            let percent = self.toolbar.bright(g);
            if percent == 100 || !self.toolbar.group_shown(g) {
                continue;
            }
            let Some(list) = self.group_lists.get(g.index()) else {
                continue;
            };
            let table = group_palette(&base, percent);
            if cleared {
                rasterize_over_in(list, &self.frame_spec, &mut self.pixels, &table)?;
            } else {
                rasterize_in(list, &self.frame_spec, &mut self.pixels, &table)?;
                cleared = true;
            }
        }
        let table = data_palette(&base, self.toolbar.bright(Group::Data));
        if cleared {
            rasterize_over_in(
                &self.display_list,
                &self.frame_spec,
                &mut self.pixels,
                &table,
            )?;
        } else {
            rasterize_in(
                &self.display_list,
                &self.frame_spec,
                &mut self.pixels,
                &table,
            )?;
        }
        if overlaid {
            rasterize_over_in(&self.overlay, &self.frame_spec, &mut self.pixels, &base)?;
        }
        Ok(if self.frame_digests {
            frame_digest(&self.frame_spec, &self.pixels)?
        } else {
            [0; 32]
        })
    }

    /// Whether the scope's frame has a room kept under the header for the toolbar.
    pub fn toolbar_on(&self) -> bool {
        self.toolbar.mode != Mode::Off
    }
}
