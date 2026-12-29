//! Bounded regional data services owned by the operational session shell. Startup reads and
//! decodes exact configuration, terrain, DOF and METAR inputs; terrain tiles are read once, there,
//! and no step reads a file (`Floors::prepare_terrain`).

use std::io::{BufRead, Read};
use std::path::{Path, PathBuf};

use oa_dof::{parse_dof, Dof};
use oa_sealed::Sealed;
use oa_sha256::sha256;
use oa_zip::{Archive, Limits as ZipLimits};

use crate::msaw_provider::cifp::{self, CifpBuild, CifpCounts, CifpParams};
use crate::msaw_provider::config::{parse_config, GtmShape, Settings};
use crate::msaw_provider::floors::{
    obstacle_index, Area, Floors, ObstacleIndex, TerrainServiceLimits,
};
use crate::msaw_provider::guard::{open_guarded, OpenFail};
use crate::msaw_provider::qnh::Qnh;

pub const DEFAULT_MAX_CONFIG_BYTES: u64 = 1 << 20;
pub const DEFAULT_MAX_TERRAIN_TILES: usize = 64;
pub const DEFAULT_MAX_TERRAIN_FILE_BYTES: u64 = 128 * 1024 * 1024;
pub const DEFAULT_MAX_TERRAIN_GRID_BYTES: usize = 128 * 1024 * 1024;
/// Peak read budget includes source bytes, decoded grid, current/future coarse cache and parser scratch.
pub const DEFAULT_MAX_TERRAIN_WORKING_BYTES: usize = 640 * 1024 * 1024;
pub const DEFAULT_MAX_TERRAIN_RESIDENT_BYTES: usize = 128 * 1024 * 1024;
/// `CoarseTerrain::lookup` refuses above 250,000 cells; the service uses the same hard ceiling.
pub const DEFAULT_MAX_TERRAIN_QUERY_CELLS: u64 = 250_000;
pub const DEFAULT_MAX_DOF_FILES: usize = 32;
pub const DEFAULT_MAX_DOF_COMPRESSED_FILE_BYTES: u64 = 128 * 1024 * 1024;
pub const DEFAULT_MAX_DOF_COMPRESSED_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
pub const DEFAULT_MAX_DOF_DATA_BYTES: u64 = 128 * 1024 * 1024;
pub const DEFAULT_MAX_DOF_TOTAL_DATA_BYTES: u64 = 128 * 1024 * 1024;
/// Entries a DOF zip may hold. The FAA's national zip of the 27 Sep 2026 cycle (DOF_260927.zip) holds 60:
/// the national `DOF.DAT`, one file for each state, territory and country, the change file `CHG.DAT`
/// and the readme. 128 is a little over twice that.
pub const DEFAULT_MAX_DOF_ZIP_ENTRIES: usize = 128;
/// Declared uncompressed bytes of all the entries of a DOF zip. The same zip declares 172,350,273,
/// of which `DOF.DAT` is 85,395,330; 256 MiB is about one and a half times the whole.
pub const DEFAULT_MAX_DOF_ZIP_TOTAL_BYTES: u64 = 256 * 1024 * 1024;
pub const DEFAULT_MAX_DOF_RECORDS: usize = 1_000_000;
pub const DEFAULT_MAX_DOF_COVERAGE_CELLS: u64 = 300_000;
pub const DEFAULT_MAX_METAR_FILES: usize = 32;
pub const DEFAULT_MAX_METAR_FILE_BYTES: u64 = 8 * 1024 * 1024;
pub const DEFAULT_MAX_METAR_TOTAL_BYTES: u64 = 64 * 1024 * 1024;
pub const DEFAULT_MAX_GTM_POLYGON_BYTES: u64 = 1024 * 1024;
pub const DEFAULT_MAX_GTM_POLYGON_VERTICES: usize = 100_000;

/// A METAR source and the caller's receipt-time evidence. Receipt is per file, not a global
/// timestamp that could make other files or later observations appear available earlier.
// A7.2: cold startup input record, size guard waived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetarSource {
    pub path: PathBuf,
    pub received_at_ms: i64,
}

/// Exact startup inputs. Missing optional sources remain absent; no terrain, obstacle, chart or
/// altimeter value is synthesized to fill them.
// A7.2: cold startup input record, size guard waived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegionalDataPaths {
    pub config: PathBuf,
    pub terrain_dir: Option<PathBuf>,
    pub dof_files: Vec<PathBuf>,
    pub metar_files: Vec<MetarSource>,
    /// The minimum-altitude chart the session declares, with the digest its bytes must have.
    pub chart: Option<ChartSource>,
    /// The CIFP the session declares, with the digest its bytes must have: the source of the
    /// airport terminal areas and of the corridors the configuration asks for.
    pub cifp: Option<CifpSource>,
}

/// A declared CIFP file and the lower-case hex SHA-256 its bytes must have. A file whose bytes
/// differ, or that is missing or not a CIFP, is refused, not loaded.
// A7.2: cold startup input record, size guard waived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CifpSource {
    pub path: PathBuf,
    pub sha256_hex: String,
}

/// The CIFP a session runs with, as published: the file name, the digest of its bytes and what
/// was made of it and left out, by reason.
// A7.2: cold startup record, size guard waived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CifpIdentity {
    pub name: String,
    pub sha256: [u8; 32],
    pub counts: CifpCounts,
}

