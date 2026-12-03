use std::io;
use std::process::{Command, Output};
use std::thread::sleep;
use std::time::Duration;

/// Runs a command, retrying while the executable is still busy.
///
/// A test that copies a built binary holds a write handle until the copy
/// ends, and a concurrent fork in another test thread inherits that handle
/// until its exec, so a run of the copy can fail with ETXTBSY. Retrying on
/// `ExecutableFileBusy` is the standard answer; any other result returns at once.
pub trait RunCopiedBinary {
    fn output_retrying(&mut self) -> io::Result<Output>;
}

impl RunCopiedBinary for Command {
    fn output_retrying(&mut self) -> io::Result<Output> {
        let mut attempts = 0;
        loop {
            match self.output() {
                Err(error)
                    if error.kind() == io::ErrorKind::ExecutableFileBusy && attempts < 200 =>
                {
                    attempts += 1;
                    sleep(Duration::from_millis(10));
                }
                other => return other,
            }
        }
    }
}

/// The historic default run profile (32 tracks, 32 flights, 256 events per receipt), for the
/// tests that assert a capacity edge or compare against output recorded on that default.
#[allow(dead_code)]
pub fn small_edge_profile() -> oa_regional_session::RegionalRunProfile {
    oa_regional_session::RegionalRunProfile {
        surveillance: oa_regional_session::surveillance::DEFAULT_SURVEILLANCE_PROFILE,
        max_flights: oa_regional_session::flight::MAX_DRIVER_FLIGHTS,
        max_route_revisions: oa_regional_session::route::MAX_ROUTE_REVISIONS,
        reclaim_current_route_by_key: false,
        max_flight_log_entries: oa_regional_session::flight::MAX_DRIVER_LOG_ENTRIES,
        max_total_events: oa_regional_session::session::MAX_SESSION_EVENTS,
        max_events_per_receipt: oa_regional_session::session::MAX_EVENTS_PER_RECEIPT,
        prefault_at_start: false,
    }
}
