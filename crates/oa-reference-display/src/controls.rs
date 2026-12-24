//! The reference display's drawing of what the controls redraw adds over the base of the scope
//! (row w2-73, step 1b): the special use area and interference outlines, the converging runway
//! ghosts and wake cues, the 3 NM ring of the selected aircraft, the ownership line, the final
//! monitor's markers and the strip's track-loss row. Each is drawn from the decoded presentation
//! frame (`docs/interface/PRESENTATION_FRAME.md`, section 10) and from what the display holds of
//! its own: where it stands on this map, what did not fit, and the counts of data blocks it could
//! not place.
//!
//! Class: shell. Nothing here names the surveillance session or any engine crate: the source is
//! read by a test that refuses such names (OA-DIF-007).

use crate::declutter::{err, ghost_identity};
use crate::report::marked_aircraft;
use crate::scope::DisplayScratch;
use crate::strip_row::{fit_row, holds_line, RowParts};
use oa_display::core::alert_markers::{
    FinalMonitorMarker, FinalNotMonitored, MarkerStats, NO_POSITION_E7,
};
use oa_display::core::crda_ghosts::{append_crda_ghosts, GhostMark, MAX_GHOSTS};
use oa_display::core::ownership::{
    build_ownership_line_with, ownership_line_fits_with, HandoffField, OwnerField, OwnershipLine,
    OwnershipPhase,
};
use oa_display::core::profile::TextSizes;
use oa_display::core::status_strip::StatusStripRow;
use oa_display::core::traffic::targets_columns;
use oa_display::core::wake_cue::{append_wake_cues, CueMark, CueState, MAX_CUES};
use oa_display_interface as dif;
use oa_scope_core::frame::Replay;

/// The radius of the selected aircraft's 3 NM ring, tenths of a nautical mile.
const RING_TENTHS_NM: u16 = 30;

/// The overlays of one kind, in the frame's order.
fn overlays_of(
    frame: &dif::PresentationFrame,
    kind: u8,
) -> impl Iterator<Item = &dif::Overlay> + Clone + '_ {
    frame.overlays.iter().filter(move |o| o.kind == kind)
}

/// The vertices of an overlay, as the frame's pool holds them.
fn vertices_of<'a>(
    frame: &'a dif::PresentationFrame,
    overlay: &dif::Overlay,
) -> &'a [dif::TrailPoint] {
    let first = usize::try_from(overlay.first_point).unwrap_or(usize::MAX);
    first
        .checked_add(usize::from(overlay.point_count))
        .and_then(|end| frame.overlay_points.get(first..end))
        .unwrap_or(&[])
}

/// The text of an overlay's strip piece of `piece`, when the frame has one.
fn strip_text(frame: &dif::PresentationFrame, piece: u8) -> Option<&str> {
    overlays_of(frame, dif::OVERLAY_STRIP)
        .find(|o| o.state == piece)
        .map(|o| o.text.as_str())
}

/// The names of a strip piece, in the engine's order.
fn strip_names(frame: &dif::PresentationFrame, piece: u8) -> Vec<String> {
    overlays_of(frame, dif::OVERLAY_STRIP)
        .filter(|o| o.state == piece)
        .map(|o| o.text.as_str().to_owned())
        .collect()
}

/// The aircraft with a special use airspace alert as the strip names them: each once, longest raised
/// first and then by address, by the callsign its data block shows, else its address. The alerts
/// are the frame's; it states no strip piece for them.
fn sua_names(frame: &dif::PresentationFrame) -> Vec<String> {
    let alerts = frame.alerts.iter();
    let mut aircraft: Vec<(u32, i64, [u8; 8])> = alerts
        .filter(|a| a.net == dif::NET_SPECIAL_USE_AIRSPACE)
        .map(|a| (marked_aircraft(a), a.start_ns, [0; 8]))
        .collect();
    if aircraft.is_empty() {
        return Vec::new();
    }
    aircraft.sort_unstable();
    aircraft.dedup_by_key(|a| a.0);
    for track in &frame.tracks {
        let held = track.scope.as_ref();
        let held = held.filter(|s| s.held & dif::HELD_CALLSIGN != 0);
        let at = aircraft.binary_search_by_key(&track.key, |a| a.0);
        if let (Some(scope), Ok(at)) = (held, at) {
            if let Some(slot) = aircraft.get_mut(at) {
                slot.2 = scope.flight_callsign;
            }
        }
    }
    aircraft.sort_unstable_by_key(|&(address, start_ns, _)| (start_ns, address));
    let name = |(address, _, callsign): (u32, i64, [u8; 8])| {
        let mut text = oa_display::core::text::text_new();
        oa_display::core::traffic::ident_text(&mut text, &callsign, address, false);
        oa_display::core::text::text_str(&text).to_owned()
    };
    aircraft.into_iter().map(name).collect()
}

/// Notes which nets the track-loss row as it was fitted (`row`) accounts for: its line of `lines`
/// (net, tag, names) is whole on the row, and has a name or a place in the `+n` for each aircraft the
/// frame has an alert of that net for.
fn note_named(
    scratch: &mut DisplayScratch,
    frame: &dif::PresentationFrame,
    row: &str,
    lines: [(u8, &str, &[String]); 3],
) {
    for (net, tag, names) in lines {
        if !holds_line(row, tag, names) {
            continue;
        }
        let alerts = frame.alerts.iter().filter(|a| a.net == net);
        let mut aircraft: Vec<u32> = alerts.map(marked_aircraft).collect();
        aircraft.sort_unstable();
        aircraft.dedup();
        if names.len() >= aircraft.len() {
            scratch.strip_named.push(net);
        }
    }
}

/// The outlines of the active special use areas and of the interference areas the position check
/// lists, under the traffic. A frame with none draws none.
pub fn append_outlines(
    scope: &mut Replay,
    scratch: &mut DisplayScratch,
    frame: &dif::PresentationFrame,
) -> Result<(), String> {
    for overlay in overlays_of(frame, dif::OVERLAY_SUA_RING) {
        scratch.outline.clear();
        scratch.outline.extend(
            vertices_of(frame, overlay)
                .iter()
                .map(|p| (p.lat_e7, p.lon_e7)),
        );
        oa_display::core::sua_outline::append_sua_outline(
            &mut scope.list,
            &scope.view.proj,
            &scratch.outline,
        )
        .map_err(err)?;
    }
    for overlay in overlays_of(frame, dif::OVERLAY_INTERFERENCE) {
        scratch.outline.clear();
        scratch.outline.extend(
            vertices_of(frame, overlay)
                .iter()
                .map(|p| (p.lat_e7, p.lon_e7)),
        );
        oa_display::core::sua_outline::append_interference_outline(
            &mut scope.list,
            &scope.view.proj,
            &scratch.outline,
        )
        .map_err(err)?;
    }
    Ok(())
}

