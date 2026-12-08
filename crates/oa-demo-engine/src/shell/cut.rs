//! Class: shell (RULESET B1, B7). Reads the web demo's traffic cut (OADC1, written by
//! `.github/scripts/demo_cut.py`) after its SHA-256 matches the pinned one, and builds the recorded
//! engine from it. The cut holds public adsb.lol reports and nothing FAA-derived (OA-DEMO-005).

use crate::core::{
    DemoEngine, DemoEngineConfig, EngineError, MapData, SectorPosition, SlotIdentity,
    ENGINE_CAPACITY,
};
use oa_demo_scenario::core::SyntheticReport;
use std::string::String;
use std::vec::Vec;

const MAX_CUT_BYTES: usize = 4 * 1024 * 1024;
const MAGIC: &[u8; 8] = b"OADC1\0\0\0";
/// Magic, epoch, duration, centre, the four u16 fields, row and hidden counts, source hash, licence length.
const FIXED_HEADER: usize = 8 + 8 + 4 + 8 + 8 + 8 + 32 + 2;
const IDENTITY_BYTES: usize = 18;
const ROW_BYTES: usize = 24;
/// The seed of a recorded demo; nothing is drawn from it, it only keys the flight identifiers.
const CUT_SEED: u64 = 0x0ADC_1001;

/// What the cut says about itself, for the page and the scenario metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CutInfo {
    pub rows: u32,
    pub visits: u16,
    /// Aircraft inside the circle above the floor that the callsign rule hides (general aviation).
    pub hidden_aircraft: u32,
    pub radius_nm_x10: u16,
    pub floor_ft: u16,
    /// SHA-256 of the unpacked adsb.lol hour the cut was made from.
    pub source_sha256: [u8; 32],
    pub licence: String,
}

pub(crate) struct Reader<'a> {
    pub(crate) bytes: &'a [u8],
    pub(crate) at: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn take(&mut self, n: usize) -> Result<&'a [u8], EngineError> {
        let end = self
            .at
            .checked_add(n)
            .ok_or(EngineError::Scenario("cut offset overflow"))?;
        let out = self
            .bytes
            .get(self.at..end)
            .ok_or(EngineError::Scenario("cut is shorter than its header says"))?;
        self.at = end;
        Ok(out)
    }

    pub(crate) fn array<const N: usize>(&mut self) -> Result<[u8; N], EngineError> {
        let mut out = [0u8; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }

    pub(crate) fn u8(&mut self) -> Result<u8, EngineError> {
        Ok(u8::from_le_bytes(self.array()?))
    }

    pub(crate) fn u16(&mut self) -> Result<u16, EngineError> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    pub(crate) fn u32(&mut self) -> Result<u32, EngineError> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    pub(crate) fn i16(&mut self) -> Result<i16, EngineError> {
        Ok(i16::from_le_bytes(self.array()?))
    }

    pub(crate) fn i32(&mut self) -> Result<i32, EngineError> {
        Ok(i32::from_le_bytes(self.array()?))
    }

    pub(crate) fn i64(&mut self) -> Result<i64, EngineError> {
        Ok(i64::from_le_bytes(self.array()?))
    }
}

/// A cut after its hash and structure are checked.
struct ParsedCut {
    epoch_ms: i64,
    duration_ms: u32,
    centre_lat: i32,
    centre_lon: i32,
    floor_ft: u16,
    identities: Vec<SlotIdentity>,
    reports: Vec<SyntheticReport>,
    info: CutInfo,
}

/// Validates the complete cut against its pinned hash, then builds the recorded engine from it. The same
/// bytes are hashed before they are parsed. A cut with a row whose slot has no identity, a slot past the
/// engine's 128, rows out of time order or bytes left over is refused.
pub fn from_demo_cut(
    bytes: &[u8],
    expected_sha256: [u8; 32],
) -> Result<(DemoEngine, CutInfo), EngineError> {
    from_demo_cut_with_look_ahead(bytes, expected_sha256, None)
}

/// The recorded reports and slot identities of a cut, after the same checks as [`from_demo_cut`]; a
/// measurement reads the recorded positions from them as the truth the alert is judged against.
pub fn demo_cut_traffic(
    bytes: &[u8],
    expected_sha256: [u8; 32],
) -> Result<(Vec<SyntheticReport>, Vec<SlotIdentity>), EngineError> {
    let parsed = parse_cut(bytes, expected_sha256)?;
    Ok((parsed.reports, parsed.identities))
}

