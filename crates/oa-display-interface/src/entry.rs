//! The entry request: what a display sends the engine when the controller makes an entry, as one
//! versioned binary message (row w2-73, `docs/interface/ENTRY_REQUEST.md`). The request names its
//! kind (one for each action the console grammar and the session grammar can express), the
//! arguments of that kind in a fixed order and type, the position and principal the display
//! claims, and a display sequence the engine echoes in the entry result.
//!
//! The crate carries the request and refuses a malformed one by a named reason
//! ([`EntryDecodeError::reason`]); it decides nothing else. Whether the claimed position and
//! principal are signed in, and whether an aircraft or a value is acceptable, is the engine's
//! (`tools/oa-regional-session/src/entry_request.rs`).

use crate::text::Text;
use alloc::vec::Vec;

/// The four bytes a request starts with.
pub const REQUEST_MAGIC: [u8; 4] = *b"OAER";
/// The request major version this crate writes and reads.
pub const REQUEST_MAJOR: u16 = 1;
/// The request minor version this crate writes; a higher minor is read and its extra bytes after
/// the arguments are skipped.
pub const REQUEST_MINOR: u16 = 0;
/// Bytes of the fixed part: magic, versions, length, display sequence, kind, flags, position,
/// principal and argument count.
pub const REQUEST_HEADER_LEN: usize = 37;
/// Most bytes a request may hold.
pub const REQUEST_MAX_LEN: usize = 4096;
/// Most arguments a request may hold.
pub const REQUEST_MAX_ARGS: usize = 255;
/// The longest text argument, bytes (the longest reason a control entry takes).
pub const REQUEST_TEXT_MAX: usize = 32;
/// Flags bit 0: the request asks what the entry would do and changes nothing (`PREVIEW`).
pub const FLAG_PREVIEW: u16 = 1;

/// One argument of a request, by the type it is written in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arg {
    /// Tag 1.
    U8(u8),
    /// Tag 2: an aircraft address or key, a unit, a count, a number of seconds.
    U32(u32),
    /// Tag 3: feet and other signed values.
    I32(i32),
    /// Tag 4: a principal number.
    U64(u64),
    /// Tag 5: a name of up to eight ASCII bytes, zero padded.
    Name([u8; 8]),
    /// Tag 6: a position, degrees times 10^7.
    Point { lat_e7: i32, lon_e7: i32 },
    /// Tag 7: a printable ASCII text of at most [`REQUEST_TEXT_MAX`] bytes.
    Text(Text),
}

impl Arg {
    const fn tag(&self) -> u8 {
        match self {
            Arg::U8(_) => 1,
            Arg::U32(_) => 2,
            Arg::I32(_) => 3,
            Arg::U64(_) => 4,
            Arg::Name(_) => 5,
            Arg::Point { .. } => 6,
            Arg::Text(_) => 7,
        }
    }
}

/// The type an argument of a kind must have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArgKind {
    U8,
    U32,
    I32,
    U64,
    Name,
    Point,
    Text,
    /// A target by address (a `U32`) or a fixed point.
    Anchor,
}

impl ArgKind {
    fn accepts(self, arg: &Arg) -> bool {
        matches!(
            (self, arg),
            (ArgKind::U8, Arg::U8(_))
                | (ArgKind::U32, Arg::U32(_))
                | (ArgKind::I32, Arg::I32(_))
                | (ArgKind::U64, Arg::U64(_))
                | (ArgKind::Name, Arg::Name(_))
                | (ArgKind::Point, Arg::Point { .. })
                | (ArgKind::Text, Arg::Text(_))
                | (ArgKind::Anchor, Arg::U32(_) | Arg::Point { .. })
        )
    }
}

/// The arguments of a kind: the fixed ones in order, then a run of one type of `min` to `max`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Schema {
    pub fixed: &'static [ArgKind],
    pub run: Option<(ArgKind, u8, u8)>,
}

const fn fixed(fixed: &'static [ArgKind]) -> Schema {
    Schema { fixed, run: None }
}