/// The weather layer of the frame (OA-DSP-187 to OA-DSP-192): its rectangles under everything and
/// its legend and age row. Nothing is drawn, reserved or counted when the display was given no room
/// for weather, and nothing when the frame has no weather header.
///
/// The display does not rest on the engine alone (OA-DSP-189): a rectangle after a header that is
/// not current, or after one that says the window is outside the grid, is not drawn, and nor is an
/// odd level in an en route layer; each is counted among the cells not drawn. When the frame has
/// more rectangles than the display has room for, the highest levels are kept and the cells of no
/// coverage last (OA-DSP-191). What the map shows outside the area the rectangles speak for has the
/// no-coverage pattern, and so has the whole map when the layer shows no weather or gives no area:
/// it is not left looking like clear air (OA-DSP-187). A failure to draw is not returned: it is said
/// in the weather's own row and the rest of the picture is drawn (OA-DSP-191).
pub fn append_weather(
    scope: &mut Replay,
    scratch: &mut DisplayScratch,
    frame: &dif::PresentationFrame,
) {
    use oa_display::core::weather as wx;
    scratch.wx_boxes.clear();
    scratch.wx_drawn = 0;
    scratch.wx_not_drawn = 0;
    scratch.wx_head = None;
    if scratch.wx_room == 0 {
        return;
    }
    let Some(head) = overlays_of(frame, dif::OVERLAY_WX_LAYER).next() else {
        return;
    };
    let en_route = head.state >> 4 != dif::WX_MODE_TERMINAL;
    // A header that says current past its own limit, or with no age, is stale.
    let fresh = match head.state & 3 {
        dif::WX_CURRENT if !(0..=head.b).contains(&head.a) => dif::WX_STALE,
        fresh => fresh,
    };
    let outside = head.state & dif::WX_OUTSIDE != 0;
    let draws = fresh == dif::WX_CURRENT && !outside;
    let allowed = |o: &&dif::Overlay| {
        let odd = en_route && o.state != dif::WX_LEVEL_NO_COVERAGE && o.state % 2 == 1;
        draws && !odd && o.state != 0 && o.state <= dif::WX_LEVEL_NO_COVERAGE
    };
    let cells = overlays_of(frame, dif::OVERLAY_WX_CELL);
    let refused_cells = u32::try_from(cells.filter(|o| !allowed(o)).count()).unwrap_or(u32::MAX);
    // The room is the most a frame may carry, so nothing that decodes is left behind here.
    let cells = overlays_of(frame, dif::OVERLAY_WX_CELL)
        .filter(allowed)
        .take(scratch.wx_cells.capacity())
        .map(|o| wx::WxCell {
            south_e7: o.a,
            west_e7: o.b,
            north_e7: o.c,
            east_e7: o.d,
            level: o.state,
        });
    scratch.wx_cells.clear();
    scratch.wx_cells.extend(cells);
    let mut failure = false;
    let stats = match wx::append_weather(
        &mut scope.list,
        &scope.view.proj,
        &scratch.wx_cells,
        scratch.wx_room,
        &mut scratch.wx_boxes,
    ) {
        Ok(stats) => stats,
        Err(_) => {
            failure = true;
            wx::WxStats::default()
        }
    };
    let extent = overlays_of(frame, dif::OVERLAY_WX_EXTENT)
        .next()
        .filter(|_| draws && !failure)
        .map(|o| wx::WxExtent {
            south_e7: o.a,
            west_e7: o.b,
            north_e7: o.c,
            east_e7: o.d,
        });
    let laid_for = Some((scope.view.proj, extent));
    if scratch.wx_pattern_of != laid_for {
        scratch.wx_pattern_lost = wx::lay_pattern(
            &scope.view.proj,
            extent.as_ref(),
            scratch.wx_pattern_room,
            &mut scratch.wx_pattern,
        );
        scratch.wx_pattern_of = laid_for;
    }
    let pattern_lost = match wx::append_pattern(&mut scope.list, &scratch.wx_pattern) {
        Ok(lost) => lost.saturating_add(scratch.wx_pattern_lost),
        Err(_) => {
            failure = true;
            0
        }
    };
    let not_drawn = refused_cells
        .saturating_add(pattern_lost)
        .saturating_add(stats.no_room)
        .saturating_add(stats.unplaced);
    scratch.wx_drawn = stats.drawn;
    scratch.wx_not_drawn = not_drawn;
    scratch.wx_head = Some(crate::scope::WxHead {
        mode: if head.state >> 4 == dif::WX_MODE_TERMINAL {
            wx::WxMode::Terminal
        } else {
            wx::WxMode::EnRoute
        },
        state: match fresh {
            dif::WX_CURRENT => wx::WxState::Current,
            dif::WX_STALE => wx::WxState::Stale,
            _ => wx::WxState::None,
        },
        refused: head.state & dif::WX_REFUSED != 0,
        outside,
        not_sent: u32::try_from(head.c).unwrap_or(0),
        text: if failure {
            crate::setup::WX_DRAW_FAILED.to_owned()
        } else {
            head.text.as_str().to_owned()
        },
        not_drawn,
        failed: failure,
    });
}

/// The legend and the age row of the weather layer, the words the layer states (OA-DSP-189), after
/// its rectangles; nothing when `append_weather` found no layer to draw. A failure is not
/// returned: the row then says that the drawing failed and the picture goes on (OA-DSP-191). The
/// rectangle rows of the legend swatches are left in `scratch.wx_legend`, which the data blocks
/// keep clear of (OA-DSP-189).
pub fn append_weather_notice(scope: &mut Replay, scratch: &mut DisplayScratch) {
    use oa_display::core::weather as wx;
    let first = scope.list.rects.x0.len();
    scratch.wx_legend = 0..0;
    let Some(head) = scratch.wx_head.take() else {
        return;
    };
    let header = wx::WxHeader {
        mode: head.mode,
        // A layer that could not be drawn says so as one that is not current, without a legend.
        state: if head.failed {
            wx::WxState::None
        } else {
            head.state
        },
        refused: head.refused,
        outside: head.outside,
        not_sent: head.not_sent,
        text: &head.text,
    };
    let (list, proj) = (&mut scope.list, &scope.view.proj);
    if wx::append_weather_notice(list, proj, &header, head.not_drawn).is_err() {
        // The legend or the row did not fit: the shorter row, which needs neither.
        let failed = wx::WxHeader {
            state: wx::WxState::None,
            not_sent: 0,
            text: crate::setup::WX_DRAW_FAILED,
            ..header
        };
        let _ = wx::append_weather_notice(list, proj, &failed, 0);
    }
    scratch.wx_legend = first..scope.list.rects.x0.len();
}