/// As [`from_demo_cut`], with the conflict alert's look-ahead replaced by `look_ahead_ns` when given. The
/// demo's own setting is untouched; this is for measuring other values.
pub fn from_demo_cut_with_look_ahead(
    bytes: &[u8],
    expected_sha256: [u8; 32],
    look_ahead_ns: Option<i64>,
) -> Result<(DemoEngine, CutInfo), EngineError> {
    engine_of(
        bytes,
        expected_sha256,
        None,
        look_ahead_ns,
        SectorPosition::LowNw,
    )
}

/// The demo as the page runs it: the traffic cut with the sector and the flight plans of the sector asset
/// (OADS1, `.github/scripts/demo_sector.py`). Both hashes are checked, and the sector asset must be the one made
/// for this cut.
pub fn from_demo_assets(
    cut: &[u8],
    cut_sha256: [u8; 32],
    sector: &[u8],
    sector_sha256: [u8; 32],
) -> Result<(DemoEngine, CutInfo), EngineError> {
    from_demo_assets_at(
        cut,
        cut_sha256,
        sector,
        sector_sha256,
        SectorPosition::LowNw,
    )
}

/// As [`from_demo_assets`], worked from the given position of the sector.
pub fn from_demo_assets_at(
    cut: &[u8],
    cut_sha256: [u8; 32],
    sector: &[u8],
    sector_sha256: [u8; 32],
    position: SectorPosition,
) -> Result<(DemoEngine, CutInfo), EngineError> {
    let parsed = crate::shell::sector::parse_demo_sector(sector, sector_sha256, cut_sha256)?;
    engine_of(cut, cut_sha256, Some(parsed), None, position)
}

/// As [`from_demo_assets`], with the conflict alert's look-ahead replaced when given.
pub fn from_demo_assets_with_look_ahead(
    cut: &[u8],
    cut_sha256: [u8; 32],
    sector: &[u8],
    sector_sha256: [u8; 32],
    look_ahead_ns: Option<i64>,
) -> Result<(DemoEngine, CutInfo), EngineError> {
    let parsed = crate::shell::sector::parse_demo_sector(sector, sector_sha256, cut_sha256)?;
    engine_of(
        cut,
        cut_sha256,
        Some(parsed),
        look_ahead_ns,
        SectorPosition::LowNw,
    )
}

fn engine_of(
    bytes: &[u8],
    expected_sha256: [u8; 32],
    sector: Option<crate::shell::sector::DemoSector>,
    look_ahead_ns: Option<i64>,
    position: SectorPosition,
) -> Result<(DemoEngine, CutInfo), EngineError> {
    let parsed = parse_cut(bytes, expected_sha256)?;
    let mut config = DemoEngineConfig::recorded(
        CUT_SEED,
        u64::from(parsed.duration_ms),
        parsed
            .epoch_ms
            .checked_mul(1_000_000)
            .ok_or(EngineError::Scenario("cut epoch overflow"))?,
        parsed.centre_lat,
        parsed.centre_lon,
    );
    // The screen states the floor, so the engine holds every report to it.
    config.floor_ft = i32::from(parsed.floor_ft);
    if let Some(ns) = look_ahead_ns {
        config.ca_look_ahead_ns = ns;
    }
    let map = sector.as_ref().map_or_else(denver_map, |s| s.map(position));
    let mut engine = DemoEngine::from_recorded(config, parsed.reports, parsed.identities, map)?;
    if let Some(sector) = sector {
        engine.set_plans(sector.plans);
        engine.set_position(position);
    }
    Ok((engine, parsed.info))
}