/// Request kinds. A display writes the number; the table is in `ENTRY_REQUEST.md`.
pub mod kind {
    pub const NEXT: u16 = 1;
    pub const SELECT: u16 = 2;
    pub const ACTOR: u16 = 3;
    pub const SET_ASSIGNED: u16 = 4;
    pub const CLEAR_ASSIGNED: u16 = 5;
    pub const SET_INTERIM: u16 = 6;
    pub const CLEAR_INTERIM: u16 = 7;
    pub const OFFER_HANDOFF: u16 = 8;
    pub const ACCEPT_HANDOFF: u16 = 9;
    pub const TAKE_HANDOFF: u16 = 10;
    pub const CANCEL_HANDOFF: u16 = 11;
    pub const REQUEST_POINT_OUT: u16 = 12;
    pub const APPROVE_POINT_OUT: u16 = 13;
    pub const REFUSE_POINT_OUT: u16 = 14;
    pub const CANCEL_POINT_OUT: u16 = 15;
    pub const UNDO_LAST: u16 = 16;
    pub const UNDO: u16 = 20;
    pub const ENTER: u16 = 21;
    pub const QUIT: u16 = 22;
    pub const CTL_LINE: u16 = 30;
    pub const CTL_HALO: u16 = 31;
    pub const CTL_SEP: u16 = 32;
    pub const CTL_TRAIL: u16 = 33;
    pub const CTL_LOOK: u16 = 34;
    pub const CTL_CLEAR: u16 = 35;
    pub const CA_SUPPRESS: u16 = 40;
    pub const CA_RESTORE: u16 = 41;
    pub const CA_GROUP: u16 = 50;
    pub const CA_AREA: u16 = 51;
    pub const TERRAIN_VOLUME: u16 = 52;
    pub const TERRAIN_AIRCRAFT: u16 = 53;
    pub const TERRAIN_ALL: u16 = 54;
    pub const CA_REMOVE: u16 = 55;
    pub const EMERGENCY_ACK: u16 = 56;
    pub const SECTORS_LIST: u16 = 60;
    pub const SECTORS_MOVE: u16 = 61;
    pub const SECTORS_UNDO: u16 = 62;
    pub const SECTORS_PLAN: u16 = 63;
    pub const SECTORS_CUTOVER: u16 = 64;
    pub const SECTORS_ROLLBACK: u16 = 65;
    pub const HOLD_ENTER: u16 = 70;
    pub const HOLD_AMEND: u16 = 71;
    pub const HOLD_EFC: u16 = 72;
    pub const HOLD_NO_EFC: u16 = 73;
    pub const HOLD_CANCEL: u16 = 74;
    pub const HOLD_LIST: u16 = 75;
    pub const HOLD_STACK: u16 = 76;
    pub const SIGN_IN: u16 = 80;
    pub const SIGN_OUT: u16 = 81;
    pub const RELIEF: u16 = 82;
    pub const RELIEF_ACCEPT: u16 = 83;
    pub const RELIEF_CANCEL: u16 = 84;
    pub const RELIEF_BRIEF: u16 = 85;
    pub const VIEW_RANGE: u16 = 90;
    pub const VIEW_RANGE_STEP: u16 = 91;
    pub const VIEW_CENTRE: u16 = 92;
    pub const VIEW_CENTRE_FIX: u16 = 93;
    pub const VIEW_CENTRE_BY: u16 = 94;
    pub const VIEW_PROFILE: u16 = 95;
    pub const SUA_SET: u16 = 100;
    pub const TRACK_START: u16 = 110;
    pub const TRACK_START_AT: u16 = 111;
    pub const TRACK_DROP: u16 = 112;
    pub const TRACK_SUSPEND: u16 = 113;
    pub const TRACK_COAST: u16 = 114;
    pub const TRACK_FREE: u16 = 115;
    pub const DEPARTURE_RELEASE: u16 = 120;
    pub const DEPARTURE_WITHDRAW: u16 = 121;
    pub const DEPARTURE_HOLD: u16 = 122;
    pub const DEPARTURE_TIME: u16 = 123;
    pub const DEPARTURE_VOID: u16 = 124;
    pub const TRACK_TAG: u16 = 125;
    pub const TRACK_TAG_AT: u16 = 126;
    pub const ACQ_AREA: u16 = 130;
    pub const EMERGENCY_MARK: u16 = 131;
    pub const EMERGENCY_END: u16 = 132;
    pub const EMERGENCY_NATURE: u16 = 133;
    pub const EMERGENCY_WISHES: u16 = 134;
    pub const EMERGENCY_FUEL: u16 = 135;
    pub const EMERGENCY_PERSONS: u16 = 136;
    pub const EMERGENCY_MOVE: u16 = 137;
    pub const EMERGENCY_CHECKED: u16 = 138;
    pub const EMERGENCY_PASSED: u16 = 139;
    pub const EMERGENCY_TYPE: u16 = 140;
    pub const EMERGENCY_CLEAR: u16 = 141;
    pub const EMERGENCY_LIST: u16 = 142;
    pub const EMERGENCY_FLIGHT: u16 = 143;
    pub const AUDIT_ACK: u16 = 144;
    pub const NEIGHBOUR: u16 = 150;
}