/// The converging runway ghosts, labelled from the target each aircraft draws, and the row's text
/// with the count outside the picture.
pub fn append_ghosts(
    scope: &mut Replay,
    scratch: &mut DisplayScratch,
    frame: &dif::PresentationFrame,
) -> Result<(), String> {
    let status = strip_text(frame, dif::STRIP_CRDA);
    scratch.crda_notice = None;
    let ghosts = overlays_of(frame, dif::OVERLAY_GHOST).count();
    scratch.ghosts_drawn = ghosts.min(MAX_GHOSTS);
    if ghosts == 0 {
        scratch.crda_notice = status.map(str::to_owned);
        return Ok(());
    }
    let mut marks = [GhostMark {
        lat_e7: 0,
        lon_e7: 0,
        label: "",
    }; MAX_GHOSTS];
    let targets = targets_columns(&scope.set);
    let mut labels = [oa_display::core::text::text_new(); MAX_GHOSTS];
    for (label, overlay) in labels
        .iter_mut()
        .zip(overlays_of(frame, dif::OVERLAY_GHOST))
    {
        *label = ghost_identity(&targets, overlay.e);
    }
    for ((slot, label), overlay) in marks
        .iter_mut()
        .zip(&labels)
        .zip(overlays_of(frame, dif::OVERLAY_GHOST))
    {
        *slot = GhostMark {
            lat_e7: overlay.a,
            lon_e7: overlay.b,
            label: oa_display::core::text::text_str(label),
        };
    }
    let stats = append_crda_ghosts(
        &mut scope.list,
        &scope.view.proj,
        marks.get(..ghosts).unwrap_or(&marks),
    )
    .map_err(err)?;
    scratch.crda_notice = match (status, stats.off_picture) {
        (Some(text), 0) => Some(text.to_owned()),
        (Some(text), n) => Some(format!("{text} OFF PICTURE {n}")),
        (None, 0) => None,
        (None, n) => Some(format!("CRDA {ghosts} GHOSTS, 0 NOT DRAWN OFF PICTURE {n}")),
    };
    Ok(())
}

/// The coast tracks (JO 7110.65 5-13-8), each drawn as a mark with its tag `CST callsign`: an
/// estimate along the route, not a track. Nothing is drawn with none in the frame.
pub fn append_coasts(scope: &mut Replay, frame: &dif::PresentationFrame) -> Result<(), String> {
    if overlays_of(frame, dif::OVERLAY_COAST_TRACK)
        .next()
        .is_none()
    {
        return Ok(());
    }
    let err = |e: oa_display::list::DisplayError| format!("{e:?}");
    let mut labels = [oa_display::core::text::text_new(); MAX_GHOSTS];
    let mut marks = [GhostMark {
        lat_e7: 0,
        lon_e7: 0,
        label: "",
    }; MAX_GHOSTS];
    let coasts = overlays_of(frame, dif::OVERLAY_COAST_TRACK).take(MAX_GHOSTS);
    let mut n = 0;
    for ((label, overlay), slot) in labels.iter_mut().zip(coasts).zip(marks.iter_mut()) {
        oa_display::core::text::text_push_str(label, "CST ");
        for b in overlay.id.iter().take_while(|b| **b != 0) {
            oa_display::core::text::text_push_char(label, *b);
        }
        slot.lat_e7 = overlay.a;
        slot.lon_e7 = overlay.b;
        n += 1;
    }
    for (slot, label) in marks.iter_mut().zip(&labels) {
        slot.label = oa_display::core::text::text_str(label);
    }
    append_crda_ghosts(
        &mut scope.list,
        &scope.view.proj,
        marks.get(..n).unwrap_or(&[]),
    )
    .map_err(err)?;
    Ok(())
}

/// The state of a wake cue as the frame states it.
fn cue_state(state: u8) -> CueState {
    match state & 0x7F {
        0 => CueState::Normal,
        1 => CueState::Caution,
        _ => CueState::Alert,
    }
}

/// The wake cues, and the row's text: the status of the frame, or the count of cues with none not
/// drawn when the frame had nothing to say, then the cues off the picture and the cues drawn
/// without figures.
pub fn append_wake(
    scope: &mut Replay,
    scratch: &mut DisplayScratch,
    frame: &dif::PresentationFrame,
) -> Result<(), String> {
    let status = strip_text(frame, dif::STRIP_WAKE);
    scratch.wake_notice = None;
    let cues = overlays_of(frame, dif::OVERLAY_WAKE_CUE).count();
    scratch.cues_drawn = cues.min(MAX_CUES);
    if cues == 0 {
        scratch.wake_notice = status.map(str::to_owned);
        return Ok(());
    }
    let mut marks = [CueMark {
        from_lat_e7: 0,
        from_lon_e7: 0,
        to_lat_e7: 0,
        to_lon_e7: 0,
        state: CueState::Normal,
        predicted: false,
        gap_tenths_nm: 0,
        required_tenths_nm: 0,
    }; MAX_CUES];
    for (slot, overlay) in marks
        .iter_mut()
        .zip(overlays_of(frame, dif::OVERLAY_WAKE_CUE))
    {
        *slot = CueMark {
            from_lat_e7: overlay.a,
            from_lon_e7: overlay.b,
            to_lat_e7: overlay.c,
            to_lon_e7: overlay.d,
            state: cue_state(overlay.state),
            predicted: overlay.state & 0x80 != 0,
            gap_tenths_nm: (overlay.e & 0xFFFF) as u16,
            required_tenths_nm: (overlay.e >> 16) as u16,
        };
    }
    // The cues past the room are counted by the drawing, not here.
    let stats = append_wake_cues(
        &mut scope.list,
        &scope.view.proj,
        marks.get(..cues).unwrap_or(&marks),
    )
    .map_err(err)?;
    let said = status.is_some() || stats.off_picture > 0 || stats.figures_not_placed > 0;
    scratch.wake_notice = said.then(|| {
        let mut text =
            status.map_or_else(|| format!("WAKE {cues} CUES, 0 NOT DRAWN"), str::to_owned);
        if stats.off_picture > 0 {
            text.push_str(&format!(" OFF PICTURE {}", stats.off_picture));
        }
        if stats.figures_not_placed > 0 {
            text.push_str(&format!(" FIGURES NOT PLACED {}", stats.figures_not_placed));
        }
        text
    });
    Ok(())
}

