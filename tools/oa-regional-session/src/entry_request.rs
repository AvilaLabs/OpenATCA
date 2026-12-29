//! The one entry point's reading of a request (shell, row w2-73, OA-DIF-009): a request from any
//! display becomes the session's [`Action`] here, after its claimed position and principal are
//! checked against the sign-in and its values against the rules the console grammar has always
//! held; and the typed text of the reference console becomes a request here, from the [`Action`]
//! the grammar read. [`action_for`] and [`request_for`] are inverse over every action the grammar
//! can make, so one typed entry and the same entry from a display take the same path.
//!
//! The refusal texts are the grammar's own where the grammar has a text for the value, and three
//! of the request's own where it has none (a claim that does not hold, an argument no text can
//! carry).

use crate::ca_console::{ControlEntry, ControlWhat};
use crate::hold_console::{parse_fix, ConsoleFields, HhMm, HoldAction};
use crate::interfacility::neighbour_entry::{parse_neighbour, NeighbourAction};
use crate::liveview::{ViewAction, ViewRequest};
use crate::operator::Action;
use crate::positions::Positions;
use crate::sector_console::{SectorAction, SectorNames};
use crate::sectors::Source;
use crate::sua::{SuaAction, SuaRequest, SuaStatus, MAX_ID};
use crate::track_control::{TrackAction, TrackOp};
use oa_display::console::Numbers;
use oa_display::core::ctl_tools::{Anchor, CtlCommand, CtlKind, MAX_HALO_TENTHS};
use oa_display::interaction::Intent;
use oa_display_interface::request_kind as k;
use oa_display_interface::{Arg, EntryRequest, Text, FLAG_PREVIEW};
use oa_hold::{Leg, Turn};
use oa_relief::signin::SignInAction;
use oa_safety::inhibit::{TrackCase, GROUP_TRACK_CAP};

/// The refusal for a position that is not the one the console acts for.
pub const POSITION_NOT_ACTOR: &str =
    "entry claims a position that is not the actor; enter ACTOR first";
/// The refusal for a controller who is not signed in at the claimed position.
pub const PRINCIPAL_NOT_SIGNED_IN: &str =
    "entry claims a controller who is not signed in at its position; SIGNIN first";
/// The refusal for an entry that states no position where controllers sign in.
pub const NO_CLAIM: &str =
    "entry states no position, and this session needs a controller signed in; SIGNIN, then ACTOR";
/// The refusal for an argument that no grammar text states.
pub const ARGUMENT_OUT_OF_RANGE: &str =
    "entry argument is outside what the entry takes; check the entry";

/// The kinds whose entry says who holds a position, or is the session's own: no claim is checked.
const fn claim_free(kind: u16) -> bool {
    matches!(
        kind,
        k::NEXT
            | k::QUIT
            | k::ACTOR
            | k::SIGN_IN
            | k::SIGN_OUT
            | k::RELIEF
            | k::RELIEF_ACCEPT
            | k::RELIEF_CANCEL
            | k::RELIEF_BRIEF
    )
}

/// The kinds that change nothing but what is shown: open to whoever is at the display, signed in or
/// not. A kind that is not here needs a claim where controllers sign in.
pub(crate) const fn only_shows(kind: u16) -> bool {
    matches!(
        kind,
        k::SELECT
            | k::CTL_LINE
            | k::CTL_HALO
            | k::CTL_SEP
            | k::CTL_TRAIL
            | k::CTL_LOOK
            | k::CTL_CLEAR
            | k::SECTORS_LIST
            | k::SECTORS_PLAN
            | k::HOLD_LIST
            | k::HOLD_STACK
            | k::EMERGENCY_LIST
    )
}

/// Checks the position and principal `request` claims against the sign-in. `actor` is the unit the
/// console acts for, `signin` whether a controller registry was given, and `holder` the controller
/// signed in at a unit. A request with no claim (position 0, no principal) passes without a
/// registry; with one only a request that shows something does.
pub fn check_claim(
    request: &EntryRequest,
    actor: Option<u32>,
    signin: bool,
    holder: impl Fn(u32) -> Option<[u8; 8]>,
) -> Result<(), &'static str> {
    if claim_free(request.kind) {
        return Ok(());
    }
    let principal = request.principal != [0; 8];
    if request.position == 0 {
        return match (principal, signin && !only_shows(request.kind)) {
            (true, _) => Err(PRINCIPAL_NOT_SIGNED_IN),
            (false, true) => Err(NO_CLAIM),
            (false, false) => Ok(()),
        };
    }
    if actor != Some(request.position) {
        return Err(POSITION_NOT_ACTOR);
    }
    match (signin, principal) {
        (false, false) => Ok(()),
        (false, true) => Err(PRINCIPAL_NOT_SIGNED_IN),
        (true, _) if holder(request.position) == Some(request.principal) => Ok(()),
        (true, _) => Err(PRINCIPAL_NOT_SIGNED_IN),
    }
}

/// The request the reference console makes of the typed line `line`: the grammar reads it into an
/// action, which is written as a request claiming `position` and `principal`. The grammar's own
/// refusal is returned as it always was.
pub fn parse_request(
    line: &str,
    display_seq: u64,
    position: u32,
    principal: [u8; 8],
) -> Result<EntryRequest, String> {
    parse_request_for(
        line,
        display_seq,
        (position, principal),
        Positions::default(),
    )
}

/// [`parse_request`] in a session of `positions`, claiming the position and principal of `claim`.
pub(crate) fn parse_request_for(
    line: &str,
    display_seq: u64,
    (position, principal): (u32, [u8; 8]),
    positions: Positions<'_>,
) -> Result<EntryRequest, String> {
    let action = crate::operator::parse_action_for(line, positions)?;
    Ok(request_for(&action, display_seq, position, principal))
}

/// The bytes of the request `action` is, with no claim, read back by the decoder and the value
/// rules to the same action: what the console puts on the input log for the entry. The measuring
/// harness makes its entries the same way.
pub fn checked_request_bytes(action: &Action, display_seq: u64) -> Result<Vec<u8>, String> {
    let request = request_for(action, display_seq, 0, [0; 8]);
    let mut bytes = Vec::new();
    oa_display_interface::encode_request(&request, &mut bytes)
        .map_err(|e| format!("request not encodable: {}", e.reason()))?;
    let back = oa_display_interface::decode_request(&bytes)
        .map_err(|e| format!("request not readable: {}", e.reason()))
        .and_then(|r| action_for(&r))?;
    if back == *action {
        Ok(bytes)
    } else {
        Err("the entry did not read back as the same entry".into())
    }
}

