//! The wire form of a message: printable upper case ASCII, one pair of parentheses, tokens
//! separated by single spaces (OA-IFC-005 to OA-IFC-007). The form is ours (it is modelled on the
//! NAM message layout of a mnemonic and fields in order, not on its bytes). One message has one
//! form: whatever [`decode`] accepts, [`encode`] reproduces byte for byte.
//!
//! ```text
//! (HOI KZMP KZDC 65536 131072 123 - DLH499 2543 KMSP CYOW KZMP 1 7 +45123456 -93123456 349 KZDC 42)
//!   kind from to from-connection to-connection number reference acid code dep dest
//!   offering-unit start count lat lon level unit sector
//! ```

use crate::message::{
    message_valid, padded_len, AckState, Body, FlightId, HandoffId, Header, Held, Holder, Kind,
    Message, Offer, Place, RefRule, RejectReason, Route, Target, ACID_BYTES, NUMBER_MODULUS,
};

/// The longest message, bytes.
pub const WIRE_MAX: usize = 192;
/// The most tokens a message has (the handoff request, 19).
const TOKENS_MAX: usize = 19;

/// Why a frame was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireError {
    Empty,
    TooLong,
    /// Not one pair of parentheses round the whole message.
    Parentheses,
    /// The first token is no mnemonic of ours.
    UnknownKind,
    /// A message of the kind has another number of tokens.
    TokenCount,
    /// The token at this place (0 is the mnemonic) is not what the kind needs.
    Token(u8),
    /// The message breaks a field rule (encode only).
    Invalid,
}

struct Writer {
    buf: [u8; WIRE_MAX],
    len: usize,
    full: bool,
}

impl Writer {
    fn byte(&mut self, b: u8) {
        match self.buf.get_mut(self.len) {
            Some(slot) => {
                *slot = b;
                self.len += 1;
            }
            None => self.full = true,
        }
    }

    fn token(&mut self, bytes: &[u8]) {
        self.byte(b' ');
        for &b in bytes {
            self.byte(b);
        }
    }

    /// A space and `value` in decimal with no leading zero.
    fn decimal(&mut self, value: u64) {
        self.byte(b' ');
        let mut digits = [0u8; 20];
        let mut rest = value;
        let mut n = 0;
        for slot in &mut digits {
            *slot = b'0' + (rest % 10) as u8;
            n += 1;
            rest /= 10;
            if rest == 0 {
                break;
            }
        }
        for &b in digits.iter().take(n).rev() {
            self.byte(b);
        }
    }

    /// The handoff's identity, three tokens, or three `-`.
    fn handoff(&mut self, id: Option<HandoffId>) {
        match id {
            Some(id) => {
                self.token(&id.unit);
                self.decimal(u64::from(id.session));
                self.decimal(u64::from(id.counter));
            }
            None => {
                self.token(b"-");
                self.token(b"-");
                self.token(b"-");
            }
        }
    }

    /// A space and the 32 hexadecimal digits of a GUFI, or `-` for none.
    fn gufi(&mut self, gufi: u128) {
        if gufi == 0 {
            self.token(b"-");
            return;
        }
        self.byte(b' ');
        for place in (0..32).rev() {
            let digit = ((gufi >> (4 * place)) & 0xF) as u8;
            self.byte(if digit < 10 {
                b'0' + digit
            } else {
                b'A' + digit - 10
            });
        }
    }

    /// The holder, `-` for not held, `0` for no owner known, `1` for another identity, `2` for
    /// another facility and `3` for a flight let go of; then the open offer as its unit, start and count, each `-` where there is none.
    fn held(&mut self, held: &Held) {
        match held.holder {
            Holder::NotHeld => self.token(b"-"),
            Holder::Nobody => self.token(b"0"),
            Holder::Unlike => self.token(b"1"),
            Holder::Another => self.token(b"2"),
            Holder::LetGo => self.token(b"3"),
            Holder::Unit(unit) => self.token(&unit),
        }
        match held.offer {
            Some(Offer { by, id: None }) => {
                self.token(&by);
                self.token(b"-");
                self.token(b"-");
            }
            offer => self.handoff(offer.and_then(|o| o.id)),
        }
    }

