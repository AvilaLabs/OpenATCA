//! The fixed palette (**core**, B1). A primitive names a colour by index; the index is checked
//! against [`PALETTE_LEN`] when a primitive is pushed and again before a list is drawn. The table is
//! documented in the crate README section (`lib.rs`).

/// Number of palette entries. Index 0 is the background.
pub const PALETTE_LEN: usize = 23;

pub const BACKGROUND: u8 = 0;
pub const TEXT: u8 = 1;
pub const ARTCC_HIGH: u8 = 2;
pub const ARTCC_LOW: u8 = 3;
pub const AIRWAY: u8 = 4;
pub const FIX: u8 = 5;
pub const AIRPORT: u8 = 6;
pub const RING: u8 = 7;
pub const DIM_TEXT: u8 = 8;
/// Reserved for conditions that need attention (a conflict, MSAW, data the map could not place),
/// never for expected data.
pub const ALERT: u8 = 9;
/// Boundaries of neighbouring facilities: the same hues as the own boundary, dimmer.
pub const NEIGHBOUR_HIGH: u8 = 10;
pub const NEIGHBOUR_LOW: u8 = 11;
/// Live targets: the position symbol, velocity leader and data block (light mint).
pub const TARGET: u8 = 12;
/// An offered handoff on the ownership line: lavender. FAA Blue (Table 5.13.1-I) is too close to
/// the ARTCC HIGH sky blue, so this is not a table colour; it is not an alert, caution or
/// critical item (5.2, 5.13.1).
pub const HANDOFF_OFFERED: u8 = 13;
/// An accepted handoff on the ownership line (FAA-HF-STD-010A Table 5.13.1-I Magenta, which the
/// standard assigns no meaning, so it is clear of the alert, caution and map roles).
pub const HANDOFF_ACCEPTED: u8 = 14;
/// The outline of a special use airspace that is active (dim indigo). FAA-HF-STD-010A 4.1.3
/// names special use airspace as something colour may segment but reserves no colour for it, so
/// this one is ours, apart from every data colour and from the alert and caution hues.
pub const SUA: u8 = 15;
/// The six levels of the weather layer (OA-DSP-188), one ramp from blue-grey to teal, each step
/// lighter than the one before, all of them quiet beside the map's lines so that nothing drawn
/// over weather is lost in it. Not alert, caution or data colours: they are the ground of the
/// picture, and a level is also a number in the legend.
pub const WX_1: u8 = 16;
pub const WX_2: u8 = 17;
pub const WX_3: u8 = 18;
pub const WX_4: u8 = 19;
pub const WX_5: u8 = 20;
pub const WX_6: u8 = 21;
/// The outline of a weather cell the product has no value for (OA-DSP-188): no coverage is not clear
/// sky, and it is drawn as a quiet violet-grey outline, never filled, so it cannot be read as a level.
pub const WX_NOCOV: u8 = 22;

/// Map colours avoid the alert and caution hues: FAA-HF-STD-010A 5.2 reserves orange/amber for
/// alerts (5.2c) and yellow for cautions (5.2d), so no map role is red, orange or yellow.
///
/// XRGB8888 values: `0x00RRGGBB`. Every entry is used.
pub const PALETTE: [u32; PALETTE_LEN] = [
    0x000B_0F14, // background
    0x00E8_EDF2, // text
    0x0056_B4E9, // ARTCC HIGH (Okabe-Ito sky blue)
    0x00CC_79A7, // ARTCC LOW (Okabe-Ito reddish purple; orange is reserved for alerts)
    0x008A_97A6, // airway
    0x0007_CDED, // fix, navaid (FAA-HF-STD-010A Aqua; yellow is reserved for cautions)
    0x00F2_F5F8, // airport (white, apart from the grey airway under every colour-vision type)
    0x002F_3B48, // range ring
    0x007E_8B99, // dim text
    0x00FF_5A4F, // alert
    0x002F_6F96, // neighbour ARTCC HIGH (dim sky blue)
    0x0089_5170, // neighbour ARTCC LOW (dim reddish purple: ARTCC LOW at 0.67 per channel)
    0x007F_E0B0, // target (light mint: apart from every data colour under all three deficiencies)
    0x00AA_77DD, // handoff offered (lavender)
    0x00D8_22FF, // handoff accepted (FAA-HF-STD-010A Magenta)
    0x0066_5DC6, // active special use airspace (dim indigo; not a colour the standard reserves)
    0x0016_202A, // weather level 1
    0x0019_2831, // weather level 2
    0x001D_3138, // weather level 3
    0x0020_3C40, // weather level 4
    0x0023_4849, // weather level 5
    0x0025_5753, // weather level 6
    0x004A_4466, // weather: no coverage (outline)
];

