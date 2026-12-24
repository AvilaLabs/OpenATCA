//! Which rules a run judged its traffic under, named in its input log (OA-REG-136).
//!
//! A log holds what a run was given, and a replay judges it again with the present code. Where the
//! code has changed since, the replay can differ from the run through no fault of the log, so the
//! log names the rules by number and the replay says when they are not the present ones. A change
//! of rule that can change a replay takes the next number and a line in [`changes_since`]; the old
//! rule itself is not kept.
//!
//! | number | rules |
//! |---|---|
//! | 0 | what a log that names none was run with |
//! | 1 | conflict alert: the vertical minimum is the largest at either aircraft and the midpoint (OA-CA-008), and an area inhibit hides a pair only when it holds both aircraft and the midpoint, now and at the predicted loss, and an alert it has let go again only after a wait (OA-CA-035) |
//! | 2 | conflict probe: the vertical minimum of a pair is the largest that conflict alert's volumes give either aircraft or the midpoint in a segment of the prediction, and never under 1,000 ft, where it was 1,000 ft everywhere (OA-REG-073) |

use crate::input_log::{Applied, Evidence, LogInput, Outcome};
use crate::input_log_codec::{CodecError, Dec, Enc};
use crate::input_log_file::FileLog;
use crate::runtime::RegionalRuntime;
use oa_ca::probe::PROBE_VERTICAL_FT;
use oa_ca::probe_minima::ProbeMinima;

/// The record kind of [`LogInput::SessionRules`].
pub(crate) const KIND: u8 = 57;

/// The rules of this build.
pub const PRESENT: u16 = 2;

/// What a session knows of its rules: the number its log named, and whether a conflict-alert area
/// inhibit was made, under which the rules before 1 hid other alerts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SessionRules {
    /// 0 until the log names one.
    pub(crate) named: u16,
    pub(crate) area_inhibit: bool,
}

pub(crate) fn encode(enc: &mut Enc, number: u16) -> u8 {
    enc.u16(number);
    KIND
}

/// A number above [`PRESENT`] is of a later program, whose rules this one does not know: refused.
pub(crate) fn decode(dec: &mut Dec<'_>) -> Result<LogInput, CodecError> {
    match dec.u16()? {
        number @ 1..=PRESENT => Ok(LogInput::SessionRules { number }),
        _ => Err(CodecError::BadValue("session rules")),
    }
}

pub(crate) fn apply(runtime: &mut RegionalRuntime, number: u16) -> Applied {
    crate::runtime::regional_set_rules(runtime, number);
    Applied {
        evidence: Evidence::Done(format!("session rules {number}")),
        frame: None,
        outcome: Outcome::None,
    }
}

/// Names the present rules in `log`, if it does not already and they can matter to the session:
/// only a facility's conflict-alert preset gives different minima or admits an inhibit.
pub(crate) fn name_in_log(runtime: &mut RegionalRuntime, log: &mut FileLog) -> Result<(), String> {
    if crate::runtime::regional_rules(runtime).named != PRESENT
        && crate::runtime::regional_ca_config_in_use(runtime).is_some()
    {
        log.apply_strict(runtime, &LogInput::SessionRules { number: PRESENT })?;
    }
    Ok(())
}

/// What a replay says first when its log was run under earlier rules that can have judged this
/// session otherwise, one text for each change; none when they are the present ones or cannot have.
pub(crate) fn changes_since(runtime: &RegionalRuntime) -> [Option<&'static str>; 2] {
    let rules = crate::runtime::regional_rules(runtime);
    let Some(config) = crate::runtime::regional_ca_config_in_use(runtime) else {
        return [None; 2];
    };
    let alert = rules.area_inhibit || oa_ca::vertical_minima_differ(config);
    let probe = ProbeMinima::of(config).widest_ft() > PROBE_VERTICAL_FT;
    [
        (rules.named < 1 && alert).then_some(CONFLICT_RULE_CHANGED),
        (rules.named < 2 && probe).then_some(PROBE_RULE_CHANGED),
    ]
}

pub(crate) const CONFLICT_RULE_CHANGED: &str = "CONFLICT ALERT RULE CHANGED: the log names no \
rules, so its run judged a pair at its midpoint alone, for the vertical minimum and for an area \
inhibit. It is replayed under rules 1: the largest vertical minimum at either aircraft and the \
midpoint (OA-CA-008), and an area inhibit hides a pair only when it holds both aircraft and the \
midpoint, now and at the predicted loss (OA-CA-035). The replay may have alerts the run did not.";

pub(crate) const PROBE_RULE_CHANGED: &str = "CONFLICT PROBE RULE CHANGED: the log names no rules \
or rules 1, so its run probed every pair at 1,000 ft vertically. It is replayed under rules 2: the \
largest vertical minimum that the conflict-alert volumes give either aircraft or the midpoint \
(OA-REG-073). The replay's probe may have conflicts the run's did not, and may \
leave other pairs not evaluated. The evidence holds only how many pairs were not evaluated, so a \
replay can match it and list other conflicts.";

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    // Derivation: a later program's rules are not known here, and 0 is what a log without the record
    // means, so neither is a number a record may hold.
    // REQ: OA-REG-136
    #[test]
    fn a_record_of_other_rules_than_a_build_has_had_is_refused() {
        for (number, taken) in [(0, false), (1, true), (PRESENT, true), (PRESENT + 1, false)] {
            let mut enc = Enc::new();
            assert_eq!(encode(&mut enc, number), KIND);
            assert_eq!(decode(&mut Dec::new(&enc.bytes)).is_ok(), taken, "{number}");
        }
    }
}
