//! Which rules a run judged its traffic under, named in its input log (OA-REG-136).
//!
//! A log holds what a run was given, and a replay judges it again with the present code. Where the
//! code has changed since, the replay can differ from the run through no fault of the log, so the
//! log names the rules by number and the replay says when they are not the present ones. A change
//! of rule that can change a replay takes the next number and a note in [`changes_since`]; the old
//! rule itself is not kept.
//!
//! | number | rules |
//! |---|---|
//! | none | those before 3: until then only a log on a conflict-alert preset named its rules, and that from 1 on |
//! | 0 | those before 1 |
//! | 1 | conflict alert: the vertical minimum is the largest at either aircraft and the midpoint (OA-CA-008), and an area inhibit hides a pair only when it holds both aircraft and the midpoint, now and at the predicted loss, and an alert it has let go again only after a wait (OA-CA-035) |
//! | 2 | conflict probe: the vertical minimum of a pair is the largest that conflict alert's volumes give either aircraft or the midpoint in a segment of the prediction, and never under 1,000 ft, where it was 1,000 ft everywhere (OA-REG-073) |
//! | 3 | a session goes on from the first cutoff after a gap over 60 s; it refused that cutoff and every later one, unless every feed was declared down (OA-REG-035) |
//! | 4 | a display report is taken whatever its length up to the 1,024 items it can hold, and says what it left out; one of more than 672 was refused unless the engine had made one as long itself (OA-DIF-053) |
//! | 5 | the strip names the aircraft with a special use airspace alert, which it did not (OA-DSP-202) |
//! | 6 | with a position known, the lists have its alerts first within each grade and a full one says how many of them it leaves off; the lists were the same for every position (OA-DSP-203) |
//! | 7 | conflict alert: a pair is also lost by the minima of the place it will be at (OA-CA-070), where it was by those of where it is; and an area inhibit hides a pair with a coasting track only when it also holds the loss predicted with less of the coast allowance (OA-CA-035), where that with all of it was enough |
//! | 8 | the strip tells of a hold with no EFC or altitude entered from 5 minutes before its fix, which it did not (OA-FLT-087) |
//! | 9 | the strip says that the flight table is full and how many flights it did not take, which it did not (OA-REG-146) |
//! | 10 | a report without a callsign leaves the one held, where it dropped it (OA-REG-085); a proposed plan that states a track's address and is not named neither clouds the plan flying at it nor keeps the plan with the track's code off, where it did both (OA-FLT-090); a level bust on a late altitude waits for the feed (OA-FLT-091); and a flight under way has its full block at every center, where only the center `ZAU` gave one (OA-DSP-116); and a session's center is its adaptation's, where it was `ZAU1` (OA-REG-136), which a replay of an earlier log keeps |
//! | 11 | a plan under way quiet for 20 minutes gives way at its address to one heard since, and in a full table one quiet for two hours that nothing holds gives its place to a new plan (OA-FLT-092), which a replay of an earlier log does not do |
//! | 12 | a hold ends with the first airborne report, which its zero speed could refuse, and ends an unconfirmed move only past the move's window; and a velocity the filter's gate dropped makes no speed known (OA-TRK-453, OA-TRK-454) |
//! | 13 | with a sector config, a position is the config's and acts by the sectors it holds, where the actor's fixed name had to be the flight's owner; and a feed unit is named as the config writes it (OA-FLT-094) |
//! | 14 | after a take-over or a restart, a sound the displays may not have had is stated again, diverging or not (OA-REG-139) |
//! | 15 | the velocity published of a coasting track is carried on no further than a report is due, where the forecast carried it on (OA-TRK-493); alerts and evidence are the same |
//! | 16 | a code join is not confirmed where the track says another flight's callsign, or has said none for under 30 s (OA-FLT-093), where its place alone confirmed it |
//! | 17 | a plan's address does not join a track that says another flight's callsign and reports a code the plan has not lately had (OA-FLT-095); and a track message with no plan status starts a flight not held (OA-FLT-096), which no earlier log holds |
//! | 18 | an unconfirmed code join is not offered on the presentation interface where the track says another flight's callsign (OA-FLT-097) |
//! | 19 | after a gap over 3 s a track takes the report's velocity where the update itself moved its speed far from the predicted one and left it far from the report's (OA-TRK-494) |
//! | 20 | a session on a terminal facility's adaptation is that facility's and takes plans of its parent centers (OA-FLT-098), where it was a session of the first parent, which a replay of an earlier log keeps |
//! | 21 | conflict probe: over budget, the pairs are taken by the earliest time at which they can be inside their minimum, and then the closest, where it was the closest alone; a track that conflict alert has coasting or uncertain widens its pairs' vertical minimum by 100 ft, and a pair the conflict alert list shows is listed as open where no loss is predicted (OA-REG-073) |
//! | 22 | a change of an emergency's details after it was passed by voice makes the flight due to be passed again, and in a session with neighbours a unit of its own facility is not another facility (OA-CA-099); an altitude some seconds old counts as moved up by its age where an aircraft not approved for RVSM is held to 2,000 ft (OA-CA-008), which a replay of an earlier log does too |
//! | 23 | a session on an adaptation package starts its scope over the package's own facility (OA-MIG-502), where every session started at one fixed place |
//!
//! The coast rule was in the program before its number: a log that names 4 to 6 can be of a run that had
//! it, and its replay then says a change that is none.