/// The largest CIFP file read, bytes: 256 MiB (the FAA's whole-country file is about 53 MB).
pub const MAX_CIFP_FILE_BYTES: u64 = 268_435_456;

/// A declared AIXM chart file and the lower-case hex SHA-256 its bytes must have. A file whose
/// bytes differ is refused, not loaded.
// A7.2: cold startup input record, size guard waived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChartSource {
    pub path: PathBuf,
    pub sha256_hex: String,
}

/// The chart a session runs with, as published: the file name, the digest of its bytes and the
/// sectors it holds.
// A7.2: cold startup record, size guard waived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChartIdentity {
    pub name: String,
    pub sha256: [u8; 32],
    pub sectors: usize,
}

/// Every caller-supplied limit is required to be no larger than these implementation ceilings.
// A7.2: cold startup limit record, size guard waived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegionalDataLimits {
    pub max_config_bytes: u64,
    pub max_terrain_tiles: usize,
    pub max_terrain_file_bytes: u64,
    pub max_terrain_grid_bytes: usize,
    pub max_terrain_working_bytes: usize,
    pub max_terrain_resident_bytes: usize,
    pub max_terrain_query_cells: u64,
    pub max_dof_files: usize,
    pub max_dof_compressed_file_bytes: u64,
    pub max_dof_compressed_total_bytes: u64,
    pub max_dof_data_bytes: u64,
    pub max_dof_total_data_bytes: u64,
    pub max_dof_records: usize,
    pub max_dof_coverage_cells: u64,
    pub max_metar_files: usize,
    pub max_metar_file_bytes: u64,
    pub max_metar_total_bytes: u64,
    pub max_gtm_polygon_bytes: u64,
    pub max_gtm_polygon_vertices: usize,
}

impl RegionalDataLimits {
    /// The part of these that bounds the terrain tiles.
    pub(crate) fn terrain(&self) -> TerrainServiceLimits {
        TerrainServiceLimits {
            max_tiles: self.max_terrain_tiles,
            max_file_bytes: self.max_terrain_file_bytes,
            max_grid_bytes: self.max_terrain_grid_bytes,
            max_working_bytes: self.max_terrain_working_bytes,
            max_resident_bytes: self.max_terrain_resident_bytes,
            max_query_cells: self.max_terrain_query_cells,
        }
    }
}

impl Default for RegionalDataLimits {
    fn default() -> Self {
        Self {
            max_config_bytes: DEFAULT_MAX_CONFIG_BYTES,
            max_terrain_tiles: DEFAULT_MAX_TERRAIN_TILES,
            max_terrain_file_bytes: DEFAULT_MAX_TERRAIN_FILE_BYTES,
            max_terrain_grid_bytes: DEFAULT_MAX_TERRAIN_GRID_BYTES,
            max_terrain_working_bytes: DEFAULT_MAX_TERRAIN_WORKING_BYTES,
            max_terrain_resident_bytes: DEFAULT_MAX_TERRAIN_RESIDENT_BYTES,
            max_terrain_query_cells: DEFAULT_MAX_TERRAIN_QUERY_CELLS,
            max_dof_files: DEFAULT_MAX_DOF_FILES,
            max_dof_compressed_file_bytes: DEFAULT_MAX_DOF_COMPRESSED_FILE_BYTES,
            max_dof_compressed_total_bytes: DEFAULT_MAX_DOF_COMPRESSED_TOTAL_BYTES,
            max_dof_data_bytes: DEFAULT_MAX_DOF_DATA_BYTES,
            max_dof_total_data_bytes: DEFAULT_MAX_DOF_TOTAL_DATA_BYTES,
            max_dof_records: DEFAULT_MAX_DOF_RECORDS,
            max_dof_coverage_cells: DEFAULT_MAX_DOF_COVERAGE_CELLS,
            max_metar_files: DEFAULT_MAX_METAR_FILES,
            max_metar_file_bytes: DEFAULT_MAX_METAR_FILE_BYTES,
            max_metar_total_bytes: DEFAULT_MAX_METAR_TOTAL_BYTES,
            max_gtm_polygon_bytes: DEFAULT_MAX_GTM_POLYGON_BYTES,
            max_gtm_polygon_vertices: DEFAULT_MAX_GTM_POLYGON_VERTICES,
        }
    }
}

/// Historical METAR weather is admissible only when the caller provides an issue cutoff and a
/// receipt time for each file. Parsed report observation timestamps after cutoff are discarded.
// A7.2: cold one-shot issue policy, size guard waived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WeatherAdmission {
    pub cutoff_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum RegionalSourceKind {
    Config = 0,
    Dof = 1,
    Metar = 2,
    GtmPolygon = 3,
    Chart = 4,
    Cifp = 5,
}

/// Content evidence. `available_at_ms` is zero for non-weather files; weather has the caller's
/// per-file receipt stamp. No wall-clock read or timing measurement enters this record or digest.
// A7.2: cold manifest record, size guard waived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegionalSourceEvidence {
    pub kind: RegionalSourceKind,
    pub path: String,
    pub bytes: u64,
    pub sha256: [u8; 32],
    pub available_at_ms: i64,
}