fn text(s: &str) -> Arg {
    Arg::Text(Text::from_str_clipped(s).0)
}

/// The request the action `action` is, claiming `position` and `principal`.
pub fn request_for(
    action: &Action,
    display_seq: u64,
    position: u32,
    principal: [u8; 8],
) -> EntryRequest {
    let mut flags = 0;
    let (kind, args) = match action {
        Action::Next => (k::NEXT, vec![]),
        Action::Select(a) => (k::SELECT, vec![Arg::U32(*a)]),
        Action::Actor(u) => (k::ACTOR, vec![Arg::U32(*u)]),
        Action::Intent(i) => intent_parts(i),
        Action::Preview(i) => {
            flags = FLAG_PREVIEW;
            intent_parts(i)
        }
        Action::Undo => (k::UNDO, vec![]),
        Action::Enter => (k::ENTER, vec![]),
        Action::Ctl(c) => ctl_parts(c),
        Action::CaSuppress(a) => (k::CA_SUPPRESS, vec![Arg::U32(*a)]),
        Action::CaRestore(id) => (k::CA_RESTORE, vec![Arg::U32(*id)]),
        Action::CaControl(e) => control_parts(e),
        Action::Emergency(e) => emergency_parts(e),
        Action::Hold(h) => hold_parts(h),
        Action::Sectors(s) => sector_parts(s),
        Action::SignIn(s) => signin_parts(s),
        Action::View(v) => view_parts(v),
        Action::Sua(s) => (
            k::SUA_SET,
            vec![
                text(&String::from_utf8_lossy(
                    s.request.id.split(|b| *b == 0).next().unwrap_or(&[]),
                )),
                Arg::U8(u8::from(s.request.status == SuaStatus::Inactive)),
            ],
        ),
        Action::Track(t) => track_parts(&t.op),
        Action::Neighbour(entry) => neighbour_parts(entry),
        // A word of the pilot has no form as a display's request: kind 0 is no kind, and the
        // request is refused by name if one is ever made of it.
        Action::Pilot(_) => (0, vec![]),
        Action::Quit => (k::QUIT, vec![]),
        Action::AuditAck => (k::AUDIT_ACK, vec![]),
    };
    EntryRequest {
        display_seq,
        kind,
        flags,
        position,
        principal,
        args,
    }
}

fn track_parts(op: &TrackOp) -> (u16, Vec<Arg>) {
    match *op {
        TrackOp::Start => (k::TRACK_START, vec![]),
        TrackOp::StartAt { lat_e7, lon_e7 } => {
            (k::TRACK_START_AT, vec![Arg::Point { lat_e7, lon_e7 }])
        }
        TrackOp::Drop => (k::TRACK_DROP, vec![]),
        TrackOp::Suspend => (k::TRACK_SUSPEND, vec![]),
        TrackOp::Coast {
            callsign,
            lat_e7,
            lon_e7,
            age_s,
            speed_kt,
        } => (
            k::TRACK_COAST,
            vec![
                Arg::Name(callsign),
                Arg::Point { lat_e7, lon_e7 },
                Arg::U32(age_s),
                Arg::U32(speed_kt),
            ],
        ),
        TrackOp::Free => (k::TRACK_FREE, vec![]),
        TrackOp::Release => (k::DEPARTURE_RELEASE, vec![]),
        TrackOp::Withdraw => (k::DEPARTURE_WITHDRAW, vec![]),
        TrackOp::Tag { callsign, key } => (k::TRACK_TAG, vec![Arg::Name(callsign), Arg::U32(key)]),
        TrackOp::TagAt {
            callsign,
            lat_e7,
            lon_e7,
        } => (
            k::TRACK_TAG_AT,
            vec![Arg::Name(callsign), Arg::Point { lat_e7, lon_e7 }],
        ),
        TrackOp::Hold { delay_min } => (k::DEPARTURE_HOLD, vec![Arg::U32(delay_min)]),
        TrackOp::ReleaseTime { minutes } => (k::DEPARTURE_TIME, vec![Arg::U32(minutes)]),
        TrackOp::Void { minutes } => (k::DEPARTURE_VOID, vec![Arg::U32(minutes)]),
        TrackOp::Area { id, on } => (k::ACQ_AREA, vec![Arg::Name(id), Arg::U8(u8::from(!on))]),
    }
}

fn intent_parts(intent: &Intent) -> (u16, Vec<Arg>) {
    match *intent {
        Intent::SetAssignedAltitude(f) => (k::SET_ASSIGNED, vec![Arg::I32(f)]),
        Intent::ClearAssignedAltitude => (k::CLEAR_ASSIGNED, vec![]),
        Intent::SetInterimAltitude(f) => (k::SET_INTERIM, vec![Arg::I32(f)]),
        Intent::ClearInterimAltitude => (k::CLEAR_INTERIM, vec![]),
        Intent::OfferHandoff(u) => (k::OFFER_HANDOFF, vec![Arg::U32(u)]),
        Intent::AcceptHandoff(u) => (k::ACCEPT_HANDOFF, vec![Arg::U32(u)]),
        Intent::TakeHandoff(u) => (k::TAKE_HANDOFF, vec![Arg::U32(u)]),
        Intent::CancelHandoff(u) => (k::CANCEL_HANDOFF, vec![Arg::U32(u)]),
        Intent::RequestPointOut(u) => (k::REQUEST_POINT_OUT, vec![Arg::U32(u)]),
        Intent::ApprovePointOut(u) => (k::APPROVE_POINT_OUT, vec![Arg::U32(u)]),
        Intent::RefusePointOut(u) => (k::REFUSE_POINT_OUT, vec![Arg::U32(u)]),
        Intent::CancelPointOut(u) => (k::CANCEL_POINT_OUT, vec![Arg::U32(u)]),
        Intent::UndoLast => (k::UNDO_LAST, vec![]),
    }
}

fn anchor_arg(a: &Anchor) -> Arg {
    match *a {
        Anchor::Target(t) => Arg::U32(t),
        Anchor::Point { lat_e7, lon_e7 } => Arg::Point { lat_e7, lon_e7 },
    }
}

