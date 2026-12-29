//! Altimeter settings taken while the session runs, and the index of the stations.
//!
//! The newest observation of a station counts, by its observation time, so one that arrives late
//! does not undo a newer one; a corrected report (COR) replaces the one of the same time. What is
//! held is bounded: [`MAX_STATIONS`], and per station the observations of the 12 hours a lookup can
//! ask for, at most [`MAX_OBSERVATIONS`].

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use oa_field_codec::{CodecError, Dec, Enc};

use super::{BucketCache, Qnh, Station, BUCKET_S, FALLBACK_AGE_S, FT_M, M_PER_DEG, NONE_I16};

/// The most stations held: more than three times those that report in the US.
pub const MAX_STATIONS: usize = 8_192;
/// The most observations held for one station: 12 hours at one every 11 minutes.
pub const MAX_OBSERVATIONS: usize = 64;
/// The position of an observation whose report gives none.
pub const NO_POSITION: i32 = i32::MIN;

/// The altimeter setting of one report, as the input log holds it.
#[derive(Clone, Copy, Debug, PartialEq)]
// A7.2: cold struct, size guard waived; one per report taken.
pub struct MetarObs {
    /// The station's identifier, packed (`oa_awc::pack_ident`).
    pub station: u32,
    /// 1e-5 degree; [`NO_POSITION`] when the report gives none.
    pub lat_e5: i32,
    pub lon_e5: i32,
    /// Metres, `i16::MIN` when unknown.
    pub elev_m: i16,
    /// Tenths of a degree C, `i16::MIN` when absent.
    pub temp_dc: i16,
    pub obs_s: i64,
    pub hpa: f64,
    pub corrected: bool,
}

/// A setting that is read is a number, so every report equals itself.
impl Eq for MetarObs {}

/// What a session that takes reports holds beside the stations.
#[derive(Clone, Debug, Default)]
// A7.2: cold struct, size guard waived; one per session.
pub(super) struct Live {
    /// The second of the last cutoff that changed a setting.
    changed_s: Option<i64>,
    /// The observations held that a corrected report gave, by station and observation time.
    corrected: BTreeSet<(u32, i64)>,
    /// What is wrong with the input now, one bit each.
    trouble: u8,
    /// Reports refused while the session ran, over its life.
    refused_total: u64,
    /// Those that still count: the cutoff each was refused at, in ms, and how many.
    refused: VecDeque<(i64, u64)>,
}

/// Where each station is in the list: by the whole degrees of its position, so that a lookup reads
/// the near ones only, and by its identifier, so that a report finds its own.
#[derive(Clone, Debug, Default)]
// A7.2: cold struct, size guard waived; one per session.
pub(super) struct Index {
    cells: BTreeMap<(i16, i16), Vec<u32>>,
    ids: BTreeMap<u32, u32>,
}

impl Index {
    fn add(&mut self, s: &Station, at: u32) {
        let cell = (degree(s.lat), degree(s.lon));
        self.cells.entry(cell).or_default().push(at);
        self.ids.insert(s.id, at);
    }
}

fn degree(v: f64) -> i16 {
    v.floor().clamp(-360.0, 360.0) as i16
}

impl Qnh {
    /// The second a lookup of the bucket is made as of: its start, or the cutoff in it at which a
    /// setting last changed.
    pub(super) fn as_of_s(&self, bucket: i64) -> i64 {
        let start = bucket * BUCKET_S;
        let changed = self.live.as_ref().and_then(|live| live.changed_s);
        changed.map_or(start, |at| at.min(start + BUCKET_S).max(start))
    }

    /// The stations in the whole degrees that a circle of `radius_m` about the point touches.
    pub(super) fn stations_near(
        &self,
        lat: f64,
        lon: f64,
        radius_m: f64,
    ) -> impl Iterator<Item = (usize, &Station)> {
        let dlat = radius_m / M_PER_DEG;
        let dlon = dlat / oa_math::cos(lat.to_radians()).max(0.01);
        let (west, east) = (degree(lon - dlon), degree(lon + dlon));
        (degree(lat - dlat)..=degree(lat + dlat))
            .flat_map(move |row| self.index.cells.range((row, west)..=(row, east)))
            .flat_map(|(_, stations)| stations)
            .filter_map(|&i| {
                let i = usize::try_from(i).ok()?;
                Some((i, self.stations.get(i)?))
            })
    }

    /// How many stations a lookup at the point reads. For a test.
    #[cfg(test)]
    pub(crate) fn stations_read(&self, lat: f64, lon: f64) -> usize {
        self.stations_near(lat, lon, self.radius_m).count()
    }