// A7.2: cold startup provenance, size guard waived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegionalProvenance {
    pub cutoff_ms: i64,
    pub sources: Vec<RegionalSourceEvidence>,
    pub manifest_sha256: [u8; 32],
    /// Terrain tiles are read once at setup by `Floors::prepare_terrain`; exact tile hashes are exposed by `Floors::terrain_hashes`.
    pub terrain_dir_present: bool,
    pub obstacle_source_present: bool,
    pub chart_available: bool,
    /// The chart loaded, or `None` when the session declares none: it then runs with no chart.
    pub chart: Option<ChartIdentity>,
    /// The CIFP loaded, or `None` when the session declares none: it then has no airport terminal
    /// areas and no CIFP corridors.
    pub cifp: Option<CifpIdentity>,
    pub metar_source_files: usize,
    pub dof_records: usize,
    /// Obstacle lines refused while reading the DOF files, over all files. The obstacles on them
    /// are missing from the floor, so any above zero degrades MSAW for the whole session.
    pub dof_rejected_lines: u64,
    /// Clearance areas refused as malformed when they were set: missing from the floor, so any
    /// above zero degrades the terrain warning.
    pub gtm_areas_refused: u64,
    /// The terrain tiles refused at setup, each by file name with the reason (past the tile or
    /// resident-byte budget, void, unreadable), in the order refused. A tile no adapted area reaches
    /// does not stop the start; aircraft over it have no terrain floor, so any above zero shows as a
    /// standing notice on the terrain warning.
    pub terrain_tiles_refused: Vec<(String, &'static str)>,
    /// The tiles the adapted areas reach and the terrain directory lacks, by file name.
    pub terrain_tiles_missing: Vec<String>,
    /// The currency (effective) date of each DOF file, in the order the files were given.
    pub dof_currencies: Vec<oa_dof::Currency>,
    pub metar_rows: u64,
    pub metar_stations: u64,
    /// METAR records the parser refused, and records whose altimeter disagreed with the report
    /// text: either degrades MSAW. Records without an altimeter, and each reason an observation
    /// was left out, are counted beside them.
    pub metar_refused: u64,
    pub metar_altim_disagree: u64,
    pub metar_altim_missing: u64,
    pub metar_altim_no_raw: u64,
    pub metar_skipped_cutoff: u64,
    pub metar_skipped_receipt: u64,
    pub metar_skipped_no_altimeter: u64,
}

/// A7.2: cold startup service container, size guard waived.
/// Values needed by the shared regional runtime. Absent source counts remain visible in provenance
/// and in `Floors`/`Qnh`; there is no synthetic source value.
pub struct RegionalData {
    pub settings: Settings,
    pub floors: Floors,
    pub qnh: Qnh,
    pub provenance: RegionalProvenance,
}

fn checked_limits(l: RegionalDataLimits) -> Result<(), String> {
    let d = RegionalDataLimits::default();
    if l.max_config_bytes == 0
        || l.max_config_bytes > d.max_config_bytes
        || l.max_terrain_tiles == 0
        || l.max_terrain_tiles > d.max_terrain_tiles
        || l.max_terrain_file_bytes == 0
        || l.max_terrain_file_bytes > d.max_terrain_file_bytes
        || l.max_terrain_grid_bytes == 0
        || l.max_terrain_grid_bytes > d.max_terrain_grid_bytes
        || l.max_terrain_working_bytes == 0
        || l.max_terrain_working_bytes > d.max_terrain_working_bytes
        || l.max_terrain_resident_bytes == 0
        || l.max_terrain_resident_bytes > d.max_terrain_resident_bytes
        || l.max_terrain_query_cells == 0
        || l.max_terrain_query_cells > d.max_terrain_query_cells
        || l.max_dof_files > d.max_dof_files
        || l.max_dof_compressed_file_bytes == 0
        || l.max_dof_compressed_file_bytes > d.max_dof_compressed_file_bytes
        || l.max_dof_compressed_total_bytes == 0
        || l.max_dof_compressed_total_bytes > d.max_dof_compressed_total_bytes
        || l.max_dof_data_bytes == 0
        || l.max_dof_data_bytes > d.max_dof_data_bytes
        || l.max_dof_total_data_bytes == 0
        || l.max_dof_total_data_bytes > d.max_dof_total_data_bytes
        || l.max_dof_records == 0
        || l.max_dof_records > d.max_dof_records
        || l.max_dof_coverage_cells == 0
        || l.max_dof_coverage_cells > d.max_dof_coverage_cells
        || l.max_metar_files > d.max_metar_files
        || l.max_metar_file_bytes == 0
        || l.max_metar_file_bytes > d.max_metar_file_bytes
        || l.max_metar_total_bytes == 0
        || l.max_metar_total_bytes > d.max_metar_total_bytes
        || l.max_gtm_polygon_bytes == 0
        || l.max_gtm_polygon_bytes > d.max_gtm_polygon_bytes
        || l.max_gtm_polygon_vertices == 0
        || l.max_gtm_polygon_vertices > d.max_gtm_polygon_vertices
    {
        return Err(
            "regional data limits must be positive and within implementation ceilings".into(),
        );
    }
    Ok(())
}

fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let file = open_guarded(Sealed::production(), path).map_err(|e| match e {
        OpenFail::Refused(m) | OpenFail::Io(m) => m,
    })?;
    let mut bytes = Vec::new();
    let mut limited = file.take(limit.saturating_add(1));
    limited
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > limit {
        return Err(format!("{}: source exceeds {limit} bytes", path.display()));
    }
    Ok(bytes)
}

fn evidence(
    kind: RegionalSourceKind,
    path: &Path,
    bytes: &[u8],
    available_at_ms: i64,
) -> RegionalSourceEvidence {
    evidence_of(
        kind,
        path,
        u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        sha256(bytes),
        available_at_ms,
    )
}

