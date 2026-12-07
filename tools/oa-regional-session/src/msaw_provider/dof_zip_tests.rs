//! The DOF zip a session reads: the limits that let the FAA's national zip in and no more. The
//! published zip of the 27 Sep 2026 cycle holds 60 entries and declares 172,350,273 bytes.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::path::Path;

use oa_zip::{Archive, Limits, ZipError};

use crate::msaw_provider::regional::{
    dof_zip_limits, extract_dof_bounded, RegionalDataLimits, DEFAULT_MAX_DOF_ZIP_ENTRIES,
    DEFAULT_MAX_DOF_ZIP_TOTAL_BYTES,
};

const MIB: u64 = 1024 * 1024;

/// A zip of stored entries, each declared at the size of its data.
fn stored_zip(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    let le32 = |v: u32| v.to_le_bytes();
    let le16 = |v: u16| v.to_le_bytes();
    for (name, data) in entries {
        let crc = oa_zip::crc32(data);
        let offset = out.len() as u32;
        out.extend_from_slice(&le32(0x0403_4b50));
        for v in [20u16, 0, 0, 0, 0x21] {
            out.extend_from_slice(&le16(v));
        }
        out.extend_from_slice(&le32(crc));
        out.extend_from_slice(&le32(data.len() as u32));
        out.extend_from_slice(&le32(data.len() as u32));
        out.extend_from_slice(&le16(name.len() as u16));
        out.extend_from_slice(&le16(0));
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);

        central.extend_from_slice(&le32(0x0201_4b50));
        for v in [20u16, 20, 0, 0, 0, 0x21] {
            central.extend_from_slice(&le16(v));
        }
        central.extend_from_slice(&le32(crc));
        central.extend_from_slice(&le32(data.len() as u32));
        central.extend_from_slice(&le32(data.len() as u32));
        central.extend_from_slice(&le16(name.len() as u16));
        for v in [0u16, 0, 0, 0] {
            central.extend_from_slice(&le16(v));
        }
        central.extend_from_slice(&le32(0));
        central.extend_from_slice(&le32(offset));
        central.extend_from_slice(name.as_bytes());
    }
    let cd_offset = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&le32(0x0605_4b50));
    out.extend_from_slice(&le16(0));
    out.extend_from_slice(&le16(0));
    out.extend_from_slice(&le16(entries.len() as u16));
    out.extend_from_slice(&le16(entries.len() as u16));
    out.extend_from_slice(&le32(central.len() as u32));
    out.extend_from_slice(&le32(cd_offset));
    out.extend_from_slice(&le16(0));
    out
}

/// `count` entries, `DOF.DAT` the first, the rest small files like the readme and the state files.
fn zip_of(count: usize) -> Vec<u8> {
    let mut entries = vec![("DOF.DAT".to_owned(), b"obstacles".to_vec())];
    for i in 1..count {
        entries.push((format!("{i:03}-XX.Dat"), vec![b'x'; 3]));
    }
    stored_zip(&entries)
}

/// Sets the declared uncompressed size of the central entry that starts at `at`.
fn declare(zip: &mut [u8], entry: usize, bytes: u32) {
    let mut at = 0;
    let mut found = 0;
    while at + 4 <= zip.len() {
        if zip[at..at + 4] == 0x0201_4b50u32.to_le_bytes() {
            if found == entry {
                zip[at + 24..at + 28].copy_from_slice(&bytes.to_le_bytes());
                return;
            }
            found += 1;
        }
        at += 1;
    }
    panic!("no such central entry");
}

fn extract(zip: Vec<u8>) -> Result<Vec<u8>, String> {
    extract_dof_bounded(
        Path::new("DOF_test.zip"),
        zip,
        RegionalDataLimits::default(),
    )
    .map(|(data, _)| data)
}

// REQ: OA-DOF-014
#[test]
fn the_limits_of_a_dof_zip_hold_the_published_zip_with_room() {
    let limits = RegionalDataLimits::default();
    assert_eq!(
        dof_zip_limits(limits),
        Limits {
            max_entries: 128,
            max_entry_bytes: 128 * MIB,
            max_total_bytes: 256 * MIB,
            max_ratio: oa_zip::MAX_RATIO,
            ratio_exempt_bytes: oa_zip::RATIO_EXEMPT_BYTES,
            max_name_bytes: oa_zip::MAX_NAME_BYTES,
        }
    );
    assert_eq!(DEFAULT_MAX_DOF_ZIP_ENTRIES, 128);
    assert_eq!(DEFAULT_MAX_DOF_ZIP_TOTAL_BYTES, 256 * MIB);
    // The published zip: 60 entries, 172,350,273 declared bytes, DOF.DAT of 85,395,330.
    let published = (60usize, 172_350_273u64, 85_395_330u64);
    let held = dof_zip_limits(limits);
    assert!(published.0 < held.max_entries);
    assert!(published.1 < held.max_total_bytes);
    assert!(published.2 <= held.max_entry_bytes);
}

// REQ: OA-DOF-014
#[test]
fn a_dof_zip_may_hold_128_entries_and_not_129() {
    assert_eq!(extract(zip_of(60)).unwrap(), b"obstacles");
    assert_eq!(extract(zip_of(128)).unwrap(), b"obstacles");
    let error = extract(zip_of(129)).unwrap_err();
    assert!(error.contains("MAX_ENTRIES"), "{error}");
    assert!(error.contains("129") && error.contains("128"), "{error}");
}

// REQ: OA-DOF-014
#[test]
fn the_declared_bytes_of_a_dof_zip_may_total_256_mib_and_not_a_byte_more() {
    let limits = dof_zip_limits(RegionalDataLimits::default());
    // Entries of 700,000 bytes carry a declared size of 128 MiB under the ratio limit of 200.
    let mut zip = stored_zip(&[
        ("DOF.DAT".to_owned(), vec![b'x'; 700_000]),
        ("001-XX.Dat".to_owned(), vec![b'x'; 700_000]),
        ("002-XX.Dat".to_owned(), vec![b'x'; 3]),
    ]);
    // Two entries of 128 MiB, the entry limit, and the third as it is (3 bytes): one byte over.
    declare(&mut zip, 0, (128 * MIB) as u32);
    declare(&mut zip, 1, (128 * MIB - 3) as u32);
    Archive::parse_with_limits(&zip, limits).unwrap();
    declare(&mut zip, 1, (128 * MIB - 2) as u32);
    match Archive::parse_with_limits(&zip, limits) {
        Err(ZipError::Limit {
            name: "MAX_TOTAL_BYTES",
            max,
            value,
        }) => assert_eq!((max, value), (256 * MIB, 256 * MIB + 1)),
        other => panic!("{other:?}"),
    }
}

// REQ: OA-DOF-014
#[test]
fn a_dof_zip_without_dof_dat_is_refused_by_name() {
    let zip = stored_zip(&[("CHG.DAT".to_owned(), b"changes".to_vec())]);
    let error = extract(zip).unwrap_err();
    assert!(error.contains("zip has no DOF.DAT"), "{error}");
}