    /// The identifiers of the stations held. For a test.
    #[cfg(test)]
    pub(crate) fn identifiers(&self) -> impl Iterator<Item = u32> + '_ {
        self.index.ids.keys().copied()
    }

    pub(super) fn reindex(&mut self) {
        let mut index = Index::default();
        for (s, i) in self.stations.iter().zip(0u32..) {
            index.add(s, i);
        }
        self.index = index;
    }

    /// From here on the session takes reports.
    pub fn go_live(&mut self) {
        self.live.get_or_insert_with(Box::default);
    }

    pub fn is_live(&self) -> bool {
        self.live.is_some()
    }

    /// What is wrong with the input now; `None` in a session that takes no report.
    pub fn trouble(&self) -> Option<u8> {
        self.live.as_ref().map(|live| live.trouble)
    }

    /// Starts or ends one trouble, after [`Qnh::go_live`].
    pub fn set_trouble(&mut self, bit: u8, on: bool) {
        if let Some(live) = self.live.as_mut() {
            live.trouble = if on {
                live.trouble | bit
            } else {
                live.trouble & !bit
            };
        }
    }

    /// Counts `count` reports refused at the cutoff at `received_ms`, after [`Qnh::go_live`].
    pub fn refuse(&mut self, received_ms: i64, count: u64) {
        let Some(live) = self.live.as_mut().filter(|_| count > 0) else {
            return;
        };
        self.stats.metar_refused = self.stats.metar_refused.saturating_add(count);
        live.refused_total = live.refused_total.saturating_add(count);
        live.refused.push_back((received_ms, count));
    }

    /// Of the reports refused while the session ran: how many there have been, and how many still
    /// count at `time_ns`, each for the age limit of a setting from its cutoff.
    pub fn live_refusals(&mut self, time_ns: i64) -> (u64, u64) {
        let Some(live) = self.live.as_mut() else {
            return (0, 0);
        };
        let now_ms = time_ns.div_euclid(1_000_000);
        let age_ms = self.max_age_s.saturating_mul(1000);
        let old = |&(at, _): &(i64, u64)| now_ms.saturating_sub(at) > age_ms;
        while live.refused.front().is_some_and(old) {
            live.refused.pop_front();
        }
        let counting = live
            .refused
            .iter()
            .fold(0, |sum: u64, r| sum.saturating_add(r.1));
        (live.refused_total, counting)
    }

    /// Takes the reports of one file, received at the cutoff at `received_ms`. Returns how many are
    /// refused: a second value for a station and time that no correction explains, a station with no
    /// position, or one past [`MAX_STATIONS`].
    pub fn admit(&mut self, reports: &[MetarObs], received_ms: i64) -> u64 {
        self.go_live();
        let (mut refused, mut changed) = (0u64, false);
        for report in reports {
            let held = self.index.ids.get(&report.station);
            let at = match held.and_then(|&i| usize::try_from(i).ok()) {
                Some(i) => Some(i),
                None => self.add_station(report),
            };
            match at.and_then(|i| self.take(i, report, received_ms)) {
                Some(taken) => changed |= taken,
                None => refused = refused.saturating_add(1),
            }
        }
        if changed {
            let at = received_ms.saturating_add(999).div_euclid(1000);
            if let Some(live) = self.live.as_mut() {
                live.changed_s = Some(at);
            }
            // A lookup made before this cutoff may now answer otherwise.
            self.cache = BucketCache::with_limit(self.cache.limit);
            self.low_cache = BucketCache::with_limit(self.low_cache.limit);
        }
        self.stats.stations = self.stations.len() as u64;
        refused
    }

    fn add_station(&mut self, report: &MetarObs) -> Option<usize> {
        if report.lat_e5 == NO_POSITION || self.stations.len() >= MAX_STATIONS {
            return None;
        }
        let (lat, lon) = (
            f64::from(report.lat_e5) / 1e5,
            f64::from(report.lon_e5) / 1e5,
        );
        let at = self.stations.len();
        let station = Station {
            id: report.station,
            lat,
            lon,
            obs: Vec::new(),
            elev_ft: f64::NAN,
            temp_c: Vec::new(),
            receipt_ms: Vec::new(),
        };
        self.index.add(&station, u32::try_from(at).ok()?);
        self.stations.push(station);
        Some(at)
    }

    /// Puts one report in the station `i`: whether what a lookup may find has changed, or `None`
    /// when the report is refused.
    fn take(&mut self, i: usize, report: &MetarObs, received_ms: i64) -> Option<bool> {
        let live = self.live.as_mut()?;
        let s = self.stations.get_mut(i)?;
        if s.elev_ft.is_nan() && report.elev_m != NONE_I16 {
            s.elev_ft = f64::from(report.elev_m) / FT_M;
        }
        let temp = if report.temp_dc == NONE_I16 {
            f64::NAN
        } else {
            f64::from(report.temp_dc) / 10.0
        };
        let key = (s.id, report.obs_s);
        match s.obs.binary_search_by_key(&report.obs_s, |&(o, _)| o) {
            Ok(k) => {
                let (held, held_temp) = (s.obs.get_mut(k)?, s.temp_c.get_mut(k)?);
                let same = held.1 == report.hpa && oa_math::cmp_canon_f64(*held_temp, temp).is_eq();
                if same || (live.corrected.contains(&key) && !report.corrected) {
                    return Some(false);
                }
                if !report.corrected {
                    return None;
                }
                (held.1, *held_temp) = (report.hpa, temp);
                *s.receipt_ms.get_mut(k)? = received_ms;
                live.corrected.insert(key);
            }
            Err(k) => {
                s.obs.insert(k, (report.obs_s, report.hpa));
                s.temp_c.insert(k, temp);
                s.receipt_ms.insert(k, received_ms);
                if report.corrected {
                    live.corrected.insert(key);
                }
                let newest = s.obs.last().map_or(report.obs_s, |&(o, _)| o);
                let old = s
                    .obs
                    .partition_point(|&(o, _)| o < newest - FALLBACK_AGE_S - BUCKET_S);
                let drop = old.max(s.obs.len().saturating_sub(MAX_OBSERVATIONS));
                for (o, _) in s.obs.drain(..drop) {
                    live.corrected.remove(&(s.id, o));
                }
                s.temp_c.drain(..drop);
                s.receipt_ms.drain(..drop);
            }
        }
        Some(true)
    }

    /// Appends what reports taken during the session have made of the stations: nothing but a `false`
    /// in a session that takes none, whose stations are those of its files.
    pub(crate) fn live_encode(&self, enc: &mut Enc) {
        enc.bool(self.live.is_some());
        let Some(live) = &self.live else {
            return;
        };
        enc.bool(live.changed_s.is_some());
        enc.i64(live.changed_s.unwrap_or(0));
        enc.u8(live.trouble);
        enc.u64(self.stats.metar_refused);
        enc.u64(self.stats.altim_disagree);
        enc.u64(live.refused_total);
        enc.usize(live.refused.len());
        for &(at, count) in &live.refused {
            enc.i64(at);
            enc.u64(count);
        }
        enc.usize(self.stations.len());
        for s in &self.stations {
            enc.u32(s.id);
            enc.f64(s.lat);
            enc.f64(s.lon);
            enc.f64(s.elev_ft);
            enc.usize(s.obs.len());
            for ((&(o, hpa), &temp), &receipt) in s.obs.iter().zip(&s.temp_c).zip(&s.receipt_ms) {
                enc.i64(o);
                enc.f64(hpa);
                enc.f64(temp);
                enc.i64(receipt);
                enc.bool(live.corrected.contains(&(s.id, o)));
            }
        }
    }

    /// Reads what [`Qnh::live_encode`] wrote into a set made from the same files.
    pub(crate) fn live_decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        if !dec.bool()? {
            return Ok(());
        }
        let mut live = Live::default();
        let changed = dec.bool()?;
        let at = dec.i64()?;
        live.changed_s = changed.then_some(at);
        live.trouble = dec.u8()?;
        self.stats.metar_refused = dec.u64()?;
        self.stats.altim_disagree = dec.u64()?;
        live.refused_total = dec.u64()?;
        for _ in 0..dec.len(1 << 20, "altimeter refusals")? {
            live.refused.push_back((dec.i64()?, dec.u64()?));
        }
        let count = dec.len(MAX_STATIONS, "altimeter stations")?;
        let mut stations = Vec::with_capacity(count);
        for _ in 0..count {
            let mut s = Station {
                id: dec.u32()?,
                lat: dec.f64()?,
                lon: dec.f64()?,
                elev_ft: dec.f64()?,
                obs: Vec::new(),
                temp_c: Vec::new(),
                receipt_ms: Vec::new(),
            };
            // A station of the start files may hold more than one taken live is held to.
            for _ in 0..dec.len(1 << 16, "altimeter observations")? {
                let o = dec.i64()?;
                s.obs.push((o, dec.f64()?));
                s.temp_c.push(dec.f64()?);
                s.receipt_ms.push(dec.i64()?);
                if dec.bool()? {
                    live.corrected.insert((s.id, o));
                }
            }
            stations.push(s);
        }
        self.stats.stations = stations.len() as u64;
        self.stations = stations;
        self.live = Some(Box::new(live));
        self.reindex();
        self.cache = BucketCache::with_limit(self.cache.limit);
        self.low_cache = BucketCache::with_limit(self.low_cache.limit);
        Ok(())
    }
}