/// The evidence of a source whose length and digest are known (one read as a stream).
fn evidence_of(
    kind: RegionalSourceKind,
    path: &Path,
    bytes: u64,
    sha256: [u8; 32],
    available_at_ms: i64,
) -> RegionalSourceEvidence {
    RegionalSourceEvidence {
        kind,
        path: path.display().to_string(),
        bytes,
        sha256,
        available_at_ms,
    }
}

fn manifest_hash(
    cutoff_ms: i64,
    sources: &[RegionalSourceEvidence],
    limits: RegionalDataLimits,
    terrain_dir_present: bool,
    chart_present: bool,
    dof_file_count: usize,
    metar_file_count: usize,
) -> [u8; 32] {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"OA-MSAW-REGIONAL-DATA-v1\0");
    bytes.extend_from_slice(&cutoff_ms.to_le_bytes());
    bytes.push(u8::from(terrain_dir_present));
    bytes.push(u8::from(chart_present));
    bytes.extend_from_slice(
        &u64::try_from(dof_file_count)
            .unwrap_or(u64::MAX)
            .to_le_bytes(),
    );
    bytes.extend_from_slice(
        &u64::try_from(metar_file_count)
            .unwrap_or(u64::MAX)
            .to_le_bytes(),
    );
    for source in sources {
        bytes.push(source.kind as u8);
        bytes.extend_from_slice(&source.bytes.to_le_bytes());
        bytes.extend_from_slice(&source.available_at_ms.to_le_bytes());
        bytes.extend_from_slice(&source.sha256);
    }
    for value in [
        limits.max_config_bytes,
        limits.max_terrain_file_bytes,
        u64::try_from(limits.max_terrain_grid_bytes).unwrap_or(u64::MAX),
        u64::try_from(limits.max_terrain_working_bytes).unwrap_or(u64::MAX),
        limits.max_dof_compressed_file_bytes,
        limits.max_dof_compressed_total_bytes,
        limits.max_dof_data_bytes,
        limits.max_dof_total_data_bytes,
        limits.max_metar_file_bytes,
        limits.max_metar_total_bytes,
        limits.max_gtm_polygon_bytes,
    ] {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    for value in [
        limits.max_terrain_tiles,
        limits.max_terrain_resident_bytes,
        limits.max_dof_files,
        limits.max_dof_records,
        limits.max_metar_files,
        limits.max_gtm_polygon_vertices,
    ] {
        bytes.extend_from_slice(&u64::try_from(value).unwrap_or(u64::MAX).to_le_bytes());
    }
    bytes.extend_from_slice(&limits.max_terrain_query_cells.to_le_bytes());
    bytes.extend_from_slice(&limits.max_dof_coverage_cells.to_le_bytes());
    sha256(&bytes)
}

fn parse_dof_data(path: &Path, data: &[u8], limits: RegionalDataLimits) -> Result<Dof, String> {
    if u64::try_from(data.len()).unwrap_or(u64::MAX) > limits.max_dof_data_bytes {
        return Err(format!(
            "{}: DOF data exceeds the byte limit",
            path.display()
        ));
    }
    let lines = line_count(data);
    if lines
        > limits
            .max_dof_records
            .saturating_add(oa_dof::HEADER_LINES as usize)
    {
        return Err(format!(
            "{}: DOF line count exceeds the record limit",
            path.display()
        ));
    }
    let dof = parse_dof(data).map_err(|e| format!("{}: {e}", path.display()))?;
    if dof.lat_e7.is_empty() {
        return Err(format!(
            "{}: no obstacle in the file (an empty file is not coverage)",
            path.display()
        ));
    }
    if dof.lat_e7.len() > limits.max_dof_records {
        return Err(format!(
            "{}: DOF accepted record count exceeds the limit",
            path.display()
        ));
    }
    Ok(dof)
}

fn line_count(bytes: &[u8]) -> usize {
    let endings = bytes.iter().filter(|&&b| b == b'\n').count();
    endings.saturating_add(if bytes.last().is_some_and(|b| *b != b'\n') {
        1
    } else {
        0
    })
}

/// The limits a DOF zip is read under: the entry and total sizes of the published national zip with room
/// to spare, and the one entry that is read, `DOF.DAT`, held to the data limit.
pub(super) fn dof_zip_limits(limits: RegionalDataLimits) -> ZipLimits {
    ZipLimits {
        max_entries: DEFAULT_MAX_DOF_ZIP_ENTRIES,
        max_entry_bytes: limits.max_dof_data_bytes,
        max_total_bytes: DEFAULT_MAX_DOF_ZIP_TOTAL_BYTES,
        max_ratio: oa_zip::MAX_RATIO,
        ratio_exempt_bytes: oa_zip::RATIO_EXEMPT_BYTES,
        max_name_bytes: oa_zip::MAX_NAME_BYTES,
    }
}

pub(super) fn extract_dof_bounded(
    path: &Path,
    source: Vec<u8>,
    limits: RegionalDataLimits,
) -> Result<(Vec<u8>, RegionalSourceEvidence), String> {
    let zip = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"));
    let source_evidence = evidence(RegionalSourceKind::Dof, path, &source, 0);
    if zip {
        let archive = Archive::parse_with_limits(&source, dof_zip_limits(limits))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let entry = archive
            .entries()
            .iter()
            .find(|e| e.name() == "DOF.DAT")
            .ok_or_else(|| format!("{}: zip has no DOF.DAT", path.display()))?;
        if entry.uncompressed_size() > limits.max_dof_data_bytes {
            return Err(format!(
                "{}: DOF.DAT exceeds the decompressed byte limit",
                path.display()
            ));
        }
        let data = archive
            .extract_entry(entry)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok((data, source_evidence))
    } else {
        Ok((source, source_evidence))
    }
}

