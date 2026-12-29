//! What a switch-over session says of which system works each sector, drawn so that nobody works
//! from this one what legacy works (OA-MIG-504). Display only. Class: shell.
//!
//! The engine states the sectors on legacy as a status, which is drawn with the banner. Here are
//! the word at each target of such a sector, and what is said where the frame states no source for
//! a sector this scope draws: the display does not guess.

use oa_display::core::list::{push_text, ALIGN_CENTRE};
use oa_display::core::profile::TextSizes;
use oa_display::core::project::project;
use oa_display_interface as dif;
use oa_scope_core::frame::{replay_target_words, Replay};

/// The word at a target of a sector on legacy, and at one of a sector with no stated source.
const LEGACY: &str = "LEGACY";
const UNSTATED: &str = "NO SOURCE";
/// What the line of the sectors with no stated source begins with, and the most bytes of names
/// after it before they are counted instead.
const UNSTATED_LINE: &str = "SOURCE NOT STATED - DO NOT WORK: ";
const NAMES_MAX: usize = 70;

fn switching(frame: &dif::PresentationFrame) -> bool {
    let mut overlays = frame.overlays.iter();
    overlays.any(|o| o.kind == dif::OVERLAY_SWITCHOVER)
}

fn of_kind(frame: &dif::PresentationFrame, kind: u8) -> impl Iterator<Item = &dif::Overlay> {
    frame.overlays.iter().filter(move |o| o.kind == kind)
}

/// The source the frame states for `sector`: `None` when it states none this display knows.
fn source(frame: &dif::PresentationFrame, sector: [u8; 8]) -> Option<u8> {
    let mut records = of_kind(frame, dif::OVERLAY_SECTOR);
    let state = records.find(|o| o.id == sector)?.state;
    [dif::SOURCE_LEGACY, dif::SOURCE_OPENATCA]
        .contains(&state)
        .then_some(state)
}

/// Whether `unit` is a sector as far as the frame says: one of the config's, or one held here.
fn is_sector(frame: &dif::PresentationFrame, unit: [u8; 8]) -> bool {
    of_kind(frame, dif::OVERLAY_SECTOR)
        .chain(of_kind(frame, dif::OVERLAY_HELD_SECTOR))
        .any(|o| o.id == unit)
}

/// The word at a target of a flight that `owner` holds, in a switch-over session.
fn word(frame: &dif::PresentationFrame, owner: [u8; 8]) -> Option<&'static str> {
    match source(frame, owner) {
        Some(dif::SOURCE_LEGACY) => Some(LEGACY),
        Some(_) => None,
        None => is_sector(frame, owner).then_some(UNSTATED),
    }
}

/// The line that names the sectors this scope draws, its own or the config's when the frame does
/// not say which it holds, for which no source is stated.
pub(crate) fn unstated_line(frame: &dif::PresentationFrame) -> Option<String> {
    if !switching(frame) {
        return None;
    }
    let known = of_kind(frame, dif::OVERLAY_SECTORS_KNOWN).next().is_some();
    let kind = if known {
        dif::OVERLAY_HELD_SECTOR
    } else {
        dif::OVERLAY_SECTOR
    };
    let names: Vec<String> = of_kind(frame, kind)
        .filter(|o| source(frame, o.id).is_none())
        .map(|o| {
            let name = String::from_utf8_lossy(&o.id);
            name.trim_end_matches('\0').to_owned()
        })
        .collect();
    let all = names.join(" ");
    match names.len() {
        0 => None,
        count if all.len() > NAMES_MAX => Some(format!("{UNSTATED_LINE}{count} SECTORS")),
        _ => Some(format!("{UNSTATED_LINE}{all}")),
    }
}

/// The word of each target that is not this system's to work, with where it stands, in the order
/// of the tracks. Nothing in a session that is no switch-over.
fn words(frame: &dif::PresentationFrame) -> impl Iterator<Item = (i32, i32, &'static str)> + '_ {
    let drawn = switching(frame).then_some(&frame.tracks);
    drawn.into_iter().flatten().filter_map(move |track| {
        let target = track.scope.as_ref()?;
        let owned = target.held & dif::HELD_OWNER != 0;
        let word = word(frame, owned.then_some(target.owner)?)?;
        Some((track.lat_e7, track.lon_e7, word))
    })
}

/// Sets the word under each target that has one. Only a switch-over's display has the room for them.
pub(crate) fn append(
    scope: &mut Replay,
    sizes: &TextSizes,
    frame: &dif::PresentationFrame,
) -> Result<(), String> {
    if !switching(frame) {
        return Ok(());
    }
    replay_target_words(scope).map_err(|error| format!("source words: {error}"))?;
    let (list, projection) = (&mut scope.list, &scope.view.proj);
    let rect = crate::declutter::scope_rect(projection).ok_or("invalid scope bounds")?;
    let below = (i32::from(sizes.block) + 6) * 16;
    for (lat_e7, lon_e7, word) in words(frame) {
        let Some((x, y)) = project(projection, lat_e7, lon_e7) else {
            continue;
        };
        if !crate::declutter::on_scope(rect, (x, y)) {
            continue;
        }
        push_text(
            list,
            (x, y + below),
            sizes.block,
            ALIGN_CENTRE,
            oa_display::core::palette::TEXT,
            crate::declutter::CA_LABEL_LAYER,
            word,
        )
        .map_err(|error| format!("source word: {error:?}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(text: &str) -> [u8; 8] {
        let mut name = [0u8; 8];
        for (to, from) in name.iter_mut().zip(text.bytes()) {
            *to = from;
        }
        name
    }

    fn record(kind: u8, state: u8, id: &str) -> dif::Overlay {
        dif::Overlay {
            kind,
            state,
            id: name(id),
            ..Default::default()
        }
    }

    fn target(owner: &str) -> dif::TrackRecord {
        dif::TrackRecord {
            scope: Some(dif::ScopeTarget {
                held: dif::HELD_OWNER,
                owner: name(owner),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    // Derivation: A is on legacy, B on this system, C has no stated source; UNIT9 is no sector.
    // The scope holds B and C, so only C is named as unstated. Without the switch-over record the
    // frame is that of a session with one source and nothing is said.
    // REQ: OA-MIG-504
    #[test]
    fn a_flight_of_a_legacy_sector_is_marked_and_a_source_not_stated_is_said() {
        let mut frame = dif::PresentationFrame {
            overlays: vec![
                record(dif::OVERLAY_SECTOR, dif::SOURCE_LEGACY, "A"),
                record(dif::OVERLAY_SECTOR, dif::SOURCE_OPENATCA, "B"),
                record(dif::OVERLAY_SECTOR, 0, "C"),
                record(dif::OVERLAY_SECTORS_KNOWN, 0, ""),
                record(dif::OVERLAY_HELD_SECTOR, 0, "B"),
                record(dif::OVERLAY_HELD_SECTOR, 0, "C"),
            ],
            tracks: ["A", "B", "C", "UNIT9"].map(target).to_vec(),
            ..Default::default()
        };
        assert_eq!(words(&frame).count(), 0);
        assert_eq!(unstated_line(&frame), None);
        let switch = record(dif::OVERLAY_SWITCHOVER, 0, "");
        frame.overlays.insert(0, switch);
        let said: Vec<_> = words(&frame).map(|(_, _, word)| word).collect();
        assert_eq!(said, [LEGACY, UNSTATED]);
        let line = "SOURCE NOT STATED - DO NOT WORK: C";
        assert_eq!(unstated_line(&frame).as_deref(), Some(line));
    }
}
