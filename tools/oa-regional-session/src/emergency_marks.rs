//! The emergencies a controller has marked, and their details (shell, OA-CA-094 to 100). A pilot
//! may declare an emergency by voice and squawk nothing (JO 7110.65BB 10-1-1 c, 10-2-5 a); the mark
//! is the third source of the emergency, beside the Mode 3/A code and the ADS-B status
//! (`oa_track_core::emergency::with_stated`). What 10-2-1 asks to be obtained once is held with it.
//!
//! * A mark is on the **aircraft**: the track it was entered on. While that track is live only a
//!   controller's `EMERGENCY_MOVE` moves it. A join, a drop, a tag, a swap, a refile, a closed
//!   flight or a stale feed does not.
//! * The flight tied to the aircraft gives the label. When the label of a marked aircraft changes,
//!   or its flight is dropped from it, the mark stays and the controller is told until it is
//!   checked (`E3 NOW <new>, WAS <old>: CHECK AIRCRAFT`).
//! * One rule in every picture, shown, withheld, raw or recovered: a mark is on a track only
//!   while the tracker holds that track. When it comes off, for whatever reason, the controller is
//!   told (`E3 OFF TRACK <time>: FIND AIRCRAFT`) until he acknowledges it or the mark is on a
//!   track again; several at once are told as one line with their count, and acknowledged by one
//!   entry. Entry is the same: a track the tracker holds can be marked whether it is shown or not.
//! * A notice is cleared only by a controller who names the mark, and only once it has stood for
//!   [`READ_AFTER_NS`].
//! * A flight another facility has without the emergency is a voice pass due, a record of its own
//!   under that flight's name: it stands, whatever the mark is moved or retagged to, until the
//!   sender says it is passed or the flight is back.
//! * A mark with no track is listed with its last reported position, altitude and time. It goes back on a
//!   track by itself only when all of these hold: it was last seen under [`FOUND_WITHIN_NS`] ago;
//!   exactly one held track has its address or its flight; the match is an ICAO address or that
//!   flight (a key alone is never a fit); the track says the callsign its aircraft had said, and
//!   no flight tied to it says another; it is within reach; and no other mark is on it or fits it.
//!   It is then told until checked, as is the first tie of a mark that never had a track. Otherwise
//!   the list names the track it may be, or how many, worked out anew each frame, and only a
//!   controller moves it.
//! * Silence is not agreeing: a track that has said no callsign yet does not take the mark, which
//!   waits for it at most [`WAITS_WITHIN_NS`]. What a track says is the callsign it holds: the
//!   last its reports named, which a report without one leaves standing (OA-REG-085). An aircraft
//!   that never said one is known by the callsign of its flight, when a track says that. With no
//!   flight nothing identifies it, and its mark never goes on a track by itself.
//! * A pilot can be marked by his callsign, with a flight plan, with none, or with several of
//!   that name: the mark is then tied to none and asks which. The mark with a flight goes on the
//!   first track the flight is tied to that says its callsign, or that a controller tagged it to;
//!   a typed name goes on a track only by a controller's move.
//!   Two marks that come to point to one aircraft, or only to one name, each say the other;
//!   nothing merges them.
//! * Nothing ends a mark but a controller. A controller marks one aircraft once (two marks the
//!   radar fusion's rename brings to one track both stay), and the table holds
//!   [`MAX_EMERGENCIES`]; a mark past either is refused by name and none is dropped.
//! * Every command is applied to a copy of the table, recorded ([`crate::alert_control`]) and
//!   replayed from the input log. With the entry records deferred, one that adds to a mark or keeps
//!   it takes effect at once, and one that takes something away waits for its record
//!   ([`AlertControlRequest::at_once`], OA-REG-116).

use crate::alert_control::AlertControlRequest;
pub(crate) use bytes::{emergency_table_decode, emergency_table_encode};
use oa_track_core::RADAR_KEY_BASE;

mod bytes;

/// The most emergencies held at once. Our own choice: more than a position works at one time, and
/// an emergency is ended by a controller, so a full table is one that has not been tidied.
pub const MAX_EMERGENCIES: usize = oa_display_interface::EMERGENCIES_MAX;
/// A mark goes back on a track by itself only when its aircraft was last seen under this long ago.
/// Our own choice: the longer the gap, the more other aircraft are within reach.
pub const FOUND_WITHIN_NS: i64 = 300 * 1_000_000_000;
/// The longest a mark is said to wait for the track it may be to say its callsign. A track that has
/// not is still not taken after it: the list says which it may be, and a controller decides. Our
/// own choice.
pub const WAITS_WITHIN_NS: i64 = FOUND_WITHIN_NS;
/// A notice raised less than this before an entry has not been read by it, and stays. Our own
/// choice: a line is read and the entry typed in no less.
pub const READ_AFTER_NS: i64 = 2 * 1_000_000_000;
/// The most voice passes held due.
pub const MAX_PASSES: usize = MAX_EMERGENCIES;
/// The most characters of the nature of an emergency and of the pilot's desires: the entry
/// request's longest text.
pub const DETAIL_TEXT_MAX: usize = oa_display_interface::REQUEST_TEXT_MAX;
/// The most fuel that can be stated, minutes (a day).
pub const MAX_FUEL_MINUTES: u32 = oa_display_interface::EMERGENCY_FUEL_MAX;
/// The most persons on board that can be stated.
pub const MAX_PERSONS: u32 = oa_display_interface::EMERGENCY_PERSONS_MAX;

/// The refusals. Each is a row of `docs/operations/messages.toml`.
pub const FULL: &str =
    "EMERGENCY refused: 32 emergencies are held; end one with EMERGENCY_END, then mark this one";
/// The refusal of a second mark of one aircraft, after `E<n>`, the number of the first.
pub const ALREADY_MARKED: &str =
    "EMERGENCY refused: the aircraft already has this emergency; enter its details by that number:";
/// The refusal of a name given again that says no one flight, with the number of the mark that has
/// it: the pilot may be another. The first where flights have the name, the second where none has.
pub const NAME_MARKED: &str =
    "EMERGENCY refused: E{id} has that name; SELECT the other and enter EMERGENCY, or add E{id}'s plan number first";
pub const NAME_MARKED_NO_PLAN: &str =
    "EMERGENCY refused: E{id} has that name and no flight plan; for another aircraft SELECT it and enter EMERGENCY";
pub const NO_SUCH_TRACK: &str = "EMERGENCY refused: no track has that key";
pub const TRACKER_FAILED: &str =
    "EMERGENCY refused: the tracker has failed: use EMERGENCY_FLIGHT <callsign>";
pub const WRONG_AIRCRAFT: &str =
    "EMERGENCY_END refused: not on the selected aircraft; add its callsign or key after the number";
pub const NOTHING_TO_CHECK: &str =
    "EMERGENCY_CHECKED refused: that emergency has no change of aircraft to check";
pub const NOTHING_TO_PASS: &str =
    "EMERGENCY_PASSED refused: that emergency is not waiting to be passed by voice";
pub const NOT_THE_SENDER: &str =
    "EMERGENCY_PASSED refused: only the position that handed the flight off can say it has passed it";
/// Why an entry that waited for its record is refused when its aircraft is called something else
/// than the record says: the controller named, or had read, the callsign before.
pub const RENAMED: &str =
    "the callsign of E{id} changed from {was} to {now} while the command was recording; enter it again";
pub const BAD_TYPE: &str =
    "EMERGENCY_TYPE takes a type designator of 2 to 4 capital letters and digits; enter it again";
pub const NO_SUCH_EMERGENCY: &str =
    "no marked emergency has that number; check the number in the emergency list";
pub const BAD_TEXT: &str =
    "EMERGENCY text takes 1 to 32 of capital letters, digits, space and . , - /; enter it again";
pub const BAD_FUEL: &str = "EMERGENCY_FUEL takes the minutes of fuel remaining, 0 to 1440";
pub const BAD_PERSONS: &str = "EMERGENCY_PERSONS takes the persons on board, 0 to 999";
pub const NUMBERS_EXHAUSTED: &str = "emergency numbers are exhausted; REPORT TO TECHNICIAN";