fn ctl_parts(command: &CtlCommand) -> (u16, Vec<Arg>) {
    match *command {
        CtlCommand::Line(a, b) => (k::CTL_LINE, vec![anchor_arg(&a), anchor_arg(&b)]),
        CtlCommand::Halo(a, tenths) => {
            (k::CTL_HALO, vec![Arg::U32(a), Arg::U32(u32::from(tenths))])
        }
        CtlCommand::Sep(a, b) => (k::CTL_SEP, vec![Arg::U32(a), Arg::U32(b)]),
        CtlCommand::Trail(n) => (k::CTL_TRAIL, vec![Arg::U8(n)]),
        CtlCommand::Look(name) => (k::CTL_LOOK, vec![Arg::Name(name)]),
        CtlCommand::Clear(kind) => (
            k::CTL_CLEAR,
            vec![Arg::U8(match kind {
                CtlKind::Lines => 0,
                CtlKind::Halos => 1,
                CtlKind::Seps => 2,
                CtlKind::Looks => 3,
                CtlKind::All => 4,
            })],
        ),
    }
}

fn emergency_parts(entry: &EmergencyEntry) -> (u16, Vec<Arg>) {
    match *entry {
        EmergencyEntry::Mark { key } => {
            (k::EMERGENCY_MARK, key.map(Arg::U32).into_iter().collect())
        }
        EmergencyEntry::End {
            id,
            reason,
            reason_len,
        } => {
            let used = reason.get(..usize::from(reason_len)).unwrap_or(&[]);
            (
                k::EMERGENCY_END,
                vec![Arg::U32(id), text(&String::from_utf8_lossy(used))],
            )
        }
        EmergencyEntry::State { id, detail } => match detail {
            Detail::Nature(t) => (k::EMERGENCY_NATURE, vec![Arg::U32(id), text(t.as_str())]),
            Detail::Wishes(t) => (k::EMERGENCY_WISHES, vec![Arg::U32(id), text(t.as_str())]),
            Detail::FuelMinutes(v) => (k::EMERGENCY_FUEL, vec![Arg::U32(id), Arg::U32(v)]),
            Detail::Persons(v) => (k::EMERGENCY_PERSONS, vec![Arg::U32(id), Arg::U32(v)]),
            Detail::Type(t) => (k::EMERGENCY_TYPE, vec![Arg::U32(id), text(t.as_str())]),
        },
        EmergencyEntry::Clear { id, field } => {
            (k::EMERGENCY_CLEAR, vec![Arg::U32(id), text(field.word())])
        }
        EmergencyEntry::Move { id } => (k::EMERGENCY_MOVE, vec![Arg::U32(id)]),
        EmergencyEntry::Checked { ids } => (
            k::EMERGENCY_CHECKED,
            ids.iter()
                .take_while(|id| **id != 0)
                .map(|id| Arg::U32(*id))
                .collect(),
        ),
        EmergencyEntry::Passed { id, callsign } => {
            let mut args = vec![Arg::U32(id)];
            if !crate::emergency_marks::name_text(&callsign).is_empty() {
                args.push(Arg::Name(callsign));
            }
            (k::EMERGENCY_PASSED, args)
        }
        EmergencyEntry::List { page } => (k::EMERGENCY_LIST, vec![Arg::U32(page)]),
        EmergencyEntry::Flight { callsign, plan } => {
            let mut args = vec![Arg::Name(callsign)];
            let number = crate::emergency_marks::name_text(&plan);
            if !number.is_empty() {
                args.push(Arg::Text(Text::from_str_clipped(number).0));
            }
            (k::EMERGENCY_FLIGHT, args)
        }
    }
}

/// The emergency entries (kinds 131 to 143), read as the console reads them.
fn emergency_entry(kind: u16, a: &mut Args<'_>) -> Result<EmergencyEntry, String> {
    if kind == k::EMERGENCY_MARK {
        let key = if a.rest.is_empty() {
            None
        } else {
            // A track's key: an address, or a radar handle above the addresses.
            Some(a.u32().and_then(|key| {
                if key == 0 {
                    Err(ARGUMENT_OUT_OF_RANGE.to_owned())
                } else {
                    Ok(key)
                }
            })?)
        };
        return Ok(EmergencyEntry::Mark { key });
    }
    if kind == k::EMERGENCY_LIST {
        let page = if a.rest.is_empty() { 1 } else { a.u32()? };
        if page == 0 {
            return Err(ARGUMENT_OUT_OF_RANGE.to_owned());
        }
        return Ok(EmergencyEntry::List { page });
    }
    if kind == k::EMERGENCY_FLIGHT {
        let callsign = name_str(&a.name()?);
        let plan = if a.rest.is_empty() {
            Text::EMPTY
        } else {
            a.text()?
        };
        return crate::emergency_console::flight_entry(callsign.as_bytes(), plan.as_bytes());
    }
    let id = a.u32()?;
    let detail = match kind {
        k::EMERGENCY_END => {
            let reason = a.text()?;
            return crate::emergency_console::end_entry(id, reason.as_bytes());
        }
        k::EMERGENCY_NATURE => {
            Detail::Nature(crate::emergency_console::detail_text(a.text()?.as_bytes())?)
        }
        k::EMERGENCY_WISHES => {
            Detail::Wishes(crate::emergency_console::detail_text(a.text()?.as_bytes())?)
        }
        k::EMERGENCY_FUEL => Detail::FuelMinutes(a.u32()?),
        k::EMERGENCY_MOVE => return Ok(EmergencyEntry::Move { id }),
        k::EMERGENCY_CHECKED => {
            let mut ids = vec![id];
            while !a.rest.is_empty() {
                ids.push(a.u32()?);
            }
            return crate::emergency_console::checked_entry(&ids);
        }
        k::EMERGENCY_PASSED => {
            let callsign = if a.rest.is_empty() {
                String::new()
            } else {
                name_str(&a.name()?)
            };
            return crate::emergency_console::passed_entry(id, callsign.as_bytes());
        }
        k::EMERGENCY_TYPE => {
            Detail::Type(crate::emergency_console::type_name(a.text()?.as_bytes())?)
        }
        k::EMERGENCY_CLEAR => {
            let word = a.text()?;
            let field = crate::emergency_marks::DetailField::ALL
                .into_iter()
                .find(|field| field.word() == word.as_str())
                .ok_or_else(|| ARGUMENT_OUT_OF_RANGE.to_owned())?;
            return Ok(EmergencyEntry::Clear { id, field });
        }
        _ => Detail::Persons(a.u32()?),
    };
    Ok(EmergencyEntry::State { id, detail })
}