fn parse_cut(bytes: &[u8], expected_sha256: [u8; 32]) -> Result<ParsedCut, EngineError> {
    if bytes.is_empty() || bytes.len() > MAX_CUT_BYTES {
        return Err(EngineError::Scenario("cut is empty or exceeds 4 MiB"));
    }
    if oa_sha256::core::sha256::sha256(bytes) != expected_sha256 {
        return Err(EngineError::Scenario("cut SHA-256 mismatch"));
    }
    if bytes.len() < FIXED_HEADER {
        return Err(EngineError::Scenario("cut is shorter than its header"));
    }
    let mut r = Reader { bytes, at: 0 };
    if &r.array::<8>()? != MAGIC {
        return Err(EngineError::Scenario("cut is not OADC1"));
    }
    let epoch_ms = r.i64()?;
    let duration_ms = r.u32()?;
    let centre_lat = r.i32()?;
    let centre_lon = r.i32()?;
    let radius_nm_x10 = r.u16()?;
    let floor_ft = r.u16()?;
    let visits = r.u16()?;
    let _reserved = r.u16()?;
    let rows = r.u32()?;
    let hidden_aircraft = r.u32()?;
    let source_sha256 = r.array::<32>()?;
    let licence_len = usize::from(r.u16()?);
    let licence = core::str::from_utf8(r.take(licence_len)?)
        .map_err(|_| EngineError::Scenario("cut licence line is not text"))?
        .to_owned();
    if licence.is_empty() || !licence.is_ascii() {
        return Err(EngineError::Scenario("cut licence line is missing"));
    }
    let want = usize::from(visits)
        .checked_mul(IDENTITY_BYTES)
        .zip(
            usize::try_from(rows)
                .ok()
                .and_then(|n| n.checked_mul(ROW_BYTES)),
        )
        .and_then(|(a, b)| a.checked_add(b))
        .and_then(|n| n.checked_add(r.at))
        .ok_or(EngineError::Scenario("cut size overflow"))?;
    if want != bytes.len() {
        return Err(EngineError::Scenario(
            "cut length does not match its counts",
        ));
    }
    let mut identities = Vec::with_capacity(usize::from(visits));
    for _ in 0..visits {
        let index = r.u16()?;
        let from_ms = i64::from(r.u32()?);
        let address = r.u32()?;
        let callsign = r.array::<8>()?;
        if usize::from(index) >= ENGINE_CAPACITY {
            return Err(EngineError::Scenario(
                "cut slot is past the engine capacity",
            ));
        }
        identities.push(SlotIdentity {
            index,
            from_ms,
            address,
            callsign,
        });
    }
    let mut reports = Vec::with_capacity(usize::try_from(rows).unwrap_or(0));
    let mut last_ms = 0i64;
    for _ in 0..rows {
        let time_ms = i64::from(r.u32()?);
        let slot = r.u16()?;
        let flags = r.u16()?;
        let lat_e7 = r.i32()?;
        let lon_e7 = r.i32()?;
        let alt_25 = i32::from(r.i16()?);
        let gs_dkt = r.u16()?;
        let track_ddeg = r.u16()?;
        let vrate_16 = i32::from(r.i16()?);
        if time_ms < last_ms || time_ms > i64::from(duration_ms) {
            return Err(EngineError::Scenario("cut rows are out of time order"));
        }
        last_ms = time_ms;
        reports.push(SyntheticReport {
            aircraft_index: slot,
            flags,
            virtual_time_ms: time_ms,
            lat_e7,
            lon_e7,
            altitude_ft: alt_25 * 25,
            ground_speed_dkt: gs_dkt,
            track_ddeg,
            vertical_rate_fpm: vrate_16 * 16,
        });
    }
    Ok(ParsedCut {
        epoch_ms,
        duration_ms,
        centre_lat,
        centre_lon,
        floor_ft,
        identities,
        reports,
        info: CutInfo {
            rows,
            visits,
            hidden_aircraft,
            radius_nm_x10,
            floor_ft,
            source_sha256,
            licence,
        },
    })
}