use ArgKind::{Anchor, Name, Point, Text as TextArg, I32, U32, U64, U8};

/// A control entry's own arguments: principal, role and reason.
const CONTROL: [ArgKind; 3] = [U64, U8, TextArg];
const HOLD_FIELDS: [ArgKind; 10] = [Name, U32, U8, U8, U32, U8, I32, U8, U8, U8];

/// The arguments the kind `kind` takes, or `None` when this version has no such kind.
pub const fn schema(kind: u16) -> Option<Schema> {
    use self::kind::*;
    Some(match kind {
        NEXT | CLEAR_ASSIGNED | CLEAR_INTERIM | UNDO_LAST | UNDO | ENTER | QUIT | SECTORS_LIST
        | SECTORS_UNDO | HOLD_NO_EFC | HOLD_CANCEL | HOLD_LIST | TRACK_START | TRACK_DROP
        | TRACK_SUSPEND | TRACK_FREE | DEPARTURE_RELEASE | DEPARTURE_WITHDRAW | AUDIT_ACK => {
            fixed(&[])
        }
        SELECT | ACTOR | OFFER_HANDOFF | ACCEPT_HANDOFF | TAKE_HANDOFF | CANCEL_HANDOFF
        | REQUEST_POINT_OUT | APPROVE_POINT_OUT | REFUSE_POINT_OUT | CANCEL_POINT_OUT
        | CA_SUPPRESS | CA_RESTORE | SIGN_OUT | RELIEF_CANCEL => fixed(&[U32]),
        SET_ASSIGNED | SET_INTERIM | VIEW_RANGE => fixed(&[I32]),
        CTL_LINE => fixed(&[Anchor, Anchor]),
        CTL_HALO | CTL_SEP | RELIEF_BRIEF | VIEW_PROFILE => fixed(&[U32, U32]),
        CTL_TRAIL | CTL_CLEAR | VIEW_RANGE_STEP => fixed(&[U8]),
        CTL_LOOK | HOLD_STACK | VIEW_CENTRE_FIX => fixed(&[Name]),
        SUA_SET => fixed(&[TextArg, U8]),
        ACQ_AREA => fixed(&[Name, U8]),
        TRACK_COAST => fixed(&[Name, Point, U32, U32]),
        TRACK_TAG => fixed(&[Name, U32]),
        TRACK_TAG_AT => fixed(&[Name, Point]),
        DEPARTURE_HOLD | DEPARTURE_TIME | DEPARTURE_VOID => fixed(&[U32]),
        VIEW_CENTRE | TRACK_START_AT => fixed(&[Point]),
        VIEW_CENTRE_BY => fixed(&[I32, I32]),
        SIGN_IN | RELIEF | RELIEF_ACCEPT => fixed(&[U32, Name]),
        HOLD_EFC => fixed(&[U8, U8]),
        HOLD_ENTER | HOLD_AMEND => fixed(&HOLD_FIELDS),
        CA_GROUP => Schema {
            fixed: &[U64, U8, TextArg, U32],
            run: Some((U32, 1, 64)),
        },
        CA_AREA => Schema {
            fixed: &[U64, U8, TextArg, U32, I32, I32],
            run: Some((Point, 1, 32)),
        },
        TERRAIN_VOLUME => fixed(&[U64, U8, TextArg, U32]),
        TERRAIN_AIRCRAFT => fixed(&[U64, U8, TextArg, U32, U8]),
        TERRAIN_ALL => fixed(&CONTROL),
        CA_REMOVE => fixed(&[U64, U8, TextArg, U8, U32]),
        EMERGENCY_ACK => fixed(&[U64, U8, TextArg, U32, U32]),
        // No argument names the selected aircraft, or for the list its first page; one names the
        // track of that key, or the page.
        EMERGENCY_MARK | EMERGENCY_LIST => Schema {
            fixed: &[],
            run: Some((U32, 0, 1)),
        },
        EMERGENCY_END | EMERGENCY_NATURE | EMERGENCY_WISHES | EMERGENCY_TYPE | EMERGENCY_CLEAR => {
            fixed(&[U32, TextArg])
        }
        EMERGENCY_MOVE => fixed(&[U32]),
        EMERGENCY_CHECKED => Schema {
            fixed: &[U32],
            run: Some((ArgKind::U32, 0, 31)),
        },
        EMERGENCY_PASSED => Schema {
            fixed: &[U32],
            run: Some((ArgKind::Name, 0, 1)),
        },
        EMERGENCY_FUEL | EMERGENCY_PERSONS => fixed(&[U32, U32]),
        EMERGENCY_FLIGHT => Schema {
            fixed: &[Name],
            run: Some((ArgKind::Text, 0, 1)),
        },
        // The facility and what is asked of it; then its sector, where one is named.
        NEIGHBOUR => Schema {
            fixed: &[Name, Name],
            run: Some((Name, 0, 1)),
        },
        // The sector; a cutover may go on with the callsigns it accepts.
        SECTORS_CUTOVER => Schema {
            fixed: &[Name],
            run: Some((Name, 0, 128)),
        },
        SECTORS_ROLLBACK => fixed(&[Name]),
        SECTORS_MOVE | SECTORS_PLAN => Schema {
            fixed: &[Name],
            run: Some((Name, 1, 128)),
        },
        _ => return None,
    })
}

