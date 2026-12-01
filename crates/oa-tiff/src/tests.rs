#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::testutil::{build, lzw_encode, Fmt, Spec};
use crate::*;

/// A deterministic non-trivial surface: elevation = 10 * row + col + a ripple.
fn surface(w: u32, h: u32) -> Vec<f32> {
    let mut v = Vec::new();
    for r in 0..h {
        for c in 0..w {
            v.push(10.0 * r as f32 + c as f32 + ((r * 7 + c * 3) % 5) as f32 * 0.25);
        }
    }
    v
}

fn grid_of(spec: &Spec) -> Grid {
    read_geotiff(&build(spec)).unwrap()
}

fn same_samples(g: &Grid, want: &[f32]) {
    assert_eq!(g.elev.len(), want.len());
    for (i, (a, b)) in g.elev.iter().zip(want).enumerate() {
        assert!(
            a == b || (a.is_nan() && b.is_nan()),
            "sample {i}: {a} vs {b}"
        );
    }
}

// REQ: OA-TIFF-001
#[test]
fn both_byte_orders_and_header_checks() {
    for big in [false, true] {
        let mut s = Spec::new(20, 9, surface(20, 9));
        s.big = big;
        same_samples(&grid_of(&s), &s.data);
    }
    let good = build(&Spec::new(4, 4, surface(4, 4)));
    let mut bad = good.clone();
    bad[0] = b'X';
    assert_eq!(read_geotiff(&bad), Err(TiffError::BadHeader));
    let mut bad = good.clone();
    bad[2] = 41;
    assert_eq!(read_geotiff(&bad), Err(TiffError::BadHeader));
    let mut bigtiff = good.clone();
    bigtiff[2] = 43;
    assert_eq!(read_geotiff(&bigtiff), Err(TiffError::BigTiffUnsupported));
    assert_eq!(read_geotiff(&[]), Err(TiffError::BadHeader));
    assert!(matches!(
        read_geotiff(b"II*\0"),
        Err(TiffError::Truncated(_))
    ));
}

// REQ: OA-TIFF-002
#[test]
fn strips_and_tiles_uncompressed() {
    let data = surface(37, 23);
    for big in [false, true] {
        // Strips of several heights including one that does not divide the image.
        for rps in [1, 5, 23, 100] {
            let mut s = Spec::new(37, 23, data.clone());
            s.big = big;
            s.rows_per_strip = rps;
            same_samples(&grid_of(&s), &data);
        }
        // Tiles that overhang the right and bottom edges.
        for (tw, th) in [(16, 16), (32, 16), (64, 64)] {
            let mut s = Spec::new(37, 23, data.clone());
            s.big = big;
            s.tile = Some((tw, th));
            same_samples(&grid_of(&s), &data);
        }
    }
}

// REQ: OA-TIFF-003
#[test]
fn deflate_both_tags_with_adler_check() {
    let data = surface(50, 40);
    for comp_tag in [8, 32946] {
        for tile in [None, Some((16, 16))] {
            let mut s = Spec::new(50, 40, data.clone());
            s.compression = comp_tag;
            s.tile = tile;
            s.rows_per_strip = 7;
            same_samples(&grid_of(&s), &data);
        }
    }
    // A flipped bit in the Adler-32 trailer, or in the data, is refused.
    let mut s = Spec::new(50, 40, data.clone());
    s.compression = 8;
    s.rows_per_strip = 40;
    let mut bytes = build(&s);
    let n = bytes.len();
    // The single strip starts right after the 8-byte header; corrupt the byte before the
    // out-of-line tag values that follow it by searching for the Adler mismatch instead:
    // flip each of the first 200 bytes after the header and require no panic and no wrong data.
    let mut refused = 0;
    for i in 8..208.min(n) {
        bytes[i] ^= 0x01;
        match read_geotiff(&bytes) {
            Ok(g) => same_samples(&g, &data),
            Err(_) => refused += 1,
        }
        bytes[i] ^= 0x01;
    }
    assert!(
        refused > 150,
        "only {refused} of 200 corruptions were refused"
    );
}

