//! The ERAM look (**core**, B1, B2): a second way to draw the same picture, chosen per position, that follows what
//! the R-side of an en route centre shows. The product look stays the default and nothing it draws changes.
//!
//! What is here, each with its source (the tests carry the requirement, `OA-DSP-150` to `OA-DSP-153`):
//!
//! - the palette ([`ERAM_PALETTE`]), read from the two NTSB docket photographs of real ERAM screens, CEN15FA316
//!   Figure 2 (page 7) and ERA20LA315 Figures 3 and 4 (pages 8 and 9): a near-black ground, one pale yellow-green for
//!   every data block, and thin dim grey map lines. The values were sampled from the photographs by eye and by pixel,
//!   so they are close and not exact;
//! - the altitude filter ([`AltitudeFilter`]) of FAA JO 7110.65BB 5-13-5;
//! - the conflict alert banner ([`push_conflict_banner`]) of CEN15FA316 Figure 2.
//!
//! What is ours and not read from a public source is said where it is used. The data block lines are in
//! `traffic.rs` (`draw_eram_block`).

use crate::core::list::{
    push_line, push_rect, push_text, DisplayError, DisplayList, ListCaps, ALIGN_CENTRE, ALIGN_LEFT,
};
use crate::core::palette::{self, PALETTE, PALETTE_LEN};
use crate::core::profile::follow_size;
use crate::core::text::{
    text_new, text_push_char, text_push_dec, text_push_str, text_str, TextBuf,
};

/// How a position draws. The product look is the default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Look {
    /// The product's own palette, data blocks and alert list.
    #[default]
    Product,
    /// The ERAM look of this module.
    Eram,
}

/// The ERAM palette: the same indices as [`PALETTE`], so a display list is drawn in either look unchanged.
///
/// Sources and decisions, entry by entry (the photographs are the NTSB exhibits named in the module header):
///
/// - background: near black with a faint blue cast (both photographs). Ours in the exact value.
/// - text, the data block of an owned or handed-off track: pale yellow-green, sampled at about (224, 240, 128) from
///   the full blocks of ERA20LA315 Figure 4. Bright.
/// - target, the limited block of a track another position owns: the same hue, dimmer. ERA20LA315 Figure 4 shows
///   the limited blocks (N715CC 059, N1437A 114) as the same hue as the full block; the lower brightness follows the
///   vNAS emulation, which has a separate brightness control for limited blocks (community emulation).
/// - airway, fix, airport, ring: thin grey map lines, dimmer than the data text, the airport rings faintest
///   (ERA20LA315 Figures 3 and 4).
/// - the own and neighbour boundaries, the special use airspace and the alert and handoff colours are ours: the
///   photographs show an orange polygon (probably special use airspace) that this look draws in the special use
///   colour, and no handoff or alert colour a crop shows. The alert stays the product's red, which is the one
///   colour that is never a data colour.
pub const ERAM_PALETTE: [u32; PALETTE_LEN] = [
    0x0006_080C, // background
    0x00E0_F080, // text: owned and handoff blocks, bright pale yellow-green
    0x00C4_C8B8, // own boundary, high: light grey, solid
    0x00C4_C8B8, // own boundary, low: light grey, dashed
    0x0078_7C72, // airway: dim grey, dashed in the photographs
    0x0084_8878, // fix: small light grey mark
    0x0068_6C66, // airport: faint grey ring
    0x0030_3430, // range ring: faintest
    0x0080_8478, // dim text
    0x00FF_5A4F, // alert: the product's red, ours
    0x0070_7468, // neighbour boundary, high
    0x0070_7468, // neighbour boundary, low
    0x0098_A864, // target: the limited block, the same hue as text, dimmer
    0x00E0_F080, // handoff offered: a full block, so as bright as an owned one
    0x00E0_F080, // handoff accepted: the same
    0x00B0_6A30, // special use airspace: the photographs' orange outline
    // The weather levels: the product's ramp, ours (the photographs show no weather).
    0x0016_202A,
    0x0019_2831,
    0x001D_3138,
    0x0020_3C40,
    0x0023_4849,
    0x0025_5753,
    0x004A_4466,
];

/// The palette table of a look.
pub const fn palette_of(look: Look) -> &'static [u32; PALETTE_LEN] {
    match look {
        Look::Product => &PALETTE,
        Look::Eram => &ERAM_PALETTE,
    }
}