/// The number of the mark that was held already, of a refusal that is for that, `None` for a
/// refusal of any other kind.
pub(crate) fn held_already(refusal: &str) -> Option<u32> {
    let (first, name) = (ALREADY_MARKED, "EMERGENCY refused: ");
    let after = refusal.strip_prefix(first).map(str::trim_start);
    let number = after.or_else(|| refusal.strip_prefix(name))?;
    let digits = number.strip_prefix('E')?;
    let end = digits.bytes().take_while(u8::is_ascii_digit).count();
    digits.get(..end)?.parse().ok()
}

/// The text of the line `word` of a record's details, `None` for a record without one.
fn line_of<'a>(details: &'a str, word: &str) -> Option<&'a str> {
    details
        .lines()
        .find_map(|line| line.strip_prefix(word)?.strip_prefix('\t'))
}

/// A detail's text: the fixed character set, at most [`DETAIL_TEXT_MAX`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DetailText {
    bytes: [u8; DETAIL_TEXT_MAX],
    len: u8,
}

impl DetailText {
    /// `text`, or `None` when it is empty, too long or holds a byte outside the set: capital
    /// letters, digits, space, full stop, comma, hyphen and stroke.
    pub fn new(text: &[u8]) -> Option<Self> {
        let set = |b: &u8| b.is_ascii_uppercase() || b.is_ascii_digit() || b" .,-/".contains(b);
        if text.is_empty() || text.len() > DETAIL_TEXT_MAX || !text.iter().all(set) {
            return None;
        }
        let mut bytes = [0; DETAIL_TEXT_MAX];
        bytes.get_mut(..text.len())?.copy_from_slice(text);
        Some(Self {
            bytes,
            len: u8::try_from(text.len()).ok()?,
        })
    }

    pub fn as_bytes(&self) -> &[u8] {
        self.bytes.get(..usize::from(self.len)).unwrap_or(&[])
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(self.as_bytes()).unwrap_or("")
    }
}

/// An aircraft type designator a controller states: 2 to 4 of `A` to `Z` and `0` to `9`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TypeName([u8; 4]);

impl TypeName {
    pub fn new(text: &[u8]) -> Option<Self> {
        let set = |b: &u8| b.is_ascii_uppercase() || b.is_ascii_digit();
        if !(2..=4).contains(&text.len()) || !text.iter().all(set) {
            return None;
        }
        let mut bytes = [0; 4];
        bytes.get_mut(..text.len())?.copy_from_slice(text);
        Some(Self(bytes))
    }

    pub fn as_str(&self) -> &str {
        let len = self.0.iter().take_while(|b| **b != 0).count();
        core::str::from_utf8(self.0.get(..len).unwrap_or(&[])).unwrap_or("")
    }
}

/// One detail a controller states, and its value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Detail {
    Nature(DetailText),
    Wishes(DetailText),
    FuelMinutes(u32),
    Persons(u32),
    Type(TypeName),
}

/// A detail's name, to set it back to not obtained.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetailField {
    Nature,
    Wishes,
    FuelMinutes,
    Persons,
    Type,
}

impl DetailField {
    /// The word a controller enters, which the audit record keeps.
    pub fn word(self) -> &'static str {
        match self {
            Self::Nature => "NATURE",
            Self::Wishes => "DESIRES",
            Self::FuelMinutes => "FUEL",
            Self::Persons => "PERSONS",
            Self::Type => "TYPE",
        }
    }

    pub const ALL: [Self; 5] = [
        Self::Nature,
        Self::Wishes,
        Self::FuelMinutes,
        Self::Persons,
        Self::Type,
    ];
}

impl Detail {
    /// The detail's name in the audit record.
    pub(crate) fn word(&self) -> &'static str {
        match self {
            Self::Nature(_) => "nature",
            Self::Wishes(_) => "pilot_desires",
            Self::FuelMinutes(_) => "fuel_minutes",
            Self::Persons(_) => "persons",
            Self::Type(_) => "aircraft_type",
        }
    }

    pub(crate) fn value_text(&self) -> String {
        match self {
            Self::Nature(t) | Self::Wishes(t) => t.as_str().to_owned(),
            Self::FuelMinutes(v) | Self::Persons(v) => v.to_string(),
            Self::Type(t) => t.as_str().to_owned(),
        }
    }

    /// Which detail it is.
    pub(crate) fn field(&self) -> DetailField {
        match self {
            Self::Nature(_) => DetailField::Nature,
            Self::Wishes(_) => DetailField::Wishes,
            Self::FuelMinutes(_) => DetailField::FuelMinutes,
            Self::Persons(_) => DetailField::Persons,
            Self::Type(_) => DetailField::Type,
        }
    }

    /// The refusal for a number out of range.
    fn check(&self) -> Result<(), &'static str> {
        match self {
            Self::FuelMinutes(v) if *v > MAX_FUEL_MINUTES => Err(BAD_FUEL),
            Self::Persons(v) if *v > MAX_PERSONS => Err(BAD_PERSONS),
            _ => Ok(()),
        }
    }
}

/// A value, when it was stated and by which position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stated<T> {
    pub value: T,
    pub at_ns: i64,
    pub by: [u8; 8],
}

/// Where the aircraft was last, and when.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    pub lat_e7: i32,
    pub lon_e7: i32,
    pub alt_ft: i32,
    /// The 95 % position error of the track there.
    pub r95_mm: u32,
    pub at_ns: i64,
}

impl Position {
    /// The position of a flight marked while on no track.
    pub const UNKNOWN: Self = Self {
        lat_e7: 0,
        lon_e7: 0,
        alt_ft: oa_track_core::NONE_I32,
        r95_mm: 0,
        at_ns: i64::MIN,
    };

    pub fn known(&self) -> bool {
        self.at_ns != i64::MIN
    }
}

/// The word that one flight of a mark has to be passed by voice to the facility it is handed
/// to, which the link does not give the emergency to (OA-CA-099).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VoicePass {
    /// The mark's number.
    pub mark: u32,
    pub flight: u128,
    /// The flight's callsign, by which it is passed, whatever the mark is now called.
    pub callsign: [u8; 8],
    pub to: [u8; 8],
    pub sender: [u8; 8],
}

impl VoicePass {
    /// Whether it is of the mark `id`, and of the flight `callsign` where one is given.
    fn is_named(&self, id: u32, callsign: &[u8; 8]) -> bool {
        let named = name_text(callsign);
        self.mark == id && (named.is_empty() || name_text(&self.callsign) == named)
    }
}

/// Where the flight of a mark stands with its handoff, as the flight table has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handoff {
    /// The position `0` of this facility owns it and no handoff out of the facility is offered.
    Kept([u8; 8]),
    /// It is offered to another facility, or that facility has it from one of our positions.
    Away { to: [u8; 8], sender: [u8; 8] },
    /// The facility `to` owns it and no handoff says whose it was: what a take leaves.
    Outside { to: [u8; 8] },
    /// The flight table does not say.
    Unknown,
}

/// What a mark's line says that a controller clears: off its track since, the label it had
/// before and has now, and on a track by itself since.
pub type Noticed = (Option<i64>, Option<([u8; 8], [u8; 8])>, Option<i64>);

