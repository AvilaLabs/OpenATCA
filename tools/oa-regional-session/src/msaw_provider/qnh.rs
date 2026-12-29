//! The altitude datum. Shell (B3): it reads METAR files.
//!
//! An ADS-B barometric altitude is a pressure altitude (standard setting 29.92 inHg); the floors
//! are heights above mean sea level. From FL180 up the standard setting is what is flown, and the
//! pressure altitude is used as it is. Below, it is corrected with the altimeter setting of the
//! nearest METAR station within the configured radius that has an observation at most the
//! configured age old; the station is the nearest one that has such an observation. With none the
//! pressure altitude is lowered by the allowance (the conservative direction: a lower altitude can
//! only raise an alert) and the track is counted as having no setting (`QnhMissing`).
//!
//! A lookup is made for the 0.1 degree cell of the track at the 5 minute bucket of the time: at
//! the cell's centre, with observations at or before the start of the bucket, received by then, and
//! at most the age old at its end, so that the age of what a track uses is never more than the limit.
//! A report taken while the session runs ([`live`]) counts from its cutoff: the caches are emptied
//! and the lookups of that bucket are made as of that cutoff and not as of the bucket's start.

pub mod decode;
pub mod live;

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use oa_awc::{
    finalize_metar, indicated_altitude_ft, metar_altim_hpa, metar_len, new_metar_table,
    parse_metar, MetarStats,
};

const NM_M: f64 = 1852.0;
/// Metres in a foot.
const FT_M: f64 = 0.3048;
/// The METAR table's value for a field that is absent.
const NONE_I16: i16 = i16::MIN;
/// Metres per degree of latitude (the core's scale).
const M_PER_DEG: f64 = 111_194.926_644_558_74;
/// The cell and time bucket of a lookup.
const CELL_DEG: f64 = 0.1;
const BUCKET_S: i64 = 300;
/// With no setting at the usual radius and age, the lowest setting of any station within this
/// distance in the last `FALLBACK_AGE_S` is used: a low setting lowers the indicated altitude, the
/// conservative direction.
const FALLBACK_RADIUS_NM: f64 = 200.0;
const FALLBACK_AGE_S: i64 = 12 * 3600;
/// The largest height above the altimeter station the cold-temperature correction is made up to, feet.
pub const COLD_MAX_HEIGHT_FT: f64 = 5_000.0;
/// The altitude from which the standard setting is flown, feet.
pub const FL180_FT: f64 = 18_000.0;

/// The cold-temperature correction of ICAO Doc 8168 (Vol. I, Part III), feet: for the height `h_ft`
/// above the altimeter source (elevation `elev_ft`) and the temperature `t_c` at the source below
/// 15 degrees, `h (15 - t) / (273 + t - 0.5 L (h + elev))` with the lapse rate L of 0.00198 degrees
/// per foot. Zero at or above 15 degrees.
pub fn cold_correction_ft(h_ft: f64, elev_ft: f64, t_c: f64) -> f64 {
    if t_c >= 15.0 || h_ft <= 0.0 {
        return 0.0;
    }
    let den = 273.0 + t_c - 0.5 * 0.00198 * (h_ft + elev_ft);
    if den <= 100.0 {
        // Beyond any air the formula describes: not a number to trust, left as no correction.
        return 0.0;
    }
    h_ft * (15.0 - t_c) / den
}

/// True if observation `k` of the station had been received by `at_ms`. One with no receipt time
/// recorded is not taken as received.
fn received_by(s: &Station, k: usize, at_ms: i64) -> bool {
    s.receipt_ms.get(k).is_some_and(|&r| r <= at_ms)
}

/// Adds the parser's counts to the lookup stats: every refusal and every altimeter doubt is kept.
fn add_metar_stats(stats: &mut QnhStats, ms: &MetarStats) {
    let refused = ms
        .refused
        .iter()
        .fold(0u64, |a, &c| a.saturating_add(u64::from(c)));
    stats.metar_refused = stats.metar_refused.saturating_add(refused);
    stats.altim_disagree = stats
        .altim_disagree
        .saturating_add(u64::from(ms.altim_disagree));
    stats.altim_missing = stats
        .altim_missing
        .saturating_add(u64::from(ms.altim_missing));
    stats.altim_no_raw = stats
        .altim_no_raw
        .saturating_add(u64::from(ms.altim_no_raw));
}

/// A station given directly: latitude, longitude and observations (Unix seconds, hPa).
pub type StationSpec = (f64, f64, Vec<(i64, f64)>);

/// The identifier of the `n`th station given directly: `Z` and three figures in base 36.
fn made_up_id(n: u32) -> u32 {
    let figure =
        |v: u32| char::from_digit(v % 36, 36).map_or(b'0', |c| c.to_ascii_uppercase() as u8);
    u32::from_be_bytes([b'Z', figure(n / 1296), figure(n / 36), figure(n)])
}