use crate::input_log::{Applied, Evidence, LogInput, Outcome};
use crate::input_log_codec::{CodecError, Dec, Enc};
use crate::input_log_file::FileLog;
use crate::runtime::RegionalRuntime;
use oa_airspace::model::Model;
use oa_ca::probe::PROBE_VERTICAL_FT;
use oa_ca::probe_minima::ProbeMinima;

/// The record kind of [`LogInput::SessionRules`].
pub(crate) const KIND: u8 = 57;

/// The rules of this build.
pub const PRESENT: u16 = VIEW_PLACED;

/// The first rules with the minima of the place ahead and the coast rule of an area inhibit.
pub(crate) const MEETING: u16 = 7;

/// The first rules whose strip has the `SUA` line.
pub(crate) const SUA_LINE: u16 = 5;

/// The first rules whose lists have the position's alerts first.
pub(crate) const OWN_FIRST: u16 = SUA_LINE + 1;

/// The first rules whose strip tells of a hold not entered in full as its aircraft nears the fix.
pub(crate) const HOLD_NEAR_FIX: u16 = 8;

/// The first rules whose strip says that flights are not taken for a full table.
pub(crate) const NOT_TAKEN_TOLD: u16 = HOLD_NEAR_FIX + 1;

/// The one center whose flights the rules before 10 gave a full block.
// facility-allow: a log of rules before 10 replays as it ran
pub(crate) const FULL_BLOCK_CENTRE_BEFORE_10: [u8; 4] = *b"ZAU\0";

/// The first rules that hold a callsign over reports without one and take the plan by address first,
/// and under which a session's center is its adaptation's.
pub(crate) const NAMES_HELD: u16 = NOT_TAKEN_TOLD + 1;

/// The first rules under which a plan quiet far longer than any in use gives way (OA-FLT-092). A
/// log of earlier rules is replayed without the limit, so no notice says that it differs.
pub(crate) const QUIET_PLANS: u16 = NAMES_HELD + 1;

/// The first rules under which a track takes up its place and speed again after a ground hold
/// (OA-TRK-454).
pub(crate) const HOLD_ENDS: u16 = QUIET_PLANS + 1;

/// The first rules under which the positions of a session with a sector config are the config's
/// (OA-FLT-094).
pub(crate) const FACILITY_POSITIONS: u16 = HOLD_ENDS + 1;

/// The first rules under which a sound the displays may not have had is said again after a take-over
/// or a restart (OA-REG-139).
pub(crate) const SAID_AGAIN: u16 = FACILITY_POSITIONS + 1;

/// The first rules under which the velocity published of a coasting track stops where a report is
/// due (OA-TRK-493).
pub(crate) const TURN_HELD: u16 = SAID_AGAIN + 1;

/// The first rules under which the callsign a track says vetoes a code join (OA-FLT-093).
pub(crate) const CODE_NAMES: u16 = TURN_HELD + 1;

/// The first rules under which an address that the session's own evidence shows to be another
/// flight's aircraft does not join (OA-FLT-095).
pub(crate) const OWN_EVIDENCE: u16 = CODE_NAMES + 1;