/// One marked emergency.
// A7.2: cold struct, size guard waived; at most 32.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarkedEmergency {
    /// Its number, from 1, never given again.
    pub id: u32,
    /// The track it is on; `None` while the session cannot say which track is the aircraft.
    pub on: Option<u32>,
    /// The key of the last track it was on, 0 for one marked while on no track.
    pub key: u32,
    /// The aircraft's Mode S address, where a track of it has had one.
    pub address: Option<u32>,
    /// The flight that gives the label, `None` for none.
    pub flight: Option<u128>,
    /// The callsign of the label, all zero for none.
    pub callsign: [u8; 8],
    /// What the aircraft itself last said it is called on a track the mark was on, all zero for
    /// nothing yet: what a track has to say for the mark to go on it by itself.
    pub said: [u8; 8],
    /// The label's callsign before a change the controller has not checked.
    pub was: Option<[u8; 8]>,
    pub marked_ns: i64,
    pub marked_by: [u8; 8],
    pub position: Position,
    /// When it came off a track, until that is acknowledged or it is on a track again.
    pub off_ns: Option<i64>,
    /// When it went on a track by itself, until checked.
    pub found_ns: Option<i64>,
    /// That was its first track, not one found again.
    pub first: bool,
    /// With no track: the live tracks that have its address or its flight, none of which could be
    /// taken for it.
    pub possible: u8,
    /// With no track: the one live track it may be, for the controller to move it to.
    pub may_be: Option<u32>,
    /// It would go on that track if that said its callsign, and it has said none or its newest
    /// report is not read: it waits for the next, for [`WAITS_WITHIN_NS`] from the frame
    /// [`MarkedEmergency::waits_from_ns`].
    pub waits: bool,
    pub waits_from_ns: Option<i64>,
    /// Another mark that points to the same aircraft.
    pub shares: Option<u32>,
    /// Another mark of the same name, where none points to the same aircraft.
    pub namesake: Option<u32>,
    /// With no flight: how many flight plans have the name entered, none of them said to be it.
    pub plans: u8,
    /// The code of the radio failure or lost link its track last stated, 0 for none (OA-CA-096).
    pub unheard: u16,
    /// The notices [`EmergencyTable::checked`] clears, as the last frame carried them, and the
    /// time of the first frame that carried them so.
    pub noticed: Noticed,
    pub noticed_ns: i64,
    /// The last position of this facility seen to own its flight: the sender, should another
    /// facility have it at the next frame (OA-CA-099).
    pub held_by: Option<[u8; 8]>,
    /// The flight of the mark its sender has said it passed, and to whom.
    pub told: Option<(u128, [u8; 8])>,
    pub nature: Option<Stated<DetailText>>,
    pub wishes: Option<Stated<DetailText>>,
    pub fuel: Option<Stated<u32>>,
    pub persons: Option<Stated<u32>>,
    pub aircraft_type: Option<Stated<TypeName>>,
}

/// One flight the frame's corroborated views tie to a track.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Link {
    pub key: u32,
    pub gufi: u128,
    pub callsign: [u8; 8],
}

/// A live track.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveTrack {
    pub position: Position,
    pub callsign: [u8; 8],
    /// The code of the radio failure or lost link it states, 0 for none.
    pub unheard: u16,
    /// Its last report was not read, or said another callsign than the one before: what the
    /// aircraft says now is not known until its next report.
    pub unread: bool,
}

/// The flights a callsign entered stands for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Called {
    /// The one flight it is, `None` for none or where the entry cannot say which.
    pub flight: Option<u128>,
    /// The plan number of that flight, all zero for none.
    pub plan: [u8; 12],
    /// With no flight, how many have the name: none, or too many to say.
    pub plans: u8,
}

/// What the table reads of the session at a command or a frame.
pub struct Facts<'a> {
    /// The flight of each track the session ties one to.
    pub links: &'a [Link],
    /// The track of a key, `None` for one the tracker does not hold.
    pub track: &'a dyn Fn(u32) -> Option<LiveTrack>,
    /// The controller's track entries for a key: whether it is dropped or left untagged, and the
    /// flight it is tagged to.
    pub control: &'a dyn Fn(u32) -> (bool, Option<u128>),
    /// Whether a flight is over: closed, cancelled or gone from the table.
    pub closed: &'a dyn Fn(u128) -> bool,
    /// For a mark by a callsign: what the flight table has of that name.
    pub called: Called,
    /// The tracker is failing, so that a key it does not hold is refused with what to do.
    pub failed: bool,
}

impl Facts<'_> {
    fn link_of(&self, key: u32) -> Option<Link> {
        self.links.iter().find(|l| l.key == key).copied()
    }

    /// The held track of `key`, or the refusal of an entry that names none.
    fn named_track(&self, key: u32) -> Result<LiveTrack, &'static str> {
        (self.track)(key).ok_or(if self.failed {
            TRACKER_FAILED
        } else {
            NO_SUCH_TRACK
        })
    }
}

/// The bit of a track key that says its address is anonymous (`oa_adsb::NON_ICAO`).
const NON_ICAO_BIT: u32 = 1 << 24;

/// The ICAO Mode S address a track key is, `None` for a radar handle or an anonymous address,
/// which another aircraft can use.
fn address_of(key: u32) -> Option<u32> {
    (key != 0 && key < RADAR_KEY_BASE && key & NON_ICAO_BIT == 0).then_some(key)
}

/// Whether the track at `now` can be the aircraft last at `last`: no farther from it than the
/// fastest speed the tracker believes covers in the time between, plus the two position errors.
fn within_reach(last: &Position, now: &Position) -> bool {
    // Metres in 1e-7 degree of latitude.
    const M_PER_E7: f64 = 0.011_131_949;
    let north = (f64::from(now.lat_e7) - f64::from(last.lat_e7)) * M_PER_E7;
    let mean = (f64::from(now.lat_e7) + f64::from(last.lat_e7)) * 0.5e-7;
    let mut east_e7 = f64::from(now.lon_e7) - f64::from(last.lon_e7);
    if east_e7 > 1.8e9 {
        east_e7 -= 3.6e9;
    } else if east_e7 < -1.8e9 {
        east_e7 += 3.6e9;
    }
    let east = east_e7 * M_PER_E7 * oa_math::cos(mean.to_radians());
    let seconds = (now.at_ns.saturating_sub(last.at_ns).unsigned_abs()) as f64 * 1.0e-9;
    let reach = oa_track_core::params::MAX_TRACK_SPEED_MPS * seconds
        + (f64::from(last.r95_mm) + f64::from(now.r95_mm)) * 1.0e-3;
    north * north + east * east <= reach * reach
}

/// A name's printable part: a callsign is zero or space padded.
pub(crate) fn name_text(bytes: &[u8]) -> &str {
    let len = bytes.iter().take_while(|b| b.is_ascii_graphic()).count();
    core::str::from_utf8(bytes.get(..len).unwrap_or(&[])).unwrap_or("")
}

/// A marked aircraft's callsign, or its address or key.
pub(crate) struct Name<'a>(&'a MarkedEmergency);

impl core::fmt::Display for Name<'_> {
    fn fmt(&self, out: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match name_text(&self.0.callsign) {
            "" => write!(out, "{:06X}", self.0.address.unwrap_or(self.0.key)),
            callsign => out.write_str(callsign),
        }
    }
}

/// [`MarkedEmergency::details`].
type Details = (
    Option<DetailText>,
    Option<DetailText>,
    Option<u32>,
    Option<u32>,
    Option<TypeName>,
);

impl MarkedEmergency {
    /// The values of the details 10-2-1 asks for, without when and by whom.
    fn details(&self) -> Details {
        (
            self.nature.map(|s| s.value),
            self.wishes.map(|s| s.value),
            self.fuel.map(|s| s.value),
            self.persons.map(|s| s.value),
            self.aircraft_type.map(|s| s.value),
        )
    }

    /// What was passed by voice is of the details as they then were: a change of one makes the
    /// flight due again, unless the session's rules are before 22 (OA-CA-099).
    fn owe_again(&mut self, before: Details, told_once: bool) {
        if !told_once && self.details() != before {
            self.told = None;
        }
    }

    /// The callsign, or the address or key in hexadecimal where it has none.
    pub fn name(&self) -> String {
        self.named_as().to_string()
    }

