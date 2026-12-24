//! Simulated radar beside a recorded clip (OA-REG-084, OA-REG-098): the plots that `oa-sensorsim
//! --grid` made of the clip, given to the session's radar fusion, and spells in which the session
//! does not get the ADS-B of some aircraft while the plots go on. Shell (B1, B3, B7).

use crate::input::{EventKind, NormalizedEvent};
use crate::runtime::{regional_attach_radar, regional_offer_radar, RegionalRuntime};
use crate::scale_nuisance::ClipSetup;
use oa_asterix::{decode_stream, encode_block, Block};
use oa_regional_session::radar_fusion::RadarFusionOptions;
use oa_regional_session::radar_input::{parse_sites, RadarRow, RadarSites};
use oa_track::cat048::SessionWindow;
use std::io::Read;
use std::path::Path;

const SECOND_NS: i64 = 1_000_000_000;
/// The widest window the decoder takes, so a time of day is placed on the day nearest the clip's.
const PLACEMENT_WINDOW_NS: i64 = 43_200 * SECOND_NS - 1;

/// What a run puts beside the clip and keeps from the session, as its setup asks.
pub(crate) struct Sources {
    radar: Option<RadarFeed>,
    gaps: Option<AdsbGaps>,
    /// Reports kept from the session by `gaps`.
    hidden: usize,
}

impl Sources {
    pub(crate) fn attach(
        setup: &ClipSetup<'_>,
        runtime: &mut RegionalRuntime,
    ) -> Result<Self, String> {
        let radar = setup.radar.map(|dir| RadarFeed::attach(dir, runtime));
        Ok(Self {
            radar: radar.transpose()?,
            gaps: setup.adsb_gaps,
            hidden: 0,
        })
    }

    /// Before the frame of `now_ns`: takes out of its `events` what the session is not to have, and
    /// gives it the plots up to then.
    pub(crate) fn offer(
        &mut self,
        runtime: &mut RegionalRuntime,
        events: &mut Vec<NormalizedEvent>,
        now_ns: i64,
    ) -> Result<(), String> {
        if let Some(gaps) = self.gaps {
            self.hidden += gaps.hide(events);
        }
        match &mut self.radar {
            Some(radar) => regional_offer_radar(runtime, radar.up_to(now_ns)?),
            None => Ok(()),
        }
    }

    /// The lines of the measurement's report; none for a clip run as it is.
    pub(crate) fn report(&self) -> String {
        let mut out = self.radar.as_ref().map_or(String::new(), RadarFeed::report);
        if self.gaps.is_some() {
            out.push_str(&format!(
                "ADS-B reports kept from the session {}\n",
                self.hidden
            ));
        }
        out
    }
}

/// The plots of every site, given to the session as its clock passes them.
struct RadarFeed {
    /// In receipt order once `placed`; before that each holds its time of day in `receipt_ns`.
    rows: Vec<RadarRow>,
    placed: bool,
    next: usize,
    sites: usize,
    unplaced: usize,
}

impl RadarFeed {
    /// Reads `sites.tsv` and the `.cat048` file of each site in `dir`, and attaches the sites to the
    /// session, which has had no frame yet.
    fn attach(dir: &Path, runtime: &mut RegionalRuntime) -> Result<Self, String> {
        let table = read_file(&dir.join("sites.tsv"))?;
        let sites = parse_sites(&table).map_err(|e| e.to_string())?;
        let digest = oa_sha256::sha256(&table);
        let options = RadarFusionOptions { registration: true };
        regional_attach_radar(runtime, &sites, digest, options)?;
        Self::read(dir, &sites)
    }

    fn read(dir: &Path, sites: &RadarSites) -> Result<Self, String> {
        let mut rows = Vec::new();
        for site in sites.rows() {
            let name = format!("site-{}-{}.cat048", site.sac, site.sic);
            let bytes = read_file(&dir.join(&name))?;
            for block in decode_stream(&bytes).map_err(|e| format!("{name}: {e}"))? {
                // The antenna's north markers ride among the plots and are not for the fusion.
                let Block::Cat048(records) = block else {
                    continue;
                };
                for record in records {
                    let Some(tod) = record.time_of_day else {
                        return Err(format!("{name}: a plot without a time"));
                    };
                    let (sac, sic) = (record.source.sac, record.source.sic);
                    let block = encode_block(&Block::Cat048(vec![record]))
                        .map_err(|e| format!("{name}: {e}"))?;
                    rows.push(RadarRow {
                        receipt_ns: i64::from(tod),
                        sac,
                        sic,
                        block,
                    });
                }
            }
        }
        Ok(Self {
            rows,
            placed: false,
            next: 0,
            sites: sites.rows().len(),
            unplaced: 0,
        })
    }

    /// Puts the plots on the day of `now_ns`, the first frame.
    fn place(&mut self, now_ns: i64) -> Result<(), String> {
        let window = SessionWindow::new(now_ns, PLACEMENT_WINDOW_NS)
            .map_err(|e| format!("the clip's first second: {e:?}"))?;
        let read = self.rows.len();
        self.rows.retain_mut(|row| {
            let at = u32::try_from(row.receipt_ns)
                .ok()
                .and_then(|tod| window.resolve(tod));
            row.receipt_ns = at.unwrap_or(0);
            at.is_some()
        });
        self.unplaced = read - self.rows.len();
        self.rows
            .sort_by_key(|row| (row.receipt_ns, row.sac, row.sic));
        self.placed = true;
        Ok(())
    }

