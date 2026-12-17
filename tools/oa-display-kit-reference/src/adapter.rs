//! The reference display as a display under test: it reads the frame as bytes, draws it with the
//! reference display's drawing, and answers with the report it builds from what it placed.

use oa_display_interface as dif;
use oa_display_kit::{DisplayUnderTest, Reply};
use oa_reference_display::report::ReportId;
use oa_regional_session::runtime::{regional_draw_and_report, RegionalRuntime};
use oa_regional_session::scale_load::LoadVariant;
use oa_regional_session::scale_run::{centre_for, new_runtime, profile_for};
use std::time::Instant;

/// The position the reference display reports itself as.
const POSITION: u32 = 1;

/// The reference display on the scenes of the kit: a drawn runtime of the synthetic adaptation,
/// the scope of the dense terminal cluster.
pub struct ReferenceDisplay {
    runtime: RegionalRuntime,
    /// The display's own number of its last report.
    report_seq: u64,
}

impl ReferenceDisplay {
    pub fn new() -> Result<Self, String> {
        let runtime = new_runtime(centre_for(LoadVariant::Dense), profile_for(true), false)?;
        Ok(Self {
            runtime,
            report_seq: 0,
        })
    }

    fn report_of(&mut self, frame: &[u8]) -> Result<Vec<u8>, String> {
        let start = Instant::now();
        let (decoded, info) = dif::decode(frame).map_err(|e| e.reason().to_owned())?;
        self.report_seq += 1;
        let id = ReportId {
            frame_digest: info.digest,
            position: POSITION,
            display_seq: self.report_seq,
            visible_ns: 0,
        };
        let mut report = regional_draw_and_report(&mut self.runtime, &decoded, &id)?;
        // The frame became visible when the draw was done: the engine's time of it and what the
        // draw took.
        let took = i64::try_from(start.elapsed().as_nanos()).unwrap_or(i64::MAX);
        report.visible_ns = decoded.header.engine_time_ns.saturating_add(took);
        let mut bytes = Vec::new();
        dif::encode_report(&report, &mut bytes).map_err(|e| e.reason().to_owned())?;
        Ok(bytes)
    }
}

/// The words the display shows for a frame it refuses.
fn refusal_words(error: dif::DecodeError) -> String {
    if error.is_version_not_supported() {
        "INTERFACE VERSION NOT SUPPORTED".to_owned()
    } else {
        error.reason().to_owned()
    }
}

impl DisplayUnderTest for ReferenceDisplay {
    fn present(&mut self, frame: &[u8]) -> Reply {
        if let Err(error) = dif::decode(frame) {
            return Reply {
                refused: Some(refusal_words(error)),
                ..Reply::default()
            };
        }
        match self.report_of(frame) {
            Ok(report) => Reply {
                report: Some(report),
                ..Reply::default()
            },
            // A frame that reads and cannot be drawn gives no report; the kit names it.
            Err(_) => Reply::default(),
        }
    }

    fn enter(&mut self, entry: &dif::EntryRequest) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        dif::encode_request(entry, &mut bytes).ok()?;
        Some(bytes)
    }
}
