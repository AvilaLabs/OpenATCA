//! Class: core (RULESET B1, B7). The position desk of the web demo (OA-DEMO-013): who holds each of the
//! demo's four positions, the relief offer at a position and its briefing. The state, the plans and every
//! word are the product's own (`oa-relief`, which the operated console reads too); this module gives them
//! the demo's four positions and its own roster, and keeps the pages of each briefing. There is no audit
//! chain in the browser, so the number a line ends in counts the demo's own sign-in entries and the line
//! says `ENTRY` where the console says `AUDIT`.

extern crate alloc;
use super::SectorPosition;
use alloc::string::String;
use alloc::vec::Vec;
use oa_relief::core::brief::{build, pages, ReliefFacts};
use oa_relief::core::signin::{
    brief_none_offered, brief_page_missing, cancel_row, plan, receipt_line_as, relief_offer_row,
    ControllerName, ControllerRegistry, Preferences, SignInAction, SignInCommand, SignInRequest,
    SignInSession, ViewNow, BRIEF_NOT_BUILT, NO_BRIEFING,
};
use oa_sha256::core::sha256::sha256;

/// The controllers of the demo. The demo's own names, not a facility's: nobody is signed in under them but the
/// page's visitor.
pub const ROSTER: [&str; 4] = ["ALPHA", "BRAVO", "CHARLIE", "DELTA"];
/// The text the roster's digest is taken over, in the registry file's own form.
const ROSTER_FILE: &[u8] =
    b"controller ALPHA\ncontroller BRAVO\ncontroller CHARLIE\ncontroller DELTA\n";
/// The word a line puts before the entry count, where the console puts `AUDIT`.
pub const ENTRY_WORD: &str = "ENTRY";
/// The width the briefing is paged to: the console's row of 128 bytes less its longest notice.
pub const PAGE_ROW_BYTES: usize = 128 - 26;
/// The scope's view is not a sign-in setting in the demo: no preference is kept or restored.
const NO_VIEW: ViewNow = ViewNow {
    lat_e7: 0,
    lon_e7: 0,
    range_nm: 0.0,
};

/// The name of a roster controller as the console holds it.
pub fn controller(name: &str) -> ControllerName {
    let mut out = [0u8; 8];
    for (slot, byte) in out.iter_mut().zip(name.bytes()) {
        *slot = byte;
    }
    out
}

/// What the desk answers to an entry.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, one per entry.
pub struct Answer {
    /// The line for the response row.
    pub line: String,
    /// The entry was refused and nothing changed.
    pub refused: bool,
}

/// Who holds each of the four positions, and the briefings offered.
#[derive(Clone, Debug)]
// A7.2: cold struct, one per session.
pub struct PositionDesk {
    session: SignInSession,
    pages: [Vec<String>; 4],
    entries: u64,
}

impl PositionDesk {
    /// A desk with `worked` held by the first controller of the roster, so a relief can be offered at once.
    pub fn new(worked: SectorPosition) -> Self {
        let names: Vec<ControllerName> = ROSTER.iter().map(|name| controller(name)).collect();
        let registry = ControllerRegistry::new(sha256(ROSTER_FILE), names);
        let mut session = SignInSession::with_positions(&registry, SectorPosition::ALL.len());
        let first = SignInCommand {
            principal: u64::from(worked.unit()),
            time_ns: 1,
            request: SignInRequest::SignIn {
                controller: controller(ROSTER[0]),
                restore: None,
            },
        };
        if let Ok(planned) = plan(&session, &Preferences::default(), NO_VIEW, false, &first) {
            session.take(&planned);
        }
        Self {
            session,
            pages: [Vec::new(), Vec::new(), Vec::new(), Vec::new()],
            entries: 0,
        }
    }

    /// The controller at each position, unit 1 first.
    pub fn staffing(&self) -> Vec<Option<ControllerName>> {
        (1..=4).map(|unit| self.session.held_by(unit)).collect()
    }