/// True for the kinds of an intent, the ones `PREVIEW` may carry.
pub const fn previewable(kind: u16) -> bool {
    matches!(kind, kind::SET_ASSIGNED..=kind::UNDO_LAST)
}

/// One entry request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryRequest {
    /// The display's own number of the request, echoed in the entry result that answers it.
    pub display_seq: u64,
    pub kind: u16,
    pub flags: u16,
    /// The position the display claims: a unit number, 0 when none is claimed.
    pub position: u32,
    /// The controller the display claims at the position, zero padded; all zero when none.
    pub principal: [u8; 8],
    pub args: Vec<Arg>,
}

/// Why a request was not encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryEncodeError {
    /// The kind, or the arguments of the kind, are not those of the specification.
    NotWellFormed(EntryDecodeError),
}

impl EntryEncodeError {
    /// The reason as a name.
    pub const fn reason(self) -> &'static str {
        match self {
            EntryEncodeError::NotWellFormed(e) => e.reason(),
        }
    }
}

/// Why a request was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryDecodeError {
    /// Fewer bytes than the fixed part.
    TooShort,
    /// The first four bytes are not the magic.
    BadMagic,
    /// The major version is not [`REQUEST_MAJOR`].
    VersionNotSupported { found: u16 },
    /// The length in the header is not the number of bytes given, or is over the limit.
    LengthMismatch,
    /// A kind this version does not define.
    UnknownKind { kind: u16 },
    /// A flag bit this version does not define, or `PREVIEW` on a kind that is not an intent.
    BadFlags,
    /// An argument tag this version does not define.
    UnknownArgTag { tag: u8 },
    /// The arguments run past the request.
    ArgsTruncated,
    /// The arguments are not the ones of the kind: too few, too many, or of another type.
    WrongArguments { kind: u16 },
    /// A text argument over its limit or with a byte outside 0x20 to 0x7E.
    BadText,
    /// A name argument with a byte outside 0x21 to 0x7E before its zero padding, or a byte after
    /// the padding begins.
    BadName,
    /// Bytes after the arguments in a request of minor version 0.
    TrailingBytes,
}