fn coverage_cell_estimate(d: &Dof) -> u64 {
    let cell = |x: i32| ((f64::from(x) / 1e7 / 0.5).floor()) as i64;
    let bounds = |values: &[i32]| {
        values
            .iter()
            .copied()
            .min()
            .zip(values.iter().copied().max())
    };
    let (Some((south, north)), Some((west, east))) = (bounds(&d.lat_e7), bounds(&d.lon_e7)) else {
        return 0;
    };
    let rows = cell(north) - cell(south) + 1;
    let cols = cell(east) - cell(west) + 1;
    if rows <= 0 || cols <= 0 {
        u64::MAX
    } else {
        (rows as u64).saturating_mul(cols as u64)
    }
}

fn load_areas(
    settings: &Settings,
    limits: RegionalDataLimits,
    sources: &mut Vec<RegionalSourceEvidence>,
) -> Result<Vec<(Area, i32)>, String> {
    let mut out = Vec::with_capacity(settings.gtm_areas.len());
    let mut total_vertices = 0usize;
    for a in &settings.gtm_areas {
        let shape = match &a.shape {
            GtmShape::Box(s, n, w, e) => Area::Box(
                f64::from(*s) / 1e7,
                f64::from(*n) / 1e7,
                f64::from(*w) / 1e7,
                f64::from(*e) / 1e7,
            ),
            GtmShape::File(name) => {
                let path = Path::new(name);
                let bytes = read_bounded(path, limits.max_gtm_polygon_bytes)?;
                sources.push(evidence(RegionalSourceKind::GtmPolygon, path, &bytes, 0));
                let text = std::str::from_utf8(&bytes).map_err(|e| {
                    format!(
                        "{name}: line {} is not UTF-8",
                        crate::input::utf8_error_line(&bytes, &e)
                    )
                })?;
                let mut vertices = Vec::new();
                for line in text.lines() {
                    let line = line.split('#').next().unwrap_or("").trim();
                    if line.is_empty() {
                        continue;
                    }
                    if total_vertices.saturating_add(vertices.len())
                        >= limits.max_gtm_polygon_vertices
                    {
                        return Err(format!("{name}: polygon vertex limit exceeded"));
                    }
                    let (lat, lon): (f64, f64) = line
                        .split_once(',')
                        .and_then(|(lat, lon)| {
                            Some((lat.trim().parse().ok()?, lon.trim().parse().ok()?))
                        })
                        .ok_or_else(|| format!("{name}: `{line}` is not lat,lon"))?;
                    if !lat.is_finite()
                        || !lon.is_finite()
                        || !(-90.0..=90.0).contains(&lat)
                        || !(-180.0..=180.0).contains(&lon)
                    {
                        return Err(format!("{name}: `{line}` is outside coordinate bounds"));
                    }
                    vertices.push((lat, lon));
                }
                if vertices.len() < 3 {
                    return Err(format!("{name}: a polygon needs 3 or more points"));
                }
                total_vertices = total_vertices.saturating_add(vertices.len());
                Area::Polygon(vertices)
            }
        };
        out.push((shape, a.ft));
    }
    Ok(out)
}

/// Reads and constructs one bounded regional service. Weather receipt stamps and the issue cutoff
/// are explicit; later METAR observations are excluded even when the file itself was admitted.
pub fn load_regional_data(
    paths: &RegionalDataPaths,
    limits: RegionalDataLimits,
    weather: WeatherAdmission,
) -> Result<RegionalData, String> {
    checked_limits(limits)?;
    validate_regional_paths(paths, limits)?;
    let mut sources = Vec::new();
    let (mut settings, areas) = load_regional_config(paths, limits, &mut sources)?;
    let (obstacles, dof_total_records, dof_facts) = load_obstacles(paths, limits, &mut sources)?;
    let qnh = load_qnh(paths, limits, weather, &settings, &mut sources)?;
    let chart = load_chart(paths, &mut sources)?;
    let (cifp_build, cifp_identity) = load_cifp(paths, &mut settings, &mut sources)?;
    let obstacle_source_present = obstacles.is_some();
    let (chart_model, chart_identity) = match chart {
        Some((model, identity)) => (Some(model), Some(identity)),
        None => (None, None),
    };
    let mut floors = Floors::new(paths.terrain_dir.clone(), obstacles, chart_model);
    floors.set_terrain_limits(limits.terrain());
    let gtm_areas_refused = floors.set_areas(areas);
    floors.set_airports(cifp_build.airports);
    floors.set_corridors(&settings.msaw);
    // The terrain is read here, once: no later lookup reads a file.
    let terrain_prep = floors.prepare_terrain()?;

    let manifest_sha256 = manifest_hash(
        weather.cutoff_ms,
        &sources,
        limits,
        paths.terrain_dir.is_some(),
        paths.chart.is_some(),
        paths.dof_files.len(),
        paths.metar_files.len(),
    );
    let provenance = RegionalProvenance {
        cutoff_ms: weather.cutoff_ms,
        sources,
        manifest_sha256,
        terrain_dir_present: paths.terrain_dir.is_some(),
        obstacle_source_present,
        chart_available: floors.has_chart(),
        chart: chart_identity,
        cifp: cifp_identity,
        metar_source_files: paths.metar_files.len(),
        dof_records: dof_total_records,
        dof_rejected_lines: dof_facts.rejected_lines,
        gtm_areas_refused,
        terrain_tiles_refused: floors.refused_tiles().to_vec(),
        terrain_tiles_missing: terrain_prep.needed_missing,
        dof_currencies: dof_facts.currencies,
        metar_rows: qnh.stats.rows,
        metar_stations: qnh.stats.stations,
        metar_refused: qnh.stats.metar_refused,
        metar_altim_disagree: qnh.stats.altim_disagree,
        metar_altim_missing: qnh.stats.altim_missing,
        metar_altim_no_raw: qnh.stats.altim_no_raw,
        metar_skipped_cutoff: qnh.stats.skipped_cutoff,
        metar_skipped_receipt: qnh.stats.skipped_receipt,
        metar_skipped_no_altimeter: qnh.stats.skipped_no_altimeter,
    };
    Ok(RegionalData {
        settings,
        floors,
        qnh,
        provenance,
    })
}