    /// [`MarkedEmergency::name`], written where it is wanted.
    pub(crate) fn named_as(&self) -> Name<'_> {
        Name(self)
    }

    /// Whether `word` names this aircraft: its callsign, its address or its key.
    pub fn named(&self, word: &str) -> bool {
        let hex = |key: u32| word.eq_ignore_ascii_case(&format!("{key:06X}"));
        (!word.is_empty() && word == name_text(&self.callsign))
            || (self.key != 0 && hex(self.key))
            || self.address.is_some_and(hex)
    }

    /// What the controller is told is to be checked of the mark, `None` for nothing.
    pub fn notice(&self) -> Option<String> {
        let mut out = String::new();
        self.write_notice(&mut out).then_some(out)
    }

    /// Writes [`MarkedEmergency::notice`] on `out`; false with nothing written when there is none,
    /// or when `out` does not take it whole.
    pub(crate) fn write_notice(&self, out: &mut impl core::fmt::Write) -> bool {
        self.write_line(out).unwrap_or(false)
    }

    /// The notice itself; `Ok(false)` for none.
    fn write_line(&self, out: &mut impl core::fmt::Write) -> Result<bool, core::fmt::Error> {
        let id = self.id;
        let found = match (self.found_ns, self.first) {
            (None, _) => None,
            (Some(_), true) => Some("ON TRACK"),
            (Some(_), false) => Some("FOUND AGAIN"),
        };
        // A dropped flight whose aircraft calls itself what it did is told as no flight.
        let changed = self.was.map(|was| {
            let now = match name_text(&self.callsign) {
                "" => "NO FLIGHT",
                _ if self.flight.is_none() && self.callsign == was => "NO FLIGHT",
                callsign => callsign,
            };
            (now, was)
        });
        if let Some(at) = self.off_ns {
            write!(out, "E{id} OFF TRACK {}", crate::relief_brief::clock(at))?;
            match changed {
                Some((now, was)) if now == name_text(&was) => write!(out, ", NOW {now} AGAIN")?,
                Some((now, was)) => write!(out, ", NOW {now} WAS {}", name_text(&was))?,
                None => {}
            }
            if self.waits {
                out.write_str(", WAITS FOR REPORT")?;
            }
            out.write_str(": FIND AIRCRAFT")?;
        } else if let Some((now, was)) = changed {
            write!(out, "E{id}")?;
            if let Some(what) = found {
                write!(out, " {what},")?;
            }
            // Dropped and back, or dropped for another plan of the same callsign.
            if now == name_text(&was) {
                write!(out, " NOW {now} AGAIN: CHECK AIRCRAFT")?;
            } else {
                write!(out, " NOW {now}, WAS {}: CHECK AIRCRAFT", name_text(&was))?;
            }
        } else if let Some(what) = found {
            write!(out, "E{id} {} {what}: CHECK AIRCRAFT", self.named_as())?;
        } else if let Some(other) = self.shares {
            write!(out, "E{id} SAME AS E{other}: CHECK AIRCRAFT")?;
        } else if let Some(other) = self.namesake {
            write!(out, "E{id} SAME NAME AS E{other}: CHECK AIRCRAFT")?;
        } else if self.plans > 0 {
            write!(out, "E{id} {} {}", self.named_as(), Plans(self.plans))?;
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    /// A mark made by a callsign no flight had, still on no track since.
    pub fn typed(&self) -> bool {
        self.flight.is_none() && self.key == 0
    }

    fn notices(&self) -> Noticed {
        let was = self.was.map(|was| (was, self.callsign));
        (self.off_ns, was, self.found_ns)
    }

    /// Whether the two marks point to one aircraft: one track, one ICAO address or one flight.
    fn same_aircraft(&self, other: &Self) -> bool {
        (self.on.is_some() && self.on == other.on)
            || (self.address.is_some() && self.address == other.address)
            || (self.flight.is_some() && self.flight == other.flight)
    }

    /// Takes the label `flight`, `callsign`: a changed or dropped one is kept to be checked.
    fn relabel(&mut self, flight: Option<u128>, callsign: [u8; 8]) {
        let dropped = self.flight.is_some() && flight.is_none();
        let changed = self.callsign != [0; 8] && callsign != self.callsign;
        if (dropped || changed) && self.callsign != [0; 8] {
            self.was.get_or_insert(self.callsign);
        }
        // Back to the label not yet checked: what it is told against is the one in between.
        if flight.is_some() && self.was == Some(callsign) && changed {
            self.was = Some(self.callsign);
        }
        if flight.is_some() && flight != self.flight {
            self.held_by = None;
        }
        if flight.is_some() {
            self.plans = 0;
        }
        self.flight = flight;
        self.callsign = callsign;
    }
}

/// What a mark by a flight's name comes to.
enum OfName {
    /// A mark of that flight, or of that name where no flight is said, is held already.
    Marked(u32),
    /// A mark of the name with no flight is held: it is tied to the flight and no other is made.
    Tied(u32),
    New,
}

/// The marked emergencies, in the order of their numbers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EmergencyTable {
    rows: Vec<MarkedEmergency>,
    /// The number of the last mark.
    last_id: u32,
    /// The voice passes still due, in the order they came due.
    passes: Vec<VoicePass>,
    /// A pass the full table did not take, told as long as it is so.
    unheld: Option<VoicePass>,
    /// The sector config's positions by number; no state, the config gives them.
    speakers: Vec<[u8; 8]>,
    /// The session's rules are before 22; no state, the log's rules give it.
    told_once: bool,
}

impl EmergencyTable {
    pub(crate) fn set_speakers(&mut self, positions: &[[u8; 8]]) {
        self.speakers = positions.to_vec();
    }

    pub(crate) fn set_told_once(&mut self, told_once: bool) {
        self.told_once = told_once;
    }

    pub(crate) fn told_once(&self) -> bool {
        self.told_once
    }

    /// The name of the position of `principal`: the sector config's, else the unit's.
    pub(crate) fn speaker(&self, principal: u64) -> [u8; 8] {
        let at = usize::try_from(principal.wrapping_sub(1)).ok();
        at.and_then(|at| self.speakers.get(at).copied())
            .unwrap_or_else(|| crate::alert_control::position_name(principal))
    }

    /// Puts the marks of a state read back into this table.
    pub(crate) fn restore(&mut self, read: Self) {
        let speakers = core::mem::take(&mut self.speakers);
        let told_once = self.told_once;
        *self = read;
        self.speakers = speakers;
        self.told_once = told_once;
    }

    pub fn rows(&self) -> &[MarkedEmergency] {
        &self.rows
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The number of the last mark made, 0 for none.
    pub(crate) fn last_id(&self) -> u32 {
        self.last_id
    }

    /// The voice passes still due, those the full table did not take last.
    pub fn due(&self) -> impl Iterator<Item = &VoicePass> {
        self.passes.iter().chain(self.unheld.iter())
    }

    /// Whether the table is too full to hold `pass`, which is then not one an entry can clear.
    pub(crate) fn is_unheld(&self, pass: &VoicePass) -> bool {
        self.unheld.as_ref() == Some(pass)
    }

    /// Whether a mark, or the command about the track `also`, can be about the track `key`.
    pub(crate) fn wants(&self, key: u32, also: Option<u32>) -> bool {
        also == Some(key)
            || self
                .rows
                .iter()
                .any(|r| r.on == Some(key) || r.key == key || r.address == Some(key))
    }

    /// Whether a mark is of the flight `gufi`.
    pub(crate) fn of_flight(&self, gufi: u128) -> bool {
        self.rows.iter().any(|r| r.flight == Some(gufi))
    }

    /// The emergency on the track of `key`.
    pub fn on(&self, key: u32) -> Option<&MarkedEmergency> {
        self.rows.iter().find(|r| r.on == Some(key))
    }

    pub fn get(&self, id: u32) -> Option<&MarkedEmergency> {
        self.rows.iter().find(|r| r.id == id)
    }

    /// The number of the emergency on the track of `key`, for the refusal of a second.
    fn held(&self, key: u32) -> Option<u32> {
        self.on(key).map(|r| r.id)
    }

    /// A new mark with nothing known but its label, or the refusal of a full table.
    fn add(
        &mut self,
        flight: Option<u128>,
        callsign: [u8; 8],
        by: [u8; 8],
        now_ns: i64,
    ) -> Result<&mut MarkedEmergency, &'static str> {
        if self.rows.len() >= MAX_EMERGENCIES {
            return Err(FULL);
        }
        let id = self.last_id.checked_add(1).ok_or(NUMBERS_EXHAUSTED)?;
        self.last_id = id;
        self.rows.push(MarkedEmergency {
            id,
            on: None,
            key: 0,
            address: None,
            flight,
            callsign,
            said: [0; 8],
            was: None,
            marked_ns: now_ns,
            marked_by: by,
            position: Position::UNKNOWN,
            off_ns: None,
            found_ns: None,
            first: false,
            possible: 0,
            may_be: None,
            waits: false,
            waits_from_ns: None,
            shares: None,
            namesake: None,
            plans: 0,
            unheard: 0,
            noticed: (None, None, None),
            noticed_ns: now_ns,
            held_by: None,
            told: None,
            nature: None,
            wishes: None,
            fuel: None,
            persons: None,
            aircraft_type: None,
        });
        self.rows.last_mut().ok_or(NUMBERS_EXHAUSTED)
    }