/// The first rules under which an unconfirmed code join of a track saying another flight's callsign
/// is not offered (OA-FLT-097).
pub(crate) const OFFER_NAMES: u16 = OWN_EVIDENCE + 1;

/// The first rules under which a track takes the report's velocity where a gap's miss of position
/// moved its speed (OA-TRK-494).
pub(crate) const GAP_SPEED: u16 = OFFER_NAMES + 1;

/// The first rules under which a session on a terminal facility's adaptation is that facility's
/// and not its first parent center's (OA-FLT-098).
pub(crate) const TERMINAL_PLANS: u16 = GAP_SPEED + 1;

/// The first rules under which a probe over budget takes the pairs by when they can first be inside
/// their minimum, widens for a coasting track and lists a pair the alert list shows (OA-REG-073).
pub(crate) const PROBE_SOONEST: u16 = TERMINAL_PLANS + 1;

/// The first rules under which an emergency passed by voice is due again when its details change,
/// and the bridge's units of our own facility are inside it (OA-CA-099). A replay of an earlier log
/// keeps the old, so no notice says that it differs.
pub(crate) const EMERGENCY_AGAIN: u16 = PROBE_SOONEST + 1;

/// The first rules under which a session on a package starts its scope over the package's facility
/// (OA-MIG-502).
pub(crate) const VIEW_PLACED: u16 = EMERGENCY_AGAIN + 1;

/// The facility that the offline measurements' own preset and monitor body state.
// facility-allow: the measurements are of one recorded hour of that center
pub(crate) const MEASURED: &str = "ZAU";

/// The center a runtime is built with: that of a session on the synthetic model, and of any session
/// under rules before 10.
// facility-allow: a model of no source, and a log of rules before 10, replay as they ran
pub(crate) const UNNAMED_CENTRE: [u8; 4] = *b"ZAU1";

/// A facility's name as the flight feed writes a center: its letters, then zeros.
pub(crate) fn facility_code(name: &str) -> Result<[u8; 4], String> {
    let refused = || format!("the adaptation names no facility code: {name:?}");
    if name.len() > 4 {
        return Err(refused());
    }
    let mut code = [0u8; 4];
    code.iter_mut()
        .zip(name.bytes())
        .for_each(|(to, from)| *to = from);
    if !crate::input::is_valid_centre_code(&code) || name.contains('\0') {
        return Err(refused());
    }
    Ok(code)
}

/// The center whose plans are a session's own: the facility its adaptation was compiled for, which
/// under `rules` before [`TERMINAL_PLANS`] was a terminal adaptation's first parent. A model
/// compiled from no source is the synthetic one and keeps [`UNNAMED_CENTRE`].
pub(crate) fn session_centre(model: &Model, rules: u16) -> Result<[u8; 4], String> {
    if model.meta.nasr_sha256 == [0; 32] && model.meta.cifp_sha256 == [0; 32] {
        return Ok(UNNAMED_CENTRE);
    }
    if rules < TERMINAL_PLANS {
        return facility_code(&model.meta.artcc);
    }
    facility_code(model.facility())
}

/// What a session knows of its rules: the number its log named, and what it has had that earlier rules
/// judged otherwise.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SessionRules {
    /// 0 until the log names one.
    pub(crate) named: u16,
    /// A conflict-alert area inhibit was made: the rules before 1 hid other alerts under it, and those
    /// before 7 other alerts of coasting tracks.
    pub(crate) area_inhibit: bool,
    /// Two cutoffs in turn were over 60 s apart: the rules before 3 refused the later one.
    pub(crate) long_gap: bool,
    /// A report without a callsign left a held one standing, which the rules before 10 dropped, or a
    /// level bust waited on a late feed, which they told at once. Not part of a state: a state of
    /// earlier rules is refused.
    pub(crate) rules_10_differ: bool,
    /// A coasting track was published with another velocity than its row's, which the rules before
    /// 13 published. Not part of a state, as above.
    pub(crate) coast_held: bool,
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

/// Names the present rules in `log`.
pub(crate) fn name_in_log(runtime: &mut RegionalRuntime, log: &mut FileLog) -> Result<(), String> {
    log.apply_strict(runtime, &LogInput::SessionRules { number: PRESENT })
        .map(|_| ())
}