    /// A space and `value` in exactly `digits` digits of `radix`.
    fn fixed(&mut self, value: u32, digits: u32, radix: u32) {
        self.byte(b' ');
        for place in (0..digits).rev() {
            let digit = value / radix.pow(place) % radix;
            self.byte(b'0' + u8::try_from(digit).unwrap_or(0));
        }
    }

    /// A space, the sign and `value` in decimal with no leading zero.
    fn signed(&mut self, value: i32) {
        self.byte(b' ');
        self.byte(if value < 0 { b'-' } else { b'+' });
        let mut v = value.unsigned_abs();
        let mut digits = [0u8; 10];
        let mut n = 0;
        loop {
            if let Some(slot) = digits.get_mut(n) {
                *slot = b'0' + u8::try_from(v % 10).unwrap_or(0);
            }
            n += 1;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        for slot in digits.iter().take(n).rev() {
            self.byte(*slot);
        }
    }

    fn padded<const N: usize>(&mut self, text: &[u8; N]) {
        self.byte(b' ');
        for &b in text.iter().take(padded_len(text)) {
            self.byte(b);
        }
    }

    fn flight(&mut self, f: &FlightId) {
        self.padded(&f.acid);
        self.fixed(u32::from(f.code), 4, 8);
        self.token(&f.departure);
        self.token(&f.destination);
    }

    fn place(&mut self, p: &Place) {
        self.signed(p.lat_udeg);
        self.signed(p.lon_udeg);
        self.fixed(u32::from(p.level_100ft), 3, 10);
    }

    fn target(&mut self, t: &Target) {
        self.token(&t.unit);
        self.token(&t.sector);
    }
}

/// The message as bytes in `out`, and their number.
pub fn encode(m: &Message, out: &mut [u8; WIRE_MAX]) -> Result<usize, WireError> {
    if !message_valid(m) {
        return Err(WireError::Invalid);
    }
    let mut w = Writer {
        buf: [0; WIRE_MAX],
        len: 0,
        full: false,
    };
    w.byte(b'(');
    for &b in m.body.kind().mnemonic().as_bytes() {
        w.byte(b);
    }
    w.token(&m.header.from);
    w.token(&m.header.to);
    w.decimal(m.header.from_generation);
    match m.header.to_generation {
        Some(g) => w.decimal(g),
        None => w.token(b"-"),
    }
    w.fixed(u32::from(m.header.number), 3, 10);
    match m.header.reference {
        Some(r) => w.fixed(u32::from(r), 3, 10),
        None => w.token(b"-"),
    }
    encode_body(&mut w, &m.body);
    w.byte(b')');
    if w.full {
        return Err(WireError::TooLong);
    }
    *out = w.buf;
    Ok(w.len)
}

fn encode_body(w: &mut Writer, body: &Body) {
    match body {
        Body::Plan {
            flight,
            aircraft,
            boundary_fix,
            estimate_min,
            level_100ft,
            route,
        } => {
            w.flight(flight);
            w.padded(aircraft);
            w.padded(boundary_fix);
            w.fixed(
                u32::from(*estimate_min / 60 * 100 + *estimate_min % 60),
                4,
                10,
            );
            w.fixed(u32::from(*level_100ft), 3, 10);
            w.token(route.as_bytes());
        }
        Body::HandoffInitiate { flight, id, at, to } => {
            w.flight(flight);
            w.handoff(Some(*id));
            w.place(at);
            w.target(to);
        }
        Body::PointOutRequest { flight, at, to } => {
            w.flight(flight);
            w.place(at);
            w.target(to);
        }
        Body::HandoffAccept { flight, id, by: t }
        | Body::HandoffRetract {
            flight,
            id,
            from: t,
        } => {
            w.flight(flight);
            w.handoff(Some(*id));
            w.target(t);
        }
        Body::HandoffConfirm { flight, id } | Body::HandoffFail { flight, id } => {
            w.flight(flight);
            w.handoff(Some(*id));
        }
        Body::PointOutApprove { flight, by: t } | Body::PointOutRefuse { flight, by: t } => {
            w.flight(flight);
            w.target(t);
        }
        Body::PointOutCancel { flight } => w.flight(flight),
        Body::Ack { state, routed, id } => {
            w.token(&[b'0' + state.digit()]);
            match routed {
                Some(t) => w.target(t),
                None => {
                    w.token(b"-");
                    w.token(b"-");
                }
            }
            w.handoff(*id);
        }
        Body::Reject { reason, id } => {
            w.fixed(u32::from(reason.code()), 2, 10);
            w.handoff(*id);
        }
        Body::Alive { heard } => match heard {
            Some(n) => w.fixed(u32::from(*n), 3, 10),
            None => w.token(b"-"),
        },
        Body::Holding {
            gufi,
            flight,
            count,
            held,
        } => {
            w.gufi(*gufi);
            w.flight(flight);
            w.decimal(u64::from(*count));
            w.held(held);
        }
        Body::LinkRequest | Body::LinkAnswer => {}
    }
}

/// The tokens of one message, the mnemonic first.
struct Tokens<'a> {
    list: [&'a [u8]; TOKENS_MAX],
    n: usize,
}

fn split(bytes: &[u8]) -> Result<Tokens<'_>, WireError> {
    if bytes.is_empty() {
        return Err(WireError::Empty);
    }
    if bytes.len() > WIRE_MAX {
        return Err(WireError::TooLong);
    }
    let inner = bytes
        .strip_prefix(b"(")
        .and_then(|rest| rest.strip_suffix(b")"))
        .ok_or(WireError::Parentheses)?;
    let mut t = Tokens {
        list: [&[]; TOKENS_MAX],
        n: 0,
    };
    for token in inner.split(|&b| b == b' ') {
        let slot = t.list.get_mut(t.n).ok_or(WireError::TokenCount)?;
        if token.is_empty() {
            return Err(WireError::Token(u8::try_from(t.n).unwrap_or(u8::MAX)));
        }
        *slot = token;
        t.n += 1;
    }
    Ok(t)
}