    /// Marks an emergency on the aircraft of the track `key`, by the position `by` at `now_ns`,
    /// and gives its number. The error says why, with the first mark's number for a second.
    pub fn mark(
        &mut self,
        key: u32,
        by: [u8; 8],
        now_ns: i64,
        facts: &Facts<'_>,
    ) -> Result<u32, String> {
        let live = facts.named_track(key)?;
        if let Some(id) = self.held(key) {
            return Err(format!("{ALREADY_MARKED} E{id}"));
        }
        let link = facts.link_of(key);
        let callsign = link.map_or(live.callsign, |l| l.callsign);
        let row = self.add(link.map(|l| l.gufi), callsign, by, now_ns)?;
        row.on = Some(key);
        row.key = key;
        row.address = address_of(key);
        row.said = live.callsign;
        row.position = live.position;
        row.unheard = live.unheard;
        let id = row.id;
        self.share();
        Ok(id)
    }

    /// Marks the pilot who gave the name `callsign`, who need not be on any track and need not
    /// have a flight plan. No name is refused: where several flights have it, the mark is tied to
    /// none, and the same entry with a plan number then ties that mark. The same entry without one
    /// may be of another pilot, so its refusal says how to mark him.
    pub fn mark_flight(
        &mut self,
        callsign: [u8; 8],
        by: [u8; 8],
        now_ns: i64,
        facts: &Facts<'_>,
    ) -> Result<u32, String> {
        let Called { flight, plans, .. } = facts.called;
        let id = match self.of_name(callsign, flight, facts.links) {
            OfName::Marked(id) => {
                return Err(match (flight, plans) {
                    (Some(_), _) => format!("{ALREADY_MARKED} E{id}"),
                    (None, 0) => NAME_MARKED_NO_PLAN.replace("{id}", &id.to_string()),
                    (None, _) => NAME_MARKED.replace("{id}", &id.to_string()),
                });
            }
            OfName::Tied(id) => {
                let row = self.row_mut(id)?;
                (row.flight, row.plans) = (flight, 0);
                id
            }
            OfName::New => {
                let row = self.add(flight, callsign, by, now_ns)?;
                row.plans = plans;
                row.id
            }
        };
        self.share();
        Ok(id)
    }

    /// What a mark by the name `callsign`, said to be the flight `flight`, comes to.
    fn of_name(&self, callsign: [u8; 8], flight: Option<u128>, links: &[Link]) -> OfName {
        // A mark a controller put on a track is not of a flight that is on another one.
        let elsewhere = |r: &MarkedEmergency| {
            flight.is_some()
                && r.on
                    .is_some_and(|on| links.iter().any(|l| Some(l.gufi) == flight && l.key != on))
        };
        let typed = self.rows.iter().find(|r| {
            r.flight.is_none()
                && r.callsign == callsign
                && (r.key == 0 || r.plans > 0)
                && !elsewhere(r)
        });
        let of_flight = self
            .rows
            .iter()
            .find(|r| flight.is_some() && r.flight == flight);
        match (of_flight, typed) {
            (Some(row), _) => OfName::Marked(row.id),
            (None, Some(row)) if flight.is_none() => OfName::Marked(row.id),
            (None, Some(row)) => OfName::Tied(row.id),
            (None, None) => OfName::New,
        }
    }

    /// The marks a command is about: the one it names, and the one its aircraft or flight has.
    pub(crate) fn about(
        &self,
        request: &AlertControlRequest,
        called: Called,
        links: &[Link],
    ) -> Vec<u32> {
        let has = match request {
            AlertControlRequest::EmergencyMark { key }
            | AlertControlRequest::EmergencyMove { key, .. } => self.held(*key),
            AlertControlRequest::EmergencyFlight { callsign, .. } => {
                match self.of_name(*callsign, called.flight, links) {
                    OfName::Marked(id) | OfName::Tied(id) => Some(id),
                    OfName::New => None,
                }
            }
            _ => None,
        };
        request.emergency_id().into_iter().chain(has).collect()
    }

    /// What the audit record of a command says of the marks it names as they are before it, each
    /// line after a line end: the aircraft of the mark, the flight that is passed and to whom, the
    /// plan a mark by a name is tied to. Empty for any other command.
    pub(crate) fn record_words(
        &self,
        request: &AlertControlRequest,
        by: [u8; 8],
        facts: &Facts<'_>,
    ) -> String {
        use core::fmt::Write as _;
        let mut out = String::new();
        if matches!(request, AlertControlRequest::EmergencyPassed { .. }) {
            // The position that says it, by name.
            let _ = write!(out, "\nby\t{}", name_text(&by));
        }
        match request {
            AlertControlRequest::EmergencyChecked { ids } => {
                out.push_str("\nemergencies\t");
                for (at, id) in ids.iter().enumerate() {
                    let comma = if at > 0 { "," } else { "" };
                    let _ = write!(out, "{comma}{id}");
                    if let Some(row) = self.get(*id) {
                        let _ = write!(out, " {}", row.named_as());
                    }
                }
            }
            AlertControlRequest::EmergencyFlight { callsign, .. } => {
                if let Some(gufi) = facts.called.flight {
                    let plan = match name_text(&facts.called.plan) {
                        "" => "none",
                        plan => plan,
                    };
                    let _ = write!(out, "\nplan\t{plan}\ngufi\t{gufi:032x}");
                }
                let tied = self.of_name(*callsign, facts.called.flight, facts.links);
                if let OfName::Tied(id) = tied {
                    let _ = write!(out, "\ntied\tthe mark {id}, no new mark");
                }
            }
            _ => {
                if let Some(row) = request.emergency_id().and_then(|id| self.get(id)) {
                    let _ = write!(out, "\nof\t{}", row.named_as());
                }
            }
        }
        if let AlertControlRequest::EmergencyPassed { id, callsign } = request {
            let mut mine = self.passes_of(*id, callsign, by);
            if let (Some(pass), None) = (mine.next(), mine.next()) {
                let (flight, to) = (name_text(&pass.callsign), name_text(&pass.to));
                let _ = write!(
                    out,
                    "\npassed\tflight {flight} gufi {:032x} to {to}",
                    pass.flight
                );
            }
        }
        out
    }

    /// Why the command `request`, admitted with a record of the text `admitted`, no longer does what
    /// that says: the aircraft of its mark, or the flight it says is passed, is called something
    /// else now. `None` where neither is.
    pub(crate) fn renamed(&self, request: &AlertControlRequest, admitted: &str) -> Option<String> {
        let row = self.get(request.emergency_id()?)?;
        let of_mark = line_of(admitted, "of").map(|was| (was, row.name()));
        // `flight <callsign> gufi <number> to <facility>`
        let passed = line_of(admitted, "passed").and_then(|text| {
            let mut words = text.split(' ').skip(1).step_by(2);
            let (was, gufi) = (words.next()?, words.next()?);
            let gufi = u128::from_str_radix(gufi, 16).ok()?;
            let pass = self
                .passes
                .iter()
                .find(|p| p.mark == row.id && p.flight == gufi)?;
            Some((was, name_text(&pass.callsign).to_owned()))
        });
        let (was, now) = [passed, of_mark]
            .into_iter()
            .flatten()
            .find(|(was, now)| was != now)?;
        let text = RENAMED.replace("{id}", &row.id.to_string());
        Some(text.replace("{was}", was).replace("{now}", &now))
    }

    /// The aircraft a refusal record of `request` names, as a line after a line end: the one its
    /// own record `admitted` names, or that of its mark now. Empty for a command on no mark.
    pub(crate) fn refusal_words(
        &self,
        request: &AlertControlRequest,
        admitted: Option<&str>,
    ) -> String {
        let admitted = admitted.and_then(|text| line_of(text, "of"));
        let now = request.emergency_id().and_then(|id| self.get(id));
        let of = admitted
            .map(str::to_owned)
            .or(now.map(MarkedEmergency::name));
        of.map_or_else(String::new, |name| format!("\nof\t{name}"))
    }