fn control_parts(entry: &ControlEntry) -> (u16, Vec<Arg>) {
    let mut args = vec![
        Arg::U64(entry.principal),
        Arg::U8(entry.role as u8),
        text(&entry.reason_text()),
    ];
    let kind =
        match entry.what {
            ControlWhat::Group {
                members,
                count,
                seconds,
            } => {
                args.push(Arg::U32(seconds));
                args.extend(
                    members
                        .iter()
                        .take(usize::from(count))
                        .map(|m| Arg::U32(*m)),
                );
                k::CA_GROUP
            }
            ControlWhat::Area {
                alt_low_ft,
                alt_high_ft,
                vertices,
                count,
                seconds,
            } => {
                args.extend([
                    Arg::U32(seconds),
                    Arg::I32(alt_low_ft),
                    Arg::I32(alt_high_ft),
                ]);
                args.extend(vertices.iter().take(usize::from(count)).map(|(lat, lon)| {
                    Arg::Point {
                        lat_e7: *lat,
                        lon_e7: *lon,
                    }
                }));
                k::CA_AREA
            }
            ControlWhat::TerrainVolume { volume } => {
                args.push(Arg::U32(volume));
                k::TERRAIN_VOLUME
            }
            ControlWhat::TerrainAircraft { addr, case } => {
                args.extend([Arg::U32(addr), Arg::U8(case.tag())]);
                k::TERRAIN_AIRCRAFT
            }
            ControlWhat::TerrainAll => k::TERRAIN_ALL,
            ControlWhat::Remove { kind, id } => {
                args.extend([Arg::U8(kind_tag(kind)), Arg::U32(id)]);
                k::CA_REMOVE
            }
            ControlWhat::Emergency { addr, code } => {
                args.extend([Arg::U32(addr), Arg::U32(u32::from(code))]);
                k::EMERGENCY_ACK
            }
        };
    (kind, args)
}

use crate::alert_control::AlertControlKind;
use crate::emergency_console::EmergencyEntry;
use crate::emergency_marks::Detail;

const fn kind_tag(kind: AlertControlKind) -> u8 {
    match kind {
        AlertControlKind::Pair => 0,
        AlertControlKind::Group => 1,
        AlertControlKind::Area => 2,
        AlertControlKind::Terrain => 3,
        AlertControlKind::TerrainAircraft => 4,
        AlertControlKind::TerrainAll => 5,
        AlertControlKind::Emergency => 6,
        AlertControlKind::EmergencyMark => 7,
    }
}

fn kind_from_tag(tag: u8) -> Option<AlertControlKind> {
    Some(match tag {
        0 => AlertControlKind::Pair,
        1 => AlertControlKind::Group,
        2 => AlertControlKind::Area,
        3 => AlertControlKind::Terrain,
        4 => AlertControlKind::TerrainAircraft,
        5 => AlertControlKind::TerrainAll,
        6 => AlertControlKind::Emergency,
        7 => AlertControlKind::EmergencyMark,
        _ => return None,
    })
}

fn hold_fields(f: &ConsoleFields) -> Vec<Arg> {
    let (leg_kind, leg) = match f.leg {
        Leg::TimeS(s) => (0, s),
        Leg::DistanceTenthNm(t) => (1, t),
    };
    vec![
        Arg::Name(f.fix),
        Arg::U32(u32::from(f.course_deg)),
        Arg::U8(u8::from(f.turn == Turn::Left)),
        Arg::U8(leg_kind),
        Arg::U32(u32::from(leg)),
        Arg::U8(u8::from(f.altitude_ft.is_some())),
        Arg::I32(f.altitude_ft.unwrap_or(0)),
        Arg::U8(u8::from(f.efc.is_some())),
        Arg::U8(f.efc.map_or(0, |t| t.hour)),
        Arg::U8(f.efc.map_or(0, |t| t.minute)),
    ]
}

fn hold_parts(hold: &HoldAction) -> (u16, Vec<Arg>) {
    match hold {
        HoldAction::Enter(f) => (k::HOLD_ENTER, hold_fields(f)),
        HoldAction::Amend(f) => (k::HOLD_AMEND, hold_fields(f)),
        HoldAction::Efc(t) => (k::HOLD_EFC, vec![Arg::U8(t.hour), Arg::U8(t.minute)]),
        HoldAction::NoEfc => (k::HOLD_NO_EFC, vec![]),
        HoldAction::Cancel => (k::HOLD_CANCEL, vec![]),
        HoldAction::List => (k::HOLD_LIST, vec![]),
        HoldAction::Stack(fix) => (k::HOLD_STACK, vec![Arg::Name(*fix)]),
    }
}

fn sector_parts(action: &SectorAction) -> (u16, Vec<Arg>) {
    let moved = |kind, sectors: &SectorNames, to: &[u8; 8]| {
        let mut args = vec![Arg::Name(*to)];
        args.extend(sectors.as_slice().iter().map(|s| Arg::Name(*s)));
        (kind, args)
    };
    match action {
        SectorAction::List => (k::SECTORS_LIST, vec![]),
        SectorAction::Undo => (k::SECTORS_UNDO, vec![]),
        SectorAction::Move { sectors, to } => moved(k::SECTORS_MOVE, sectors, to),
        SectorAction::Plan { sectors, to } => moved(k::SECTORS_PLAN, sectors, to),
        SectorAction::Source { sector, to, accept } => {
            let kind = match to {
                Source::OpenAtca => k::SECTORS_CUTOVER,
                Source::Legacy => k::SECTORS_ROLLBACK,
            };
            moved(kind, accept, sector)
        }
    }
}

