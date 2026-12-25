//! What the session tells of a hold as its aircraft nears the fix: the time to the fix in `HOLDS`,
//! and on the strip the EFC or altitude not entered (OA-FLT-087).
//!
//! JO 7110.65BB, Change 3, paragraph 4-6-1: "When delay is expected, issue items in subparagraphs a
//! and b at least 5 minutes before the aircraft is estimated to reach the clearance limit." The
//! session knows what was entered and not what was said, so it states only what is not entered.

use crate::hold_fix_time::FixTime;
use oa_hold::{Efc, FixId, Hold};

mod state;
pub(crate) use state::{hold_watch_decode, hold_watch_encode};

/// The 5 minutes of JO 7110.65BB, paragraph 4-6-1.
const NEAR_NS: i64 = 300_000_000_000;
const MINUTE_NS: i64 = 60_000_000_000;

/// One hold as the last cutoff left it.
#[derive(Clone, Copy, Debug)]
struct Watched {
    handle: u64,
    fix: FixId,
    /// The time of the last cutoff.
    time: FixTime,
    /// The newest time that was known, in milliseconds.
    known_ms: Option<i64>,
    /// The strip tells of this hold, since the cutoff of this place in the order they began in; 0
    /// when it does not.
    told: u64,
    /// The aircraft has reached the fix.
    reached: bool,
}

/// What the session keeps of its holds from cutoff to cutoff.
#[derive(Clone, Debug, Default)]
pub(crate) struct HoldWatch {
    /// Ascending by number, one for each hold there was at the last cutoff.
    rows: Vec<Watched>,
    /// How many times the strip began to tell of a hold.
    begun: u64,
}

/// What of `hold` is not entered, in the strip's words; `None` when nothing is missing.
fn not_entered(hold: &Hold) -> Option<&'static str> {
    match (hold.record.efc, hold.record.altitude_ft) {
        (Efc::NotStated, None) => Some("NO EFC OR ALT ENTERED"),
        (Efc::NotStated, Some(_)) => Some("NO EFC ENTERED"),
        (Efc::At(_), None) => Some("NO ALT ENTERED"),
        (Efc::At(_), Some(_)) => None,
    }
}

impl Watched {
    fn new(handle: u64, fix: FixId) -> Self {
        Self {
            handle,
            fix,
            time: FixTime::Unknown("NO TRACK"),
            known_ms: None,
            told: 0,
            reached: false,
        }
    }

    /// Whether the newest time known is inside the 5 minutes at `now_ns`, or none ever was known.
    fn near(&self, now_ns: i64) -> bool {
        self.known_ms
            .is_none_or(|ms| ms.saturating_mul(1_000_000).saturating_sub(now_ns) <= NEAR_NS)
    }

    fn take(&mut self, now_ns: i64, time: FixTime) {
        match time {
            FixTime::Along(ms) | FixTime::NotBefore(ms) => self.known_ms = Some(ms),
            FixTime::AtFix => self.reached = true,
            // A fix passed is one the aircraft was near. One behind it from the first is not known
            // to have been reached.
            FixTime::NotAhead => {
                self.reached |= self.known_ms.is_some() && self.near(now_ns);
            }
            FixTime::Unknown(_) => {}
        }
        self.time = time;
    }
}

/// The time to the fix at `now_ns`, in whole minutes begun, or why there is none.
fn time_text(time: FixTime, now_ns: i64) -> String {
    let minutes = |ms: i64| {
        let ahead = ms.saturating_mul(1_000_000).saturating_sub(now_ns);
        match ahead.max(0) / MINUTE_NS {
            whole @ 0..=999 => format!("{whole}M"),
            _ => "OVER 999M".to_owned(),
        }
    };
    match time {
        FixTime::Along(ms) => format!("IN {}", minutes(ms)),
        FixTime::NotBefore(ms) => format!("NOT BEFORE {}", minutes(ms)),
        FixTime::AtFix => "REACHED".into(),
        FixTime::NotAhead | FixTime::Unknown(_) => "TIME NOT KNOWN".into(),
    }
}

impl HoldWatch {
    /// Takes the times of a cutoff, each with the number of its hold. `holds` are all there are.
    /// Both ascend by number. A hold with no time has no track.
    pub(crate) fn cutoff(&mut self, now_ns: i64, holds: &[(u64, Hold)], times: &[(u64, FixTime)]) {
        let live = |handle| holds.binary_search_by_key(&handle, |hold| hold.0).ok();
        self.rows.retain(|row| live(row.handle).is_some());
        for (handle, hold) in holds {
            let fix = hold.record.fix;
            let at = match self.rows.binary_search_by_key(handle, |row| row.handle) {
                Ok(at) => at,
                Err(at) => {
                    self.rows.insert(at, Watched::new(*handle, fix));
                    at
                }
            };
            let Some(row) = self.rows.get_mut(at) else {
                continue;
            };
            if row.fix != fix {
                *row = Watched::new(*handle, fix);
            }
            let time = times.binary_search_by_key(handle, |time| time.0).ok();
            let time = time.and_then(|at| times.get(at));
            row.take(now_ns, time.map_or(FixTime::Unknown("NO TRACK"), |t| t.1));
            // Told from the 5 minutes on, and then until the item is entered or the fix is reached,
            // wherever the estimate goes.
            if row.reached || not_entered(hold).is_none() {
                row.told = 0;
            } else if row.told == 0 && row.near(now_ns) {
                self.begun = self.begun.saturating_add(1);
                row.told = self.begun;
            }
        }
    }

    /// Whether the strip has told of any hold.
    pub(crate) const fn has_told(&self) -> bool {
        self.begun > 0
    }

    /// What `HOLDS` says of the time to the fix of hold `handle`.
    pub(crate) fn line(&self, handle: u64, now_ns: i64) -> String {
        let at = self.rows.binary_search_by_key(&handle, |row| row.handle);
        match at.ok().and_then(|at| self.rows.get(at)) {
            None => "FIX TIME AT NEXT FRAME".into(),
            Some(row) if row.reached => "FIX REACHED".into(),
            Some(row) => {
                let text = time_text(row.time, now_ns);
                match row.time {
                    FixTime::Unknown(why) => format!("FIX {text}: {why}"),
                    FixTime::NotAhead => format!("FIX {text}: BEHIND"),
                    _ => format!("FIX {text}"),
                }
            }
        }
    }

    /// What the strip says: the hold it has told of longest, by name, and how many others. `name` and
    /// `hold` answer for a hold's number.
    pub(crate) fn notice(
        &self,
        now_ns: i64,
        name: impl Fn(u64) -> String,
        hold: impl Fn(u64) -> Option<Hold>,
    ) -> Option<String> {
        let told = self.rows.iter().filter(|row| row.told > 0);
        let others = told.clone().count().saturating_sub(1);
        let first = told.min_by_key(|row| row.told)?;
        let missing = not_entered(&hold(first.handle)?)?;
        let mut text = format!(
            "{} {} {}: {missing}",
            name(first.handle),
            crate::holds::fix_text(&first.fix),
            time_text(first.time, now_ns),
        );
        if others > 0 {
            text.push_str(&format!(" +{others} IN HOLDS"));
        }
        Some(text)
    }
}

#[cfg(test)]
#[path = "hold_watch_tests.rs"]
mod tests;
