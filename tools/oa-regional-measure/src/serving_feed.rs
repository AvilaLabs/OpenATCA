//! What a served session hears (OA-REG-139): the synthetic load, or a recorded clip from a second of
//! it, with a flight and its handoffs added to the clip. Shell (B1, B3, B7).

use crate::scale_clip::Ticker;
use oa_regional_session::input::{parse_event_line, NormalizedEvent, RouteTexts};
use oa_regional_session::recordings_reader::RecordingSource;
use oa_regional_session::recordings_stream::{stream_normalized_events, StreamInput};
use oa_regional_session::scale_load::{LoadSpec, ScaleLoad};
use oa_regional_session::ReceiptBatch;
use std::path::{Path, PathBuf};

const SECOND_NS: i64 = 1_000_000_000;
/// Ends the reading of a clip when no more of it is wanted; not a failure.
const ENOUGH: &str = "serving feed: no more cutoffs are wanted";
/// The flight rows of the switch drill, by the cutoff each is given at: a plan joined by address with an
/// owner, an offer and its acceptance, and an offer that stands to the end.
const ROWS: [(u32, &str); 6] = [
    (2, "PLAN\tPLAN00000001\t2"),
    (2, "ADDRESS"),
    (2, "OWNER\tSECTOR1"),
    (8, "HO_OFFER\tSECTOR2"),
    (18, "HO_ACCEPT\tSECTOR2"),
    (30, "HO_OFFER\tSECTOR3"),
];

/// Where the cutoffs come from.
#[derive(Clone, Debug)]
pub enum Source {
    /// The synthetic load.
    Load(LoadSpec),
    /// A recorded ADS-B clip from `from_s` seconds after its first cutoff. Past its end the feed goes on
    /// with empty seconds.
    Clip { path: PathBuf, from_s: u32 },
}

/// Who takes the cutoffs.
pub struct Hearer<'a> {
    /// Asked for each cutoff before it is given, and may wait: one it refuses is not given.
    pub wanted: &'a mut dyn FnMut(u32) -> bool,
    /// Takes a cutoff; false ends the feed.
    pub take: &'a mut dyn FnMut(ReceiptBatch) -> bool,
}

/// Gives `hearer` the cutoffs 1 to `last` of `source` in order.
pub fn cutoffs(source: &Source, last: u32, hearer: Hearer<'_>) -> Result<(), String> {
    match source {
        Source::Load(spec) => {
            let load = ScaleLoad::new(*spec);
            for n in 1..=last {
                if (hearer.wanted)(n) && !(hearer.take)(load.batch(n)?) {
                    break;
                }
            }
            Ok(())
        }
        Source::Clip { path, from_s } => Clip {
            skip: *from_s,
            last,
            given: 0,
            receipt_ns: 0,
            address: 0,
            hearer,
        }
        .read(path),
    }
}

/// A clip on its way to a hearer.
struct Clip<'a> {
    /// Cutoffs of the clip still to pass over.
    skip: u32,
    last: u32,
    /// The number of the last cutoff given or refused, and its receipt time.
    given: u32,
    receipt_ns: i64,
    /// The aircraft the flight rows are about: the first one heard.
    address: u32,
    hearer: Hearer<'a>,
}

impl Clip<'_> {
    fn read(mut self, path: &Path) -> Result<(), String> {
        let inputs = [StreamInput {
            source: RecordingSource::Adsb,
            path: path.to_path_buf(),
        }];
        let mut ticker = Ticker::default();
        let read = stream_normalized_events(&inputs, None, *b"ZAU1", |event, _, texts| {
            ticker.push_with_text(event, texts, &mut |ns, events, text| {
                self.cutoff(ns, events, text)
            })
        });
        let ended = read.and_then(|_| {
            ticker.finish(&mut |ns, events, text| self.cutoff(ns, events, text))?;
            while self.given < self.last {
                let next = self.receipt_ns + SECOND_NS;
                self.cutoff(next, Vec::new(), RouteTexts::new())?;
            }
            Ok(())
        });
        match ended {
            Err(why) if !why.contains(ENOUGH) => Err(why),
            _ => Ok(()),
        }
    }

    /// The next cutoff of the clip.
    fn cutoff(
        &mut self,
        receipt_ns: i64,
        mut events: Vec<NormalizedEvent>,
        route_text: RouteTexts,
    ) -> Result<(), String> {
        if self.skip > 0 {
            self.skip -= 1;
            return Ok(());
        }
        if self.given >= self.last {
            return Err(ENOUGH.into());
        }
        self.given += 1;
        self.receipt_ns = receipt_ns;
        if self.address == 0 {
            let mut heard = events.iter().map(|event| event.identity.aircraft_address);
            // One with the marker of no ICAO address does not fit a row.
            self.address = heard.find(|a| (1..1 << 24).contains(a)).unwrap_or(0);
        }
        if !(self.hearer.wanted)(self.given) {
            return Ok(());
        }
        flight_rows(&mut events, self.given, receipt_ns, self.address)?;
        let batch = ReceiptBatch {
            receipt_ns,
            source_clock_regressions: 0,
            events,
            route_text,
        };
        (self.hearer.take)(batch)
            .then_some(())
            .ok_or_else(|| ENOUGH.into())
    }
}

/// Adds the flight rows due at cutoff `n`, about the aircraft at `address`.
fn flight_rows(
    events: &mut Vec<NormalizedEvent>,
    n: u32,
    at: i64,
    address: u32,
) -> Result<(), String> {
    let due = ROWS.iter().filter(|row| row.0 == n);
    for (place, (_, row)) in due.enumerate() {
        let sequence = (u64::from(n) << 20) + 900_000 + place as u64;
        let line = format!(
            "v1\t{at}\t{at}\t{sequence}\tFLIGHT\t{:032X}\t{address:06X}\tZAU1\tFLIGHT\t{row}",
            0xF11_u128
        );
        let event = parse_event_line(&line).map_err(|e| format!("flight row refused: {e:?}"))?;
        events.push(event);
    }
    Ok(())
}