/// One station: its position and its observations with an altimeter setting, by time.
struct Station {
    /// The station's identifier, packed (`oa_awc::pack_ident`).
    id: u32,
    lat: f64,
    lon: f64,
    obs: Vec<(i64, f64)>,
    /// The station's elevation, feet (NaN if unknown), and the temperature of each observation,
    /// degrees C (NaN where absent), parallel to `obs`.
    elev_ft: f64,
    temp_c: Vec<f64>,
    /// When each observation was received, Unix milliseconds, parallel to `obs`. An observation
    /// is not used before it was received, whatever time it was made.
    receipt_ms: Vec<i64>,
}

/// What a lookup finds: the altimeter setting (hPa), the temperature at the station (degrees C, NaN
/// if not reported) and the station's elevation (feet, NaN if unknown).
type Found = (f64, f64, f64);

/// What the lookups did. A7.2: cold struct, size guard waived.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct QnhStats {
    pub files: u64,
    pub rows: u64,
    pub stations: u64,
    /// Altitudes corrected with a setting, left as they were (FL180 and above), lowered by the
    /// allowance for want of a setting.
    pub corrected: u64,
    pub standard: u64,
    pub missing: u64,
    /// Of the altitudes without a setting at the usual radius and age, those corrected with the
    /// lowest setting of the last 12 h within 200 NM (the rest take the allowance).
    pub fallback: u64,
    /// Altitudes lowered by the cold-temperature correction.
    pub cold: u64,
    /// Altitudes over [`COLD_MAX_HEIGHT_FT`] above the station in cold air: lowered by the
    /// correction at that height, not more.
    pub cold_high: u64,
    /// METAR records refused by the parser, over every reason, in the files read.
    pub metar_refused: u64,
    /// Records whose `altim` and `rawOb` altimeter disagreed: the setting was withheld.
    pub altim_disagree: u64,
    /// Records with no `altim`.
    pub altim_missing: u64,
    /// Records with `altim` but no altimeter group in `rawOb`.
    pub altim_no_raw: u64,
    /// Observations left out because they were made or received after the cutoff.
    pub skipped_cutoff: u64,
    /// Observations left out because they were received after their file's receipt time.
    pub skipped_receipt: u64,
    /// Observations left out because they carry no usable altimeter setting.
    pub skipped_no_altimeter: u64,
    pub lookups: u64,
    pub cache_hits: u64,
    /// Lookups computed without being cached: the bucket's cache was full, or the bucket was
    /// older than the one the cache holds. The answer is the same either way.
    pub cache_skipped: u64,
    /// The most entries either cache held at once in one bucket.
    pub cache_peak: u64,
}

/// Entries one bucket's lookup cache can hold, reserved at the start. The busiest 5 minute bucket
/// of a whole-US hour of traffic held 31,157 cells in either cache; this is twice that. Past it a
/// lookup is computed and not kept.
const CACHE_ENTRIES: usize = 65_536;

/// A cache of lookups for the cells of one time bucket. A frame's time rises strictly, so a
/// lookup is only ever for the bucket of the latest frame; the entries of an older bucket can
/// never be asked for again and are dropped when a newer bucket is first stored. The table is
/// reserved once and never grown: when it is full a lookup is computed and not stored.
struct BucketCache<V> {
    bucket: i64,
    limit: usize,
    cells: HashMap<(i32, i32), V>,
}

impl<V: Copy> BucketCache<V> {
    fn new() -> Self {
        Self::with_limit(CACHE_ENTRIES)
    }

    fn with_limit(limit: usize) -> Self {
        Self {
            bucket: i64::MIN,
            limit,
            cells: HashMap::with_capacity(limit),
        }
    }

    fn get(&self, key: (i32, i32, i64)) -> Option<V> {
        if key.2 != self.bucket {
            return None;
        }
        self.cells.get(&(key.0, key.1)).copied()
    }

    /// Stores `v` if it fits; false if it was not stored (full, or an older bucket).
    fn put(&mut self, key: (i32, i32, i64), v: V) -> bool {
        if key.2 > self.bucket {
            self.cells.clear();
            self.bucket = key.2;
        }
        if key.2 < self.bucket || self.cells.len() >= self.limit {
            return false;
        }
        self.cells.insert((key.0, key.1), v);
        true
    }

    fn len(&self) -> usize {
        self.cells.len()
    }

    fn checkpoint(&self) -> Option<Self> {
        Some(Self {
            bucket: self.bucket,
            limit: self.limit,
            cells: crate::checkpoint::clone_map(&self.cells).ok()?,
        })
    }
}

/// The METAR stations of the run with a cache of the lookups. A7.2: cold struct.
pub struct Qnh {
    stations: Vec<Station>,
    radius_m: f64,
    max_age_s: i64,
    cache: BucketCache<Option<Found>>,
    low_cache: BucketCache<Option<f64>>,
    /// The stations by where they are and by identifier.
    index: live::Index,
    /// `None` in a session that takes no report after its start.
    live: Option<Box<live::Live>>,
    pub stats: QnhStats,
}

fn cell_of(deg: f64) -> i32 {
    (deg / CELL_DEG).floor() as i32
}

