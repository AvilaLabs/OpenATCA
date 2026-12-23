//! Where every field of every message comes from (OA-IFC-003). A field is sourced to the NAM
//! Common Coordination ICD (NAS-IC-21009205 Rev G) or to the order that states it, or it is ours,
//! or it is UNSOURCED: nothing public states it, and the real message definitions are a hole
//! (row x-08). The table is in wire order for each kind and a test holds it to the encoder, so a
//! field cannot be added to a message without a row here.

use crate::message::Kind;

/// Where a field's definition comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// A public document states the field; the text names where.
    Public(&'static str),
    /// Ours, with the reason the sources leave it to us.
    Ours(&'static str),
    /// No public source states it, and no reason of ours is given beyond the need: marked.
    Unsourced(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldDoc {
    pub kind: Kind,
    pub field: &'static str,
    pub source: Source,
}

const H_FROM: &str =
    "NAS-IC-21009205 Rev G Part II 2.1, Field 03(b): the sending ATS unit, exactly four letters";
const H_TO: &str = "NAS-IC-21009205 Rev G Part II 2.1, Field 03(b): the receiving ATS unit";
const H_NUMBER: &str =
    "NAS-IC-21009205 Rev G Part II 2.1, Field 03(b): the message number, 000 to 999";
const H_REF_NONE: &str = "a message that starts an exchange carries `-`; the ICD gives a reference only where an earlier message is answered or followed";
const H_REF: &str = "NAS-IC-21009205 Rev G Part II 2.1, Field 03(c): the reference data, the number of the message answered";
const F_ACID: &str =
    "NAS-IC-21009205 Rev G Part II 2.2, Field 07(a): begins with a letter, at least two characters";
const F_CODE: &str =
    "NAS-IC-21009205 Rev G Part II 2.2, Field 07(c): the SSR code, each number an octal digit";
const F_DEP: &str = "NAS-IC-21009205 Rev G Part II 2.6, Field 13(a): the departure aerodrome";
const F_DEST: &str = "NAS-IC-21009205 Rev G Part II 2.9, Field 16(a): the destination aerodrome";
const F_LAT: &str =
    "NAS-IC-21009205 Rev G Part II 2.13, Field 32(b): the position; the form here is ours";
const F_LEVEL: &str =
    "NAS-IC-21009205 Rev G Part II 2.13, Field 32(e): the reported altitude; the form here is ours";
const F_UNIT: &str = "NAS-IC-21009205 Rev G Part II 2.12, Field 31(a): the facility that is to receive the handoff or point out";
const F_SECTOR: &str =
    "NAS-IC-21009205 Rev G Part II 2.12, Field 31(b): two characters, 00 when none is designated";

const O_CONNECTION: &str = "ours: the stamp of the sender's connection, or of the one written to: the number of its start and how often its link was lost, so nothing from an earlier connection is taken (OA-IFC-027)";
const O_HANDOFF: &str = "ours: a handoff's own identity, the offering facility, the number of its start and a count; no NAM message carries one (OA-IFC-028)";
const O_HEARD: &str = "ours: the number of the last message heard from the side probed, so each side learns whether it is heard (OA-IFC-029)";

const O_STATED: &str = "ours: statements are counted apart from the numbered messages, which they neither answer nor delay; the count says which is the later (OA-IFC-032)";
const O_GUFI: &str = "ours: the FAA's identity of the flight where the sender has it, so an amended callsign or code does not hide the flight (OA-IFC-032)";
const O_HOLDER: &str =
    "ours: who the sender says has or will have the flight; no NAM message states it (OA-IFC-032)";

const fn row(kind: Kind, field: &'static str, source: Source) -> FieldDoc {
    FieldDoc {
        kind,
        field,
        source,
    }
}

/// The fields of one message kind in wire order, the header first.
pub fn fields_of(kind: Kind) -> &'static [FieldDoc] {
    match kind {
        Kind::Plan => &PLAN,
        Kind::HandoffInitiate => &HANDOFF_INITIATE,
        Kind::HandoffAccept => &HANDOFF_ACCEPT,
        Kind::HandoffRetract => &HANDOFF_RETRACT,
        Kind::HandoffConfirm => &HANDOFF_CONFIRM,
        Kind::HandoffFail => &HANDOFF_FAIL,
        Kind::PointOutRequest => &POINT_OUT_REQUEST,
        Kind::PointOutApprove => &POINT_OUT_APPROVE,
        Kind::PointOutRefuse => &POINT_OUT_REFUSE,
        Kind::PointOutCancel => &POINT_OUT_CANCEL,
        Kind::Ack => &ACK,
        Kind::Reject => &REJECT,
        Kind::LinkRequest => &LINK_REQUEST,
        Kind::LinkAnswer => &LINK_ANSWER,
        Kind::Alive => &ALIVE,
        Kind::Holding => &HOLDING,
    }
}

const U_MNEMONIC: &str = "no domestic ERAM or STARS interfacility message is public, so the mnemonic is ours; the NAM analogue is named in the requirement";
const U_ROUTE: &str = "Field 15(c) is a route in ICAO Doc 4444 form; the dotted one-token form and the 64 byte limit are ours";

static PLAN: [FieldDoc; 15] = [
    row(Kind::Plan, "from", Source::Public(H_FROM)),
    row(Kind::Plan, "to", Source::Public(H_TO)),
    row(Kind::Plan, "from connection", Source::Ours(O_CONNECTION)),
    row(Kind::Plan, "to connection", Source::Ours(O_CONNECTION)),
    row(Kind::Plan, "number", Source::Public(H_NUMBER)),
    row(Kind::Plan, "reference", Source::Ours(H_REF_NONE)),
    row(Kind::Plan, "acid", Source::Public(F_ACID)),
        row(Kind::Plan, "code", Source::Public(F_CODE)),
        row(Kind::Plan, "departure", Source::Public(F_DEP)),
        row(Kind::Plan, "destination", Source::Public(F_DEST)),
        row(Kind::Plan, "aircraft type", Source::Public("NAS-IC-21009205 Rev G Part II 2.4, Field 09(b): the type designator, a letter first")),
        row(Kind::Plan, "boundary fix", Source::Public("NAS-IC-21009205 Rev G Part II 2.7, Field 14(a): the boundary point")),
        row(Kind::Plan, "boundary time", Source::Public("NAS-IC-21009205 Rev G Part II 2.7, Field 14(b): the time at the boundary point, HHMM")),
        row(Kind::Plan, "boundary level", Source::Public("NAS-IC-21009205 Rev G Part II 2.7, Field 14(c): the cleared level; a flight level in hundreds of feet here")),
        row(Kind::Plan, "route", Source::Ours(U_ROUTE)),
];

static HANDOFF_INITIATE: [FieldDoc; 18] = [
    row(Kind::HandoffInitiate, "from", Source::Public(H_FROM)),
    row(Kind::HandoffInitiate, "to", Source::Public(H_TO)),
    row(
        Kind::HandoffInitiate,
        "from connection",
        Source::Ours(O_CONNECTION),
    ),
    row(
        Kind::HandoffInitiate,
        "to connection",
        Source::Ours(O_CONNECTION),
    ),
    row(Kind::HandoffInitiate, "number", Source::Public(H_NUMBER)),
    row(Kind::HandoffInitiate, "reference", Source::Ours(H_REF_NONE)),
    row(Kind::HandoffInitiate, "acid", Source::Public(F_ACID)),
    row(Kind::HandoffInitiate, "code", Source::Public(F_CODE)),
    row(Kind::HandoffInitiate, "departure", Source::Public(F_DEP)),
    row(Kind::HandoffInitiate, "destination", Source::Public(F_DEST)),
    row(
        Kind::HandoffInitiate,
        "offering unit",
        Source::Ours(O_HANDOFF),
    ),
    row(
        Kind::HandoffInitiate,
        "offering start",
        Source::Ours(O_HANDOFF),
    ),
    row(Kind::HandoffInitiate, "count", Source::Ours(O_HANDOFF)),
    row(Kind::HandoffInitiate, "latitude", Source::Public(F_LAT)),
    row(Kind::HandoffInitiate, "longitude", Source::Public(F_LAT)),
    row(Kind::HandoffInitiate, "level", Source::Public(F_LEVEL)),
    row(Kind::HandoffInitiate, "unit", Source::Public(F_UNIT)),
    row(Kind::HandoffInitiate, "sector", Source::Public(F_SECTOR)),
];

static HANDOFF_ACCEPT: [FieldDoc; 15] = [
    row(Kind::HandoffAccept, "from", Source::Public(H_FROM)),
    row(Kind::HandoffAccept, "to", Source::Public(H_TO)),
    row(Kind::HandoffAccept, "from connection", Source::Ours(O_CONNECTION)),
    row(Kind::HandoffAccept, "to connection", Source::Ours(O_CONNECTION)),
    row(Kind::HandoffAccept, "number", Source::Public(H_NUMBER)),
    row(Kind::HandoffAccept, "reference", Source::Public(H_REF)),
    row(Kind::HandoffAccept, "acid", Source::Public(F_ACID)),
        row(Kind::HandoffAccept, "code", Source::Public("NAS-IC-21009205 Rev G Part II 3.6.4.2 Table 21, Field 07: the beacon code assigned by the accepting centre")),
        row(Kind::HandoffAccept, "departure", Source::Public(F_DEP)),
        row(Kind::HandoffAccept, "destination", Source::Public(F_DEST)),
        row(Kind::HandoffAccept, "offering unit", Source::Ours(O_HANDOFF)),
        row(Kind::HandoffAccept, "offering start", Source::Ours(O_HANDOFF)),
        row(Kind::HandoffAccept, "count", Source::Ours(O_HANDOFF)),
        row(Kind::HandoffAccept, "unit", Source::Public("NAS-IC-21009205 Rev G Part II 3.6.4.2 Table 21, Field 31(a): the accepting facility")),
        row(Kind::HandoffAccept, "sector", Source::Public("NAS-IC-21009205 Rev G Part II 3.6.4.2 Table 21, Field 31(b): the accepting sector")),
];

static HANDOFF_RETRACT: [FieldDoc; 15] = [
    row(Kind::HandoffRetract, "from", Source::Public(H_FROM)),
    row(Kind::HandoffRetract, "to", Source::Public(H_TO)),
    row(Kind::HandoffRetract, "from connection", Source::Ours(O_CONNECTION)),
    row(Kind::HandoffRetract, "to connection", Source::Ours(O_CONNECTION)),
    row(Kind::HandoffRetract, "number", Source::Public(H_NUMBER)),
    row(Kind::HandoffRetract, "reference", Source::Public(H_REF)),
    row(Kind::HandoffRetract, "acid", Source::Public(F_ACID)),
        row(Kind::HandoffRetract, "code", Source::Public(F_CODE)),
        row(Kind::HandoffRetract, "departure", Source::Public(F_DEP)),
        row(Kind::HandoffRetract, "destination", Source::Public(F_DEST)),
        row(Kind::HandoffRetract, "offering unit", Source::Ours(O_HANDOFF)),
        row(Kind::HandoffRetract, "offering start", Source::Ours(O_HANDOFF)),
        row(Kind::HandoffRetract, "count", Source::Ours(O_HANDOFF)),
        row(Kind::HandoffRetract, "unit", Source::Public("NAS-IC-21009205 Rev G Part II 3.6.4.3, the retraction example: sent by the initiating facility, which names itself in Field 31(a)")),
        row(Kind::HandoffRetract, "sector", Source::Public("NAS-IC-21009205 Rev G Part II 3.6.4.3, the retraction example: the initiating sector in Field 31(b)")),
];

static HANDOFF_CONFIRM: [FieldDoc; 13] = [
    row(Kind::HandoffConfirm, "from", Source::Public(H_FROM)),
    row(Kind::HandoffConfirm, "to", Source::Public(H_TO)),
    row(
        Kind::HandoffConfirm,
        "from connection",
        Source::Ours(O_CONNECTION),
    ),
    row(
        Kind::HandoffConfirm,
        "to connection",
        Source::Ours(O_CONNECTION),
    ),
    row(Kind::HandoffConfirm, "number", Source::Public(H_NUMBER)),
    row(Kind::HandoffConfirm, "reference", Source::Ours(H_REF_NONE)),
    row(Kind::HandoffConfirm, "acid", Source::Public(F_ACID)),
    row(Kind::HandoffConfirm, "code", Source::Public(F_CODE)),
    row(Kind::HandoffConfirm, "departure", Source::Public(F_DEP)),
    row(Kind::HandoffConfirm, "destination", Source::Public(F_DEST)),
    row(
        Kind::HandoffConfirm,
        "offering unit",
        Source::Ours(O_HANDOFF),
    ),
    row(
        Kind::HandoffConfirm,
        "offering start",
        Source::Ours(O_HANDOFF),
    ),
    row(Kind::HandoffConfirm, "count", Source::Ours(O_HANDOFF)),
];

static HANDOFF_FAIL: [FieldDoc; 13] = [
    row(Kind::HandoffFail, "from", Source::Public(H_FROM)),
    row(Kind::HandoffFail, "to", Source::Public(H_TO)),
    row(
        Kind::HandoffFail,
        "from connection",
        Source::Ours(O_CONNECTION),
    ),
    row(
        Kind::HandoffFail,
        "to connection",
        Source::Ours(O_CONNECTION),
    ),
    row(Kind::HandoffFail, "number", Source::Public(H_NUMBER)),
    row(Kind::HandoffFail, "reference", Source::Ours(H_REF_NONE)),
    row(Kind::HandoffFail, "acid", Source::Public(F_ACID)),
    row(Kind::HandoffFail, "code", Source::Public(F_CODE)),
    row(Kind::HandoffFail, "departure", Source::Public(F_DEP)),
    row(Kind::HandoffFail, "destination", Source::Public(F_DEST)),
    row(Kind::HandoffFail, "offering unit", Source::Ours(O_HANDOFF)),
    row(Kind::HandoffFail, "offering start", Source::Ours(O_HANDOFF)),
    row(Kind::HandoffFail, "count", Source::Ours(O_HANDOFF)),
];

static POINT_OUT_REQUEST: [FieldDoc; 15] = [
    row(Kind::PointOutRequest, "from", Source::Public(H_FROM)),
    row(Kind::PointOutRequest, "to", Source::Public(H_TO)),
    row(
        Kind::PointOutRequest,
        "from connection",
        Source::Ours(O_CONNECTION),
    ),
    row(
        Kind::PointOutRequest,
        "to connection",
        Source::Ours(O_CONNECTION),
    ),
    row(Kind::PointOutRequest, "number", Source::Public(H_NUMBER)),
    row(Kind::PointOutRequest, "reference", Source::Ours(H_REF_NONE)),
    row(Kind::PointOutRequest, "acid", Source::Public(F_ACID)),
    row(Kind::PointOutRequest, "code", Source::Public(F_CODE)),
    row(Kind::PointOutRequest, "departure", Source::Public(F_DEP)),
    row(Kind::PointOutRequest, "destination", Source::Public(F_DEST)),
    row(Kind::PointOutRequest, "latitude", Source::Public(F_LAT)),
    row(Kind::PointOutRequest, "longitude", Source::Public(F_LAT)),
    row(Kind::PointOutRequest, "level", Source::Public(F_LEVEL)),
    row(Kind::PointOutRequest, "unit", Source::Public(F_UNIT)),
    row(Kind::PointOutRequest, "sector", Source::Public(F_SECTOR)),
];

static POINT_OUT_APPROVE: [FieldDoc; 12] = [
    row(Kind::PointOutApprove, "from", Source::Public(H_FROM)),
    row(Kind::PointOutApprove, "to", Source::Public(H_TO)),
    row(Kind::PointOutApprove, "from connection", Source::Ours(O_CONNECTION)),
    row(Kind::PointOutApprove, "to connection", Source::Ours(O_CONNECTION)),
    row(Kind::PointOutApprove, "number", Source::Public(H_NUMBER)),
    row(Kind::PointOutApprove, "reference", Source::Public(H_REF)),
    row(Kind::PointOutApprove, "acid", Source::Public(F_ACID)),
        row(Kind::PointOutApprove, "code", Source::Unsourced("the ICD's POA carries Field 07(a) only, not the code; carried here so the flight is named in full as every message of a flight is")),
        row(Kind::PointOutApprove, "departure", Source::Public(F_DEP)),
        row(Kind::PointOutApprove, "destination", Source::Public(F_DEST)),
        row(Kind::PointOutApprove, "unit", Source::Public("NAS-IC-21009205 Rev G Part II 3.7.3.2 Table 24, Field 31(a): the approving facility")),
        row(Kind::PointOutApprove, "sector", Source::Public("NAS-IC-21009205 Rev G Part II 3.7.3.2 Table 24, Field 31(b): the approving sector")),
];

static POINT_OUT_REFUSE: [FieldDoc; 12] = [
    row(Kind::PointOutRefuse, "from", Source::Public(H_FROM)),
    row(Kind::PointOutRefuse, "to", Source::Public(H_TO)),
    row(Kind::PointOutRefuse, "from connection", Source::Ours(O_CONNECTION)),
    row(Kind::PointOutRefuse, "to connection", Source::Ours(O_CONNECTION)),
    row(Kind::PointOutRefuse, "number", Source::Public(H_NUMBER)),
    row(Kind::PointOutRefuse, "reference", Source::Public(H_REF)),
    row(Kind::PointOutRefuse, "acid", Source::Public(F_ACID)),
        row(Kind::PointOutRefuse, "code", Source::Unsourced("the ICD's POJ carries Field 07(a) only, not the code; carried here so the flight is named in full")),
        row(Kind::PointOutRefuse, "departure", Source::Public(F_DEP)),
        row(Kind::PointOutRefuse, "destination", Source::Public(F_DEST)),
        row(Kind::PointOutRefuse, "unit", Source::Public("NAS-IC-21009205 Rev G Part II 3.7.4.2 Table 25, Field 31(a): the refusing facility")),
        row(Kind::PointOutRefuse, "sector", Source::Public("NAS-IC-21009205 Rev G Part II 3.7.4.2 Table 25, Field 31(b): the refusing sector")),
];

static POINT_OUT_CANCEL: [FieldDoc; 10] = [
    row(Kind::PointOutCancel, "from", Source::Public(H_FROM)),
    row(Kind::PointOutCancel, "to", Source::Public(H_TO)),
    row(Kind::PointOutCancel, "from connection", Source::Ours(O_CONNECTION)),
    row(Kind::PointOutCancel, "to connection", Source::Ours(O_CONNECTION)),
    row(Kind::PointOutCancel, "number", Source::Public(H_NUMBER)),
    row(Kind::PointOutCancel, "reference", Source::Public(H_REF)),
    row(Kind::PointOutCancel, "acid", Source::Unsourced("the ICD has no point-out cancel: the message and every field of it are ours (the book of oa-flight lets the requester cancel)")),
        row(Kind::PointOutCancel, "code", Source::Unsourced("as the acid: no cancel in the ICD")),
        row(Kind::PointOutCancel, "departure", Source::Unsourced("as the acid: no cancel in the ICD")),
        row(Kind::PointOutCancel, "destination", Source::Unsourced("as the acid: no cancel in the ICD")),
];

static ACK: [FieldDoc; 12] = [
    row(Kind::Ack, "from", Source::Public(H_FROM)),
    row(Kind::Ack, "to", Source::Public(H_TO)),
    row(Kind::Ack, "from connection", Source::Ours(O_CONNECTION)),
    row(Kind::Ack, "to connection", Source::Ours(O_CONNECTION)),
    row(Kind::Ack, "number", Source::Public(H_NUMBER)),
    row(Kind::Ack, "reference", Source::Public(H_REF)),
    row(Kind::Ack, "state", Source::Unsourced("no NAM acknowledgement (LAM, RLA, PLA) states what the receiver now holds; the field is how the sender sees a neighbour whose picture differs (OA-IFC-014)")),
        row(Kind::Ack, "unit", Source::Public("NAS-IC-21009205 Rev G Part II 3.6.2.2 Table 19 and 3.7.2.2 Table 23, Field 31(a): where the handoff or point out was routed")),
        row(Kind::Ack, "sector", Source::Public("NAS-IC-21009205 Rev G Part II 3.6.2.2 Table 19 and 3.7.2.2 Table 23, Field 31(b): the sector it was routed to")),
        row(Kind::Ack, "offering unit", Source::Ours(O_HANDOFF)),
        row(Kind::Ack, "offering start", Source::Ours(O_HANDOFF)),
        row(Kind::Ack, "count", Source::Ours(O_HANDOFF)),
];

static REJECT: [FieldDoc; 10] = [
    row(Kind::Reject, "from", Source::Public(H_FROM)),
    row(Kind::Reject, "to", Source::Public(H_TO)),
    row(Kind::Reject, "from connection", Source::Ours(O_CONNECTION)),
    row(Kind::Reject, "to connection", Source::Ours(O_CONNECTION)),
    row(Kind::Reject, "number", Source::Public(H_NUMBER)),
    row(Kind::Reject, "reference", Source::Public(H_REF)),
    row(Kind::Reject, "reason", Source::Ours("the ICD's LRM carries a Table A-1 error code; the codes of Table A-1 belong to NAM and ours are seven reasons the link layer and a neighbour can give")),
    row(Kind::Reject, "offering unit", Source::Ours(O_HANDOFF)),
    row(Kind::Reject, "offering start", Source::Ours(O_HANDOFF)),
    row(Kind::Reject, "count", Source::Ours(O_HANDOFF)),
];

static LINK_REQUEST: [FieldDoc; 6] = [
    row(Kind::LinkRequest, "from", Source::Public(H_FROM)),
    row(Kind::LinkRequest, "to", Source::Public(H_TO)),
    row(
        Kind::LinkRequest,
        "from connection",
        Source::Ours(O_CONNECTION),
    ),
    row(
        Kind::LinkRequest,
        "to connection",
        Source::Ours(O_CONNECTION),
    ),
    row(Kind::LinkRequest, "number", Source::Public(H_NUMBER)),
    row(Kind::LinkRequest, "reference", Source::Ours(H_REF_NONE)),
];
static LINK_ANSWER: [FieldDoc; 6] = [
    row(Kind::LinkAnswer, "from", Source::Public(H_FROM)),
    row(Kind::LinkAnswer, "to", Source::Public(H_TO)),
    row(
        Kind::LinkAnswer,
        "from connection",
        Source::Ours(O_CONNECTION),
    ),
    row(
        Kind::LinkAnswer,
        "to connection",
        Source::Ours(O_CONNECTION),
    ),
    row(Kind::LinkAnswer, "number", Source::Public(H_NUMBER)),
    row(Kind::LinkAnswer, "reference", Source::Public(H_REF)),
];
static ALIVE: [FieldDoc; 7] = [
    row(Kind::Alive, "from", Source::Public(H_FROM)),
    row(Kind::Alive, "to", Source::Public(H_TO)),
    row(Kind::Alive, "from connection", Source::Ours(O_CONNECTION)),
    row(Kind::Alive, "to connection", Source::Ours(O_CONNECTION)),
    row(Kind::Alive, "number", Source::Public(H_NUMBER)),
    row(Kind::Alive, "reference", Source::Ours(H_REF_NONE)),
    row(Kind::Alive, "heard", Source::Ours(O_HEARD)),
];

static HOLDING: [FieldDoc; 16] = [
    row(Kind::Holding, "from", Source::Public(H_FROM)),
    row(Kind::Holding, "to", Source::Public(H_TO)),
    row(Kind::Holding, "from connection", Source::Ours(O_CONNECTION)),
    row(Kind::Holding, "to connection", Source::Ours(O_CONNECTION)),
    row(Kind::Holding, "number", Source::Ours(O_STATED)),
    row(Kind::Holding, "reference", Source::Ours(O_STATED)),
    row(Kind::Holding, "gufi", Source::Ours(O_GUFI)),
    row(Kind::Holding, "acid", Source::Public(F_ACID)),
    row(Kind::Holding, "code", Source::Public(F_CODE)),
    row(Kind::Holding, "departure", Source::Public(F_DEP)),
    row(Kind::Holding, "destination", Source::Public(F_DEST)),
    row(Kind::Holding, "count", Source::Ours(O_STATED)),
    row(Kind::Holding, "holder", Source::Ours(O_HOLDER)),
    row(Kind::Holding, "offering unit", Source::Ours(O_HANDOFF)),
    row(Kind::Holding, "offering start", Source::Ours(O_HANDOFF)),
    row(Kind::Holding, "offering count", Source::Ours(O_HANDOFF)),
];

/// The mnemonics are ours for every kind; the table above names each field, and this is the one
/// statement for the kind itself.
pub const fn mnemonic_source() -> Source {
    Source::Unsourced(U_MNEMONIC)
}