fn validate_regional_paths(
    paths: &RegionalDataPaths,
    limits: RegionalDataLimits,
) -> Result<(), String> {
    if paths.dof_files.len() > limits.max_dof_files {
        return Err(format!("more than {} DOF files", limits.max_dof_files));
    }
    if paths.metar_files.len() > limits.max_metar_files {
        return Err(format!("more than {} METAR files", limits.max_metar_files));
    }
    if let Some(dir) = &paths.terrain_dir {
        oa_sealed::refuse(dir)?;
        if !dir.is_dir() {
            return Err(format!(
                "{}: terrain path is not a directory",
                dir.display()
            ));
        }
    }
    Ok(())
}

fn load_regional_config(
    paths: &RegionalDataPaths,
    limits: RegionalDataLimits,
    sources: &mut Vec<RegionalSourceEvidence>,
) -> Result<(Settings, Vec<(Area, i32)>), String> {
    let config_bytes = read_bounded(&paths.config, limits.max_config_bytes)?;
    let config_text = std::str::from_utf8(&config_bytes).map_err(|e| {
        format!(
            "{}: line {} is not UTF-8",
            paths.config.display(),
            crate::input::utf8_error_line(&config_bytes, &e)
        )
    })?;
    let settings =
        parse_config(config_text).map_err(|e| format!("{}: {e}", paths.config.display()))?;
    if settings.cifp_area_margin_nm.is_some() {
        return Err("cifp_area_margin_nm: the regional session has no clip area to widen; name the airports with cifp_airport lines".into());
    }
    if !settings.cifp_airports.is_empty() && paths.cifp.is_none() {
        return Err(
            "configuration names cifp_airport lines but the manifest has no CIFP row".into(),
        );
    }
    sources.push(evidence(
        RegionalSourceKind::Config,
        &paths.config,
        &config_bytes,
        0,
    ));
    let areas = load_areas(&settings, limits, sources)?;
    Ok((settings, areas))
}

/// What the DOF files said about themselves besides their obstacles.
#[derive(Default)]
// A7.2: cold startup record, size guard waived.
struct DofFacts {
    rejected_lines: u64,
    currencies: Vec<oa_dof::Currency>,
}

fn load_obstacles(
    paths: &RegionalDataPaths,
    limits: RegionalDataLimits,
    sources: &mut Vec<RegionalSourceEvidence>,
) -> Result<(Option<ObstacleIndex>, usize, DofFacts), String> {
    let mut obstacles: Option<ObstacleIndex> = None;
    let mut facts = DofFacts::default();
    let mut dof_total_records = 0usize;
    let mut dof_total_coverage = 0u64;
    let mut dof_compressed_total = 0u64;
    let mut dof_inputs = Vec::with_capacity(paths.dof_files.len());
    for path in &paths.dof_files {
        let source_bytes = read_bounded(path, limits.max_dof_compressed_file_bytes)?;
        dof_compressed_total = dof_compressed_total
            .saturating_add(u64::try_from(source_bytes.len()).unwrap_or(u64::MAX));
        if dof_compressed_total > limits.max_dof_compressed_total_bytes {
            return Err("combined DOF compressed byte limit exceeded".into());
        }
        dof_inputs.push((path.clone(), source_bytes));
    }
    let mut decoded_dof = Vec::with_capacity(dof_inputs.len());
    let mut dof_total_data = 0u64;
    let mut dof_line_upper_bound = 0usize;
    for (path, source_bytes) in dof_inputs {
        let (data, source_evidence) = extract_dof_bounded(&path, source_bytes, limits)?;
        dof_total_data =
            dof_total_data.saturating_add(u64::try_from(data.len()).unwrap_or(u64::MAX));
        if dof_total_data > limits.max_dof_total_data_bytes {
            return Err("combined DOF decompressed byte limit exceeded".into());
        }
        let file_lines = line_count(&data);
        dof_line_upper_bound = dof_line_upper_bound
            .saturating_add(file_lines.saturating_sub(oa_dof::HEADER_LINES as usize));
        if dof_line_upper_bound > limits.max_dof_records {
            return Err("combined DOF line-count limit exceeded before parse".into());
        }
        decoded_dof.push((path, source_evidence, data));
    }
    let mut parsed_dof = Vec::with_capacity(decoded_dof.len());
    for (path, source_evidence, data) in decoded_dof {
        let dof = parse_dof_data(&path, &data, limits)?;
        facts.rejected_lines = facts.rejected_lines.saturating_add(dof.rejected_total);
        facts.currencies.push(dof.currency);
        dof_total_records = dof_total_records.saturating_add(dof.lat_e7.len());
        if dof_total_records > limits.max_dof_records {
            return Err("combined DOF record limit exceeded".into());
        }
        dof_total_coverage = dof_total_coverage.saturating_add(coverage_cell_estimate(&dof));
        if dof_total_coverage > limits.max_dof_coverage_cells {
            return Err("DOF coverage index cell limit exceeded".into());
        }
        parsed_dof.push((source_evidence, dof));
    }
    for (source_evidence, dof) in parsed_dof {
        let index = obstacle_index(&dof);
        match obstacles.as_mut() {
            Some(all) => all.merge(index),
            None => obstacles = Some(index),
        }
        sources.push(source_evidence);
    }
    Ok((obstacles, dof_total_records, facts))
}