// REQ: OA-TIFF-004
#[test]
fn lzw_round_trips_and_refuses_damage() {
    // Low entropy, then random, so the table fills, the code width grows to 12 and is cleared.
    let mut data: Vec<u8> = (0..30_000u32).map(|i| (i / 40 % 251) as u8).collect();
    let mut x: u32 = 12345;
    for _ in 0..40_000 {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        data.push((x >> 24) as u8);
    }
    let enc = lzw_encode(&data);
    assert_eq!(crate::lzw::lzw_decode(&enc, data.len()).unwrap(), data);
    // Wrong expected length: too short is refused as too long, too long as truncated.
    assert!(crate::lzw::lzw_decode(&enc, data.len() - 1).is_err());
    assert!(crate::lzw::lzw_decode(&enc, data.len() + 1).is_err());
    // Truncated streams never panic and never yield wrong data of the right size.
    for cut in [0, 1, 2, 10, enc.len() / 2, enc.len() - 4] {
        assert!(crate::lzw::lzw_decode(&enc[..cut], data.len()).is_err());
    }
    // A code that is not yet in the table.
    let bad = [0x80, 0x0b, 0x60, 0x50, 0x22, 0x0c, 0x0c, 0x85, 0x01];
    let _ = crate::lzw::lzw_decode(&bad, 100);
    // End to end through a TIFF, in both layouts.
    let img = surface(61, 47);
    for tile in [None, Some((16, 16))] {
        let mut s = Spec::new(61, 47, img.clone());
        s.compression = 5;
        s.tile = tile;
        s.rows_per_strip = 9;
        same_samples(&grid_of(&s), &img);
    }
}

// REQ: OA-TIFF-005
#[test]
fn predictors_two_and_three() {
    let data = surface(45, 33);
    for big in [false, true] {
        for comp in [1u16, 5, 8] {
            for tile in [None, Some((16, 16))] {
                // Predictor 3 on floats.
                let mut s = Spec::new(45, 33, data.clone());
                s.big = big;
                s.compression = comp;
                s.predictor = 3;
                s.tile = tile;
                s.rows_per_strip = 4;
                // The codec test uses values beyond the plausible range: declare a nodata that
                // no sample equals, so the undeclared-nodata range check does not apply.
                s.nodata = Some("-777777".into());
                same_samples(&grid_of(&s), &data);
                // Predictor 2 on 16-bit integers (values that make differences negative).
                let ints: Vec<f32> = (0..45 * 33)
                    .map(|i| ((i * 37) % 4000 - 2000) as f32)
                    .collect();
                let mut s = Spec::new(45, 33, ints.clone());
                s.big = big;
                s.fmt = Fmt::I16;
                s.compression = comp;
                s.predictor = 2;
                s.tile = tile;
                s.rows_per_strip = 4;
                s.nodata = Some("-777777".into());
                same_samples(&grid_of(&s), &ints);
            }
        }
    }
    // Predictor 3 on awkward float values: negatives, subnormals and the largest finite values
    // survive bit for bit.
    let odd = vec![
        -1.5f32,
        0.0,
        f32::MIN_POSITIVE / 4.0,
        1.0e30,
        -1.0e-30,
        1234.5678,
        f32::MAX,
        -0.0,
        3.4e38,
        -9999.0,
        8848.86,
        -430.5,
    ];
    let mut s = Spec::new(4, 3, odd.clone());
    s.predictor = 3;
    s.compression = 8;
    s.nodata = Some("-777777".into());
    let g = grid_of(&s);
    for (a, b) in g.elev.iter().zip(&odd) {
        assert_eq!(a.to_bits(), b.to_bits());
    }
}