impl EntryDecodeError {
    /// The reason as a name, for a log or a conformance report.
    pub const fn reason(self) -> &'static str {
        match self {
            EntryDecodeError::TooShort => "request_too_short",
            EntryDecodeError::BadMagic => "request_bad_magic",
            EntryDecodeError::VersionNotSupported { .. } => "request_version_not_supported",
            EntryDecodeError::LengthMismatch => "request_length_mismatch",
            EntryDecodeError::UnknownKind { .. } => "request_unknown_kind",
            EntryDecodeError::BadFlags => "request_bad_flags",
            EntryDecodeError::UnknownArgTag { .. } => "request_unknown_argument_tag",
            EntryDecodeError::ArgsTruncated => "request_arguments_truncated",
            EntryDecodeError::WrongArguments { .. } => "request_wrong_arguments",
            EntryDecodeError::BadText => "request_bad_text",
            EntryDecodeError::BadName => "request_bad_name",
            EntryDecodeError::TrailingBytes => "request_trailing_bytes",
        }
    }
}

/// True when `name` is printable ASCII with no space, then zero padding to the end.
fn name_ok(name: &[u8; 8]) -> bool {
    let used = name.iter().position(|b| *b == 0).unwrap_or(name.len());
    let (head, tail) = name.split_at(used);
    head.iter().all(|b| (0x21..=0x7E).contains(b)) && tail.iter().all(|b| *b == 0)
}

/// Checks the kind, flags, arguments and names of `request` against the specification.
pub fn check(request: &EntryRequest) -> Result<(), EntryDecodeError> {
    let kind = request.kind;
    let schema = schema(kind).ok_or(EntryDecodeError::UnknownKind { kind })?;
    if request.flags & !FLAG_PREVIEW != 0
        || (request.flags & FLAG_PREVIEW != 0 && !previewable(kind))
    {
        return Err(EntryDecodeError::BadFlags);
    }
    if !name_ok(&request.principal) {
        return Err(EntryDecodeError::BadName);
    }
    let wrong = EntryDecodeError::WrongArguments { kind };
    let (head, rest) = request
        .args
        .split_at_checked(schema.fixed.len())
        .ok_or(wrong)?;
    if !head.iter().zip(schema.fixed).all(|(a, k)| k.accepts(a)) {
        return Err(wrong);
    }
    match schema.run {
        None if !rest.is_empty() => return Err(wrong),
        Some((kind, min, max)) => {
            if rest.len() < usize::from(min)
                || rest.len() > usize::from(max)
                || !rest.iter().all(|a| kind.accepts(a))
            {
                return Err(wrong);
            }
        }
        None => {}
    }
    for arg in &request.args {
        match arg {
            Arg::Name(n) if !name_ok(n) => return Err(EntryDecodeError::BadName),
            Arg::Text(t) if t.len() > REQUEST_TEXT_MAX => return Err(EntryDecodeError::BadText),
            _ => {}
        }
    }
    Ok(())
}

/// Writes `request` as the bytes of the specification, appended to `out`. Refuses a request that
/// is not well formed by the reason a decoder would give it.
pub fn encode_request(request: &EntryRequest, out: &mut Vec<u8>) -> Result<(), EntryEncodeError> {
    check(request).map_err(EntryEncodeError::NotWellFormed)?;
    let start = out.len();
    out.extend_from_slice(&REQUEST_MAGIC);
    out.extend_from_slice(&REQUEST_MAJOR.to_le_bytes());
    out.extend_from_slice(&REQUEST_MINOR.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&request.display_seq.to_le_bytes());
    out.extend_from_slice(&request.kind.to_le_bytes());
    out.extend_from_slice(&request.flags.to_le_bytes());
    out.extend_from_slice(&request.position.to_le_bytes());
    out.extend_from_slice(&request.principal);
    // `check` holds the count to the run limit of a kind, at most 128 + 1 here.
    out.push(u8::try_from(request.args.len()).unwrap_or(u8::MAX));
    for arg in &request.args {
        out.push(arg.tag());
        match arg {
            Arg::U8(v) => out.push(*v),
            Arg::U32(v) => out.extend_from_slice(&v.to_le_bytes()),
            Arg::I32(v) => out.extend_from_slice(&v.to_le_bytes()),
            Arg::U64(v) => out.extend_from_slice(&v.to_le_bytes()),
            Arg::Name(v) => out.extend_from_slice(v),
            Arg::Point { lat_e7, lon_e7 } => {
                out.extend_from_slice(&lat_e7.to_le_bytes());
                out.extend_from_slice(&lon_e7.to_le_bytes());
            }
            Arg::Text(t) => {
                out.push(u8::try_from(t.len()).unwrap_or(u8::MAX));
                out.extend_from_slice(t.as_bytes());
            }
        }
    }
    let len = out.len() - start;
    if len > REQUEST_MAX_LEN {
        out.truncate(start);
        return Err(EntryEncodeError::NotWellFormed(
            EntryDecodeError::LengthMismatch,
        ));
    }
    let len32 = u32::try_from(len).unwrap_or(u32::MAX).to_le_bytes();
    if let Some(slot) = out.get_mut(start + 8..start + 12) {
        slot.copy_from_slice(&len32);
    }
    Ok(())
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(n)?;
        let out = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(out)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }

    fn left(&self) -> usize {
        self.bytes.len().saturating_sub(self.at)
    }
}

