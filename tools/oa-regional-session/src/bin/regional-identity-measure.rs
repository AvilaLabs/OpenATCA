#![forbid(unsafe_code)]
//! `regional-identity-measure CLIP` reads a recorded ADS-B hour and prints the first-to-second
//! report gaps, the births per second, the callsign changes, the out-and-back jumps and the shared
//! callsigns (row w2-63). It changes no tracker or frame; the figures size OA-TRK-448 to 451.

use oa_regional_session::identity_measure::{report, Measure};
use oa_regional_session::recordings_reader::RecordingSource;
use oa_regional_session::recordings_stream::{stream_normalized_events, StreamInput};
use std::path::PathBuf;

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(clip), None) = (args.next(), args.next()) else {
        eprintln!("usage: regional-identity-measure CLIP");
        std::process::exit(2);
    };
    let inputs = [StreamInput {
        source: RecordingSource::Adsb,
        path: PathBuf::from(clip),
    }];
    let mut measure = Measure::new();
    // facility-allow: a measurement of one recorded hour of that centre
    let run = stream_normalized_events(&inputs, None, *b"ZAU1", |event, _, _| {
        measure.push(&event);
        Ok(())
    });
    if let Err(text) = run {
        eprintln!("regional-identity-measure: {text}");
        std::process::exit(1);
    }
    print!("{}", report(&measure.finish()));
}