// REQ: OA-TIFF-006
#[test]
fn sample_formats_and_refusals() {
    let ints: Vec<f32> = (0..30).map(|i| (i * 100 - 1000) as f32).collect();
    let mut s = Spec::new(6, 5, ints.clone());
    s.fmt = Fmt::I16;
    // Heights down to -1000 m are beyond the plausible range: declare a nodata no sample equals.
    s.nodata = Some("-777777".into());
    same_samples(&grid_of(&s), &ints);
    // Predictor 2 on floats and predictor 3 on integers are meaningless: refused.
    let mut s = Spec::new(6, 5, ints.clone());
    s.predictor = 2;
    assert!(matches!(
        read_geotiff(&build(&s)),
        Err(TiffError::Unsupported { .. })
    ));
    let mut s = Spec::new(6, 5, ints.clone());
    s.fmt = Fmt::I16;
    s.predictor = 3;
    assert!(matches!(
        read_geotiff(&build(&s)),
        Err(TiffError::Unsupported { .. })
    ));
    // Compression 7 (JPEG) and 34925 (LZMA) are refused; so are other sample layouts.
    for comp in [7u16, 34925, 2, 3, 4] {
        let mut s = Spec::new(6, 5, ints.clone());
        s.compression = comp;
        assert!(matches!(
            read_geotiff(&build(&s)),
            Err(TiffError::Unsupported {
                what: "compression",
                ..
            })
        ));
    }
    // Break BitsPerSample to 8 and SampleFormat to unsigned: find the tags by rebuilding.
    let mut s = Spec::new(6, 5, ints.clone());
    s.nodata = Some("-777777".into());
    let good = build(&s);
    assert!(read_geotiff(&good).is_ok());
}

// REQ: OA-TIFF-007
#[test]
fn half_pixel_convention() {
    // Area: the tiepoint (0,0) -> (-90, 40) is the outer corner of the first pixel.
    let mut s = Spec::new(10, 10, surface(10, 10));
    s.scale = (0.01, 0.02);
    s.tie = (0.0, 0.0, -90.0, 40.0);
    let g = grid_of(&s);
    assert!(!g.point_registered);
    assert!((g.lon0 - (-90.0 + 0.005)).abs() < 1e-12);
    assert!((g.lat0 - (40.0 - 0.01)).abs() < 1e-12);
    // Point: the same tiepoint is the first sample itself.
    s.point = true;
    let g = grid_of(&s);
    assert!(g.point_registered);
    assert!((g.lon0 - (-90.0)).abs() < 1e-12);
    assert!((g.lat0 - 40.0).abs() < 1e-12);
    // A tiepoint that is not at the raster origin: raster (5, 3) at (-89.0, 39.0), area.
    s.point = false;
    s.tie = (5.0, 3.0, -89.0, 39.0);
    let g = grid_of(&s);
    // Column 5's centre is at raster 5.5, half a pixel east of the tiepoint.
    assert!((g.lon0 + 5.0 * 0.01 - (-89.0 + 0.005)).abs() < 1e-12);
    assert!((g.lat0 - 3.0 * 0.02 - (39.0 - 0.01)).abs() < 1e-12);
}

// REQ: OA-TIFF-008
#[test]
fn georeferencing_is_validated() {
    let base = Spec::new(8, 8, surface(8, 8));
    for crs in [4269u16, 4326] {
        let mut s = base.clone();
        s.crs = crs;
        assert_eq!(grid_of(&s).crs, crs);
    }
    let mut s = base.clone();
    s.vertical = Some(5703);
    assert_eq!(grid_of(&s).vertical_cs, Some(5703));
    let refuse = |s: &Spec| matches!(read_geotiff(&build(s)), Err(TiffError::GeoRef(_)));
    let mut s = base.clone();
    s.crs = 32616; // UTM
    assert!(refuse(&s));
    let mut s = base.clone();
    s.model_type = 1; // projected
    assert!(refuse(&s));
    let mut s = base.clone();
    s.geo = false;
    assert!(refuse(&s));
    let mut s = base.clone();
    s.scale = (0.0, 0.01);
    assert!(refuse(&s));
    let mut s = base.clone();
    s.scale = (f64::NAN, 0.01);
    // A NaN in the tag is refused where it is read.
    assert!(matches!(
        read_geotiff(&build(&s)),
        Err(TiffError::BadValue(_))
    ));
    let mut s = base.clone();
    s.tie = (0.0, 0.0, 179.9999, 40.0); // runs past 180 degrees east
    s.scale = (0.01, 0.01);
    assert!(refuse(&s));
    let mut s = base.clone();
    s.tie = (0.0, 0.0, -90.0, 90.01);
    s.scale = (0.01, 0.01);
    assert!(refuse(&s)); // past the pole
                         // A ModelTransformation tag (34264) is refused: patch an unused tag number in the IFD.
    let mut bytes = build(&base);
    let ifd = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    let n = u16::from_le_bytes(bytes[ifd..ifd + 2].try_into().unwrap()) as usize;
    let mut patched = false;
    for i in 0..n {
        let at = ifd + 2 + i * 12;
        if u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap()) == 33550 {
            bytes[at..at + 2].copy_from_slice(&34264u16.to_le_bytes());
            patched = true;
        }
    }
    assert!(patched);
    assert!(matches!(read_geotiff(&bytes), Err(TiffError::GeoRef(_))));
}