/// How a data colour is drawn. Colour is never the only code (FAA-HF-STD-010A 5.2): data items of
/// different forms are told apart by their form, so only items of the same form, and the alert
/// colour against every data colour, must be apart in every colour-vision type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    /// A line `width` pixels wide, solid or dashed.
    Line { width: u8, dashed: bool },
    /// A symbol, a ring or text.
    Symbol,
    /// Any form: the alert colour.
    Any,
}

/// The form in which the map draws palette entry `i`, or `None` for an entry that is not data.
/// A scene test checks this table against what the renderer produces.
pub const fn form_of(i: u8) -> Option<Form> {
    Some(match i {
        ARTCC_HIGH => Form::Line {
            width: 2,
            dashed: false,
        },
        ARTCC_LOW => Form::Line {
            width: 2,
            dashed: true,
        },
        NEIGHBOUR_HIGH => Form::Line {
            width: 1,
            dashed: false,
        },
        NEIGHBOUR_LOW => Form::Line {
            width: 1,
            dashed: true,
        },
        AIRWAY => Form::Line {
            width: 1,
            dashed: false,
        },
        SUA => Form::Line {
            width: 1,
            dashed: false,
        },
        TARGET | FIX | AIRPORT | HANDOFF_OFFERED | HANDOFF_ACCEPTED => Form::Symbol,
        ALERT => Form::Any,
        _ => return None,
    })
}