/// The 3 NM ring of the selected aircraft, only where the engine states 3 NM separation applies to
/// it: inside a 3 NM area and eligible (OA-DSP-140). An aircraft marked ISR has no ring.
pub fn append_selected_ring(
    scope: &mut Replay,
    frame: &dif::PresentationFrame,
    selected: Option<u32>,
) -> Result<(), String> {
    let Some(address) = selected else {
        return Ok(());
    };
    let eligible = frame
        .tracks
        .iter()
        .find(|t| t.key == address)
        .and_then(|t| t.scope.as_ref())
        .is_some_and(|s| s.ring & dif::RING_ELIGIBLE != 0);
    if eligible {
        oa_display::core::ctl_tools::append_halo(
            &mut scope.list,
            &scope.view.proj,
            &targets_columns(&scope.set),
            address,
            RING_TENTHS_NM,
        )
        .map_err(err)?;
    }
    Ok(())
}

/// The ownership line the frame states for the flight the controller follows.
fn ownership_line(overlay: &dif::Overlay) -> OwnershipLine {
    if overlay.state == 1 {
        return OwnershipLine::NotInView {
            callsign: overlay.id,
        };
    }
    let mut unit = [0u8; 8];
    for (slot, byte) in unit.iter_mut().zip(overlay.text.as_str().bytes()) {
        *slot = byte;
    }
    let owner = match overlay.a {
        0 => OwnerField::Stated(overlay.other),
        1 => OwnerField::Doubtful(Some(overlay.other)),
        2 => OwnerField::Doubtful(None),
        _ => OwnerField::Unstated,
    };
    let handoff = match overlay.b {
        0 => HandoffField::Doubtful,
        2 => HandoffField::Phase(OwnershipPhase::Offered { to: unit }),
        3 => HandoffField::Phase(OwnershipPhase::Accepted { by: unit }),
        4 => HandoffField::Phase(OwnershipPhase::StaleOffer { to: unit }),
        _ => HandoffField::Phase(OwnershipPhase::Current),
    };
    OwnershipLine::Flight {
        callsign: overlay.id,
        owner,
        handoff,
    }
}

/// The status of the ownership line a picture is finished with, drawn with the base.
pub fn base_ownership(
    frame: &dif::PresentationFrame,
) -> Option<oa_display::core::ownership::OwnershipStatus> {
    let overlay = overlays_of(frame, dif::OVERLAY_BASE_OWNERSHIP).next()?;
    match ownership_line(overlay) {
        OwnershipLine::Flight {
            callsign,
            owner: OwnerField::Stated(current_owner),
            handoff: HandoffField::Phase(phase),
        } => Some(oa_display::core::ownership::OwnershipStatus {
            callsign,
            current_owner,
            phase,
        }),
        _ => None,
    }
}

/// The selected flight's ownership line. A line that does not fit, or whose identifiers the
/// display cannot draw, is left out and counted in `clipped`, never an error.
pub fn draw_ownership(
    scope: &mut Replay,
    sizes: &TextSizes,
    frame: &dif::PresentationFrame,
    clipped: &mut bool,
) -> Result<(), String> {
    *clipped = false;
    let Some(overlay) = overlays_of(frame, dif::OVERLAY_OWNERSHIP).next() else {
        return Ok(());
    };
    let line = ownership_line(overlay);
    match ownership_line_fits_with(&scope.view.proj, &line, sizes) {
        Ok(true) => {
            build_ownership_line_with(&mut scope.list, &scope.view.proj, &line, sizes)
                .map_err(err)?;
        }
        Ok(false) => *clipped = true,
        Err(_) => {}
    }
    Ok(())
}

/// The final monitor's heading, markers and labels, when the frame carries its state. `budget` is
/// the most markers the display's list rows are reserved for.
pub fn append_final_monitor(
    scope: &mut Replay,
    scratch: &mut DisplayScratch,
    sizes: &TextSizes,
    frame: &dif::PresentationFrame,
    budget: usize,
) -> Result<Option<MarkerStats>, String> {
    let Some(state) = overlays_of(frame, dif::OVERLAY_FINAL_STATE).next() else {
        return Ok(None);
    };
    scratch.final_drawn = true;
    scratch.final_budget = budget;
    scratch.final_markers.clear();
    scratch
        .final_markers
        .extend(
            overlays_of(frame, dif::OVERLAY_FINAL_MARKER).map(|o| FinalMonitorMarker {
                address: o.e,
                lat_e7: o.a,
                lon_e7: o.b,
                severity: o.state,
                position_known: u8::from(o.a != NO_POSITION_E7),
                reserved: [0; 2],
            }),
        );
    let count = |value: i32| u16::try_from(value).unwrap_or(u16::MAX);
    oa_display::core::alert_markers::append_final_monitor_frame_counted_with(
        &mut scope.list,
        &scope.view.proj,
        &scratch.final_markers,
        state.state == 1,
        FinalNotMonitored {
            stale: count(state.a),
            uncertain: count(state.b),
            capacity: count(state.c),
        },
        budget,
        sizes,
    )
    .map(Some)
    .map_err(err)
}

// ---- the strip ----

/// Draws `text` on the strip row `row`, within the rendered frame.
fn push_strip_notice(
    scope: &mut Replay,
    sizes: &TextSizes,
    row: StatusStripRow,
    text: &str,
) -> Result<(), String> {
    let placement = oa_display::core::status_strip::regional_status_plan_with(sizes)
        .map_err(err)?
        .row(row)
        .ok_or("status notice row is unavailable")?;
    let bounds = placement.bounds_for(text).map_err(err)?;
    let right = u32::try_from(bounds.x1).map_err(|_| "status notice right edge")?;
    let bottom = u32::try_from(bounds.y1).map_err(|_| "status notice bottom edge")?;
    if bounds.x0 < 0 || bounds.y0 < 0 || right > scope.spec.width || bottom > scope.spec.height {
        return Err("status notice exceeds the rendered frame bounds".into());
    }
    oa_display::core::list::push_text(
        &mut scope.list,
        (placement.x_px() * 16, placement.y_px() * 16),
        placement.size(),
        oa_display::core::list::ALIGN_LEFT,
        placement.colour(),
        placement.layer(),
        text,
    )
    .map_err(err)
}