fn signin_parts(action: &SignInAction) -> (u16, Vec<Arg>) {
    match *action {
        SignInAction::SignIn { unit, controller } => {
            (k::SIGN_IN, vec![Arg::U32(unit), Arg::Name(controller)])
        }
        SignInAction::SignOut { unit } => (k::SIGN_OUT, vec![Arg::U32(unit)]),
        SignInAction::Relief { unit, controller } => {
            (k::RELIEF, vec![Arg::U32(unit), Arg::Name(controller)])
        }
        SignInAction::ReliefAccept { unit, controller } => (
            k::RELIEF_ACCEPT,
            vec![Arg::U32(unit), Arg::Name(controller)],
        ),
        SignInAction::ReliefCancel { unit } => (k::RELIEF_CANCEL, vec![Arg::U32(unit)]),
        SignInAction::ReliefBrief { unit, page } => (
            k::RELIEF_BRIEF,
            vec![
                Arg::U32(unit),
                Arg::U32(u32::try_from(page).unwrap_or(u32::MAX)),
            ],
        ),
    }
}

fn view_parts(action: &ViewAction) -> (u16, Vec<Arg>) {
    match action.request {
        ViewRequest::Range { nm } => (k::VIEW_RANGE, vec![Arg::I32(nm)]),
        ViewRequest::RangeStep { inward } => (k::VIEW_RANGE_STEP, vec![Arg::U8(u8::from(inward))]),
        ViewRequest::Centre { lat_e7, lon_e7 } => {
            (k::VIEW_CENTRE, vec![Arg::Point { lat_e7, lon_e7 }])
        }
        ViewRequest::CentreFix { ident } => (k::VIEW_CENTRE_FIX, vec![Arg::Name(ident)]),
        ViewRequest::CentreBy {
            north_cnm,
            east_cnm,
        } => (
            k::VIEW_CENTRE_BY,
            vec![Arg::I32(north_cnm), Arg::I32(east_cnm)],
        ),
        ViewRequest::Profile {
            pitch_um,
            distance_mm,
        } => (
            k::VIEW_PROFILE,
            vec![
                Arg::U32(u32::from(pitch_um)),
                Arg::U32(u32::from(distance_mm)),
            ],
        ),
    }
}

// ---- request to action ----

/// The arguments of a request, taken in order.
struct Args<'a> {
    rest: &'a [Arg],
}

impl<'a> Args<'a> {
    fn next(&mut self) -> Result<&'a Arg, String> {
        let (first, rest) = self
            .rest
            .split_first()
            .ok_or_else(|| ARGUMENT_OUT_OF_RANGE.to_owned())?;
        self.rest = rest;
        Ok(first)
    }

    fn u8(&mut self) -> Result<u8, String> {
        match self.next()? {
            Arg::U8(v) => Ok(*v),
            _ => Err(ARGUMENT_OUT_OF_RANGE.to_owned()),
        }
    }

    fn u32(&mut self) -> Result<u32, String> {
        match self.next()? {
            Arg::U32(v) => Ok(*v),
            _ => Err(ARGUMENT_OUT_OF_RANGE.to_owned()),
        }
    }

    fn u16(&mut self) -> Result<u16, String> {
        u16::try_from(self.u32()?).map_err(|_| ARGUMENT_OUT_OF_RANGE.to_owned())
    }

    fn i32(&mut self) -> Result<i32, String> {
        match self.next()? {
            Arg::I32(v) => Ok(*v),
            _ => Err(ARGUMENT_OUT_OF_RANGE.to_owned()),
        }
    }

    fn u64(&mut self) -> Result<u64, String> {
        match self.next()? {
            Arg::U64(v) => Ok(*v),
            _ => Err(ARGUMENT_OUT_OF_RANGE.to_owned()),
        }
    }

    fn name(&mut self) -> Result<[u8; 8], String> {
        match self.next()? {
            Arg::Name(v) => Ok(*v),
            _ => Err(ARGUMENT_OUT_OF_RANGE.to_owned()),
        }
    }

    fn text(&mut self) -> Result<Text, String> {
        match self.next()? {
            Arg::Text(v) => Ok(*v),
            _ => Err(ARGUMENT_OUT_OF_RANGE.to_owned()),
        }
    }
}

/// A name argument as the text the grammar's name parsers read.
fn name_str(name: &[u8; 8]) -> String {
    String::from_utf8_lossy(name.split(|b| *b == 0).next().unwrap_or(&[])).into_owned()
}

/// A name argument's address, by the grammar's rule (`oa_display::console::check_address`).
fn address(a: u32, verb: &str) -> Result<u32, String> {
    oa_display::console::check_address(a, verb)
}

fn anchor(a: &Arg) -> Result<Anchor, String> {
    match *a {
        Arg::U32(t) => Ok(Anchor::Target(address(t, "RBL")?)),
        Arg::Point { lat_e7, lon_e7 } => {
            if oa_display::console::point_in_range(lat_e7, lon_e7) {
                Ok(Anchor::Point { lat_e7, lon_e7 })
            } else {
                Err(oa_display::console::RBL_POINT_TEXT.into())
            }
        }
        _ => Err(ARGUMENT_OUT_OF_RANGE.to_owned()),
    }
}

/// The session's action the request is. The kind and arguments have been checked against the
/// schema by the decoder; the values are checked here by the grammar's rules.
pub fn action_for(request: &EntryRequest) -> Result<Action, String> {
    action_within(request, Numbers::LOCAL)
}