    /// The passes due of the mark `id`, by the flight `callsign` where one is given, that the
    /// position `by` may say it has made.
    fn passes_of<'a>(
        &'a self,
        id: u32,
        callsign: &'a [u8; 8],
        by: [u8; 8],
    ) -> impl Iterator<Item = &'a VoicePass> {
        // A sector the console cannot act as: any of its positions may say it has passed it.
        let speaks = move |sender: [u8; 8]| {
            sender == by
                || (!crate::commands::UNITS.contains(&sender)
                    && crate::commands::UNITS.contains(&by))
        };
        self.passes
            .iter()
            .filter(move |p| p.is_named(id, callsign) && speaks(p.sender))
    }

    fn row_mut(&mut self, id: u32) -> Result<&mut MarkedEmergency, &'static str> {
        self.rows
            .iter_mut()
            .find(|r| r.id == id)
            .ok_or(NO_SUCH_EMERGENCY)
    }

    /// Ends the emergency `id`: the only thing that does. One that is not on the selected aircraft
    /// is ended only when `named` is its callsign or key.
    pub fn end(
        &mut self,
        id: u32,
        selected: Option<u32>,
        named: Option<&str>,
    ) -> Result<(), &'static str> {
        let row = self.get(id).ok_or(NO_SUCH_EMERGENCY)?;
        let on_selected = selected.is_some() && row.on == selected;
        // A name that is not this aircraft's is refused even with it selected.
        let right = named.map_or(on_selected, |word| row.named(word));
        if !right {
            return Err(WRONG_AIRCRAFT);
        }
        self.rows.retain(|r| r.id != id);
        self.passes.retain(|p| p.mark != id);
        self.share();
        Ok(())
    }

    /// States one detail of the emergency `id`; a new value replaces the old.
    pub fn state(
        &mut self,
        id: u32,
        detail: Detail,
        by: [u8; 8],
        at_ns: i64,
    ) -> Result<(), &'static str> {
        detail.check()?;
        let told_once = self.told_once;
        let row = self.row_mut(id)?;
        let before = row.details();
        match detail {
            Detail::Nature(value) => row.nature = Some(Stated { value, at_ns, by }),
            Detail::Wishes(value) => row.wishes = Some(Stated { value, at_ns, by }),
            Detail::FuelMinutes(value) => row.fuel = Some(Stated { value, at_ns, by }),
            Detail::Persons(value) => row.persons = Some(Stated { value, at_ns, by }),
            Detail::Type(value) => row.aircraft_type = Some(Stated { value, at_ns, by }),
        }
        row.owe_again(before, told_once);
        Ok(())
    }

    /// Sets one detail of the emergency `id` back to not obtained.
    pub fn clear(&mut self, id: u32, field: DetailField) -> Result<(), &'static str> {
        let told_once = self.told_once;
        let row = self.row_mut(id)?;
        let before = row.details();
        match field {
            DetailField::Nature => row.nature = None,
            DetailField::Wishes => row.wishes = None,
            DetailField::FuelMinutes => row.fuel = None,
            DetailField::Persons => row.persons = None,
            DetailField::Type => row.aircraft_type = None,
        }
        row.owe_again(before, told_once);
        Ok(())
    }

    /// The controller's move of the emergency `id` to the aircraft of the track `key`: its label
    /// and place are that aircraft's and its details stay.
    pub fn move_to(&mut self, id: u32, key: u32, facts: &Facts<'_>) -> Result<(), String> {
        let live = facts.named_track(key)?;
        if let Some(other) = self.held(key).filter(|other| *other != id) {
            return Err(format!("{ALREADY_MARKED} E{other}"));
        }
        let row = self.row_mut(id)?;
        let link = facts.link_of(key);
        let previous = row.key;
        row.on = Some(key);
        row.key = key;
        (row.waits, row.waits_from_ns) = (false, None);
        row.address = address_of(key);
        row.flight = link.map(|l| l.gufi);
        if row.flight.is_some() {
            row.plans = 0;
        }
        // A typed or a flight's name stands until the track or its flight gives one.
        let callsign = link.map_or(live.callsign, |l| l.callsign);
        if callsign != [0; 8] || previous != 0 {
            row.callsign = callsign;
        }
        row.said = live.callsign;
        row.was = None;
        row.position = live.position;
        row.off_ns = None;
        row.found_ns = None;
        row.possible = 0;
        row.may_be = None;
        row.unheard = live.unheard;
        row.held_by = None;
        self.share();
        Ok(())
    }

    /// The controller has checked the emergencies `ids`: their changes of label, that they came
    /// off a track and that they went on one by itself are no longer told. No other mark is
    /// touched, and none of them where one of their lines came up too lately to have been read.
    pub fn checked(&mut self, ids: &[u32], now_ns: i64) -> Result<(), String> {
        let mut any = false;
        for &id in ids {
            let row = self.get(id).ok_or_else(|| NO_SUCH_EMERGENCY.to_owned())?;
            let notices = row.notices();
            if notices == (None, None, None) {
                continue;
            }
            any = true;
            if notices != row.noticed || now_ns.saturating_sub(row.noticed_ns) < READ_AFTER_NS {
                return Err(format!("E{id} CHANGED JUST NOW: READ IT AGAIN"));
            }
        }
        if !any {
            return Err(NOTHING_TO_CHECK.to_owned());
        }
        for row in self.rows.iter_mut().filter(|r| ids.contains(&r.id)) {
            (row.off_ns, row.was, row.found_ns) = (None, None, None);
        }
        Ok(())
    }

    /// The sender `by` has passed the emergency `id` to the other facility by voice: the flight
    /// `callsign`, which need be named only where more than one of the mark's is due.
    pub fn passed(&mut self, id: u32, callsign: [u8; 8], by: [u8; 8]) -> Result<(), String> {
        self.row_mut(id)?;
        if !self.passes.iter().any(|p| p.is_named(id, &callsign)) {
            return Err(NOTHING_TO_PASS.to_owned());
        }
        let mut mine = self.passes_of(id, &callsign, by);
        match (mine.next(), mine.next()) {
            (None, _) => Err(NOT_THE_SENDER.to_owned()),
            (Some(&pass), None) => {
                drop(mine);
                self.passes.retain(|p| *p != pass);
                let row = self.row_mut(id)?;
                if row.flight.is_none_or(|f| f == pass.flight) {
                    row.told = Some((pass.flight, pass.to));
                }
                Ok(())
            }
            (Some(one), Some(two)) => Err(format!(
                "EMERGENCY_PASSED refused: more than one flight of E{id} is to be passed; add the callsign: {} or {}",
                name_text(&one.callsign),
                name_text(&two.callsign)
            )),
        }
    }

    /// Takes where each flight stands with its handoff: first every flight a pass is held for,
    /// which follows its own flight whatever the mark is now, then the flight of each mark.
    /// `called` gives a flight's callsign.
    pub fn handoffs(
        &mut self,
        of: &dyn Fn(u128, [u8; 8]) -> Handoff,
        called: &dyn Fn(u128) -> [u8; 8],
    ) {
        self.unheld = None;
        let rows = &mut self.rows;
        self.passes.retain_mut(|pass| {
            let Some(row) = rows.iter().find(|r| r.id == pass.mark) else {
                return false;
            };
            let name = called(pass.flight);
            if name != [0; 8] {
                pass.callsign = name;
            }
            match of(pass.flight, row.marked_by) {
                // The flight is back: nothing is due.
                Handoff::Kept(_) => return false,
                Handoff::Away { to, sender } => (pass.to, pass.sender) = (to, sender),
                Handoff::Outside { to } => pass.to = to,
                Handoff::Unknown => {}
            }
            true
        });
        for row in rows {
            // A flight that is back, whatever the mark now is: what was said of it is over.
            if let Some((passed, _)) = row.told {
                if matches!(of(passed, row.marked_by), Handoff::Kept(_)) {
                    row.told = None;
                }
            }
            let Some(flight) = row.flight else { continue };
            // What was said of another flight than the mark's says nothing more.
            row.told = row.told.filter(|&(of, _)| of == flight);
            let (to, sender) = match of(flight, row.marked_by) {
                Handoff::Kept(owner) => {
                    row.held_by = Some(owner);
                    continue;
                }
                Handoff::Away { to, sender } => (to, sender),
                // Another facility has it and was not told: the offer was made before the mark,
                // the move or the tie, or between two frames.
                Handoff::Outside { to } => (to, row.held_by.unwrap_or(row.marked_by)),
                Handoff::Unknown => continue,
            };
            if row.told == Some((flight, to))
                || self
                    .passes
                    .iter()
                    .any(|p| p.mark == row.id && p.flight == flight)
            {
                continue;
            }
            let pass = VoicePass {
                mark: row.id,
                flight,
                callsign: match called(flight) {
                    name if name == [0; 8] => row.callsign,
                    name => name,
                },
                to,
                sender,
            };
            // A full table holds no more: the pass is told but no entry can clear it.
            if self.passes.len() >= MAX_PASSES {
                self.unheld.get_or_insert(pass);
                continue;
            }
            self.passes.push(pass);
        }
    }

    /// The radar fusion renamed the track `old` to `new`: the same aircraft (OA-REG-100).
    pub fn rename(&mut self, old: u32, new: u32) {
        for row in &mut self.rows {
            if row.on == Some(old) {
                row.on = Some(new);
            }
            if row.key == old {
                row.key = new;
                row.address = address_of(new).or(row.address);
            }
        }
        self.share();
    }

    /// The line that stands for every mark that came off its track, where more than one has: their
    /// count and as many of their numbers as it holds, those that wait for a report last and said
    /// to. The first of them is returned.
    pub(crate) fn write_off_tracks(&self, out: &mut String) -> Option<u32> {
        use core::fmt::Write as _;
        /// Room kept for what ends the line.
        const END: usize = ": FIND AIRCRAFT".len();
        /// Room kept for the count of the numbers not named.
        const REST: usize = " +32 IN LIST".len();
        let off = || self.rows.iter().filter(|r| r.off_ns.is_some());
        let count = off().count();
        let first = off().next().filter(|_| count > 1)?.id;
        out.clear();
        let _ = write!(out, "{count} OFF TRACK");
        let mut named = 0;
        let mut waiting = false;
        for row in off().filter(|r| !r.waits).chain(off().filter(|r| r.waits)) {
            let what = match row.waits && !waiting {
                true if named > 0 => ", WAIT FOR REPORT",
                true => " WAIT FOR REPORT",
                false => "",
            };
            waiting = row.waits;
            let number = format!("{what} E{}", row.id);
            let kept = if named + 1 == count { 0 } else { REST };
            if out.len() + number.len() + kept + END > oa_display_interface::TEXT_MAX {
                break;
            }
            out.push_str(&number);
            named += 1;
        }
        if named < count {
            let _ = write!(out, " +{} IN LIST", count - named);
        }
        out.push_str(": FIND AIRCRAFT");
        Some(first)
    }

    /// Notes of each mark another that points to the same aircraft, or else one of its name.
    fn share(&mut self) {
        for at in 0..self.rows.len() {
            let Some(row) = self.rows.get(at) else {
                continue;
            };
            let others = || self.rows.iter().filter(|r| r.id != row.id);
            let shares = others().find(|r| row.same_aircraft(r)).map(|r| r.id);
            let namesake = others()
                .find(|r| row.callsign != [0; 8] && r.callsign == row.callsign)
                .map(|r| r.id)
                .filter(|_| shares.is_none());
            if let Some(row) = self.rows.get_mut(at) {
                (row.shares, row.namesake) = (shares, namesake);
            }
        }
    }

    /// Brings every mark up to this frame at `now_ns`, the same in every picture. `facts.track`
    /// gives the tracks the tracker holds, shown or not; a mark on any other comes off.
    pub fn follow(&mut self, now_ns: i64, facts: &Facts<'_>) {
        // The marks that stay on their tracks first: a track with one is taken by no other.
        for row in &mut self.rows {
            let Some(k) = row.on else { continue };
            if let Some(t) = (facts.track)(k) {
                keep(row, k, t, facts);
            } else {
                row.on = None;
                row.off_ns = Some(now_ns);
                row.found_ns = None;
            }
        }
        // Then those with no track.
        for at in 0..self.rows.len() {
            let Some(row) = self.rows.get(at).filter(|r| r.on.is_none()) else {
                continue;
            };
            let (count, only) = candidates(row, facts);
            let free = only.filter(|&k| count == 1 && self.held(k).is_none());
            let found = free.and_then(|k| {
                let track = (facts.track)(k)?;
                let fits = fits(row, k, &track, now_ns, facts)?;
                let others = self.rows.iter().filter(|o| o.id != row.id);
                let two = others
                    .filter(|o| o.on.is_none())
                    .any(|o| is_it(o, k, facts));
                (!two).then_some((k, track, fits))
            });
            let Some(row) = self.rows.get_mut(at) else {
                continue;
            };
            // Not by itself while the track has not said who it is: its next report may.
            row.waits_from_ns = found
                .filter(|&(_, _, fits)| fits == Fits::NotSaid)
                .map(|_| row.waits_from_ns.unwrap_or(now_ns));
            row.waits = row
                .waits_from_ns
                .is_some_and(|from| now_ns.saturating_sub(from) < WAITS_WITHIN_NS);
            let Some((k, track, _)) = found.filter(|&(_, _, fits)| fits == Fits::Says) else {
                row.possible = count;
                row.may_be = free;
                continue;
            };
            row.first = row.key == 0;
            row.on = Some(k);
            row.key = k;
            row.address = address_of(k).or(row.address);
            row.possible = 0;
            row.may_be = None;
            row.off_ns = None;
            row.found_ns = Some(now_ns);
            keep(row, k, track, facts);
        }
        for row in &mut self.rows {
            let notices = row.notices();
            if notices != row.noticed {
                (row.noticed, row.noticed_ns) = (notices, now_ns);
            }
        }
        self.share();
    }
}