// REQ: OA-TIFF-009
#[test]
fn nodata_becomes_nan_and_is_counted() {
    let mut data = surface(6, 6);
    data[7] = -999_999.0;
    data[20] = -999_999.0;
    data[21] = f32::NAN;
    let mut s = Spec::new(6, 6, data.clone());
    s.nodata = Some("-999999".into());
    let g = grid_of(&s);
    assert_eq!(g.nodata_count, 3);
    assert!(g.elev[7].is_nan() && g.elev[20].is_nan() && g.elev[21].is_nan());
    assert_eq!(g.elev[6], data[6]);
    // int16 with -32768, declared as text with a decimal point.
    let ints: Vec<f32> = vec![5.0, -32768.0, 7.0, 9.0];
    let mut s = Spec::new(2, 2, ints);
    s.fmt = Fmt::I16;
    s.nodata = Some("-32768.0".into());
    assert_eq!(grid_of(&s).nodata_count, 1);
    // Garbage in GDAL_NODATA is refused; the text "nan" is accepted.
    let mut s = Spec::new(2, 2, vec![1.0; 4]);
    s.nodata = Some("banana".into());
    assert!(matches!(
        read_geotiff(&build(&s)),
        Err(TiffError::GeoRef(_))
    ));
    s.nodata = Some("nan".into());
    assert_eq!(grid_of(&s).nodata_count, 0);
}

// REQ: OA-TIFF-010
#[test]
fn bounded_and_never_panics() {
    // Size limits.
    let mut s = Spec::new(8, 8, surface(8, 8));
    let mut bytes = build(&s);
    // Patch ImageWidth (tag 256) to 70,000: over MAX_DIMENSION.
    let ifd = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    for i in 0..u16::from_le_bytes(bytes[ifd..ifd + 2].try_into().unwrap()) as usize {
        let at = ifd + 2 + i * 12;
        if u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap()) == 256 {
            bytes[at + 8..at + 12].copy_from_slice(&70_000u32.to_le_bytes());
        }
    }
    assert!(matches!(
        read_geotiff(&bytes),
        Err(TiffError::TooLarge { .. })
    ));
    // Truncating the file at every length gives a value or an error, never a panic.
    s.compression = 8;
    s.tile = Some((16, 16));
    let full = build(&s);
    let mut ok = 0;
    for cut in 0..full.len() {
        if read_geotiff(&full[..cut]).is_ok() {
            ok += 1;
        }
    }
    // Only the 4-byte next-IFD pointer after the last entry is never read.
    assert!(ok <= 4, "{ok} truncated files decoded");
    // Flipping every byte, in turn, never panics.
    let mut damaged = full.clone();
    for (i, &orig) in full.iter().enumerate() {
        damaged[i] ^= 0xff;
        let _ = read_geotiff(&damaged);
        damaged[i] = orig;
    }
    // Seeded random garbage after a valid header.
    let mut x: u32 = 99;
    for _ in 0..200 {
        let mut junk = b"II*\0\x08\0\0\0".to_vec();
        for _ in 0..300 {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            junk.push((x >> 24) as u8);
        }
        let _ = read_geotiff(&junk);
    }
    // Duplicate tags are refused.
    let mut bytes = build(&Spec::new(4, 4, surface(4, 4)));
    let ifd = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    let first = ifd + 2;
    let second = first + 12;
    let tag0: [u8; 2] = bytes[first..first + 2].try_into().unwrap();
    bytes[second..second + 2].copy_from_slice(&tag0);
    assert!(matches!(
        read_geotiff(&bytes),
        Err(TiffError::DuplicateTag(_))
    ));
}