/// [`action_for`] in a session of `numbers` positions and sectors.
pub fn action_within(request: &EntryRequest, numbers: Numbers) -> Result<Action, String> {
    let sector = |unit| oa_display::console::check_unit_within(unit, numbers.sectors);
    let mut a = Args {
        rest: &request.args,
    };
    let kind = request.kind;
    if request.flags & FLAG_PREVIEW != 0 {
        let plain = EntryRequest {
            flags: 0,
            ..request.clone()
        };
        return match action_within(&plain, numbers)? {
            Action::Intent(intent) => Ok(Action::Preview(intent)),
            _ => Err("PREVIEW requires an entry to preview".into()),
        };
    }
    Ok(match kind {
        k::NEXT => Action::Next,
        k::SELECT => Action::Select(
            address(a.u32()?, "SELECT")
                .map_err(|_| "SELECT requires a positive full address".to_owned())?,
        ),
        k::ACTOR => Action::Actor(oa_display::console::check_actor(
            a.u32()?,
            numbers.positions,
        )?),
        k::SET_ASSIGNED => Action::Intent(Intent::SetAssignedAltitude(a.i32()?)),
        k::CLEAR_ASSIGNED => Action::Intent(Intent::ClearAssignedAltitude),
        k::SET_INTERIM => Action::Intent(Intent::SetInterimAltitude(a.i32()?)),
        k::CLEAR_INTERIM => Action::Intent(Intent::ClearInterimAltitude),
        k::OFFER_HANDOFF => Action::Intent(Intent::OfferHandoff(sector(a.u32()?)?)),
        k::ACCEPT_HANDOFF => Action::Intent(Intent::AcceptHandoff(sector(a.u32()?)?)),
        k::TAKE_HANDOFF => Action::Intent(Intent::TakeHandoff(sector(a.u32()?)?)),
        k::CANCEL_HANDOFF => Action::Intent(Intent::CancelHandoff(sector(a.u32()?)?)),
        k::REQUEST_POINT_OUT => Action::Intent(Intent::RequestPointOut(sector(a.u32()?)?)),
        k::APPROVE_POINT_OUT => Action::Intent(Intent::ApprovePointOut(sector(a.u32()?)?)),
        k::REFUSE_POINT_OUT => Action::Intent(Intent::RefusePointOut(sector(a.u32()?)?)),
        k::CANCEL_POINT_OUT => Action::Intent(Intent::CancelPointOut(sector(a.u32()?)?)),
        k::UNDO_LAST => Action::Intent(Intent::UndoLast),
        k::UNDO => Action::Undo,
        k::ENTER => Action::Enter,
        k::QUIT => Action::Quit,
        k::AUDIT_ACK => Action::AuditAck,
        k::CTL_LINE => Action::Ctl(CtlCommand::Line(anchor(a.next()?)?, anchor(a.next()?)?)),
        k::CTL_HALO => {
            let target = address(a.u32()?, "HALO")?;
            let tenths = a.u32()?;
            let bad = || format!("HALO radius must be 0.1 to {} NM", MAX_HALO_TENTHS / 10);
            let tenths = u16::try_from(tenths)
                .ok()
                .filter(|t| (1..=MAX_HALO_TENTHS).contains(t))
                .ok_or_else(bad)?;
            Action::Ctl(CtlCommand::Halo(target, tenths))
        }
        k::CTL_SEP => Action::Ctl(CtlCommand::Sep(
            address(a.u32()?, "SEP")?,
            address(a.u32()?, "SEP")?,
        )),
        k::CTL_TRAIL => Action::Ctl(CtlCommand::Trail(a.u8()?)),
        k::CTL_LOOK => {
            let name = a.name()?;
            let used = name.iter().position(|b| *b == 0).unwrap_or(8);
            if used == 0
                || !name
                    .iter()
                    .take(used)
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            {
                return Err("LOOK needs one to eight uppercase letters or digits".into());
            }
            Action::Ctl(CtlCommand::Look(name))
        }
        k::CTL_CLEAR => Action::Ctl(CtlCommand::Clear(match a.u8()? {
            0 => CtlKind::Lines,
            1 => CtlKind::Halos,
            2 => CtlKind::Seps,
            3 => CtlKind::Looks,
            4 => CtlKind::All,
            _ => return Err("CLEAR takes RBL, HALO, SEP, LOOK or ALL".into()),
        })),
        k::CA_SUPPRESS => Action::CaSuppress(
            address(a.u32()?, "CA_SUPPRESS")
                .map_err(|_| "CA_SUPPRESS requires a positive full address".to_owned())?,
        ),
        k::CA_RESTORE => Action::CaRestore(a.u32()?),
        k::CA_GROUP..=k::EMERGENCY_ACK => Action::CaControl(control_entry(kind, &mut a)?),
        k::EMERGENCY_MARK..=k::EMERGENCY_FLIGHT => {
            Action::Emergency(emergency_entry(kind, &mut a)?)
        }
        _ => return console_action(kind, &mut a, numbers.positions),
    })
}