/// The margin beyond the sector's stratum that the filter must include, feet, where 1,000 ft vertical separation
/// applies (JO 7110.65BB 5-13-5).
pub const MARGIN_1000_FT: i32 = 1_200;
/// The same where 2,000 ft vertical separation applies (JO 7110.65BB 5-13-5).
pub const MARGIN_2000_FT: i32 = 2_200;
/// The altitude above which 2,000 ft separation applies, feet: the top of RVSM airspace, FL410.
pub const RVSM_TOP_FT: i32 = 41_000;

/// The altitude filter of a position: the lowest and highest altitude, feet, whose traffic is drawn. An aircraft
/// with no altitude is never hidden by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, one per position.
pub struct AltitudeFilter {
    lower_ft: i32,
    upper_ft: i32,
}

/// Rounds `ft` up to a whole hundred feet.
const fn up_to_hundred(ft: i32) -> i32 {
    i32::div_euclid(ft + 99, 100) * 100
}

impl AltitudeFilter {
    /// A filter from `lower_ft` to `upper_ft`, both ends in; `None` when the lower is above the upper.
    pub const fn new(lower_ft: i32, upper_ft: i32) -> Option<Self> {
        if lower_ft > upper_ft {
            None
        } else {
            Some(Self { lower_ft, upper_ft })
        }
    }

    /// The default limits of a position that works `floor_ft` to `ceiling_ft`: its stratum plus the margin beyond
    /// each end, 1,200 ft where 1,000 ft separation applies and 2,200 ft where 2,000 ft applies (JO 7110.65BB
    /// 5-13-5: "the sector's own altitude stratum plus 1,200 ft above the highest and below the lowest"). The ends
    /// are whole hundreds of feet, the lower rounded down and the upper rounded up, so the margin is never less
    /// than the rule's.
    pub const fn for_stratum(floor_ft: i32, ceiling_ft: i32) -> Self {
        let below = if floor_ft > RVSM_TOP_FT {
            MARGIN_2000_FT
        } else {
            MARGIN_1000_FT
        };
        let above = if ceiling_ft > RVSM_TOP_FT {
            MARGIN_2000_FT
        } else {
            MARGIN_1000_FT
        };
        Self {
            lower_ft: i32::div_euclid(floor_ft - below, 100) * 100,
            upper_ft: up_to_hundred(ceiling_ft + above),
        }
    }

    pub const fn lower_ft(&self) -> i32 {
        self.lower_ft
    }

    pub const fn upper_ft(&self) -> i32 {
        self.upper_ft
    }

    /// Whether traffic at `alt_ft` is drawn: at or between the limits. `no_alt` is the caller's sentinel for an
    /// unknown altitude, which is drawn: an unknown is never taken for out of range.
    pub const fn admits(&self, alt_ft: i32, no_alt: i32) -> bool {
        alt_ft == no_alt || (alt_ft >= self.lower_ft && alt_ft <= self.upper_ft)
    }

    /// Writes the status text, `ALT FILTER 078-252`: the limits in hundreds of feet, three digits each.
    pub fn status_text(&self, b: &mut TextBuf) {
        text_push_str(b, "ALT FILTER ");
        text_push_dec(b, u64::from(self.lower_ft.max(0).unsigned_abs() / 100), 3);
        text_push_char(b, b'-');
        text_push_dec(b, u64::from(self.upper_ft.max(0).unsigned_abs() / 100), 3);
    }
}

/// Text size of the banner's rows, pixels.
pub const BANNER_SIZE: u8 = 12;
/// Row pitch of the banner, pixels.
pub const BANNER_PITCH_PX: i32 = 18;
/// Characters of an identity in a banner row: the callsign at its longest.
pub const BANNER_ID_CHARS: i32 = 8;
/// Rows of pairs the banner lists before it says how many more there are.
pub const BANNER_ROWS: usize = 4;
/// Padding inside the banner frame, pixels.
const BANNER_PAD_PX: i32 = 8;

/// Width of the banner, pixels: the two identity columns, a gap of three characters and the padding.
pub const fn banner_width_px() -> i32 {
    banner_width_px_at(BANNER_SIZE)
}