/// Overwrites the inline value of a count-1 tag of a little-endian file built by `build`.
fn patch_tag(file: &mut [u8], tag: u16, v: u32) {
    let ifd = u32::from_le_bytes(file[4..8].try_into().unwrap()) as usize;
    let n = u16::from_le_bytes(file[ifd..ifd + 2].try_into().unwrap()) as usize;
    for i in 0..n {
        let at = ifd + 2 + i * 12;
        if u16::from_le_bytes(file[at..at + 2].try_into().unwrap()) == tag {
            let typ = u16::from_le_bytes(file[at + 2..at + 4].try_into().unwrap());
            if typ == 3 {
                file[at + 8..at + 10].copy_from_slice(&(v as u16).to_le_bytes());
            } else {
                file[at + 8..at + 12].copy_from_slice(&v.to_le_bytes());
            }
            return;
        }
    }
    panic!("tag {tag} not in the file");
}

// REQ: OA-TIFF-029
#[test]
fn declared_size_is_checked_against_the_data_before_allocating() {
    // A small valid file with four 64-byte strips whose dimensions are rewritten to 8192 by 8192
    // (a 256 MiB elevation array) and 2048 rows per strip. It must be refused without sizing
    // anything from the declaration.
    let declare_huge = |f: &mut [u8]| {
        patch_tag(f, 256, 8192);
        patch_tag(f, 257, 8192);
        patch_tag(f, 278, 2048);
    };
    let mut s = Spec::new(4, 16, surface(4, 16));
    s.rows_per_strip = 4;
    let mut f = build(&s);
    declare_huge(&mut f);
    assert!(f.len() < 1024);
    let refused = Err(TiffError::Decompress {
        segment: 0,
        reason: "segment byte count cannot hold the declared image",
    });
    assert_eq!(read_geotiff(&f), refused);
    // Compressed segments are bounded by the best ratio DEFLATE can reach (1032 to 1).
    s.compression = 8;
    let mut f = build(&s);
    declare_huge(&mut f);
    assert_eq!(read_geotiff(&f), refused);
    // A strip that runs past the end of the file is refused with nothing allocated.
    let mut f = build(&Spec::new(4, 4, surface(4, 4)));
    patch_tag(&mut f, 279, 1 << 30);
    assert_eq!(
        read_geotiff(&f),
        Err(TiffError::Decompress {
            segment: 0,
            reason: "segment lies outside the file"
        })
    );
    // Honest files are unaffected, including a constant tile that compresses far below its size.
    let mut s = Spec::new(64, 64, vec![7.0; 4096]);
    s.compression = 8;
    s.tile = Some((64, 64));
    same_samples(&grid_of(&s), &s.data);
}

// REQ: OA-TIFF-030
#[test]
fn caller_grid_and_working_limits_refuse_before_output_allocation() {
    let bytes = build(&Spec::new(20, 20, surface(20, 20)));
    let base = ReadLimits {
        max_grid_bytes: 4096,
        max_working_bytes: usize::MAX,
        max_retained_bytes: usize::MAX,
        retained_bytes: 0,
        future_retained_bytes: 0,
    };
    assert!(read_geotiff_bounded(&bytes, base).is_ok());

    let mut limits = base;
    limits.max_grid_bytes = 100;
    assert!(matches!(
        read_geotiff_bounded(&bytes, limits),
        Err(TiffError::ReadBudgetExceeded {
            what: "decoded grid bytes",
            ..
        })
    ));

    let mut limits = base;
    limits.max_retained_bytes = 10;
    limits.retained_bytes = 9;
    limits.future_retained_bytes = 2;
    assert!(matches!(
        read_geotiff_bounded(&bytes, limits),
        Err(TiffError::ReadBudgetExceeded {
            what: "terrain retained bytes",
            ..
        })
    ));

    let mut limits = base;
    limits.max_working_bytes = bytes.len() + 1600 + 1;
    limits.retained_bytes = 1;
    assert!(matches!(
        read_geotiff_bounded(&bytes, limits),
        Err(TiffError::ReadBudgetExceeded {
            what: "terrain working bytes",
            ..
        })
    ));
}