/// The sectors, hold, sign-in, view and special use area entries of [`action_for`].
fn console_action(kind: u16, a: &mut Args<'_>, positions: u32) -> Result<Action, String> {
    let sign_unit =
        |unit, verb: &str| oa_relief::signin::check_unit(unit, verb, positions as usize);
    Ok(match kind {
        k::SECTORS_LIST => Action::Sectors(SectorAction::List),
        k::SECTORS_UNDO => Action::Sectors(SectorAction::Undo),
        k::SECTORS_MOVE | k::SECTORS_PLAN => {
            let to = crate::sectors::parse_name(&name_str(&a.name()?))?;
            let mut sectors = SectorNames::empty();
            if a.rest.is_empty() {
                return Err(ARGUMENT_OUT_OF_RANGE.to_owned());
            }
            while !a.rest.is_empty() {
                sectors.push(crate::sectors::parse_name(&name_str(&a.name()?))?)?;
            }
            Action::Sectors(if kind == k::SECTORS_MOVE {
                SectorAction::Move { sectors, to }
            } else {
                SectorAction::Plan { sectors, to }
            })
        }
        k::SECTORS_CUTOVER | k::SECTORS_ROLLBACK => {
            let sector = crate::sectors::parse_name(&name_str(&a.name()?))?;
            let to = if kind == k::SECTORS_CUTOVER {
                Source::OpenAtca
            } else {
                Source::Legacy
            };
            let mut accept = SectorNames::empty();
            while to == Source::OpenAtca && !a.rest.is_empty() {
                accept.push(crate::sectors::parse_name(&name_str(&a.name()?))?)?;
            }
            Action::Sectors(SectorAction::Source { sector, to, accept })
        }
        k::HOLD_ENTER => Action::Hold(HoldAction::Enter(hold_entry(a)?)),
        k::HOLD_AMEND => Action::Hold(HoldAction::Amend(hold_entry(a)?)),
        k::HOLD_EFC => Action::Hold(HoldAction::Efc(hhmm(a.u8()?, a.u8()?)?)),
        k::HOLD_NO_EFC => Action::Hold(HoldAction::NoEfc),
        k::HOLD_CANCEL => Action::Hold(HoldAction::Cancel),
        k::HOLD_LIST => Action::Hold(HoldAction::List),
        k::HOLD_STACK => Action::Hold(HoldAction::Stack(parse_fix(&name_str(&a.name()?))?)),
        k::SIGN_IN | k::RELIEF | k::RELIEF_ACCEPT => {
            let verb = match kind {
                k::SIGN_IN => "SIGNIN",
                k::RELIEF => "RELIEF",
                _ => "ACCEPT RELIEF",
            };
            // The unit's refusal starts with the word the grammar reads first.
            let unit = sign_unit(a.u32()?, verb.split(' ').next().unwrap_or(verb))?;
            let controller = crate::sectors::parse_name(&name_str(&a.name()?)).map_err(|_| {
                format!("{verb} takes a controller of one to eight capital letters or digits")
            })?;
            Action::SignIn(match kind {
                k::SIGN_IN => SignInAction::SignIn { unit, controller },
                k::RELIEF => SignInAction::Relief { unit, controller },
                _ => SignInAction::ReliefAccept { unit, controller },
            })
        }
        k::SIGN_OUT => Action::SignIn(SignInAction::SignOut {
            unit: sign_unit(a.u32()?, "SIGNOUT")?,
        }),
        k::RELIEF_CANCEL => Action::SignIn(SignInAction::ReliefCancel {
            unit: sign_unit(a.u32()?, "CANCEL")?,
        }),
        k::RELIEF_BRIEF => {
            let unit = sign_unit(a.u32()?, "BRIEF")?;
            let page = a.u32()?;
            let page = usize::try_from(page).map_err(|_| ARGUMENT_OUT_OF_RANGE.to_owned())?;
            Action::SignIn(SignInAction::ReliefBrief {
                unit,
                page: oa_relief::signin::check_page(page)?,
            })
        }
        k::VIEW_RANGE => view("RANGE", ViewRequest::Range { nm: a.i32()? }),
        k::VIEW_RANGE_STEP => view(
            "RANGE",
            ViewRequest::RangeStep {
                inward: match a.u8()? {
                    0 => false,
                    1 => true,
                    _ => return Err(ARGUMENT_OUT_OF_RANGE.to_owned()),
                },
            },
        ),
        k::VIEW_CENTRE => match a.next()? {
            Arg::Point { lat_e7, lon_e7 } => view(
                "CENTRE",
                ViewRequest::Centre {
                    lat_e7: *lat_e7,
                    lon_e7: *lon_e7,
                },
            ),
            _ => return Err(ARGUMENT_OUT_OF_RANGE.to_owned()),
        },
        k::VIEW_CENTRE_FIX => {
            let ident = crate::sectors::parse_name(&name_str(&a.name()?)).map_err(|_| {
                "CENTRE FIX takes a name of one to eight capital letters or digits".to_owned()
            })?;
            view("CENTRE", ViewRequest::CentreFix { ident })
        }
        k::VIEW_CENTRE_BY => view(
            "CENTRE",
            ViewRequest::CentreBy {
                north_cnm: a.i32()?,
                east_cnm: a.i32()?,
            },
        ),
        k::VIEW_PROFILE => {
            let pitch_um = crate::liveview::check_pitch(i64::from(a.u32()?))?;
            let distance_mm = crate::liveview::check_distance(i64::from(a.u32()?))?;
            view(
                "PROFILE",
                ViewRequest::Profile {
                    pitch_um,
                    distance_mm,
                },
            )
        }
        k::SUA_SET => {
            let text = a.text()?;
            let id = crate::sua::parse_id(text.as_str())?;
            debug_assert_eq!(id.len(), MAX_ID);
            let status = crate::sua::status_from_code(a.u8()?)?;
            Action::Sua(SuaAction {
                request: SuaRequest { id, status },
            })
        }
        k::NEIGHBOUR => neighbour_entry(a)?,
        k::TRACK_START..=k::TRACK_FREE
        | k::DEPARTURE_RELEASE
        | k::DEPARTURE_WITHDRAW
        | k::DEPARTURE_HOLD..=k::DEPARTURE_VOID
        | k::TRACK_TAG..=k::TRACK_TAG_AT
        | k::ACQ_AREA => Action::Track(TrackAction {
            op: track_op(kind, a)?,
        }),
        _ => return Err(ARGUMENT_OUT_OF_RANGE.to_owned()),
    })
}

fn neighbour_parts(entry: &NeighbourAction) -> (u16, Vec<Arg>) {
    let name = |text: &[u8]| {
        let mut name = [0; 8];
        for (slot, byte) in name.iter_mut().zip(text) {
            *slot = *byte;
        }
        Arg::Name(name)
    };
    let mut args = vec![name(&entry.peer), name(entry.op.word().as_bytes())];
    args.extend(entry.op.sector().map(|sector| name(&sector)));
    (k::NEIGHBOUR, args)
}

/// An entry to a neighbour, read by the grammar of the typed line.
fn neighbour_entry(a: &mut Args<'_>) -> Result<Action, String> {
    let mut words = vec!["NBR".to_owned()];
    while !a.rest.is_empty() {
        words.push(name_str(&a.name()?));
    }
    let fields: Vec<&str> = words.iter().map(String::as_str).collect();
    parse_neighbour(&fields)
        .unwrap_or_else(|| Err(ARGUMENT_OUT_OF_RANGE.to_owned()))
        .map(Action::Neighbour)
}

/// The track entry of a kind, its values checked by the rules the grammar holds.
fn track_op(kind: u16, a: &mut Args<'_>) -> Result<TrackOp, String> {
    Ok(match kind {
        k::TRACK_START => TrackOp::Start,
        k::TRACK_START_AT => match a.next()? {
            Arg::Point { lat_e7, lon_e7 } => {
                let (lat_e7, lon_e7) = crate::track_control::check_point(*lat_e7, *lon_e7)?;
                TrackOp::StartAt { lat_e7, lon_e7 }
            }
            _ => return Err(ARGUMENT_OUT_OF_RANGE.to_owned()),
        },
        k::TRACK_DROP => TrackOp::Drop,
        k::TRACK_SUSPEND => TrackOp::Suspend,
        k::TRACK_COAST => {
            let callsign = crate::track_control::parse_callsign(&name_str(&a.name()?))?;
            let Arg::Point { lat_e7, lon_e7 } = *a.next()? else {
                return Err(ARGUMENT_OUT_OF_RANGE.to_owned());
            };
            let (lat_e7, lon_e7) = crate::track_control::check_point(lat_e7, lon_e7)?;
            let (age_s, speed_kt) = crate::track_control::check_coast_values(a.u32()?, a.u32()?)?;
            TrackOp::Coast {
                callsign,
                lat_e7,
                lon_e7,
                age_s,
                speed_kt,
            }
        }
        k::TRACK_FREE => TrackOp::Free,
        k::TRACK_TAG => TrackOp::Tag {
            callsign: crate::track_control::parse_callsign(&name_str(&a.name()?))?,
            key: crate::track_control::check_key(a.u32()?)?,
        },
        k::TRACK_TAG_AT => {
            let callsign = crate::track_control::parse_callsign(&name_str(&a.name()?))?;
            let Arg::Point { lat_e7, lon_e7 } = *a.next()? else {
                return Err(ARGUMENT_OUT_OF_RANGE.to_owned());
            };
            let (lat_e7, lon_e7) = crate::track_control::check_point(lat_e7, lon_e7)?;
            TrackOp::TagAt {
                callsign,
                lat_e7,
                lon_e7,
            }
        }
        k::DEPARTURE_RELEASE => TrackOp::Release,
        k::DEPARTURE_WITHDRAW => TrackOp::Withdraw,
        k::DEPARTURE_HOLD => TrackOp::Hold {
            delay_min: crate::track_control::check_minutes(a.u32()?, true)?,
        },
        k::DEPARTURE_TIME => TrackOp::ReleaseTime {
            minutes: crate::track_control::check_minutes(a.u32()?, false)?,
        },
        k::DEPARTURE_VOID => TrackOp::Void {
            minutes: crate::track_control::check_minutes(a.u32()?, false)?,
        },
        _ => {
            let id = crate::track_control::parse_area_id(&name_str(&a.name()?))?;
            let on = crate::track_control::area_state_from_code(a.u8()?)?;
            TrackOp::Area { id, on }
        }
    })
}