/// What a live session does before its first cutoff: it takes its adaptation's center, and sets the
/// 3 NM settings, through the log when there is one: the host's,
/// or the default under a minimum below 5 NM, so that every log written under such a minimum
/// states them and a replay can tell a log from before the rule (OA-CA-070).
pub(crate) fn set_session_separation(
    runtime: &mut RegionalRuntime,
    log: Option<&mut FileLog>,
    given: Option<crate::separation_mode::SeparationSettings>,
) -> Result<(), String> {
    crate::runtime::regional_take_centre(runtime)?;
    let Some(settings) = given
        .or_else(|| crate::runtime::regional_separation_unstated(runtime).then(Default::default))
    else {
        return Ok(());
    };
    match log {
        Some(log) => {
            log.apply_strict(runtime, &LogInput::SeparationSettings(settings))?;
        }
        None => crate::runtime::regional_set_separation(runtime, settings),
    }
    Ok(())
}

/// What a replay says first when its log was run under earlier rules that can have judged this
/// session otherwise, one text for each change; none when they are the present ones or cannot have.
pub(crate) fn changes_since(runtime: &RegionalRuntime) -> [Option<&'static str>; 21] {
    let rules = crate::runtime::regional_rules(runtime);
    let gap = (rules.named < 3 && rules.long_gap).then_some(GAP_RULE_CHANGED);
    let long = runtime.display_report_counts().long > 0;
    let report = (rules.named < 4 && long).then_some(REPORT_RULE_CHANGED);
    let (sua, own) = runtime.alerts_sent();
    let sua = (rules.named < SUA_LINE && sua).then_some(SUA_LINE_ADDED);
    let own = (rules.named < OWN_FIRST && own).then_some(OWN_FIRST_CHANGED);
    let told = crate::runtime::regional_hold_told(runtime);
    let hold = (rules.named < HOLD_NEAR_FIX && told).then_some(HOLD_NEAR_FIX_ADDED);
    let full = crate::runtime::regional_flights_not_taken_told(runtime);
    let full = (rules.named < NOT_TAKEN_TOLD && full).then_some(NOT_TAKEN_ADDED);
    let named = rules.rules_10_differ || crate::runtime::regional_join_differs_before_10(runtime);
    let name = (rules.named < NAMES_HELD && named).then_some(NAMES_HELD_CHANGED);
    let tracks = crate::runtime::regional_tracks_differ_before_12(runtime);
    let tracks = (rules.named < HOLD_ENDS && tracks).then_some(HOLD_ENDS_CHANGED);
    // Not for a log that names no rules: the programs that measure and drill write such logs under
    // the present ones.
    let unsaid = rules.named == 0;
    let turn =
        (!unsaid && rules.named < TURN_HELD && rules.coast_held).then_some(TURN_HELD_CHANGED);
    let sectors = crate::runtime::regional_has_sectors(runtime);
    let sectors = (rules.named < FACILITY_POSITIONS && sectors).then_some(POSITIONS_CHANGED);
    let stepped = runtime.frame_numbers_stepped();
    let again = (rules.named < SAID_AGAIN && stepped).then_some(SAID_AGAIN_ADDED);
    let other = crate::runtime::regional_join_differs_before_17(runtime);
    let other = (rules.named < OWN_EVIDENCE && other).then_some(ADDRESS_RULE_CHANGED);
    let vetoed = crate::runtime::regional_code_name_vetoed(runtime);
    let code = (!unsaid && rules.named < CODE_NAMES && vetoed).then_some(CODE_NAMES_CHANGED);
    let withheld = crate::runtime::regional_code_offer_withheld(runtime);
    let offer = (!unsaid && rules.named < OFFER_NAMES && withheld).then_some(OFFER_NAMES_CHANGED);
    // Said for any track updated: which updates followed a gap is in no state.
    let moved = runtime.tracks_updated();
    let gap_speed = (!unsaid && rules.named < GAP_SPEED && moved).then_some(GAP_SPEED_CHANGED);
    // Likewise: which pairs a probe over budget left out is in no state.
    let order = (!unsaid && rules.named < PROBE_SOONEST && moved).then_some(PROBE_ORDER_CHANGED);
    let packaged = crate::runtime::regional_issued_manifest_sha256(runtime).is_some();
    let view = (!unsaid && rules.named < VIEW_PLACED && packaged).then_some(VIEW_PLACED_CHANGED);
    let Some(config) = crate::runtime::regional_ca_config_in_use(runtime) else {
        return [
            None, None, gap, report, sua, own, None, None, hold, full, name, tracks, sectors,
            again, turn, code, other, offer, gap_speed, order, view,
        ];
    };
    let (horizontal, vertical) = oa_ca::minima_differ(config);
    let alert = rules.area_inhibit || vertical;
    let probe = ProbeMinima::of(config).widest_ft() > PROBE_VERTICAL_FT;
    [
        (rules.named < 1 && alert).then_some(CONFLICT_RULE_CHANGED),
        (rules.named < 2 && probe).then_some(PROBE_RULE_CHANGED),
        gap,
        report,
        sua,
        own,
        (rules.named < MEETING && (horizontal || vertical)).then_some(MEETING_RULE_CHANGED),
        (rules.named < MEETING && rules.area_inhibit).then_some(COAST_RULE_CHANGED),
        hold,
        full,
        name,
        tracks,
        sectors,
        again,
        turn,
        code,
        other,
        offer,
        gap_speed,
        order,
        view,
    ]
}