/// Reads one request from `bytes`, which are exactly the request.
pub fn decode_request(bytes: &[u8]) -> Result<EntryRequest, EntryDecodeError> {
    use EntryDecodeError as E;
    if bytes.len() < REQUEST_HEADER_LEN {
        return Err(E::TooShort);
    }
    let mut r = Reader { bytes, at: 0 };
    if r.take(4) != Some(&REQUEST_MAGIC[..]) {
        return Err(E::BadMagic);
    }
    let major = r.array().map(u16::from_le_bytes).ok_or(E::TooShort)?;
    let minor: u16 = r.array().map(u16::from_le_bytes).ok_or(E::TooShort)?;
    if major != REQUEST_MAJOR {
        return Err(E::VersionNotSupported { found: major });
    }
    let len = r.array().map(u32::from_le_bytes).ok_or(E::TooShort)?;
    if usize::try_from(len) != Ok(bytes.len()) || bytes.len() > REQUEST_MAX_LEN {
        return Err(E::LengthMismatch);
    }
    let display_seq = r.array().map(u64::from_le_bytes).ok_or(E::TooShort)?;
    let kind = r.array().map(u16::from_le_bytes).ok_or(E::TooShort)?;
    let flags = r.array().map(u16::from_le_bytes).ok_or(E::TooShort)?;
    let position = r.array().map(u32::from_le_bytes).ok_or(E::TooShort)?;
    let principal = r.array().ok_or(E::TooShort)?;
    let count = r.array::<1>().ok_or(E::TooShort)?[0];
    let mut args = Vec::with_capacity(usize::from(count).min(r.left()));
    for _ in 0..count {
        let tag = r.array::<1>().ok_or(E::ArgsTruncated)?[0];
        let arg = match tag {
            1 => Arg::U8(r.array::<1>().ok_or(E::ArgsTruncated)?[0]),
            2 => Arg::U32(r.array().map(u32::from_le_bytes).ok_or(E::ArgsTruncated)?),
            3 => Arg::I32(r.array().map(i32::from_le_bytes).ok_or(E::ArgsTruncated)?),
            4 => Arg::U64(r.array().map(u64::from_le_bytes).ok_or(E::ArgsTruncated)?),
            5 => Arg::Name(r.array().ok_or(E::ArgsTruncated)?),
            6 => Arg::Point {
                lat_e7: r.array().map(i32::from_le_bytes).ok_or(E::ArgsTruncated)?,
                lon_e7: r.array().map(i32::from_le_bytes).ok_or(E::ArgsTruncated)?,
            },
            7 => {
                let n = usize::from(r.array::<1>().ok_or(E::ArgsTruncated)?[0]);
                let raw = r.take(n).ok_or(E::ArgsTruncated)?;
                if n > REQUEST_TEXT_MAX {
                    return Err(E::BadText);
                }
                Arg::Text(Text::from_wire(raw).ok_or(E::BadText)?)
            }
            tag => return Err(E::UnknownArgTag { tag }),
        };
        args.push(arg);
    }
    if r.left() != 0 && minor == REQUEST_MINOR {
        return Err(E::TrailingBytes);
    }
    let request = EntryRequest {
        display_seq,
        kind,
        flags,
        position,
        principal,
        args,
    };
    check(&request)?;
    Ok(request)
}