/// The four bytes of palette entry `i` as stored in an XRGB8888 buffer on a little-endian
/// machine (the byte order of a KMS dumb buffer): blue, green, red, unused. `None` for an index
/// outside the palette.
pub fn bytes_of(i: u8) -> Option<[u8; 4]> {
    PALETTE.get(usize::from(i)).map(|c| u32::to_le_bytes(*c))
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

    fn rgb(i: u8) -> [f64; 3] {
        let c = PALETTE[usize::from(i)];
        [
            f64::from((c >> 16) & 255),
            f64::from((c >> 8) & 255),
            f64::from(c & 255),
        ]
    }

    fn linear(v: f64) -> f64 {
        let v = v / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    }

    fn gamma(v: f64) -> f64 {
        let v = v.clamp(0.0, 1.0);
        255.0
            * if v <= 0.003_130_8 {
                12.92 * v
            } else {
                1.055 * v.powf(1.0 / 2.4) - 0.055
            }
    }

    fn luminance(i: u8) -> f64 {
        let [r, g, b] = rgb(i);
        0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
    }

    fn contrast(a: u8, b: u8) -> f64 {
        let (la, lb) = (luminance(a), luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    /// The colour as seen with one kind of dichromacy (Machado, Oliveira and Fernandes 2009,
    /// severity 1.0, in linear RGB), back in sRGB.
    fn simulate(i: u8, m: &[[f64; 3]; 3]) -> [f64; 3] {
        let c = rgb(i).map(linear);
        let mut out = [0.0; 3];
        for (o, row) in out.iter_mut().zip(m) {
            *o = gamma(row[0] * c[0] + row[1] * c[1] + row[2] * c[2]);
        }
        out
    }

    fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
        ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
    }

    // REQ: OA-DSP-016
    #[test]
    fn every_foreground_colour_has_aa_contrast_on_the_background() {
        for (name, i) in [
            ("text", TEXT),
            ("ARTCC HIGH", ARTCC_HIGH),
            ("ARTCC LOW", ARTCC_LOW),
            ("airway", AIRWAY),
            ("fix", FIX),
            ("airport", AIRPORT),
            ("dim text", DIM_TEXT),
            ("alert", ALERT),
            ("target", TARGET),
            ("handoff offered", HANDOFF_OFFERED),
            ("handoff accepted", HANDOFF_ACCEPTED),
        ] {
            let c = contrast(BACKGROUND, i);
            assert!(c >= 4.5, "{name} has contrast {c:.2}:1");
        }
        // Neighbouring boundaries are dimmer than the own boundary but still plainly visible.
        // Special use airspace is background map information like them (FAA-HF-STD-010A 5.5: 3:1
        // for symbols), dimmer than every foreground colour so it does not compete with targets.
        for i in [NEIGHBOUR_HIGH, NEIGHBOUR_LOW, SUA] {
            assert!(contrast(BACKGROUND, i) >= 3.0);
        }
        assert!(luminance(NEIGHBOUR_HIGH) < luminance(ARTCC_HIGH) * 0.6);
        assert!(luminance(NEIGHBOUR_LOW) < luminance(ARTCC_LOW) * 0.6);
        assert!(luminance(SUA) < luminance(ARTCC_HIGH));
        assert!(luminance(SUA) < luminance(TARGET));
        // The rings are decoration, not data: visible but quiet.
        let c = contrast(BACKGROUND, RING);
        assert!((1.3..3.0).contains(&c), "ring contrast {c:.2}:1");
        // The background is dark.
        assert!(luminance(BACKGROUND) < 0.01);
    }

    // REQ: OA-DSP-016
    #[test]
    fn data_colours_stay_apart_under_every_form_of_colour_blindness() {
        const MIN_APART: f64 = 55.0;
        let protan = [
            [0.152_286, 1.052_583, -0.204_868],
            [0.114_503, 0.786_281, 0.099_216],
            [-0.003_882, -0.048_116, 1.051_998],
        ];
        let deutan = [
            [0.367_322, 0.860_646, -0.227_968],
            [0.280_085, 0.672_501, 0.047_413],
            [-0.011_820, 0.042_940, 0.968_881],
        ];
        let tritan = [
            [1.255_528, -0.076_749, -0.178_779],
            [-0.078_411, 0.930_809, 0.147_602],
            [0.004_733, 0.691_367, 0.303_900],
        ];
        let identity = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let data = [
            ARTCC_HIGH,
            ARTCC_LOW,
            NEIGHBOUR_HIGH,
            NEIGHBOUR_LOW,
            AIRWAY,
            TARGET,
            FIX,
            AIRPORT,
            ALERT,
            HANDOFF_OFFERED,
            HANDOFF_ACCEPTED,
            SUA,
        ];
        for (kind, m) in [
            ("normal", identity),
            ("protan", protan),
            ("deutan", deutan),
            ("tritan", tritan),
        ] {
            // Plain RGB: every pair. A deficiency: pairs drawn in the same form, and the alert
            // against everything; items in different forms are told apart by their form.
            let mut worst = f64::MAX;
            let mut pair = (0, 0);
            for (k, &a) in data.iter().enumerate() {
                for &b in &data[k + 1..] {
                    let (fa, fb) = (form_of(a).unwrap(), form_of(b).unwrap());
                    let counted =
                        kind == "normal" || fa == fb || fa == Form::Any || fb == Form::Any;
                    if !counted {
                        continue;
                    }
                    let d = dist(simulate(a, &m), simulate(b, &m));
                    if d < worst {
                        worst = d;
                        pair = (a, b);
                    }
                }
            }
            eprintln!("{kind}: closest pair {pair:?} is {worst:.0} apart");
            assert!(
                worst >= MIN_APART,
                "{kind}: colours {pair:?} are only {worst:.0} apart"
            );
        }
        // The two boundary colours, which share a line style, differ in more than hue: they must
        // differ clearly in plain RGB distance too.
        assert!(dist(rgb(ARTCC_HIGH), rgb(ARTCC_LOW)) > 120.0);
    }

    // REQ: OA-DSP-188
    #[test]
    fn the_weather_ramp_is_dim_ordered_by_luminance_and_quieter_than_every_data_colour() {
        // Derivation: six steps of blue-grey to teal, each lighter than the one before by a
        // luminance ratio of at least 1.3 (OA-DSP-188: a controller reads a level by its step, and
        // 1.3 is a step the eye tells in a dim picture; the ramp as built has 1.40), the first
        // visibly off the background, all under 70% of the dimmest data colour (the dim neighbour
        // boundary, 0.12) so that a line or a label drawn over weather is never lost in it, and
        // 0.04 (u'v') or more from every alert colour. The range ring, which is decoration, is the
        // one entry the upper levels may exceed.
        // Break: set WX_6 to 0x00E0_FFF0, or WX_4 to the colour of WX_3.
        let ramp = [WX_1, WX_2, WX_3, WX_4, WX_5, WX_6];
        assert_eq!(ramp, [16, 17, 18, 19, 20, 21]);
        assert!(contrast(BACKGROUND, WX_1) >= 1.1);
        for w in ramp.windows(2) {
            let ratio = luminance(w[1]) / luminance(w[0]);
            assert!(ratio >= 1.3, "step {} to {} is {ratio:.3}", w[0], w[1]);
        }
        for data in [
            TEXT,
            ARTCC_HIGH,
            ARTCC_LOW,
            AIRWAY,
            FIX,
            AIRPORT,
            DIM_TEXT,
            ALERT,
            NEIGHBOUR_HIGH,
            NEIGHBOUR_LOW,
            TARGET,
            HANDOFF_OFFERED,
            HANDOFF_ACCEPTED,
            SUA,
        ] {
            assert!(
                luminance(WX_6) < luminance(data) * 0.7,
                "weather level 6 is as light as entry {data}"
            );
        }
        // Not a hue the standard reserves for an alert or caution (FAA-HF-STD-010A 5.2): the
        // check of `no_map_colour_resembles_an_alert_or_caution`, applied to the ramp and to the
        // no-coverage outline, which is as quiet as the upper levels.
        let uv_dist =
            |a: [f64; 2], b: [f64; 2]| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt();
        for w in ramp.into_iter().chain([WX_NOCOV]) {
            for r in [[0.44, 0.518], [0.294, 0.541], [0.193, 0.55], uv(ALERT)] {
                assert!(uv_dist(uv(w), r) >= 0.04, "entry {w}");
            }
        }
        assert!(luminance(WX_NOCOV) < luminance(NEIGHBOUR_LOW) * 0.7);
        assert!(contrast(BACKGROUND, WX_NOCOV) >= 1.5);
        assert_ne!(PALETTE[usize::from(WX_NOCOV)], PALETTE[usize::from(RING)]);
        assert_eq!(form_of(WX_3), None);
        assert_eq!(form_of(WX_NOCOV), None);
    }

    /// CIE 1976 u'v' chromaticity of palette entry `i` (sRGB, D65).
    fn uv(i: u8) -> [f64; 2] {
        let [r, g, b] = rgb(i).map(linear);
        let x = 0.412_456_4 * r + 0.357_576_1 * g + 0.180_437_5 * b;
        let y = 0.212_672_9 * r + 0.715_152_2 * g + 0.072_175_0 * b;
        let z = 0.019_333_9 * r + 0.119_192_0 * g + 0.950_304_1 * b;
        let d = x + 15.0 * y + 3.0 * z;
        [4.0 * x / d, 9.0 * y / d]
    }

    // FAA-HF-STD-010A 5.2: orange/amber is for alerts, yellow for cautions.
    // REQ: OA-DSP-016
    #[test]
    fn no_map_colour_resembles_an_alert_or_caution() {
        const MIN_UV: f64 = 0.04;
        const D65: [f64; 2] = [0.1978, 0.4683];
        let uv_dist =
            |a: [f64; 2], b: [f64; 2]| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt();
        let references = [
            ("FAA Red", [0.44, 0.518]),
            ("FAA Orange", [0.294, 0.541]),
            ("FAA Yellow", [0.193, 0.55]),
            ("palette ALERT", uv(ALERT)),
        ];
        for (name, i) in [
            ("text", TEXT),
            ("ARTCC HIGH", ARTCC_HIGH),
            ("ARTCC LOW", ARTCC_LOW),
            ("airway", AIRWAY),
            ("fix", FIX),
            ("airport", AIRPORT),
            ("range ring", RING),
            ("dim text", DIM_TEXT),
            ("neighbour HIGH", NEIGHBOUR_HIGH),
            ("neighbour LOW", NEIGHBOUR_LOW),
            ("target", TARGET),
            ("handoff offered", HANDOFF_OFFERED),
            ("handoff accepted", HANDOFF_ACCEPTED),
            ("special use airspace", SUA),
        ] {
            let c = uv(i);
            if uv_dist(c, D65) < 0.005 {
                continue; // a neutral cannot be mistaken for a hue
            }
            for (rname, r) in references {
                let d = uv_dist(c, r);
                assert!(d >= MIN_UV, "{name} is only {d:.3} from {rname} in u'v'");
            }
        }
    }

    /// CIE 1976 L*u*v* of palette entry `i` with the white point at sRGB white (Y = 1) and the D65
    /// chromaticity of FAA-HF-STD-010A 5.7.
    fn luv(i: u8) -> [f64; 3] {
        let [r, g, b] = rgb(i).map(linear);
        let x = 0.412_456_4 * r + 0.357_576_1 * g + 0.180_437_5 * b;
        let y = 0.212_672_9 * r + 0.715_152_2 * g + 0.072_175_0 * b;
        let z = 0.019_333_9 * r + 0.119_192_0 * g + 0.950_304_1 * b;
        let d = x + 15.0 * y + 3.0 * z;
        let l = if y > 216.0 / 24_389.0 {
            116.0 * y.cbrt() - 16.0
        } else {
            24_389.0 / 27.0 * y
        };
        [
            l,
            13.0 * l * (4.0 * x / d - 0.1978),
            13.0 * l * (9.0 * y / d - 0.4683),
        ]
    }

    // FAA-HF-STD-010A 5.7: the colour difference of targets to be searched for is at least 28 in
    // CIELUV. Plain (not size-corrected) differences are checked here; the size correction needs the
    // rendered stimulus size and the viewing distance.
    // REQ: OA-DSP-016
    #[test]
    fn handoff_colours_are_28_cieluv_from_every_map_and_alert_colour() {
        let others = [
            TEXT,
            ARTCC_HIGH,
            ARTCC_LOW,
            AIRWAY,
            FIX,
            AIRPORT,
            DIM_TEXT,
            ALERT,
            NEIGHBOUR_HIGH,
            NEIGHBOUR_LOW,
            TARGET,
        ];
        for new in [HANDOFF_OFFERED, HANDOFF_ACCEPTED] {
            for other in others
                .into_iter()
                .chain([HANDOFF_OFFERED, HANDOFF_ACCEPTED])
            {
                if other == new {
                    continue;
                }
                let d = dist(luv(new), luv(other));
                assert!(d >= 28.0, "{new} is only {d:.1} CIELUV from {other}");
            }
        }
    }

    // The accepted handoff is the Magenta of FAA-HF-STD-010A Table 5.13.1-I; the offered one is not
    // a table colour (see [`HANDOFF_OFFERED`]).
    // REQ: OA-DSP-016
    #[test]
    fn handoff_colours_are_the_ones_chosen() {
        assert_eq!(PALETTE[usize::from(HANDOFF_OFFERED)], 0x00AA_77DD);
        assert_eq!(PALETTE[usize::from(HANDOFF_ACCEPTED)], 0x00D8_22FF);
        assert_eq!(PALETTE[usize::from(SUA)], 0x0066_5DC6);
    }

    // REQ: OA-DSP-016
    #[test]
    fn palette_bytes_are_blue_green_red_unused() {
        assert_eq!(bytes_of(ARTCC_HIGH), Some([0xE9, 0xB4, 0x56, 0x00]));
        assert_eq!(bytes_of(PALETTE_LEN as u8), None);
        assert!(
            PALETTE.iter().all(|c| c >> 24 == 0),
            "the unused byte is zero"
        );
    }

    // Derivation: an index past the palette, and the background, which is no data colour, have no
    // form.
    // REQ: OA-DSP-016
    #[test]
    fn an_index_that_is_not_a_data_colour_has_no_form() {
        assert_eq!(form_of(255), None);
        assert_eq!(form_of(PALETTE.len() as u8), None);
        assert_eq!(form_of(BACKGROUND), None);
    }
}