const GAP_SPEED_CHANGED: &str = "TRACK GAP SPEED RULE CHANGED: the log is of rules before 19 and its \
session updated tracks. The replay gives a track the report's velocity where, after a gap over 3 s, \
the miss of position moved its speed by over 40 kt from the predicted one and left it that far from the \
report's (OA-TRK-494). Its tracks and alerts may differ from the run's.";

const PROBE_ORDER_CHANGED: &str = "CONFLICT PROBE RULES CHANGED: the log is of rules before 21. A probe \
over its budget took the pairs closest first; the replay takes them by the earliest time at which they \
can be inside their minimum, widens the vertical minimum for a coasting track as conflict alert does, \
and lists a pair the conflict alert list shows (OA-REG-073). Its probe may list other conflicts and leave \
other pairs out.";

const VIEW_PLACED_CHANGED: &str = "START VIEW RULE CHANGED: the log is of rules before 23, under \
which every session started its scope at one fixed place. The replay starts over its package's own \
facility (OA-MIG-502). Its frames and picture differ from the run's.";

const CODE_NAMES_CHANGED: &str = "CODE JOIN NAME RULE CHANGED: the log is of rules before 16, whose \
run confirmed a flight plan's join by beacon code from the place of the track alone. It is replayed \
under rules 16: a track that says another flight's callsign, or none yet, is not confirmed (OA-FLT-093). The \
replay may lack plans the run drew.";

const OFFER_NAMES_CHANGED: &str = "JOIN OFFER RULE CHANGED: the log is of rules before 18, whose run \
offered on the presentation interface every unconfirmed join of a flight plan by beacon code. It is \
replayed under rules 18: a plan is not offered on a track that says another flight's callsign \
(OA-FLT-097). The replay's interface frames may lack joins the run's had.";

const GAP_RULE_CHANGED: &str = "GAP RULE CHANGED: the log is of rules before 3 and holds two \
cutoffs over 60 s apart. Its run refused the later one and every cutoff after it, unless every feed \
had been declared down. It is replayed under rules 3: the session goes on from the first cutoff after \
the gap, which gives the surveillance feed as lost (OA-REG-035). The replay may have frames the run \
did not.";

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

pub(crate) const REPORT_RULE_CHANGED: &str = "DISPLAY REPORT RULE CHANGED: the log is of rules before 4 \
and holds a display report of more than 672 items. Its run refused such a report unless its engine had \
made one as long itself. It is replayed under rules 4, which refuse no report for its length \
(OA-DIF-053). The replay may count a report the run refused, and may not have the status DISPLAY NOT \
PRESENTING that the run had.";

pub(crate) const SUA_LINE_ADDED: &str =
    "STRIP RULE CHANGED: the log is of rules under which the strip \
had no SUA line, and its session had a special use airspace alert. The replay's strip names the \
aircraft with such an alert (OA-DSP-202), and other names on the row may give way to them. The \
replay's picture may differ from the run's.";

pub(crate) const OWN_FIRST_CHANGED: &str = "ALERT LIST RULE CHANGED: the log is of rules whose lists \
were the same for every position, and its session had a position with alerts of its own. The replay \
lists those first within each grade (OA-DSP-203). Its frames and picture differ from the run's; its \
alerts do not.";

