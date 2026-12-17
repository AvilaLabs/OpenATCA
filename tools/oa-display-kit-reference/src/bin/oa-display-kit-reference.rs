//! The conformance kit run against the reference display: `oa-display-kit-reference [--scenarios DIR]`.
//! Exits non-zero when a check fails.

use oa_display_kit::{main_with, ExitCode};
use oa_display_kit_reference::ReferenceDisplay;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match ReferenceDisplay::new() {
        Ok(mut display) => main_with(&mut display, &args),
        Err(e) => {
            eprintln!("the reference display did not start: {e}");
            ExitCode::from(2)
        }
    }
}