    /// The plots since the last call up to `now_ns`, for the session before its frame of then.
    fn up_to(&mut self, now_ns: i64) -> Result<&[RadarRow], String> {
        if !self.placed {
            self.place(now_ns)?;
        }
        let from = self.next;
        let rest = self.rows.get(from..).unwrap_or(&[]);
        self.next = from + rest.partition_point(|row| row.receipt_ns <= now_ns);
        Ok(self.rows.get(from..self.next).unwrap_or(&[]))
    }

    /// The line of the measurement's report.
    fn report(&self) -> String {
        format!(
            "simulated radar: {} sites, {} plots given to the session, {} without a place in time\n",
            self.sites, self.next, self.unplaced
        )
    }
}

fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    oa_sealed::open(path)
        .and_then(|mut file| file.read_to_end(&mut bytes))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(bytes)
}

/// Spells without ADS-B: of every `every`th aircraft, the first `length_s` seconds of each
/// `period_s`. The aircraft begin theirs at different times.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdsbGaps {
    every: u32,
    length_s: i64,
    period_s: i64,
}

impl AdsbGaps {
    /// Reads `EVERY,LENGTH_S,PERIOD_S`, three whole numbers over zero, the length not over the period.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split(',').map(|part| part.parse::<u32>().ok());
        let (every, length, period) = (parts.next()??, parts.next()??, parts.next()??);
        let fits = every > 0 && length > 0 && length <= period && parts.next().is_none();
        fits.then_some(Self {
            every,
            length_s: i64::from(length),
            period_s: i64::from(period),
        })
    }

    /// Whether the session is kept from the reports of `address` received at `receipt_ns`.
    fn hides(self, address: u32, receipt_ns: i64) -> bool {
        // The addresses of a fleet run in sequence: the product spreads them over the period.
        let start_s = i64::from(address.wrapping_mul(2_654_435_761)) % self.period_s;
        let second = receipt_ns.div_euclid(SECOND_NS);
        address % self.every == 0 && (second + start_s).rem_euclid(self.period_s) < self.length_s
    }

    /// Takes the hidden reports out of `events`, and gives their number.
    fn hide(self, events: &mut Vec<NormalizedEvent>) -> usize {
        let before = events.len();
        events.retain(|event| {
            !matches!(event.kind, EventKind::Position { .. } | EventKind::Ground)
                || !self.hides(event.identity.aircraft_address, event.receipt_ns)
        });
        before - events.len()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    /// 17 November 2026, 23:59:50 UTC.
    const LATE_NS: i64 = 1_794_959_990 * SECOND_NS;

    // Derivation: a time of day counts 1/128 s. Of a clip that begins 10 s before midnight a plot at
    // 5 s after midnight is of the next day, 15 s in, whatever its place in the files.
    // REQ: OA-REG-084
    #[test]
    fn plots_are_given_once_in_the_order_of_their_time() {
        let row = |tod_s: i64, sic| RadarRow {
            receipt_ns: tod_s * 128,
            sac: 1,
            sic,
            block: Vec::new(),
        };
        let mut feed = RadarFeed {
            rows: vec![row(5, 0), row(86_392, 1), row(86_392, 0), row(43_190, 0)],
            placed: false,
            next: 0,
            sites: 2,
            unplaced: 0,
        };
        let mut given = |after_s: i64| -> Vec<(i64, u8)> {
            let rows = feed.up_to(LATE_NS + after_s * SECOND_NS).unwrap();
            rows.iter()
                .map(|r| ((r.receipt_ns - LATE_NS) / SECOND_NS, r.sic))
                .collect()
        };
        assert_eq!(given(0), []);
        assert_eq!(given(2), [(2, 0), (2, 1)]);
        assert_eq!(given(14), []);
        assert_eq!(given(20), [(15, 0)]);
        // Twelve hours from the clip there is no telling the day.
        assert_eq!((feed.next, feed.unplaced), (3, 1));
    }

    // REQ: OA-REG-084
    #[test]
    fn a_gap_hides_its_share_of_the_time_of_its_share_of_the_aircraft() {
        let gaps = AdsbGaps::parse("4,60,300").unwrap();
        for address in 0xA0_0000..0xA0_0040_u32 {
            let hidden = (0..600).filter(|s| gaps.hides(address, s * SECOND_NS));
            let expected = if address % 4 == 0 { 120 } else { 0 };
            assert_eq!(hidden.count(), expected, "{address:x}");
        }
        let always = AdsbGaps::parse("1,5,5").unwrap();
        assert!((0..10).all(|s| always.hides(7, s * SECOND_NS)));
        for bad in ["", "4,60", "0,1,2", "1,0,2", "1,3,2", "1,2,3,4", "1,-2,3"] {
            assert_eq!(AdsbGaps::parse(bad), None, "{bad}");
        }
    }
}