pub(crate) const MEETING_RULE_CHANGED: &str = "CONFLICT ALERT RULE CHANGED: the log names no \
rules, or rules before 7, so its run judged a pair for its whole look-ahead by the minima of where \
its aircraft were. It is replayed under rules 7: by the larger minima of where they will be, too \
(OA-CA-070). The replay may have alerts the run did not, and alerts that begin sooner.";

pub(crate) const COAST_RULE_CHANGED: &str = "AREA INHIBIT RULE CHANGED: the log names no rules, or \
rules before 7, and holds an area inhibit of conflict alert. Its run may have hidden a pair with a \
coasting track for the loss predicted with the whole coast allowance alone. It is replayed under rules \
7: the inhibit must also hold the loss predicted with less of it (OA-CA-035). The replay may show \
alerts the run hid, and hide some for the first time later or show them again.";

pub(crate) const HOLD_NEAR_FIX_ADDED: &str = "STRIP RULE CHANGED: the log is of rules under which the \
strip did not tell of a hold with no EFC or altitude entered as its aircraft neared the fix, and its \
session had one. The replay's strip tells of it (OA-FLT-087). The replay's frames and picture differ \
from the run's from there on.";

pub(crate) const NOT_TAKEN_ADDED: &str = "STRIP RULE CHANGED: the log is of rules under which the \
strip did not say that flights were not taken for a full flight table, and its session had such \
flights. The replay's strip says so (OA-REG-146). The replay's frames and picture differ from the \
run's while it does.";

// facility-allow: tells a replay what an earlier rule did
pub(crate) const NAMES_HELD_CHANGED: &str = "CALLSIGN AND FLIGHT RULE CHANGED: the log is of rules \
before 10, under which a report without a callsign dropped the one held, a proposed plan stated at an \
address clouded the plan flying beside it and kept the plan with the track's code off it, a level bust did \
not wait for a late feed, and only the center ZAU gave a flight a full block. The replay holds the callsign \
(OA-REG-085), lets a proposed plan that is not named do neither (OA-FLT-090), waits (OA-FLT-091) and gives \
the full block at every center (OA-DSP-116). Its blocks, flight data and alerts may differ from the run's.";

pub(crate) const HOLD_ENDS_CHANGED: &str = "TRACK RULE CHANGED: the log is of rules before 12, and its \
session had a ground report or a velocity the filter dropped. The replay takes up a track's place and \
reported speed with the first report after a ground hold, ends an unconfirmed move at a hold only past \
the move's window, and calls no speed known from a dropped velocity (OA-TRK-453, OA-TRK-454). Its \
tracks and alerts may differ from the run's.";

pub(crate) const TURN_HELD_CHANGED: &str = "TRACK SPEED RULE CHANGED: the log is of rules before \
15, and its session published a coasting track. The replay carries a published velocity no further than \
a report of the track is due (OA-TRK-493). Its presentation frames differ from the run's; its alerts do \
not.";

pub(crate) const SAID_AGAIN_ADDED: &str = "SOUND RULE CHANGED: the log is of rules before 14 and \
holds a take-over or a restart. Its run did not say again a sound the displays may not have had. The \
replay states such a sound again (OA-REG-139), so its frames may differ from the run's there.";

pub(crate) const ADDRESS_RULE_CHANGED: &str = "FLIGHT JOIN RULE CHANGED: the log is of rules before \
17 and its session had a plan's address on a track that says another flight's callsign and reports \
another code, or a track that said a plan's callsign in another form. Its run joined the plan in the \
first and did not take the second for the plan's flight. The replay does otherwise (OA-FLT-095), so \
its blocks, flight data and alerts may differ from the run's.";