/// Whether the live track `k` has the mark's key, address or flight.
fn is_it(row: &MarkedEmergency, k: u32, facts: &Facts<'_>) -> bool {
    (facts.track)(k).is_some()
        && (row.key == k
            || row.address == Some(k)
            || facts
                .links
                .iter()
                .any(|l| l.key == k && Some(l.gufi) == row.flight))
}

/// How many live tracks the mark may be, and one of them.
fn candidates(row: &MarkedEmergency, facts: &Facts<'_>) -> (u8, Option<u32>) {
    let live = |k: u32| (facts.track)(k).is_some();
    let by_key = Some(row.key).filter(|&k| k != 0 && live(k));
    let by_address = row.address.filter(|&k| Some(k) != by_key && live(k));
    let mut count = u8::from(by_key.is_some()) + u8::from(by_address.is_some());
    let mut one = by_key.or(by_address);
    if let Some(flight) = row.flight {
        for link in facts.links.iter().filter(|l| l.gufi == flight) {
            if Some(link.key) != by_key && Some(link.key) != by_address && live(link.key) {
                count = count.saturating_add(1);
                one = one.or(Some(link.key));
            }
        }
    }
    (count, one)
}

/// How the only track a mark may be fits it, where nothing speaks against it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fits {
    /// It says who it is: the mark goes on it by itself.
    Says,
    /// It has said nothing yet that would tell.
    NotSaid,
}