struct Reader<'a, 'b> {
    t: &'b Tokens<'a>,
    at: usize,
}

impl<'a> Reader<'a, '_> {
    fn bad(&self) -> WireError {
        WireError::Token(u8::try_from(self.at.saturating_sub(1)).unwrap_or(u8::MAX))
    }

    fn next(&mut self) -> Result<&'a [u8], WireError> {
        let token = self
            .t
            .list
            .get(self.at)
            .copied()
            .filter(|_| self.at < self.t.n);
        self.at += 1;
        token.ok_or(WireError::TokenCount)
    }

    fn fixed(&mut self, digits: usize, radix: u32) -> Result<u32, WireError> {
        let token = self.next()?;
        if token.len() != digits {
            return Err(self.bad());
        }
        let mut value = 0u32;
        for &b in token {
            let d = char::from(b).to_digit(radix).ok_or_else(|| self.bad())?;
            value = value * radix + d;
        }
        Ok(value)
    }

    fn signed(&mut self) -> Result<i32, WireError> {
        let token = self.next()?;
        let (negative, digits) = match token.split_first() {
            Some((b'+', rest)) => (false, rest),
            Some((b'-', rest)) => (true, rest),
            _ => return Err(self.bad()),
        };
        let canonical = !digits.is_empty()
            && digits.len() <= 9
            && digits.iter().all(u8::is_ascii_digit)
            && (digits.len() == 1 || digits.first() != Some(&b'0'))
            && !(negative && digits == b"0");
        if !canonical {
            return Err(self.bad());
        }
        let mut value = 0i32;
        for &b in digits {
            value = value * 10 + i32::from(b - b'0');
        }
        Ok(if negative { -value } else { value })
    }

    fn padded<const N: usize>(&mut self, min: usize) -> Result<[u8; N], WireError> {
        let token = self.next()?;
        let mut out = [0u8; N];
        if token.len() < min || token.len() > N {
            return Err(self.bad());
        }
        for (slot, &b) in out.iter_mut().zip(token) {
            *slot = b;
        }
        if token.iter().all(|&b| b != 0) && crate::message::padded_valid(&out, min) {
            Ok(out)
        } else {
            Err(self.bad())
        }
    }

    fn unit(&mut self) -> Result<[u8; 4], WireError> {
        let token = self.next()?;
        let unit: [u8; 4] = token.try_into().map_err(|_| self.bad())?;
        if crate::message::unit_valid(&unit) {
            Ok(unit)
        } else {
            Err(self.bad())
        }
    }

    fn sector(&mut self) -> Result<[u8; 2], WireError> {
        let token = self.next()?;
        let sector: [u8; 2] = token.try_into().map_err(|_| self.bad())?;
        if crate::message::sector_valid(&sector) {
            Ok(sector)
        } else {
            Err(self.bad())
        }
    }

    fn flight(&mut self) -> Result<FlightId, WireError> {
        Ok(FlightId {
            acid: self.padded::<ACID_BYTES>(2)?,
            code: u16::try_from(self.fixed(4, 8)?).map_err(|_| self.bad())?,
            departure: self.unit()?,
            destination: self.unit()?,
        })
    }

    fn place(&mut self) -> Result<Place, WireError> {
        Ok(Place {
            lat_udeg: self.signed()?,
            lon_udeg: self.signed()?,
            level_100ft: u16::try_from(self.fixed(3, 10)?).map_err(|_| self.bad())?,
        })
    }

    fn target(&mut self) -> Result<Target, WireError> {
        Ok(Target {
            unit: self.unit()?,
            sector: self.sector()?,
        })
    }

    fn decimal(&mut self) -> Result<u64, WireError> {
        let token = self.next()?;
        let canonical = !token.is_empty()
            && token.len() <= 20
            && token.iter().all(u8::is_ascii_digit)
            && (token.len() == 1 || token.first() != Some(&b'0'));
        if !canonical {
            return Err(self.bad());
        }
        token
            .iter()
            .try_fold(0u64, |value, &b| {
                value.checked_mul(10)?.checked_add(u64::from(b - b'0'))
            })
            .ok_or_else(|| self.bad())
    }

    fn handoff(&mut self) -> Result<HandoffId, WireError> {
        Ok(HandoffId {
            unit: self.unit()?,
            session: u32::try_from(self.decimal()?).map_err(|_| self.bad())?,
            counter: u32::try_from(self.decimal()?).map_err(|_| self.bad())?,
        })
    }

    /// An identity or three `-`.
    fn handoff_or_none(&mut self) -> Result<Option<HandoffId>, WireError> {
        let none = (0..3).all(|i| self.t.list.get(self.at + i) == Some(&&b"-"[..]));
        if none {
            self.at += 3;
            Ok(None)
        } else {
            self.handoff().map(Some)
        }
    }

    /// Whether the next token is `-`, which is then read.
    fn none(&mut self) -> bool {
        let none = self.t.list.get(self.at) == Some(&&b"-"[..]);
        self.at += usize::from(none);
        none
    }

    fn gufi(&mut self) -> Result<u128, WireError> {
        if self.none() {
            return Ok(0);
        }
        let token = self.next()?;
        let mut value = 0u128;
        for &b in token {
            let digit = match b {
                b'0'..=b'9' => b - b'0',
                b'A'..=b'F' => b - b'A' + 10,
                _ => return Err(self.bad()),
            };
            value = (value << 4) | u128::from(digit);
        }
        if token.len() == 32 && value != 0 {
            Ok(value)
        } else {
            Err(self.bad())
        }
    }

    fn held(&mut self) -> Result<Held, WireError> {
        let holder = match self.t.list.get(self.at) {
            Some(&b"-") => Some(Holder::NotHeld),
            Some(&b"0") => Some(Holder::Nobody),
            Some(&b"1") => Some(Holder::Unlike),
            Some(&b"2") => Some(Holder::Another),
            Some(&b"3") => Some(Holder::LetGo),
            _ => None,
        };
        let holder = match holder {
            Some(holder) => {
                self.at += 1;
                holder
            }
            None => Holder::Unit(self.unit()?),
        };
        // An offer with no identity is its unit and two `-`.
        let bare = self.t.list.get(self.at) != Some(&&b"-"[..])
            && (1..3).all(|i| self.t.list.get(self.at + i) == Some(&&b"-"[..]));
        let offer = if bare {
            let by = self.unit()?;
            self.at += 2;
            Some(Offer { by, id: None })
        } else {
            self.handoff_or_none()?.map(|id| Offer {
                by: id.unit,
                id: Some(id),
            })
        };
        Ok(Held { holder, offer })
    }

    fn number(&mut self) -> Result<u16, WireError> {
        let value = self.fixed(3, 10)?;
        u16::try_from(value)
            .ok()
            .filter(|n| *n < NUMBER_MODULUS)
            .ok_or_else(|| self.bad())
    }
}

