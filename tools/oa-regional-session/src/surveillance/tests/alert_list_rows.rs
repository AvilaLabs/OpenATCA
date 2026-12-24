//! The two alert lists as the layout tests stand them among other things: drawn by the display's own
//! code, on a list and a projection of the test's choice.
use super::*;
use oa_display_interface as dif;
use oa_reference_display::scope::{draw_ca_list, draw_terrain_list, Place};

/// The rows of the pair and of the terrain alerts most tests list.
pub(super) const ROWS: (&str, &str) = ("WARN 123456/123457", "000100 WARNING?");
/// Rows with addresses at their widest and a doubt.
pub(super) const WIDE_ROWS: (&str, &str) = ("CAUT 10000000/20000000?", "30000000 WARNING?");

/// Draws the conflict list of `pairs` pairs with its doubt note, then the terrain list of `alerts`
/// alerts, each row the text of `rows` and, by turns, `OFF MAP` and `NO POSITION`. Returns the first
/// text row of the terrain list.
pub(super) fn draw_alert_lists(
    list: &mut DisplayList,
    projection: &Projection,
    sizes: &TextSizes,
    (pairs, alerts): (u32, u32),
    rows: (&str, &str),
) -> usize {
    let alert = |net, text| dif::AlertRecord {
        net,
        text: dif::Text::from_str_clipped(text).0,
        ..dif::AlertRecord::default()
    };
    let frame = dif::PresentationFrame {
        alerts: vec![
            alert(dif::NET_CONFLICT_ALERT, rows.0),
            alert(dif::NET_TERRAIN, rows.1),
        ],
        ..dif::PresentationFrame::default()
    };
    let listed: Vec<_> = (0..pairs)
        .map(|i| match i % 2 {
            0 => (0, CaPairState::OffMap),
            _ => (0, CaPairState::NoPosition),
        })
        .collect();
    draw_ca_list(list, projection, &listed, &frame, 3, sizes).expect("conflict list");
    let first = list.texts.x.len();
    let listed: Vec<_> = (0..alerts)
        .map(|i| match i % 2 {
            0 => (1, Place::OffMap),
            _ => (1, Place::NoPosition),
        })
        .collect();
    draw_terrain_list(list, projection, &listed, &frame, sizes).expect("terrain list");
    first
}