/// Draws the track-loss row and keeps the text as it was put there, for the report of what the
/// display placed.
fn push_loss_row(
    scope: &mut Replay,
    scratch: &mut DisplayScratch,
    sizes: &TextSizes,
    text: &str,
) -> Result<(), String> {
    scratch.loss_row.clear();
    scratch.loss_row.push_str(text);
    push_strip_notice(scope, sizes, StatusStripRow::TrackLoss, text)
}

/// The controls in force, drawn right-aligned on the strip's mode row, in the alert colour: the
/// mode label is at most 77 characters from the left margin and the notice at most 40 from the
/// right, so the two never meet at the 962 px minimum width (checked by the strip test).
fn push_alert_controls_notice(
    scope: &mut Replay,
    sizes: &TextSizes,
    frame: &dif::PresentationFrame,
) -> Result<(), String> {
    let Some(text) = strip_text(frame, dif::STRIP_CONTROLS) else {
        return Ok(());
    };
    let placement = oa_display::core::status_strip::regional_status_plan_with(sizes)
        .map_err(err)?
        .row(StatusStripRow::Mode)
        .ok_or("status notice row is unavailable")?;
    let width = i32::try_from(scope.spec.width).map_err(|_| "frame width")?;
    let right = width.checked_sub(8).ok_or("frame width")?;
    oa_display::core::list::push_text(
        &mut scope.list,
        (right * 16, placement.y_px() * 16),
        placement.size(),
        oa_display::core::list::ALIGN_RIGHT,
        oa_display::core::palette::ALERT,
        placement.layer(),
        text,
    )
    .map_err(err)
}

/// The statuses of kind `kind` of the frame, in its ranking.
fn statuses_of(
    frame: &dif::PresentationFrame,
    kind: u8,
) -> impl Iterator<Item = &dif::StatusRecord> + '_ {
    frame.statuses.iter().filter(move |s| s.kind == kind)
}

/// The lines that lead the track-loss row, each only when it applies: the stopped input log, the
/// log behind, the alert ends not on the chain, the point-out ends not on the chain and the entry
/// records not on the chain.
fn lead_lines(frame: &dif::PresentationFrame) -> Vec<String> {
    [
        dif::STATUS_LOG_STOPPED,
        dif::STATUS_LOG_BEHIND,
        dif::STATUS_ALERT_END_NOT_AUDITED,
        dif::STATUS_POINTOUT_NOT_RECORDED,
        dif::STATUS_ENTRY_NOT_AUDITED,
    ]
    .iter()
    .flat_map(|&kind| statuses_of(frame, kind))
    .map(|s| s.text.as_str().to_owned())
    .collect()
}

/// The end of a leading line that states its next step; a row with no room for all its notices is
/// drawn without it.
pub(crate) const LEAD_NEXT_STEP: &str = " - REPORT TO TECHNICIAN";

/// The track-loss row's text with the log-stopped line and the alert-end line in it, each only
/// when it applies. The alert-track-lost line and these lines are never dropped; when the row is
/// full the other notices give way, last first. If it is still too long, the alert-track-lost line
/// goes first and the cut falls on the log lines, never on a lost alert before them. Before any
/// notice gives way, a leading line that ends with its next step is drawn without it.
pub fn loss_row_with_lead_lines(
    lead: &[String],
    isr: Option<&str>,
    lost: Option<&str>,
    loss: &[String],
    max: usize,
) -> String {
    let keep_first = |text: &str| lost == Some(text);
    let mut parts: Vec<&str> = loss.iter().map(String::as_str).collect();
    let mut lead: Vec<&str> = lead.iter().map(String::as_str).collect();
    let joined = |lead: &[&str], parts: &[&str]| {
        let mut all: Vec<&str> = lead.to_vec();
        all.extend(isr);
        all.extend_from_slice(parts);
        all.join(" | ")
    };
    if joined(&lead, &parts).len() > max {
        for line in &mut lead {
            *line = line.strip_suffix(LEAD_NEXT_STEP).unwrap_or(line);
        }
    }
    while joined(&lead, &parts).len() > max {
        match parts.iter().rposition(|part| !keep_first(part)) {
            Some(index) => {
                parts.remove(index);
            }
            None => break,
        }
    }
    let mut text = joined(&lead, &parts);
    if text.len() > max {
        parts.extend(isr);
        parts.extend(lead);
        text = parts.join(" | ");
        text.truncate(max);
    }
    text
}

/// The row with no `ALT` or `RTE` line, holds notice, ghost, wake or code status, when there is
/// anything to say.
fn other_row(
    frame: &dif::PresentationFrame,
    lead: &[String],
    isr: Option<&str>,
    lost: Option<&str>,
    mut loss: Vec<String>,
    route: &crate::route_status::RouteStatus,
    max: usize,
) -> Option<String> {
    // The route lines that may give way (ended, put off) lead the row, fitted to what the lead
    // lines leave.
    let lead_len: usize = lead.iter().map(|line| line.len() + 3).sum::<usize>()
        + isr.map_or(0, |text| text.len() + 3);
    let route_lines = route.lines(max.saturating_sub(lead_len));
    let routed = !route_lines.is_empty();
    loss.splice(0..0, route_lines);
    if !lead.is_empty() || isr.is_some() {
        Some(loss_row_with_lead_lines(lead, isr, lost, &loss, max))
    } else if !loss.is_empty() {
        let mut text = loss.join(" | ");
        if statuses_of(frame, dif::STATUS_CAPACITY).any(|s| matches!(s.subject, 1 | 4)) || routed {
            // The refused-input line leads the row and the flight-table notice is long, so the row
            // is cut to its width and neither can push the frame past its bounds.
            text.truncate(max);
        }
        Some(text)
    } else {
        None
    }
}

/// The lost links as one part of at most `room` characters: `LINK LOST <name>`, or the number of
/// them and as many names as fit. `None` when not even the number fits (OA-DSP-198).
fn link_part(names: &[&str], room: usize) -> Option<String> {
    if names.is_empty() {
        return None;
    }
    if let [name] = names {
        let one = format!("LINK LOST {name}");
        if one.len() <= room {
            return Some(one);
        }
    }
    let mut text = format!("LINKS LOST {}", names.len());
    if text.len() > room {
        return None;
    }
    let mut gap = ": ";
    for name in names {
        if text.len() + gap.len() + name.len() > room {
            break;
        }
        text.push_str(gap);
        text.push_str(name);
        gap = " ";
    }
    Some(text)
}