fn header(r: &mut Reader<'_, '_>, kind: Kind) -> Result<Header, WireError> {
    let from = r.unit()?;
    let to = r.unit()?;
    let from_generation = r.decimal()?;
    let to_generation = match r.t.list.get(r.at) {
        Some(&b"-") => {
            r.at += 1;
            None
        }
        _ => Some(r.decimal()?),
    };
    let number = r.number()?;
    let reference = match r.t.list.get(r.at) {
        Some(&b"-") => {
            r.at += 1;
            None
        }
        _ => Some(r.number()?),
    };
    let allowed = match kind.reference_rule() {
        RefRule::Required => reference.is_some(),
        RefRule::Optional => true,
        RefRule::Absent => reference.is_none(),
    };
    if !allowed {
        return Err(WireError::Token(6));
    }
    Ok(Header {
        from,
        to,
        number,
        reference,
        from_generation,
        to_generation,
    })
}

/// The number of tokens a message of the kind has, the mnemonic and the header included.
const fn token_count(kind: Kind) -> usize {
    match kind {
        Kind::HandoffInitiate => 19,
        Kind::Plan | Kind::PointOutRequest => 16,
        Kind::HandoffAccept | Kind::HandoffRetract => 16,
        Kind::HandoffConfirm | Kind::HandoffFail => 14,
        Kind::PointOutApprove | Kind::PointOutRefuse => 13,
        Kind::PointOutCancel => 11,
        Kind::Ack => 13,
        Kind::Reject => 11,
        Kind::Alive => 8,
        Kind::Holding => 17,
        Kind::LinkRequest | Kind::LinkAnswer => 7,
    }
}