    /// The controller at a unit.
    pub fn held_by(&self, unit: u32) -> Option<ControllerName> {
        self.session.held_by(unit)
    }

    /// The sign-in entries taken so far.
    pub const fn entries(&self) -> u64 {
        self.entries
    }

    /// The status line: that sign-in and relief run, and who is signed in at the position worked or, while a relief
    /// is offered, the relief offered. The other positions' holders and the briefing are what `BRIEF` and the
    /// entries are for. At most 60 characters, so that it ends before the text the entry status keeps to its right.
    pub fn status_text(&self, worked: SectorPosition, now_ns: i64) -> String {
        let mut text = String::from("SIGN-IN AND RELIEF ON - ");
        for position in SectorPosition::ALL {
            if let Some((incoming, _)) = self.session.relief_open(position.unit(), now_ns) {
                text.push_str("RELIEF AT ");
                text.push_str(position.name());
                text.push_str(" TO ");
                text.push_str(&oa_relief::core::signin::holder_name(Some(incoming)));
                text.push_str(" OFFERED");
                return text;
            }
        }
        match self.session.held_by(worked.unit()) {
            Some(name) => text.push_str(&oa_relief::core::signin::holder_name(Some(name))),
            None => text.push_str("NOBODY"),
        }
        text.push_str(" AT ");
        text.push_str(worked.name());
        text
    }

    /// One entry of the product's sign-in grammar at the session time `now_ns`. `facts` is the briefing's
    /// facts when the entry is a relief offer, or why they cannot be had.
    pub fn enter(
        &mut self,
        action: SignInAction,
        now_ns: i64,
        facts: Option<Result<ReliefFacts, String>>,
    ) -> Answer {
        let (kind, unit, request, brief, why) = match action {
            SignInAction::ReliefBrief { unit, page } => {
                return self.page(unit, page, now_ns);
            }
            SignInAction::SignIn { unit, controller } => (
                "SIGNIN",
                unit,
                SignInRequest::SignIn {
                    controller,
                    restore: None,
                },
                None,
                None,
            ),
            SignInAction::SignOut { unit } => ("SIGNOUT", unit, SignInRequest::SignOut, None, None),
            SignInAction::ReliefAccept { unit, controller } => (
                "ACCEPT RELIEF",
                unit,
                SignInRequest::ReliefAccept {
                    incoming: controller,
                    restore: None,
                },
                None,
                None,
            ),
            SignInAction::ReliefCancel { unit } => (
                "CANCEL RELIEF",
                unit,
                SignInRequest::ReliefCancel,
                None,
                None,
            ),
            SignInAction::Relief { unit, controller } => {
                let (sha, brief, why) = match facts {
                    Some(Ok(facts)) => {
                        let brief = build(&facts);
                        (brief.sha256, Some(brief), None)
                    }
                    Some(Err(why)) => (NO_BRIEFING, None, Some(why)),
                    None => (NO_BRIEFING, None, Some(String::from("no briefing facts"))),
                };
                (
                    "RELIEF",
                    unit,
                    SignInRequest::ReliefOffer {
                        incoming: controller,
                        brief_sha256: sha,
                    },
                    brief,
                    why,
                )
            }
        };
        let command = SignInCommand {
            principal: u64::from(unit),
            time_ns: now_ns,
            request,
        };
        let planned = match plan(
            &self.session,
            &Preferences::default(),
            NO_VIEW,
            false,
            &command,
        ) {
            Ok(planned) => planned,
            Err(reason) => {
                let reason = match why {
                    Some(why) if reason == BRIEF_NOT_BUILT => why,
                    _ => reason,
                };
                return Answer {
                    line: alloc::format!("{kind} REFUSED: {reason}"),
                    refused: true,
                };
            }
        };
        self.session.take(&planned);
        self.entries = self.entries.saturating_add(1);
        let receipt = planned.receipt(self.entries);
        let line = match brief {
            Some(brief) => {
                let cut = pages(&brief.lines, PAGE_ROW_BYTES);
                let line = relief_offer_row(unit, &receipt, cut.len(), ENTRY_WORD);
                if let Some(held) = unit
                    .checked_sub(1)
                    .and_then(|at| usize::try_from(at).ok())
                    .and_then(|at| self.pages.get_mut(at))
                {
                    *held = cut;
                }
                line
            }
            None if kind == "CANCEL RELIEF" => cancel_row(unit, &receipt, ENTRY_WORD),
            None => receipt_line_as(unit, kind, &receipt, ENTRY_WORD),
        };
        Answer {
            line,
            refused: false,
        }
    }