/// The track-loss row with the lost links as its last part, in the room the other parts leave:
/// none of them is cut or dropped for it.
fn with_links(row: Option<String>, frame: &dif::PresentationFrame, max: usize) -> Option<String> {
    let names: Vec<&str> = statuses_of(frame, dif::STATUS_LINK_LOST)
        .filter_map(|s| s.text.as_str().strip_prefix("LINK ")?.split_once(" LOST"))
        .map(|(name, _)| name)
        .collect();
    let room = max.saturating_sub(row.as_ref().map_or(0, |text| text.len() + 3));
    match (row, link_part(&names, room)) {
        (Some(text), Some(part)) => Some(format!("{text} | {part}")),
        (row, part) => row.or(part),
    }
}

/// The track-loss row that `row` makes of the notices, with the lost links as its last part. The
/// separation settings (subject 1 of the ISR kind) are the last of the notices, and the one part
/// that gives way to the links: a lost link is a required status and they are not, so they are left
/// out where the links would have no room beside them and have it without them (OA-DSP-198).
fn row_and_links(
    frame: &dif::PresentationFrame,
    loss: Vec<String>,
    max: usize,
    row: impl Fn(Vec<String>) -> Option<String>,
) -> Option<String> {
    let settings: Vec<String> = statuses_of(frame, dif::STATUS_ISR)
        .filter(|s| s.subject == 1)
        .map(|s| s.text.as_str().to_owned())
        .collect();
    if settings.is_empty() {
        return with_links(row(loss), frame, max);
    }
    let full = row(loss.iter().cloned().chain(settings).collect());
    let linked = with_links(full.clone(), frame, max);
    if linked != full || statuses_of(frame, dif::STATUS_LINK_LOST).next().is_none() {
        return linked;
    }
    let short = row(loss);
    let linked = with_links(short.clone(), frame, max);
    if linked == short {
        full
    } else {
        linked
    }
}

/// What the display counted of its own this draw: the data blocks it could not place and the
/// ones it shortened.
// A7.2: cold struct, one per frame.
#[derive(Clone, Copy)]
pub struct BlockNotices {
    pub not_placed: usize,
    pub decluttered: usize,
    /// Aircraft marked `ISR` whose block has no room for the word (OA-DSP-181).
    pub isr_not_shown: usize,
}

/// The count of aircraft held at 5 NM, with how many of them show no `ISR` on the scope.
fn isr_count(count: Option<&str>, not_shown: usize) -> Option<String> {
    match (count, not_shown) {
        (count, 0) => count.map(str::to_owned),
        (Some(count), n) => Some(format!("{count}, {n} NOT SHOWN")),
        (None, n) => Some(format!("ISR {n} NOT SHOWN")),
    }
}

/// The mark of a sounding event on the strip: the net's two letters and the grade (`CA3`, `MS2`,
/// `MC0`, `EM0`). A kind this display has no word for has no mark.
fn aural_mark(event: &dif::AuralEvent) -> Option<String> {
    let word = match event.kind {
        dif::AURAL_CONFLICT_ALERT => "CA",
        dif::AURAL_TERRAIN => "MS",
        dif::AURAL_MODE_C_INTRUDER => "MC",
        dif::AURAL_EMERGENCY_CODE => "EM",
        _ => return None,
    };
    Some(format!("{word}{}", event.grade.min(9)))
}

/// The longest data-age text the row's right end carries (`DATA 00:00:00 AGE 99999 S`), which the
/// marks keep clear of.
const AGE_SAMPLE: &str = "DATA 00:00:00 AGE 99999 S";

/// The longest data-block notice the row's left end carries, which the marks keep clear of.
const NOTICE_SAMPLE: &str = "DATA BLOCK +4096 DECLUTTERED";

/// Draws a mark for each event that sounds, after `SND`, on the data-block row between the data-block
/// notice at its left and the data age at its right, and keeps the places of the events whose mark
/// fitted there for the report. This display plays nothing: the mark is what it has to show that a
/// sound is due. Events of a stop are not marked, and an event the room runs out for has none.
pub fn append_aural_marks(
    scope: &mut Replay,
    scratch: &mut DisplayScratch,
    sizes: &TextSizes,
    frame: &dif::PresentationFrame,
) -> Result<(), String> {
    scratch.aural_shown.clear();
    if !frame
        .aural
        .iter()
        .any(|e| e.phase != dif::AURAL_STOP && aural_mark(e).is_some())
    {
        return Ok(());
    }
    let placement = oa_display::core::status_strip::regional_status_plan_with(sizes)
        .map_err(err)?
        .row(StatusStripRow::DataBlockOmitted)
        .ok_or("status notice row is unavailable")?;
    let width = i32::try_from(scope.spec.width).map_err(|_| "frame width")?;
    let age = placement.bounds_for(AGE_SAMPLE).map_err(err)?;
    let notice = placement.bounds_for(NOTICE_SAMPLE).map_err(err)?;
    // The marks end 8 px before the data age's room and may begin 8 px after the notice's.
    let right = width
        .checked_sub(8 + (age.x1 - age.x0) + 8)
        .ok_or("frame width")?;
    let room = right - notice.x1 - 8;
    let mut text = String::from("SND");
    for (index, event) in frame.aural.iter().enumerate() {
        if event.phase == dif::AURAL_STOP {
            continue;
        }
        let Some(mark) = aural_mark(event) else {
            continue;
        };
        if text.len() + 1 + mark.len() > crate::setup::AURAL_NOTICE_BYTES {
            continue;
        }
        let longer = format!("{text} {mark}");
        let bounds = placement.bounds_for(&longer).map_err(err)?;
        if bounds.x1 - bounds.x0 > room {
            continue;
        }
        text = longer;
        scratch
            .aural_shown
            .push(u16::try_from(index).unwrap_or(u16::MAX));
    }
    if scratch.aural_shown.is_empty() {
        return Ok(());
    }
    oa_display::core::list::push_text(
        &mut scope.list,
        (right * 16, placement.y_px() * 16),
        placement.size(),
        oa_display::core::list::ALIGN_RIGHT,
        oa_display::core::palette::ALERT,
        placement.layer(),
        &text,
    )
    .map_err(err)
}