/// The message in `bytes`, or why it is refused. Nothing is repaired.
pub fn decode(bytes: &[u8]) -> Result<Message, WireError> {
    let tokens = split(bytes)?;
    let first = tokens.list.first().copied().unwrap_or(&[]);
    let kind = Kind::from_mnemonic(first).ok_or(WireError::UnknownKind)?;
    if tokens.n != token_count(kind) {
        return Err(WireError::TokenCount);
    }
    let mut r = Reader { t: &tokens, at: 1 };
    let header = header(&mut r, kind)?;
    let body = decode_body(&mut r, kind)?;
    let message = Message { header, body };
    if r.at != tokens.n || !message_valid(&message) {
        return Err(WireError::Invalid);
    }
    Ok(message)
}

fn decode_body(r: &mut Reader<'_, '_>, kind: Kind) -> Result<Body, WireError> {
    Ok(match kind {
        Kind::Plan => {
            let flight = r.flight()?;
            let aircraft = r.padded::<4>(2)?;
            let boundary_fix = r.padded::<5>(2)?;
            let hhmm = r.fixed(4, 10)?;
            let (hours, minutes) = (hhmm / 100, hhmm % 100);
            if hours > 23 || minutes > 59 {
                return Err(r.bad());
            }
            let level_100ft = u16::try_from(r.fixed(3, 10)?).map_err(|_| r.bad())?;
            let route = Route::new(r.next()?).ok_or_else(|| r.bad())?;
            Body::Plan {
                flight,
                aircraft,
                boundary_fix,
                estimate_min: u16::try_from(hours * 60 + minutes).map_err(|_| r.bad())?,
                level_100ft,
                route,
            }
        }
        Kind::HandoffInitiate => Body::HandoffInitiate {
            flight: r.flight()?,
            id: r.handoff()?,
            at: r.place()?,
            to: r.target()?,
        },
        Kind::PointOutRequest => Body::PointOutRequest {
            flight: r.flight()?,
            at: r.place()?,
            to: r.target()?,
        },
        Kind::HandoffAccept => Body::HandoffAccept {
            flight: r.flight()?,
            id: r.handoff()?,
            by: r.target()?,
        },
        Kind::HandoffConfirm => Body::HandoffConfirm {
            flight: r.flight()?,
            id: r.handoff()?,
        },
        Kind::HandoffFail => Body::HandoffFail {
            flight: r.flight()?,
            id: r.handoff()?,
        },
        Kind::HandoffRetract => Body::HandoffRetract {
            flight: r.flight()?,
            id: r.handoff()?,
            from: r.target()?,
        },
        Kind::PointOutApprove => Body::PointOutApprove {
            flight: r.flight()?,
            by: r.target()?,
        },
        Kind::PointOutRefuse => Body::PointOutRefuse {
            flight: r.flight()?,
            by: r.target()?,
        },
        Kind::PointOutCancel => Body::PointOutCancel {
            flight: r.flight()?,
        },
        Kind::Ack => decode_ack(r)?,
        Kind::Reject => {
            let code = u8::try_from(r.fixed(2, 10)?).map_err(|_| r.bad())?;
            Body::Reject {
                reason: RejectReason::from_code(code).ok_or_else(|| r.bad())?,
                id: r.handoff_or_none()?,
            }
        }
        Kind::Holding => Body::Holding {
            gufi: r.gufi()?,
            flight: r.flight()?,
            count: u32::try_from(r.decimal()?).map_err(|_| r.bad())?,
            held: r.held()?,
        },
        Kind::LinkRequest => Body::LinkRequest,
        Kind::LinkAnswer => Body::LinkAnswer,
        Kind::Alive => Body::Alive {
            heard: match r.t.list.get(r.at) {
                Some(&b"-") => {
                    r.at += 1;
                    None
                }
                _ => Some(r.number()?),
            },
        },
    })
}

fn decode_ack(r: &mut Reader<'_, '_>) -> Result<Body, WireError> {
    let digit = r.next()?;
    let state = match digit {
        [d] => AckState::from_digit(d.wrapping_sub(b'0')),
        _ => None,
    }
    .ok_or_else(|| r.bad())?;
    let routed = match (r.t.list.get(r.at), r.t.list.get(r.at + 1)) {
        (Some(&b"-"), Some(&b"-")) => {
            r.at += 2;
            None
        }
        _ => Some(r.target()?),
    };
    Ok(Body::Ack {
        state,
        routed,
        id: r.handoff_or_none()?,
    })
}

/// The header of a frame whose header is sound, though its body may not be: what a receiver needs
/// to answer a message it cannot read with a [`Kind::Reject`]. A statement is not answered so and
/// has none here: its number is not one of the exchanges'.
pub fn peek_header(bytes: &[u8]) -> Option<Header> {
    let tokens = split(bytes).ok()?;
    let kind = Kind::from_mnemonic(tokens.list.first()?)?;
    if kind == Kind::Holding {
        return None;
    }
    let mut r = Reader { t: &tokens, at: 1 };
    header(&mut r, kind).ok()
}