/// [`banner_width_px`] for rows of text size `size`.
pub const fn banner_width_px_at(size: u8) -> i32 {
    (2 * BANNER_ID_CHARS + 3) * size as i32 + 2 * BANNER_PAD_PX
}

/// The row pitch of a banner of text size `size`: [`BANNER_PITCH_PX`] at [`BANNER_SIZE`], growing by
/// [`follow_size`] above it.
pub fn banner_pitch_px_at(size: u8) -> i32 {
    follow_size(BANNER_PITCH_PX as u32, BANNER_SIZE, size)
        .and_then(|v| i32::try_from(v).ok())
        .unwrap_or(BANNER_PITCH_PX)
}

/// Height of the banner for `rows` pair rows and `more` pairs not listed, pixels: the title row, a row for each pair
/// and a row for the count of the rest.
pub const fn banner_height_px(rows: usize, more: usize) -> i32 {
    let lines = 1 + rows + if more > 0 { 1 } else { 0 };
    lines as i32 * BANNER_PITCH_PX + 2 * 4
}

/// [`banner_height_px`] for rows of text size `size`.
pub fn banner_height_px_at(rows: usize, more: usize, size: u8) -> i32 {
    let lines = 1 + rows + if more > 0 { 1 } else { 0 };
    lines as i32 * banner_pitch_px_at(size) + 2 * 4
}

/// What a banner of `rows` pair rows adds to a list.
pub const fn banner_caps(rows: usize) -> ListCaps {
    ListCaps {
        lines: 5,
        rects: 1,
        circles: 0,
        polylines: 0,
        poly_vertices: 0,
        texts: 2 + 2 * rows,
        text_bytes: 16 + 2 * rows * (BANNER_ID_CHARS as usize + 1) + 24,
    }
}

/// What a banner of `rows` pair rows, each with the marks of its grade, adds to a list: [`banner_caps`] and a text of
/// at most [`BANNER_MARK_CHARS`] for each row.
pub const fn banner_graded_caps(rows: usize) -> ListCaps {
    let plain = banner_caps(rows);
    ListCaps {
        texts: plain.texts + rows,
        text_bytes: plain.text_bytes + rows * (BANNER_MARK_CHARS + 1),
        ..plain
    }
}

/// Draws the conflict alert banner as the real ERAM screen shows it (NTSB CEN15FA316 Figure 2, page 7): a framed box
/// headed `CONFLICT ALERT`, and under it a row for each pair that names both aircraft. The photograph shows one pair
/// in the pale data colour on the dark ground. Whatever of the rest is ours: the row that counts the pairs beyond the
/// rows shown (`+3 MORE`), the opaque ground, the pitch and the width.
///
/// `origin` is the top left of the box in pixels. The box is drawn on `layer` over an opaque rectangle one layer
/// below. Returns the box as `[x0, y0, x1, y1]` pixels. A pair is two identities, each at most [`BANNER_ID_CHARS`]
/// characters; `more` is the count of pairs the caller did not pass.
pub fn push_conflict_banner(
    list: &mut DisplayList,
    origin: (i32, i32),
    pairs: &[(&str, &str)],
    more: usize,
    layer: u8,
) -> Result<[i32; 4], DisplayError> {
    push_conflict_banner_at(list, origin, pairs, more, layer, BANNER_SIZE)
}

/// [`push_conflict_banner`] with the rows at text size `size` and the pitch and width following it.
pub fn push_conflict_banner_at(
    list: &mut DisplayList,
    origin: (i32, i32),
    pairs: &[(&str, &str)],
    more: usize,
    layer: u8,
    size: u8,
) -> Result<[i32; 4], DisplayError> {
    let rows = pairs.iter().map(|&(a, b)| (a, b, ""));
    banner_rows(list, origin, rows, more, layer, size)
}

/// Marks of a banner row's grade, at most this many characters: they stand in the gap of three
/// characters between the two identities, at the least of them.
pub const BANNER_MARK_CHARS: usize = 2;

/// [`push_conflict_banner_at`] with a third text for each row, the marks of its grade (`!` or
/// `!!`, at most [`BANNER_MARK_CHARS`]), drawn in the gap between the two identities. An empty
/// text draws nothing.
pub fn push_conflict_banner_graded_at(
    list: &mut DisplayList,
    origin: (i32, i32),
    pairs: &[(&str, &str, &str)],
    more: usize,
    layer: u8,
    size: u8,
) -> Result<[i32; 4], DisplayError> {
    banner_rows(list, origin, pairs.iter().copied(), more, layer, size)
}