/// The strip's notices: the data-block row, the controls on the mode row and the track-loss row,
/// from the pieces the frame states and the counts the display made.
pub fn append_strip_notices(
    scope: &mut Replay,
    scratch: &mut DisplayScratch,
    sizes: &TextSizes,
    frame: &dif::PresentationFrame,
    blocks: BlockNotices,
) -> Result<(), String> {
    push_notices(scope, scratch, sizes, frame, blocks)?;
    // Last, so that it stands on no row the strip has.
    crate::emergency_list::draw_emergency_list(scope, scratch, frame, sizes)
}

fn push_notices(
    scope: &mut Replay,
    scratch: &mut DisplayScratch,
    sizes: &TextSizes,
    frame: &dif::PresentationFrame,
    blocks: BlockNotices,
) -> Result<(), String> {
    scratch.strip_named.clear();
    push_alert_controls_notice(scope, sizes, frame)?;
    append_aural_marks(scope, scratch, sizes, frame)?;
    let data_block = if blocks.not_placed > 0 {
        let notice = oa_display::core::status_strip::data_block_notice_text(blocks.not_placed)
            .map_err(err)?;
        Some(oa_display::core::text::text_str(&notice).to_owned())
    } else {
        None
    };
    let mut loss = Vec::new();
    let mut lost: Option<&str> = None;
    for status in statuses_of(frame, dif::STATUS_CAPACITY) {
        loss.push(status.text.as_str().to_owned());
        if status.subject == 3 {
            lost = Some(status.text.as_str());
        }
    }
    if blocks.decluttered > 0 {
        let notice = oa_display::core::status_strip::declutter_notice_text(blocks.decluttered)
            .map_err(err)?;
        loss.push(oa_display::core::text::text_str(&notice).to_owned());
    }
    if let Some(text) = data_block {
        push_strip_notice(scope, sizes, StatusStripRow::DataBlockOmitted, &text)?;
    }
    let max = oa_display::core::status_strip::regional_status_plan_with(sizes)
        .map_err(err)?
        .row(StatusStripRow::TrackLoss)
        .ok_or("track-loss notice row is unavailable")?
        .max_chars();
    let route = crate::route_status::RouteStatus {
        raised: strip_names(frame, dif::STRIP_ROUTE_RAISED_NAME),
        changed: strip_names(frame, dif::STRIP_ROUTE_CHANGED_NAME),
        put_off: overlays_of(frame, dif::OVERLAY_STRIP)
            .find(|o| o.state == dif::STRIP_ROUTE_PUT_OFF)
            .map_or(0, |o| u32::try_from(o.a).unwrap_or(0)),
    };
    let alt = strip_names(frame, dif::STRIP_ALT_NAME);
    let sua = sua_names(frame);
    // After the stop lines and before every other notice, and never dropped or cut by the row's
    // fit: a track held at 5 NM must stay on screen. The separation settings (subject 1) are an
    // ordinary notice and may give way (`row_and_links`).
    let held = statuses_of(frame, dif::STATUS_ISR).find(|s| s.subject == 0);
    let isr = isr_count(held.map(|s| s.text.as_str()), blocks.isr_not_shown);
    let isr = isr.as_deref();
    let crda_text = scratch.crda_notice.as_deref();
    let wake_text = scratch.wake_notice.as_deref();
    let codes_text = strip_text(frame, dif::STRIP_NO_CODE);
    let hold = strip_text(frame, dif::STRIP_HOLDS);
    let lead = lead_lines(frame);
    // A raised ALT, RTE or SUA line or the holds notice: one rule fits the whole row (strip_row.rs).
    let fitted = !alt.is_empty()
        || !route.raised.is_empty()
        || !sua.is_empty()
        || hold.is_some()
        || crda_text.is_some()
        || wake_text.is_some()
        || codes_text.is_some();
    let row = |loss: Vec<String>| {
        if !fitted {
            return other_row(frame, &lead, isr, lost, loss, &route, max);
        }
        let parts = RowParts {
            lead: lead.clone(),
            isr,
            alt: &alt,
            route: &route,
            sua: &sua,
            hold,
            // The ghosts' status and then the flights without a code are the last parts and may
            // always give way.
            rest: loss
                .iter()
                .map(|part| (part.clone(), lost == Some(part.as_str())))
                .chain(crda_text.map(|text| (text.to_owned(), false)))
                .chain(wake_text.map(|text| (text.to_owned(), false)))
                .chain(codes_text.map(|text| (text.to_owned(), false)))
                .collect(),
        };
        Some(fit_row(&parts, max))
    };
    if let Some(text) = row_and_links(frame, loss, max, row).filter(|text| !text.is_empty()) {
        push_loss_row(scope, scratch, sizes, &text)?;
        let lines: [(u8, &str, &[String]); 3] = [
            (dif::NET_LEVEL_BUST, "ALT", &alt),
            (dif::NET_ROUTE_CONFORMANCE, "RTE", &route.raised),
            (dif::NET_SPECIAL_USE_AIRSPACE, "SUA", &sua),
        ];
        note_named(scratch, frame, &text, lines);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Derivation: a frame's statuses are in the engine's ranking and the row leads with the log's
    // and the audit chain's lines in its own order, whatever order they come in; a status of
    // another kind is not one of them.
    // REQ: OA-AUDIT-018
    #[test]
    fn the_missing_entry_records_lead_the_loss_row_after_the_point_out_ends() {
        let status = |kind: u8, text: &str| {
            let mut record = dif::StatusRecord {
                kind,
                ..dif::StatusRecord::default()
            };
            record.text.set(text);
            record
        };
        let frame = dif::PresentationFrame {
            statuses: vec![
                status(
                    dif::STATUS_ENTRY_NOT_AUDITED,
                    "ENTRY NOT AUDITED 2 - REPORT TO TECHNICIAN",
                ),
                status(dif::STATUS_FROZEN, "PICTURE FROZEN"),
                status(dif::STATUS_POINTOUT_NOT_RECORDED, "PO END NOT RECORDED 1"),
            ],
            ..dif::PresentationFrame::default()
        };
        assert_eq!(
            lead_lines(&frame),
            [
                "PO END NOT RECORDED 1",
                "ENTRY NOT AUDITED 2 - REPORT TO TECHNICIAN"
            ]
        );
    }

    // Derivation: 42 and 19 characters and the bar between are 64. At 64 the row holds both whole;
    // at 63 the next step goes and the notice stays; at 40 the notice has no room either (19 + 3 +
    // 19 = 41) and gives way, not the line.
    // REQ: OA-AUDIT-018, OA-DSP-136
    #[test]
    fn a_full_row_drops_the_next_step_of_a_leading_line_before_a_notice() {
        let lead = ["ENTRY NOT AUDITED 2 - REPORT TO TECHNICIAN".to_owned()];
        let loss = ["12 TRACKS NOT SHOWN".to_owned()];
        let row = |max| loss_row_with_lead_lines(&lead, None, None, &loss, max);
        let whole = "ENTRY NOT AUDITED 2 - REPORT TO TECHNICIAN | 12 TRACKS NOT SHOWN";
        assert_eq!(row(whole.len()), whole);
        assert_eq!(
            row(whole.len() - 1),
            "ENTRY NOT AUDITED 2 | 12 TRACKS NOT SHOWN"
        );
        assert_eq!(row(40), "ENTRY NOT AUDITED 2");
    }
}

#[cfg(test)]
mod link_tests {
    use super::*;

    fn frame(names: &[&str]) -> dif::PresentationFrame {
        let mut frame = dif::PresentationFrame::default();
        for name in names {
            let mut status = dif::StatusRecord {
                kind: dif::STATUS_LINK_LOST,
                ..dif::StatusRecord::default()
            };
            status.text.set(&format!(
                "LINK {name} LOST - ALERT DATA MAY BE AFFECTED - REPORT TO TECHNICIAN"
            ));
            frame.statuses.push(status);
        }
        frame
    }

    // Derivation: the flight-table notice (capacity subject 4) after 18 characters and the bar is
    // 107, so a row of 60 holds its first 60 characters. Without the cut the row is handed on whole
    // and the frame is refused for its bounds.
    // REQ: OA-REG-146
    #[test]
    fn a_row_with_the_flight_table_notice_is_cut_to_its_width() {
        let notice = "FLIGHT TABLE FULL 1 FLIGHTS NOT TAKEN - NO FLIGHT DATA FOR THEM - REPORT TO TECHNICIAN";
        let mut frame = dif::PresentationFrame::default();
        let mut status = dif::StatusRecord {
            kind: dif::STATUS_CAPACITY,
            subject: 4,
            ..dif::StatusRecord::default()
        };
        status.text.set(notice);
        frame.statuses.push(status);
        let loss = vec!["TRACKS NOT SHOWN 9".to_owned(), notice.to_owned()];
        let route = crate::route_status::RouteStatus {
            raised: Vec::new(),
            changed: Vec::new(),
            put_off: 0,
        };
        let row = other_row(&frame, &[], None, None, loss, &route, 60);
        assert_eq!(
            row.as_deref(),
            Some("TRACKS NOT SHOWN 9 | FLIGHT TABLE FULL 1 FLIGHTS NOT TAKEN -")
        );
    }

    // Mutation killed: cut or drop a part of the row for the links, put them anywhere but last, or
    // leave out their number when not every name fits.
    // REQ: OA-DSP-198
    #[test]
    fn the_lost_links_end_the_row_in_the_room_left_and_cut_nothing() {
        let row = |names: &[&str], before: Option<&str>, max: usize| {
            with_links(before.map(str::to_owned), &frame(names), max)
        };
        assert_eq!(row(&[], Some("ISR 1"), 119).as_deref(), Some("ISR 1"));
        assert_eq!(row(&[], None, 119), None);
        assert_eq!(row(&["ZKC"], None, 119).as_deref(), Some("LINK LOST ZKC"));
        assert_eq!(
            row(&["ZKC", "ZDC"], Some("ISR 1"), 119).as_deref(),
            Some("ISR 1 | LINKS LOST 2: ZKC ZDC")
        );
        let names = ["KZKC", "KZDC", "CZWG"];
        assert_eq!(
            row(&names, Some("ISR 1"), 30).as_deref(),
            Some("ISR 1 | LINKS LOST 3: KZKC")
        );
        assert_eq!(
            row(&names, Some("ISR 1"), 20).as_deref(),
            Some("ISR 1 | LINKS LOST 3")
        );
        assert_eq!(
            row(&["KZKC"], Some("ISR 1"), 20).as_deref(),
            Some("ISR 1 | LINKS LOST 1")
        );
        // No room even for the number: the row is as it was, and the status is reported not shown.
        assert_eq!(row(&names, Some("ISR 1"), 19).as_deref(), Some("ISR 1"));
    }

    // Mutation killed: let the settings notice keep a lost link off the row, or drop it when the
    // links have room beside it, have none without it either, or none is lost.
    // REQ: OA-DSP-198, OA-DSP-140
    #[test]
    fn the_separation_settings_give_way_to_a_lost_link_that_has_no_room_beside_them() {
        let row = |names: &[&str], max: usize| {
            let mut frame = frame(names);
            let mut settings = dif::StatusRecord {
                kind: dif::STATUS_ISR,
                subject: 1,
                ..dif::StatusRecord::default()
            };
            settings.text.set("SEP TRACK");
            frame.statuses.push(settings);
            row_and_links(&frame, vec!["LOST".to_owned()], max, |loss| {
                Some(loss.join(" | "))
            })
        };
        let full = Some("LOST | SEP TRACK");
        assert_eq!(row(&[], 20).as_deref(), full);
        assert_eq!(
            row(&["KZDC"], 35).as_deref(),
            Some("LOST | SEP TRACK | LINK LOST KZDC")
        );
        assert_eq!(
            row(&["KZDC"], 31).as_deref(),
            Some("LOST | SEP TRACK | LINKS LOST 1")
        );
        assert_eq!(row(&["KZDC"], 30).as_deref(), Some("LOST | LINK LOST KZDC"));
        assert_eq!(row(&["KZDC"], 18).as_deref(), full);
    }
}

#[cfg(test)]
mod isr_count_tests {
    use super::isr_count;

    // The count of tracks held at 5 NM says how many of them have no word on the scope, and
    // stands as it is when all have.
    // REQ: OA-DSP-140, OA-DSP-181
    #[test]
    fn the_isr_count_says_how_many_are_not_shown() {
        assert_eq!(isr_count(Some("ISR 3"), 0).as_deref(), Some("ISR 3"));
        assert_eq!(
            isr_count(Some("ISR 3"), 2).as_deref(),
            Some("ISR 3, 2 NOT SHOWN")
        );
        assert_eq!(isr_count(None, 2).as_deref(), Some("ISR 2 NOT SHOWN"));
        assert_eq!(isr_count(None, 0), None);
    }
}
