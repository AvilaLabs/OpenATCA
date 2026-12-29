//! The box the tests' made-up traces fall in.

pub const ZAU_BOX: oa_adsb::Filter = oa_adsb::Filter {
    lat_min_e7: 385_000_000,
    lat_max_e7: 465_000_000,
    lon_min_e7: -935_000_000,
    lon_max_e7: -835_000_000,
    from_ns: i64::MIN,
    to_ns: i64::MAX,
};