    /// `BRIEF unit page`: one page of the briefing of the offer open at the position. A read.
    fn page(&self, unit: u32, page: usize, now_ns: i64) -> Answer {
        let refused = |line: String| Answer {
            line,
            refused: true,
        };
        if self.session.relief_open(unit, now_ns).is_none() {
            return refused(brief_none_offered(unit));
        }
        let pages = unit
            .checked_sub(1)
            .and_then(|at| usize::try_from(at).ok())
            .and_then(|at| self.pages.get(at))
            .map_or(&[][..], Vec::as_slice);
        match page.checked_sub(1).and_then(|at| pages.get(at)) {
            Some(text) => Answer {
                line: text.clone(),
                refused: false,
            },
            None => refused(brief_page_missing(unit, pages.len())),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use oa_relief::core::signin::SignInAction;

    fn n(text: &str) -> ControllerName {
        controller(text)
    }

    fn facts(unit: u32, incoming: &str) -> ReliefFacts {
        ReliefFacts {
            emergencies: Vec::new(),
            as_of_ns: 1_794_949_800_000_000_000,
            unit,
            outgoing: n("ALPHA"),
            incoming: n(incoming),
            staffing: vec![None, None, Some(n("ALPHA")), None],
            labels: vec![
                "LOW NW".into(),
                "LOW SE".into(),
                "HIGH NW".into(),
                "HIGH SE".into(),
            ],
            sectors_held: Some(vec![n("EVAL1")]),
            owned: Vec::new(),
            incoming_handoffs: Vec::new(),
            pointouts: Vec::new(),
            ca_open: 0,
            ca_running: true,
            terrain_open: None,
            terrain_running: false,
            holds: Ok(None),
            feeds: Vec::new(),
            raw_active: false,
            raw_enters: 0,
            raw_exits: 0,
            not_shown: Vec::new(),
        }
    }

    const T0: i64 = 1_794_949_800_000_000_000;
    const SECOND: i64 = 1_000_000_000;

    // Derivation: a controller's name is its bytes, zero filled, as the console holds it.
    // REQ: OA-DEMO-013
    #[test]
    fn a_roster_name_is_the_consoles_eight_zero_filled_bytes() {
        assert_eq!(controller("ALPHA"), *b"ALPHA\0\0\0");
        assert_eq!(controller("CHARLIE"), *b"CHARLIE\0");
        assert_eq!(controller(""), [0; 8]);
        assert_eq!(controller("ABCDEFGHIJ"), *b"ABCDEFGH");
        assert_eq!(ROSTER, ["ALPHA", "BRAVO", "CHARLIE", "DELTA"]);
        assert_eq!(ENTRY_WORD, "ENTRY");
        assert_eq!(PAGE_ROW_BYTES, 102);
    }

    // Derivation: the first controller of the roster holds the position worked, and no other.
    // REQ: OA-DEMO-013
    #[test]
    fn the_position_worked_is_held_by_the_first_controller_and_the_others_are_empty() {
        for position in SectorPosition::ALL {
            let desk = PositionDesk::new(position);
            let want: Vec<Option<ControllerName>> = SectorPosition::ALL
                .iter()
                .map(|p| (*p == position).then(|| n("ALPHA")))
                .collect();
            assert_eq!(desk.staffing(), want, "{position:?}");
            assert_eq!(desk.held_by(position.unit()), Some(n("ALPHA")));
            assert_eq!(desk.entries(), 0);
        }
        assert_eq!(PositionDesk::new(SectorPosition::LowNw).held_by(0), None);
        assert_eq!(PositionDesk::new(SectorPosition::LowNw).held_by(5), None);
        assert_eq!(
            PositionDesk::new(SectorPosition::HighNw).status_text(SectorPosition::HighNw, T0),
            "SIGN-IN AND RELIEF ON - ALPHA AT HIGH NW"
        );
        assert_eq!(
            PositionDesk::new(SectorPosition::HighNw).status_text(SectorPosition::LowSe, T0),
            "SIGN-IN AND RELIEF ON - NOBODY AT LOW SE"
        );
    }

    // Derivation: an entry counts when it is taken and not when it is refused; the status line names the holders
    // and the relief offered while it is open.
    // REQ: OA-DEMO-013
    #[test]
    fn entries_are_counted_when_taken_and_the_status_line_follows_the_holders_and_the_offer() {
        let mut desk = PositionDesk::new(SectorPosition::HighNw);
        let taken = desk.enter(
            SignInAction::SignIn {
                unit: 1,
                controller: n("DELTA"),
            },
            T0,
            None,
        );
        assert_eq!(
            taken,
            Answer {
                line: "SIGNIN UNIT 1 NONE TO DELTA ENTRY 1".into(),
                refused: false
            }
        );
        let refused = desk.enter(SignInAction::SignOut { unit: 2 }, T0, None);
        assert_eq!(
            refused,
            Answer {
                line: "SIGNOUT REFUSED: no controller is signed in at unit 2".into(),
                refused: true
            }
        );
        assert_eq!(desk.entries(), 1);
        let offered = desk.enter(
            SignInAction::Relief {
                unit: 3,
                controller: n("BRAVO"),
            },
            T0,
            Some(Ok(facts(3, "BRAVO"))),
        );
        assert!(!offered.refused, "{}", offered.line);
        assert!(offered
            .line
            .starts_with("RELIEF 3 ALPHA TO BRAVO OFFERED ENTRY 2 | READ: BRIEF 3 1 TO "));
        assert_eq!(desk.entries(), 2);
        assert_eq!(
            desk.status_text(SectorPosition::HighNw, T0 + SECOND),
            "SIGN-IN AND RELIEF ON - RELIEF AT HIGH NW TO BRAVO OFFERED"
        );
        // The offer is in the line for its 300 s and not after.
        assert_eq!(
            desk.status_text(SectorPosition::HighNw, T0 + 300 * SECOND),
            "SIGN-IN AND RELIEF ON - RELIEF AT HIGH NW TO BRAVO OFFERED"
        );
        assert_eq!(
            desk.status_text(SectorPosition::HighNw, T0 + 301 * SECOND),
            "SIGN-IN AND RELIEF ON - ALPHA AT HIGH NW"
        );
        let cancelled = desk.enter(SignInAction::ReliefCancel { unit: 3 }, T0 + SECOND, None);
        assert_eq!(
            cancelled.line,
            "CANCEL RELIEF UNIT 3 OFFER WITHDRAWN ENTRY 3"
        );
        assert_eq!(
            desk.status_text(SectorPosition::HighNw, T0 + SECOND),
            "SIGN-IN AND RELIEF ON - ALPHA AT HIGH NW"
        );
    }

    // Derivation: a briefing is kept at the unit it was offered at, and read only while that offer is open.
    // REQ: OA-DEMO-013
    #[test]
    fn a_briefing_is_read_at_its_own_unit_while_its_offer_is_open() {
        let mut desk = PositionDesk::new(SectorPosition::HighNw);
        let row = desk
            .enter(
                SignInAction::Relief {
                    unit: 3,
                    controller: n("BRAVO"),
                },
                T0,
                Some(Ok(facts(3, "BRAVO"))),
            )
            .line;
        let pages: usize = row
            .split_once("READ: BRIEF 3 1 TO ")
            .unwrap()
            .1
            .split(' ')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        let first = desk.enter(SignInAction::ReliefBrief { unit: 3, page: 1 }, T0, None);
        assert!(!first.refused);
        assert!(
            first.line.starts_with(&format!("BRIEF 1/{pages} L1/")),
            "{}",
            first.line
        );
        assert!(
            first
                .line
                .contains("RELIEF UNIT 3 (HIGH NW) ALPHA TO BRAVO AS OF 2110"),
            "{}",
            first.line
        );
        let last = desk.enter(
            SignInAction::ReliefBrief {
                unit: 3,
                page: pages,
            },
            T0,
            None,
        );
        assert!(
            last.line.starts_with(&format!("BRIEF {pages}/{pages} L")),
            "{}",
            last.line
        );
        let none = |desk: &mut PositionDesk, unit, page| {
            desk.enter(SignInAction::ReliefBrief { unit, page }, T0, None)
        };
        assert_eq!(
            none(&mut desk, 3, pages + 1),
            Answer {
                line: format!("BRIEF REFUSED: the briefing at unit 3 has pages 1 to {pages}; enter BRIEF 3 and one of them"),
                refused: true
            }
        );
        assert_eq!(none(&mut desk, 3, 0).line, format!("BRIEF REFUSED: the briefing at unit 3 has pages 1 to {pages}; enter BRIEF 3 and one of them"));
        for unit in [0, 1, 2, 4, 9] {
            assert_eq!(
                none(&mut desk, unit, 1),
                Answer {
                    line: format!("BRIEF REFUSED: no relief is offered at unit {unit}; enter RELIEF {unit} NAME first"),
                    refused: true
                },
                "{unit}"
            );
        }
        let late = desk.enter(
            SignInAction::ReliefBrief { unit: 3, page: 1 },
            T0 + 301 * SECOND,
            None,
        );
        assert!(late.refused);
    }

    // Derivation: a briefing that could not be built is refused with its reason, once the refusals that do not need
    // it have been made; a relief with no facts is refused too.
    // REQ: OA-DEMO-013
    #[test]
    fn a_briefing_that_cannot_be_built_is_refused_with_why() {
        let mut desk = PositionDesk::new(SectorPosition::LowNw);
        let relief = |controller: &str| SignInAction::Relief {
            unit: 1,
            controller: n(controller),
        };
        assert_eq!(
            desk.enter(
                relief("BRAVO"),
                T0,
                Some(Err("the traffic could not be read".into()))
            ),
            Answer {
                line: "RELIEF REFUSED: the traffic could not be read".into(),
                refused: true
            }
        );
        assert_eq!(
            desk.enter(relief("BRAVO"), T0, None),
            Answer {
                line: "RELIEF REFUSED: no briefing facts".into(),
                refused: true
            }
        );
        // An earlier refusal is the console's own.
        assert_eq!(
            desk.enter(relief("ALPHA"), T0, Some(Err("x".into()))).line,
            "RELIEF REFUSED: ALPHA already holds unit 1"
        );
        assert_eq!(
            desk.enter(relief("ZULU"), T0, Some(Err("x".into()))).line,
            "RELIEF REFUSED: ZULU is not in the controller registry; use a name from the registry"
        );
        assert_eq!(desk.entries(), 0);
        let accepted = desk.enter(relief("BRAVO"), T0, Some(Ok(facts(1, "BRAVO"))));
        assert!(!accepted.refused);
        let accept = desk.enter(
            SignInAction::ReliefAccept {
                unit: 1,
                controller: n("BRAVO"),
            },
            T0 + SECOND,
            None,
        );
        assert_eq!(accept.line, "ACCEPT RELIEF UNIT 1 ALPHA TO BRAVO ENTRY 2");
        assert_eq!(desk.held_by(1), Some(n("BRAVO")));
    }
}