/// How the track `k`, the only one the mark may be, fits it; `None` where the mark never goes on
/// it by itself.
fn fits(
    row: &MarkedEmergency,
    k: u32,
    track: &LiveTrack,
    now_ns: i64,
    facts: &Facts<'_>,
) -> Option<Fits> {
    let link = facts.link_of(k);
    // The key alone says it is the aircraft only when it is an ICAO address.
    let identified = (row.address == Some(k) && address_of(k).is_some())
        || (row.flight.is_some() && link.map(|l| l.gufi) == row.flight);
    let near = !row.position.known()
        // A position dated after now is of a clock that has stepped back: its age is not known.
        || ((0..FOUND_WITHIN_NS).contains(&now_ns.saturating_sub(row.position.at_ns))
            && within_reach(&row.position, &track.position));
    let label = name_text(&row.callsign);
    let other = |said: &[u8]| {
        let said = name_text(said);
        !said.is_empty() && !label.is_empty() && said != label
    };
    if !identified || !near || other(&track.callsign) || link.is_some_and(|l| other(&l.callsign)) {
        return None;
    }
    // An address or a flight's data can be on another aircraft: what the track says tells. That is
    // the callsign this aircraft had said, or for one that never said any its flight's.
    let own = name_text(&row.said);
    let wanted = match row.flight {
        _ if !own.is_empty() => own,
        Some(_) if !label.is_empty() => label,
        _ => return None,
    };
    // A mark that never had a track is of the flight alone, and is where a controller tags that.
    let tagged = own.is_empty() && row.key == 0 && (facts.control)(k).1 == row.flight;
    let said = name_text(&track.callsign);
    if track.unread || (said.is_empty() && !tagged) {
        Some(Fits::NotSaid)
    } else if tagged || said == wanted {
        Some(Fits::Says)
    } else {
        None
    }
}

/// A mark that stays on its live track `k`: its place, and the label of the flight tied to it.
fn keep(row: &mut MarkedEmergency, k: u32, track: LiveTrack, facts: &Facts<'_>) {
    row.position = track.position;
    row.unheard = track.unheard;
    if track.callsign != [0; 8] {
        row.said = track.callsign;
    }
    if let Some(link) = facts.link_of(k) {
        row.relabel(Some(link.gufi), link.callsign);
        return;
    }
    // No flight is tied this frame. The label is dropped only where something says so: a
    // controller's entry, the flight tied to another track or over, or the aircraft calling itself
    // something else. A flight message or a callsign report that is merely late drops nothing.
    let other_callsign =
        track.callsign != [0; 8] && row.callsign != [0; 8] && track.callsign != row.callsign;
    let gone = row.flight.is_some_and(|flight| {
        let (dropped, tag) = (facts.control)(k);
        dropped
            || tag.is_some_and(|t| t != flight)
            || facts.links.iter().any(|l| l.gufi == flight)
            || (facts.closed)(flight)
    });
    if gone || other_callsign {
        row.relabel(None, track.callsign);
    } else if row.flight.is_none() && track.callsign != [0; 8] {
        row.callsign = track.callsign;
    }
}

/// The flight a mark by a callsign is of, among the live flights of that name, each with its
/// plan number. `plan` is the plan number entered, all zero for none. Where the entry cannot
/// say which, none, and how many there are.
pub(crate) fn flight_called(plan: &[u8; 12], found: &[(u128, [u8; 12])]) -> Called {
    let entered = name_text(plan);
    let mut of_plan = found
        .iter()
        .filter(|(_, p)| entered.is_empty() || name_text(p).eq_ignore_ascii_case(entered));
    match (of_plan.next(), of_plan.next()) {
        (Some(&(gufi, plan)), None) => Called {
            flight: Some(gufi),
            plan,
            plans: 0,
        },
        _ => Called {
            flight: None,
            plan: [0; 12],
            plans: u8::try_from(found.len()).unwrap_or(u8::MAX),
        },
    }
}

/// What a mark tied to none of several flights of its name asks.
struct Plans(u8);

impl core::fmt::Display for Plans {
    fn fmt(&self, out: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let s = if self.0 == 1 { "" } else { "S" };
        write!(out, "{} FLIGHT PLAN{s}: WHICH?", self.0)
    }
}

/// The most characters of a console row.
const ROW_BYTES: usize = 128;

/// Page `page` (from 1) of every mark held, each by number and aircraft, in one console row:
/// what does not fit is on the next page.
pub fn list_page(rows: &[MarkedEmergency], page: u32) -> String {
    // The head is at most 30 characters.
    const ROOM: usize = ROW_BYTES - 30;
    let mut pages = vec![String::new()];
    for mark in rows {
        let plans = match mark.plans {
            0 if mark.on.is_none() && mark.typed() => " NO FLIGHT PLAN,".to_owned(),
            0 => String::new(),
            n => format!(" {}", Plans(n)),
        };
        let track = match (mark.on, mark.waits) {
            (Some(_), _) => "",
            (None, true) => " NO TRACK, WAITS FOR REPORT",
            (None, false) => " NO TRACK",
        };
        let entry = format!(" E{} {}{plans}{track};", mark.id, mark.name());
        match pages.last_mut() {
            Some(last) if last.len() + entry.len() <= ROOM => last.push_str(&entry),
            _ => pages.push(entry),
        }
    }
    let at = usize::try_from(page.saturating_sub(1)).unwrap_or(usize::MAX);
    let shown = pages.get(at).map_or("", String::as_str);
    format!(
        "EMERGENCIES {} PAGE {page}/{}:{shown}",
        rows.len(),
        pages.len()
    )
}

/// The mark's line of the relief briefing (OA-CA-100): the aircraft, who marked it, each detail
/// with who stated it and when, NOT OBTAINED where none is stated, where it was last with no
/// track and what it may be, and what is still to be checked or passed. `says` gives the callsign
/// a held track says.
pub fn brief_line(
    table: &EmergencyTable,
    mark: &MarkedEmergency,
    says: &dyn Fn(u32) -> Option<[u8; 8]>,
) -> String {
    use core::fmt::Write as _;
    let at = |ns: i64| crate::relief_brief::clock(ns);
    fn said<T>(
        stated: Option<Stated<T>>,
        value: impl FnOnce(T) -> String,
        at: impl Fn(i64) -> String,
    ) -> String {
        stated.map_or_else(
            || "NOT OBTAINED".to_owned(),
            |s| {
                let (time, by) = (at(s.at_ns), name_text(&s.by).to_owned());
                format!("{} ({by} {time})", value(s.value))
            },
        )
    }
    let text = |stated| said(stated, |v: DetailText| v.as_str().to_owned(), at);
    let mut line = format!(
        "EMERGENCY E{} {} MARKED {} {}; TYPE {}; NATURE {}; DESIRES {}; FUEL {}; PERSONS {}",
        mark.id,
        mark.name(),
        name_text(&mark.marked_by),
        at(mark.marked_ns),
        said(mark.aircraft_type, |v: TypeName| v.as_str().to_owned(), at),
        text(mark.nature),
        text(mark.wishes),
        said(mark.fuel, |v| format!("{v} MIN"), at),
        said(mark.persons, |v: u32| v.to_string(), at),
    );
    if mark.on.is_none() {
        let p = mark.position;
        if mark.plans > 0 {
            let _ = write!(line, "; {}", Plans(mark.plans));
        } else if mark.typed() {
            line.push_str("; NO FLIGHT PLAN");
        }
        if p.known() {
            let _ = write!(
                line,
                "; NO TRACK, LAST {} {:.4} {:.4} {}FT",
                at(p.at_ns),
                f64::from(p.lat_e7) * 1.0e-7,
                f64::from(p.lon_e7) * 1.0e-7,
                p.alt_ft
            );
        } else {
            line.push_str("; NO TRACK, POSITION NOT KNOWN");
        }
        if let Some(key) = mark.may_be {
            let _ = match says(key).as_ref().map(|c| name_text(c)) {
                Some(name) if !name.is_empty() => write!(line, "; MAY BE {name}"),
                _ => write!(line, "; MAY BE {key:06X}"),
            };
        } else if mark.possible > 0 {
            let _ = write!(line, "; {} POSSIBLE", mark.possible);
        }
        if mark.waits {
            line.push_str(", WAITS FOR REPORT");
        }
    } else if mark.plans > 0 {
        let _ = write!(line, "; {}", Plans(mark.plans));
    }
    if let Some(found) = mark.found_ns {
        let what = if mark.first {
            "ON TRACK"
        } else {
            "FOUND AGAIN"
        };
        let _ = write!(line, "; {what} {}", at(found));
    }
    if let Some(notice) = mark.notice() {
        let _ = write!(line, "; {notice}");
    }
    for pass in table.due().filter(|p| p.mark == mark.id) {
        let who = name_text(&pass.callsign);
        let space = if who.is_empty() { "" } else { " " };
        let _ = write!(line, "; {who}{space}NOT PASSED TO {}", name_text(&pass.to));
    }
    line
}

#[cfg(test)]
#[path = "emergency_marks_tests.rs"]
mod tests;