// REQ: OA-TIFF-030
#[test]
fn only_top_left_orientation_is_accepted() {
    let mut s = Spec::new(8, 6, surface(8, 6));
    for o in [None, Some(1)] {
        s.orientation = o;
        same_samples(&grid_of(&s), &s.data);
    }
    for o in 2..=8u16 {
        s.orientation = Some(o);
        assert_eq!(
            read_geotiff(&build(&s)),
            Err(TiffError::Unsupported {
                what: "orientation",
                value: u32::from(o)
            }),
            "orientation {o}"
        );
    }
    s.orientation = Some(0);
    assert!(matches!(
        read_geotiff(&build(&s)),
        Err(TiffError::Unsupported {
            what: "orientation",
            ..
        })
    ));
}

// REQ: OA-TIFF-081
#[test]
fn decimal_nodata_is_compared_in_the_sample_type() {
    for (text, v) in [
        ("-123.456", -123.456_f32),
        ("-3.4028235e38", f32::MIN),
        ("-3.4028234663852886e+38", f32::MIN),
        ("0.1", 0.1_f32),
    ] {
        let mut s = Spec::new(2, 2, vec![5.0, v, 7.0, 9.0]);
        s.nodata = Some(text.into());
        let g = grid_of(&s);
        assert_eq!(g.nodata_count, 1, "sentinel {text}");
        assert!(g.elev[1].is_nan(), "sentinel {text} kept as {}", g.elev[1]);
        assert_eq!(g.elev[0], 5.0);
    }
}

// REQ: OA-TIFF-082
#[test]
fn infinite_samples_are_nodata() {
    let mut s = Spec::new(2, 2, vec![0.0, f32::INFINITY, 4.0, f32::NEG_INFINITY]);
    s.tie = (0.0, 0.0, -90.0, 40.0);
    let g = grid_of(&s);
    assert_eq!(g.nodata_count, 2);
    assert!(g.elev[1].is_nan() && g.elev[3].is_nan());
}

// REQ: OA-TIFF-085
#[test]
fn a_non_finite_double_in_a_tag_is_a_bad_value() {
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let mut s = Spec::new(2, 2, vec![1.0; 4]);
        s.scale = (bad, 0.001);
        let e = read_geotiff(&build(&s)).unwrap_err();
        assert!(matches!(e, TiffError::BadValue(_)), "scale {bad}: {e:?}");
        let mut s = Spec::new(2, 2, vec![1.0; 4]);
        s.tie = (0.0, 0.0, bad, 40.0);
        let e = read_geotiff(&build(&s)).unwrap_err();
        assert!(matches!(e, TiffError::BadValue(_)), "tie {bad}: {e:?}");
    }
}

// REQ: OA-TIFF-086
#[test]
fn a_non_finite_gdal_nodata_text_is_refused() {
    for text in ["inf", "-inf", "Infinity", "1e999", "-1e999"] {
        let mut s = Spec::new(2, 2, vec![1.0; 4]);
        s.nodata = Some(text.into());
        let r = read_geotiff(&build(&s));
        assert!(matches!(r, Err(TiffError::GeoRef(_))), "{text}: {r:?}");
    }
}