fn view(kind: &'static str, request: ViewRequest) -> Action {
    Action::View(ViewAction { request, kind })
}

fn hhmm(hour: u8, minute: u8) -> Result<HhMm, String> {
    crate::hold_console::check_hhmm(hour, minute)
}

fn hold_entry(a: &mut Args<'_>) -> Result<ConsoleFields, String> {
    let fix = parse_fix(&name_str(&a.name()?))?;
    let course_deg = crate::hold_console::check_course(a.u32()?)?;
    let turn = crate::hold_console::turn_from_code(a.u8()?)?;
    let leg_kind = a.u8()?;
    let leg_value = a.u16()?;
    let leg = crate::hold_console::leg_from_code(leg_kind, leg_value)?;
    let has_altitude = a.u8()?;
    let altitude = a.i32()?;
    let has_efc = a.u8()?;
    let (hour, minute) = (a.u8()?, a.u8()?);
    if has_altitude > 1 || has_efc > 1 {
        return Err(ARGUMENT_OUT_OF_RANGE.to_owned());
    }
    Ok(ConsoleFields {
        fix,
        course_deg,
        turn,
        leg,
        altitude_ft: (has_altitude == 1).then_some(altitude),
        efc: if has_efc == 1 {
            Some(hhmm(hour, minute)?)
        } else {
            None
        },
    })
}

fn control_entry(kind: u16, a: &mut Args<'_>) -> Result<ControlEntry, String> {
    let verb: &str = match kind {
        k::CA_GROUP => "CA_GROUP",
        k::CA_AREA => "CA_INHIBIT",
        k::TERRAIN_VOLUME => "TERRAIN_INHIBIT",
        k::TERRAIN_AIRCRAFT => "TERRAIN_INHIBIT_AIRCRAFT",
        k::TERRAIN_ALL => "TERRAIN_INHIBIT_ALL",
        k::EMERGENCY_ACK => "EMERGENCY_ACK",
        _ => "CA_REMOVE",
    };
    let principal = a.u64()?;
    let role = crate::ca_console::role_from_code(a.u8()?)?;
    let reason_text = a.text()?;
    let seconds = |a: &mut Args<'_>| -> Result<u32, String> {
        crate::ca_console::check_seconds(a.u32()?, verb)
    };
    let what = match kind {
        k::CA_GROUP => {
            let seconds = seconds(a)?;
            let mut members = [0u32; GROUP_TRACK_CAP];
            let mut count = 0usize;
            while !a.rest.is_empty() {
                let member = address(a.u32()?, "CA_GROUP")?;
                crate::ca_console::push_member(&mut members, &mut count, member)?;
            }
            ControlWhat::Group {
                members,
                count: u8::try_from(count).map_err(|_| ARGUMENT_OUT_OF_RANGE.to_owned())?,
                seconds,
            }
        }
        k::CA_AREA => {
            let seconds = seconds(a)?;
            let (alt_low_ft, alt_high_ft) = (a.i32()?, a.i32()?);
            let bad = || {
                format!(
                    "{verb} area must be lat,lon points joined by /, at most {}",
                    oa_safety::geom::MAX_VERTICES
                )
            };
            let mut vertices = [(0i32, 0i32); oa_safety::geom::MAX_VERTICES];
            let mut count = 0usize;
            while !a.rest.is_empty() {
                let Arg::Point { lat_e7, lon_e7 } = *a.next()? else {
                    return Err(bad());
                };
                crate::ca_console::push_vertex(&mut vertices, &mut count, (lat_e7, lon_e7), verb)?;
            }
            ControlWhat::Area {
                alt_low_ft,
                alt_high_ft,
                vertices,
                count: u8::try_from(count).map_err(|_| bad())?,
                seconds,
            }
        }
        k::TERRAIN_VOLUME => ControlWhat::TerrainVolume {
            volume: crate::ca_console::check_volume(a.u32()?)?,
        },
        k::TERRAIN_AIRCRAFT => ControlWhat::TerrainAircraft {
            addr: address(a.u32()?, verb)?,
            case: TrackCase::from_tag(a.u8()?)
                .ok_or_else(|| crate::ca_console::CASE_TEXT.to_owned())?,
        },
        k::TERRAIN_ALL => ControlWhat::TerrainAll,
        k::EMERGENCY_ACK => ControlWhat::Emergency {
            addr: address(a.u32()?, verb)?,
            code: crate::ca_console::check_emergency_code(a.u32()?)?,
        },
        _ => ControlWhat::Remove {
            kind: kind_from_tag(a.u8()?)
                .ok_or_else(|| crate::ca_console::REMOVE_KIND_TEXT.to_owned())?,
            id: a.u32()?,
        },
    };
    let (reason, reason_len) = crate::ca_console::check_reason(reason_text.as_bytes(), verb)?;
    Ok(ControlEntry {
        principal,
        role,
        reason,
        reason_len,
        what,
    })
}