/// The base map of the Denver evaluation sector: the Colorado state line only. Colorado's boundary
/// is defined by law as the parallels 37 N and 41 N and the meridians 102 deg 03 min W and
/// 109 deg 03 min W, so its five corners (closing the ring) are the whole map. No point on the map
/// is typed from memory, and no fix, airway, airport or airspace file is read.
pub fn denver_map() -> MapData {
    let mut map = MapData::default();
    map.polylines.push(std::vec![
        (370_000_000, -1_090_500_000),
        (410_000_000, -1_090_500_000),
        (410_000_000, -1_020_500_000),
        (370_000_000, -1_020_500_000),
        (370_000_000, -1_090_500_000),
    ]);
    map
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_used,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;

    const CUT_PATH: &str = "../../validation/demo-cut/denver-evaluation-sector-1.oadc";
    /// SHA-256 of the committed cut; `validation/demo-cut/denver-evaluation-sector-1.oadc.json` carries it too.
    const CUT_SHA256: &str = "5b300d10eaae2abfd72f5170642c8e1306e6a1a99bc44d31c9fd1a7df8f76209";
    const HOUR_OAF_SHA256: &str =
        "2d79f793c2cfd4e9e2c32c897b0e4e2659668eaf5ad7cb79157fb93c6fce5354";

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn unhex(text: &str) -> [u8; 32] {
        let mut out = [0u8; 32];
        for (n, slot) in out.iter_mut().enumerate() {
            *slot = u8::from_str_radix(&text[n * 2..n * 2 + 2], 16).unwrap();
        }
        out
    }

    fn sha(bytes: &[u8]) -> [u8; 32] {
        oa_sha256::core::sha256::sha256(bytes)
    }

    /// A valid cut with the given identity slots and (time_ms, slot) rows, built by the layout in demo_cut.py.
    fn tiny_cut(slots: &[u16], rows: &[(u32, u16)]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&1_794_949_200_000i64.to_le_bytes());
        out.extend_from_slice(&600_000u32.to_le_bytes());
        out.extend_from_slice(&394_000_000i32.to_le_bytes());
        out.extend_from_slice(&(-1_049_000_000i32).to_le_bytes());
        out.extend_from_slice(&800u16.to_le_bytes());
        out.extend_from_slice(&9000u16.to_le_bytes());
        out.extend_from_slice(&(slots.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(rows.len() as u32).to_le_bytes());
        out.extend_from_slice(&7u32.to_le_bytes());
        out.extend_from_slice(&[0xAB; 32]);
        let licence = b"test licence";
        out.extend_from_slice(&(licence.len() as u16).to_le_bytes());
        out.extend_from_slice(licence);
        for (n, slot) in slots.iter().enumerate() {
            out.extend_from_slice(&slot.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&(0xA0_0000 + n as u32).to_le_bytes());
            out.extend_from_slice(b"TST1\0\0\0\0");
        }
        for &(time_ms, slot) in rows {
            out.extend_from_slice(&time_ms.to_le_bytes());
            out.extend_from_slice(&slot.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&394_000_000i32.to_le_bytes());
            out.extend_from_slice(&(-1_049_000_000i32).to_le_bytes());
            out.extend_from_slice(&1200i16.to_le_bytes());
            out.extend_from_slice(&4500u16.to_le_bytes());
            out.extend_from_slice(&900u16.to_le_bytes());
            out.extend_from_slice(&0i16.to_le_bytes());
        }
        out
    }

    fn load(bytes: &[u8]) -> Result<(DemoEngine, CutInfo), EngineError> {
        from_demo_cut(bytes, sha(bytes))
    }

    // REQ: OA-DEMO-005
    #[test]
    fn the_committed_cut_has_its_pinned_hash_and_says_where_it_came_from() {
        let bytes = std::fs::read(CUT_PATH).unwrap();
        assert_eq!(hex(&sha(&bytes)), CUT_SHA256);
        let (_engine, info) = from_demo_cut(&bytes, unhex(CUT_SHA256)).unwrap();
        assert_eq!(hex(&info.source_sha256), HOUR_OAF_SHA256);
        assert_eq!(
            (info.rows, info.visits, info.hidden_aircraft),
            (26_765, 270, 50)
        );
        assert_eq!((info.radius_nm_x10, info.floor_ft), (800, 9000));
        assert!(info.licence.contains("adsb.lol") && info.licence.contains("ODbL 1.0"));
        // The hash in the pin file of the real hour is the one the cut names as its source.
        let pin = std::fs::read_to_string("../../validation/real-hour/PIN").unwrap();
        assert!(pin.contains(&format!("sha256_oaf={HOUR_OAF_SHA256}")));
    }

    // REQ: OA-DEMO-005
    #[test]
    fn the_committed_cut_runs_the_hour_through_the_engine() {
        let bytes = std::fs::read(CUT_PATH).unwrap();
        let (mut engine, _info) = from_demo_cut(&bytes, unhex(CUT_SHA256)).unwrap();
        engine.advance_to(3_600_000).unwrap();
        let counters = engine.counters();
        assert_eq!(counters.reports_processed, 26_765);
        assert_eq!(counters.reports_supplied, 26_765);
        assert_eq!(counters.tracker_output_overflow, 0);
        assert_eq!(counters.ca_work_short, 0);
        assert_eq!(counters.targets_refused, 0);
        assert_eq!(counters.prediction_unavailable, 0);
    }

    fn scenario(text: &'static str) -> Option<EngineError> {
        Some(EngineError::Scenario(text))
    }

    // REQ: OA-DEMO-005
    #[test]
    fn a_cut_with_a_wrong_hash_or_a_damaged_body_is_refused() {
        let good = tiny_cut(&[0], &[(0, 0), (5_000, 0)]);
        assert!(load(&good).is_ok());
        let mut wrong_hash = sha(&good);
        wrong_hash[0] ^= 1;
        assert_eq!(
            from_demo_cut(&good, wrong_hash).err(),
            scenario("cut SHA-256 mismatch")
        );
        assert_eq!(load(&[]).err(), scenario("cut is empty or exceeds 4 MiB"));
        let mut magic = good.clone();
        magic[4] = b'2';
        assert_eq!(load(&magic).err(), scenario("cut is not OADC1"));
        assert_eq!(
            load(&good[..good.len() - 1]).err(),
            scenario("cut length does not match its counts")
        );
        let mut longer = good.clone();
        longer.push(0);
        assert_eq!(
            load(&longer).err(),
            scenario("cut length does not match its counts")
        );
        assert_eq!(
            load(&good[..40]).err(),
            scenario("cut is shorter than its header")
        );
        // A licence line is required.
        let mut no_licence = good.clone();
        no_licence[76] = 0;
        no_licence[77] = 0;
        assert_eq!(
            load(&no_licence).err(),
            scenario("cut licence line is missing")
        );
    }

    // REQ: OA-DEMO-005
    #[test]
    fn a_cut_whose_rows_or_slots_do_not_hold_together_is_refused() {
        assert_eq!(
            load(&tiny_cut(&[0], &[(5_000, 0), (0, 0)])).err(),
            scenario("cut rows are out of time order")
        );
        assert_eq!(
            load(&tiny_cut(&[0], &[(600_001, 0)])).err(),
            scenario("cut rows are out of time order")
        );
        assert_eq!(
            load(&tiny_cut(&[0], &[(0, 1)])).err(),
            scenario("a report precedes the first identity of its slot")
        );
        assert_eq!(
            load(&tiny_cut(&[128], &[(0, 128)])).err(),
            scenario("cut slot is past the engine capacity")
        );
        assert!(load(&tiny_cut(&[127], &[(0, 127)])).is_ok());
        assert_eq!(
            load(&tiny_cut(&[0], &[])).err(),
            scenario("prepared report set is empty")
        );
    }

    // REQ: OA-DEMO-005
    #[test]
    fn a_cut_under_its_floor_or_with_a_speed_the_tracker_cannot_take_is_refused() {
        // The tiny cut states a floor of 9000 ft and its rows are at 30000 ft; lower the floor claim below the row
        // and raise it above to see the engine hold the cut to what it says.
        let mut cut = tiny_cut(&[0], &[(0, 0)]);
        assert!(load(&cut).is_ok());
        // Row altitude is at byte offset: header, licence, one identity, then time 4 + slot 2 + flags 2 + lat 4 + lon 4.
        let row = FIXED_HEADER + "test licence".len() + IDENTITY_BYTES;
        cut[row + 16..row + 18].copy_from_slice(&359i16.to_le_bytes());
        assert_eq!(
            load(&cut).err(),
            scenario("a report is below the stated altitude floor")
        );
        cut[row + 16..row + 18].copy_from_slice(&360i16.to_le_bytes());
        assert!(load(&cut).is_ok());
        cut[row + 18..row + 20].copy_from_slice(&8_001u16.to_le_bytes());
        assert_eq!(
            load(&cut).err(),
            scenario("report fields are outside the engine contract")
        );
        cut[row + 18..row + 20].copy_from_slice(&8_000u16.to_le_bytes());
        assert!(load(&cut).is_ok());
    }

    // REQ: OA-DEMO-005
    #[test]
    fn the_denver_map_is_the_colorado_state_line_only() {
        let map = denver_map();
        assert_eq!(map.polylines.len(), 1);
        assert_eq!(map.polylines[0].first(), map.polylines[0].last());
        assert!(map.points.is_empty());
        // 37 N, 41 N, 102 deg 03 min W (102.05) and 109 deg 03 min W (109.05) in degrees times 1e7.
        assert_eq!(
            map.polylines[0],
            [
                (370_000_000, -1_090_500_000),
                (410_000_000, -1_090_500_000),
                (410_000_000, -1_020_500_000),
                (370_000_000, -1_020_500_000),
                (370_000_000, -1_090_500_000),
            ]
        );
    }
}