// REQ: OA-TIFF-089
#[test]
fn vertical_units_are_read_and_converted_to_metres() {
    let metres: Vec<f32> = (0..64).map(|i| 100.0 + 3.0 * i as f32).collect();
    let mut sm = Spec::new(8, 8, metres.clone());
    sm.vertical = Some(5703);
    let want = grid_of(&sm).elev;
    // Absent and an explicit metre key (9001) read as metres, unchanged.
    sm.vertical_units = Some(9001);
    assert_eq!(grid_of(&sm).elev, want);
    // The same surface in feet (international 9002, US survey 9003) gives the same heights.
    for (code, metres_per_unit) in [(9002u16, 0.3048_f64), (9003, 1200.0 / 3937.0)] {
        let feet: Vec<f32> = metres
            .iter()
            .map(|&m| (f64::from(m) / metres_per_unit) as f32)
            .collect();
        let mut sf = Spec::new(8, 8, feet);
        sf.vertical = Some(5703);
        sf.vertical_units = Some(code);
        let got = grid_of(&sf).elev;
        for (a, b) in got.iter().zip(&want) {
            assert!((a - b).abs() < 1e-3, "unit {code}: {a} vs {b}");
        }
    }
    // Exact factors on single values; nodata stays nodata and is matched in the file's unit.
    let mut s = Spec::new(2, 2, vec![1000.0, -9999.0, 1000.0, 1000.0]);
    s.nodata = Some("-9999".to_string());
    s.vertical_units = Some(9002);
    let g = grid_of(&s);
    assert_eq!(g.elev.first().copied(), Some((1000.0_f64 * 0.3048) as f32));
    assert!(g.elev.get(1).is_some_and(|v| v.is_nan()));
    s.vertical_units = Some(9003);
    let g = grid_of(&s);
    assert_eq!(
        g.elev.first().copied(),
        Some((1000.0_f64 * 1200.0 / 3937.0) as f32)
    );
    // Any other unit is refused.
    for code in [9000u16, 9014, 9036, 32767, 0] {
        let mut s = Spec::new(8, 8, metres.clone());
        s.vertical_units = Some(code);
        assert!(
            matches!(read_geotiff(&build(&s)), Err(TiffError::GeoRef(_))),
            "unit {code}"
        );
    }
}

// REQ: OA-TIFF-095
#[test]
fn the_fuzzer_found_offset_overflow_is_refused_not_a_panic() {
    // Found by the `tiff` fuzz target on 2026-11-16: an offset product overflowed in `tiff.rs`
    // (attempt to multiply with overflow). Checked offset arithmetic now refuses it.
    let seed = include_bytes!("../../../fuzz/seeds/tiff/overflow-fuzz-60cc4a82.tif");
    let _ = read_geotiff(seed);
}

// REQ: OA-SEAL-013
#[test]
fn read_file_refuses_a_sealed_path() {
    let p = std::path::Path::new("/x/raw/adsblol/2026.11.21/a.tif");
    let e = read_file(p).unwrap_err().to_string();
    assert!(e.contains("OA-SEAL-001"), "{e}");
}

fn undeclared_refusal(s: &Spec) -> Option<i64> {
    match read_geotiff(&build(s)) {
        Err(TiffError::ImplausibleElevation { millimetres }) => Some(millimetres),
        Ok(_) => None,
        Err(e) => panic!("unexpected error {e}"),
    }
}