pub(crate) const POSITIONS_CHANGED: &str = "POSITION RULE CHANGED: the log is of rules before 13 and \
its session had a sector config. Its run took an entry only from a position of the flight's owner's own \
name. The replay takes it from the position that holds the owner's sector, and names a feed unit as the \
config writes it (OA-FLT-094). Its entries, records and marks may differ from the run's.";

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::scale_load::LoadVariant;
    use crate::scale_run::{centre_for, new_runtime, profile_for};

    // Derivation: two cutoffs with no report, `gap` seconds apart. A gap of 60 s was taken under every
    // rule; one of 61 s was refused before 3, by a log of rules 2 and by one that names none.
    // REQ: OA-REG-136, OA-REG-035
    #[test]
    fn a_replay_says_the_gap_rule_changed_only_for_a_log_of_earlier_rules_with_a_long_gap() {
        let new =
            || new_runtime(centre_for(LoadVariant::Conus), profile_for(false), false).unwrap();
        for (number, gap, said) in [
            (None, 61, true),
            (Some(2), 61, true),
            (Some(2), 60, false),
            (Some(PRESENT), 61, false),
        ] {
            let name = format!("oa-gap-rule-{}-{number:?}-{gap}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir(&dir).unwrap();
            let path = dir.join("run.oalog");
            let mut runtime = new();
            let model = crate::runtime::regional_adaptation_sha256(&runtime);
            let mut log = FileLog::create(&path, model).unwrap();
            if let Some(number) = number {
                log.apply_strict(&mut runtime, &LogInput::SessionRules { number })
                    .unwrap();
            }
            for second in [1, 1 + gap] {
                let batch = crate::ReceiptBatch {
                    receipt_ns: second * crate::surveillance::SECOND_NS,
                    source_clock_regressions: 0,
                    events: Vec::new(),
                    route_text: Default::default(),
                };
                let stamp = crate::entry_audit::Stamp::default();
                log.apply_strict(&mut runtime, &LogInput::Step { batch, stamp })
                    .unwrap();
            }
            assert_eq!(log.finish().stop, None);
            let msaw = crate::cli::MsawSource::Disabled;
            let text = crate::cli::replay_runtime_log(new(), &path, &msaw, None).unwrap();
            assert_eq!(text.starts_with(GAP_RULE_CHANGED), said, "{number:?} {gap}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    // Derivation: a log that holds a step of the frame numbers, which a take-over or a restart writes,
    // under rules 13 and under the present ones.
    // REQ: OA-REG-136, OA-REG-139
    #[test]
    fn a_replay_says_the_sound_rule_changed_only_for_an_earlier_log_with_a_takeover() {
        let new =
            || new_runtime(centre_for(LoadVariant::Conus), profile_for(false), false).unwrap();
        for (number, said) in [(FACILITY_POSITIONS, true), (PRESENT, false)] {
            let name = format!("oa-sound-rule-{}-{number}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir(&dir).unwrap();
            let path = dir.join("run.oalog");
            let mut runtime = new();
            let model = crate::runtime::regional_adaptation_sha256(&runtime);
            let mut log = FileLog::create(&path, model).unwrap();
            let class = crate::host_faults::CLASS_FRAME_NUMBER;
            let step = LogInput::HostNotice {
                class,
                value: 1 << 20,
            };
            for input in [LogInput::SessionRules { number }, step] {
                log.apply_strict(&mut runtime, &input).unwrap();
            }
            assert_eq!(log.finish().stop, None);
            let msaw = crate::cli::MsawSource::Disabled;
            let text = crate::cli::replay_runtime_log(new(), &path, &msaw, None).unwrap();
            assert_eq!(text.starts_with(SAID_AGAIN_ADDED), said, "{number}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    // Derivation: before 13 an entry with a sector config was taken only from a position of the
    // owner's own name; a session without one was judged as now.
    // REQ: OA-REG-136, OA-FLT-094
    #[test]
    fn a_replay_says_the_position_rule_changed_only_before_13_with_a_sector_config() {
        for (number, config, said) in [(12, true, true), (13, true, false), (12, false, false)] {
            let mut runtime =
                new_runtime(centre_for(LoadVariant::Conus), profile_for(false), false).unwrap();
            if config {
                let text = b"sector A\nposition P\nassign A P\n";
                let sectors = crate::sectors::parse_config(text).unwrap();
                crate::runtime::regional_enable_sectors(&mut runtime, &sectors).unwrap();
            }
            apply(&mut runtime, number);
            let told = changes_since(&runtime).contains(&Some(POSITIONS_CHANGED));
            assert_eq!(told, said, "{number} {config}");
        }
    }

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

#[cfg(test)]
#[path = "session_centre_tests.rs"]
mod centre_tests;