/// Reads the declared chart through the sealed guard, holds its bytes to the declared digest and
/// loads it with `oa-mva`. A chart that fails to load, whose rings are open or cross, or that
/// holds no sector is refused; nothing is repaired.
fn load_chart(
    paths: &RegionalDataPaths,
    sources: &mut Vec<RegionalSourceEvidence>,
) -> Result<Option<(oa_mva::Model, ChartIdentity)>, String> {
    let Some(source) = &paths.chart else {
        return Ok(None);
    };
    let shown = source.path.display();
    let bytes = read_bounded(&source.path, oa_mva::MAX_FILE_BYTES)?;
    let digest = sha256(&bytes);
    if oa_sha256::to_hex(&digest) != source.sha256_hex {
        return Err(format!(
            "{shown}: chart digest differs from the declared one"
        ));
    }
    let mut model = oa_mva::new_model();
    let mut parser = oa_mva::new_parser().map_err(|e| format!("{shown}: {e}"))?;
    oa_mva::load_message(&mut model, &mut parser, &bytes).map_err(|e| format!("{shown}: {e}"))?;
    let report = oa_mva::check::rings::model_rings(&model).map_err(|e| format!("{shown}: {e}"))?;
    if report.not_closed != 0 || report.proper_crossings != 0 || report.spikes != 0 {
        return Err(format!(
            "{shown}: chart rings are not sound ({} open, {} crossing, {} spikes)",
            report.not_closed, report.proper_crossings, report.spikes
        ));
    }
    let sectors = oa_mva::sector_count(&model);
    if sectors == 0 {
        return Err(format!("{shown}: chart holds no sector"));
    }
    let name = source
        .path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    sources.push(evidence(RegionalSourceKind::Chart, &source.path, &bytes, 0));
    Ok(Some((
        model,
        ChartIdentity {
            name,
            sha256: digest,
            sectors,
        },
    )))
}

/// How many corridors the CIFP may add to the `existing` ones of the configuration.
pub(crate) fn corridor_room(existing: usize) -> usize {
    oa_msaw::MAX_CORRIDORS.saturating_sub(existing)
}

/// A buffered reader that hashes and counts every byte it hands on, and stops at `limit` bytes plus
/// one (so that a file past the limit is seen to be). The digest is of the bytes the parser was
/// given, not of a second read of the file.
pub(crate) struct Hashed<R: Read> {
    inner: std::io::BufReader<std::io::Take<R>>,
    hasher: oa_sha256::Sha256,
    len: u64,
}

impl<R: Read> Hashed<R> {
    pub(crate) fn new(source: R, limit: u64) -> Self {
        Hashed {
            inner: std::io::BufReader::with_capacity(
                64 * 1024,
                source.take(limit.saturating_add(1)),
            ),
            hasher: oa_sha256::Sha256::new(),
            len: 0,
        }
    }

    /// Reads what is left of the file through the hash, and gives its length and digest.
    pub(crate) fn finish(mut self) -> std::io::Result<(u64, [u8; 32])> {
        let mut rest = HashSink {
            hasher: &mut self.hasher,
            len: &mut self.len,
        };
        std::io::copy(&mut self.inner, &mut rest)?;
        Ok((self.len, self.hasher.finalize()))
    }
}

/// Where the rest of a file goes: into the hash and the count.
struct HashSink<'a> {
    hasher: &'a mut oa_sha256::Sha256,
    len: &'a mut u64,
}

impl std::io::Write for HashSink<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let _ = self.hasher.update(bytes);
        *self.len = self.len.saturating_add(bytes.len() as u64);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// True if a file of `len` bytes, counted as [`Hashed`] counts (one past the limit at most), is
/// within the limit.
pub(crate) fn within_limit(len: u64, limit: u64) -> bool {
    len <= limit
}

impl<R: Read> Read for Hashed<R> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let n = {
            let chunk = self.fill_buf()?;
            let n = chunk.len().min(out.len());
            if let (Some(dst), Some(src)) = (out.get_mut(..n), chunk.get(..n)) {
                dst.copy_from_slice(src);
            }
            n
        };
        self.consume(n);
        Ok(n)
    }
}