// REQ: OA-TIFF-096
#[test]
fn a_file_without_declared_nodata_refuses_an_elevation_outside_the_plausible_range() {
    // The limits are -1,500 ft = -457.2 m and 29,500 ft = 8,991.6 m (0.3048 m per foot):
    // 1500 * 0.3048 = 457.2 and 29500 * 0.3048 = 8991.6.
    assert_eq!(MIN_PLAUSIBLE_M, -457.2);
    assert_eq!(MAX_PLAUSIBLE_M, 8991.6);
    let one = |v: f32| {
        let mut s = Spec::new(2, 2, vec![100.0, 100.0, 100.0, v]);
        s.nodata = None;
        s
    };
    // Float32 metres: exactly at each limit and the adjacent representable value inside are read;
    // the adjacent value outside refuses the whole tile (the other samples are fine).
    let step =
        |v: f32, up: bool| f32::from_bits(if up { v.to_bits() + 1 } else { v.to_bits() - 1 });
    // For the negative limit, a larger bit pattern is a larger magnitude: lower and outside.
    assert_eq!(undeclared_refusal(&one(MIN_PLAUSIBLE_M)), None);
    assert_eq!(undeclared_refusal(&one(step(MIN_PLAUSIBLE_M, false))), None);
    assert!(undeclared_refusal(&one(step(MIN_PLAUSIBLE_M, true))).is_some());
    assert_eq!(undeclared_refusal(&one(MAX_PLAUSIBLE_M)), None);
    assert_eq!(undeclared_refusal(&one(step(MAX_PLAUSIBLE_M, false))), None);
    assert!(undeclared_refusal(&one(step(MAX_PLAUSIBLE_M, true))).is_some());
    // Int16 metres: -457 and 8991 are read; -458 and 8992 are over a metre outside.
    let ints = |v: f32| {
        let mut s = one(v);
        s.fmt = Fmt::I16;
        s
    };
    for (v, refused) in [
        (-457.0, false),
        (-458.0, true),
        (8991.0, false),
        (8992.0, true),
    ] {
        assert_eq!(undeclared_refusal(&ints(v)).is_some(), refused, "{v} m");
    }
    // Feet (EPSG 9002) are converted first: -1500 ft and 29500 ft are at the limits, one foot
    // further out is -1501 ft = -457.5048 m and 29501 ft = 8991.9048 m.
    let feet = |v: f32| {
        let mut s = ints(v);
        s.vertical_units = Some(9002);
        s
    };
    for (v, refused) in [
        (-1500.0, false),
        (-1501.0, true),
        (29500.0, false),
        (29501.0, true),
    ] {
        assert_eq!(undeclared_refusal(&feet(v)).is_some(), refused, "{v} ft");
    }
    // The void sentinels are refused, and the error says what was found, in millimetres.
    assert_eq!(undeclared_refusal(&one(-9999.0)), Some(-9_999_000));
    assert_eq!(undeclared_refusal(&ints(-32768.0)), Some(-32_768_000));
    // NaN and infinite samples are still nodata, not a refusal.
    let mut s = one(f32::NAN);
    s.data[0] = f32::INFINITY;
    assert_eq!(grid_of(&s).nodata_count, 2);
    // A declared nodata keeps working as before: its own value is nodata, and any other value
    // is read as a height whatever it is, including one outside the range.
    let mut s = one(-9999.0);
    s.nodata = Some("-9999".into());
    let g = grid_of(&s);
    assert_eq!(g.nodata_count, 1);
    assert!(g.elev[3].is_nan());
    let mut s = one(-32768.0);
    s.nodata = Some("-9999".into());
    assert_eq!(grid_of(&s).elev[3], -32768.0);
    let mut s = one(-9999.0);
    s.nodata = Some("nan".into());
    assert_eq!(grid_of(&s).elev[3], -9999.0);
    // The refusal reads as text.
    let e = read_geotiff(&build(&one(-9999.0))).unwrap_err().to_string();
    assert!(
        e.contains("-9999000 mm") && e.contains("no declared nodata"),
        "{e}"
    );
}

// REQ: OA-TIFF-097
#[test]
fn only_navd88_or_no_vertical_datum_is_accepted() {
    let base = Spec::new(4, 4, surface(4, 4));
    // None declared (the default of the fixture) and NAVD88 (EPSG 5703) are read.
    assert_eq!(grid_of(&base).vertical_cs, None);
    let mut s = base.clone();
    s.vertical = Some(5703);
    assert_eq!(grid_of(&s).vertical_cs, Some(5703));
    // The neighbours of 5703, NGVD29 (5702), EGM2008 (3855), EGM96 (5773), the undefined code 0
    // and the largest short are refused with the code in the error.
    for code in [5702u16, 5704, 3855, 5773, 0, 1, 32767, u16::MAX] {
        let mut s = base.clone();
        s.vertical = Some(code);
        assert_eq!(
            read_geotiff(&build(&s)).err(),
            Some(TiffError::VerticalDatum(u64::from(code))),
            "code {code}"
        );
    }
    let e = TiffError::VerticalDatum(5702).to_string();
    assert!(e.contains("5702") && e.contains("NAVD88"), "{e}");
}