impl Qnh {
    /// The size of the station list and the two lookup caches, for the scale tool's memory
    /// report.
    pub(crate) fn memory_rows(&self, rows: &mut crate::scale_memory::Rows) {
        let holder = crate::scale_memory::RUNTIME;
        rows.vec(holder, "MSAW QNH stations", &self.stations);
        rows.hash_map(holder, "MSAW QNH lookup cache", &self.cache.cells);
        rows.hash_map(holder, "MSAW QNH low-setting cache", &self.low_cache.cells);
    }
}

impl Qnh {
    /// A set with no station: every altitude below FL180 reads as having no setting.
    pub fn empty(radius_nm: f64, max_age_s: i64) -> Qnh {
        Qnh {
            stations: Vec::new(),
            radius_m: radius_nm * NM_M,
            max_age_s,
            cache: BucketCache::new(),
            low_cache: BucketCache::new(),
            index: live::Index::default(),
            live: None,
            stats: QnhStats::default(),
        }
    }

    pub fn checkpoint(&self) -> Option<Self> {
        let stations = self
            .stations
            .iter()
            .map(|station| {
                Some(Station {
                    id: station.id,
                    lat: station.lat,
                    lon: station.lon,
                    obs: crate::checkpoint::clone_vec(&station.obs, station.obs.capacity()).ok()?,
                    elev_ft: station.elev_ft,
                    temp_c: crate::checkpoint::clone_vec(
                        &station.temp_c,
                        station.temp_c.capacity(),
                    )
                    .ok()?,
                    receipt_ms: crate::checkpoint::clone_vec(
                        &station.receipt_ms,
                        station.receipt_ms.capacity(),
                    )
                    .ok()?,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let mut station_table = Vec::new();
        station_table
            .try_reserve_exact(self.stations.capacity())
            .ok()?;
        if station_table.capacity() < self.stations.capacity() {
            return None;
        }
        station_table.extend(stations);
        Some(Self {
            stations: station_table,
            radius_m: self.radius_m,
            max_age_s: self.max_age_s,
            cache: self.cache.checkpoint()?,
            low_cache: self.low_cache.checkpoint()?,
            index: self.index.clone(),
            live: self.live.clone(),
            stats: self.stats,
        })
    }

    /// A set from stations given directly: (latitude, longitude, observations as Unix seconds and
    /// hPa, in time order). For a test.
    pub fn from_stations(stations: Vec<StationSpec>, radius_nm: f64, max_age_s: i64) -> Qnh {
        let mut q = Qnh::empty(radius_nm, max_age_s);
        q.stations = stations
            .into_iter()
            .zip(1u32..)
            .map(|((lat, lon, obs), n)| Station {
                id: made_up_id(n),
                lat,
                lon,
                temp_c: vec![f64::NAN; obs.len()],
                // Received when it was made: no later receipt is known.
                receipt_ms: obs.iter().map(|&(o, _)| o.saturating_mul(1000)).collect(),
                obs,
                elev_ft: f64::NAN,
            })
            .collect();
        q.stats.stations = q.stations.len() as u64;
        q.reindex();
        q
    }

    /// Builds from an explicit set of caller-admitted METAR bytes. `received_at_ms` is the
    /// caller's evidence that the whole named source was available by cutoff; observations whose
    /// report or METAR receipt time is later than its file receipt or `cutoff_ms` is excluded. The regional adapter
    /// performs byte and file-count checks before calling this decoder.
    pub(crate) fn from_admitted_bytes(
        files: &[(&str, &[u8], i64)],
        cutoff_ms: i64,
        radius_nm: f64,
        max_age_s: i64,
    ) -> Result<Qnh, String> {
        let cutoff_s = cutoff_ms.div_euclid(1000);
        // A7.2: cold startup station grouping, not a real-time record.
        // The rows are (setting, temperature, receipt in ms) by observation time.
        type AdmittedStation = (f64, f64, f64, BTreeMap<i64, (f64, f64, i64)>);
        let mut grouped: BTreeMap<u32, AdmittedStation> = BTreeMap::new();
        let mut retained_rows = 0u64;
        let mut counts = QnhStats::default();
        for (name, bytes, received_at_ms) in files {
            if *received_at_ms > cutoff_ms {
                return Err(format!("{name}: METAR source was received after cutoff"));
            }
            let mut table = new_metar_table();
            let mut stats = MetarStats::default();
            parse_metar(bytes, &mut table, &mut stats).map_err(|e| format!("{name}: {e}"))?;
            add_metar_stats(&mut counts, &stats);
            finalize_metar(&mut table);
            for i in 0..metar_len(&table) {
                let (Some(&id), Some(&la), Some(&lo), Some(&obs), Some(&receipt)) = (
                    table.station.get(i),
                    table.lat_e5.get(i),
                    table.lon_e5.get(i),
                    table.obs_s.get(i),
                    table.receipt_ms.get(i),
                ) else {
                    continue;
                };
                if obs > cutoff_s || receipt > cutoff_ms {
                    counts.skipped_cutoff = counts.skipped_cutoff.saturating_add(1);
                    continue;
                }
                if receipt > *received_at_ms {
                    counts.skipped_receipt = counts.skipped_receipt.saturating_add(1);
                    continue;
                }
                let Some(hpa) = metar_altim_hpa(&table, i) else {
                    counts.skipped_no_altimeter = counts.skipped_no_altimeter.saturating_add(1);
                    continue;
                };
                let temp = table.temp_dc.get(i).copied().unwrap_or(NONE_I16);
                let elev = table.elev_m.get(i).copied().unwrap_or(NONE_I16);
                let entry = grouped.entry(id).or_insert_with(|| {
                    (
                        f64::from(la) / 1e5,
                        f64::from(lo) / 1e5,
                        if elev == NONE_I16 {
                            f64::NAN
                        } else {
                            f64::from(elev) / FT_M
                        },
                        BTreeMap::new(),
                    )
                });
                if entry.0 != f64::from(la) / 1e5 || entry.1 != f64::from(lo) / 1e5 {
                    return Err(format!(
                        "{name}: METAR station identity has conflicting coordinates"
                    ));
                }
                if entry.2.is_nan() && elev != NONE_I16 {
                    entry.2 = f64::from(elev) / FT_M;
                }
                let temp_c = if temp == NONE_I16 {
                    f64::NAN
                } else {
                    f64::from(temp) / 10.0
                };
                if let Some(existing) = entry.3.get_mut(&obs) {
                    let same_temp =
                        existing.1 == temp_c || (existing.1.is_nan() && temp_c.is_nan());
                    if existing.0 != hpa || !same_temp {
                        return Err(format!(
                            "{name}: conflicting METAR values at the same station time"
                        ));
                    }
                    // The same report received twice is usable from its first receipt.
                    existing.2 = existing.2.min(receipt);
                } else {
                    entry.3.insert(obs, (hpa, temp_c, receipt));
                    retained_rows += 1;
                }
            }
        }
        let mut stations = Vec::with_capacity(grouped.len());
        for (id, (lat, lon, elev_ft, rows)) in grouped {
            let mut station = Station {
                id,
                lat,
                lon,
                obs: Vec::with_capacity(rows.len()),
                elev_ft,
                temp_c: Vec::with_capacity(rows.len()),
                receipt_ms: Vec::with_capacity(rows.len()),
            };
            for (time, (hpa, temp, receipt)) in rows {
                station.obs.push((time, hpa));
                station.temp_c.push(temp);
                station.receipt_ms.push(receipt);
            }
            stations.push(station);
        }
        let mut q = Qnh::empty(radius_nm, max_age_s);
        q.stats = counts;
        q.stats.files = files.len() as u64;
        q.stats.rows = retained_rows;
        q.stats.stations = stations.len() as u64;
        q.stations = stations;
        q.reindex();
        Ok(q)
    }

    /// The altimeter setting for a track at (`lat`, `lon`) at Unix second `t_s`, hPa; `None` if no
    /// station within the radius has an observation within the age.
    pub fn setting_hpa(&mut self, lat: f64, lon: f64, t_s: i64) -> Option<f64> {
        self.stats.lookups += 1;
        let bucket = t_s.div_euclid(BUCKET_S);
        let key = (cell_of(lat), cell_of(lon), bucket);
        if let Some(v) = self.cache.get(key) {
            self.stats.cache_hits += 1;
            return v.map(|f| f.0);
        }
        self.found_uncached(key).map(|f| f.0)
    }

    /// The lookup for `key`, kept in the cache if it fits.
    fn found_uncached(&mut self, key: (i32, i32, i64)) -> Option<Found> {
        let found = self.nearest_observation(key).map(|(f, _)| f);
        if self.cache.put(key, found) {
            self.stats.cache_peak = self.stats.cache_peak.max(self.cache.len() as u64);
        } else {
            self.stats.cache_skipped += 1;
        }
        found
    }

    /// The setting of the nearest station within the radius with an observation within the age,
    /// and that observation's age at the end of the bucket.
    fn nearest_observation(&self, key: (i32, i32, i64)) -> Option<(Found, i64)> {
        let (clat, clon) = (
            (f64::from(key.0) + 0.5) * CELL_DEG,
            (f64::from(key.1) + 0.5) * CELL_DEG,
        );
        let (start, end) = (self.as_of_s(key.2), (key.2 + 1) * BUCKET_S);
        let start_ms = start.saturating_mul(1000);
        let cos = oa_math::cos(clat.to_radians()).max(0.01);
        let mut near: Vec<(f64, usize)> = Vec::new();
        for (i, s) in self.stations_near(clat, clon, self.radius_m) {
            let (dy, dx) = ((s.lat - clat) * M_PER_DEG, (s.lon - clon) * M_PER_DEG * cos);
            // Taken at the cell's centre, like the answer, which every track in the cell gets.
            let d = (dx * dx + dy * dy).sqrt();
            if d <= self.radius_m {
                near.push((d, i));
            }
        }
        near.sort_by(|a, b| oa_math::cmp_canon_f64(a.0, b.0).then(a.1.cmp(&b.1)));
        for (_, i) in near {
            let Some(s) = self.stations.get(i) else {
                continue;
            };
            let upto = s.obs.partition_point(|&(o, _)| o <= start);
            // The latest observation made by the bucket's start and received by it.
            let latest = s
                .obs
                .get(..upto)
                .unwrap_or(&[])
                .iter()
                .enumerate()
                .rev()
                .find(|&(k, _)| received_by(s, k, start_ms));
            if let Some((k, &(o, hpa))) = latest {
                if end - o <= self.max_age_s {
                    let t = s.temp_c.get(k).copied().unwrap_or(f64::NAN);
                    return Some(((hpa, t, s.elev_ft), end - o));
                }
            }
        }
        None
    }

    /// The lowest altimeter setting reported within 200 NM in the 12 h before the time's bucket, hPa;
    /// `None` if no station within that distance reported one.
    pub fn lowest_recent_hpa(&mut self, lat: f64, lon: f64, t_s: i64) -> Option<f64> {
        let bucket = t_s.div_euclid(BUCKET_S);
        let key = (cell_of(lat), cell_of(lon), bucket);
        if let Some(v) = self.low_cache.get(key) {
            return v;
        }
        let low = self.lowest_in_reach(key);
        if self.low_cache.put(key, low) {
            self.stats.cache_peak = self.stats.cache_peak.max(self.low_cache.len() as u64);
        } else {
            self.stats.cache_skipped += 1;
        }
        low
    }

    /// The lowest setting within the fallback radius and age of the cell of `key`, bucket start.
    fn lowest_in_reach(&self, key: (i32, i32, i64)) -> Option<f64> {
        let (clat, clon) = (
            (f64::from(key.0) + 0.5) * CELL_DEG,
            (f64::from(key.1) + 0.5) * CELL_DEG,
        );
        let start = self.as_of_s(key.2);
        let cos = oa_math::cos(clat.to_radians()).max(0.01);
        let limit = FALLBACK_RADIUS_NM * NM_M;
        let mut low: Option<f64> = None;
        for (_, s) in self.stations_near(clat, clon, limit) {
            let (dy, dx) = ((s.lat - clat) * M_PER_DEG, (s.lon - clon) * M_PER_DEG * cos);
            if (dx * dx + dy * dy).sqrt() > limit {
                continue;
            }
            let hi = s.obs.partition_point(|&(o, _)| o <= start);
            let lo = s.obs.partition_point(|&(o, _)| o < start - FALLBACK_AGE_S);
            for (k, &(_, hpa)) in s.obs.iter().enumerate().take(hi).skip(lo) {
                if received_by(s, k, start.saturating_mul(1000)) && low.is_none_or(|l| hpa < l) {
                    low = Some(hpa);
                }
            }
        }
        low
    }

    /// Sets the receipt time of each observation of the station `i` given to
    /// [`Qnh::from_stations`], Unix milliseconds. For a test.
    pub fn set_station_receipts(&mut self, i: usize, receipt_ms: Vec<i64>) {
        if let Some(s) = self.stations.get_mut(i) {
            s.receipt_ms = receipt_ms;
        }
    }

    /// Sets the weather of the station `i` given to [`Qnh::from_stations`]: its elevation in feet and
    /// the temperature of each observation in degrees C. For a test.
    pub fn set_station_weather(&mut self, i: usize, elev_ft: f64, temp_c: Vec<f64>) {
        if let Some(s) = self.stations.get_mut(i) {
            s.elev_ft = elev_ft;
            s.temp_c = temp_c;
        }
    }

    /// The cold-temperature correction (ICAO Doc 8168) of an altitude that was corrected with the
    /// setting at (`lat`, `lon`), `t_s`: the altitude lowered by the correction for the temperature
    /// at the station of that setting, and a code (0: not needed, 1: corrected, 2: the temperature
    /// or elevation of the station not known, 3: over 5,000 ft above it: the correction at 5,000 ft,
    /// capped and never dropped). Never raises an altitude.
    pub fn cold_ft(&mut self, lat: f64, lon: f64, t_s: i64, indicated_ft: f64) -> (f64, u8) {
        self.stats.lookups += 1;
        let key = (cell_of(lat), cell_of(lon), t_s.div_euclid(BUCKET_S));
        let found = match self.cache.get(key) {
            Some(v) => v,
            None => self.found_uncached(key),
        };
        let Some((_, t, elev)) = found else {
            return (indicated_ft, 2);
        };
        if !t.is_finite() || !elev.is_finite() {
            return (indicated_ft, 2);
        }
        let h = indicated_ft - elev;
        if t >= 15.0 || h <= 0.0 {
            return (indicated_ft, 0);
        }
        // The correction is for the terminal and approach: above this the air column is too tall for
        // one station's temperature to stand for it, so it is held at its value at this height.
        // Dropping it would raise the altitude judged by the whole correction at the limit.
        if h > COLD_MAX_HEIGHT_FT {
            self.stats.cold_high += 1;
            let dh = cold_correction_ft(COLD_MAX_HEIGHT_FT, elev, t);
            return (indicated_ft - dh, 3);
        }
        let dh = cold_correction_ft(h, elev, t);
        self.stats.cold += 1;
        (indicated_ft - dh, 1)
    }

    /// An altitude on the datum of the floors. `pressure_alt_ft` is the pressure altitude of the
    /// report; the answer is the altitude to hand to the net and whether the setting was missing.
    pub fn datum_ft(
        &mut self,
        lat: f64,
        lon: f64,
        t_s: i64,
        pressure_alt_ft: f64,
        no_qnh_allowance_ft: i32,
    ) -> (f64, bool) {
        if pressure_alt_ft >= FL180_FT {
            self.stats.standard += 1;
            return (pressure_alt_ft, false);
        }
        if let Some(v) = self
            .setting_hpa(lat, lon, t_s)
            .and_then(|hpa| indicated_altitude_ft(pressure_alt_ft, hpa))
        {
            self.stats.corrected += 1;
            return (v, false);
        }
        self.stats.missing += 1;
        // No setting in reach: the lowest of the last 12 h within 200 NM, if any; the track stays
        // flagged as having no setting of its own.
        if let Some(v) = self
            .lowest_recent_hpa(lat, lon, t_s)
            .and_then(|hpa| indicated_altitude_ft(pressure_alt_ft, hpa))
        {
            self.stats.fallback += 1;
            return (v, true);
        }
        (pressure_alt_ft - f64::from(no_qnh_allowance_ft), true)
    }
}

/// The parts of a path argument that names several paths separated by commas.
pub fn path_parts(p: &Path) -> Vec<PathBuf> {
    p.to_string_lossy()
        .split(',')
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
    use super::*;

    /// A station at 41N 87W, elevation 0 ft, reporting -20 C at time 0, and the time of a lookup.
    fn cold_station() -> Qnh {
        let mut q = Qnh::from_stations(vec![(41.0, -87.0, vec![(0, 1013.25)])], 50.0, 3600);
        q.set_station_weather(0, 0.0, vec![-20.0]);
        q
    }

    // REQ: OA-MSAW-080
    #[test]
    fn cold_correction_is_capped_at_the_limit_height_never_skipped() {
        // Elevation 0, -20 C, so (15 - t) = 35 and the lapse term at h is 0.5 * 0.00198 * h.
        // At h = 5,000 ft: den = 273 - 20 - 4.95 = 248.05 and dh = 5,000 * 35 / 248.05 = 705.50 ft.
        // At h = 4,999 ft: den = 273 - 20 - 4.94901 = 248.05099 and dh = 4,999 * 35 / 248.05099
        // = 705.36 ft. Above the limit the correction stays at the value at 5,000 ft.
        let at_limit = 5_000.0 - 705.50;
        let mut q = cold_station();
        let (below, code) = q.cold_ft(41.0, -87.0, 100, 4_999.0);
        assert_eq!(code, 1);
        assert!((below - (4_999.0 - 705.36)).abs() < 0.01, "{below}");
        let (at, code) = q.cold_ft(41.0, -87.0, 100, 5_000.0);
        assert_eq!(code, 1);
        assert!((at - at_limit).abs() < 0.01, "{at}");
        assert_eq!(q.stats.cold_high, 0);
        // One foot above: code 3, lowered by the same 705.50 ft, not left at 5,001.
        let (above, code) = q.cold_ft(41.0, -87.0, 100, 5_001.0);
        assert_eq!(code, 3);
        assert!((above - (5_001.0 - 705.50)).abs() < 0.01, "{above}");
        // Well above: the correction is still 705.50 ft.
        let (high, code) = q.cold_ft(41.0, -87.0, 100, 17_000.0);
        assert_eq!(code, 3);
        assert!((high - (17_000.0 - 705.50)).abs() < 0.01, "{high}");
        assert_eq!(q.stats.cold_high, 2);
        assert_eq!(q.stats.cold, 2);
    }

    // REQ: OA-MSAW-080
    #[test]
    fn cold_correction_above_the_limit_never_raises_an_altitude() {
        // Warm air (15 C or more) needs no correction at any height: 6,000 ft stays 6,000 ft, code 0.
        let mut q = Qnh::from_stations(vec![(41.0, -87.0, vec![(0, 1013.25)])], 50.0, 3600);
        q.set_station_weather(0, 0.0, vec![15.0]);
        assert_eq!(q.cold_ft(41.0, -87.0, 100, 6_000.0), (6_000.0, 0));
        assert_eq!(q.stats.cold_high, 0);
    }

    /// One METAR record of `station` observed at Unix second `obs`, received at `receipt`, with the
    /// altimeter setting `altim` hPa and the report text carrying the group `raw_altim` (A3023 is
    /// 30.23 inHg, 1023.7 hPa to 0.1).
    fn metar(station: &str, obs: i64, receipt: &str, altim: &str, raw_altim: &str) -> String {
        format!(
            r#"{{"icaoId":"{station}","receiptTime":"{receipt}","obsTime":{obs},"temp":6.1,"dewp":-0.6,"wdir":330,"wspd":9,"visib":"10+","altim":{altim},"metarType":"METAR","rawOb":"METAR {station} 010000Z AUTO 33009KT 10SM CLR 06/M01 {raw_altim} RMK AO2","lat":45.126,"lon":-87.639,"elev":188,"fltCat":"VFR"}}"#
        )
    }

    // REQ: OA-MSAW-083
    #[test]
    fn metar_refusals_disagreements_and_skips_are_counted_by_reason() {
        // T0 = 1,794,657,420 s is 2026-11-14T11:57:00Z. Six records in one file received at
        // T0 + 200 s (12:00:20Z), cutoff T0 + 300 s (12:02:00Z):
        // 1. KAAA obs T0, receipt T0 + 1.5 s, altim 1023.8 with A3023: kept.
        // 2. KBBB obs T0 + 60 s, altim 1000.0 against A3023: the two disagree, the setting is
        //    withheld: 1 altim_disagree and, with no setting, 1 skipped_no_altimeter.
        // 3. KCCC obs T0 + 120 s, altim null: 1 altim_missing and 1 skipped_no_altimeter.
        // 4. KDDD obs T0 + 3,600 s, after the cutoff: 1 skipped_cutoff.
        // 5. KEEE obs T0 + 180 s, receipt T0 + 210 s, after its file's receipt: 1 skipped_receipt.
        // 6. A record whose obsTime is a string: refused by the parser, 1 metar_refused.
        const T0: i64 = 1_794_657_420;
        let good = metar("KAAA", T0, "2026-11-14T11:57:01.500Z", "1023.8", "A3023");
        let disagree = metar(
            "KBBB",
            T0 + 60,
            "2026-11-14T11:58:01.000Z",
            "1000.0",
            "A3023",
        );
        let missing = metar(
            "KCCC",
            T0 + 120,
            "2026-11-14T11:59:01.000Z",
            "null",
            "A3023",
        );
        let late_obs = metar(
            "KDDD",
            T0 + 3_600,
            "2026-11-14T11:59:30.000Z",
            "1023.8",
            "A3023",
        );
        let late_receipt = metar(
            "KEEE",
            T0 + 180,
            "2026-11-14T12:00:30.000Z",
            "1023.8",
            "A3023",
        );
        let refused = metar(
            "KFFF",
            T0 + 100,
            "2026-11-14T11:58:40.000Z",
            "1023.8",
            "A3023",
        )
        .replace(&format!("\"obsTime\":{}", T0 + 100), "\"obsTime\":\"x\"");
        let json = format!("[{good},{disagree},{missing},{late_obs},{late_receipt},{refused}]");
        let received_ms = (T0 + 200) * 1000;
        let cutoff_ms = (T0 + 300) * 1000;
        let q = Qnh::from_admitted_bytes(
            &[("m.json", json.as_bytes(), received_ms)],
            cutoff_ms,
            50.0,
            3600,
        )
        .unwrap();
        assert_eq!(q.stats.metar_refused, 1);
        assert_eq!(q.stats.altim_disagree, 1);
        assert_eq!(q.stats.altim_missing, 1);
        assert_eq!(q.stats.altim_no_raw, 0);
        assert_eq!(q.stats.skipped_cutoff, 1);
        assert_eq!(q.stats.skipped_receipt, 1);
        assert_eq!(q.stats.skipped_no_altimeter, 2);
        // Only KAAA is kept.
        assert_eq!((q.stats.rows, q.stats.stations), (1, 1));
    }

    // REQ: OA-MSAW-084
    #[test]
    fn a_metar_is_used_only_from_the_time_it_was_received() {
        // One observation made at 100 s. The lookup is at 300 s, the start of its bucket, which is
        // 300,000 ms. Received at 299,999 ms (1 ms before) and at 300,000 ms (at): used.
        // Received at 300,001 ms (1 ms after): not used, so no setting and no fallback either.
        for (receipt_ms, used) in [(299_999, true), (300_000, true), (300_001, false)] {
            let mut q = Qnh::from_stations(vec![(41.0, -87.0, vec![(100, 1005.0)])], 50.0, 3600);
            q.set_station_receipts(0, vec![receipt_ms]);
            let expect = used.then_some(1005.0);
            assert_eq!(q.setting_hpa(41.0, -87.0, 300), expect, "{receipt_ms}");
            assert_eq!(
                q.lowest_recent_hpa(41.0, -87.0, 300),
                expect,
                "{receipt_ms}"
            );
        }
    }

    // REQ: OA-MSAW-084
    #[test]
    fn a_newer_metar_not_yet_received_leaves_the_older_one_in_use() {
        // Observations at 100 s (1000.0 hPa, received at 0) and 200 s (1010.0 hPa, received at
        // 300,001 ms). At 300 s only the first has been received: 1000.0, not the newer 1010.0.
        let mut q = Qnh::from_stations(
            vec![(41.0, -87.0, vec![(100, 1000.0), (200, 1010.0)])],
            50.0,
            3600,
        );
        q.set_station_receipts(0, vec![0, 300_001]);
        assert_eq!(q.setting_hpa(41.0, -87.0, 300), Some(1000.0));
        // The fallback takes the lowest of those received, 1000.0 (1010.0 is not yet received).
        assert_eq!(q.lowest_recent_hpa(41.0, -87.0, 300), Some(1000.0));
        // Once the second is received (at 300,000 ms) it is the latest: 1010.0.
        let mut q = Qnh::from_stations(
            vec![(41.0, -87.0, vec![(100, 1000.0), (200, 1010.0)])],
            50.0,
            3600,
        );
        q.set_station_receipts(0, vec![0, 300_000]);
        assert_eq!(q.setting_hpa(41.0, -87.0, 300), Some(1010.0));
    }

    /// Stations with an observation every 20 minutes for a day, so the lookups change with time.
    fn day_stations() -> Qnh {
        let obs = |base: f64| -> Vec<(i64, f64)> {
            (0..72).map(|k| (k * 1200, base + (k % 7) as f64)).collect()
        };
        Qnh::from_stations(
            vec![
                (41.0, -87.0, obs(1000.0)),
                (41.3, -86.6, obs(1005.0)),
                (40.2, -87.9, obs(995.0)),
            ],
            30.0,
            3600,
        )
    }

    // REQ: OA-REG-064
    #[test]
    fn caches_stay_bounded_across_buckets_and_equal_an_uncached_computation() {
        let mut q = day_stations();
        // Small enough that the busiest bucket fills it, so the full path runs too.
        q.cache = BucketCache::with_limit(6);
        q.low_cache = BucketCache::with_limit(6);
        let mut seen_full = false;
        // 24 h of frames, 30 s apart, rows in a 5 x 5 block of cells.
        for frame in 0..(24_i64 * 3600 / 30) {
            let t: i64 = frame * 30;
            for dy in 0..5 {
                for dx in 0..5 {
                    let (lat, lon) = (40.0 + f64::from(dy) * 0.25, -88.0 + f64::from(dx) * 0.25);
                    let key = (cell_of(lat), cell_of(lon), t.div_euclid(BUCKET_S));
                    let want = q.nearest_observation(key).map(|(f, _)| f.0);
                    let want_low = q.lowest_in_reach(key);
                    assert_eq!(q.setting_hpa(lat, lon, t), want);
                    assert_eq!(q.lowest_recent_hpa(lat, lon, t), want_low);
                    assert!(q.cache.len() <= 6 && q.low_cache.len() <= 6);
                    seen_full |= q.cache.len() == 6;
                }
            }
        }
        assert!(seen_full);
        assert!(q.stats.cache_skipped > 0);
        assert!(q.stats.cache_peak <= 6);
        // Only the latest bucket is held.
        assert_eq!(q.cache.bucket, (24 * 3600 - 30) / BUCKET_S);
    }

    // REQ: OA-REG-064
    #[test]
    fn each_low_setting_lookup_the_cache_cannot_keep_is_counted_once() {
        let mut q = day_stations();
        q.low_cache = BucketCache::with_limit(1);
        for (lon, skipped) in [(-87.0, 0), (-87.5, 1), (-88.0, 2)] {
            q.lowest_recent_hpa(41.0, lon, 7200);
            assert_eq!(q.stats.cache_skipped, skipped);
        }
        assert_eq!(q.low_cache.len(), 1);
    }

    /// The memory report names the station list and both caches, with what they hold.
    #[test]
    fn the_memory_report_lists_the_stations_and_both_caches() {
        let mut q = day_stations();
        q.setting_hpa(41.0, -87.0, 7200);
        q.lowest_recent_hpa(41.0, -87.0, 7200);
        let mut rows = crate::scale_memory::Rows::default();
        q.memory_rows(&mut rows);
        let names: Vec<&str> = rows.rows().iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "MSAW QNH stations",
                "MSAW QNH lookup cache",
                "MSAW QNH low-setting cache",
            ]
        );
        assert!(rows.rows().iter().all(|r| r.used_bytes > 0));
    }

    // REQ: OA-REG-064
    #[test]
    fn an_older_bucket_is_computed_and_not_kept_and_the_newer_entries_stay() {
        let mut q = day_stations();
        let new = q.setting_hpa(41.0, -87.0, 7200);
        let held = q.cache.len();
        let old_key = (cell_of(41.0), cell_of(-87.0), 100 / BUCKET_S);
        let old = q.nearest_observation(old_key).map(|(f, _)| f.0);
        assert_eq!(q.setting_hpa(41.0, -87.0, 100), old);
        assert_eq!(q.stats.cache_skipped, 1);
        assert_eq!(q.cache.len(), held);
        // The newer bucket's entry is still valid and still answered from the cache.
        let hits = q.stats.cache_hits;
        assert_eq!(q.setting_hpa(41.0, -87.0, 7200), new);
        assert_eq!(q.stats.cache_hits, hits + 1);
    }

    // REQ: OA-REG-064
    #[test]
    fn the_cache_reserves_its_table_at_the_start_and_a_checkpoint_keeps_it() {
        let mut q = day_stations();
        let reserved = q.cache.cells.capacity();
        assert!(reserved >= CACHE_ENTRIES);
        for t in (0..3 * 3600).step_by(60) {
            q.setting_hpa(41.0, -87.0, t);
        }
        assert_eq!(q.cache.cells.capacity(), reserved);
        let copy = q.checkpoint().unwrap();
        assert_eq!(copy.cache.len(), q.cache.len());
        assert_eq!(copy.cache.bucket, q.cache.bucket);
        assert_eq!(copy.cache.cells.capacity(), reserved);
    }
}