/// The banner of `pairs`, each two identities and the marks of its grade.
fn banner_rows<'a>(
    list: &mut DisplayList,
    origin: (i32, i32),
    pairs: impl ExactSizeIterator<Item = (&'a str, &'a str, &'a str)>,
    more: usize,
    layer: u8,
    size: u8,
) -> Result<[i32; 4], DisplayError> {
    let pitch = banner_pitch_px_at(size);
    let rows = pairs.len().min(BANNER_ROWS);
    let more = more + pairs.len() - rows;
    let (x0, y0) = origin;
    let x1 = x0 + banner_width_px_at(size);
    let y1 = y0 + banner_height_px_at(rows, more, size);
    let ink = palette::TEXT;
    push_rect(
        list,
        (x0 * 16, y0 * 16),
        (x1 * 16, y1 * 16),
        palette::BACKGROUND,
        layer.saturating_sub(1),
    )?;
    for (a, b) in [
        ((x0, y0), (x1, y0)),
        ((x1, y0), (x1, y1)),
        ((x1, y1), (x0, y1)),
        ((x0, y1), (x0, y0)),
    ] {
        push_line(list, (a.0 * 16, a.1 * 16), (b.0 * 16, b.1 * 16), ink, layer)?;
    }
    let title_h = pitch + 4;
    push_line(
        list,
        (x0 * 16, (y0 + title_h) * 16),
        (x1 * 16, (y0 + title_h) * 16),
        ink,
        layer,
    )?;
    push_text(
        list,
        (((x0 + x1) / 2) * 16, (y0 + 4) * 16),
        size,
        ALIGN_CENTRE,
        ink,
        layer,
        "CONFLICT ALERT",
    )?;
    let col = BANNER_ID_CHARS * i32::from(size) + 3 * i32::from(size);
    for (n, (a, b, marks)) in pairs.take(rows).enumerate() {
        let y = y0 + title_h + 4 + n as i32 * pitch;
        if !marks.is_empty() && marks.len() <= BANNER_MARK_CHARS {
            push_text(
                list,
                (
                    (x0 + BANNER_PAD_PX + BANNER_ID_CHARS * i32::from(size) + i32::from(size) / 2)
                        * 16,
                    y * 16,
                ),
                size,
                ALIGN_LEFT,
                palette::ALERT,
                layer,
                marks,
            )?;
        }
        push_text(
            list,
            ((x0 + BANNER_PAD_PX) * 16, y * 16),
            size,
            ALIGN_LEFT,
            ink,
            layer,
            a,
        )?;
        push_text(
            list,
            ((x0 + BANNER_PAD_PX + col) * 16, y * 16),
            size,
            ALIGN_LEFT,
            ink,
            layer,
            b,
        )?;
    }
    if more > 0 {
        let mut t = text_new();
        text_push_char(&mut t, b'+');
        text_push_dec(&mut t, more as u64, 1);
        text_push_str(&mut t, " MORE");
        push_text(
            list,
            (
                (x0 + BANNER_PAD_PX) * 16,
                (y0 + title_h + 4 + rows as i32 * pitch) * 16,
            ),
            size,
            ALIGN_LEFT,
            ink,
            layer,
            text_str(&t),
        )?;
    }
    Ok([x0, y0, x1, y1])
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;
    use crate::core::list::{list_new, ListCaps};
    use crate::core::traffic::NO_ALT;

    fn luminance(c: u32) -> f64 {
        let lin = |shift: u32| {
            let v = f64::from((c >> shift) & 255) / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(16) + 0.7152 * lin(8) + 0.0722 * lin(0)
    }

    fn contrast(a: u32, b: u32) -> f64 {
        let (la, lb) = (luminance(a), luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    // The data colour is one hue in two brightnesses, and everything a controller reads has contrast on the ground.
    // REQ: OA-DSP-150
    #[test]
    fn the_eram_palette_has_one_data_hue_bright_for_full_blocks_and_dimmer_for_limited() {
        let p = &ERAM_PALETTE;
        let at = |i: u8| p[usize::from(i)];
        // Near black ground.
        assert!(luminance(at(palette::BACKGROUND)) < 0.005);
        // The full block colour is the sampled pale yellow-green.
        assert_eq!(at(palette::TEXT), 0x00E0_F080);
        // A handed-off block is a full block: as bright as an owned one.
        assert_eq!(at(palette::HANDOFF_OFFERED), at(palette::TEXT));
        assert_eq!(at(palette::HANDOFF_ACCEPTED), at(palette::TEXT));
        // The limited block is dimmer, in the same hue (the ratios of red to green agree within a tenth).
        let (bright, dim) = (at(palette::TEXT), at(palette::TARGET));
        assert!(luminance(dim) < luminance(bright) * 0.6);
        let hue = |c: u32| f64::from((c >> 16) & 255) / f64::from((c >> 8) & 255);
        assert!(
            (hue(bright) - hue(dim)).abs() < 0.1,
            "{} {}",
            hue(bright),
            hue(dim)
        );
        // Both read on the ground, and the map is dimmer than the data.
        for c in [bright, dim] {
            assert!(contrast(c, at(palette::BACKGROUND)) >= 4.5);
        }
        for i in [
            palette::AIRWAY,
            palette::FIX,
            palette::AIRPORT,
            palette::RING,
        ] {
            assert!(luminance(at(i)) < luminance(dim), "map entry {i}");
        }
        // The alert is not a data colour.
        assert_ne!(at(palette::ALERT), bright);
        assert_ne!(at(palette::ALERT), dim);
    }

    // The table of a look is the one of that look, and the product's is untouched.
    // REQ: OA-DSP-150
    #[test]
    fn a_look_names_its_own_palette_and_the_product_default_is_the_product_table() {
        assert_eq!(Look::default(), Look::Product);
        assert_eq!(palette_of(Look::Product), &PALETTE);
        assert_eq!(palette_of(Look::Eram), &ERAM_PALETTE);
        assert_ne!(PALETTE, ERAM_PALETTE);
    }

    // The rule: stratum plus 1,200 ft beyond, 2,200 ft where 2,000 ft separation applies (JO 7110.65BB 5-13-5).
    // REQ: OA-DSP-153
    #[test]
    fn the_default_limits_are_the_stratum_plus_the_margin_of_the_rule() {
        // Low position: 9,000 ft to below FL240: 7,800 to 25,200 (the ceiling is the top of FL239.99).
        let low = AltitudeFilter::for_stratum(9_000, 23_999);
        assert_eq!((low.lower_ft(), low.upper_ft()), (7_800, 25_200));
        // High position: FL240 to FL450: the top is above FL410, where 2,000 ft applies.
        let high = AltitudeFilter::for_stratum(24_000, 45_000);
        assert_eq!((high.lower_ft(), high.upper_ft()), (22_800, 47_200));
        // At and below FL410 on both ends the margin is 1,200.
        let mid = AltitudeFilter::for_stratum(30_000, 41_000);
        assert_eq!((mid.lower_ft(), mid.upper_ft()), (28_800, 42_200));
        // Both ends above FL410 take the larger margin.
        let top = AltitudeFilter::for_stratum(41_100, 45_000);
        assert_eq!((top.lower_ft(), top.upper_ft()), (38_900, 47_200));
        // An end that is not a whole hundred rounds outwards, never inwards.
        let odd = AltitudeFilter::for_stratum(9_050, 20_001);
        assert_eq!((odd.lower_ft(), odd.upper_ft()), (7_800, 21_300));
    }

    // REQ: OA-DSP-153
    #[test]
    fn the_filter_includes_both_limits_and_hides_a_foot_beyond_them() {
        let f = AltitudeFilter::new(7_800, 25_200).unwrap();
        assert!(f.admits(7_800, NO_ALT));
        assert!(f.admits(7_801, NO_ALT));
        assert!(!f.admits(7_799, NO_ALT));
        assert!(f.admits(25_200, NO_ALT));
        assert!(f.admits(25_199, NO_ALT));
        assert!(!f.admits(25_201, NO_ALT));
        // An unknown altitude is never taken for out of range.
        assert!(f.admits(NO_ALT, NO_ALT));
        assert!(AltitudeFilter::new(100, 99).is_none());
        assert!(AltitudeFilter::new(100, 100).is_some());
    }

    // REQ: OA-DSP-153
    #[test]
    fn the_status_text_gives_the_limits_in_hundreds_of_feet() {
        let mut b = text_new();
        AltitudeFilter::for_stratum(9_000, 23_999).status_text(&mut b);
        assert_eq!(text_str(&b), "ALT FILTER 078-252");
        let mut b = text_new();
        AltitudeFilter::new(0, 60_000).unwrap().status_text(&mut b);
        assert_eq!(text_str(&b), "ALT FILTER 000-600");
        // A negative limit is written as zero rather than as a wrapped number.
        let mut b = text_new();
        AltitudeFilter::new(-500, 5_000)
            .unwrap()
            .status_text(&mut b);
        assert_eq!(text_str(&b), "ALT FILTER 000-050");
    }

    fn banner_list(rows: usize) -> DisplayList {
        let c = banner_caps(rows);
        list_new(ListCaps {
            lines: c.lines,
            rects: c.rects,
            circles: 0,
            polylines: 0,
            poly_vertices: 0,
            texts: c.texts,
            text_bytes: c.text_bytes,
        })
        .unwrap()
    }

    fn texts(l: &DisplayList) -> Vec<String> {
        (0..l.texts.x.len())
            .map(|n| {
                let s = l.texts.start[n] as usize;
                l.text[s..s + l.texts.len[n] as usize].to_owned()
            })
            .collect()
    }

    // The banner names both aircraft of a pair under the title (CEN15FA316 Figure 2).
    // REQ: OA-DSP-152
    #[test]
    fn the_banner_with_one_alert_is_a_framed_title_and_one_row_naming_both_aircraft() {
        let mut l = banner_list(1);
        let b = push_conflict_banner(&mut l, (10, 20), &[("N252G", "TFC1200")], 0, 12).unwrap();
        assert_eq!(texts(&l), ["CONFLICT ALERT", "N252G", "TFC1200"]);
        assert_eq!(
            b,
            [10, 20, 10 + banner_width_px(), 20 + banner_height_px(1, 0)]
        );
        // Four sides of the frame and the line under the title.
        assert_eq!(l.lines.x0.len(), 5);
        // The ground rectangle is under the frame.
        assert_eq!((l.rects.layer[0], l.lines.layer[0]), (11, 12));
        // The second identity is in the second column, right of the first.
        assert!(l.texts.x[2] > l.texts.x[1]);
        assert_eq!(l.texts.y[1], l.texts.y[2]);
        // The title is centred in the box.
        assert_eq!(l.texts.align[0], ALIGN_CENTRE);
        assert_eq!(l.texts.x[0], ((b[0] + b[2]) / 2) * 16);
    }

    // REQ: OA-DSP-152
    #[test]
    fn the_banner_with_several_alerts_lists_a_row_each_and_counts_the_rest() {
        let pairs: Vec<(&str, &str)> = vec![("AAL1", "UAL2"), ("DAL3", "SWA4"), ("N5", "N6")];
        let mut l = banner_list(3);
        let b = push_conflict_banner(&mut l, (0, 0), &pairs, 0, 12).unwrap();
        assert_eq!(
            texts(&l),
            ["CONFLICT ALERT", "AAL1", "UAL2", "DAL3", "SWA4", "N5", "N6"]
        );
        assert_eq!(b[3], banner_height_px(3, 0));
        // Rows are one pitch apart.
        assert_eq!(l.texts.y[3] - l.texts.y[1], BANNER_PITCH_PX * 16);
        // Beyond the rows shown, the count of the rest is a row of its own and the box grows by it.
        let many: Vec<(&str, &str)> = (0..7).map(|_| ("A", "B")).collect();
        let mut l = banner_list(BANNER_ROWS);
        let b = push_conflict_banner(&mut l, (0, 0), &many, 2, 12).unwrap();
        let t = texts(&l);
        assert_eq!(t.len(), 1 + 2 * BANNER_ROWS + 1);
        assert_eq!(t.last().unwrap(), "+5 MORE");
        assert_eq!(b[3], banner_height_px(BANNER_ROWS, 5));
        assert!(banner_height_px(BANNER_ROWS, 5) > banner_height_px(BANNER_ROWS, 0));
        assert_eq!(banner_height_px(1, 0), 2 * BANNER_PITCH_PX + 8);
    }

    // The banner's capacity covers what it draws, at its fullest.
    // REQ: OA-DSP-152
    #[test]
    fn the_banner_fits_the_capacity_it_asks_for() {
        let many: Vec<(&str, &str)> = (0..9).map(|_| ("ABCDEFGH", "IJKLMNOP")).collect();
        let mut l = banner_list(BANNER_ROWS);
        assert!(push_conflict_banner(&mut l, (0, 0), &many, 12, 12).is_ok());
        assert_eq!(banner_caps(BANNER_ROWS).rects, 1);
    }

    // The margin is 1,200 ft up to FL410 and 2,200 ft above it, each end by its own altitude (JO 7110.65BB 5-13-5).
    // REQ: OA-DSP-153
    #[test]
    fn the_wider_margin_starts_one_foot_above_fl410() {
        let at = |floor, ceiling| {
            let f = AltitudeFilter::for_stratum(floor, ceiling);
            (f.lower_ft(), f.upper_ft())
        };
        assert_eq!(at(41_000, 41_000), (39_800, 42_200));
        assert_eq!(at(41_100, 41_100), (38_900, 43_300));
        assert_eq!(at(9_000, 23_999), (7_800, 25_200));
    }

    // The banner is where its geometry says: the frame, the title rule, the rows and the count of the rest.
    // REQ: OA-DSP-152
    #[test]
    fn the_banner_is_drawn_at_its_exact_geometry() {
        let rows = |l: &DisplayList| -> Vec<(String, i32, i32)> {
            (0..l.texts.x.len())
                .map(|n| {
                    let s = l.texts.start[n] as usize;
                    (
                        l.text[s..s + l.texts.len[n] as usize].to_owned(),
                        l.texts.x[n] / 16,
                        l.texts.y[n] / 16,
                    )
                })
                .collect()
        };
        assert_eq!(banner_width_px(), 244);
        assert_eq!(banner_height_px(1, 0), 44);
        assert_eq!(banner_height_px(4, 2), 116);
        let mut l = list_new(banner_caps(1)).unwrap();
        let box_ = push_conflict_banner(&mut l, (10, 20), &[("UAL1", "DAL2")], 0, 14).unwrap();
        assert_eq!(box_, [10, 20, 254, 64]);
        assert_eq!(
            (
                l.rects.x0[0],
                l.rects.y0[0],
                l.rects.x1[0],
                l.rects.y1[0],
                l.rects.layer[0]
            ),
            (160, 320, 4064, 1024, 13)
        );
        let lines: Vec<(i32, i32, i32, i32)> = (0..l.lines.x0.len())
            .map(|n| (l.lines.x0[n], l.lines.y0[n], l.lines.x1[n], l.lines.y1[n]))
            .collect();
        assert_eq!(
            lines,
            [
                (160, 320, 4064, 320),
                (4064, 320, 4064, 1024),
                (4064, 1024, 160, 1024),
                (160, 1024, 160, 320),
                (160, 672, 4064, 672),
            ]
        );
        assert!(l.lines.layer.iter().all(|&layer| layer == 14));
        assert_eq!(
            rows(&l),
            [
                ("CONFLICT ALERT".to_owned(), 132, 24),
                ("UAL1".to_owned(), 18, 46),
                ("DAL2".to_owned(), 150, 46),
            ]
        );
        assert_eq!(l.texts.size[0], 12);
        // Six pairs and one more the caller counted: four rows and `+3 MORE` under them.
        let pairs = [
            ("A1", "B1"),
            ("A2", "B2"),
            ("A3", "B3"),
            ("A4", "B4"),
            ("A5", "B5"),
            ("A6", "B6"),
        ];
        let mut l = list_new(banner_caps(4)).unwrap();
        let box_ = push_conflict_banner(&mut l, (10, 20), &pairs, 1, 14).unwrap();
        assert_eq!(box_, [10, 20, 254, 20 + banner_height_px(4, 3)]);
        let r = rows(&l);
        assert_eq!(r[1], ("A1".to_owned(), 18, 46));
        assert_eq!(r[8], ("B4".to_owned(), 150, 100));
        assert_eq!(r[9], ("+3 MORE".to_owned(), 18, 118));
        assert_eq!(r.len(), 10);
    }

    // What the banner asks of the list is what it draws and no more.
    // REQ: OA-DSP-152
    #[test]
    fn the_banner_asks_for_exactly_what_it_draws() {
        for (rows, texts, bytes) in [(0, 2, 40), (1, 4, 58), (4, 10, 112)] {
            let c = banner_caps(rows);
            assert_eq!(
                (c.lines, c.rects, c.texts, c.text_bytes),
                (5, 1, texts, bytes),
                "{rows}"
            );
        }
    }

    // A graded banner draws the marks of each row between its two names, in the alert colour, nothing for an empty
    // mark, and asks the list for exactly the texts it draws; the count of the rest is as before.
    // REQ: OA-DSP-174
    #[test]
    fn a_graded_banner_draws_the_marks_between_the_names_and_counts_the_rest() {
        let pairs = [
            ("A1", "B1", "!!"),
            ("A2", "B2", "!"),
            ("A3", "B3", ""),
            ("A4", "B4", "!!"),
            ("A5", "B5", "!"),
            ("A6", "B6", ""),
        ];
        let mut l = list_new(banner_graded_caps(4)).unwrap();
        let box_ =
            push_conflict_banner_graded_at(&mut l, (10, 20), &pairs, 1, 14, BANNER_SIZE).unwrap();
        assert_eq!(box_, [10, 20, 254, 20 + banner_height_px(4, 3)]);
        let texts: Vec<(String, u8)> = (0..l.texts.x.len())
            .map(|n| {
                let s = l.texts.start[n] as usize;
                (
                    l.text[s..s + l.texts.len[n] as usize].to_owned(),
                    l.texts.colour[n],
                )
            })
            .collect();
        let marks: Vec<&str> = texts
            .iter()
            .filter(|(t, _)| t.starts_with('!'))
            .map(|(t, _)| t.as_str())
            .collect();
        // Rows 1, 2 and 4 of the four listed carry a mark; the third, an advisory, none.
        assert_eq!(marks, ["!!", "!", "!!"]);
        assert!(texts
            .iter()
            .filter(|(t, _)| t.starts_with('!'))
            .all(|(_, colour)| *colour == palette::ALERT));
        assert_eq!(texts.last().map(|(t, _)| t.as_str()), Some("+3 MORE"));
        // The marks stand in the gap: right of the first name's eight characters, left of the second name.
        let col = BANNER_ID_CHARS * i32::from(BANNER_SIZE);
        for n in 0..l.texts.x.len() {
            let s = l.texts.start[n] as usize;
            if l.text[s..].starts_with('!') {
                let x = l.texts.x[n] / 16;
                assert!(x >= 10 + BANNER_PAD_PX + col);
                assert!(x < 10 + BANNER_PAD_PX + col + 3 * i32::from(BANNER_SIZE));
            }
        }
        // With no marks it draws what the plain banner draws, and asks for what it draws.
        let plain: Vec<(&str, &str)> = pairs.iter().map(|&(a, b, _)| (a, b)).collect();
        let mut p = list_new(banner_caps(4)).unwrap();
        push_conflict_banner(&mut p, (10, 20), &plain, 1, 14).unwrap();
        assert_eq!(p.texts.x.len() + 3, l.texts.x.len());
        assert_eq!(banner_graded_caps(4).texts, banner_caps(4).texts + 4);
    }

    // A list short of one row of any table the banner needs refuses it and is faulted, so a banner that names fewer
    // aircraft than it counts is never drawn.
    // Break: drop the error of the last push, the `+1 MORE` row.
    // REQ: OA-DSP-152, OA-DSP-174
    #[test]
    fn a_banner_the_list_has_no_room_for_is_refused_at_every_row_it_draws() {
        let pairs = [("A1", "B1", "!!"), ("A2", "B2", "!")];
        let refused = |caps: ListCaps| {
            let mut l = list_new(caps).unwrap();
            let drawn = push_conflict_banner_graded_at(&mut l, (0, 0), &pairs, 3, 14, BANNER_SIZE);
            assert_eq!(l.faulted, drawn.is_err());
            drawn.is_err()
        };
        let full = banner_graded_caps(2);
        assert!(!refused(full));
        assert!(refused(ListCaps { rects: 0, ..full }));
        assert!((0..full.texts).all(|texts| refused(ListCaps { texts, ..full })));
        assert!((0..full.lines).all(|lines| refused(ListCaps { lines, ..full })));
    }
}
