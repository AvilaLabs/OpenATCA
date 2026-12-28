//! The rules a session judges its traffic under and the center whose plans are its own (OA-REG-136).

use super::{flight, surveillance, RegionalRuntime};
use crate::session_rules::{session_centre, SessionRules, NAMES_HELD, QUIET_PLANS, UNNAMED_CENTRE};

/// The strip's words after the center of a session that holds no plan of it.
const NO_OWN_PLAN: &str = " - CHECK THE FLIGHT FEED - REPORT TO TECHNICIAN";

/// The rules the session's log named, and what of them can have mattered.
pub(crate) fn regional_rules(runtime: &RegionalRuntime) -> SessionRules {
    surveillance::surveillance_rules(&runtime.surveillance)
}

pub(crate) fn regional_set_rules(runtime: &mut RegionalRuntime, number: u16) {
    surveillance::surveillance_set_rules(&mut runtime.surveillance, number);
    // The log of earlier rules was run with no limit on a quiet plan, so its replay has none.
    let quiet_ms = if number < QUIET_PLANS {
        i64::MAX
    } else {
        crate::plan_join::PLAN_QUIET_MS
    };
    runtime.flights.set_quiet_ms(quiet_ms);
    if number >= NAMES_HELD {
        // A name that is no center's was refused when the session began.
        let _ = regional_take_centre(runtime);
    }
}

/// Whether this session refused a plan's address, which the rules before 17 joined.
pub(crate) fn regional_join_differs_before_17(runtime: &RegionalRuntime) -> bool {
    let buffers = runtime.frame_buffers.as_ref();
    buffers.is_some_and(|buffers| buffers.join.differs_before_17())
}

/// Whether the rules before 12 can have made other tracks of this session.
pub(crate) fn regional_tracks_differ_before_12(runtime: &RegionalRuntime) -> bool {
    surveillance::ground_records::tracks_differ_before_12(&runtime.surveillance)
}

impl RegionalRuntime {
    /// A take-over or a restart has stepped the frame numbers.
    pub(crate) fn frame_numbers_stepped(&self) -> bool {
        self.host_faults.number_past() > 0
    }
}

/// What a replay assumes until its log says otherwise: a log that names no rule ran under the old
/// one for its entry records, and with no limit on a quiet plan.
pub(crate) fn regional_assume_old_rules(runtime: &mut RegionalRuntime) {
    super::regional_set_entry_rule(runtime, crate::input_log_audit::EntryRule::Before);
    regional_set_rules(runtime, 0);
}

/// Gives a runtime that was built with no center of its own that of its adaptation.
pub(crate) fn regional_take_centre(runtime: &mut RegionalRuntime) -> Result<(), String> {
    if runtime.centre == UNNAMED_CENTRE {
        runtime.centre = session_centre(&runtime.model.meta)?;
    }
    Ok(())
}

/// The center the session has, or will have once it takes its adaptation's, as text.
pub(crate) fn regional_centre_text(runtime: &RegionalRuntime) -> String {
    let mut centre = runtime.centre;
    if centre == UNNAMED_CENTRE {
        centre = session_centre(&runtime.model.meta).unwrap_or(centre);
    }
    text(&centre)
}

/// Takes the center a state was written with into a runtime new for its run; false for another.
pub(super) fn take_centre_of_state(runtime: &mut RegionalRuntime, centre: [u8; 4]) -> bool {
    let own = centre == runtime.centre
        || (runtime.centre == UNNAMED_CENTRE && session_centre(&runtime.model.meta) == Ok(centre));
    if own {
        runtime.centre = centre;
    }
    own
}

/// Told while plans are held and none is of the session's own center: the feed of another facility,
/// or another facility's adaptation. Only a session that took its adaptation's center says it.
pub(super) fn other_centre_notice(runtime: &RegionalRuntime) -> Option<String> {
    let took = runtime.centre != UNNAMED_CENTRE
        && session_centre(&runtime.model.meta) == Ok(runtime.centre);
    let own =
        |gufi| flight::flight_view_for_gufi_quiet(&runtime.flights, gufi, runtime.centre).is_some();
    let none = took
        && !runtime.known_flights.is_empty()
        && !runtime
            .known_flights
            .iter()
            .any(|known| own(known.key.gufi));
    none.then(|| {
        let centre = text(&runtime.centre);
        format!("NO FLIGHT PLAN OF CENTER {centre}{NO_OWN_PLAN}")
    })
}

fn text(centre: &[u8; 4]) -> String {
    String::from_utf8_lossy(centre)
        .trim_end_matches('\0')
        .to_owned()
}
