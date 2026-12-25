//! The twenty en route centres of the 48 states, and what each run of one is tied to (row w5-03).

/// One centre. `lat` and `lon` are its box in 1e-7 degree: the bounding box of its boundary
/// points (NASR 29 Oct 2026, `ARB_SEG`, the `HIGH` and `LOW` structures) with half a degree of
/// margin, the box the traffic of a run is cut to. A7.2: cold struct.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Centre {
    pub id: &'static str,
    pub lat: (i32, i32),
    pub lon: (i32, i32),
    /// The comparator's name of the figure of the flights held: an output's name is static.
    pub held_output: &'static str,
}

macro_rules! centre {
    ($id:literal, $lat:expr, $lon:expr) => {
        Centre {
            id: $id,
            lat: $lat,
            lon: $lon,
            held_output: concat!(
                "flight data: flights ERAM published for ",
                $id,
                ", held by the session"
            ),
        }
    };
}

#[rustfmt::skip]
const ALL: [Centre; 20] = [
    centre!("ZAB", (284_500_000, 380_000_000), (-1_145_000_000, -995_000_000)),
    centre!("ZAU", (395_000_000, 447_250_000), (-941_000_000, -841_833_000)),
    centre!("ZBW", (391_833_000, 480_303_000), (-773_028_000, -665_000_000)),
    centre!("ZDC", (324_678_000, 408_417_000), (-813_417_000, -726_667_000)),
    centre!("ZDV", (352_000_000, 457_375_000), (-1_123_792_000, -983_000_000)),
    centre!("ZFW", (304_833_000, 365_167_000), (-1_044_333_000, -911_889_000)),
    centre!("ZHU", (253_375_000, 327_833_000), (-1_030_583_000, -869_000_000)),
    centre!("ZID", (356_833_000, 414_083_000), (-888_167_000, -799_000_000)),
    centre!("ZJX", (265_000_000, 353_556_000), (-885_250_000, -762_794_000)),
    centre!("ZKC", (349_583_000, 412_833_000), (-1_030_500_000, -875_944_000)),
    centre!("ZLA", (302_500_000, 385_167_000), (-1_237_500_000, -1_110_042_000)),
    centre!("ZLC", (369_125_000, 495_000_000), (-1_200_000_000, -1_026_667_000)),
    centre!("ZMA", (235_000_000, 307_003_000), (-857_500_000, -757_644_000)),
    centre!("ZME", (310_167_000, 382_250_000), (-961_125_000, -847_333_000)),
    centre!("ZMP", (389_667_000, 495_000_000), (-1_036_667_000, -816_694_000)),
    centre!("ZNY", (317_000_000, 434_417_000), (-786_278_000, -665_000_000)),
    centre!("ZOA", (340_000_000, 418_333_000), (-1_275_000_000, -1_165_083_000)),
    centre!("ZOB", (386_667_000, 443_553_000), (-856_083_000, -761_667_000)),
    centre!("ZSE", (397_167_000, 495_000_000), (-1_285_000_000, -1_141_667_000)),
    centre!("ZTL", (307_806_000, 378_319_000), (-888_472_000, -792_444_000)),
];

/// Jacksonville Center, the centre of a run that names none.
pub const ZJX: Centre = ALL[8];

impl Default for Centre {
    fn default() -> Self {
        ZJX
    }
}

impl Centre {
    /// The centre of the three letters `id`.
    pub fn named(id: &str) -> Result<Centre, String> {
        ALL.iter().find(|c| c.id == id).copied().ok_or_else(|| {
            let ids: Vec<&str> = ALL.iter().map(|c| c.id).collect();
            format!(
                "{id:?} is not one of the en route centres of the 48 states ({})",
                ids.join(" ")
            )
        })
    }

    /// The box as latitude least and greatest, then longitude least and greatest.
    pub fn area(&self) -> [i32; 4] {
        [self.lat.0, self.lat.1, self.lon.0, self.lon.1]
    }

    /// The code SFDPS gives its copy of a flight (`flight@centre`).
    pub fn feed_code(&self) -> [u8; 4] {
        let mut code = [0; 4];
        for (to, from) in code.iter_mut().zip(self.id.bytes()) {
            *to = from;
        }
        code
    }

    /// The code its session runs under.
    pub fn session_code(&self) -> [u8; 4] {
        let mut code = self.feed_code();
        code[3] = b'1';
        code
    }

    /// Whether the position is inside the box, edges included.
    pub fn holds(&self, lat_e7: i32, lon_e7: i32) -> bool {
        (self.lat.0..=self.lat.1).contains(&lat_e7) && (self.lon.0..=self.lon.1).contains(&lon_e7)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // REQ: OA-MEAS-007
    #[test]
    fn a_centre_is_one_of_the_twenty_by_name_and_its_box_and_codes_are_its_own() {
        assert_eq!(Centre::default().id, "ZJX");
        for centre in ALL {
            assert_eq!(Centre::named(centre.id), Ok(centre));
            assert!(centre.lat.0 < centre.lat.1 && centre.lon.0 < centre.lon.1);
        }
        for other in ["ZAN", "ZJX1", "zjx", ""] {
            assert!(Centre::named(other).is_err(), "{other}");
        }
        let zau = Centre::named("ZAU").unwrap_or_default();
        assert_eq!(zau.feed_code(), *b"ZAU\0");
        assert_eq!(zau.session_code(), *b"ZAU1");
        assert_eq!(
            zau.held_output,
            "flight data: flights ERAM published for ZAU, held by the session"
        );
        // Chicago O'Hare is in Chicago's box and not in Jacksonville's.
        assert!(zau.holds(419_786_000, -879_048_000));
        assert!(!ZJX.holds(419_786_000, -879_048_000));
    }
}