impl<R: Read> BufRead for Hashed<R> {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        self.inner.fill_buf()
    }

    fn consume(&mut self, amount: usize) {
        let taken = self.inner.buffer().get(..amount).unwrap_or(&[]);
        // A file past the limit of the hasher is refused by the size check before the digest is read.
        let _ = self.hasher.update(taken);
        self.len = self.len.saturating_add(taken.len() as u64);
        self.inner.consume(amount);
    }
}

/// Reads the declared CIFP through the sealed guard once, as a stream: the digest is taken of the
/// bytes the parser reads, and only what the areas and corridors need is kept while it reads. A
/// file that is missing, whose digest differs, that is not a CIFP or that has no airport is refused,
/// before anything is built; a record the parser refuses is counted and its airport or runway end
/// left out, never repaired. The areas and corridors are built, the corridors added to the
/// configuration's own, which the core is then asked to check again; the file's reduced records are
/// dropped when this returns.
fn load_cifp(
    paths: &RegionalDataPaths,
    settings: &mut Settings,
    sources: &mut Vec<RegionalSourceEvidence>,
) -> Result<(CifpBuild, Option<CifpIdentity>), String> {
    let Some(source) = &paths.cifp else {
        return Ok((CifpBuild::default(), None));
    };
    let shown = source.path.display();
    let file = open_guarded(Sealed::production(), &source.path).map_err(|e| match e {
        OpenFail::Refused(m) | OpenFail::Io(m) => m,
    })?;
    let mut reader = Hashed::new(file, MAX_CIFP_FILE_BYTES);
    let read = cifp::Held::read(&mut reader, &shown.to_string());
    // The rest of the file goes through the hash too, so that the digest is of the whole file and a
    // file that is not the declared one is refused as that, not for what the parser made of it.
    let (len, digest) = reader.finish().map_err(|e| format!("{shown}: {e}"))?;
    if !within_limit(len, MAX_CIFP_FILE_BYTES) {
        return Err(format!(
            "{shown}: source exceeds {MAX_CIFP_FILE_BYTES} bytes"
        ));
    }
    if oa_sha256::to_hex(&digest) != source.sha256_hex {
        return Err(format!(
            "{shown}: CIFP digest differs from the declared one"
        ));
    }
    let held = read.map_err(|e| format!("{shown}: {e}"))?;
    if !held.has_airport() {
        return Err(format!("{shown}: CIFP holds no airport"));
    }
    let existing = settings.msaw.corridors.len();
    // One copy of the core's settings, given each corridor in turn: the core's own check of it.
    let probe = std::cell::RefCell::new(settings.msaw.clone());
    let accepts = |c: &oa_msaw::Corridor| {
        let mut probe = probe.borrow_mut();
        probe.corridors = vec![*c].into_boxed_slice();
        oa_msaw::msaw_check(&probe).is_ok()
    };
    let build = cifp::build(
        &held,
        &CifpParams {
            airport_area_nm: settings.airport_area_nm,
            airport_area_ceiling_ft_agl: settings.airport_area_ceiling_ft_agl,
            airport_area_clearance_ft: settings.airport_area_clearance_ft,
            approach_half_width_nm: settings.approach_half_width_nm,
            named: &settings.cifp_airports,
            area: None,
            room: corridor_room(existing),
            max_airports: cifp::MAX_AIRPORT_AREAS,
            accepts: &accepts,
        },
    )
    .map_err(|e| format!("{shown}: {e}"))?;
    drop(held);
    drop(probe);
    let mut all = settings.msaw.corridors.to_vec();
    all.extend_from_slice(&build.corridors);
    settings.msaw.corridors = all.into_boxed_slice();
    oa_msaw::msaw_check(&settings.msaw)
        .map_err(|e| format!("{shown}: configuration with the CIFP corridors refused: {e}"))?;
    let name = source
        .path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    sources.push(evidence_of(
        RegionalSourceKind::Cifp,
        &source.path,
        len,
        digest,
        0,
    ));
    let identity = CifpIdentity {
        name,
        sha256: digest,
        counts: build.counts,
    };
    Ok((build, Some(identity)))
}

fn load_qnh(
    paths: &RegionalDataPaths,
    limits: RegionalDataLimits,
    weather: WeatherAdmission,
    settings: &Settings,
    sources: &mut Vec<RegionalSourceEvidence>,
) -> Result<Qnh, String> {
    let mut metar_bytes_total = 0u64;
    let mut metar_data = Vec::with_capacity(paths.metar_files.len());
    for source in &paths.metar_files {
        if source.received_at_ms > weather.cutoff_ms {
            return Err(format!(
                "{}: METAR file received after issue cutoff",
                source.path.display()
            ));
        }
        let bytes = read_bounded(&source.path, limits.max_metar_file_bytes)?;
        metar_bytes_total =
            metar_bytes_total.saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        if metar_bytes_total > limits.max_metar_total_bytes {
            return Err("combined METAR byte limit exceeded".into());
        }
        sources.push(evidence(
            RegionalSourceKind::Metar,
            &source.path,
            &bytes,
            source.received_at_ms,
        ));
        metar_data.push((
            source.path.to_string_lossy().into_owned(),
            bytes,
            source.received_at_ms,
        ));
    }
    let metar_refs: Vec<(&str, &[u8], i64)> = metar_data
        .iter()
        .map(|(path, bytes, received)| (path.as_str(), bytes.as_slice(), *received))
        .collect();
    Qnh::from_admitted_bytes(
        &metar_refs,
        weather.cutoff_ms,
        settings.metar_radius_nm,
        settings.metar_max_age_s,
    )
}
