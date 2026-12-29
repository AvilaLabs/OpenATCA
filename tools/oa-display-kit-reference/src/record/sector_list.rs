//! The scenario of a frame that tells the positions and who holds each sector (OA-DIF-066).

use super::*;

/// The name padded to the wire's eight bytes.
fn name(text: &str) -> [u8; 8] {
    let mut name = [0u8; 8];
    for (to, from) in name.iter_mut().zip(text.bytes()) {
        *to = from;
    }
    name
}

/// Two positions and two sectors; at the second frame the first position holds both.
pub(super) fn sector_list(b: &mut Builder) -> Result<Files, String> {
    let mut w = Writer::new(
        "sector_list",
        "the positions of a sector config and the holder of each sector, a sector moved between the two frames: nothing required, so the report names none",
    );
    for (second, holder) in [(0usize, "POS2"), (1, "POS1")] {
        let mut frame = b.base(second)?;
        // The last scenario states its own update numbers, as the first one has them.
        frame.header.sequence = second as u64 + 1;
        let record = |kind, number, id, other| dif::Overlay {
            kind,
            a: number,
            id: name(id),
            other: name(other),
            ..Default::default()
        };
        frame.overlays.extend([
            record(dif::OVERLAY_POSITION, 1, "POS1", ""),
            record(dif::OVERLAY_POSITION, 2, "POS2", ""),
            record(dif::OVERLAY_SECTOR, 1, "SECTOR1", "POS1"),
            record(dif::OVERLAY_SECTOR, 2, "SECTOR2", holder),
        ]);
        let bytes = w.publish(&frame)?;
        w.frame(&bytes, "");
    }
    Ok(w.finish())
}

/// A switch-over of two sectors: both on legacy, then `SECTOR1` cut over. Each frame has the
/// required status that names the sectors on legacy (OA-MIG-504).
pub(super) fn switch_over(b: &mut Builder) -> Result<Files, String> {
    let mut w = Writer::new(
        "switch_over",
        "a switch-over session: the source of each sector and the required status that names those on legacy, one fewer at the second frame",
    );
    let frames = [
        (0usize, "POS2", dif::SOURCE_LEGACY, "SECTOR1 SECTOR2"),
        (1, "POS1", dif::SOURCE_OPENATCA, "SECTOR2"),
    ];
    for (second, holder, first, legacy) in frames {
        let mut frame = b.base(second)?;
        frame.header.sequence = second as u64 + 1;
        let record = |kind, state, number, id, other| dif::Overlay {
            kind,
            state,
            a: number,
            id: name(id),
            other: name(other),
            ..Default::default()
        };
        frame.overlays.extend([
            record(dif::OVERLAY_SWITCHOVER, 0, 0, "", ""),
            record(dif::OVERLAY_POSITION, 0, 1, "POS1", ""),
            record(dif::OVERLAY_POSITION, 0, 2, "POS2", ""),
            record(dif::OVERLAY_SECTOR, first, 1, "SECTOR1", "POS1"),
            record(
                dif::OVERLAY_SECTOR,
                dif::SOURCE_LEGACY,
                2,
                "SECTOR2",
                holder,
            ),
        ]);
        let text = format!("ON LEGACY - DO NOT WORK: {legacy}");
        frame.statuses.push(dif::StatusRecord {
            kind: dif::STATUS_SOURCE,
            flags: dif::FLAG_REQUIRED,
            msg: 926,
            text: dif::Text::from_str_clipped(&text).0,
            ..Default::default()
        });
        let bytes = w.publish(&frame)?;
        w.frame(&bytes, "");
    }
    Ok(w.finish())
}
